// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! `Window::show_with_options`: the parent link, the fallback for a backend without parent windows,
//! that Escape in the window leaves the parent's popups alone,
//! that a window that is already up can't be given a parent afterwards,
//! that a parent that no longer exists is ignored,
//! and that a backend gets the options also without a parent.

use i_slint_core::window::{WindowAdapter, WindowAdapterInternal, WindowInner};
use slint::PhysicalSize;
use slint::platform::WindowEvent;
use slint::platform::software_renderer::SoftwareRenderer;
use slint::{PlatformError, WindowOptions};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

slint::slint! {
    #[edition = "1.20"]
    export component MainWindow inherits Window {
        width: 100px;
        height: 100px;
        out property <int> clicks;
        TouchArea {
            clicked => { clicks += 1; }
        }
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

fn click(window: &slint::Window) {
    let position = slint::LogicalPosition::new(50., 50.);
    let button = slint::platform::PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn a_window_shown_with_a_parent_does_not_block_it() {
    i_slint_backend_testing::init_no_event_loop();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    let other = MainWindow::new().unwrap();
    other.window().show_with_options(WindowOptions::default().with_parent(main.window())).unwrap();
    assert!(other.window().is_visible());
    assert!(has_parent(other.window(), main.window()));
    assert!(matches!(
        other.window().show_with_options(WindowOptions::default().with_parent(main.window())),
        Err(PlatformError::Unsupported)
    ));
    assert!(other.window().show_with_options(WindowOptions::default()).is_ok());
    assert!(has_parent(other.window(), main.window()));

    click(main.window());
    assert_eq!(main.get_clicks(), 1);

    main.hide().unwrap();
    assert!(!other.window().is_visible(), "hiding the parent hides the window");
    assert!(WindowInner::from_pub(other.window()).parent_window_adapter().is_none());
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
fn a_window_shown_again_without_a_parent_has_none() {
    i_slint_backend_testing::init_no_event_loop();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    let other = MainWindow::new().unwrap();
    other.window().show_with_options(WindowOptions::default().with_parent(main.window())).unwrap();
    other.hide().unwrap();
    assert!(main.window().is_visible(), "hiding the window keeps its parent shown");

    other.show().unwrap();
    assert!(WindowInner::from_pub(other.window()).parent_window_adapter().is_none());
    main.hide().unwrap();
    assert!(other.window().is_visible(), "the window is no longer a child of the main window");
}

#[test]
fn a_parent_that_no_longer_exists_is_ignored() {
    i_slint_backend_testing::init_no_event_loop();

    let main = MainWindow::new().unwrap();
    let options = WindowOptions::default().with_parent(main.window());
    drop(main);

    let other = MainWindow::new().unwrap();
    other.window().show_with_options(options).unwrap();
    assert!(other.window().is_visible());
    assert!(WindowInner::from_pub(other.window()).parent_window_adapter().is_none());
}

/// A backend with parent windows: `show_with_options` shows the window instead of `set_visible`.
struct ParentWindow {
    window: slint::Window,
    renderer: SoftwareRenderer,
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
        self.shown_with_parent.set(Some(options.parent().is_some()));
        Ok(())
    }
}

struct ParentPlatform(Rc<RefCell<Vec<Rc<ParentWindow>>>>);
impl slint::platform::Platform for ParentPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let adapter = Rc::new_cyclic(|weak| ParentWindow {
            window: slint::Window::new(weak.clone() as _),
            renderer: SoftwareRenderer::new(),
            shown_with_parent: Cell::new(None),
            set_visible_calls: Cell::new(0),
        });
        self.0.borrow_mut().push(adapter.clone());
        Ok(adapter)
    }
}

#[test]
fn a_backend_with_parent_windows_shows_the_window_itself() {
    let adapters = Rc::new(RefCell::new(Vec::new()));
    slint::platform::set_platform(Box::new(ParentPlatform(adapters.clone()))).unwrap();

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
}
