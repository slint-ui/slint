// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! `DialogHandle::show_modal`: which windows a modal window blocks,
//! the fallback for a backend without modal windows,
//! and that a window that is already up can't be given modality afterwards.

use i_slint_core::window::{WindowAdapter, WindowAdapterInternal, WindowInner};
use slint::PhysicalSize;
use slint::platform::software_renderer::SoftwareRenderer;
use slint::platform::{WindowEvent, WindowEventDispatchResult};
use slint::{DialogHandle, DialogModality, PlatformError};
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
    fn show_modal(&self, _: DialogModality<'_>) -> Result<(), PlatformError> {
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
fn a_backend_without_modality_still_blocks_the_other_windows() {
    i_slint_backend_testing::init_no_event_loop();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    let dialog = ConfirmDialog::new().unwrap();
    dialog.show_modal(DialogModality::ApplicationModal(None)).unwrap();
    assert!(dialog.window().is_visible());
    click(main.window());
    assert_eq!(main.get_clicks(), 0);
}

#[test]
fn a_window_that_is_already_shown_cannot_become_modal() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let dialog = ConfirmDialog::new().unwrap();
    // The backend takes modality, so this one succeeds.
    assert!(dialog.show_modal(DialogModality::ApplicationModal(None)).is_ok());

    let shown = ConfirmDialog::new().unwrap();
    shown.show().unwrap();
    assert!(shown.window().is_visible());
    assert!(matches!(
        shown.show_modal(DialogModality::ApplicationModal(None)),
        Err(PlatformError::Unsupported)
    ));
    shown.hide().unwrap();
}

#[test]
fn a_window_modal_dialog_has_the_window_as_parent() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let parent = ConfirmDialog::new().unwrap();
    let dialog = ConfirmDialog::new().unwrap();
    dialog.show_modal(DialogModality::WindowModal(parent.window())).unwrap();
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
    dialog.show_modal(DialogModality::ApplicationModal(None)).unwrap();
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
    first.show_modal(DialogModality::ApplicationModal(None)).unwrap();
    let second = ConfirmDialog::new().unwrap();
    second.show_modal(DialogModality::ApplicationModal(None)).unwrap();

    assert!(blocked(main.window()));
    assert!(blocked(first.window()));
    assert!(!blocked(second.window()));

    // Closing the dialogs out of order unblocks only what nothing else blocks.
    first.hide().unwrap();
    assert!(blocked(main.window()));
    second.hide().unwrap();
    assert!(!blocked(main.window()));
}

fn blocked(window: &slint::Window) -> bool {
    WindowInner::from_pub(window).is_blocked_by_modal_window()
}

#[test]
fn a_window_modal_dialog_above_an_application_modal_one_keeps_the_application_blocked() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    let application_modal = ConfirmDialog::new().unwrap();
    application_modal.show_modal(DialogModality::ApplicationModal(None)).unwrap();
    let window_modal = ConfirmDialog::new().unwrap();
    window_modal.show_modal(DialogModality::WindowModal(application_modal.window())).unwrap();

    assert!(blocked(main.window()));
    assert!(blocked(application_modal.window()));
    assert!(!blocked(window_modal.window()));
}

#[test]
fn each_window_modal_dialog_blocks_its_own_parent() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let first_main = MainWindow::new().unwrap();
    first_main.show().unwrap();
    let second_main = MainWindow::new().unwrap();
    second_main.show().unwrap();
    let first = ConfirmDialog::new().unwrap();
    first.show_modal(DialogModality::WindowModal(first_main.window())).unwrap();
    assert!(blocked(first_main.window()));
    assert!(!blocked(second_main.window()));

    let second = ConfirmDialog::new().unwrap();
    second.show_modal(DialogModality::WindowModal(second_main.window())).unwrap();
    assert!(blocked(first_main.window()));
    assert!(blocked(second_main.window()));

    first.hide().unwrap();
    assert!(!blocked(first_main.window()));
    assert!(blocked(second_main.window()));
}
