// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore callsite postcard

//! The tracing of the runtime on ESP-IDF: the format of the stream that the app sends to the
//! host, and the subscriber that sends it. `esp-idf/slint/src/slint-esp-trace.cpp` provides the
//! platform, and `esp-idf/slint/postcard_records.py` decodes the stream.

use core::ffi::{CStr, c_char};
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use serde::Serialize;
use tracing::span::{Attributes, Id, Record as SpanRecord};
use tracing::subscriber::Interest;
use tracing::{Dispatch, Event, Metadata, Subscriber};

/// A record of the stream, in postcard. Times are in microseconds since the capture started.
#[derive(Serialize)]
enum Record<'a> {
    /// The name of the spans with this ID.
    Name { id: u16, name: &'a str },
    /// The name of the task that records on this track.
    Track { id: u8, name: &'a str },
    /// A span starts on a track.
    Begin { track: u8, time: u32, name: u16 },
    /// The innermost span of the track ends.
    End { track: u8, time: u32 },
}

unsafe extern "C" {
    safe fn slint_trace_start();
    safe fn slint_trace_connected() -> bool;
    /// Microseconds since the capture started.
    safe fn slint_trace_time() -> u64;
    /// Identifies the task that calls it.
    safe fn slint_trace_track() -> usize;
    safe fn slint_trace_track_name(track: usize) -> *const c_char;
    /// Returns false when the platform couldn't keep the bytes.
    fn slint_trace_write(data: *const u8, length: usize) -> bool;
}

/// The addresses of the names, and the tasks, that the capture has described. Their index is
/// their ID.
static NAMES: [AtomicUsize; 128] = [const { AtomicUsize::new(0) }; 128];
static TRACKS: [AtomicUsize; 16] = [const { AtomicUsize::new(0) }; 16];

/// Returns the ID of `key` in the cache, and whether this call added it. Keys that don't fit
/// share the last ID.
fn intern(cache: &[AtomicUsize], key: usize) -> (usize, bool) {
    for step in 0..cache.len() {
        let index = (key / 4 + step) % cache.len();
        match cache[index].compare_exchange(0, key, Relaxed, Relaxed) {
            Ok(_) => return (index, true),
            Err(existing) if existing == key => return (index, false),
            Err(_) => {}
        }
    }
    (cache.len() - 1, false)
}

fn send(record: &Record) {
    let mut buffer = [0u8; 96];
    // A name that is too long is left out.
    if let Ok(bytes) = postcard::to_slice(record, &mut buffer) {
        // Safety: the pointer and length are those of the bytes. A record that doesn't fit is
        // dropped, and the capture ends.
        unsafe { slint_trace_write(bytes.as_ptr(), bytes.len()) };
    }
}

fn track() -> u8 {
    let task = slint_trace_track();
    let (id, added) = intern(&TRACKS, task);
    if added {
        // Safety: FreeRTOS keeps the name of a task as long as the task exists.
        let name = unsafe { CStr::from_ptr(slint_trace_track_name(task)) };
        send(&Record::Track { id: id as u8, name: name.to_str().unwrap_or("?") });
    }
    id as u8
}

fn begin(name: &'static str) {
    if slint_trace_connected() {
        let (id, added) = intern(&NAMES, name.as_ptr() as usize);
        if added {
            send(&Record::Name { id: id as u16, name });
        }
        send(&Record::Begin { track: track(), time: slint_trace_time() as u32, name: id as u16 });
    }
}

fn end() {
    if slint_trace_connected() {
        send(&Record::End { track: track(), time: slint_trace_time() as u32 });
    }
}

/// Starts a span of the C++ side of the platform, named by a string literal.
///
/// # Safety
/// `name` is a NUL-terminated string that lives forever.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slint_trace_begin(name: *const c_char) {
    // Safety: see above.
    begin(unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("?"));
}

#[unsafe(no_mangle)]
pub extern "C" fn slint_trace_end() {
    end();
}

struct Forwarder;

impl Subscriber for Forwarder {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::sometimes()
    }

    fn enabled(&self, _: &Metadata<'_>) -> bool {
        slint_trace_connected()
    }

    /// The ID of a span is the address of its metadata.
    fn new_span(&self, span: &Attributes<'_>) -> Id {
        Id::from_u64(span.metadata() as *const Metadata<'static> as usize as u64)
    }

    fn record(&self, _: &Id, _: &SpanRecord<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, _: &Event<'_>) {}

    fn enter(&self, span: &Id) {
        // Safety: `new_span` made the ID from a reference to static metadata.
        let metadata = unsafe { &*(span.into_u64() as usize as *const Metadata<'static>) };
        begin(metadata.name());
    }

    fn exit(&self, _: &Id) {
        end();
    }
}

/// Sends the spans of the runtime to the host, while one is attached.
pub fn install() {
    slint_trace_start();
    let _ = tracing::dispatcher::set_global_default(Dispatch::new(Forwarder));
}
