// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use std::{
    collections::HashSet,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::Arc,
};

use i_slint_compiler::object_tree::ElementLocation;
use i_slint_compiler::source_path::SourcePath;
use i_slint_core::item_tree::ItemWeak;
use i_slint_core::textlayout::sharedparley::fontique;
use lsp_types::Url;
use slint_interpreter::ComponentInstance;

use crate::inspector::{Highlight, InspectorOverlay};
use crate::preview_sessions::PreviewSessionEvent;
use crate::protocol::{
    DebuggerToPreviewMessage, DebuggerToPreviewNotification, PreviewComponent, PreviewToLsp,
    PreviewToLspMessage,
};

/// The part of a preview that serves the editor's tools,
/// shared by every preview that runs a [`crate::preview_sessions::PreviewSession`].
///
/// It forwards the `debug()` output to the editor, draws the editor's and debugger's highlight,
/// and registers the fonts the editor sends.
/// With the `system-testing` feature, it also answers the debugger's system-testing requests
/// and runs its inspect mode.
/// Pass each [`PreviewSessionEvent`] to [`Self::handle_event()`],
/// and call [`Self::show()`] for each component instance the preview puts on screen.
pub struct DebugAgent {
    inspector: Option<Rc<InspectorOverlay>>,
    editor_highlight: Option<ElementLocation>,
    debugger_highlight: Option<ItemWeak>,
    registered_fonts: HashSet<Url>,
    to_editor: Weak<dyn PreviewToLsp>,
    #[cfg(feature = "system-testing")]
    inspect_mode: Rc<crate::inspect_mode::InspectMode>,
}

/// A [`PreviewSessionEvent`] that changes what the preview shows,
/// returned by [`DebugAgent::handle_event()`] for the preview to handle.
pub enum PreviewUpdate {
    ShowPreview { component: PreviewComponent },
    ContentsChanged,
}

impl DebugAgent {
    /// Forwards the `debug()` output to `to_editor` until the agent is dropped.
    /// The agent replaces the log message handler of the global context,
    /// so keep one agent at a time.
    pub fn new(
        to_editor: Weak<dyn PreviewToLsp>,
    ) -> Result<Self, slint_interpreter::PlatformError> {
        let log_to_editor = to_editor.clone();
        i_slint_backend_selector::with_global_context(|context| {
            context.set_log_message_handler(Some(Box::new(move |message| {
                let arguments = message.message_arguments();
                let location = message
                    .location()
                    .map(|location| (PathBuf::from(location.path), location.line, location.column));
                if let Some((file, line, column)) = &location {
                    tracing::info!(
                        "DEBUG {file}:{line}:{column}> {arguments}",
                        file = file.display()
                    );
                } else {
                    tracing::info!("DEBUG> {arguments}");
                }
                let Some(to_editor) = log_to_editor.upgrade() else { return };
                to_editor
                    .send(&PreviewToLspMessage::DebugMessage {
                        location,
                        message: arguments.to_string(),
                    })
                    .ok();
            })))
        })?;
        Ok(Self {
            inspector: None,
            editor_highlight: None,
            debugger_highlight: None,
            registered_fonts: HashSet::new(),
            #[cfg(feature = "system-testing")]
            inspect_mode: crate::inspect_mode::InspectMode::new(to_editor.clone()),
            to_editor,
        })
    }

    /// Handles `event` for `shown`, the instance on screen,
    /// unless the event changes what the preview shows.
    pub fn handle_event(
        &mut self,
        event: PreviewSessionEvent,
        shown: Option<&ComponentInstance>,
    ) -> Option<PreviewUpdate> {
        match event {
            PreviewSessionEvent::ShowPreview { component } => {
                return Some(PreviewUpdate::ShowPreview { component });
            }
            PreviewSessionEvent::ContentsChanged => return Some(PreviewUpdate::ContentsChanged),
            PreviewSessionEvent::SetUserSettings { .. } => {}
            PreviewSessionEvent::HighlightFromEditor { url, offset } => {
                tracing::debug!("Highlighting {url:?} at {offset}");
                self.highlight_from_editor(
                    url.map(|url| ElementLocation {
                        path: SourcePath::from_url(&url),
                        offset: offset.into(),
                    }),
                    shown,
                );
            }
            PreviewSessionEvent::RegisterFont { url, contents } => {
                if !self.registered_fonts.insert(url.clone()) {
                    tracing::debug!("Font {url} already registered, skipping");
                    return None;
                }
                let len = contents.len();
                // Wrap the already-Arc-backed bytes in a Blob without copying.
                let blob = fontique::Blob::new(Arc::new(contents));
                i_slint_backend_selector::with_global_context(|context| {
                    context.font_context().borrow_mut().register_fonts(blob);
                })
                .ok();
                tracing::debug!("Registered font {url} ({len} bytes)");
            }
            PreviewSessionEvent::Debugger {
                id,
                message: DebuggerToPreviewMessage::SystemTestRequest(request),
            } => {
                crate::system_testing::answer_request(id, request, self.to_editor.clone());
            }
            #[cfg(feature = "system-testing")]
            PreviewSessionEvent::DebuggerNotification(
                DebuggerToPreviewNotification::SetInspectMode { enabled },
            ) => {
                use slint_interpreter::ComponentHandle as _;
                let changed = self.inspect_mode.set_enabled(enabled);
                if let Some(shown) = shown.filter(|_| changed && enabled)
                    && let Err(error) =
                        i_slint_core::window::WindowInner::from_pub(shown.window()).bring_to_front()
                {
                    tracing::warn!("Cannot bring the preview to the front: {error}");
                }
            }
            #[cfg(not(feature = "system-testing"))]
            PreviewSessionEvent::DebuggerNotification(
                DebuggerToPreviewNotification::SetInspectMode { .. },
            ) => {}
            PreviewSessionEvent::DebuggerNotification(
                DebuggerToPreviewNotification::HighlightItem { handle },
            ) => {
                let item = handle.and_then(|handle| match crate::system_testing::item(handle) {
                    Ok(item) => Some(item.downgrade()),
                    Err(error) => {
                        tracing::debug!("Cannot highlight the element {handle:?}: {error}");
                        None
                    }
                });
                self.highlight_from_debugger(item, shown);
            }
        }
        None
    }

    /// Creates the inspector overlay in `window`, unless it exists.
    /// Call it before the first [`Self::show()`].
    pub async fn create_overlay(
        &mut self,
        window: &i_slint_core::api::Window,
    ) -> anyhow::Result<()> {
        if self.inspector.is_none() {
            let inspector = Rc::new(InspectorOverlay::new(window).await?);
            #[cfg(feature = "system-testing")]
            self.inspect_mode.set_overlay(Rc::downgrade(&inspector));
            self.inspector = Some(inspector);
        }
        Ok(())
    }

    /// Draws the highlight over `instance`, which the preview just put on screen.
    pub fn show(&self, instance: &ComponentInstance) -> anyhow::Result<()> {
        let inspector =
            self.inspector.as_ref().ok_or_else(|| anyhow::anyhow!("No inspector overlay"))?;
        inspector.attach()?;
        #[cfg(feature = "system-testing")]
        self.inspect_mode.clear_hover();
        inspector.update(Some(instance), self.highlight().as_ref());
        Ok(())
    }

    /// Removes the highlight before the preview takes its instance off screen.
    pub fn hide(&self) {
        if let Some(inspector) = &self.inspector {
            inspector.detach();
        }
    }

    /// Forgets the highlight of an editor that disconnected,
    /// removes it from `shown`, the instance on screen, and ends inspect mode.
    pub fn reset(&mut self, shown: Option<&ComponentInstance>) {
        #[cfg(feature = "system-testing")]
        self.inspect_mode.set_enabled(false);
        self.editor_highlight = None;
        self.debugger_highlight = None;
        self.update_highlight(shown);
    }

    fn highlight_from_editor(
        &mut self,
        location: Option<ElementLocation>,
        shown: Option<&ComponentInstance>,
    ) {
        self.editor_highlight = location;
        self.debugger_highlight = None;
        self.update_highlight(shown);
    }

    fn highlight_from_debugger(
        &mut self,
        item: Option<ItemWeak>,
        shown: Option<&ComponentInstance>,
    ) {
        self.debugger_highlight = item;
        self.update_highlight(shown);
    }

    fn highlight(&self) -> Option<Highlight> {
        self.debugger_highlight
            .clone()
            .map(Highlight::Item)
            .or_else(|| self.editor_highlight.clone().map(Highlight::Source))
    }

    fn update_highlight(&self, shown: Option<&ComponentInstance>) {
        if let Some(inspector) = &self.inspector {
            inspector.update(shown, self.highlight().as_ref());
        }
    }
}

impl Drop for DebugAgent {
    fn drop(&mut self) {
        #[cfg(feature = "system-testing")]
        self.inspect_mode.set_enabled(false);
        i_slint_backend_selector::with_global_context(|context| {
            context.set_log_message_handler(None);
        })
        .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoEditor;

    impl PreviewToLsp for NoEditor {
        fn send(&self, _: &PreviewToLspMessage) -> crate::protocol::Result<()> {
            Ok(())
        }
    }

    fn agent() -> DebugAgent {
        DebugAgent {
            inspector: None,
            editor_highlight: None,
            debugger_highlight: None,
            registered_fonts: HashSet::new(),
            to_editor: Weak::<NoEditor>::new(),
            #[cfg(feature = "system-testing")]
            inspect_mode: crate::inspect_mode::InspectMode::new(Weak::<NoEditor>::new()),
        }
    }

    fn location(offset: u32) -> ElementLocation {
        ElementLocation { path: SourcePath::new("main.slint"), offset: offset.into() }
    }

    #[test]
    fn the_last_highlight_sent_is_shown_and_the_debugger_hands_back_to_the_editor() {
        let mut agent = agent();
        agent.highlight_from_editor(Some(location(1)), None);
        agent.highlight_from_debugger(Some(ItemWeak::default()), None);
        assert!(matches!(agent.highlight(), Some(Highlight::Item(_))));
        agent.highlight_from_debugger(None, None);
        assert!(
            matches!(agent.highlight(), Some(Highlight::Source(source)) if source == location(1))
        );

        agent.highlight_from_debugger(Some(ItemWeak::default()), None);
        agent.highlight_from_editor(Some(location(2)), None);
        assert!(
            matches!(agent.highlight(), Some(Highlight::Source(source)) if source == location(2))
        );
        agent.highlight_from_debugger(None, None);
        assert!(
            matches!(agent.highlight(), Some(Highlight::Source(source)) if source == location(2))
        );
        agent.highlight_from_editor(None, None);
        assert!(agent.highlight().is_none());
    }
}

#[cfg(all(test, feature = "system-testing"))]
mod inspect_mode_tests {
    use super::*;
    use crate::preview_sessions::{show_definition, tests::CaptureToEditor};
    use crate::protocol::{PreviewToDebuggerNotification, SystemTestHandle};
    use i_slint_core::api::LogicalPosition;
    use i_slint_core::platform::{PointerEventButton, WindowEvent};
    use slint_interpreter::{ComponentHandle as _, Value};

    const SOURCE: &str = r#"
        export component App inherits Window {
            width: 100px;
            height: 100px;
            in-out property <int> clicks;
            in-out property <int> key-presses;
            in-out property <int> key-releases;
            out property <bool> hover: area.has-hover;
            scope := FocusScope {
                key-pressed(event) => { root.key-presses += 1; accept }
                key-released(event) => { root.key-releases += 1; accept }
            }
            Rectangle { x: 0; y: 0; width: 60px; height: 60px; background: red; }
            Rectangle { x: 20px; y: 20px; width: 60px; height: 60px; background: blue; }
            area := TouchArea {
                x: 0;
                y: 80px;
                width: 100px;
                height: 20px;
                mouse-cursor: pointer;
                clicked => { root.clicks += 1; }
            }
            popup := PopupWindow {
                x: 0;
                y: 0;
                width: 30px;
                height: 30px;
                Rectangle { background: green; }
            }
            public function open-popup() { popup.show(); }
            public function close-popup() { popup.close(); }
            in property <bool> shown: true;
            if root.shown: Rectangle { x: 85px; y: 0; width: 10px; height: 10px; }
            init => { scope.focus(); }
        }
    "#;

    const BELOW: [f32; 4] = [0., 0., 60., 60.];
    const ABOVE: [f32; 4] = [20., 20., 60., 60.];
    const POPUP: [f32; 4] = [0., 0., 30., 30.];

    impl CaptureToEditor {
        fn modes_left(&self) -> usize {
            let left = PreviewToLspMessage::DebuggerNotification(
                PreviewToDebuggerNotification::InspectModeLeft,
            );
            self.0.borrow().iter().filter(|message| **message == left).count()
        }

        fn selections(&self) -> Vec<SystemTestHandle> {
            self.0
                .borrow()
                .iter()
                .filter_map(|message| match message {
                    PreviewToLspMessage::DebuggerNotification(
                        PreviewToDebuggerNotification::InspectSelected { handle, source: None },
                    ) => Some(*handle),
                    _ => None,
                })
                .collect()
        }
    }

    struct Preview {
        recorder: Rc<CaptureToEditor>,
        agent: DebugAgent,
        definition: slint_interpreter::ComponentDefinition,
        instance: Option<ComponentInstance>,
    }

    impl Preview {
        fn new() -> Self {
            i_slint_backend_testing::init_no_event_loop();
            let recorder = Rc::new(CaptureToEditor::default());
            let to_editor: Rc<dyn PreviewToLsp> = recorder.clone();
            let agent = DebugAgent::new(Rc::downgrade(&to_editor)).unwrap();
            let mut compiler = slint_interpreter::Compiler::default();
            compiler.set_overrides(
                i_slint_compiler::project_file::Overrides {
                    debug_info: Some(true),
                    ..Default::default()
                },
                i_slint_core::InternalToken,
            );
            let result = i_slint_compiler::poll_ready(
                compiler.build_from_source(SOURCE.into(), "app.slint".into()),
            );
            assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
            let definition = result.component("App").unwrap();
            Self { recorder, agent, definition, instance: None }
        }

        /// Shows a new instance, in the window of the last one if any, as a reload does.
        fn show(&mut self) {
            i_slint_compiler::poll_ready(show_definition(
                &self.definition,
                &mut self.instance,
                &mut self.agent,
                &mut Some(async |_: &i_slint_core::api::Window| {}),
            ))
            .unwrap();
        }

        fn instance(&self) -> &ComponentInstance {
            self.instance.as_ref().unwrap()
        }

        fn window_adapter(&self) -> i_slint_core::window::WindowAdapterRc {
            i_slint_core::window::WindowInner::from_pub(self.instance().window()).window_adapter()
        }

        fn notify(&mut self, notification: DebuggerToPreviewNotification) {
            let event = PreviewSessionEvent::DebuggerNotification(notification);
            assert!(self.agent.handle_event(event, self.instance.as_ref()).is_none());
        }

        fn inspect(&mut self, enabled: bool) {
            self.notify(DebuggerToPreviewNotification::SetInspectMode { enabled });
        }

        fn dispatch(&self, event: WindowEvent) {
            self.instance().window().dispatch_event(event);
        }

        fn move_to(&self, x: f32, y: f32) {
            self.dispatch(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
        }

        fn press(&self, x: f32, y: f32) {
            self.dispatch(WindowEvent::PointerPressed {
                position: LogicalPosition::new(x, y),
                button: PointerEventButton::Left,
            });
        }

        fn release(&self, x: f32, y: f32) {
            self.dispatch(WindowEvent::PointerReleased {
                position: LogicalPosition::new(x, y),
                button: PointerEventButton::Left,
            });
        }

        fn click(&self, x: f32, y: f32) {
            i_slint_backend_testing::testing_backend::send_mouse_click(
                x,
                y,
                &self.window_adapter(),
            );
        }

        fn key(&self) {
            self.dispatch(WindowEvent::KeyPressed { text: "a".into() });
            self.dispatch(WindowEvent::KeyReleased { text: "a".into() });
        }

        fn property(&self, name: &str) -> Value {
            self.instance().get_property(name).unwrap()
        }

        fn drawn(&self) -> Vec<[f32; 4]> {
            self.agent.inspector.as_ref().unwrap().drawn()
        }

        fn drawn_in_popups(&self) -> Vec<Vec<[f32; 4]>> {
            self.agent.inspector.as_ref().unwrap().drawn_in_popups()
        }

        /// Returns the rectangle of the element that `handle` refers to.
        fn rect_of(&self, handle: SystemTestHandle) -> [f32; 4] {
            let item = crate::system_testing::item(handle).unwrap();
            let rect =
                self.instance().item_position(&item, i_slint_core::InternalToken).unwrap().rect;
            [rect.origin.x, rect.origin.y, rect.size.width, rect.size.height]
        }

        fn handle_at(&self, x: f32, y: f32) -> SystemTestHandle {
            handle_at(&self.window_adapter(), x, y)
        }

        fn cursor(&self) -> i_slint_core::cursor::MouseCursorInner {
            i_slint_backend_testing::access_testing_window(self.instance().window(), |window| {
                window.mouse_cursor()
            })
        }

        fn open_native_popup(&self) -> i_slint_core::window::WindowAdapterRc {
            let window = self.instance().window();
            i_slint_backend_testing::access_testing_window(window, |window| {
                window.use_native_popup(true)
            });
            self.instance().invoke("open-popup", &[]).unwrap();
            i_slint_backend_testing::native_popup_windows(window).unwrap().remove(0)
        }
    }

    fn handle_at(
        window: &i_slint_core::window::WindowAdapterRc,
        x: f32,
        y: f32,
    ) -> SystemTestHandle {
        crate::system_testing::element_at(window, LogicalPosition::new(x, y)).unwrap().unwrap()
    }

    /// The hover replaces the debugger's highlight until the pointer leaves the window.
    #[test]
    fn hovering_draws_only_the_topmost_element() {
        let mut preview = Preview::new();
        preview.show();
        let below = preview.handle_at(10., 10.);
        preview.notify(DebuggerToPreviewNotification::HighlightItem { handle: Some(below) });
        assert_eq!(preview.drawn(), [BELOW]);
        preview.inspect(true);
        preview.move_to(40., 40.);
        assert_eq!(preview.drawn(), [ABOVE]);
        preview.notify(DebuggerToPreviewNotification::HighlightItem { handle: Some(below) });
        assert_eq!(preview.drawn(), [ABOVE]);
        preview.dispatch(WindowEvent::PointerExited);
        assert_eq!(preview.drawn(), [BELOW]);
    }

    /// Once the app removes the hovered element, nothing is drawn until the next move,
    /// not even the debugger's highlight.
    #[test]
    fn a_removed_element_is_not_highlighted() {
        let mut preview = Preview::new();
        preview.show();
        let below = preview.handle_at(10., 10.);
        preview.notify(DebuggerToPreviewNotification::HighlightItem { handle: Some(below) });
        preview.inspect(true);
        preview.move_to(90., 5.);
        assert_eq!(preview.drawn(), [[85., 0., 10., 10.]]);
        preview.instance().set_property("shown", Value::Bool(false)).unwrap();
        assert!(preview.drawn().is_empty());
        preview.move_to(40., 40.);
        assert_eq!(preview.drawn(), [ABOVE]);
    }

    /// Each click selects the topmost element, and the mode stays on.
    #[test]
    fn each_click_sends_a_selection() {
        let mut preview = Preview::new();
        preview.show();
        preview.inspect(true);
        preview.click(40., 40.);
        let selections = preview.recorder.selections();
        assert_eq!(selections.len(), 1);
        assert_eq!(preview.rect_of(selections[0]), ABOVE);
        preview.click(10., 10.);
        let selections = preview.recorder.selections();
        assert_eq!(selections.len(), 2);
        assert_eq!(preview.rect_of(selections[1]), BELOW);
    }

    /// A release selects nothing unless its press began in inspect mode.
    #[test]
    fn a_release_of_an_earlier_press_selects_nothing() {
        let mut preview = Preview::new();
        preview.show();
        preview.press(40., 40.);
        preview.inspect(true);
        preview.release(40., 40.);
        assert!(preview.recorder.selections().is_empty());
        preview.click(40., 40.);
        assert_eq!(preview.recorder.selections().len(), 1);
    }

    /// A click in a native popup highlights and selects its element there.
    /// A press in the popup doesn't select on a release in the main window.
    #[test]
    fn clicks_select_in_native_popups() {
        let mut preview = Preview::new();
        preview.show();
        let popup = preview.open_native_popup();
        preview.inspect(true);
        let position = LogicalPosition::new(10., 10.);
        let button = PointerEventButton::Left;
        popup.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        popup.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        let selections = preview.recorder.selections();
        assert_eq!(selections.len(), 1);
        assert_eq!(selections[0], handle_at(&popup, 10., 10.));
        assert_ne!(selections[0], preview.handle_at(10., 10.));
        assert!(preview.drawn().is_empty());
        assert_eq!(preview.drawn_in_popups(), [[POPUP]]);

        popup.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        preview.release(40., 40.);
        assert_eq!(preview.recorder.selections().len(), 1);
        preview.click(40., 40.);
        assert_eq!(preview.recorder.selections().len(), 2);
    }

    /// The debugger highlights an element of a native popup in the popup's own window.
    #[test]
    fn the_debugger_highlights_in_native_popups() {
        let mut preview = Preview::new();
        preview.show();
        let popup = preview.open_native_popup();
        let handle = Some(handle_at(&popup, 10., 10.));
        preview.notify(DebuggerToPreviewNotification::HighlightItem { handle });
        assert!(preview.drawn().is_empty());
        assert_eq!(preview.drawn_in_popups(), [[POPUP]]);
        preview.notify(DebuggerToPreviewNotification::HighlightItem { handle: None });
        assert_eq!(preview.drawn_in_popups(), [[[0.; 4]; 0]]);
    }

    /// The pointer can enter a native popup before the main window sees it leave.
    /// Only leaving the popup clears the highlight there.
    #[test]
    fn leaving_the_main_window_keeps_the_hover_in_a_native_popup() {
        let mut preview = Preview::new();
        preview.show();
        let popup = preview.open_native_popup();
        preview.inspect(true);
        preview.move_to(40., 40.);
        let position = LogicalPosition::new(10., 10.);
        popup.window().dispatch_event(WindowEvent::PointerMoved { position });
        preview.dispatch(WindowEvent::PointerExited);
        assert_eq!(preview.drawn_in_popups(), [[POPUP]]);
        popup.window().dispatch_event(WindowEvent::PointerExited);
        assert_eq!(preview.drawn_in_popups(), [[[0.; 4]; 0]]);
    }

    /// Closing a native popup frees its window and brings back the debugger's highlight,
    /// though the popup never sees the pointer leave.
    #[test]
    fn closing_a_hovered_native_popup_shows_the_debugger_highlight() {
        let mut preview = Preview::new();
        preview.show();
        let below = preview.handle_at(10., 10.);
        preview.notify(DebuggerToPreviewNotification::HighlightItem { handle: Some(below) });
        let popup = preview.open_native_popup();
        preview.inspect(true);
        let position = LogicalPosition::new(10., 10.);
        popup.window().dispatch_event(WindowEvent::PointerMoved { position });
        assert!(preview.drawn().is_empty());
        assert_eq!(preview.drawn_in_popups(), [[POPUP]]);
        let popup_window = Rc::downgrade(&popup);
        drop(popup);

        preview.instance().invoke("close-popup", &[]).unwrap();
        assert_eq!(preview.drawn(), [BELOW]);
        assert!(preview.drawn_in_popups().is_empty());
        assert!(popup_window.upgrade().is_none());
    }

    /// The app gets no pointer or key input while the mode is on.
    #[test]
    fn the_app_is_frozen_until_the_mode_ends() {
        let mut preview = Preview::new();
        preview.show();
        preview.inspect(true);
        preview.click(50., 90.);
        preview.key();
        assert_eq!(preview.property("clicks"), Value::Number(0.));
        assert_eq!(preview.property("hover"), Value::Bool(false));
        assert_eq!(preview.property("key-presses"), Value::Number(0.));
        assert_eq!(preview.property("key-releases"), Value::Number(0.));
        preview.inspect(false);
        preview.click(50., 90.);
        assert_eq!(preview.property("clicks"), Value::Number(1.));
    }

    /// The crosshair replaces the app's own cursor until the mode ends.
    #[test]
    fn the_cursor_is_a_crosshair_in_the_mode() {
        use i_slint_core::cursor::MouseCursorInner;
        use i_slint_core::items::BuiltInMouseCursor;
        let mut preview = Preview::new();
        preview.show();
        preview.move_to(50., 90.);
        assert_eq!(preview.cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Pointer));
        preview.inspect(true);
        preview.move_to(50., 90.);
        assert_eq!(preview.cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Crosshair));
        preview.inspect(false);
        preview.move_to(50., 90.);
        assert_eq!(preview.cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Pointer));
    }

    /// Escape ends the mode when it's released, tells the debugger once and never reaches the app.
    #[test]
    fn escape_in_the_preview_leaves_the_mode() {
        let mut preview = Preview::new();
        preview.show();
        let below = preview.handle_at(10., 10.);
        preview.notify(DebuggerToPreviewNotification::HighlightItem { handle: Some(below) });
        preview.inspect(true);
        preview.move_to(40., 40.);
        let escape = i_slint_core::SharedString::from(i_slint_core::platform::Key::Escape);
        preview.dispatch(WindowEvent::KeyPressed { text: escape.clone() });
        preview.dispatch(WindowEvent::KeyPressRepeated { text: escape.clone() });
        assert_eq!(preview.recorder.modes_left(), 0);
        preview.dispatch(WindowEvent::KeyReleased { text: escape });
        assert_eq!(preview.recorder.modes_left(), 1);
        assert_eq!(preview.drawn(), [BELOW]);
        assert_eq!(preview.property("key-presses"), Value::Number(0.));
        assert_eq!(preview.property("key-releases"), Value::Number(0.));
        preview.click(50., 90.);
        assert_eq!(preview.property("clicks"), Value::Number(1.));
        assert!(preview.recorder.selections().is_empty());
        preview.inspect(true);
        preview.click(40., 40.);
        assert_eq!(preview.recorder.selections().len(), 1);
    }

    /// Only an Escape pressed in the mode ends it,
    /// so repeats and the release of an earlier one don't.
    #[test]
    fn an_escape_held_from_before_keeps_the_mode() {
        let mut preview = Preview::new();
        preview.show();
        let escape = i_slint_core::SharedString::from(i_slint_core::platform::Key::Escape);
        preview.dispatch(WindowEvent::KeyPressed { text: escape.clone() });
        preview.inspect(true);
        preview.dispatch(WindowEvent::KeyPressRepeated { text: escape.clone() });
        preview.dispatch(WindowEvent::KeyReleased { text: escape });
        assert_eq!(preview.recorder.modes_left(), 0);
        preview.click(50., 90.);
        assert_eq!(preview.property("clicks"), Value::Number(0.));
    }

    /// A reload keeps the mode on, and clears the hover until the next move.
    #[test]
    fn the_mode_lasts_across_reloads() {
        let mut preview = Preview::new();
        preview.show();
        preview.inspect(true);
        preview.move_to(40., 40.);
        assert_eq!(preview.drawn(), [ABOVE]);
        let _old = preview.instance().clone_strong();
        preview.show();
        assert!(preview.drawn().is_empty());
        preview.click(50., 90.);
        assert_eq!(preview.property("clicks"), Value::Number(0.));
        assert_eq!(preview.recorder.selections().len(), 1);
    }

    /// The mode can start before the preview shows anything.
    #[test]
    fn the_mode_takes_the_input_of_the_first_instance() {
        let mut preview = Preview::new();
        preview.inspect(true);
        preview.show();
        preview.click(50., 90.);
        assert_eq!(preview.property("clicks"), Value::Number(0.));
        assert_eq!(preview.recorder.selections().len(), 1);
    }

    /// A disconnected editor or a dropped agent ends the mode, without telling the debugger.
    #[test]
    fn reset_and_drop_end_the_mode() {
        let mut preview = Preview::new();
        preview.show();
        preview.inspect(true);
        preview.click(50., 90.);
        assert_eq!(preview.property("clicks"), Value::Number(0.));
        preview.recorder.0.borrow_mut().clear();
        preview.agent.reset(preview.instance.as_ref());
        preview.click(50., 90.);
        assert_eq!(preview.property("clicks"), Value::Number(1.));
        assert!(preview.recorder.0.borrow().is_empty());

        preview.inspect(true);
        preview.click(50., 90.);
        assert_eq!(preview.property("clicks"), Value::Number(1.));
        preview.recorder.0.borrow_mut().clear();
        let Preview { recorder, agent, instance, .. } = preview;
        drop(agent);
        assert!(recorder.0.borrow().is_empty());
        let instance = instance.unwrap();
        instance.window().dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(50., 90.),
            button: PointerEventButton::Left,
        });
        instance.window().dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(50., 90.),
            button: PointerEventButton::Left,
        });
        assert_eq!(instance.get_property("clicks").unwrap(), Value::Number(2.));
    }
}
