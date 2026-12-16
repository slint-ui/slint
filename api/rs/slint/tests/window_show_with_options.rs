// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! `Window::show_with_options` beyond `tests/cases/elements/window_actions.slint`:
//! that Escape in the window leaves the parent's popups alone,
//! and how a backend with parent windows gets the options.

use i_slint_core::window::{WindowAdapter, WindowAdapterInternal, WindowInner};
use i_slint_renderer_software::SoftwareRenderer;
use slint::PhysicalSize;
use slint::platform::WindowEvent;
use slint::{PlatformError, WindowOptions};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

slint::slint! {
    #[edition = "1.20"]
    export component MainWindow inherits Window {
        width: 100px;
        height: 100px;
        popup := PopupWindow {
            width: 20px;
            height: 20px;
        }
        public function show-popup() {
            popup.show();
        }
    }
}

fn has_parent(window: &slint::Window, parent: &slint::Window) -> bool {
    let parent = WindowInner::from_pub(parent).window_adapter();
    WindowInner::from_pub(window).parent_window_adapter().is_some_and(|p| Rc::ptr_eq(&p, &parent))
}

#[test]
fn escape_in_the_window_keeps_the_parents_popup_open() {
    i_slint_backend_testing::init_no_event_loop();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    main.invoke_show_popup();
    let other = MainWindow::new().unwrap();
    other.window().show_with_options(WindowOptions::default().with_parent(main.window())).unwrap();

    let text = slint::platform::Key::Escape.into();
    other.window().dispatch_event(WindowEvent::KeyPressed { text });
    assert_eq!(WindowInner::from_pub(main.window()).active_popups().len(), 1);
}

#[test]
fn hiding_a_native_popup_hides_its_child_window() {
    i_slint_backend_testing::init_no_event_loop();
    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    i_slint_backend_testing::access_testing_window(main.window(), |w| w.use_native_popup(true));
    main.invoke_show_popup();
    let [popup] = &i_slint_backend_testing::native_popup_windows(main.window()).unwrap()[..] else {
        panic!("expected one native popup");
    };

    let child = MainWindow::new().unwrap();
    child.window().show_with_options(WindowOptions::default().with_parent(popup.window())).unwrap();
    assert!(child.window().is_visible());
    popup.window().hide().unwrap();
    assert!(!child.window().is_visible(), "hiding the popup left its child window visible");
}

/// A backend with parent windows: `show_with_options` shows the window instead of `set_visible`.
struct ParentWindow {
    window: slint::Window,
    renderer: SoftwareRenderer,
    /// Whether `show_with_options` returns `PlatformError::Unsupported`.
    unsupported: bool,
    /// Whether the options passed to `show_with_options` had a parent.
    shown_with_parent: Cell<Option<bool>>,
    set_visible_calls: Cell<usize>,
}

impl WindowAdapter for ParentWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }
    fn set_visible(&self, _visible: bool) -> Result<(), PlatformError> {
        self.set_visible_calls.set(self.set_visible_calls.get() + 1);
        Ok(())
    }
    fn size(&self) -> PhysicalSize {
        PhysicalSize::new(100, 100)
    }
    fn renderer(&self) -> &dyn i_slint_core::renderer::Renderer {
        &self.renderer
    }
    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}

impl WindowAdapterInternal for ParentWindow {
    fn show_with_options(&self, options: &WindowOptions) -> Result<(), PlatformError> {
        if self.unsupported {
            return Err(PlatformError::Unsupported);
        }
        self.shown_with_parent.set(Some(options.parent().is_some()));
        Ok(())
    }
}

/// Counts the requests to quit the event loop.
struct QuitCounter(Arc<AtomicUsize>);
impl slint::platform::EventLoopProxy for QuitCounter {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn invoke_from_event_loop(
        &self,
        _event: Box<dyn FnOnce() + Send>,
    ) -> Result<(), slint::EventLoopError> {
        Ok(())
    }
}

#[derive(Default)]
struct ParentPlatform {
    adapters: Rc<RefCell<Vec<Rc<ParentWindow>>>>,
    /// Whether new windows return `PlatformError::Unsupported` from `show_with_options`.
    unsupported: Rc<Cell<bool>>,
    quit_requests: Arc<AtomicUsize>,
}
impl slint::platform::Platform for ParentPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let adapter = Rc::new_cyclic(|weak| ParentWindow {
            window: slint::Window::new(weak.clone() as _),
            renderer: SoftwareRenderer::new(),
            unsupported: self.unsupported.get(),
            shown_with_parent: Cell::new(None),
            set_visible_calls: Cell::new(0),
        });
        self.adapters.borrow_mut().push(adapter.clone());
        Ok(adapter)
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn slint::platform::EventLoopProxy>> {
        Some(Box::new(QuitCounter(self.quit_requests.clone())))
    }
}

#[test]
fn a_backend_with_parent_windows_shows_the_window_itself() {
    let platform = ParentPlatform::default();
    let adapters = platform.adapters.clone();
    let unsupported = platform.unsupported.clone();
    let quit_requests = platform.quit_requests.clone();
    slint::platform::set_platform(Box::new(platform)).unwrap();

    let main = MainWindow::new().unwrap();
    main.window().show_with_options(WindowOptions::default()).unwrap();
    let main_adapter = adapters.borrow()[0].clone();
    assert_eq!(main_adapter.shown_with_parent.get(), Some(false));
    assert_eq!(main_adapter.set_visible_calls.get(), 0, "set_visible isn't called");
    assert!(WindowInner::from_pub(main.window()).parent_window_adapter().is_none());

    let other = MainWindow::new().unwrap();
    other.window().show_with_options(WindowOptions::default().with_parent(main.window())).unwrap();
    let adapter = adapters.borrow()[1].clone();
    assert_eq!(adapter.shown_with_parent.get(), Some(true));
    assert_eq!(adapter.set_visible_calls.get(), 0, "set_visible isn't called");
    assert!(other.window().is_visible());
    assert!(has_parent(other.window(), main.window()));

    // A backend that can't show the window with the options falls back to `set_visible`
    // without letting the event loop quit in between.
    // Hide the other windows first, so that the fallback window is the only one that keeps the
    // event loop alive.
    main.window().hide().unwrap();
    assert!(!other.window().is_visible());
    quit_requests.store(0, Ordering::Relaxed);
    unsupported.set(true);
    let fallback = MainWindow::new().unwrap();
    fallback.window().show_with_options(WindowOptions::default()).unwrap();
    let adapter = adapters.borrow()[2].clone();
    assert_eq!(adapter.set_visible_calls.get(), 1, "set_visible shows the window");
    assert!(fallback.window().is_visible());
    assert_eq!(quit_requests.load(Ordering::Relaxed), 0, "the event loop doesn't quit");
}
