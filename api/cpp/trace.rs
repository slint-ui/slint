// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore callsite postcard

//! The tracing of the runtime: the format of the stream that the app sends to the host, and the
//! subscriber that writes it. The platform provides the `slint_trace_*` functions declared below.

use core::ffi::{CStr, c_char};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use serde::Serialize;
use tracing::span::{Attributes, Id, Record as SpanRecord};
use tracing::subscriber::Interest;
use tracing::{Dispatch, Event, Metadata, Subscriber};

use id_table::{Index, TracingIdTable};

mod id_table {
    use core::hash::BuildHasher;
    use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use foldhash::fast::FixedState;
    use tracing::span::Id;

    /// The ID of a span or a thread in the stream, which is its position in its table.
    pub type Index = u8;
    const SLOTS: usize = Index::MAX as usize + 1;

    /// Gives each different tracing `Id` an `Index`.
    pub struct TracingIdTable([AtomicUsize; SLOTS]);

    impl TracingIdTable {
        pub const fn new() -> Self {
            Self([const { AtomicUsize::new(0) }; SLOTS])
        }

        /// Returns the index of `id`. The first call for an `Id` runs `on_new` with its index.
        ///
        /// # Panics
        /// When the table is full.
        pub fn map_id(&self, id: &Id, on_new: impl FnOnce(Index)) -> Index {
            let id = id.into_u64() as usize;
            // The search starts at the slot of the ID's hash, so it usually ends there.
            let start = FixedState::default().hash_one(id) as usize;
            let (index, is_new) = (0..SLOTS)
                .map(|step| (start + step) % SLOTS)
                .find_map(|index| Self::claim(&self.0[index], id).map(|is_new| (index, is_new)))
                .unwrap_or_else(|| panic!("tracing has more than {SLOTS} different IDs"));
            if is_new {
                on_new(index as Index);
            }
            index as Index
        }

        /// Returns whether `entry` was empty, and now holds `id`, or `None` when it holds another ID.
        fn claim(entry: &AtomicUsize, id: usize) -> Option<bool> {
            let mut held = entry.load(Relaxed);
            if held == 0 {
                // Claims the empty entry, and returns what it held before in either case.
                held = entry.compare_exchange(0, id, Relaxed, Relaxed).unwrap_or_else(|v| v);
            }
            (held == 0 || held == id).then_some(held == 0)
        }
    }
}

/// A record of the stream, in postcard. Times are in microseconds since the capture started.
#[derive(Serialize)]
enum Record<'a> {
    /// The name of the spans with this ID.
    Name { id: Index, name: &'a str },
    /// The name of the thread that records on this track.
    Track { id: Index, name: &'a str },
    /// A span is entered on a track.
    Enter { track: Index, time: u32, name: Index },
    /// The innermost span of the track ends.
    End { track: Index, time: u32 },
    /// Something happens on a track at one moment, such as the end of a frame.
    Event { track: Index, time: u32, name: Index },
}

unsafe extern "C" {
    safe fn slint_trace_start();
    safe fn slint_trace_connected() -> bool;
    /// Microseconds since the capture started.
    safe fn slint_trace_time() -> u64;
    /// Identifies the thread that calls it. It's not 0.
    safe fn slint_trace_track() -> usize;
    safe fn slint_trace_track_name(track: usize) -> *const c_char;
    /// Returns false when the platform couldn't keep the bytes.
    fn slint_trace_write(data: *const u8, length: usize) -> bool;
}

static NAMES: TracingIdTable = TracingIdTable::new();

fn send(record: &Record) {
    fn send_with<const SIZE: usize>(record: &Record) {
        let mut buffer = [0u8; SIZE];
        // A name that is too long is left out.
        if let Ok(bytes) = postcard::to_slice(record, &mut buffer) {
            // Safety: the pointer and length are those of the bytes. A record that doesn't fit is
            // dropped, and the platform stops the capture.
            if !unsafe { slint_trace_write(bytes.as_ptr(), bytes.len()) }
                && !LOGGED.swap(true, Relaxed)
            {
                i_slint_core::debug_log!("Tracing couldn't keep a record, so the capture stops");
            }
        }
    }

    match record {
        // These carry a string, which can be long.
        Record::Name { .. } | Record::Track { .. } => send_with::<96>(record),
        // These are a few numbers, so a buffer the size of a `Record` is plenty.
        _ => send_with::<{ size_of::<Record>() }>(record),
    }
}

/// Set after the first lost record is logged.
static LOGGED: AtomicBool = AtomicBool::new(false);

fn track() -> Index {
    static TRACKS: TracingIdTable = TracingIdTable::new();
    let thread = slint_trace_track();
    TRACKS.map_id(&Id::from_u64(thread as u64), |id| {
        // Safety: the platform keeps the name of a thread as long as the thread exists.
        let name = unsafe { c_str(slint_trace_track_name(thread)) };
        send(&Record::Track { id, name });
    })
}

/// # Safety
/// `text` is a NUL-terminated string that lives as long as `'a`.
unsafe fn c_str<'a>(text: *const c_char) -> &'a str {
    // Safety: see above.
    unsafe { CStr::from_ptr(text) }.to_str().unwrap_or("?")
}

/// Returns the index of the name, which is described the first time. Only call it while
/// recording, or a name that the stream never described would count as sent.
fn name_index(name: &'static str) -> Index {
    NAMES.map_id(&name_id(name), |id| send(&Record::Name { id, name }))
}

/// The ID of a span is the address of its name.
fn name_id(name: &'static str) -> Id {
    Id::from_u64(name.as_ptr() as u64)
}

fn span_id(name: &'static str) -> Id {
    name_index(name);
    name_id(name)
}

fn send_enter(name: Index) {
    send(&Record::Enter { track: track(), time: slint_trace_time() as u32, name });
}

/// Starts a span of the C++ side of the platform, named by a string literal.
///
/// # Safety
/// `name` is a NUL-terminated string that lives forever.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slint_trace_begin(name: *const c_char) {
    if slint_trace_connected() {
        // Safety: see above.
        send_enter(name_index(unsafe { c_str(name) }));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn slint_trace_end() {
    // `exit` ignores the ID.
    Forwarder.exit(&Id::from_u64(1));
}

struct Forwarder;

impl Subscriber for Forwarder {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::sometimes()
    }

    fn enabled(&self, _: &Metadata<'_>) -> bool {
        slint_trace_connected()
    }

    /// Spans are only created while `enabled` is true, so this is only called while recording.
    fn new_span(&self, span: &Attributes<'_>) -> Id {
        span_id(span.metadata().name())
    }

    fn record(&self, _: &Id, _: &SpanRecord<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        if slint_trace_connected() {
            let name = name_index(event.metadata().name());
            send(&Record::Event { track: track(), time: slint_trace_time() as u32, name });
        }
    }

    fn enter(&self, span: &Id) {
        if slint_trace_connected() {
            send_enter(NAMES.map_id(span, |_| {}));
        }
    }

    fn exit(&self, _: &Id) {
        if slint_trace_connected() {
            send(&Record::End { track: track(), time: slint_trace_time() as u32 });
        }
    }
}

/// Sends the spans of the runtime to the host, while one is attached.
pub fn install() {
    slint_trace_start();
    if tracing::dispatcher::set_global_default(Dispatch::new(Forwarder)).is_err() {
        i_slint_core::debug_log!("Tracing can't record, because a subscriber is already set");
    }
}
