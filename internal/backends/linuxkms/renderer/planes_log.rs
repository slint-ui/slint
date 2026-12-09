// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Diagnostics for display planes, written to stderr.
//!
//! `SLINT_KMS_PLANES_LOG=frames` writes a line for each frame,
//! `SLINT_KMS_PLANES_LOG=summary` one every five seconds.

use i_slint_core::item_tree::ItemWeak;
use i_slint_core::planes::{PlaneCandidate, PlaneChooser};
use std::fmt::Write;
use std::time::{Duration, Instant};

const SUMMARY_INTERVAL: Duration = Duration::from_secs(5);

/// The CPU time of the whole process, including the threads of a software GPU driver.
fn process_cpu_time() -> Duration {
    nix::time::clock_gettime(nix::time::ClockId::CLOCK_PROCESS_CPUTIME_ID)
        .map_or(Duration::ZERO, Duration::from)
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

#[derive(Default)]
struct Frame {
    number: u64,
    start: Option<(Instant, Duration)>,
    scan: Duration,
    choose: Duration,
    show: Duration,
    paint: Duration,
    candidates: String,
    shown: Vec<ItemWeak>,
    promotions: u32,
    demotions: u32,
}

#[derive(Default)]
struct Summary {
    frames: u32,
    window_frames: u32,
    frame_time: Duration,
    max_frame_time: Duration,
    cpu_time: Duration,
    scan: Duration,
    max_scan: Duration,
    show: Duration,
    max_show: Duration,
    candidates: u32,
    cached: u32,
    moving: u32,
    moving_covered: u32,
    shown: u32,
    rendered: u32,
    promotions: u32,
    demotions: u32,
    peak_bytes: u64,
}

pub struct PlanesLog {
    frames: bool,
    frame: Frame,
    /// The layers on planes in the previous frame.
    previous_shown: Vec<ItemWeak>,
    summary_start: Instant,
    summary: Summary,
}

impl PlanesLog {
    /// A log as `SLINT_KMS_PLANES_LOG` asks for, if it's set.
    pub fn from_env() -> Option<Self> {
        let frames = match std::env::var("SLINT_KMS_PLANES_LOG").ok()?.as_str() {
            "frames" => true,
            "summary" => false,
            other => {
                eprintln!(
                    "Unknown SLINT_KMS_PLANES_LOG value '{other}', expected 'frames' or 'summary'"
                );
                return None;
            }
        };
        Some(Self {
            frames,
            frame: Frame::default(),
            previous_shown: Vec::new(),
            summary_start: Instant::now(),
            summary: Summary::default(),
        })
    }

    /// Starts frame number `number`.
    pub fn begin_frame(&mut self, number: u64) {
        self.frame = Frame {
            number,
            start: Some((Instant::now(), process_cpu_time())),
            ..Default::default()
        };
    }

    /// Records the frame's candidates and the indices of those on planes,
    /// each with whether its buffer rendered.
    pub fn candidates(
        &mut self,
        candidates: &[PlaneCandidate],
        chooser: &PlaneChooser,
        shown: &[(usize, bool)],
        choose: Duration,
        show: Duration,
        paint: Duration,
    ) {
        let frame = &mut self.frame;
        let summary = &mut self.summary;
        frame.scan = i_slint_core::planes::last_scan_time();
        frame.choose = choose;
        frame.show = show;
        frame.paint = paint;
        for (index, candidate) in candidates.iter().enumerate() {
            let moving = chooser.is_moving(candidate);
            summary.candidates += 1;
            summary.cached += u32::from(candidate.cache_rendering_hint);
            summary.moving += u32::from(moving);
            summary.moving_covered += u32::from(moving && candidate.covered);
            let on_plane = shown.iter().find(|(shown, _)| *shown == index);
            let rect = candidate.rect;
            let _ = write!(
                frame.candidates,
                " {}{}{}{}({:.0},{:.0} {:.0}x{:.0}){}{}{}",
                if candidate.cache_rendering_hint { "C" } else { "" },
                if moving { "*" } else { "" },
                if on_plane.is_some() {
                    "+"
                } else if candidate.covered {
                    "x"
                } else {
                    "-"
                },
                if on_plane.is_some_and(|(_, rendered)| *rendered) { "r" } else { "" },
                rect.origin.x,
                rect.origin.y,
                rect.size.width,
                rect.size.height,
                match candidate.rect.intersection(&candidate.clip) {
                    Some(visible) if visible != candidate.rect => format!(
                        "&({:.0},{:.0} {:.0}x{:.0})",
                        visible.origin.x, visible.origin.y, visible.size.width, visible.size.height
                    ),
                    _ => String::new(),
                },
                candidate.parent.map(|parent| format!("<{parent}")).unwrap_or_default(),
                if candidate.covered {
                    let after = candidate.painted_after;
                    format!(
                        "^({:.0},{:.0} {:.0}x{:.0})",
                        after.origin.x, after.origin.y, after.size.width, after.size.height
                    )
                } else {
                    String::new()
                },
            );
        }
        frame.shown = shown.iter().map(|(index, _)| candidates[*index].layer.downgrade()).collect();
        frame.promotions =
            frame.shown.iter().filter(|layer| !self.previous_shown.contains(layer)).count() as u32;
        frame.demotions = self
            .previous_shown
            .iter()
            .filter(|layer| layer.upgrade().is_some() && !frame.shown.contains(layer))
            .count() as u32;
        summary.shown += shown.len() as u32;
        summary.rendered += shown.iter().filter(|(_, rendered)| *rendered).count() as u32;
    }

    /// Ends the frame, which drew the window or left its buffer as it was,
    /// while the planes' buffers take `bytes`.
    pub fn end_frame(&mut self, window_drawn: bool, bytes: u64) {
        let frame = std::mem::take(&mut self.frame);
        let (wall, cpu) = frame.start.map_or((Duration::ZERO, Duration::ZERO), |(start, cpu)| {
            (start.elapsed(), process_cpu_time().saturating_sub(cpu))
        });
        if self.frames {
            eprintln!(
                "planes frame {}: {:.1} ms wall, {:.1} ms cpu, window {} | scan {:.3} ms, choose {:.3} ms, show {:.1} ms, paint {:.1} ms | {} promoted, {} demoted, {:.1} MB |{}",
                frame.number,
                ms(wall),
                ms(cpu),
                if window_drawn { "drawn" } else { "skipped" },
                ms(frame.scan),
                ms(frame.choose),
                ms(frame.show),
                ms(frame.paint),
                frame.promotions,
                frame.demotions,
                bytes as f64 / 1e6,
                frame.candidates,
            );
        }
        self.previous_shown = frame.shown;

        let summary = &mut self.summary;
        summary.frames += 1;
        summary.window_frames += u32::from(window_drawn);
        summary.frame_time += wall;
        summary.max_frame_time = summary.max_frame_time.max(wall);
        summary.cpu_time += cpu;
        summary.scan += frame.scan;
        summary.max_scan = summary.max_scan.max(frame.scan);
        summary.show += frame.show;
        summary.max_show = summary.max_show.max(frame.show);
        summary.promotions += frame.promotions;
        summary.demotions += frame.demotions;
        summary.peak_bytes = summary.peak_bytes.max(bytes);

        let elapsed = self.summary_start.elapsed();
        if !self.frames && elapsed >= SUMMARY_INTERVAL {
            let s = std::mem::take(&mut self.summary);
            let frames = f64::from(s.frames);
            let mean = |total: Duration| ms(total) / frames;
            let per_frame = |count: u32| f64::from(count) / frames;
            eprintln!(
                "planes summary over {:.1} s: {} frames, {} drawing the window | frame {:.1} ms mean, {:.1} max, cpu {:.1} ms mean | scan {:.3} ms mean, {:.3} max | show {:.2} ms mean, {:.2} max | per frame: {:.2} candidates, {:.2} cached, {:.2} moving ({:.2} of them covered), {:.2} on planes, {:.2} rendered | {} promotions, {} demotions | buffers peak {:.1} MB",
                elapsed.as_secs_f64(),
                s.frames,
                s.window_frames,
                mean(s.frame_time),
                ms(s.max_frame_time),
                mean(s.cpu_time),
                mean(s.scan),
                ms(s.max_scan),
                mean(s.show),
                ms(s.max_show),
                per_frame(s.candidates),
                per_frame(s.cached),
                per_frame(s.moving),
                per_frame(s.moving_covered),
                per_frame(s.shown),
                per_frame(s.rendered),
                s.promotions,
                s.demotions,
                s.peak_bytes as f64 / 1e6,
            );
            self.summary_start = Instant::now();
        }
    }
}
