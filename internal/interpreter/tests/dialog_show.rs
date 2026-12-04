// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Covers the interpreter; the `rust` and `cpp` blocks of `tests/cases/popups/dialog_show_from_slint.slint`
//! cover the generated code.

use i_slint_core::api::LogicalPosition;
use i_slint_core::platform::{Key, PointerEventButton, WindowAdapter, WindowEvent};
use slint_interpreter::{ComponentHandle, ComponentInstance, Value};
use std::rc::Rc;

fn child_windows(window: &i_slint_core::api::Window) -> Vec<Rc<dyn WindowAdapter>> {
    i_slint_backend_testing::access_testing_window(window, |w| w.child_windows())
}

fn is_modal(window: &i_slint_core::api::Window) -> bool {
    i_slint_backend_testing::access_testing_window(window, |w| w.is_modal())
}

fn is_blocked(window: &i_slint_core::api::Window) -> bool {
    i_slint_core::window::WindowInner::from_pub(window).is_blocked_by_modal_window()
}

fn click(window: &i_slint_core::api::Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn int(instance: &ComponentInstance, name: &str) -> f64 {
    let Value::Number(n) = instance.get_property(name).unwrap() else { panic!("{name}") };
    n
}

fn invoke(instance: &ComponentInstance, name: &str) {
    instance.invoke(name, &[]).unwrap();
}

#[test]
fn dialog_show_from_slint() {
    i_slint_backend_testing::init_no_event_loop();

    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/cases/popups/dialog_show_from_slint.slint"
    );
    let compiler = slint_interpreter::Compiler::default();
    let result = i_slint_compiler::poll_ready(compiler.build_from_path(path));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("TestCase").unwrap().create().unwrap();
    instance.show().unwrap();
    assert_eq!(int(&instance, "dialog-inits"), 0.);

    // window-modal: modal to the window that declares the dialog
    invoke(&instance, "open-modal");
    assert_eq!(int(&instance, "dialog-inits"), 1.);
    let children = child_windows(instance.window());
    assert_eq!(children.len(), 1, "the dialog has the window as parent");
    let dialog = children[0].clone();
    assert!(dialog.window().is_visible());
    assert!(is_modal(dialog.window()));

    // Showing it again while it's shown does nothing
    invoke(&instance, "open-modal");
    assert_eq!(int(&instance, "dialog-inits"), 1.);
    assert_eq!(child_windows(instance.window()).len(), 1);

    // hide() from within the dialog
    click(dialog.window(), 50., 50.);
    assert_eq!(int(&instance, "answers"), 1.);
    assert!(!dialog.window().is_visible());
    assert!(child_windows(instance.window()).is_empty());
    drop(dialog);

    // hide() from the enclosing component, on a new instance
    invoke(&instance, "open-modal");
    assert_eq!(int(&instance, "dialog-inits"), 2.);
    let dialog = child_windows(instance.window())[0].clone();
    invoke(&instance, "close");
    assert!(!dialog.window().is_visible());
    drop(dialog);

    // application-modal: the testing backend doesn't support it, so Slint blocks the input itself
    instance
        .set_property(
            "modality",
            Value::EnumerationValue("DialogModality".into(), "application-modal".into()),
        )
        .unwrap();
    invoke(&instance, "open-modal");
    assert_eq!(int(&instance, "dialog-inits"), 3.);
    let dialog = child_windows(instance.window())[0].clone();
    assert!(dialog.window().is_visible());
    assert!(is_blocked(instance.window()));
    assert!(!is_blocked(dialog.window()));
    invoke(&instance, "close");
    assert!(!dialog.window().is_visible());
    assert!(!is_blocked(instance.window()));
    drop(dialog);
    instance
        .set_property(
            "modality",
            Value::EnumerationValue("DialogModality".into(), "window-modal".into()),
        )
        .unwrap();

    // show(): non-modal, without parent
    invoke(&instance, "open");
    assert_eq!(int(&instance, "dialog-inits"), 4.);
    assert!(child_windows(instance.window()).is_empty());
    invoke(&instance, "open");
    assert_eq!(int(&instance, "dialog-inits"), 4., "it's already shown");
    invoke(&instance, "close");

    // Closing the window and Esc reject the dialog
    invoke(&instance, "open-modal");
    let dialog = child_windows(instance.window())[0].clone();
    dialog.window().dispatch_event(WindowEvent::CloseRequested);
    assert_eq!(int(&instance, "cancels"), 1.);
    assert!(!dialog.window().is_visible());
    drop(dialog);

    invoke(&instance, "open-modal");
    let dialog = child_windows(instance.window())[0].clone();
    let escape = i_slint_core::SharedString::from(Key::Escape);
    dialog.window().dispatch_event(WindowEvent::KeyPressed { text: escape.clone() });
    dialog.window().dispatch_event(WindowEvent::KeyReleased { text: escape });
    assert_eq!(int(&instance, "cancels"), 2.);
    assert!(!dialog.window().is_visible());
}

#[test]
fn dialog_show_modal_from_native() {
    use slint_interpreter::{DialogHandle, DialogModality};
    i_slint_backend_testing::init_no_event_loop();

    let compiler = slint_interpreter::Compiler::default();
    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
export component ConfirmDialog inherits Dialog {
    Text { text: "Sure?"; }
}
export component MainWindow inherits Window { }
"#
            .into(),
            Default::default(),
        ),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let main = result.component("MainWindow").unwrap().create().unwrap();
    let dialog = result.component("ConfirmDialog").unwrap().create().unwrap();
    main.show().unwrap();

    // Only a component that inherits Dialog can be shown modal
    assert!(matches!(
        main.show_modal(DialogModality::ApplicationModal(None)),
        Err(slint_interpreter::PlatformError::Other(_))
    ));

    dialog.show_modal(DialogModality::WindowModal(main.window())).unwrap();
    assert!(dialog.window().is_visible());
    assert!(is_modal(dialog.window()));
    assert_eq!(child_windows(main.window()).len(), 1, "the dialog has the window as parent");
    assert!(is_blocked(main.window()));
    assert!(!is_blocked(dialog.window()));
    assert!(
        dialog.show_modal(DialogModality::ApplicationModal(None)).is_err(),
        "it's already shown"
    );

    dialog.hide().unwrap();
    assert!(!is_blocked(main.window()));
    assert!(child_windows(main.window()).is_empty());

    dialog.show_modal(DialogModality::ApplicationModal(None)).unwrap();
    assert!(dialog.window().is_visible());
    assert!(is_blocked(main.window()));
    assert!(!is_blocked(dialog.window()));
    dialog.hide().unwrap();
    assert!(!is_blocked(main.window()));
}
