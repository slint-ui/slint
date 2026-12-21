// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! `Window::show_with_options` with a modality: which windows a modal window blocks,
//! the fallback for a backend without modal windows,
//! and that a window that is already up can't be given modality afterwards.
//! `Window::show_with_options` with a parent: no modality, for a dialog or a normal window.

use i_slint_core::window::{WindowAdapter, WindowAdapterInternal, WindowInner};
use slint::PhysicalSize;
use slint::language::WindowModality;
use slint::platform::software_renderer::SoftwareRenderer;
use slint::platform::{WindowEvent, WindowEventDispatchResult};
use slint::{PlatformError, WindowOptions};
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
/// check in `Window::show_with_options` and not from the default that answers `Unsupported`.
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
    fn show_with_options(&self, _: &WindowOptions) -> Result<(), PlatformError> {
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
    dialog
        .window()
        .show_with_options(WindowOptions::default().with_modality(WindowModality::ApplicationModal))
        .unwrap();
    assert!(dialog.window().is_visible());
    click(main.window());
    assert_eq!(main.get_clicks(), 0);
}

#[test]
fn a_window_that_is_already_shown_cannot_become_modal() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let dialog = ConfirmDialog::new().unwrap();
    // The backend takes modality, so this one succeeds.
    assert!(
        dialog
            .window()
            .show_with_options(
                WindowOptions::default().with_modality(WindowModality::ApplicationModal)
            )
            .is_ok()
    );

    let shown = ConfirmDialog::new().unwrap();
    shown.show().unwrap();
    assert!(shown.window().is_visible());
    assert!(matches!(
        shown.window().show_with_options(
            WindowOptions::default().with_modality(WindowModality::ApplicationModal)
        ),
        Err(PlatformError::Unsupported)
    ));
    shown.hide().unwrap();
}

#[test]
fn a_window_modal_dialog_has_the_window_as_parent() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let parent = ConfirmDialog::new().unwrap();
    let dialog = ConfirmDialog::new().unwrap();
    dialog
        .window()
        .show_with_options(
            WindowOptions::default()
                .with_parent(parent.window())
                .with_modality(WindowModality::WindowModal),
        )
        .unwrap();
    let parent_adapter = WindowInner::from_pub(parent.window()).window_adapter();
    assert!(
        WindowInner::from_pub(dialog.window())
            .parent_window_adapter()
            .is_some_and(|p| Rc::ptr_eq(&p, &parent_adapter)),
        "the dialog has the window as parent"
    );
}

#[test]
fn a_window_shown_with_a_parent_does_not_block_it() {
    i_slint_backend_testing::init_no_event_loop();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    let main_adapter = WindowInner::from_pub(main.window()).window_adapter();
    let dialog = ConfirmDialog::new().unwrap();
    let other = MainWindow::new().unwrap();
    for window in [dialog.window(), other.window()] {
        window.show_with_options(WindowOptions::default().with_parent(main.window())).unwrap();
        assert!(window.is_visible());
        assert!(
            WindowInner::from_pub(window)
                .parent_window_adapter()
                .is_some_and(|p| Rc::ptr_eq(&p, &main_adapter)),
            "the window has the main window as parent"
        );
        assert!(matches!(
            window.show_with_options(WindowOptions::default().with_parent(main.window())),
            Err(PlatformError::Unsupported)
        ));
    }
    click(main.window());
    assert_eq!(main.get_clicks(), 1);

    main.hide().unwrap();
    assert!(!dialog.window().is_visible(), "hiding the parent hides the dialog");
    assert!(!other.window().is_visible(), "hiding the parent hides the window");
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
    dialog
        .window()
        .show_with_options(WindowOptions::default().with_modality(WindowModality::ApplicationModal))
        .unwrap();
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
    first
        .window()
        .show_with_options(WindowOptions::default().with_modality(WindowModality::ApplicationModal))
        .unwrap();
    let second = ConfirmDialog::new().unwrap();
    second
        .window()
        .show_with_options(WindowOptions::default().with_modality(WindowModality::ApplicationModal))
        .unwrap();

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
    application_modal
        .window()
        .show_with_options(WindowOptions::default().with_modality(WindowModality::ApplicationModal))
        .unwrap();
    let window_modal = ConfirmDialog::new().unwrap();
    window_modal
        .window()
        .show_with_options(
            WindowOptions::default()
                .with_parent(application_modal.window())
                .with_modality(WindowModality::WindowModal),
        )
        .unwrap();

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
    first
        .window()
        .show_with_options(
            WindowOptions::default()
                .with_parent(first_main.window())
                .with_modality(WindowModality::WindowModal),
        )
        .unwrap();
    assert!(blocked(first_main.window()));
    assert!(!blocked(second_main.window()));

    let second = ConfirmDialog::new().unwrap();
    second
        .window()
        .show_with_options(
            WindowOptions::default()
                .with_parent(second_main.window())
                .with_modality(WindowModality::WindowModal),
        )
        .unwrap();
    assert!(blocked(first_main.window()));
    assert!(blocked(second_main.window()));

    first.hide().unwrap();
    assert!(!blocked(first_main.window()));
    assert!(blocked(second_main.window()));
}

#[test]
fn a_window_modal_window_without_parent_is_application_modal() {
    slint::platform::set_platform(Box::new(ModalPlatform)).unwrap();

    let main = MainWindow::new().unwrap();
    main.show().unwrap();
    let dialog = ConfirmDialog::new().unwrap();
    dialog
        .window()
        .show_with_options(WindowOptions::default().with_modality(WindowModality::WindowModal))
        .unwrap();
    assert!(blocked(main.window()));
}
