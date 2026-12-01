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
use i_slint_compiler::llr::serialize::FORMAT;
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

/// Checks what a device said it is, in its [`DeviceMessage::Ready`]: it only reads the units
/// of a host that runs exactly the same Slint.
pub fn check_ready(protocol: u16, slint_version: &str, format: u64) -> Result<(), String> {
    if slint_version != SLINT_VERSION {
        Err(format!(
            "The device runs Slint {slint_version}, not {SLINT_VERSION}: build its firmware or app with the same Slint"
        ))
    } else if format != FORMAT {
        Err(format!(
            "The device runs Slint {slint_version} built from other sources than this one: build its firmware or app from the same Slint revision"
        ))
    } else if protocol != PROTOCOL_VERSION {
        Err(format!(
            "The device speaks protocol {protocol}, not {PROTOCOL_VERSION}: build its firmware or app with the same Slint"
        ))
    } else {
        Ok(())
    }
}

/// What a [`HostMessage::Show`] asks the device to show: blob keys, see [`blob_key()`].
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub component: String,
    pub unit: u64,
    pub resources: Vec<u64>,
}

/// What a host knows about a device: which blobs it keeps, and what it shows.
/// It does no I/O, so that hosts with different transports and threading share it.
#[derive(Default)]
pub struct HostState {
    /// The resources that the device keeps, see [`HostMessage::StoreBegin`].
    resources: HashSet<u64>,
    /// The design of the last [`HostMessage::Show`], unless the device failed to show it.
    shown: Option<Shown>,
    last_id: u32,
}

/// What [`HostState::plan()`] found to do.
pub enum Plan {
    /// The device shows exactly this design already.
    Unchanged,
    /// The design has more resources than a [`HostMessage::Show`] can list.
    TooManyResources(usize),
    /// Send these blobs, then the frame that shows the design.
    Send(Sending),
}

/// A design to send, see [`HostState::plan()`].
pub struct Sending {
    /// The id of the [`HostMessage::Show`], which the device's answer names.
    pub id: u32,
    /// What it shows.
    pub shown: Shown,
    /// The blobs that the device doesn't keep, to store first, in order, with their key:
    /// the unit for `None`, or the resource at the index.
    pub blobs: Vec<(u64, Option<usize>)>,
    /// The frame that asks the device to show the design, once the blobs are stored.
    pub show: Vec<u8>,
}

impl HostState {
    /// Plans how to show `component` of the serialized `unit`, with its serialized `resources`,
    /// see `i_slint_compiler::llr::serialize`.
    pub fn plan(&self, component: &str, unit: &[u8], resources: &[Vec<u8>]) -> Plan {
        let shown = Shown {
            component: component.into(),
            unit: blob_key(unit),
            resources: resources.iter().map(|resource| blob_key(resource)).collect(),
        };
        if self.shown.as_ref() == Some(&shown) {
            return Plan::Unchanged;
        }
        let id = self.last_id + 1;
        let show = encode_frame(&HostMessage::Show {
            id,
            component: shown.component.clone(),
            unit: shown.unit,
            resources: shown.resources.clone(),
        });
        if show.len() > MAX_FRAME_LEN {
            return Plan::TooManyResources(shown.resources.len());
        }
        let unit = (self.shown.as_ref().map(|shown| shown.unit) != Some(shown.unit))
            .then_some((shown.unit, None));
        let mut listed = HashSet::new();
        let resources = shown
            .resources
            .iter()
            .enumerate()
            .filter(|(_, key)| !self.resources.contains(*key) && listed.insert(**key))
            .map(|(index, key)| (*key, Some(index)));
        let blobs = unit.into_iter().chain(resources).collect();
        Plan::Send(Sending { id, shown, blobs, show })
    }

    /// Notes that the resource stored as `key` arrived whole.
    pub fn stored_resource(&mut self, key: u64) {
        self.resources.insert(key);
    }

    /// Notes that the [`Sending::show`] frame went out: the device keeps only what it shows.
    pub fn sent(&mut self, sending: &Sending) {
        self.last_id = sending.id;
        self.resources = sending.shown.resources.iter().copied().collect();
        self.shown = Some(sending.shown.clone());
    }

    /// The design of the last [`HostMessage::Show`], unless the device failed to show it.
    pub fn shown(&self) -> Option<&Shown> {
        self.shown.as_ref()
    }

    /// Forgets what the device keeps, so that it's all sent again: after it failed to show
    /// a design, or restarted.
    pub fn forget(&mut self) {
        self.resources.clear();
        self.shown = None;
    }
}

/// A connection to a device that speaks the [`crate::serial`] protocol, which blocks while
/// it waits for the device.
///
/// Reading uses the stream's timeouts, such as [`std::net::TcpStream::set_read_timeout()`],
/// to notice a device that doesn't answer: without one, a silent device blocks forever.
pub struct HostSession<S> {
    stream: S,
    decoder: FrameDecoder<DeviceMessage>,
    device: Device,
    state: HostState,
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
        let device =
            wait_for(&mut stream, &mut decoder, READY_TIMEOUT, on_text, |message| match message {
                DeviceMessage::Ready {
                    protocol,
                    slint_version,
                    format,
                    board,
                    scale_factor,
                    ..
                } => Some(
                    check_ready(protocol, &slint_version, format)
                        .map(|()| Device { board, scale_factor }),
                ),
                DeviceMessage::Error { message, .. } => Some(Err(message)),
                DeviceMessage::Loaded { .. } => None,
            })?
            .ok_or("The device didn't answer: does it run with the same Slint version?")??;
        Ok(Self { stream, decoder, device, state: HostState::default() })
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
        let sending = match self.state.plan(component, unit, resources) {
            Plan::Unchanged => return Ok(Outcome::Unchanged),
            Plan::TooManyResources(count) => {
                return Ok(Outcome::Failed(format!(
                    "The design has too many images and fonts: {count}"
                )));
            }
            Plan::Send(sending) => sending,
        };
        let started = Instant::now();
        let mut sent = 0;
        let write_error = |err: std::io::Error| format!("Cannot send the design: {err}");
        for &(key, index) in &sending.blobs {
            let blob = index.map_or(unit, |index| &resources[index]);
            for frame in store_frames(key, blob, index.is_some()) {
                self.stream.write_all(&frame).map_err(write_error)?;
            }
            if index.is_some() {
                self.state.stored_resource(key);
            }
            sent += blob.len();
        }
        self.stream
            .write_all(&sending.show)
            .and_then(|()| self.stream.flush())
            .map_err(write_error)?;
        self.state.sent(&sending);

        let id = sending.id;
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
            Some(Ok(())) => Outcome::Loaded { sent, elapsed: started.elapsed() },
            Some(Err(message)) => {
                self.state.forget();
                Outcome::Failed(message)
            }
            None => {
                self.state.forget();
                Outcome::Failed("The device didn't confirm showing the design".into())
            }
        })
    }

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
            self.state.forget();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sending(plan: Plan) -> Sending {
        match plan {
            Plan::Send(sending) => sending,
            Plan::Unchanged => panic!("expected to send, but it's unchanged"),
            Plan::TooManyResources(count) => panic!("expected to send, not {count} resources"),
        }
    }

    #[test]
    fn sends_only_what_the_device_lacks() {
        let mut state = HostState::default();
        let (unit, image, font) = (b"unit".to_vec(), b"image".to_vec(), b"font".to_vec());

        // At first everything, and a resource listed twice only once
        let first =
            sending(state.plan("App", &unit, &[image.clone(), font.clone(), image.clone()]));
        assert_eq!(
            first.blobs,
            [(blob_key(&unit), None), (blob_key(&image), Some(0)), (blob_key(&font), Some(1))]
        );
        assert_eq!(first.id, 1);
        state.stored_resource(blob_key(&image));
        state.stored_resource(blob_key(&font));
        state.sent(&first);

        // The same design again needs nothing
        assert!(matches!(
            state.plan("App", &unit, &[image.clone(), font.clone(), image.clone()]),
            Plan::Unchanged
        ));

        // A new unit with a resource the device keeps sends only the unit
        let changed = b"changed unit".to_vec();
        let second = sending(state.plan("App", &changed, std::slice::from_ref(&font)));
        assert_eq!(second.blobs, [(blob_key(&changed), None)]);
        assert_eq!(second.id, 2);
        state.sent(&second);

        // Showing it dropped the image, and after a failure everything goes again
        let third = sending(state.plan("App", &changed, &[font.clone(), image.clone()]));
        assert_eq!(third.blobs, [(blob_key(&image), Some(1))]);
        state.forget();
        let fourth = sending(state.plan("App", &changed, std::slice::from_ref(&font)));
        assert_eq!(fourth.blobs, [(blob_key(&changed), None), (blob_key(&font), Some(0))]);
    }

    #[test]
    fn refuses_another_slint() {
        assert!(check_ready(PROTOCOL_VERSION, SLINT_VERSION, FORMAT).is_ok());
        assert!(check_ready(PROTOCOL_VERSION, "0.1.0", FORMAT).unwrap_err().contains("not"));
        assert!(
            check_ready(PROTOCOL_VERSION, SLINT_VERSION, FORMAT ^ 1)
                .unwrap_err()
                .contains("other sources")
        );
        assert!(
            check_ready(PROTOCOL_VERSION + 1, SLINT_VERSION, FORMAT)
                .unwrap_err()
                .contains("protocol")
        );
    }
}
