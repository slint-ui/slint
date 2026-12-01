// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! `DialogHandle::show_modal` answers for itself on two counts that need no windowing system:
//! a backend that doesn't implement modality has to say so rather than show the window
//! anyway, and a window that is already up can't be given modality afterwards.

use i_slint_core::window::{WindowAdapter, WindowAdapterInternal, WindowInner};
use slint::PhysicalSize;
use slint::platform::software_renderer::SoftwareRenderer;
use slint::platform::{WindowEvent, WindowEventDispatchResult};
use slint::{DialogHandle, PlatformError, WindowModality};
use std::rc::Rc;

slint::slint! {
    #[edition = "1.20"]
    export component ConfirmDialog inherits Dialog {
        width: 100px;
        height: 100px;
        Rectangle {}
    }

    export component MainWindow inherits Window {
        width: 100px;
        height: 100px;
        out property <bool> pressed: area.pressed;
        out property <int> clicks;
        area := TouchArea {
            clicked => { clicks += 1; }
        }
    }
}

/// A backend that does implement modality, so that a refusal can only come from the
/// check in `DialogHandle::show_modal` and not from the default that answers `Unsupported`.
struct ModalWindow {
    window: slint::Window,
    renderer: SoftwareRenderer,
}

impl ModalWindow {
    fn new() -> Rc<Self> {
        Rc::new_cyclic(|weak| ModalWindow {
            window: slint::Window::new(weak.clone() as _),
            renderer: SoftwareRenderer::new(),
        })
    }
}

impl WindowAdapter for ModalWindow {
    fn window(&self) -> &slint::Window {
        &self.window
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

impl WindowAdapterInternal for ModalWindow {
    fn show_modal(&self, _: WindowModality<'_>) -> Result<(), PlatformError> {
        Ok(())
    }
}

struct ModalPlatform;
impl slint::platform::Platform for ModalPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(ModalWindow::new())
    }
}

#[test]
fn a_backend_without_modality_says_so() {
    i_slint_backend_testing::init_no_event_loop();

    let dialog = ConfirmDialog::new().unwrap();
    assert!(matches!(
        dialog.show_modal(WindowModality::Application),
        Err(PlatformError::Unsupported)
    ));
    // Saying no means the window stays down; a caller that falls back to `show()` decides.
    assert!(!dialog.window().is_visible());
}

#[test]
fn a_window_that_is_already_shown_cannot_become_modal() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let dialog = ConfirmDialog::new().unwrap();
    // The backend takes modality, so this one succeeds.
    assert!(dialog.show_modal(WindowModality::Application).is_ok());

    let shown = ConfirmDialog::new().unwrap();
    shown.show().unwrap();
    assert!(shown.window().is_visible());
    assert!(matches!(
        shown.show_modal(WindowModality::Application),
        Err(PlatformError::Unsupported)
    ));
    shown.hide().unwrap();
}

#[test]
fn a_window_modal_dialog_has_the_window_as_parent() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let parent = ConfirmDialog::new().unwrap();
    let dialog = ConfirmDialog::new().unwrap();
    dialog.show_modal(WindowModality::Window(parent.window())).unwrap();
    let parent_adapter = WindowInner::from_pub(parent.window()).window_adapter();
    assert!(
        WindowInner::from_pub(dialog.window())
            .parent_window_adapter()
            .is_some_and(|p| Rc::ptr_eq(&p, &parent_adapter)),
        "the dialog has the window as parent"
    );
}

fn click(window: &slint::Window) {
    let position = slint::LogicalPosition::new(50., 50.);
    let button = slint::platform::PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn an_application_modal_dialog_blocks_input_to_other_windows() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    main.window().dispatch_event(WindowEvent::PointerPressed {
        position: slint::LogicalPosition::new(50., 50.),
        button: slint::platform::PointerEventButton::Left,
    });
    assert!(main.get_pressed());

    let dialog = ConfirmDialog::new().unwrap();
    dialog.show_modal(WindowModality::Application).unwrap();
    assert!(!main.get_pressed(), "showing the dialog ends the press in the blocked window");

    click(main.window());
    assert_eq!(main.get_clicks(), 0);
    assert_eq!(
        main.window().dispatch_event_with_result(WindowEvent::CloseRequested).unwrap(),
        WindowEventDispatchResult::Rejected
    );
    assert!(main.window().is_visible());

    dialog.hide().unwrap();
    click(main.window());
    assert_eq!(main.get_clicks(), 1);
}

#[test]
fn nested_application_modal_dialogs_block_the_one_below() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    let first = ConfirmDialog::new().unwrap();
    first.show_modal(WindowModality::Application).unwrap();
    let second = ConfirmDialog::new().unwrap();
    second.show_modal(WindowModality::Application).unwrap();

    let blocked = |window: &slint::Window| {
        WindowInner::from_pub(window).is_blocked_by_application_modal_window()
    };
    assert!(blocked(main.window()));
    assert!(blocked(first.window()));
    assert!(!blocked(second.window()));

    // Closing the dialogs out of order unblocks only what nothing else blocks.
    first.hide().unwrap();
    assert!(blocked(main.window()));
    second.hide().unwrap();
    assert!(!blocked(main.window()));
}
