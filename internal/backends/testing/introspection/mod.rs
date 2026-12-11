// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore slotmap's
//! Shared introspection state and logic used by both the systest (protobuf) and
//! MCP (HTTP/JSON-RPC) transports.

use i_slint_core::item_tree::ItemTreeRc;
use i_slint_core::window::WindowAdapter;
use i_slint_core::window::WindowInner;
use slotmap::{Key, KeyData, SlotMap};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use crate::{ElementHandle, ElementRoot, LayoutKind};

slotmap::new_key_type! {
    pub(crate) struct ArenaIndex;
}

#[allow(dead_code, non_snake_case, unused_imports, non_camel_case_types, clippy::all)]
pub mod proto;
#[cfg(feature = "system-testing")]
pub(crate) mod subscriptions;

/// Maximum number of element handles kept in the arena before evicting the least recently used.
const ELEMENT_HANDLE_CAP: usize = 10_000;
/// How many handles one eviction leaves,
/// under the cap so the next new handle doesn't evict again.
const ELEMENT_HANDLE_EVICTION_TARGET: usize = ELEMENT_HANDLE_CAP - ELEMENT_HANDLE_CAP / 8;
const EVENT_LOG_CAP: usize = 1024;
const NO_COMPONENT_MESSAGE: &str = "Window shows no component";

fn bump(counter: &Cell<u64>) {
    counter.set(counter.get().saturating_add(1));
}

thread_local! {
    static SHARED_STATE: RefCell<Option<Rc<IntrospectionState>>> = const { RefCell::new(None) };
    static WINDOW_TRACKING_HOOK_INSTALLED: Cell<bool> = const { Cell::new(false) };
    static EVENT_TRACKING_HOOK_INSTALLED: Cell<bool> = const { Cell::new(false) };
}

/// Returns the shared introspection state, creating it if needed.
pub(crate) fn shared_state() -> Rc<IntrospectionState> {
    SHARED_STATE.with(|s| {
        let mut borrow = s.borrow_mut();
        if let Some(state) = borrow.as_ref() {
            return state.clone();
        }
        let state = Rc::new(IntrospectionState::new());
        *borrow = Some(state.clone());
        state
    })
}

/// Ensures the window-shown hook is installed for window tracking.
/// Safe to call multiple times — only installs once.
/// Chains with any previously installed hook.
pub(crate) fn ensure_window_tracking() -> Result<(), i_slint_core::api::EventLoopError> {
    WINDOW_TRACKING_HOOK_INSTALLED.with(|installed| {
        if installed.get() {
            return ensure_event_tracking();
        }
        installed.set(true);

        let state = shared_state();

        let previous_hook = i_slint_core::context::set_window_shown_hook(None)
            .map_err(|_| i_slint_core::api::EventLoopError::NoEventLoopProvider)?;
        let previous_hook = RefCell::new(previous_hook);

        i_slint_core::context::set_window_shown_hook(Some(Box::new(move |adapter| {
            if let Some(prev) = previous_hook.borrow_mut().as_mut() {
                prev(adapter);
            }
            state.add_window(adapter);
        })))
        .map_err(|_| i_slint_core::api::EventLoopError::NoEventLoopProvider)?;

        ensure_event_tracking()
    })
}

fn ensure_event_tracking() -> Result<(), i_slint_core::api::EventLoopError> {
    EVENT_TRACKING_HOOK_INSTALLED.with(|installed| {
        if installed.get() {
            return Ok(());
        }
        installed.set(true);

        let state = shared_state();
        let previous_hook = i_slint_core::context::set_window_event_hook(None)
            .map_err(|_| i_slint_core::api::EventLoopError::NoEventLoopProvider)?;

        i_slint_core::context::set_window_event_hook(Some(Box::new(
            move |adapter, event, result| {
                if let Some(prev) = previous_hook.as_ref() {
                    prev(adapter, event, result.clone());
                }
                state.record_window_event(adapter, event, result);
            },
        )))
        .map_err(|_| i_slint_core::api::EventLoopError::NoEventLoopProvider)?;

        Ok(())
    })
}

/// Holds modifier keys down for as long as it lives.
///
/// Slint takes the modifiers of a pointer event from the window's key state, not
/// from the event itself, so a modified gesture is a key press, the gesture, and a
/// key release. Releasing on drop keeps the window's state clean when the gesture
/// in between fails.
pub(crate) struct HeldModifiers {
    window_adapter: Rc<dyn WindowAdapter>,
    modifiers: proto::KeyboardModifiers,
}

impl HeldModifiers {
    pub(crate) fn hold(
        window_adapter: Rc<dyn WindowAdapter>,
        modifiers: Option<&proto::KeyboardModifiers>,
    ) -> Self {
        let this = Self { window_adapter, modifiers: modifiers.copied().unwrap_or_default() };
        for key in this.keys() {
            this.window_adapter.window().dispatch_event(
                i_slint_core::platform::WindowEvent::KeyPressed { text: key.into() },
            );
        }
        this
    }

    fn keys(&self) -> impl DoubleEndedIterator<Item = i_slint_core::input::key_codes::Key> {
        use i_slint_core::input::key_codes::Key;
        [
            (self.modifiers.shift, Key::Shift),
            (self.modifiers.control, Key::Control),
            (self.modifiers.alt, Key::Alt),
            (self.modifiers.meta, Key::Meta),
        ]
        .into_iter()
        .filter_map(|(pressed, key)| pressed.then_some(key))
    }
}

impl Drop for HeldModifiers {
    fn drop(&mut self) {
        for key in self.keys().rev() {
            self.window_adapter.window().dispatch_event(
                i_slint_core::platform::WindowEvent::KeyReleased { text: key.into() },
            );
        }
    }
}

pub(crate) struct RootWrapper<'a>(pub &'a ItemTreeRc);

impl ElementRoot for RootWrapper<'_> {
    fn item_tree(&self) -> ItemTreeRc {
        self.0.clone()
    }
}

impl super::Sealed for RootWrapper<'_> {}

pub(crate) struct TrackedWindow {
    pub window_adapter: Weak<dyn WindowAdapter>,
}

/// A tracked element, and the tick of the last reply or request that used its handle.
pub(crate) struct TrackedElement {
    element: ElementHandle,
    pin: RefCell<Weak<ElementPin>>,
    last_used: Cell<u64>,
}

impl TrackedElement {
    fn is_pinned(&self) -> bool {
        self.pin.borrow().strong_count() > 0
    }
}

/// Spares the handle of an element from eviction while it lives.
pub(crate) struct ElementPin {
    element: ElementHandle,
    pinned_count: Rc<Cell<usize>>,
}

impl core::ops::Deref for ElementPin {
    type Target = ElementHandle;
    fn deref(&self) -> &ElementHandle {
        &self.element
    }
}

impl Drop for ElementPin {
    fn drop(&mut self) {
        self.pinned_count.set(self.pinned_count.get() - 1);
    }
}

/// Shared introspection state: window and element handle arenas.
pub(crate) struct IntrospectionState {
    pub windows: RefCell<SlotMap<ArenaIndex, TrackedWindow>>,
    pub element_handles: RefCell<SlotMap<ArenaIndex, TrackedElement>>,
    element_handle_clock: Cell<u64>,
    /// Reverse lookup into `element_handles`, so an element that is mentioned again
    /// keeps its handle. `ElementHandle` compares by pointer and doesn't hash, so
    /// entries are bucketed by a hint that equal elements share.
    element_handle_lookup: RefCell<HashMap<(u32, usize), Vec<ArenaIndex>>>,
    event_log: RefCell<VecDeque<proto::RecordedEvent>>,
    next_event_sequence: Cell<u64>,
    dropped_event_count: Cell<u64>,
    unknown_event_count: Cell<u64>,
    unknown_event_warned: Cell<bool>,
    recording_enabled: Cell<bool>,
    /// How many tracked elements have a live [`ElementPin`].
    pinned_count: Rc<Cell<usize>>,
    #[cfg(feature = "system-testing")]
    windows_generation: core::pin::Pin<Box<i_slint_core::Property<u32>>>,
    #[cfg(feature = "system-testing")]
    pub subscriptions: subscriptions::Subscriptions,
}

impl IntrospectionState {
    pub fn new() -> Self {
        Self {
            windows: Default::default(),
            element_handles: Default::default(),
            element_handle_clock: Default::default(),
            element_handle_lookup: Default::default(),
            event_log: Default::default(),
            next_event_sequence: Default::default(),
            dropped_event_count: Default::default(),
            unknown_event_count: Default::default(),
            unknown_event_warned: Cell::new(false),
            recording_enabled: Cell::new(false),
            pinned_count: Default::default(),
            #[cfg(feature = "system-testing")]
            windows_generation: Box::pin(Default::default()),
            #[cfg(feature = "system-testing")]
            subscriptions: Default::default(),
        }
    }

    pub fn add_window(&self, adapter: &Rc<dyn WindowAdapter>) {
        // A window shows again with a new component when the live preview recompiles.
        if self.window_handle_for_adapter(adapter).is_none() {
            self.windows
                .borrow_mut()
                .insert(TrackedWindow { window_adapter: Rc::downgrade(adapter) });
        }
        #[cfg(feature = "system-testing")]
        {
            let generation = self.windows_generation.as_ref();
            generation.set(generation.get_untracked().wrapping_add(1));
        }
    }

    /// Makes the calling binding re-evaluate when a window shows, or shows a new component.
    #[cfg(feature = "system-testing")]
    fn track_windows(&self) {
        self.windows_generation.as_ref().get();
    }

    /// Returns the root elements of the tracked windows that still show a component.
    fn window_root_elements(&self) -> Vec<ElementHandle> {
        let adapters: Vec<_> =
            self.windows.borrow().values().filter_map(|w| w.window_adapter.upgrade()).collect();
        adapters
            .iter()
            .filter_map(|adapter| WindowInner::from_pub(adapter.window()).try_component())
            .map(|item_tree| RootWrapper(&item_tree).root_element())
            .collect()
    }

    pub fn window_handles(&self) -> Vec<ArenaIndex> {
        self.windows
            .borrow()
            .iter()
            .filter(|(_, window)| window.window_adapter.strong_count() > 0)
            .map(|(index, _)| index)
            .collect()
    }

    fn window_handle_for_adapter(&self, adapter: &Rc<dyn WindowAdapter>) -> Option<ArenaIndex> {
        self.windows.borrow().iter().find_map(|(index, tracked)| {
            tracked
                .window_adapter
                .upgrade()
                .filter(|tracked_adapter| Rc::ptr_eq(tracked_adapter, adapter))
                .map(|_| index)
        })
    }

    pub fn window_adapter(
        &self,
        window_index: ArenaIndex,
    ) -> Result<Rc<dyn WindowAdapter>, String> {
        self.windows
            .borrow()
            .get(window_index)
            .ok_or_else(|| "Invalid window handle".to_string())?
            .window_adapter
            .upgrade()
            .ok_or_else(|| "Attempting to access deleted window".to_string())
    }

    /// Runs the instantiation pass on every tracked window.
    ///
    /// The pass materializes repeaters, conditionals and component containers.
    /// Introspection reads the item tree between events, where nothing else runs the pass.
    /// A model changed since the last event would otherwise report its old instances (#13223).
    /// Call this from a transport entry point, never from within a property evaluation.
    #[cfg(any(feature = "mcp", feature = "system-testing"))]
    pub fn ensure_windows_instantiated(&self) {
        // Collect first: the pass runs change handlers, which may re-enter `add_window`.
        let adapters: Vec<_> =
            self.windows.borrow().values().filter_map(|w| w.window_adapter.upgrade()).collect();
        for adapter in adapters {
            WindowInner::from_pub(adapter.window()).ensure_tree_instantiated();
        }
    }

    pub fn root_element_handle(&self, window_index: ArenaIndex) -> Result<ArenaIndex, String> {
        let adapter = self.window_adapter(window_index)?;
        let item_tree = WindowInner::from_pub(adapter.window())
            .try_component()
            .ok_or_else(|| NO_COMPONENT_MESSAGE.to_string())?;
        Ok(self.element_to_handle(RootWrapper(&item_tree).root_element()))
    }

    /// Returns the handle for `element`, minting one only if the element isn't
    /// tracked yet.
    ///
    /// Interning keeps a handle stable for as long as the element lives, so a client
    /// that re-queries doesn't fill the arena with duplicates of what it already has
    /// and evict its own live handles (#13243).
    pub fn element_to_handle(&self, element: ElementHandle) -> ArenaIndex {
        let hint = element.identity_hint();
        if let Some(hint) = hint
            && let Some(index) = self.tracked_handle(&element, hint)
        {
            return index;
        }

        let mut arena = self.element_handles.borrow_mut();
        let index = arena.insert(TrackedElement {
            element,
            pin: Default::default(),
            last_used: Cell::new(self.tick()),
        });
        if let Some(hint) = hint {
            self.element_handle_lookup.borrow_mut().entry(hint).or_default().push(index);
        }
        let unpinned = arena.len().saturating_sub(self.pinned_count.get());
        if unpinned > ELEMENT_HANDLE_CAP {
            let roots = self.window_root_elements();
            let mut candidates: Vec<(u64, ArenaIndex)> = arena
                .iter()
                .filter(|(_, tracked)| {
                    !tracked.is_pinned()
                        && !roots.iter().any(|root| root.is_same_element(&tracked.element))
                })
                .map(|(index, tracked)| (tracked.last_used.get(), index))
                .collect();
            let excess = (unpinned - ELEMENT_HANDLE_EVICTION_TARGET).min(candidates.len());
            if excess > 0 {
                candidates.select_nth_unstable_by_key(excess - 1, |(last_used, _)| *last_used);
            }
            for &(_, oldest) in &candidates[..excess] {
                if let Some(hint) = arena.remove(oldest).and_then(|t| t.element.identity_hint()) {
                    let mut lookup = self.element_handle_lookup.borrow_mut();
                    if let Some(bucket) = lookup.get_mut(&hint) {
                        bucket.retain(|candidate| *candidate != oldest);
                        if bucket.is_empty() {
                            lookup.remove(&hint);
                        }
                    }
                }
            }
        }
        index
    }

    /// Like [`Self::element_to_handle`], but eviction spares the handle
    /// for as long as the returned pin lives.
    /// Pinned handles don't count toward the cap.
    #[cfg_attr(not(feature = "system-testing"), allow(dead_code))]
    fn pin_element(&self, element: ElementHandle) -> (ArenaIndex, Rc<ElementPin>) {
        let index = self.element_to_handle(element);
        let arena = self.element_handles.borrow();
        let tracked = &arena[index];
        if let Some(pin) = tracked.pin.borrow().upgrade() {
            return (index, pin);
        }
        self.pinned_count.set(self.pinned_count.get() + 1);
        let pin = Rc::new(ElementPin {
            element: tracked.element.clone(),
            pinned_count: self.pinned_count.clone(),
        });
        *tracked.pin.borrow_mut() = Rc::downgrade(&pin);
        (index, pin)
    }

    /// How many handles one response can return before
    /// [`Self::element_to_handle`] evicts the earliest of them.
    #[cfg(feature = "system-testing")]
    fn handles_per_response(&self) -> usize {
        ELEMENT_HANDLE_EVICTION_TARGET.saturating_sub(self.window_root_elements().len())
    }

    fn tick(&self) -> u64 {
        bump(&self.element_handle_clock);
        self.element_handle_clock.get()
    }

    /// Returns the handle already tracking `element` and marks it used,
    /// dropping lookup entries whose slot was evicted or whose element is gone.
    fn tracked_handle(&self, element: &ElementHandle, hint: (u32, usize)) -> Option<ArenaIndex> {
        let arena = self.element_handles.borrow();
        let mut lookup = self.element_handle_lookup.borrow_mut();
        let bucket = lookup.get_mut(&hint)?;
        let mut tracked = None;
        bucket.retain(|candidate| match arena.get(*candidate) {
            Some(tracked_element) if tracked_element.element.is_valid() => {
                if tracked_element.element.is_same_element(element) {
                    tracked_element.last_used.set(self.tick());
                    tracked = Some(*candidate);
                }
                true
            }
            _ => false,
        });
        if bucket.is_empty() {
            lookup.remove(&hint);
        }
        tracked
    }

    pub fn element(&self, request: &str, index: ArenaIndex) -> Result<ElementHandle, String> {
        let element = self
            .element_handles
            .borrow()
            .get(index)
            .map(|tracked| {
                tracked.last_used.set(self.tick());
                tracked.element.clone()
            })
            .ok_or_else(|| format!("Invalid element handle for {request}"))?;
        if !element.is_valid() {
            self.element_handles.borrow_mut().remove(index);
            return Err(format!(
                "Element handle for {request} refers to element that was destroyed"
            ));
        }
        Ok(element)
    }

    pub fn find_elements_by_id(
        &self,
        window_index: ArenaIndex,
        elements_id: &str,
    ) -> Result<Vec<ElementHandle>, String> {
        let adapter = self.window_adapter(window_index)?;
        let window = adapter.window();
        let item_tree = WindowInner::from_pub(window).component();
        let root = RootWrapper(&item_tree);
        // Without debug info there are no ids to match, so report that rather than
        // an empty result that reads like "no such element" (#13225).
        if !root.root_element().has_debug_info() {
            return Err(crate::search_api::MISSING_DEBUG_INFO_MESSAGE.into());
        }
        Ok(ElementHandle::find_by_element_id(&root, elements_id).collect::<Vec<_>>())
    }

    pub fn take_snapshot(
        &self,
        window_index: ArenaIndex,
        image_mime_type: &str,
    ) -> Result<Vec<u8>, String> {
        let adapter = self.window_adapter(window_index)?;
        let window = adapter.window();
        let buffer =
            window.take_snapshot().map_err(|e| format!("Error grabbing window screenshot: {e}"))?;
        let format = if image_mime_type.is_empty() {
            image::ImageFormat::Png
        } else {
            image::ImageFormat::from_mime_type(image_mime_type).ok_or_else(|| {
                format!(
                    "Unsupported image format {image_mime_type} requested for window snapshotting"
                )
            })?
        };
        let mut encoded: Vec<u8> = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut encoded);
        image::write_buffer_with_format(
            &mut cursor,
            buffer.as_bytes(),
            buffer.width(),
            buffer.height(),
            image::ExtendedColorType::Rgba8,
            format,
        )
        .map_err(|e| format!("error encoding {image_mime_type} image after screenshot: {e}"))?;
        Ok(encoded)
    }

    pub fn dispatch_window_event(
        &self,
        window_index: ArenaIndex,
        event: i_slint_core::platform::WindowEvent,
    ) -> Result<(), String> {
        let adapter = self.window_adapter(window_index)?;
        let window = adapter.window();
        window.dispatch_event(event);
        Ok(())
    }

    pub fn record_window_event(
        &self,
        adapter: &Rc<dyn WindowAdapter>,
        event: &i_slint_core::platform::WindowEvent,
        result: i_slint_core::platform::WindowEventDispatchResult,
    ) {
        if !self.recording_enabled.get() {
            return;
        }

        let proto_event = match convert_window_event_to_proto(event) {
            Ok(e) => e,
            Err(UnknownEventVariant) => {
                // Log once per process; the counter carries the magnitude.
                if !self.unknown_event_warned.replace(true) {
                    eprintln!(
                        "MCP/systest event recorder: unknown WindowEvent variant {event:?} — \
                         conversion code is out of sync with i_slint_core::platform. \
                         Further occurrences are silent; see unknown_event_count."
                    );
                }
                bump(&self.unknown_event_count);
                return;
            }
        };

        let sequence = self.next_event_sequence.get();
        self.next_event_sequence.set(sequence.saturating_add(1));

        let timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
            .unwrap_or_default();

        self.push_recorded_event(proto::RecordedEvent {
            sequence,
            timestamp_ms,
            window_handle: self.window_handle_for_adapter(adapter).map(index_to_handle),
            event: Some(proto_event),
            result: convert_event_dispatch_result(result).into(),
        });
    }

    /// Push a recorded event, evicting the oldest entries until the log is
    /// strictly below `EVENT_LOG_CAP`. Each evicted entry bumps
    /// `dropped_event_count`. This is the single source of truth for the
    /// eviction policy; tests should drive eviction through this method.
    fn push_recorded_event(&self, event: proto::RecordedEvent) {
        let mut log = self.event_log.borrow_mut();
        while log.len() >= EVENT_LOG_CAP {
            log.pop_front();
            bump(&self.dropped_event_count);
        }
        log.push_back(event);
    }

    #[cfg(feature = "system-testing")]
    pub fn query_event_log(
        &self,
        window_index: Option<ArenaIndex>,
        since_sequence: u64,
        max_events: u64,
        clear_after_read: bool,
    ) -> proto::EventLogResponse {
        let max_events = if max_events == 0 { 200 } else { max_events.min(1000) } as usize;
        let events: Vec<_> = self
            .event_log
            .borrow()
            .iter()
            .filter(|event| event.sequence >= since_sequence)
            .filter(|event| {
                window_index.is_none_or(|window_index| {
                    event.window_handle.as_ref().is_some_and(|handle| {
                        handle_to_index(*handle)
                            .is_ok_and(|event_window| event_window == window_index)
                    })
                })
            })
            .take(max_events)
            .cloned()
            .collect();
        let next_sequence = events
            .last()
            .map(|event| event.sequence.saturating_add(1))
            .unwrap_or_else(|| self.next_event_sequence.get());
        let returned_sequences: std::collections::HashSet<u64> =
            events.iter().map(|event| event.sequence).collect();
        let response = proto::EventLogResponse {
            events,
            // Pass the next unread sequence number directly so callers can use
            // it as sinceSequence on the next poll without arithmetic.
            next_sequence,
            dropped_count: self.dropped_event_count.get(),
            unknown_event_count: self.unknown_event_count.get(),
        };
        if clear_after_read {
            self.event_log
                .borrow_mut()
                .retain(|event| !returned_sequences.contains(&event.sequence));
        }
        response
    }

    pub fn clear_event_log(&self) {
        self.event_log.borrow_mut().clear();
        self.dropped_event_count.set(0);
        self.unknown_event_count.set(0);
    }

    pub fn start_recording(&self) {
        self.clear_event_log();
        self.recording_enabled.set(true);
    }

    pub fn stop_recording(&self) -> proto::StopEventRecordingResponse {
        self.recording_enabled.set(false);
        let events: Vec<_> = self.event_log.borrow_mut().drain(..).collect();
        let dropped_count = self.dropped_event_count.replace(0);
        let unknown_event_count = self.unknown_event_count.replace(0);
        proto::StopEventRecordingResponse { events, dropped_count, unknown_event_count }
    }

    pub fn window_properties(
        &self,
        window_index: ArenaIndex,
    ) -> Result<proto::WindowPropertiesResponse, String> {
        let adapter = self.window_adapter(window_index)?;
        let window = adapter.window();
        Ok(proto::WindowPropertiesResponse {
            is_fullscreen: window.is_fullscreen(),
            is_maximized: window.is_maximized(),
            is_minimized: window.is_minimized(),
            size: Some(proto::PhysicalSize {
                width: window.size().width,
                height: window.size().height,
            }),
            position: Some(proto::PhysicalPosition {
                x: window.position().x,
                y: window.position().y,
            }),
            root_element_handle: Some(index_to_handle(self.root_element_handle(window_index)?)),
            scale_factor: window.scale_factor(),
        })
    }

    pub fn take_snapshot_response(
        &self,
        window_index: ArenaIndex,
        image_mime_type: &str,
    ) -> Result<proto::TakeSnapshotResponse, String> {
        let window_contents_as_encoded_image = self.take_snapshot(window_index, image_mime_type)?;
        Ok(proto::TakeSnapshotResponse { window_contents_as_encoded_image })
    }
}

/// Returned when a [`i_slint_core::platform::WindowEvent`] or
/// [`i_slint_core::platform::PointerEventButton`] variant has no proto mapping —
/// indicates the conversion code is out of date with the core enums.
#[derive(Debug)]
pub(crate) struct UnknownEventVariant;

pub(crate) fn convert_window_event_to_proto(
    event: &i_slint_core::platform::WindowEvent,
) -> Result<proto::WindowEvent, UnknownEventVariant> {
    use i_slint_core::platform::WindowEvent;
    use proto::window_event::Event;

    let event = match event {
        WindowEvent::PointerPressed { position, button } => {
            Event::PointerPressed(proto::PointerPressEvent {
                position: Some(proto::LogicalPosition { x: position.x, y: position.y }),
                button: convert_pointer_event_button_to_proto(*button)?.into(),
            })
        }
        WindowEvent::PointerReleased { position, button } => {
            Event::PointerReleased(proto::PointerReleaseEvent {
                position: Some(proto::LogicalPosition { x: position.x, y: position.y }),
                button: convert_pointer_event_button_to_proto(*button)?.into(),
            })
        }
        WindowEvent::PointerMoved { position } => Event::PointerMoved(proto::PointerMoveEvent {
            position: Some(proto::LogicalPosition { x: position.x, y: position.y }),
        }),
        WindowEvent::PointerScrolled { position, delta_x, delta_y } => {
            Event::PointerScrolled(proto::PointerScrolledEvent {
                position: Some(proto::LogicalPosition { x: position.x, y: position.y }),
                delta_x: *delta_x,
                delta_y: *delta_y,
            })
        }
        WindowEvent::PointerExited => Event::PointerExited(proto::PointerExitedEvent {}),
        WindowEvent::KeyPressed { text } => {
            Event::KeyPressed(proto::KeyPressedEvent { text: text.to_string() })
        }
        WindowEvent::KeyPressRepeated { text } => {
            Event::KeyPressRepeated(proto::KeyPressRepeatedEvent { text: text.to_string() })
        }
        WindowEvent::KeyReleased { text } => {
            Event::KeyReleased(proto::KeyReleasedEvent { text: text.to_string() })
        }
        WindowEvent::ScaleFactorChanged { scale_factor } => {
            Event::ScaleFactorChanged(proto::ScaleFactorChangedEvent {
                scale_factor: *scale_factor,
            })
        }
        WindowEvent::Resized { size } => Event::Resized(proto::ResizedEvent {
            size: Some(proto::LogicalSize { width: size.width, height: size.height }),
        }),
        WindowEvent::CloseRequested => Event::CloseRequested(proto::CloseRequestedEvent {}),
        WindowEvent::WindowActiveChanged(active) => {
            Event::WindowActiveChanged(proto::WindowActiveChangedEvent { active: *active })
        }
        // All current variants are covered above. This arm exists only because
        // WindowEvent is #[non_exhaustive]; future variants are reported as a bug
        // via record_window_event's unknown_event_count.
        #[allow(unreachable_patterns)]
        _ => return Err(UnknownEventVariant),
    };

    Ok(proto::WindowEvent { event: Some(event) })
}

fn convert_pointer_event_button_to_proto(
    button: i_slint_core::platform::PointerEventButton,
) -> Result<proto::PointerEventButton, UnknownEventVariant> {
    Ok(match button {
        i_slint_core::platform::PointerEventButton::Left => proto::PointerEventButton::Left,
        i_slint_core::platform::PointerEventButton::Right => proto::PointerEventButton::Right,
        i_slint_core::platform::PointerEventButton::Middle => proto::PointerEventButton::Middle,
        i_slint_core::platform::PointerEventButton::Back => proto::PointerEventButton::Back,
        i_slint_core::platform::PointerEventButton::Forward => proto::PointerEventButton::Forward,
        i_slint_core::platform::PointerEventButton::Other => proto::PointerEventButton::Other,
        // PointerEventButton is #[non_exhaustive]; future buttons surface as a bug
        // via record_window_event's unknown_event_count.
        #[allow(unreachable_patterns)]
        _ => return Err(UnknownEventVariant),
    })
}

fn convert_event_dispatch_result(
    result: i_slint_core::platform::WindowEventDispatchResult,
) -> proto::RecordedEventResult {
    match result {
        i_slint_core::platform::WindowEventDispatchResult::Accepted => {
            proto::RecordedEventResult::Accepted
        }
        i_slint_core::platform::WindowEventDispatchResult::Rejected => {
            proto::RecordedEventResult::Rejected
        }
        _ => unreachable!(),
    }
}

// ============================================================================
// Shared proto ↔ core conversion functions
// ============================================================================

fn type_names_and_ids(element: &ElementHandle) -> Vec<proto::ElementTypeNameAndId> {
    core::iter::once(proto::ElementTypeNameAndId {
        type_name: element.type_name().unwrap_or_default().into(),
        id: element.id().unwrap_or_default().into(),
    })
    .chain(element.bases().into_iter().flatten().map(|base_type_name| {
        proto::ElementTypeNameAndId { type_name: base_type_name.into(), id: "root".into() }
    }))
    .collect()
}

pub(crate) fn element_properties(element: &ElementHandle) -> proto::ElementPropertiesResponse {
    let testable_properties = testable_properties(element);
    let testable_properties_available = testable_properties.is_some();

    proto::ElementPropertiesResponse {
        type_names_and_ids: type_names_and_ids(element),
        accessible_label: element.accessible_label().map(|s| s.to_string()).unwrap_or_default(),
        accessible_value: element.accessible_value().unwrap_or_default().to_string(),
        accessible_value_maximum: element.accessible_value_maximum().unwrap_or_default(),
        accessible_value_minimum: element.accessible_value_minimum().unwrap_or_default(),
        accessible_value_step: element.accessible_value_step().unwrap_or_default(),
        accessible_description: element.accessible_description().unwrap_or_default().to_string(),
        accessible_checked: element.accessible_checked().unwrap_or_default(),
        accessible_checkable: element.accessible_checkable().unwrap_or_default(),
        size: {
            let sz = element.size();
            Some(proto::LogicalSize { width: sz.width, height: sz.height })
        },
        absolute_position: {
            let pos = element.absolute_position();
            Some(proto::LogicalPosition { x: pos.x, y: pos.y })
        },
        accessible_role: convert_to_proto_accessible_role(
            element.accessible_role().unwrap_or(i_slint_core::items::AccessibleRole::None),
        )
        .unwrap_or_default()
        .into(),
        computed_opacity: element.computed_opacity(),
        accessible_placeholder_text: element
            .accessible_placeholder_text()
            .unwrap_or_default()
            .to_string(),
        accessible_enabled: element.accessible_enabled().unwrap_or_default(),
        accessible_read_only: element.accessible_read_only().unwrap_or_default(),
        layout_kind: match element.layout_kind() {
            Some(LayoutKind::HorizontalLayout) => proto::LayoutKind::HorizontalLayout.into(),
            Some(LayoutKind::VerticalLayout) => proto::LayoutKind::VerticalLayout.into(),
            Some(LayoutKind::GridLayout) => proto::LayoutKind::GridLayout.into(),
            Some(LayoutKind::FlexboxLayout) => proto::LayoutKind::FlexboxLayout.into(),
            None => proto::LayoutKind::NotALayout.into(),
        },
        accessible_item_count: element.accessible_item_count().unwrap_or_default() as u32,
        accessible_item_index: element.accessible_item_index().unwrap_or_default() as u32,
        accessible_item_selected: element.accessible_item_selected().unwrap_or_default(),
        accessible_item_selectable: element.accessible_item_selectable().unwrap_or_default(),
        accessible_orientation: match element.accessible_orientation().unwrap_or_default() {
            crate::Orientation::Horizontal => proto::Orientation::Horizontal.into(),
            crate::Orientation::Vertical => proto::Orientation::Vertical.into(),
        },
        accessible_live_region: convert_to_proto_accessible_liveness(
            element.accessible_live_region().unwrap_or_default(),
        )
        .unwrap_or_default()
        .into(),
        testable_properties: testable_properties.unwrap_or_default(),
        testable_properties_available,
    }
}

/// `None` when the application carries no testable-property debug info.
fn testable_properties(element: &ElementHandle) -> Option<Vec<proto::TestableProperty>> {
    Some(
        element
            .testable_properties()?
            .into_iter()
            .map(|(name, type_name)| proto::TestableProperty {
                value: element.testable_property_value(&name).map(|v| v.to_string()),
                name: name.to_string(),
                type_name: type_name.to_string(),
            })
            .collect(),
    )
}

pub(crate) fn query_element_descendants(
    element: ElementHandle,
    query_stack: Vec<proto::ElementQueryInstruction>,
    find_all: bool,
) -> Result<Vec<ElementHandle>, String> {
    use proto::element_query_instruction::Instruction;
    let mut query = element.query_descendants();
    for instruction in query_stack {
        match instruction
            .instruction
            .ok_or_else(|| "empty element query instruction".to_string())?
        {
            Instruction::MatchDescendants(_) => {
                query = query.match_descendants();
            }
            Instruction::MatchElementId(id) => query = query.match_id(id),
            Instruction::MatchElementTypeName(type_name) => {
                query = query.match_type_name(type_name)
            }
            Instruction::MatchElementTypeNameOrBase(type_name_or_base) => {
                query = query.match_inherits(type_name_or_base)
            }
            Instruction::MatchElementAccessibleLabel(label) => {
                query = query.match_accessible_label(label)
            }
            Instruction::MatchElementAccessibleRole(role_i32) => {
                let role = proto::AccessibleRole::try_from(role_i32)
                    .map_err(|_| format!("invalid AccessibleRole value: {role_i32}"))?;
                query = query.match_accessible_role(
                    convert_from_proto_accessible_role(role)
                        .ok_or_else(|| "Unknown accessibility role".to_string())?,
                )
            }
        }
    }
    Ok(if find_all { query.find_all() } else { query.find_first().into_iter().collect() })
}

pub(crate) fn invoke_element_accessibility_action(
    element: &ElementHandle,
    action: proto::ElementAccessibilityAction,
) {
    match action {
        proto::ElementAccessibilityAction::Default => element.invoke_accessible_default_action(),
        proto::ElementAccessibilityAction::Increment => {
            element.invoke_accessible_increment_action()
        }
        proto::ElementAccessibilityAction::Decrement => {
            element.invoke_accessible_decrement_action()
        }
        proto::ElementAccessibilityAction::Expand => element.invoke_accessible_expand_action(),
        proto::ElementAccessibilityAction::Collapse => element.invoke_accessible_collapse_action(),
    }
}

pub(crate) fn convert_to_proto_accessible_role(
    role: i_slint_core::items::AccessibleRole,
) -> Option<proto::AccessibleRole> {
    Some(match role {
        i_slint_core::items::AccessibleRole::None => proto::AccessibleRole::Unknown,
        i_slint_core::items::AccessibleRole::Button => proto::AccessibleRole::Button,
        i_slint_core::items::AccessibleRole::Checkbox => proto::AccessibleRole::Checkbox,
        i_slint_core::items::AccessibleRole::Combobox => proto::AccessibleRole::Combobox,
        i_slint_core::items::AccessibleRole::Groupbox => proto::AccessibleRole::Groupbox,
        i_slint_core::items::AccessibleRole::List => proto::AccessibleRole::List,
        i_slint_core::items::AccessibleRole::Slider => proto::AccessibleRole::Slider,
        i_slint_core::items::AccessibleRole::Spinbox => proto::AccessibleRole::Spinbox,
        i_slint_core::items::AccessibleRole::Tab => proto::AccessibleRole::Tab,
        i_slint_core::items::AccessibleRole::TabList => proto::AccessibleRole::TabList,
        i_slint_core::items::AccessibleRole::Text => proto::AccessibleRole::Text,
        i_slint_core::items::AccessibleRole::Table => proto::AccessibleRole::Table,
        i_slint_core::items::AccessibleRole::Tree => proto::AccessibleRole::Tree,
        i_slint_core::items::AccessibleRole::ProgressIndicator => {
            proto::AccessibleRole::ProgressIndicator
        }
        i_slint_core::items::AccessibleRole::TextInput => proto::AccessibleRole::TextInput,
        i_slint_core::items::AccessibleRole::Switch => proto::AccessibleRole::Switch,
        i_slint_core::items::AccessibleRole::ListItem => proto::AccessibleRole::ListItem,
        i_slint_core::items::AccessibleRole::TabPanel => proto::AccessibleRole::TabPanel,
        i_slint_core::items::AccessibleRole::Image => proto::AccessibleRole::Image,
        i_slint_core::items::AccessibleRole::RadioButton => proto::AccessibleRole::RadioButton,
        i_slint_core::items::AccessibleRole::RadioGroup => proto::AccessibleRole::RadioGroup,
        i_slint_core::items::AccessibleRole::WindowTitleBar => {
            proto::AccessibleRole::WindowTitleBar
        }
        i_slint_core::items::AccessibleRole::MenuBar => proto::AccessibleRole::MenuBar,
        i_slint_core::items::AccessibleRole::Menu => proto::AccessibleRole::Menu,
        i_slint_core::items::AccessibleRole::MenuItem => proto::AccessibleRole::MenuItem,
        i_slint_core::items::AccessibleRole::Banner => proto::AccessibleRole::Banner,
        i_slint_core::items::AccessibleRole::Complementary => proto::AccessibleRole::Complementary,
        i_slint_core::items::AccessibleRole::ContentInfo => proto::AccessibleRole::ContentInfo,
        i_slint_core::items::AccessibleRole::Form => proto::AccessibleRole::Form,
        i_slint_core::items::AccessibleRole::Main => proto::AccessibleRole::Main,
        i_slint_core::items::AccessibleRole::Navigation => proto::AccessibleRole::Navigation,
        i_slint_core::items::AccessibleRole::Region => proto::AccessibleRole::Region,
        i_slint_core::items::AccessibleRole::Search => proto::AccessibleRole::Search,
        _ => return None,
    })
}

pub(crate) fn convert_to_proto_accessible_liveness(
    liveness: i_slint_core::items::AccessibleLiveness,
) -> Option<proto::AccessibleLiveness> {
    Some(match liveness {
        i_slint_core::items::AccessibleLiveness::Off => proto::AccessibleLiveness::Off,
        i_slint_core::items::AccessibleLiveness::Polite => proto::AccessibleLiveness::Polite,
        i_slint_core::items::AccessibleLiveness::Assertive => proto::AccessibleLiveness::Assertive,
        _ => return None,
    })
}

pub(crate) fn convert_from_proto_accessible_role(
    role: proto::AccessibleRole,
) -> Option<i_slint_core::items::AccessibleRole> {
    Some(match role {
        proto::AccessibleRole::Unknown => i_slint_core::items::AccessibleRole::None,
        proto::AccessibleRole::Button => i_slint_core::items::AccessibleRole::Button,
        proto::AccessibleRole::Checkbox => i_slint_core::items::AccessibleRole::Checkbox,
        proto::AccessibleRole::Combobox => i_slint_core::items::AccessibleRole::Combobox,
        proto::AccessibleRole::Groupbox => i_slint_core::items::AccessibleRole::Groupbox,
        proto::AccessibleRole::List => i_slint_core::items::AccessibleRole::List,
        proto::AccessibleRole::Slider => i_slint_core::items::AccessibleRole::Slider,
        proto::AccessibleRole::Spinbox => i_slint_core::items::AccessibleRole::Spinbox,
        proto::AccessibleRole::Tab => i_slint_core::items::AccessibleRole::Tab,
        proto::AccessibleRole::TabList => i_slint_core::items::AccessibleRole::TabList,
        proto::AccessibleRole::Text => i_slint_core::items::AccessibleRole::Text,
        proto::AccessibleRole::Table => i_slint_core::items::AccessibleRole::Table,
        proto::AccessibleRole::Tree => i_slint_core::items::AccessibleRole::Tree,
        proto::AccessibleRole::ProgressIndicator => {
            i_slint_core::items::AccessibleRole::ProgressIndicator
        }
        proto::AccessibleRole::TextInput => i_slint_core::items::AccessibleRole::TextInput,
        proto::AccessibleRole::Switch => i_slint_core::items::AccessibleRole::Switch,
        proto::AccessibleRole::ListItem => i_slint_core::items::AccessibleRole::ListItem,
        proto::AccessibleRole::TabPanel => i_slint_core::items::AccessibleRole::TabPanel,
        proto::AccessibleRole::Image => i_slint_core::items::AccessibleRole::Image,
        proto::AccessibleRole::RadioButton => i_slint_core::items::AccessibleRole::RadioButton,
        proto::AccessibleRole::RadioGroup => i_slint_core::items::AccessibleRole::RadioGroup,
        proto::AccessibleRole::WindowTitleBar => {
            i_slint_core::items::AccessibleRole::WindowTitleBar
        }
        proto::AccessibleRole::MenuBar => i_slint_core::items::AccessibleRole::MenuBar,
        proto::AccessibleRole::Menu => i_slint_core::items::AccessibleRole::Menu,
        proto::AccessibleRole::MenuItem => i_slint_core::items::AccessibleRole::MenuItem,
        proto::AccessibleRole::Banner => i_slint_core::items::AccessibleRole::Banner,
        proto::AccessibleRole::Complementary => i_slint_core::items::AccessibleRole::Complementary,
        proto::AccessibleRole::ContentInfo => i_slint_core::items::AccessibleRole::ContentInfo,
        proto::AccessibleRole::Form => i_slint_core::items::AccessibleRole::Form,
        proto::AccessibleRole::Main => i_slint_core::items::AccessibleRole::Main,
        proto::AccessibleRole::Navigation => i_slint_core::items::AccessibleRole::Navigation,
        proto::AccessibleRole::Region => i_slint_core::items::AccessibleRole::Region,
        proto::AccessibleRole::Search => i_slint_core::items::AccessibleRole::Search,
    })
}

pub(crate) fn convert_pointer_event_button(
    button: proto::PointerEventButton,
) -> i_slint_core::platform::PointerEventButton {
    match button {
        proto::PointerEventButton::Left => i_slint_core::platform::PointerEventButton::Left,
        proto::PointerEventButton::Right => i_slint_core::platform::PointerEventButton::Right,
        proto::PointerEventButton::Middle => i_slint_core::platform::PointerEventButton::Middle,
        proto::PointerEventButton::Back => i_slint_core::platform::PointerEventButton::Back,
        proto::PointerEventButton::Forward => i_slint_core::platform::PointerEventButton::Forward,
        proto::PointerEventButton::Other => i_slint_core::platform::PointerEventButton::Other,
    }
}

// ============================================================================
// Index ↔ handle conversion
// ============================================================================

pub(crate) fn index_to_handle(index: ArenaIndex) -> proto::Handle {
    let ffi = index.data().as_ffi();
    proto::Handle { index: ffi & 0xffff_ffff, generation: ffi >> 32 }
}

pub(crate) fn handle_to_index(handle: proto::Handle) -> Result<ArenaIndex, String> {
    if handle.index > u64::from(u32::MAX) || handle.generation > u64::from(u32::MAX) {
        return Err("Invalid handle".to_string());
    }

    let ffi = (handle.generation << 32) | handle.index;
    let index: ArenaIndex = KeyData::from_ffi(ffi).into();

    // Reject malformed handles instead of accepting slotmap's normalization.
    if index.data().as_ffi() != ffi {
        return Err("Invalid handle".to_string());
    }

    Ok(index)
}

// ============================================================================
// Shared dispatch functions used by both transports
// ============================================================================

pub(crate) mod dispatch {
    use super::{
        ArenaIndex, IntrospectionState, convert_pointer_event_button, index_to_handle,
        invoke_element_accessibility_action, proto,
    };

    pub(crate) fn list_windows(state: &IntrospectionState) -> proto::WindowListResponse {
        proto::WindowListResponse {
            window_handles: state.window_handles().into_iter().map(index_to_handle).collect(),
        }
    }

    pub(crate) fn window_properties(
        state: &IntrospectionState,
        window: ArenaIndex,
    ) -> Result<proto::WindowPropertiesResponse, String> {
        state.window_properties(window)
    }

    pub(crate) fn find_elements_by_id(
        state: &IntrospectionState,
        window: ArenaIndex,
        elements_id: &str,
    ) -> Result<proto::ElementsResponse, String> {
        let elements = state.find_elements_by_id(window, elements_id)?;
        Ok(proto::ElementsResponse {
            element_handles: elements
                .into_iter()
                .map(|e| index_to_handle(state.element_to_handle(e)))
                .collect(),
        })
    }

    pub(crate) fn element_properties(
        state: &IntrospectionState,
        element: ArenaIndex,
    ) -> Result<proto::ElementPropertiesResponse, String> {
        let element = state.element("element_properties", element)?;
        Ok(super::element_properties(&element))
    }

    pub(crate) fn query_element_descendants(
        state: &IntrospectionState,
        element: ArenaIndex,
        query_stack: Vec<proto::ElementQueryInstruction>,
        find_all: bool,
    ) -> Result<proto::ElementQueryResponse, String> {
        let element = state.element("query_element_descendants", element)?;
        let results = super::query_element_descendants(element, query_stack, find_all)?;
        Ok(proto::ElementQueryResponse {
            element_handles: results
                .into_iter()
                .map(|e| index_to_handle(state.element_to_handle(e)))
                .collect(),
        })
    }

    pub(crate) fn take_snapshot(
        state: &IntrospectionState,
        window: ArenaIndex,
        image_mime_type: &str,
    ) -> Result<proto::TakeSnapshotResponse, String> {
        state.take_snapshot_response(window, image_mime_type)
    }

    #[cfg(feature = "system-testing")]
    pub(crate) fn elements_at_position(
        state: &IntrospectionState,
        window: ArenaIndex,
        position: proto::LogicalPosition,
    ) -> Result<proto::ElementsAtPositionResponse, String> {
        use super::{ElementHandle, ElementRoot, NO_COMPONENT_MESSAGE, RootWrapper, WindowInner};
        state.ensure_windows_instantiated();
        let adapter = state.window_adapter(window)?;
        let root = WindowInner::from_pub(adapter.window())
            .try_component()
            .ok_or_else(|| NO_COMPONENT_MESSAGE.to_string())?;
        if !RootWrapper(&root).root_element().has_debug_info() {
            return Err(crate::search_api::MISSING_DEBUG_INFO_MESSAGE.into());
        }
        let elements = ElementHandle::elements_at_position(
            &adapter,
            i_slint_core::api::LogicalPosition::new(position.x, position.y),
        );
        let limit = state.handles_per_response();
        Ok(proto::ElementsAtPositionResponse {
            truncated: elements.len() > limit,
            elements: elements
                .into_iter()
                .take(limit)
                .map(|element| {
                    let bounds = element.absolute_bounds();
                    let origin = i_slint_core::lengths::logical_position_to_api(bounds.origin);
                    let size = i_slint_core::lengths::logical_size_to_api(bounds.size);
                    proto::ElementAtPosition {
                        handle: Some(index_to_handle(state.element_to_handle(element))),
                        bounds_origin: Some(proto::LogicalPosition { x: origin.x, y: origin.y }),
                        bounds_size: Some(proto::LogicalSize {
                            width: size.width,
                            height: size.height,
                        }),
                    }
                })
                .collect(),
        })
    }

    #[cfg(feature = "system-testing")]
    pub(crate) fn element_ancestors(
        state: &IntrospectionState,
        element: ArenaIndex,
    ) -> Result<proto::ElementsResponse, String> {
        state.ensure_windows_instantiated();
        let mut topmost = state.element("get_element_ancestors", element)?;
        let mut ancestors = Vec::new();
        while let Some(parent) = topmost.parent_element() {
            ancestors.push(parent.clone());
            topmost = parent;
        }
        if !state.window_root_elements().iter().any(|root| root.is_same_element(&topmost)) {
            return Err("The element is under no window root".into());
        }
        Ok(proto::ElementsResponse {
            element_handles: ancestors
                .into_iter()
                .rev()
                .map(|ancestor| index_to_handle(state.element_to_handle(ancestor)))
                .collect(),
        })
    }

    #[cfg(feature = "system-testing")]
    pub(crate) fn event_log(
        state: &IntrospectionState,
        window: Option<ArenaIndex>,
        since_sequence: u64,
        max_events: u64,
        clear_after_read: bool,
    ) -> proto::EventLogResponse {
        state.query_event_log(window, since_sequence, max_events, clear_after_read)
    }

    #[cfg(feature = "system-testing")]
    pub(crate) fn clear_event_log(state: &IntrospectionState) -> proto::ClearEventLogResponse {
        state.clear_event_log();
        proto::ClearEventLogResponse {}
    }

    pub(crate) fn start_event_recording(
        state: &IntrospectionState,
    ) -> proto::StartEventRecordingResponse {
        state.start_recording();
        proto::StartEventRecordingResponse {}
    }

    pub(crate) fn stop_event_recording(
        state: &IntrospectionState,
    ) -> proto::StopEventRecordingResponse {
        state.stop_recording()
    }

    pub(crate) fn invoke_accessibility_action(
        state: &IntrospectionState,
        element: ArenaIndex,
        action: proto::ElementAccessibilityAction,
    ) -> Result<(), String> {
        let element = state.element("invoke_accessibility_action", element)?;
        invoke_element_accessibility_action(&element, action);
        Ok(())
    }

    pub(crate) fn set_accessible_value(
        state: &IntrospectionState,
        element: ArenaIndex,
        value: String,
    ) -> Result<(), String> {
        let element = state.element("set_accessible_value", element)?;
        element.set_accessible_value(value);
        Ok(())
    }

    pub(crate) async fn click(
        state: &IntrospectionState,
        element: ArenaIndex,
        action: proto::ClickAction,
        button: proto::PointerEventButton,
        modifiers: Option<proto::KeyboardModifiers>,
    ) -> Result<(), String> {
        let element = state.element("click", element)?;
        let _modifiers = super::HeldModifiers::hold(
            element.window_adapter().ok_or_else(|| "element has no window".to_string())?,
            modifiers.as_ref(),
        );
        let button = convert_pointer_event_button(button);
        match action {
            proto::ClickAction::SingleClick => element.single_click(button).await,
            proto::ClickAction::DoubleClick => element.double_click(button).await,
        }
        Ok(())
    }

    /// Move the pointer to an element's center without pressing any button.
    ///
    /// `click` and `drag` both press, so hover-only behavior cannot be reached
    /// through them.
    #[cfg(feature = "mcp")]
    pub(crate) fn move_pointer_to_element(
        state: &IntrospectionState,
        element: ArenaIndex,
        modifiers: Option<&proto::KeyboardModifiers>,
    ) -> Result<(), String> {
        let element = state.element("move_pointer", element)?;
        let position = element.absolute_center();
        let window_adapter =
            element.window_adapter().ok_or_else(|| "element has no window".to_string())?;
        let _modifiers = super::HeldModifiers::hold(window_adapter.clone(), modifiers);
        window_adapter
            .window()
            .dispatch_event(i_slint_core::platform::WindowEvent::PointerMoved { position });
        Ok(())
    }

    /// Send a wheel event over an element's center.
    #[cfg(feature = "mcp")]
    pub(crate) fn scroll_element(
        state: &IntrospectionState,
        element: ArenaIndex,
        delta_x: f32,
        delta_y: f32,
        modifiers: Option<&proto::KeyboardModifiers>,
    ) -> Result<(), String> {
        let element = state.element("scroll_element", element)?;
        let window_adapter =
            element.window_adapter().ok_or_else(|| "element has no window".to_string())?;
        let _modifiers = super::HeldModifiers::hold(window_adapter.clone(), modifiers);
        element.scroll(delta_x, delta_y);
        Ok(())
    }

    pub(crate) async fn drag(
        state: &IntrospectionState,
        element: ArenaIndex,
        target: proto::LogicalPosition,
        button: proto::PointerEventButton,
        modifiers: Option<proto::KeyboardModifiers>,
    ) -> Result<(), String> {
        let element = state.element("drag", element)?;
        let _modifiers = super::HeldModifiers::hold(
            element.window_adapter().ok_or_else(|| "element has no window".to_string())?,
            modifiers.as_ref(),
        );
        let button = convert_pointer_event_button(button);
        let target = i_slint_core::api::LogicalPosition::new(target.x, target.y);
        element.drag(target, button).await;
        Ok(())
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
fn window_adapter_for_test(app: &impl slint::ComponentHandle) -> std::rc::Rc<dyn WindowAdapter> {
    WindowInner::from_pub(app.window()).window_adapter()
}

#[test]
fn test_element_handle_is_interned() {
    crate::init_no_event_loop();
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window { width: 100px; height: 50px; }
    }
    let app = App::new().unwrap();
    let adapter = window_adapter_for_test(&app);
    let state = IntrospectionState::new();

    state.add_window(&adapter);
    let root = state.root_element_handle(state.window_handles()[0]).unwrap();
    let item_tree = WindowInner::from_pub(adapter.window()).component();

    assert_eq!(
        state.element_to_handle(RootWrapper(&item_tree).root_element()),
        root,
        "the same element was given two handles"
    );
    assert_eq!(state.element_handles.borrow().len(), 1);
}

#[test]
fn test_query_element_descendants_by_accessible_label() {
    use crate::ElementRoot;
    use proto::element_query_instruction::Instruction;

    crate::init_no_event_loop();
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            VerticalLayout {
                Text { text: "hello"; }
                Text { text: "world"; }
            }
        }
    }
    let app = App::new().unwrap();

    let instruction = proto::ElementQueryInstruction {
        instruction: Some(Instruction::MatchElementAccessibleLabel("world".into())),
    };
    let results = query_element_descendants(app.root_element(), vec![instruction], true).unwrap();
    assert_eq!(results.len(), 1);
}

#[test]
fn test_window_shown_again_has_the_new_root() {
    crate::init_no_event_loop();
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window { width: 100px; height: 50px; }
    }
    let first = App::new().unwrap();
    let second = App::new().unwrap();
    let adapter = window_adapter_for_test(&first);
    let state = IntrospectionState::new();
    state.add_window(&adapter);
    let window = state.window_handles()[0];
    let old_root = state.root_element_handle(window).unwrap();

    let new_tree = WindowInner::from_pub(second.window()).component();
    WindowInner::from_pub(adapter.window()).set_component(&new_tree);
    state.add_window(&adapter);

    assert_eq!(state.windows.borrow().len(), 1);
    assert_eq!(state.window_handles(), [window]);
    let new_root = state.root_element_handle(window).unwrap();
    assert_ne!(new_root, old_root);
    assert!(
        state
            .element("test", new_root)
            .unwrap()
            .is_same_element(&RootWrapper(&new_tree).root_element())
    );
}

#[test]
fn test_element_handle_differs_per_element() {
    crate::init_no_event_loop();
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window { width: 100px; height: 50px; }
    }
    let first = App::new().unwrap();
    let second = App::new().unwrap();
    let state = IntrospectionState::new();

    state.add_window(&window_adapter_for_test(&first));
    state.add_window(&window_adapter_for_test(&second));

    let roots: Vec<_> = state
        .window_handles()
        .into_iter()
        .map(|window| state.root_element_handle(window).unwrap())
        .collect();
    assert_ne!(roots[0], roots[1]);
    assert_eq!(state.element_handles.borrow().len(), 2);
}

#[test]
fn test_element_handle_is_recreated_after_eviction() {
    crate::init_no_event_loop();
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window { width: 100px; height: 50px; }
    }
    let app = App::new().unwrap();
    let adapter = window_adapter_for_test(&app);
    let state = IntrospectionState::new();
    state.add_window(&adapter);
    let evicted = state.root_element_handle(state.window_handles()[0]).unwrap();

    state.element_handles.borrow_mut().remove(evicted);
    let item_tree = WindowInner::from_pub(adapter.window()).component();
    let recreated = state.element_to_handle(RootWrapper(&item_tree).root_element());

    assert_ne!(recreated, evicted, "the evicted slot was handed out again");
    assert_eq!(state.element_handles.borrow().len(), 1);
}

#[test]
fn test_element_handle_mentioned_again_survives_eviction() {
    assert_kept_handle_survives_eviction(|state, kept, handle| {
        assert_eq!(state.element_to_handle(kept.clone()), handle);
    });
}

#[test]
fn test_element_handle_used_in_a_request_survives_eviction() {
    assert_kept_handle_survives_eviction(|state, _, handle| {
        state.element("test", handle).unwrap();
    });
}

#[test]
fn test_element_handle_just_returned_survives_eviction() {
    crate::init_no_event_loop();
    let state = IntrospectionState::new();
    let mut windows = Vec::new();
    let mut minted = 0;
    // Fill the arena to just under the cap with handles a client mentioned twice.
    // A new handle is then the most recently used only because minting it counts as a use.
    while state.element_handles.borrow().len() + 200 < ELEMENT_HANDLE_CAP {
        let app = hundred_rectangles::App::new().unwrap();
        minted += mention_window(&state, &app).len();
        mention_window(&state, &app);
        windows.push(app);
    }
    for _ in 0..2 {
        let app = hundred_rectangles::App::new().unwrap();
        let handles = mention_window(&state, &app);
        minted += handles.len();
        windows.push(app);
        let arena = state.element_handles.borrow();
        assert!(
            handles.iter().all(|handle| arena.contains_key(*handle)),
            "a handle the walk had just returned was evicted"
        );
    }
    let kept = state.element_handles.borrow().len();
    assert!(kept < minted && kept <= ELEMENT_HANDLE_CAP, "{kept} of {minted} handles kept");
}

/// Each round uses the kept element's handle through `use_kept`,
/// then mentions every element of a new window.
/// That's how a client walks a window whose rows are rebuilt between walks.
#[cfg(test)]
fn assert_kept_handle_survives_eviction(
    use_kept: impl Fn(&IntrospectionState, &ElementHandle, ArenaIndex),
) {
    crate::init_no_event_loop();
    let state = IntrospectionState::new();
    let kept_app = hundred_rectangles::App::new().unwrap();
    let kept = crate::ElementHandle::find_by_element_id(&kept_app, "App::kept").next().unwrap();
    let handle = state.element_to_handle(kept.clone());

    let mut others = Vec::new();
    for round in 0..ELEMENT_HANDLE_CAP / 100 + 10 {
        use_kept(&state, &kept, handle);
        let app = hundred_rectangles::App::new().unwrap();
        mention_window(&state, &app);
        others.push(app);
        assert!(
            state.element_handles.borrow().contains_key(handle),
            "round {round}: the kept element's handle was evicted while in use"
        );
    }
}

/// Mentions every element of `app`, as a walk of its tree does.
#[cfg(test)]
fn mention_window(state: &IntrospectionState, app: &hundred_rectangles::App) -> Vec<ArenaIndex> {
    let tree = WindowInner::from_pub(slint::ComponentHandle::window(app)).component();
    let elements = RootWrapper(&tree).root_element().query_descendants().find_all();
    assert!(elements.len() > 100, "only {} elements to mention", elements.len());
    elements.into_iter().map(|element| state.element_to_handle(element)).collect()
}

#[cfg(test)]
mod hundred_rectangles {
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            width: 100px;
            height: 50px;
            kept := Rectangle { background: blue; }
            for _ in 100: Rectangle { background: red; }
        }
    }
}

#[cfg(all(test, feature = "system-testing"))]
mod element_children_tests {
    use super::*;

    slint::slint! {
        #[edition = "1.20"]
        component Card inherits Rectangle {
            label := Text { text: "card"; }
        }
        export component App inherits Window {
            width: 100px;
            height: 100px;
            in property <int> row-count: 2;
            card := Card {
                for i in row-count: row := Text { text: i; }
            }
            hidden := Rectangle {
                x: 200px;
                hidden-child := Rectangle { background: red; }
            }
            wrapped := Rectangle {
                clip: true;
                opacity: 0.5;
                visible: row-count > 0;
                wrapped-child := Rectangle { }
            }
            popup := PopupWindow {
                popup-text := Text { text: "popup"; }
            }
            public function show-popup() { popup.show(); }
            public function close-popup() { popup.close(); }
        }
    }

    fn app_with_state() -> (App, Rc<IntrospectionState>) {
        crate::init_no_event_loop();
        let app = App::new().unwrap();
        let state = Rc::new(IntrospectionState::new());
        state.add_window(&window_adapter_for_test(&app));
        (app, state)
    }

    fn children(
        state: &Rc<IntrospectionState>,
        parent: Option<ArenaIndex>,
    ) -> proto::GetElementChildrenResponse {
        let response = subscriptions::element_children(state, parent, None).unwrap();
        assert!(response.debug_info_available);
        assert_eq!(response.subscription_id, 0);
        response
    }

    /// Returns the qualified id of each child, or its type name when it has no id.
    fn names(response: &proto::GetElementChildrenResponse) -> Vec<String> {
        response
            .children
            .iter()
            .map(|child| {
                let name = &child.type_names_and_ids[0];
                if name.id.is_empty() { name.type_name.clone() } else { name.id.clone() }
            })
            .collect()
    }

    /// Returns the handle of the child with the qualified `id`.
    fn child(response: &proto::GetElementChildrenResponse, id: &str) -> ArenaIndex {
        let child = response.children.iter().find(|child| child.type_names_and_ids[0].id == id);
        handle_to_index(child.unwrap().handle.unwrap()).unwrap()
    }

    #[test]
    fn lists_window_roots_without_a_handle() {
        let (_app, state) = app_with_state();
        let roots = children(&state, None);
        assert_eq!(names(&roots), ["App::root"]);
        assert!(roots.children[0].has_children);
    }

    #[test]
    fn lists_one_level_with_clipped_away_elements() {
        let (_app, state) = app_with_state();
        let root = child(&children(&state, None), "App::root");
        let root_children = children(&state, Some(root));
        assert_eq!(names(&root_children), ["App::card", "App::hidden", "App::wrapped"]);
        assert!(!root_children.truncated);

        let hidden = children(&state, Some(child(&root_children, "App::hidden")));
        assert_eq!(names(&hidden), ["App::hidden-child"]);
        assert!(!hidden.children[0].has_children);

        let card = children(&state, Some(child(&root_children, "App::card")));
        assert_eq!(names(&card), ["Card::label", "App::row", "App::row"]);
    }

    #[test]
    fn skips_items_the_compiler_synthesized() {
        let (_app, state) = app_with_state();
        let root = child(&children(&state, None), "App::root");
        let wrapped = children(&state, Some(child(&children(&state, Some(root)), "App::wrapped")));
        assert_eq!(names(&wrapped), ["App::wrapped-child"]);
    }

    #[test]
    fn lists_popup_under_its_parent() {
        let (app, state) = app_with_state();
        app.invoke_show_popup();
        let root = child(&children(&state, None), "App::root");
        let root_children = children(&state, Some(root));
        assert!(names(&root_children).contains(&"App::popup".into()));
        let popup = children(&state, Some(child(&root_children, "App::popup")));
        assert_eq!(names(&popup), ["App::popup-text"]);
    }

    #[test]
    fn leaves_out_windows_whose_component_was_dropped() {
        crate::init_no_event_loop();
        let state = Rc::new(IntrospectionState::new());
        let first = App::new().unwrap();
        state.add_window(&window_adapter_for_test(&first));
        let first_window = state.window_handles()[0];
        drop(first);
        let second = App::new().unwrap();
        state.add_window(&window_adapter_for_test(&second));

        assert_eq!(state.window_handles().len(), 1);
        assert_eq!(names(&children(&state, None)), ["App::root"]);
        assert_eq!(
            state.window_adapter(first_window).err().unwrap(),
            "Attempting to access deleted window"
        );
    }

    /// Returns the handle of the first element with the qualified `id`,
    /// and the path to it that walking the element tree down from the roots finds.
    fn path_to(state: &Rc<IntrospectionState>, id: &str) -> (ArenaIndex, Vec<ArenaIndex>) {
        fn find(
            state: &Rc<IntrospectionState>,
            parent: Option<ArenaIndex>,
            id: &str,
            path: &mut Vec<ArenaIndex>,
        ) -> Option<ArenaIndex> {
            for child in children(state, parent).children {
                let handle = handle_to_index(child.handle.unwrap()).unwrap();
                if child.type_names_and_ids[0].id == id {
                    return Some(handle);
                }
                path.push(handle);
                if let Some(found) = find(state, Some(handle), id, path) {
                    return Some(found);
                }
                path.pop();
            }
            None
        }
        let mut path = Vec::new();
        let element = find(state, None, id, &mut path).unwrap();
        (element, path)
    }

    fn ancestors(
        state: &IntrospectionState,
        element: ArenaIndex,
    ) -> Result<Vec<ArenaIndex>, String> {
        Ok(dispatch::element_ancestors(state, element)?
            .element_handles
            .into_iter()
            .map(|handle| handle_to_index(handle).unwrap())
            .collect())
    }

    #[test]
    fn ancestors_follow_the_element_tree() {
        let (app, state) = app_with_state();
        app.invoke_show_popup();
        for id in [
            "App::hidden-child",
            "Card::label",
            "App::row",
            "App::wrapped-child",
            "App::popup-text",
        ] {
            let (element, path) = path_to(&state, id);
            assert_eq!(path.len(), 2, "{id}");
            assert_eq!(ancestors(&state, element).unwrap(), path, "{id}");
        }
    }

    #[test]
    fn a_window_root_has_no_ancestors() {
        let (_app, state) = app_with_state();
        let (root, _) = path_to(&state, "App::root");
        assert_eq!(ancestors(&state, root).unwrap(), []);
    }

    #[test]
    fn ancestors_of_a_destroyed_element_fail() {
        let (app, state) = app_with_state();
        let (row, _) = path_to(&state, "App::row");
        app.set_row_count(0);
        state.ensure_windows_instantiated();
        assert_eq!(
            ancestors(&state, row).unwrap_err(),
            "Element handle for get_element_ancestors refers to element that was destroyed"
        );
    }

    #[test]
    fn ancestors_of_an_element_in_a_closed_popup_fail() {
        let (app, state) = app_with_state();
        app.invoke_show_popup();
        let (popup_text, _) = path_to(&state, "App::popup-text");
        app.invoke_close_popup();
        assert_eq!(
            ancestors(&state, popup_text).unwrap_err(),
            "Element handle for get_element_ancestors refers to element that was destroyed"
        );
    }

    #[test]
    fn ancestors_of_an_element_no_window_shows_fail() {
        let (_app, state) = app_with_state();
        let untracked = App::new().unwrap();
        let label = ElementHandle::find_by_element_id(&untracked, "Card::label").next().unwrap();
        let label = state.element_to_handle(label);
        assert_eq!(ancestors(&state, label).unwrap_err(), "The element is under no window root");
    }

    #[test]
    fn returns_no_handle_it_evicted() {
        crate::init_no_event_loop();
        let state = Rc::new(IntrospectionState::new());
        // Older handles, so that minting the response's handles evicts.
        let elsewhere: Vec<_> = (0..30).map(|_| hundred_rectangles::App::new().unwrap()).collect();
        for app in &elsewhere {
            mention_window(&state, app);
        }
        let app = App::new().unwrap();
        app.set_row_count(ELEMENT_HANDLE_CAP as i32);
        state.add_window(&window_adapter_for_test(&app));
        let root = child(&children(&state, None), "App::root");
        let card = child(&children(&state, Some(root)), "App::card");

        let response = children(&state, Some(card));
        for child in &response.children {
            state.element("test", handle_to_index(child.handle.unwrap()).unwrap()).unwrap();
        }
        assert!(response.truncated);
        assert_eq!(response.children.len(), state.handles_per_response());
        drop(elsewhere);
    }
}

#[cfg(all(test, feature = "system-testing"))]
mod elements_at_position_tests {
    use super::*;

    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            width: 100px;
            height: 100px;
            below := Rectangle { x: 0; y: 0; width: 50px; height: 50px; background: red; }
            above := Rectangle { x: 25px; y: 25px; width: 50px; height: 50px; background: blue; }
            rotated := Rectangle {
                x: 70px;
                y: 10px;
                width: 20px;
                height: 20px;
                transform-rotation: 45deg;
                background: green;
            }
            clipper := Rectangle {
                x: 0;
                y: 80px;
                width: 20px;
                height: 20px;
                clip: true;
                opacity: 0.5;
                clipped := Rectangle { x: 10px; y: 0; width: 30px; height: 10px; }
            }
            shadow-parent := Rectangle {
                x: 80px;
                y: 40px;
                width: 10px;
                height: 10px;
                shadowed := Rectangle {
                    x: 12px;
                    y: 0;
                    width: 5px;
                    height: 5px;
                    background: green;
                    drop-shadow-blur: 2px;
                    drop-shadow-color: black;
                }
            }
            rounded := Rectangle {
                x: 80px;
                y: 60px;
                width: 20px;
                height: 20px;
                clip: true;
                border-width: 2px;
                border-radius: 10px;
                rounded-child := Rectangle { width: 100%; height: 100%; }
            }
            collapsed := Rectangle {
                x: 80px;
                y: 85px;
                width: 10px;
                height: 10px;
                transform-scale: 0;
                Rectangle { }
            }
            transparent := Rectangle { x: 50px; y: 80px; width: 10px; height: 10px; opacity: 0; }
            invisible := Rectangle {
                x: 70px;
                y: 80px;
                width: 10px;
                height: 10px;
                visible: false;
            }
            popup := PopupWindow {
                x: 5px;
                y: 5px;
                width: 30px;
                height: 30px;
                popup-text := Text { x: 0; y: 0; width: 30px; height: 30px; text: "popup"; }
            }
            public function show-popup() { popup.show(); }
        }
    }

    fn app_with_state() -> (App, Rc<IntrospectionState>, ArenaIndex) {
        crate::init_no_event_loop();
        let app = App::new().unwrap();
        let state = Rc::new(IntrospectionState::new());
        state.add_window(&window_adapter_for_test(&app));
        let window = state.window_handles()[0];
        (app, state, window)
    }

    fn elements_at(
        state: &IntrospectionState,
        window: ArenaIndex,
        x: f32,
        y: f32,
    ) -> proto::ElementsAtPositionResponse {
        dispatch::elements_at_position(state, window, proto::LogicalPosition { x, y }).unwrap()
    }

    /// Returns the qualified id of each element at the position.
    fn ids_at(state: &IntrospectionState, window: ArenaIndex, x: f32, y: f32) -> Vec<String> {
        let response = elements_at(state, window, x, y);
        assert!(!response.truncated);
        response
            .elements
            .iter()
            .map(|element| {
                let element = state
                    .element("test", handle_to_index(element.handle.unwrap()).unwrap())
                    .unwrap();
                element.id().unwrap_or_default().to_string()
            })
            .collect()
    }

    #[test]
    fn lists_overlapping_elements_topmost_first() {
        let (_app, state, window) = app_with_state();
        assert_eq!(ids_at(&state, window, 30., 30.), ["App::above", "App::below", "App::root"]);
        assert_eq!(ids_at(&state, window, 10., 10.), ["App::below", "App::root"]);
        assert_eq!(ids_at(&state, window, 99., 99.), ["App::root"]);
        assert!(ids_at(&state, window, 101., 50.).is_empty());
    }

    #[test]
    fn hits_the_transformed_shape() {
        let (_app, state, window) = app_with_state();
        // Inside the rotated square, below its unrotated rectangle.
        assert_eq!(ids_at(&state, window, 80., 33.), ["App::rotated", "App::root"]);
        // Inside the unrotated rectangle, outside the rotated square.
        assert_eq!(ids_at(&state, window, 71., 11.), ["App::root"]);
    }

    #[test]
    fn reports_axis_aligned_bounds_in_window_coordinates() {
        let (_app, state, window) = app_with_state();
        let response = elements_at(&state, window, 30., 30.);
        let above = &response.elements[0];
        assert_eq!(above.bounds_origin, Some(proto::LogicalPosition { x: 25., y: 25. }));
        assert_eq!(above.bounds_size, Some(proto::LogicalSize { width: 50., height: 50. }));

        let response = elements_at(&state, window, 80., 20.);
        let position = response.elements[0].bounds_origin.unwrap();
        let size = response.elements[0].bounds_size.unwrap();
        let half_diagonal = 10. * std::f32::consts::SQRT_2;
        assert!((position.x - (80. - half_diagonal)).abs() < 0.01, "{position:?}");
        assert!((position.y - (20. - half_diagonal)).abs() < 0.01, "{position:?}");
        assert!((size.width - 2. * half_diagonal).abs() < 0.01, "{size:?}");
        assert!((size.height - 2. * half_diagonal).abs() < 0.01, "{size:?}");
    }

    #[test]
    fn misses_clipped_away_parts() {
        let (_app, state, window) = app_with_state();
        assert_eq!(ids_at(&state, window, 15., 85.), ["App::clipped", "App::clipper", "App::root"]);
        assert_eq!(ids_at(&state, window, 30., 85.), ["App::root"]);
    }

    #[test]
    fn misses_the_rounded_corners_and_border_of_a_clip() {
        let (_app, state, window) = app_with_state();
        assert_eq!(
            ids_at(&state, window, 90., 70.),
            ["App::rounded-child", "App::rounded", "App::root"]
        );
        // Inside the border, outside the corner's arc, and just inside the arc.
        assert_eq!(ids_at(&state, window, 81., 70.), ["App::rounded", "App::root"]);
        assert_eq!(ids_at(&state, window, 83., 63.), ["App::rounded", "App::root"]);
        assert_eq!(
            ids_at(&state, window, 85., 65.),
            ["App::rounded-child", "App::rounded", "App::root"]
        );
    }

    #[test]
    fn misses_the_parent_outside_its_rectangle() {
        let (_app, state, window) = app_with_state();
        // The drop shadow of `shadowed` is an item of `shadow-parent`, outside its rectangle.
        assert_eq!(ids_at(&state, window, 94., 42.), ["App::shadowed", "App::root"]);
    }

    #[test]
    fn misses_the_children_of_a_zero_scale() {
        let (_app, state, window) = app_with_state();
        assert_eq!(ids_at(&state, window, 85., 90.), ["App::root"]);
    }

    #[test]
    fn misses_transparent_and_invisible_elements() {
        let (_app, state, window) = app_with_state();
        assert_eq!(ids_at(&state, window, 55., 85.), ["App::root"]);
        assert_eq!(ids_at(&state, window, 75., 85.), ["App::root"]);
    }

    #[test]
    fn lists_popup_elements_first() {
        let (app, state, window) = app_with_state();
        app.invoke_show_popup();
        assert_eq!(
            ids_at(&state, window, 10., 10.),
            ["App::popup-text", "App::popup", "App::below", "App::root"]
        );
    }

    #[test]
    fn returns_the_handles_of_the_element_tree() {
        let (app, state, window) = app_with_state();
        app.invoke_show_popup();
        let mut tree = Vec::new();
        let mut parents = vec![None];
        while let Some(parent) = parents.pop() {
            let response = subscriptions::element_children(&state, parent, None).unwrap();
            for child in response.children {
                let handle = handle_to_index(child.handle.unwrap()).unwrap();
                tree.push(handle);
                parents.push(Some(handle));
            }
        }
        for (x, y) in [(10., 10.), (30., 30.), (80., 20.), (15., 85.), (90., 70.), (94., 42.)] {
            for element in elements_at(&state, window, x, y).elements {
                let handle = handle_to_index(element.handle.unwrap()).unwrap();
                assert!(tree.contains(&handle), "{handle:?} at ({x}, {y}) isn't in the tree");
            }
        }
    }

    #[test]
    fn fails_for_a_dropped_window() {
        let (app, state, window) = app_with_state();
        drop(app);
        let error = dispatch::elements_at_position(
            &state,
            window,
            proto::LogicalPosition { x: 10., y: 10. },
        )
        .unwrap_err();
        assert_eq!(error, "Attempting to access deleted window");
    }
}

/// Elements that the compiler lowers to no item of their own are missing from the tree.
/// These tests pin that gap.
#[cfg(all(test, feature = "system-testing"))]
mod element_children_without_items_tests {
    use super::*;

    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            width: 100px;
            height: 100px;
            grid := GridLayout {
                Row { g1 := Text { text: "1"; } g2 := Text { text: "2"; } }
                Row { g3 := Text { text: "3"; } }
            }
            path := Path {
                width: 50px;
                height: 50px;
                stroke: red;
                stroke-width: 1px;
                MoveTo { x: 0; y: 0; }
                LineTo { x: 10; y: 10; }
            }
            Timer { interval: 1s; }
        }
    }

    /// Returns the ids of the children of the element with the id `parent`,
    /// or of the window root without one.
    fn child_ids(parent: Option<&str>) -> Vec<String> {
        crate::init_no_event_loop();
        let app = App::new().unwrap();
        let state = Rc::new(IntrospectionState::new());
        state.add_window(&window_adapter_for_test(&app));
        let level = |parent| {
            subscriptions::element_children(&state, parent, None)
                .unwrap()
                .children
                .into_iter()
                .map(|child| (child.type_names_and_ids[0].id.clone(), child.handle.unwrap()))
                .collect::<Vec<_>>()
        };
        let mut children = level(None);
        for id in ["App::root"].into_iter().chain(parent) {
            let (_, handle) = children.into_iter().find(|(child_id, _)| child_id == id).unwrap();
            children = level(Some(handle_to_index(handle).unwrap()));
        }
        children.into_iter().map(|(id, _)| id).collect()
    }

    #[test]
    fn leaves_out_timers() {
        assert_eq!(child_ids(None), ["App::grid", "App::path"]);
    }

    #[test]
    fn lists_grid_cells_without_their_rows() {
        assert_eq!(child_ids(Some("App::grid")), ["App::g1", "App::g2", "App::g3"]);
    }

    #[test]
    fn lists_no_path_commands() {
        assert!(child_ids(Some("App::path")).is_empty());
    }
}

#[test]
fn test_dispatch_element_properties_stale_handle() {
    let state = IntrospectionState::new();
    let err = dispatch::element_properties(&state, ArenaIndex::default()).unwrap_err();
    assert!(err.contains("Invalid element handle"), "got: {err}");
}

#[test]
fn test_dispatch_find_elements_by_id_stale_window() {
    let state = IntrospectionState::new();
    let err = dispatch::find_elements_by_id(&state, ArenaIndex::default(), "foo").unwrap_err();
    assert!(err.contains("Invalid window handle"), "got: {err}");
}

#[test]
fn test_held_modifiers_apply_to_pointer_events() {
    crate::init_no_event_loop();
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            width: 100px;
            height: 100px;
            out property <string> pressed-modifiers;
            area := TouchArea {
                pointer-event(event) => {
                    if (event.kind == PointerEventKind.down) {
                        root.pressed-modifiers = (event.modifiers.shift ? "shift" : "-") + ","
                            + (event.modifiers.control ? "control" : "-");
                    }
                }
            }
        }
    }
    let app = App::new().unwrap();
    let area = ElementHandle::find_by_element_id(&app, "App::area").next().unwrap();
    let button = i_slint_core::platform::PointerEventButton::Left;

    {
        let shift = proto::KeyboardModifiers { shift: true, ..Default::default() };
        let _held = HeldModifiers::hold(window_adapter_for_test(&app), Some(&shift));
        area.mock_single_click(button);
    }
    assert_eq!(app.get_pressed_modifiers(), "shift,-");

    // Dropping the guard released the keys.
    area.mock_single_click(button);
    assert_eq!(app.get_pressed_modifiers(), "-,-");
}

#[test]
fn test_dispatch_click_double_click_stale_handle() {
    futures_lite::future::block_on(async {
        let state = IntrospectionState::new();
        let err = dispatch::click(
            &state,
            ArenaIndex::default(),
            proto::ClickAction::DoubleClick,
            proto::PointerEventButton::Left,
            None,
        )
        .await
        .unwrap_err();
        assert!(err.contains("Invalid element handle"), "got: {err}");
    });
}

#[test]
#[cfg(feature = "mcp")]
fn test_dispatch_move_pointer_stale_handle() {
    let state = IntrospectionState::new();
    let err = dispatch::move_pointer_to_element(&state, ArenaIndex::default(), None).unwrap_err();
    assert!(err.contains("Invalid element handle"), "got: {err}");
}

#[test]
fn test_handle_to_index_rejects_noncanonical_generation() {
    assert!(handle_to_index(proto::Handle { index: 42, generation: 6 }).is_err());
}

#[test]
fn test_handle_to_index_rejects_out_of_range_parts() {
    assert!(
        handle_to_index(proto::Handle { index: u64::from(u32::MAX) + 1, generation: 7 }).is_err()
    );
    assert!(
        handle_to_index(proto::Handle { index: 42, generation: u64::from(u32::MAX) + 1 }).is_err()
    );
}

#[test]
#[cfg(feature = "system-testing")]
fn test_event_log_filters_since_sequence_and_window() {
    let state = IntrospectionState::new();
    let mut window_indices = SlotMap::with_key();
    let first_window = window_indices.insert(());
    let second_window = window_indices.insert(());

    state.next_event_sequence.set(3);
    state.event_log.borrow_mut().extend([
        proto::RecordedEvent {
            sequence: 0,
            window_handle: Some(index_to_handle(first_window)),
            result: proto::RecordedEventResult::Accepted.into(),
            ..Default::default()
        },
        proto::RecordedEvent {
            sequence: 1,
            window_handle: Some(index_to_handle(second_window)),
            result: proto::RecordedEventResult::Accepted.into(),
            ..Default::default()
        },
        proto::RecordedEvent {
            sequence: 2,
            window_handle: Some(index_to_handle(first_window)),
            result: proto::RecordedEventResult::Rejected.into(),
            ..Default::default()
        },
    ]);

    let response = state.query_event_log(Some(first_window), 1, 10, true);
    assert_eq!(response.events.len(), 1);
    assert_eq!(response.events[0].sequence, 2);
    assert_eq!(response.next_sequence, 3);
    // clear_after_read removes only returned events.
    let remaining = state.query_event_log(None, 0, 10, false);
    assert_eq!(remaining.events.iter().map(|event| event.sequence).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(remaining.next_sequence, 2);
}

#[test]
#[cfg(feature = "system-testing")]
fn test_event_log_eviction_at_cap() {
    let state = IntrospectionState::new();

    // Push EVENT_LOG_CAP + 10 events through the real eviction path.
    for seq in 0..(EVENT_LOG_CAP + 10) as u64 {
        state.push_recorded_event(proto::RecordedEvent {
            sequence: seq,
            result: proto::RecordedEventResult::Accepted.into(),
            ..Default::default()
        });
        state.next_event_sequence.set(seq + 1);
    }

    assert_eq!(state.event_log.borrow().len(), EVENT_LOG_CAP);
    assert_eq!(state.dropped_event_count.get(), 10);

    // The oldest retained event should have sequence 10 (the first 10 were evicted).
    let response = state.query_event_log(None, 0, 1, false);
    assert_eq!(response.events[0].sequence, 10);
    assert_eq!(response.dropped_count, 10);
    assert_eq!(response.next_sequence, 11);

    // After clear, dropped count and log reset, but the sequence cursor remains monotonic.
    state.clear_event_log();
    assert!(state.event_log.borrow().is_empty());
    assert_eq!(state.dropped_event_count.get(), 0);
    assert_eq!(state.next_event_sequence.get(), (EVENT_LOG_CAP + 10) as u64);
    assert_eq!(state.query_event_log(None, 0, 1, false).next_sequence, (EVENT_LOG_CAP + 10) as u64);
}

#[test]
#[cfg(feature = "system-testing")]
fn test_event_log_pagination_cursor_advances_to_returned_page() {
    let state = IntrospectionState::new();
    for seq in 0..3 {
        state.event_log.borrow_mut().push_back(proto::RecordedEvent {
            sequence: seq,
            result: proto::RecordedEventResult::Accepted.into(),
            ..Default::default()
        });
    }
    state.next_event_sequence.set(3);

    let first_page = state.query_event_log(None, 0, 1, false);
    assert_eq!(first_page.events[0].sequence, 0);
    assert_eq!(first_page.next_sequence, 1);

    let second_page = state.query_event_log(None, first_page.next_sequence, 1, false);
    assert_eq!(second_page.events[0].sequence, 1);
    assert_eq!(second_page.next_sequence, 2);
}

#[test]
#[cfg(feature = "system-testing")]
fn test_event_log_clear_keeps_sequence_monotonic() {
    let state = IntrospectionState::new();
    state.next_event_sequence.set(42);
    state.event_log.borrow_mut().push_back(proto::RecordedEvent {
        sequence: 41,
        result: proto::RecordedEventResult::Accepted.into(),
        ..Default::default()
    });

    state.clear_event_log();
    assert_eq!(state.next_event_sequence.get(), 42);
    assert_eq!(state.query_event_log(None, 42, 10, false).next_sequence, 42);
}

#[test]
fn test_pointer_event_button_mapping_preserves_extended_buttons() {
    assert_eq!(
        convert_pointer_event_button_to_proto(i_slint_core::platform::PointerEventButton::Back)
            .unwrap(),
        proto::PointerEventButton::Back
    );
    assert_eq!(
        convert_pointer_event_button_to_proto(i_slint_core::platform::PointerEventButton::Forward)
            .unwrap(),
        proto::PointerEventButton::Forward
    );
    assert_eq!(
        convert_pointer_event_button_to_proto(i_slint_core::platform::PointerEventButton::Other)
            .unwrap(),
        proto::PointerEventButton::Other
    );
    assert_eq!(
        convert_pointer_event_button(proto::PointerEventButton::Back),
        i_slint_core::platform::PointerEventButton::Back
    );
    assert_eq!(
        convert_pointer_event_button(proto::PointerEventButton::Forward),
        i_slint_core::platform::PointerEventButton::Forward
    );
    assert_eq!(
        convert_pointer_event_button(proto::PointerEventButton::Other),
        i_slint_core::platform::PointerEventButton::Other
    );
}

#[test]
fn test_accessibility_enum_mapping_complete() {
    macro_rules! test_accessibility_enum_mapping_inner {
        (AccessibleRole, $($Value:ident,)*) => {
            $(assert!(convert_to_proto_accessible_role(i_slint_core::items::AccessibleRole::$Value).is_some());)*
        };
        (AccessibleLiveness, $($Value:ident,)*) => {
            $(assert!(convert_to_proto_accessible_liveness(i_slint_core::items::AccessibleLiveness::$Value).is_some());)*
        };
        ($_:ident, $($Value:ident,)*) => {};
    }

    macro_rules! test_accessibility_enum_mapping {
        ($( $(#[doc = $enum_doc:literal])* $(#[non_exhaustive])? $vis:vis enum $Name:ident { $( $(#[doc = $value_doc:literal])* $Value:ident,)* })*) => {
            $(
                test_accessibility_enum_mapping_inner!($Name, $($Value,)*);
            )*
        };
    }
    i_slint_common::for_each_enums!(test_accessibility_enum_mapping);
}

// `WindowEventDispatchResult` honesty for pointer events: verify that
// `Window::dispatch_event_with_result` reports `Accepted` only when an item consumed the
// event, and `Rejected` otherwise. Tests install the window-event hook directly
// since that's the consumer the public contract is for. The same goes for the events the
// backends deliver in the internal representation: they're reported as the public event they
// correspond to, or not at all when there is none.

#[cfg(test)]
mod dispatch_result_tests {
    use i_slint_core::api::LogicalPosition;
    use i_slint_core::input::{
        BackendMouseEvent, InternalKeyEvent, KeyEvent, KeyEventType, TouchPhase,
    };
    use i_slint_core::items::PointerEventButton;
    use i_slint_core::lengths::LogicalPoint;
    use i_slint_core::platform::{InternalEvent, WindowEvent, WindowEventDispatchResult};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Install a recording hook; the returned guard restores whatever hook was
    /// installed before (possibly `None`) on drop.
    fn capture_hook() -> (HookGuard, Rc<RefCell<Vec<(WindowEvent, WindowEventDispatchResult)>>>) {
        let captured = Rc::new(RefCell::new(Vec::new()));
        let captured_in_hook = captured.clone();
        let previous = i_slint_core::context::set_window_event_hook(Some(Box::new(
            move |_adapter, event, result| {
                captured_in_hook.borrow_mut().push((event.clone(), result));
            },
        )))
        .expect("install hook");
        (HookGuard { previous: Some(previous) }, captured)
    }

    struct HookGuard {
        previous: Option<Option<i_slint_core::context::WindowEventHook>>,
    }

    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Some(prev) = self.previous.take() {
                let _ = i_slint_core::context::set_window_event_hook(prev);
            }
        }
    }

    /// Dispatch `event` to `window` with a recording hook installed, then assert that
    /// exactly one hook invocation occurred with the `expected` dispatch result.
    fn assert_single_dispatch(
        window: &i_slint_core::api::Window,
        event: WindowEvent,
        expected: WindowEventDispatchResult,
    ) {
        let (_guard, captured) = capture_hook();
        window.dispatch_event(event);
        let captured = captured.borrow();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].1, expected);
    }

    /// Dispatch `event` to `window` with a recording hook installed and return what the hook
    /// observed.
    fn record_dispatch(
        window: &i_slint_core::api::Window,
        event: WindowEvent,
    ) -> Vec<(WindowEvent, WindowEventDispatchResult)> {
        let (_guard, captured) = capture_hook();
        window.dispatch_event(event);
        let recorded = captured.borrow().clone();
        recorded
    }

    #[test]
    fn pointer_pressed_over_touch_area_is_accepted() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                TouchArea { width: 100%; height: 100%; }
            }
        }
        let app = App::new().unwrap();
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerPressed {
                position: LogicalPosition::new(50.0, 50.0),
                button: PointerEventButton::Left,
            },
            WindowEventDispatchResult::Accepted,
        );
    }

    #[test]
    fn pointer_pressed_with_no_handler_is_rejected() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                Rectangle { background: #abc; }
            }
        }
        let app = App::new().unwrap();
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerPressed {
                position: LogicalPosition::new(50.0, 50.0),
                button: PointerEventButton::Left,
            },
            WindowEventDispatchResult::Rejected,
        );
    }

    #[test]
    fn pointer_scrolled_over_flickable_is_accepted() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                Flickable {
                    width: 100%; height: 100%;
                    content-width: 400px;
                    content-height: 400px;
                    Rectangle { background: #abc; }
                }
            }
        }
        let app = App::new().unwrap();
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerScrolled {
                position: LogicalPosition::new(100.0, 100.0),
                delta_x: 0.0,
                delta_y: -30.0,
            },
            WindowEventDispatchResult::Accepted,
        );
    }

    #[test]
    fn pointer_pressed_inside_flickable_is_accepted() {
        // Flickable installs `DelayForwarding` on press to disambiguate click from flick;
        // the hit-test visitor returns `abort` for the delayed item, so the press dispatch
        // is Accepted even though no child has yet received the event.
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                Flickable {
                    content-width: 400px;
                    content-height: 400px;
                    Rectangle { background: #abc; }
                }
            }
        }
        let app = App::new().unwrap();
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerPressed {
                position: LogicalPosition::new(100.0, 100.0),
                button: PointerEventButton::Left,
            },
            WindowEventDispatchResult::Accepted,
        );
    }

    #[test]
    fn pointer_exited_is_always_accepted() {
        // Teardown event — Accepted unconditionally even when no item is under the cursor.
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                Rectangle { background: #abc; }
            }
        }
        let app = App::new().unwrap();
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerExited,
            WindowEventDispatchResult::Accepted,
        );
    }

    #[test]
    fn backend_pointer_event_is_recorded_as_public_event() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                TouchArea { width: 100%; height: 100%; }
            }
        }
        let app = App::new().unwrap();
        assert_eq!(
            record_dispatch(
                app.window(),
                WindowEvent::internal(BackendMouseEvent::Pressed {
                    position: LogicalPoint::new(50.0, 50.0),
                    button: PointerEventButton::Left,
                    click_count: 0,
                    touch_finger_id: 0,
                })
            ),
            vec![(
                WindowEvent::PointerPressed {
                    position: LogicalPosition::new(50.0, 50.0),
                    button: PointerEventButton::Left,
                },
                WindowEventDispatchResult::Accepted
            )]
        );
    }

    #[test]
    fn backend_pointer_exit_is_recorded_as_accepted() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
            }
        }
        let app = App::new().unwrap();
        assert_eq!(
            record_dispatch(app.window(), WindowEvent::internal(BackendMouseEvent::Exit)),
            vec![(WindowEvent::PointerExited, WindowEventDispatchResult::Accepted)]
        );
    }

    #[test]
    fn backend_key_event_is_recorded_with_its_result() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
            }
        }
        let app = App::new().unwrap();
        let text = slint::SharedString::from("x");
        let mut key_event = KeyEvent::default();
        key_event.text = text.clone();
        key_event.repeat = true;
        assert_eq!(
            record_dispatch(
                app.window(),
                WindowEvent::internal(InternalKeyEvent {
                    event_type: KeyEventType::KeyPressed,
                    key_event,
                    ..Default::default()
                })
            ),
            vec![(WindowEvent::KeyPressRepeated { text }, WindowEventDispatchResult::Rejected)]
        );
    }

    #[test]
    fn composition_events_are_not_recorded() {
        // The public API can't express input method composition, so there is nothing to report.
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
            }
        }
        let app = App::new().unwrap();
        assert!(
            record_dispatch(
                app.window(),
                WindowEvent::internal(InternalKeyEvent {
                    event_type: KeyEventType::UpdateComposition,
                    preedit_text: "abc".into(),
                    ..Default::default()
                })
            )
            .is_empty()
        );
    }

    #[test]
    fn touch_events_reach_the_scene_but_are_not_recorded() {
        // Touch has no public representation either, but it must still be dispatched.
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                out property <bool> touched: touch-area.pressed;
                touch-area := TouchArea { width: 100%; height: 100%; }
            }
        }
        let app = App::new().unwrap();
        assert!(
            record_dispatch(
                app.window(),
                WindowEvent::internal(InternalEvent::Touch {
                    id: 1,
                    position: LogicalPoint::new(50.0, 50.0),
                    phase: TouchPhase::Started,
                    event_time: None,
                    history: Default::default(),
                })
            )
            .is_empty()
        );
        assert!(app.get_touched());
    }

    #[test]
    fn pointer_scrolled_over_empty_area_is_rejected() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                Rectangle { background: #abc; }
            }
        }
        let app = App::new().unwrap();
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerScrolled {
                position: LogicalPosition::new(100.0, 100.0),
                delta_x: 0.0,
                delta_y: -30.0,
            },
            WindowEventDispatchResult::Rejected,
        );
    }

    #[test]
    fn pointer_moved_over_empty_area_is_rejected() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                Rectangle { background: #abc; }
            }
        }
        let app = App::new().unwrap();
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerMoved { position: LogicalPosition::new(50.0, 50.0) },
            WindowEventDispatchResult::Rejected,
        );
    }

    #[test]
    fn pointer_moved_while_touch_area_is_pressed_is_accepted() {
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                TouchArea { width: 100%; height: 100%; }
            }
        }
        let app = App::new().unwrap();
        // Press first so the TouchArea grabs the mouse; without the grab a Moved over a
        // TouchArea is hover-only and falls through.
        app.window().dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(50.0, 50.0),
            button: PointerEventButton::Left,
        });
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerMoved { position: LogicalPosition::new(60.0, 60.0) },
            WindowEventDispatchResult::Accepted,
        );
    }

    #[test]
    fn pointer_released_outside_grabbed_touch_area_is_accepted() {
        // The TouchArea grabbed the mouse on press, so the release reaches the grab handler
        // even though it lands outside the item's geometry — Accepted via the grab path.
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export component App inherits Window {
                width: 200px;
                height: 200px;
                TouchArea { width: 100%; height: 100%; }
            }
        }
        let app = App::new().unwrap();
        app.window().dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(20.0, 20.0),
            button: PointerEventButton::Left,
        });
        app.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(250.0, 250.0),
        });
        assert_single_dispatch(
            app.window(),
            WindowEvent::PointerReleased {
                position: LogicalPosition::new(250.0, 250.0),
                button: PointerEventButton::Left,
            },
            WindowEventDispatchResult::Accepted,
        );
    }

    #[test]
    fn pointer_released_at_end_of_drag_is_accepted_if_droparea_accepted() {
        // Release is rewritten internally to `Drop`; with a permissive DropArea the
        // public PointerReleased dispatch reports Accepted.
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export global Api {
                pure callback make-data() -> data-transfer;
            }
            export component App inherits Window {
                width: 200px;
                height: 200px;
                VerticalLayout {
                    DragArea {
                        data: Api.make-data();
                        allow-copy: true;
                        Rectangle { background: #abc; }
                    }
                    DropArea {
                        can-drop(_) => { DragAction.copy }
                        Rectangle { background: #cba; }
                    }
                }
            }
        }
        let app = App::new().unwrap();
        app.global::<Api>().on_make_data(|| slint::SharedString::from("payload").into());
        let (_guard, captured) = capture_hook();
        crate::search_api::mock_drag_window(
            app.window(),
            LogicalPosition::new(100.0, 50.0),
            LogicalPosition::new(100.0, 150.0),
            PointerEventButton::Left,
        );
        let release = captured
            .borrow()
            .iter()
            .rev()
            .find(|(e, _)| matches!(e, WindowEvent::PointerReleased { .. }))
            .map(|(_, r)| r.clone())
            .expect("PointerReleased recorded");
        assert_eq!(release, WindowEventDispatchResult::Accepted);
    }

    #[test]
    fn pointer_released_at_end_of_drag_is_rejected_if_no_droparea_accepted() {
        // Release is rewritten internally to `Exit` (no DropArea accepted the prior
        // DragMove); the public PointerReleased reports Rejected.
        crate::init_no_event_loop();
        slint::slint! {
            #[edition = "1.20"]
            export global Api {
                pure callback make-data() -> data-transfer;
            }
            export component App inherits Window {
                width: 200px;
                height: 200px;
                DragArea {
                    data: Api.make-data();
                    allow-copy: true;
                    Rectangle { background: #abc; }
                }
            }
        }
        let app = App::new().unwrap();
        app.global::<Api>().on_make_data(|| slint::SharedString::from("payload").into());
        let (_guard, captured) = capture_hook();
        crate::search_api::mock_drag_window(
            app.window(),
            LogicalPosition::new(50.0, 100.0),
            LogicalPosition::new(150.0, 100.0),
            PointerEventButton::Left,
        );
        let release = captured
            .borrow()
            .iter()
            .rev()
            .find(|(e, _)| matches!(e, WindowEvent::PointerReleased { .. }))
            .map(|(_, r)| r.clone())
            .expect("PointerReleased recorded");
        assert_eq!(release, WindowEventDispatchResult::Rejected);
    }
}
