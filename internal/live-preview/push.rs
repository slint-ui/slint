// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! The host's end of the [`crate::serial`] protocol, over any byte stream: sends compiled
//! units to a device and waits until it shows them.
//!
//! The device can be a microcontroller running the viewer firmware, or a running app that
//! was built with the `live-preview` feature of the `slint` crate and listens for designs,
//! see `SLINT_LIVE_PREVIEW_LISTEN` in [`crate::live_component`].
//! Both ends must be built from the same Slint version: the units' format isn't stable.

use crate::SLINT_VERSION;
use crate::serial::{
    DeviceMessage, FrameDecoder, HostMessage, MAX_FRAME_LEN, PROTOCOL_VERSION, Received, blob_key,
    encode_frame, store_frames,
};
use std::collections::HashSet;
use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

/// How long a device may take to answer the handshake.
pub const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a device may take to show a design.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// What the device said it is, in its [`DeviceMessage::Ready`].
#[derive(Clone, Debug)]
pub struct Device {
    pub board: String,
    pub scale_factor: f32,
}

/// What became of a design that [`HostSession::show()`] sent.
#[derive(Debug)]
pub enum Outcome {
    /// The device shows the design, after `sent` bytes of blobs and `elapsed` time.
    Loaded { sent: usize, elapsed: Duration },
    /// The device already shows exactly this design, so nothing was sent.
    Unchanged,
    /// The device couldn't show the design, and keeps showing the previous one.
    Failed(String),
}

/// What [`HostSession::show()`] asks the device to show.
#[derive(Clone, PartialEq)]
struct Shown {
    component: String,
    unit: u64,
    resources: Vec<u64>,
}

/// A connection to a device that speaks the [`crate::serial`] protocol.
///
/// Reading uses the stream's timeouts, such as [`std::net::TcpStream::set_read_timeout()`],
/// to notice a device that doesn't answer: without one, a silent device blocks forever.
pub struct HostSession<S> {
    stream: S,
    decoder: FrameDecoder<DeviceMessage>,
    device: Device,
    /// The resources that the device keeps, see [`HostMessage::StoreBegin`].
    resources: HashSet<u64>,
    /// The design of the last successful [`HostMessage::Show`].
    shown: Option<Shown>,
    last_id: u32,
}

impl<S: Read + Write> HostSession<S> {
    /// Asks the device at the other end of `stream` what it is, and checks that it runs the
    /// same Slint as this host. `on_text` receives the device's other output, a line at a time.
    pub fn connect(mut stream: S, on_text: &mut dyn FnMut(String)) -> Result<Self, String> {
        stream
            .write_all(&encode_frame(&HostMessage::Hello))
            .and_then(|()| stream.flush())
            .map_err(|err| format!("Cannot write to the device: {err}"))?;
        let mut decoder = FrameDecoder::default();
        let device = wait_for(&mut stream, &mut decoder, READY_TIMEOUT, on_text, |message| {
            match message {
                DeviceMessage::Ready { protocol, slint_version, board, scale_factor, .. } => {
                    Some(if slint_version != SLINT_VERSION {
                        Err(format!(
                            "The device runs Slint {slint_version}, not {SLINT_VERSION}: build both from the same Slint"
                        ))
                    } else if protocol != PROTOCOL_VERSION {
                        Err(format!(
                            "The device speaks protocol {protocol}, not {PROTOCOL_VERSION}: build both from the same Slint"
                        ))
                    } else {
                        Ok(Device { board, scale_factor })
                    })
                }
                DeviceMessage::Error { message, .. } => Some(Err(message)),
                DeviceMessage::Loaded { .. } => None,
            }
        })?
        .ok_or("The device didn't answer: does it run with the same Slint version?")??;
        Ok(Self { stream, decoder, device, resources: HashSet::new(), shown: None, last_id: 0 })
    }

    /// The device, as it described itself.
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Shows `component` of the serialized `unit`, with its serialized `resources`, see
    /// `i_slint_compiler::llr::serialize`. Sends only the blobs that the device doesn't keep,
    /// and waits until the device shows the design or refuses it.
    ///
    /// Returns an error when the connection is lost.
    pub fn show(
        &mut self,
        component: &str,
        unit: &[u8],
        resources: &[Vec<u8>],
        on_text: &mut dyn FnMut(String),
    ) -> Result<Outcome, String> {
        let shown = Shown {
            component: component.into(),
            unit: blob_key(unit),
            resources: resources.iter().map(|resource| blob_key(resource)).collect(),
        };
        if self.shown.as_ref() == Some(&shown) {
            return Ok(Outcome::Unchanged);
        }
        let id = self.last_id + 1;
        let show = encode_frame(&HostMessage::Show {
            id,
            component: shown.component.clone(),
            unit: shown.unit,
            resources: shown.resources.clone(),
        });
        if show.len() > MAX_FRAME_LEN {
            return Ok(Outcome::Failed(format!(
                "The design has too many images and fonts: {}",
                shown.resources.len()
            )));
        }

        let started = Instant::now();
        let mut sent = 0;
        let mut listed = HashSet::new();
        let unit_blob = (self.shown.as_ref().map(|s| s.unit) != Some(shown.unit))
            .then_some((shown.unit, unit, false));
        let resource_blobs = shown
            .resources
            .iter()
            .zip(resources)
            .filter(|(key, _)| !self.resources.contains(*key) && listed.insert(**key))
            .map(|(key, resource)| (*key, resource.as_slice(), true));
        let blobs = unit_blob.into_iter().chain(resource_blobs).collect::<Vec<_>>();
        let write_error = |err: std::io::Error| format!("Cannot send the design: {err}");
        for (key, blob, resource) in blobs {
            for frame in store_frames(key, blob, resource) {
                self.stream.write_all(&frame).map_err(write_error)?;
            }
            if resource {
                self.resources.insert(key);
            }
            sent += blob.len();
        }
        self.stream.write_all(&show).and_then(|()| self.stream.flush()).map_err(write_error)?;
        self.last_id = id;

        let answer =
            wait_for(&mut self.stream, &mut self.decoder, LOAD_TIMEOUT, on_text, |message| {
                match message {
                    DeviceMessage::Loaded { id: loaded, .. } if loaded == id => Some(Ok(())),
                    DeviceMessage::Error { id: Some(failed), message } if failed == id => {
                        Some(Err(message))
                    }
                    DeviceMessage::Error { id: None, message } => Some(Err(message)),
                    // Only a restart sends this unasked
                    DeviceMessage::Ready { boot: true, .. } => {
                        Some(Err("The device restarted while showing the design".into()))
                    }
                    _ => None,
                }
            })?;
        Ok(match answer {
            Some(Ok(())) => {
                self.resources = shown.resources.iter().copied().collect();
                self.shown = Some(shown);
                Outcome::Loaded { sent, elapsed: started.elapsed() }
            }
            Some(Err(message)) => {
                // What the device keeps is unknown now, so it's all sent again
                self.resources.clear();
                self.shown = None;
                Outcome::Failed(message)
            }
            None => {
                self.resources.clear();
                self.shown = None;
                Outcome::Failed("The device didn't confirm showing the design".into())
            }
        })
    }
}

impl<S: Read + Write> HostSession<S> {
    /// Reads what the device sends for `timeout`, passing its output to `on_text`.
    /// Returns an error when the connection is lost, so that a host notices that the device
    /// went away between designs, such as when the app restarted.
    pub fn idle(
        &mut self,
        timeout: Duration,
        on_text: &mut dyn FnMut(String),
    ) -> Result<(), String> {
        let restarted =
            wait_for(&mut self.stream, &mut self.decoder, timeout, on_text, |message| {
                matches!(message, DeviceMessage::Ready { boot: true, .. }).then_some(())
            })?;
        if restarted.is_some() {
            // It keeps nothing now
            self.resources.clear();
            self.shown = None;
        }
        Ok(())
    }
}

/// Reads from `stream` until `accept` returns something for a message, or `timeout` passes.
/// Returns `None` on timeout, and an error when the connection is lost.
fn wait_for<S: Read, T>(
    stream: &mut S,
    decoder: &mut FrameDecoder<DeviceMessage>,
    timeout: Duration,
    on_text: &mut dyn FnMut(String),
    mut accept: impl FnMut(DeviceMessage) -> Option<T>,
) -> Result<Option<T>, String> {
    let deadline = Instant::now() + timeout;
    let mut buffer = [0u8; 4096];
    let mut found = None;
    while found.is_none() {
        if Instant::now() >= deadline {
            return Ok(None);
        }
        let len = match stream.read(&mut buffer) {
            Ok(0) => return Err("The device closed the connection".into()),
            Ok(len) => len,
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(err) => return Err(format!("Lost the connection: {err}")),
        };
        decoder.push(&buffer[..len], |received| match received {
            Received::Message(message) => {
                if found.is_none() {
                    found = accept(message);
                }
            }
            Received::Text(text) => on_text(String::from_utf8_lossy(&text).trim_end().into()),
        });
    }
    Ok(found)
}
