// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell:ignore Eisu Endcall Hankaku Headsethook Henkan luma Muhenkan Numpad Pictsymbols Sysrq teriary Thumbl Thumbr Zenkaku

use super::*;
use crate::javahelper::{JavaHelper, print_jni_error};
use android_activity::input::{
    Axis, ButtonState, InputEvent, KeyAction, KeyMapChar, Keycode, MotionAction, MotionEvent,
};
use android_activity::{InputStatus, MainEvent, PollEvent};
use i_slint_core::SharedString;
use i_slint_core::api::{
    LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize, PlatformError, Window,
};
use i_slint_core::input::{InternalKeyEvent, KeyEvent, KeyEventType, TouchHistory, TouchPhase};
use i_slint_core::lengths::PhysicalEdges;
use i_slint_core::platform::{
    InternalEvent, Key, PointerEventButton, WindowAdapter, WindowEvent, WindowEventDispatchResult,
    WindowProperties,
};
use i_slint_core::timers::{Timer, TimerMode};
use i_slint_core::window::{InputMethodRequest, WindowInner};
use i_slint_renderer_skia::{SkiaRenderer, SkiaSharedContext};
use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

struct LongPressDetection {
    _timer: Timer,
    position: LogicalPosition,
}

/// How a window is shown in the activity.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    Hidden,
    /// Fills the activity's native window, over the windows shown before.
    Activity,
    /// An Android dialog window over the activity, with a surface of its own.
    Dialog,
}

pub struct AndroidWindowAdapter {
    pub(crate) app: AndroidApp,
    pub(crate) self_weak: Weak<Self>,
    pub(crate) role: Cell<Role>,
    pub(crate) dialog: crate::dialog::DialogState,
    pub(crate) window: Window,
    pub(crate) renderer: i_slint_renderer_skia::SkiaRenderer,
    requested_graphics_api: RefCell<Option<i_slint_core::graphics::RequestedGraphicsAPI>>,
    pub(crate) event_queue: EventQueue,
    pub(crate) pending_redraw: Cell<bool>,
    stopped: Cell<bool>,
    pub(super) java_helper: Rc<JavaHelper>,
    pub(crate) fullscreen: Cell<bool>,
    light_system_bars: Cell<Option<bool>>,
    /// The offset at which the Slint view is drawn in the native window (account for status bar)
    pub offset: Cell<PhysicalPosition>,

    /// Whether the cursor handle should be shown.
    /// They are shown when taping, but hidden whenever keys are pressed
    pub(crate) show_cursor_handles: Cell<bool>,

    long_press: RefCell<Option<LongPressDetection>>,
    /// Whether a long press selected text and the text selection menu waits for the finger to lift.
    show_menu_on_release: Cell<bool>,
    last_pressed_state: Cell<ButtonState>,

    /// Pending dead-key accent from `KeyMapChar::CombiningAccent`, composed with
    /// the next Unicode key.
    pending_dead_key: Cell<Option<char>>,

    /// The text input the input method is connected to.
    #[cfg(feature = "native-activity")]
    ime_client: std::cell::RefCell<i_slint_core::item_tree::ItemWeak>,
    /// The latest input method update, sent once the current events are processed so the input
    /// method never sees the intermediate states of an edit.
    #[cfg(feature = "native-activity")]
    pending_ime_update: std::cell::RefCell<Option<i_slint_core::window::InputMethodProperties>>,
}

impl WindowAdapter for AndroidWindowAdapter {
    fn window(&self) -> &Window {
        &self.window
    }
    fn size(&self) -> PhysicalSize {
        if self.role.get() == Role::Dialog { self.dialog.size.get() } else { self.native_size() }
    }
    fn renderer(&self) -> &dyn i_slint_core::platform::Renderer {
        &self.renderer
    }

    fn request_redraw(&self) {
        self.pending_redraw.set(true);
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        match (visible, self.role.get()) {
            (true, Role::Hidden) => {
                // A Dialog opens over the window that fills the activity, as an Android dialog.
                if WindowInner::from_pub(&self.window).is_dialog() && active_window().is_some() {
                    self.show_as_dialog()
                } else {
                    self.show_in_activity()
                }
            }
            (false, Role::Activity) => self.hide_from_activity(),
            (false, Role::Dialog) => self.hide_dialog(),
            _ => Ok(()),
        }
    }

    fn update_window_properties(&self, properties: WindowProperties<'_>) {
        self.dialog.preferred_size.set(properties.layout_constraints().preferred);
        if self.role.get() == Role::Dialog {
            self.update_dialog_size();
            return;
        }

        let f = properties.is_fullscreen();
        if self.fullscreen.replace(f) != f {
            self.resize().unwrap();
        }

        // The system bars are drawn over the window, so give their icons a color that
        // contrasts with the window background.
        let background = properties.background().color();
        // The perceived brightness (luma) as defined by ITU-R BT.601:
        // https://en.wikipedia.org/wiki/Luma_(video)
        let luma = 0.299 * background.red() as f32
            + 0.587 * background.green() as f32
            + 0.114 * background.blue() as f32;
        let light = luma > 127.5;
        if self.light_system_bars.replace(Some(light)) != Some(light) {
            self.java_helper
                .set_light_system_bars(light)
                .unwrap_or_else(|e| print_jni_error(&self.app, e));
        }
    }

    fn internal(
        &self,
        _: i_slint_core::InternalToken,
    ) -> Option<&dyn i_slint_core::window::WindowAdapterInternal> {
        Some(self)
    }
}

impl i_slint_core::window::WindowAdapterInternal for AndroidWindowAdapter {
    fn create_child_window_adapter(
        &self,
        window_kind: i_slint_core::window::WindowKind,
    ) -> Option<Rc<dyn WindowAdapter>> {
        if window_kind != i_slint_core::window::WindowKind::Dialog {
            return None;
        }
        WindowInner::from_pub(&self.window).context().create_window_adapter().ok()
    }

    #[cfg(feature = "native-activity")]
    fn input_method_request(&self, request: InputMethodRequest) {
        match request {
            InputMethodRequest::Enable(props) => {
                self.pending_ime_update.take();
                // The focus can move between text inputs without a `Disable` request, so remove
                // the underline from the previous one here.
                self.clear_composition();
                let focus_item = WindowInner::from_pub(&self.window).focus_item.borrow().clone();
                let new_client = self.ime_client.replace(focus_item.clone()) != focus_item;
                self.send_ime_update(&props, new_client, true);
                self.java_helper
                    .show_or_hide_soft_input(true)
                    .unwrap_or_else(|e| print_jni_error(&self.app, e));

                if let Some(focus_item) =
                    WindowInner::from_pub(&self.window).focus_item.borrow().upgrade()
                {
                    if let Some(text_input) =
                        focus_item.downcast::<i_slint_core::items::TextInput>()
                    {
                        let color = text_input.as_pin_ref().selection_background_color();
                        self.java_helper
                            .set_handle_color(color.with_alpha(1.))
                            .unwrap_or_else(|e| print_jni_error(&self.app, e));
                    }
                }
            }
            InputMethodRequest::Update(props) => {
                if self.pending_ime_update.replace(Some(props)).is_none() {
                    let _ = i_slint_core::api::invoke_from_event_loop(|| {
                        if let Some(adaptor) = CURRENT_WINDOW.with_borrow(|x| x.upgrade()) {
                            adaptor.flush_ime_update();
                        }
                    });
                }
            }
            InputMethodRequest::Disable => {
                self.pending_ime_update.take();
                self.clear_composition();
                self.ime_client.take();
                self.java_helper
                    .clear_text_input_client()
                    .unwrap_or_else(|e| print_jni_error(&self.app, e));
                self.java_helper
                    .show_or_hide_soft_input(false)
                    .unwrap_or_else(|e| print_jni_error(&self.app, e));
            }
            _ => (),
        };
    }

    #[cfg(not(feature = "native-activity"))]
    fn input_method_request(&self, request: InputMethodRequest) {
        use android_activity::input::{TextInputState, TextSpan};

        let props = match request {
            InputMethodRequest::Enable(props) => {
                self.app.show_soft_input(true);
                props
            }
            InputMethodRequest::Update(props) => props,
            InputMethodRequest::Disable => {
                self.app.hide_soft_input(true);
                return;
            }
            _ => return,
        };
        let mut text = props.text.to_string();
        if !props.preedit_text.is_empty() {
            text.insert_str(props.preedit_offset, props.preedit_text.as_str());
        }
        self.app.set_text_input_state(TextInputState {
            text,
            selection: TextSpan {
                start: props.anchor_position.unwrap_or(props.cursor_position),
                end: props.cursor_position,
            },
            compose_region: (!props.preedit_text.is_empty()).then_some(TextSpan {
                start: props.preedit_offset,
                end: props.preedit_offset + props.preedit_text.len(),
            }),
        });
    }

    fn safe_area_inset(&self) -> PhysicalEdges {
        if self.fullscreen.get() || self.role.get() == Role::Dialog {
            Default::default()
        } else {
            self.java_helper.get_safe_area().unwrap_or_else(|e| print_jni_error(&self.app, e))
        }
    }
}

impl AndroidWindowAdapter {
    fn cancel_menu_on_release(&self) {
        if self.show_menu_on_release.take() {
            self.java_helper
                .defer_action_menu(false)
                .unwrap_or_else(|e| print_jni_error(&self.app, e));
        }
    }

    #[cfg(feature = "native-activity")]
    fn flush_ime_update(&self) {
        if let Some(props) = self.pending_ime_update.take() {
            self.send_ime_update(&props, false, false);
        }
    }

    /// Sends the text input's state to the input method.
    /// When the text no longer matches the input method's composing region,
    /// such as after the app sets the text, the region is dropped and so is the underline.
    #[cfg(feature = "native-activity")]
    fn send_ime_update(
        &self,
        props: &i_slint_core::window::InputMethodProperties,
        new_client: bool,
        end_composition: bool,
    ) {
        let composing = self
            .java_helper
            .set_imm_data(
                props,
                self.window.scale_factor(),
                self.show_cursor_handles.get(),
                new_client,
                end_composition,
            )
            .unwrap_or_else(|e| print_jni_error(&self.app, e));
        if !composing {
            self.clear_composition();
        }
    }

    #[cfg(feature = "native-activity")]
    fn clear_composition(&self) {
        if let Some(item) = self.ime_client.borrow().upgrade()
            && let Some(text_input) = item.downcast::<i_slint_core::items::TextInput>()
        {
            text_input.as_pin_ref().clear_composition();
        }
    }

    pub fn new(app: AndroidApp) -> Rc<Self> {
        // GameActivity only reports the axes that are enabled, which by default are X and Y.
        app.enable_motion_axis(Axis::Vscroll);
        app.enable_motion_axis(Axis::Hscroll);
        let java_helper =
            Rc::new(JavaHelper::new(&app).unwrap_or_else(|e| print_jni_error(&app, e)));
        Self::with_shared(app, java_helper, Default::default(), None)
    }

    /// Creates another window of the same activity.
    pub fn new_sibling(&self) -> Rc<Self> {
        Self::with_shared(
            self.app.clone(),
            self.java_helper.clone(),
            self.event_queue.clone(),
            self.requested_graphics_api.borrow().clone(),
        )
    }

    fn with_shared(
        app: AndroidApp,
        java_helper: Rc<JavaHelper>,
        event_queue: EventQueue,
        requested_graphics_api: Option<i_slint_core::graphics::RequestedGraphicsAPI>,
    ) -> Rc<Self> {
        Rc::<Self>::new_cyclic(|w| Self {
            app,
            self_weak: w.clone(),
            role: Cell::new(Role::Hidden),
            dialog: Default::default(),
            window: Window::new(w.clone()),
            renderer: SkiaRenderer::default(&SkiaSharedContext::default()),
            requested_graphics_api: RefCell::new(requested_graphics_api),
            event_queue,
            pending_redraw: Default::default(),
            stopped: Default::default(),
            java_helper,
            fullscreen: Cell::new(false),
            light_system_bars: Cell::new(None),
            offset: Default::default(),
            show_cursor_handles: Cell::new(false),
            long_press: RefCell::default(),
            show_menu_on_release: Cell::new(false),
            last_pressed_state: Cell::new(ButtonState(0)),
            pending_dead_key: Cell::new(None),
            #[cfg(feature = "native-activity")]
            ime_client: Default::default(),
            #[cfg(feature = "native-activity")]
            pending_ime_update: Default::default(),
        })
    }

    pub fn process_event(&self, event: &PollEvent<'_>) -> Result<ControlFlow<()>, PlatformError> {
        let queue = std::mem::take(&mut *self.event_queue.lock().unwrap());
        for e in queue {
            match e {
                Event::Quit => return Ok(ControlFlow::Break(())),
                Event::Other(o) => o(),
            }
        }
        #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
        match event {
            PollEvent::Main(MainEvent::InputAvailable) => self.process_inputs()?,
            PollEvent::Main(MainEvent::InitWindow { .. }) => {
                self.attach_native_window()?;
                // Fixes a problem for old Android versions: the soft input always prompt out on startup.
                #[cfg(feature = "native-activity")]
                if self.app.native_window().is_some() {
                    self.java_helper
                        .show_or_hide_soft_input(false)
                        .unwrap_or_else(|e| print_jni_error(&self.app, e));
                }
            }
            PollEvent::Main(MainEvent::Stop) => self.stopped.set(true),
            PollEvent::Main(MainEvent::Start) => {
                self.stopped.set(false);
                // The draws that were skipped while stopped.
                self.request_redraw();
            }
            PollEvent::Main(MainEvent::LowMemory) => self.renderer.free_gpu_resources(),
            PollEvent::Main(MainEvent::TerminateWindow { .. }) => {
                // The window, and with it the context that a rendering notifier's resources belong
                // to, is only valid until this callback returns.
                self.renderer.suspend()?;
            }
            PollEvent::Main(
                MainEvent::WindowResized { .. } | MainEvent::ContentRectChanged { .. },
            ) => self.resize()?,
            PollEvent::Main(MainEvent::RedrawNeeded { .. }) => {
                self.pending_redraw.set(false);
                self.do_render()?;
            }
            PollEvent::Main(MainEvent::GainedFocus) => {
                self.java_helper
                    .set_motion_preference(WindowInner::from_pub(&self.window).context());
                self.window.dispatch_event_with_result(WindowEvent::WindowActiveChanged(true))?;
            }
            PollEvent::Main(MainEvent::LostFocus) => {
                self.window.dispatch_event_with_result(WindowEvent::WindowActiveChanged(false))?;
            }
            PollEvent::Main(MainEvent::ConfigChanged { .. }) => {
                let scale_factor =
                    self.app.config().density().map(|dpi| dpi as f32 / 160.0).unwrap_or(1.0);

                if (scale_factor - self.window.scale_factor()).abs() > f32::EPSILON {
                    self.window.dispatch_event_with_result(WindowEvent::ScaleFactorChanged {
                        scale_factor,
                    })?;
                    self.window.dispatch_event_with_result(WindowEvent::Resized {
                        size: self.size().to_logical(scale_factor),
                    })?;
                    WindowInner::from_pub(&self.window).set_window_item_safe_area(
                        self.internal(i_slint_core::InternalToken)
                            .map(|internal| internal.safe_area_inset().to_logical(scale_factor))
                            .unwrap_or_default(),
                    );
                }
            }
            PollEvent::Main(MainEvent::Destroy) => {
                return Ok(ControlFlow::Break(()));
            }
            _ => (),
        }
        Ok(ControlFlow::Continue(()))
    }

    fn process_inputs(&self) -> Result<(), PlatformError> {
        let mut iter =
            self.app.input_events_iter().map_err(|e| PlatformError::Other(e.to_string()))?;
        loop {
            let mut result = Ok(());
            let read_input = iter.next(|event| match event {
                InputEvent::KeyEvent(key_event) => match self.map_key_event(key_event) {
                    Some(ev) => match self.window.dispatch_event_with_result(ev) {
                        Ok(WindowEventDispatchResult::Accepted) => {
                            // Like an input method's edits, keys hide the handles.
                            self.show_cursor_handles.set(false);
                            InputStatus::Handled
                        }
                        Ok(_) => InputStatus::Unhandled,
                        Err(e) => {
                            result = Err(e);
                            InputStatus::Unhandled
                        }
                    },
                    None => InputStatus::Unhandled,
                },
                InputEvent::MotionEvent(motion_event) => {
                    let offset = self.offset.get();
                    let scale = self.window.scale_factor();
                    let touch_pos = |x: f32, y: f32| {
                        i_slint_core::lengths::logical_point_from_api(pointer_logical_position(
                            x, y, offset, scale,
                        ))
                    };
                    let touch_pos_pointer =
                        |p: &android_activity::input::Pointer<'_>| touch_pos(p.x(), p.y());
                    // android-activity 0.5's native-activity backend has no API for coalesced
                    // touch samples, so there's nothing to map for `aa-05`.
                    #[cfg(feature = "aa-06")]
                    let touch_pos_hist_pointer =
                        |p: &android_activity::input::HistoricalPointer<'_>| {
                            touch_pos(p.x(), p.y())
                        };

                    match motion_event.action() {
                        MotionAction::ButtonPress => {
                            result = self
                                .window
                                .dispatch_event_with_result(WindowEvent::PointerPressed {
                                    position: position_for_event(motion_event, offset, scale),
                                    button: button_for_event(
                                        motion_event,
                                        &self.last_pressed_state,
                                    ),
                                })
                                .map(|_| ());
                            InputStatus::Handled
                        }
                        MotionAction::ButtonRelease => {
                            result = self
                                .window
                                .dispatch_event_with_result(WindowEvent::PointerReleased {
                                    position: position_for_event(motion_event, offset, scale),
                                    button: button_for_event(
                                        motion_event,
                                        &self.last_pressed_state,
                                    ),
                                })
                                .map(|_| ());
                            InputStatus::Handled
                        }
                        MotionAction::Down => {
                            let position = position_for_event(motion_event, offset, scale);

                            // A tap dismisses the text selection menu, like in native text fields.
                            // The menu and the handles are separate windows, so touches on them
                            // don't get here.
                            self.java_helper
                                .hide_action_menu()
                                .unwrap_or_else(|e| print_jni_error(&self.app, e));
                            self.cancel_menu_on_release();
                            self.show_cursor_handles.set(true);
                            let _timer = Timer::default();
                            _timer.start(
                                TimerMode::SingleShot,
                                self.java_helper
                                    .long_press_timeout()
                                    .unwrap_or_else(|e| print_jni_error(&self.app, e)),
                                long_press_timeout,
                            );
                            self.long_press.replace(Some(LongPressDetection { position, _timer }));
                            if let Some(p) = motion_event.pointers().next() {
                                self.window.dispatch_event(WindowEvent::internal(
                                    InternalEvent::Touch {
                                        id: p.pointer_id(),
                                        position: touch_pos_pointer(&p),
                                        phase: TouchPhase::Started,
                                        event_time: Some(self.java_helper.input_timestamp(
                                            motion_event.event_time(),
                                            &self.window,
                                        )),
                                        history: Default::default(),
                                    },
                                ));
                            }
                            InputStatus::Handled
                        }
                        MotionAction::Up => {
                            self.long_press.take();
                            if let Some(p) = motion_event.pointers().next() {
                                self.window.dispatch_event(WindowEvent::internal(
                                    InternalEvent::Touch {
                                        id: p.pointer_id(),
                                        position: touch_pos_pointer(&p),
                                        phase: TouchPhase::Ended,
                                        event_time: Some(self.java_helper.input_timestamp(
                                            motion_event.event_time(),
                                            &self.window,
                                        )),
                                        history: Default::default(),
                                    },
                                ));
                            }
                            if self.show_menu_on_release.get() {
                                self.cancel_menu_on_release();
                                self.java_helper
                                    .show_action_menu()
                                    .unwrap_or_else(|e| print_jni_error(&self.app, e));
                            }
                            InputStatus::Handled
                        }
                        MotionAction::Move => {
                            let position = position_for_event(motion_event, offset, scale);

                            let mut lp = self.long_press.borrow_mut();
                            let sq = |x| x * x;
                            if lp.as_ref().map_or(false, |lp| {
                                sq(lp.position.x - position.x) + sq(lp.position.y - position.y)
                                    > 100.
                            }) {
                                *lp = None;
                            }
                            drop(lp);

                            // Get high frequency move samples
                            let now_event_time = motion_event.event_time();
                            for p in motion_event.pointers() {
                                let id = p.pointer_id();
                                let event_pos = touch_pos_pointer(&p);
                                let event_time =
                                    self.java_helper.input_timestamp(now_event_time, &self.window);
                                #[cfg(feature = "aa-06")]
                                let history = TouchHistory {
                                    history: p
                                        .history()
                                        .map(|sample| {
                                            (
                                                touch_pos_hist_pointer(&sample),
                                                self.java_helper.input_timestamp(
                                                    sample.event_time(),
                                                    &self.window,
                                                ),
                                            )
                                        })
                                        .collect(),
                                };
                                #[cfg(not(feature = "aa-06"))]
                                let history = TouchHistory::default();
                                self.window.dispatch_event(WindowEvent::internal(
                                    InternalEvent::Touch {
                                        id,
                                        position: event_pos,
                                        phase: TouchPhase::Moved,
                                        event_time: Some(event_time),
                                        history,
                                    },
                                ));
                            }
                            InputStatus::Handled
                        }
                        MotionAction::PointerDown => {
                            // A second finger means no long-press.
                            self.long_press.take();
                            self.cancel_menu_on_release();
                            let idx = motion_event.pointer_index();
                            if let Some(p) = motion_event.pointers().nth(idx) {
                                self.window.dispatch_event(WindowEvent::internal(
                                    InternalEvent::Touch {
                                        id: p.pointer_id(),
                                        position: touch_pos_pointer(&p),
                                        phase: TouchPhase::Started,
                                        event_time: Some(self.java_helper.input_timestamp(
                                            motion_event.event_time(),
                                            &self.window,
                                        )),
                                        history: Default::default(),
                                    },
                                ));
                            }
                            InputStatus::Handled
                        }
                        MotionAction::PointerUp => {
                            let idx = motion_event.pointer_index();
                            if let Some(p) = motion_event.pointers().nth(idx) {
                                self.window.dispatch_event(WindowEvent::internal(
                                    InternalEvent::Touch {
                                        id: p.pointer_id(),
                                        position: touch_pos_pointer(&p),
                                        phase: TouchPhase::Ended,
                                        event_time: Some(self.java_helper.input_timestamp(
                                            motion_event.event_time(),
                                            &self.window,
                                        )),
                                        history: Default::default(),
                                    },
                                ));
                            }
                            InputStatus::Handled
                        }
                        MotionAction::HoverMove => {
                            let position = position_for_event(motion_event, offset, scale);
                            let window_event = WindowEvent::PointerMoved { position };
                            result =
                                self.window.dispatch_event_with_result(window_event).map(|_| ());
                            InputStatus::Handled
                        }
                        MotionAction::Cancel | MotionAction::Outside => {
                            self.long_press.take();
                            self.cancel_menu_on_release();
                            for p in motion_event.pointers() {
                                self.window.dispatch_event(WindowEvent::internal(
                                    InternalEvent::Touch {
                                        id: p.pointer_id(),
                                        position: touch_pos_pointer(&p),
                                        phase: TouchPhase::Cancelled,
                                        event_time: Some(self.java_helper.input_timestamp(
                                            motion_event.event_time(),
                                            &self.window,
                                        )),
                                        history: Default::default(),
                                    },
                                ));
                            }
                            InputStatus::Handled
                        }
                        MotionAction::Scroll => {
                            let scroll_factors = self
                                .java_helper
                                .scroll_factors()
                                .unwrap_or_else(|e| print_jni_error(&self.app, e));
                            let (delta_x, delta_y) =
                                scroll_delta_for_event(motion_event, scroll_factors, scale);
                            if delta_x == 0. && delta_y == 0. {
                                InputStatus::Unhandled
                            } else {
                                result = self
                                    .window
                                    .dispatch_event_with_result(WindowEvent::PointerScrolled {
                                        position: position_for_event(motion_event, offset, scale),
                                        delta_x,
                                        delta_y,
                                    })
                                    .map(|_| ());
                                InputStatus::Handled
                            }
                        }
                        MotionAction::HoverEnter | MotionAction::HoverExit => {
                            InputStatus::Unhandled
                        }
                        _ => InputStatus::Unhandled,
                    }
                }
                InputEvent::TextEvent(state) => {
                    self.show_cursor_handles.set(false);
                    // remove the pre_edit
                    let event = if let Some(r) = state.compose_region {
                        let adjust =
                            |pos| if pos > r.start { pos - r.start + r.end } else { pos } as i32;
                        let mut key_event = KeyEvent::default();
                        key_event.text = i_slint_core::format!(
                            "{}{}",
                            &state.text[..r.start],
                            &state.text[r.end..]
                        );

                        InternalKeyEvent {
                            event_type: KeyEventType::UpdateComposition,
                            preedit_text: state.text[r.start..r.end].into(),
                            preedit_selection: Some(0..(r.end - r.start) as i32),
                            replacement_range: Some(i32::MIN..i32::MAX),
                            cursor_position: Some(adjust(state.selection.end)),
                            anchor_position: Some(adjust(state.selection.start)),
                            key_event,
                            ..Default::default()
                        }
                    } else {
                        let mut key_event = KeyEvent::default();
                        key_event.text = state.text.as_str().into();
                        InternalKeyEvent {
                            event_type: KeyEventType::CommitComposition,
                            replacement_range: Some(i32::MIN..i32::MAX),
                            cursor_position: Some(state.selection.end as _),
                            anchor_position: Some(state.selection.start as _),
                            key_event,
                            ..Default::default()
                        }
                    };
                    self.window.dispatch_event(WindowEvent::internal(event));
                    InputStatus::Handled
                }
                _ => InputStatus::Unhandled,
            });

            result?;

            if !read_input {
                return Ok(());
            }
        }
    }

    pub(crate) fn native_size(&self) -> PhysicalSize {
        self.app.native_window().map_or_else(Default::default, |w| PhysicalSize {
            width: w.width() as u32,
            height: w.height() as u32,
        })
    }

    pub(crate) fn sync_scale_factor(&self) -> Result<(), PlatformError> {
        let scale_factor = self.app.config().density().map(|dpi| dpi as f32 / 160.0).unwrap_or(1.0);
        if (scale_factor - self.window.scale_factor()).abs() > f32::EPSILON {
            self.window
                .dispatch_event_with_result(WindowEvent::ScaleFactorChanged { scale_factor })?;
        }
        Ok(())
    }

    fn attach_native_window(&self) -> Result<(), PlatformError> {
        let Some(w) = self.app.native_window() else { return Ok(()) };
        let size = PhysicalSize { width: w.width() as u32, height: w.height() as u32 };
        self.sync_scale_factor()?;
        self.renderer.set_window_handle(
            Arc::new(w),
            Arc::new(DummyDisplayHandle),
            size,
            self.requested_graphics_api.borrow().clone(),
            false,
        )?;
        self.resize()?;
        self.request_redraw();
        Ok(())
    }

    /// Shows the window over the whole activity, over the windows shown before.
    fn show_in_activity(&self) -> Result<(), PlatformError> {
        let previous = active_window();
        self.role.set(Role::Activity);
        ACTIVITY_WINDOWS.with_borrow_mut(|stack| stack.push(self.self_weak.clone()));
        if let Some(previous) = previous {
            previous.deactivate()?;
        }
        self.activate()
    }

    fn hide_from_activity(&self) -> Result<(), PlatformError> {
        let was_active = active_window().is_some_and(|w| std::ptr::eq(&*w, self));
        self.role.set(Role::Hidden);
        ACTIVITY_WINDOWS.with_borrow_mut(|stack| {
            stack.retain(|w| w.strong_count() > 0 && !std::ptr::eq(w.as_ptr(), self))
        });
        if was_active {
            self.deactivate()?;
            if let Some(next) = active_window() {
                next.activate()?;
            }
        }
        Ok(())
    }

    /// Makes this the window that renders to the activity's native window and receives its input.
    fn activate(&self) -> Result<(), PlatformError> {
        CURRENT_WINDOW.set(self.self_weak.clone());
        self.attach_native_window()?;
        self.window.dispatch_event_with_result(WindowEvent::WindowActiveChanged(true))?;
        Ok(())
    }

    /// Releases the activity's native window, which accepts only one rendering surface.
    fn deactivate(&self) -> Result<(), PlatformError> {
        self.long_press.take();
        self.cancel_menu_on_release();
        self.renderer.suspend()?;
        self.window.dispatch_event_with_result(WindowEvent::WindowActiveChanged(false))?;
        Ok(())
    }

    fn resize(&self) -> Result<(), PlatformError> {
        let Some(win) = self.app.native_window() else { return Ok(()) };
        let size = PhysicalSize { width: win.width() as u32, height: win.height() as u32 };

        let scale_factor = self.window.scale_factor();
        self.window.dispatch_event_with_result(WindowEvent::Resized {
            size: size.to_logical(scale_factor),
        })?;
        WindowInner::from_pub(&self.window).set_window_item_safe_area(
            self.internal(i_slint_core::InternalToken)
                .map(|internal| internal.safe_area_inset().to_logical(scale_factor))
                .unwrap_or_default(),
        );
        self.offset.set(Default::default());
        Ok(())
    }

    pub fn do_render(&self) -> Result<(), PlatformError> {
        // Android 9 takes the window of a stopped activity away without sending `TerminateWindow`,
        // and drawing on it fails.
        if self.stopped.get() {
            return Ok(());
        }
        if let Some(win) = self.app.native_window() {
            let o = self.offset.get();
            let _ = self.renderer.render_transformed(
                0.,
                (o.x as f32, o.y as f32),
                PhysicalSize { width: win.width() as _, height: win.height() as _ },
            )?;
        }
        Ok(())
    }

    pub fn set_requested_graphics_api(
        &self,
        requested_graphics_api: Option<i_slint_core::graphics::RequestedGraphicsAPI>,
    ) {
        *self.requested_graphics_api.borrow_mut() = requested_graphics_api;
    }

    pub(super) fn update_window_insets(
        &self,
        window_size: PhysicalSize,
        safe_area: PhysicalEdges,
        keyboard: PhysicalEdges,
    ) {
        let scale_factor = self.window.scale_factor();
        WindowInner::from_pub(&self.window)
            .set_window_item_safe_area(safe_area.to_logical(scale_factor));

        let window_size = window_size.to_logical(scale_factor);
        let keyboard = keyboard.to_logical(scale_factor);

        // Assume that the keyboard is only on one side.
        // The rectangle is relative to the window, which isn't at the screen's origin in split-screen.
        let rect = if keyboard.bottom > (0 as i_slint_core::Coord) {
            (
                LogicalPosition::new(
                    0.,
                    window_size.height - keyboard.bottom as i_slint_core::Coord,
                ),
                LogicalSize::new(window_size.width, keyboard.bottom as _),
            )
        } else if keyboard.top > (0 as i_slint_core::Coord) {
            (LogicalPosition::default(), LogicalSize::new(window_size.width, keyboard.top as _))
        } else if keyboard.left > (0 as i_slint_core::Coord) {
            (LogicalPosition::default(), LogicalSize::new(keyboard.left as _, window_size.height))
        } else if keyboard.right > (0 as i_slint_core::Coord) {
            (
                LogicalPosition::new(window_size.width - keyboard.right as i_slint_core::Coord, 0.),
                LogicalSize::new(keyboard.right as _, window_size.height),
            )
        } else {
            Default::default()
        };

        self.window.set_virtual_keyboard(rect.0, rect.1, i_slint_core::InternalToken);
    }
}

fn long_press_timeout() {
    let Some(adaptor) = CURRENT_WINDOW.with_borrow(|x| x.upgrade()) else { return };
    let Some(current) = adaptor.long_press.take() else { return };
    if let Some(focus_item) =
        i_slint_core::window::WindowInner::from_pub(&adaptor.window).focus_item.borrow().upgrade()
    {
        if let Some(text_input) = focus_item.downcast::<i_slint_core::items::TextInput>() {
            let text_input = text_input.as_pin_ref();
            let geometry = focus_item
                .geometry()
                .translate(focus_item.map_to_window(Default::default()).to_vector());
            if !geometry.contains(i_slint_core::lengths::logical_point_from_api(current.position)) {
                return;
            };
            // The handles show for a selection made by touch, even if the input method moved the
            // cursor and hid them since the finger went down.
            adaptor.show_cursor_handles.set(true);
            text_input.select_word_on_long_press(
                &(adaptor.clone() as Rc<dyn WindowAdapter>),
                &focus_item,
            );
            // Like in native text fields, the menu shows once the finger lifts.
            adaptor.show_menu_on_release.set(true);
            adaptor
                .java_helper
                .defer_action_menu(true)
                .unwrap_or_else(|e| print_jni_error(&adaptor.app, e))
        }
    };
}

/// Convert raw pointer coordinates to a LogicalPosition, applying the
/// display offset and scale factor.
fn pointer_logical_position(
    x: f32,
    y: f32,
    offset: PhysicalPosition,
    scale_factor: f32,
) -> LogicalPosition {
    PhysicalPosition::new(x as i32 - offset.x, y as i32 - offset.y).to_logical(scale_factor)
}

/// Convert the scroll axes of a mouse wheel event to the content displacement in logical pixels.
/// `scroll_factors` are the horizontal and vertical distance per wheel notch, in physical pixels.
fn scroll_delta_for_event(
    motion_event: &MotionEvent,
    (factor_x, factor_y): (f32, f32),
    scale: f32,
) -> (f32, f32) {
    // Android reports a wheel that turns up or tilts right as positive.
    // Its views then move their content down or to the left.
    motion_event.pointers().next().map_or((0., 0.), |p| {
        (
            -p.axis_value(Axis::Hscroll) * factor_x / scale,
            p.axis_value(Axis::Vscroll) * factor_y / scale,
        )
    })
}

fn position_for_event(
    motion_event: &MotionEvent,
    offset: PhysicalPosition,
    scale: f32,
) -> LogicalPosition {
    motion_event
        .pointers()
        .next()
        .map_or_else(Default::default, |p| pointer_logical_position(p.x(), p.y(), offset, scale))
}

fn button_for_event(
    motion_event: &MotionEvent,
    last_pressed_cell: &Cell<ButtonState>,
) -> PointerEventButton {
    //
    // The motion_event API has a method called action_button() which can be used to directly
    // determine the button associated with the event. However, the disadvantage of using the
    // action_button() API is that it relies on NDK 33 or higher, which implies that the output
    // application will only run on Android 13 or higher.
    //
    // This functionally equivalent method of computing the action button relies on the
    // button_state() call from the motion event, rather than action_button(). It is a bit more
    // complex than using action_button() directly, since the previous button state must be
    // tracked and used in the calculation for computing which button was toggled. However, this
    // will run on Android 12 (and possibly lower).
    //
    // See here for further discussion:
    //
    // https://stackoverflow.com/questions/75718566/amotionevent-getbuttonstate-returns-0-for-every-button-during-mouse-button-relea
    //
    let cur_pressed_state = motion_event.button_state();
    let last_pressed_state = last_pressed_cell.get();
    #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
    let toggled = match motion_event.action() {
        MotionAction::ButtonPress => {
            last_pressed_cell.set(cur_pressed_state);
            ButtonState((last_pressed_state.0 ^ cur_pressed_state.0) & cur_pressed_state.0)
        }
        MotionAction::ButtonRelease => {
            last_pressed_cell.set(cur_pressed_state);
            ButtonState((last_pressed_state.0 ^ cur_pressed_state.0) & last_pressed_state.0)
        }
        _ => ButtonState(0),
    };

    // if multiple buttons toggled, primary takes precedence, then secondary, etc.
    if toggled.primary() {
        return PointerEventButton::Left;
    }
    if toggled.secondary() {
        return PointerEventButton::Right;
    }
    if toggled.teriary() {
        return PointerEventButton::Middle;
    }
    if toggled.back() {
        return PointerEventButton::Back;
    }
    if toggled.forward() {
        return PointerEventButton::Forward;
    }
    return PointerEventButton::Other;
}

impl AndroidWindowAdapter {
    fn map_key_event(&self, key_event: &android_activity::input::KeyEvent) -> Option<WindowEvent> {
        let text = match self.layout_aware_text(key_event) {
            LayoutKey::Text(t) => t,
            // Dead-key press/release: the accent is stashed until the next key.
            // Swallow the event so nothing gets typed in the meantime.
            LayoutKey::Consumed => return None,
            LayoutKey::Fallback => map_key_code(key_event.key_code())?,
        };
        key_window_event(text, key_event.action(), key_event.repeat_count() > 0)
    }

    /// Dispatches a key that the input method sent through `InputConnection.sendKeyEvent()`.
    /// `unicode_char` is `KeyEvent.getUnicodeChar()`, which already honors the meta state
    /// (so Shift+A gives "A"), or 0 if the key produces no character.
    pub(crate) fn dispatch_input_method_key(
        &self,
        key_code: u32,
        unicode_char: u32,
        action: u32,
        repeat: bool,
    ) {
        let text = char::from_u32(unicode_char)
            .filter(|c| *c != '\0' && (!c.is_control() || matches!(c, '\t' | '\n' | '\r')))
            .map(SharedString::from)
            .or_else(|| map_key_code(Keycode::from(key_code)));
        let Some(event) =
            text.and_then(|text| key_window_event(text, KeyAction::from(action), repeat))
        else {
            return;
        };
        if let Ok(WindowEventDispatchResult::Accepted) =
            self.window.dispatch_event_with_result(event)
        {
            self.show_cursor_handles.set(false);
        }
    }

    /// Translate the key event into the Unicode character actually produced by the
    /// device's keyboard layout, honoring the active meta state (Shift, AltGr, …)
    /// and composing pending dead-key accents. Returns [`LayoutKey::Fallback`] for
    /// keys that don't produce Unicode (arrows, function keys, modifiers, …), so
    /// the caller can fall back to [`map_key_code`] for the special-key mapping.
    fn layout_aware_text(&self, key_event: &android_activity::input::KeyEvent) -> LayoutKey {
        let device_id = key_event.device_id();
        // Virtual devices (soft keyboard, injected events) have device_id == 0
        // and no character map — let the caller handle them via `map_key_code`.
        if device_id == 0 {
            return LayoutKey::Fallback;
        }
        let map = match self.app.device_key_character_map(device_id) {
            Ok(m) => m,
            Err(_) => return LayoutKey::Fallback,
        };
        let is_down = matches!(key_event.action(), KeyAction::Down | KeyAction::Multiple);
        match map.get(key_event.key_code(), key_event.meta_state()) {
            Ok(KeyMapChar::Unicode(c)) => {
                let composed = if let Some(accent) = self.pending_dead_key.get() {
                    if is_down {
                        self.pending_dead_key.set(None);
                    }
                    map.get_dead_char(accent, c).ok().flatten().unwrap_or(c)
                } else {
                    c
                };
                // Non-printable control chars (aside from Tab/CR/LF) are better
                // handled through `map_key_code`, which turns e.g. Backspace into
                // Key::Backspace rather than U+0008.
                if composed.is_control() && !matches!(composed, '\t' | '\n' | '\r') {
                    LayoutKey::Fallback
                } else {
                    LayoutKey::Text(SharedString::from(composed))
                }
            }
            Ok(KeyMapChar::CombiningAccent(a)) => {
                if is_down {
                    self.pending_dead_key.set(Some(a));
                }
                LayoutKey::Consumed
            }
            Ok(KeyMapChar::None) => LayoutKey::Fallback,
            Err(_) => LayoutKey::Fallback,
        }
    }
}

/// Outcome of [`AndroidWindowAdapter::layout_aware_text`].
enum LayoutKey {
    /// The layout produced a Unicode character (possibly the result of composing
    /// a pending dead-key accent with this key).
    Text(SharedString),
    /// The event was a dead-key press/release; the accent is being held for the
    /// next key. No event should be dispatched.
    Consumed,
    /// The layout has no Unicode for this key; use [`map_key_code`] instead.
    Fallback,
}

fn key_window_event(text: SharedString, action: KeyAction, repeat: bool) -> Option<WindowEvent> {
    match action {
        KeyAction::Down if repeat => Some(WindowEvent::KeyPressRepeated { text }),
        KeyAction::Down => Some(WindowEvent::KeyPressed { text }),
        KeyAction::Up => Some(WindowEvent::KeyReleased { text }),
        KeyAction::Multiple if repeat => Some(WindowEvent::KeyPressRepeated { text }),
        KeyAction::Multiple => Some(WindowEvent::KeyPressed { text }),
        _ => None,
    }
}

fn map_key_code(code: android_activity::input::Keycode) -> Option<SharedString> {
    match code {
        Keycode::Unknown => None,
        Keycode::SoftLeft => None,
        Keycode::SoftRight => None,
        Keycode::Home => None,
        Keycode::Back => Some(Key::Back.into()),
        Keycode::Call => None,
        Keycode::Endcall => None,
        Keycode::Keycode0 => Some("0".into()),
        Keycode::Keycode1 => Some("1".into()),
        Keycode::Keycode2 => Some("2".into()),
        Keycode::Keycode3 => Some("3".into()),
        Keycode::Keycode4 => Some("4".into()),
        Keycode::Keycode5 => Some("5".into()),
        Keycode::Keycode6 => Some("6".into()),
        Keycode::Keycode7 => Some("7".into()),
        Keycode::Keycode8 => Some("8".into()),
        Keycode::Keycode9 => Some("9".into()),
        Keycode::Star => Some("*".into()),
        Keycode::Pound => Some("#".into()),
        Keycode::DpadUp => Some(Key::UpArrow.into()),
        Keycode::DpadDown => Some(Key::DownArrow.into()),
        Keycode::DpadLeft => Some(Key::LeftArrow.into()),
        Keycode::DpadRight => Some(Key::RightArrow.into()),
        Keycode::DpadCenter => Some(Key::Return.into()),
        Keycode::VolumeUp => None,
        Keycode::VolumeDown => None,
        Keycode::Power => None,
        Keycode::Camera => None,
        Keycode::Clear => None,
        Keycode::A => Some("a".into()),
        Keycode::B => Some("b".into()),
        Keycode::C => Some("c".into()),
        Keycode::D => Some("d".into()),
        Keycode::E => Some("e".into()),
        Keycode::F => Some("f".into()),
        Keycode::G => Some("g".into()),
        Keycode::H => Some("h".into()),
        Keycode::I => Some("i".into()),
        Keycode::J => Some("j".into()),
        Keycode::K => Some("k".into()),
        Keycode::L => Some("l".into()),
        Keycode::M => Some("m".into()),
        Keycode::N => Some("n".into()),
        Keycode::O => Some("o".into()),
        Keycode::P => Some("p".into()),
        Keycode::Q => Some("q".into()),
        Keycode::R => Some("r".into()),
        Keycode::S => Some("s".into()),
        Keycode::T => Some("t".into()),
        Keycode::U => Some("u".into()),
        Keycode::V => Some("v".into()),
        Keycode::W => Some("w".into()),
        Keycode::X => Some("x".into()),
        Keycode::Y => Some("y".into()),
        Keycode::Z => Some("z".into()),
        Keycode::Comma => Some(",".into()),
        Keycode::Period => Some(".".into()),
        Keycode::AltLeft => Some(Key::Alt.into()),
        Keycode::AltRight => Some(Key::AltGr.into()),
        Keycode::ShiftLeft => Some(Key::Shift.into()),
        Keycode::ShiftRight => Some(Key::ShiftR.into()),
        Keycode::Tab => Some("\t".into()),
        Keycode::Space => Some(" ".into()),
        Keycode::Sym => None,
        Keycode::Explorer => None,
        Keycode::Envelope => None,
        Keycode::Enter => Some(Key::Return.into()),
        Keycode::Del => Some(Key::Backspace.into()),
        Keycode::Grave => Some("`".into()),
        Keycode::Minus => Some("-".into()),
        Keycode::Equals => Some("=".into()),
        Keycode::LeftBracket => Some("[".into()),
        Keycode::RightBracket => Some("]".into()),
        Keycode::Backslash => Some("\\".into()),
        Keycode::Semicolon => Some(";".into()),
        Keycode::Apostrophe => Some("'".into()),
        Keycode::Slash => Some("/".into()),
        Keycode::At => Some("@".into()),
        Keycode::Num => None,
        Keycode::Headsethook => None,
        Keycode::Focus => None,
        Keycode::Plus => Some("+".into()),
        Keycode::Menu => Some(Key::Menu.into()),
        Keycode::Notification => None,
        Keycode::Search => None,
        Keycode::MediaPlayPause => None,
        Keycode::MediaStop => None,
        Keycode::MediaNext => None,
        Keycode::MediaPrevious => None,
        Keycode::MediaRewind => None,
        Keycode::MediaFastForward => None,
        Keycode::Mute => None,
        Keycode::PageUp => Some(Key::PageUp.into()),
        Keycode::PageDown => Some(Key::PageDown.into()),
        Keycode::Pictsymbols => None,
        Keycode::SwitchCharset => None,
        Keycode::ButtonA => None,
        Keycode::ButtonB => None,
        Keycode::ButtonC => None,
        Keycode::ButtonX => None,
        Keycode::ButtonY => None,
        Keycode::ButtonZ => None,
        Keycode::ButtonL1 => None,
        Keycode::ButtonR1 => None,
        Keycode::ButtonL2 => None,
        Keycode::ButtonR2 => None,
        Keycode::ButtonThumbl => None,
        Keycode::ButtonThumbr => None,
        Keycode::ButtonStart => None,
        Keycode::ButtonSelect => None,
        Keycode::ButtonMode => None,
        Keycode::Escape => Some(Key::Escape.into()),
        Keycode::ForwardDel => Some(Key::Delete.into()),
        Keycode::CtrlLeft => Some(Key::Control.into()),
        Keycode::CtrlRight => Some(Key::ControlR.into()),
        Keycode::CapsLock => None,
        Keycode::ScrollLock => Some(Key::ScrollLock.into()),
        Keycode::MetaLeft => Some(Key::Meta.into()),
        Keycode::MetaRight => Some(Key::MetaR.into()),
        Keycode::Function => None,
        Keycode::Sysrq => Some(Key::SysReq.into()),
        Keycode::Break => None,
        Keycode::MoveHome => Some(Key::Home.into()),
        Keycode::MoveEnd => Some(Key::End.into()),
        Keycode::Insert => Some(Key::Insert.into()),
        Keycode::Forward => None,
        Keycode::MediaPlay => None,
        Keycode::MediaPause => None,
        Keycode::MediaClose => None,
        Keycode::MediaEject => None,
        Keycode::MediaRecord => None,
        Keycode::F1 => Some(Key::F1.into()),
        Keycode::F2 => Some(Key::F2.into()),
        Keycode::F3 => Some(Key::F3.into()),
        Keycode::F4 => Some(Key::F4.into()),
        Keycode::F5 => Some(Key::F5.into()),
        Keycode::F6 => Some(Key::F6.into()),
        Keycode::F7 => Some(Key::F7.into()),
        Keycode::F8 => Some(Key::F8.into()),
        Keycode::F9 => Some(Key::F9.into()),
        Keycode::F10 => Some(Key::F10.into()),
        Keycode::F11 => Some(Key::F11.into()),
        Keycode::F12 => Some(Key::F12.into()),
        Keycode::NumLock => None,
        Keycode::Numpad0 => Some("0".into()),
        Keycode::Numpad1 => Some("1".into()),
        Keycode::Numpad2 => Some("2".into()),
        Keycode::Numpad3 => Some("3".into()),
        Keycode::Numpad4 => Some("4".into()),
        Keycode::Numpad5 => Some("5".into()),
        Keycode::Numpad6 => Some("6".into()),
        Keycode::Numpad7 => Some("7".into()),
        Keycode::Numpad8 => Some("8".into()),
        Keycode::Numpad9 => Some("9".into()),
        Keycode::NumpadDivide => Some("/".into()),
        Keycode::NumpadMultiply => Some("*".into()),
        Keycode::NumpadSubtract => Some("-".into()),
        Keycode::NumpadAdd => Some("+".into()),
        Keycode::NumpadDot => Some(".".into()),
        Keycode::NumpadComma => Some(",".into()),
        Keycode::NumpadEnter => Some("\n".into()),
        Keycode::NumpadEquals => Some("=".into()),
        Keycode::NumpadLeftParen => Some("(".into()),
        Keycode::NumpadRightParen => Some(")".into()),
        Keycode::VolumeMute => None,
        Keycode::Info => None,
        Keycode::ChannelUp => None,
        Keycode::ChannelDown => None,
        Keycode::ZoomIn => None,
        Keycode::ZoomOut => None,
        Keycode::Tv => None,
        Keycode::Window => None,
        Keycode::Guide => None,
        Keycode::Dvr => None,
        Keycode::Bookmark => None,
        Keycode::Captions => None,
        Keycode::Settings => None,
        Keycode::TvPower => None,
        Keycode::TvInput => None,
        Keycode::StbPower => None,
        Keycode::StbInput => None,
        Keycode::AvrPower => None,
        Keycode::AvrInput => None,
        Keycode::ProgRed => None,
        Keycode::ProgGreen => None,
        Keycode::ProgYellow => None,
        Keycode::ProgBlue => None,
        Keycode::AppSwitch => None,
        Keycode::Button1 => None,
        Keycode::Button2 => None,
        Keycode::Button3 => None,
        Keycode::Button4 => None,
        Keycode::Button5 => None,
        Keycode::Button6 => None,
        Keycode::Button7 => None,
        Keycode::Button8 => None,
        Keycode::Button9 => None,
        Keycode::Button10 => None,
        Keycode::Button11 => None,
        Keycode::Button12 => None,
        Keycode::Button13 => None,
        Keycode::Button14 => None,
        Keycode::Button15 => None,
        Keycode::Button16 => None,
        Keycode::LanguageSwitch => None,
        Keycode::MannerMode => None,
        Keycode::Keycode3dMode => None,
        Keycode::Contacts => None,
        Keycode::Calendar => None,
        Keycode::Music => None,
        Keycode::Calculator => None,
        Keycode::ZenkakuHankaku => None,
        Keycode::Eisu => None,
        Keycode::Muhenkan => None,
        Keycode::Henkan => None,
        Keycode::KatakanaHiragana => None,
        Keycode::Yen => None,
        Keycode::Ro => None,
        Keycode::Kana => None,
        Keycode::Assist => None,
        Keycode::BrightnessDown => None,
        Keycode::BrightnessUp => None,
        Keycode::MediaAudioTrack => None,
        Keycode::Sleep => None,
        Keycode::Wakeup => None,
        Keycode::Pairing => None,
        Keycode::MediaTopMenu => None,
        Keycode::Keycode11 => None,
        Keycode::Keycode12 => None,
        Keycode::LastChannel => None,
        Keycode::TvDataService => None,
        Keycode::VoiceAssist => None,
        Keycode::TvRadioService => None,
        Keycode::TvTeletext => None,
        Keycode::TvNumberEntry => None,
        Keycode::TvTerrestrialAnalog => None,
        Keycode::TvTerrestrialDigital => None,
        Keycode::TvSatellite => None,
        Keycode::TvSatelliteBs => None,
        Keycode::TvSatelliteCs => None,
        Keycode::TvSatelliteService => None,
        Keycode::TvNetwork => None,
        Keycode::TvAntennaCable => None,
        Keycode::TvInputHdmi1 => None,
        Keycode::TvInputHdmi2 => None,
        Keycode::TvInputHdmi3 => None,
        Keycode::TvInputHdmi4 => None,
        Keycode::TvInputComposite1 => None,
        Keycode::TvInputComposite2 => None,
        Keycode::TvInputComponent1 => None,
        Keycode::TvInputComponent2 => None,
        Keycode::TvInputVga1 => None,
        Keycode::TvAudioDescription => None,
        Keycode::TvAudioDescriptionMixUp => None,
        Keycode::TvAudioDescriptionMixDown => None,
        Keycode::TvZoomMode => None,
        Keycode::TvContentsMenu => None,
        Keycode::TvMediaContextMenu => None,
        Keycode::TvTimerProgramming => None,
        Keycode::Help => None,
        Keycode::NavigatePrevious => None,
        Keycode::NavigateNext => None,
        Keycode::NavigateIn => None,
        Keycode::NavigateOut => None,
        Keycode::StemPrimary => None,
        Keycode::Stem1 => None,
        Keycode::Stem2 => None,
        Keycode::Stem3 => None,
        Keycode::DpadUpLeft => None,
        Keycode::DpadDownLeft => None,
        Keycode::DpadUpRight => None,
        Keycode::DpadDownRight => None,
        Keycode::MediaSkipForward => None,
        Keycode::MediaSkipBackward => None,
        Keycode::MediaStepForward => None,
        Keycode::MediaStepBackward => None,
        Keycode::SoftSleep => None,
        Keycode::Cut => None,
        Keycode::Copy => None,
        Keycode::Paste => None,
        Keycode::SystemNavigationUp => None,
        Keycode::SystemNavigationDown => None,
        Keycode::SystemNavigationLeft => None,
        Keycode::SystemNavigationRight => None,
        Keycode::AllApps => None,
        Keycode::Refresh => None,
        Keycode::ThumbsUp => None,
        Keycode::ThumbsDown => None,
        Keycode::ProfileSwitch => None,
        _ => None,
    }
}

/// A dummy display handle that's Send + Sync. Required by wgpu, but harmless as
/// raw_window_handel::AndroidDisplayHandle is an empty struct.
pub(crate) struct DummyDisplayHandle;
impl raw_window_handle::HasDisplayHandle for DummyDisplayHandle {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Ok(raw_window_handle::DisplayHandle::android())
    }
}
