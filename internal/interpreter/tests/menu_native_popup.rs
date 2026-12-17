// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! With a backend that creates native popup windows, a context menu and its sub-menus are native popups.
//! Covers the interpreter; `tests/cases/popups/contextmenu_native_popup.slint` covers the generated code.

use i_slint_core::platform::{Key, PointerEventButton, WindowAdapter, WindowEvent};
use i_slint_core::window::WindowInner;
use i_slint_core::{SharedString, api::LogicalPosition};
use slint_interpreter::{ComponentHandle, Value};
use std::rc::Rc;

fn popup_windows(window: &i_slint_core::api::Window) -> Vec<Rc<dyn WindowAdapter>> {
    WindowInner::from_pub(window)
        .active_popups()
        .iter()
        .map(|p| p.native_adapter().expect("the menu should be a native popup"))
        .collect()
}

fn key(window: &i_slint_core::api::Window, key: Key) {
    let text = SharedString::from(key);
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn context_menu_is_native_popup() {
    i_slint_backend_testing::init_no_event_loop();

    let mut compiler = slint_interpreter::Compiler::default();
    compiler.set_style("fluent".into());
    let code = r#"
        export component TestCase inherits Window {
            in-out property <string> result;
            width: 300px;
            height: 300px;
            ContextMenuArea {
                Menu {
                    MenuItem { title: "Entry1"; }
                    Menu {
                        title: "SubMenu";
                        MenuItem { title: "SubEntry"; activated => { result += "SubEntry;"; } }
                    }
                }
            }
        }
    "#;
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("TestCase").unwrap().create().unwrap();
    i_slint_backend_testing::access_testing_window(instance.window(), |w| w.use_native_popup(true));

    let position = LogicalPosition::new(15.0, 15.0);
    let button = PointerEventButton::Right;
    instance.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    instance.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    let [menu] = &popup_windows(instance.window())[..] else { panic!("one menu") };

    key(menu.window(), Key::UpArrow);
    key(menu.window(), Key::RightArrow);
    let [sub_menu] = &popup_windows(menu.window())[..] else { panic!("one sub-menu") };
    let parent =
        i_slint_core::window::WindowInner::from_pub(sub_menu.window()).parent_window_adapter();
    assert!(parent.is_some_and(|p| Rc::ptr_eq(&p, menu)), "the menu is the sub-menu's parent");

    // Escape closes only the sub-menu.
    key(sub_menu.window(), Key::Escape);
    assert!(popup_windows(menu.window()).is_empty());
    assert_eq!(popup_windows(instance.window()).len(), 1);

    key(menu.window(), Key::RightArrow);
    let [sub_menu] = &popup_windows(menu.window())[..] else { panic!("one sub-menu") };
    key(sub_menu.window(), Key::DownArrow);
    key(sub_menu.window(), Key::Return);
    assert_eq!(instance.get_property("result").unwrap(), Value::String("SubEntry;".into()));
    assert!(popup_windows(instance.window()).is_empty());
}

/// Dropping a component that was never shown releases its window and the native popups open in it.
#[test]
fn dropping_hidden_parent_releases_native_popup() {
    i_slint_backend_testing::init_no_event_loop();

    let mut compiler = slint_interpreter::Compiler::default();
    compiler.set_style("fluent".into());
    let code = r#"
        export component TestCase inherits Window {
            width: 300px;
            height: 300px;
            ContextMenuArea {
                Menu {
                    MenuItem { title: "Entry1"; }
                }
            }
        }
    "#;
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("TestCase").unwrap().create().unwrap();
    i_slint_backend_testing::access_testing_window(instance.window(), |w| w.use_native_popup(true));

    let position = LogicalPosition::new(15.0, 15.0);
    let button = PointerEventButton::Right;
    instance.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    instance.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    let [menu] = &popup_windows(instance.window())[..] else { panic!("one menu") };
    let menu = Rc::downgrade(menu);
    let parent = Rc::downgrade(&WindowInner::from_pub(instance.window()).window_adapter());

    drop(instance);
    if let Some(m) = menu.upgrade() {
        eprintln!(
            "DBG menu parent_set={} strong={}",
            WindowInner::from_pub(m.window()).parent_window_adapter().is_some(),
            Rc::strong_count(&m)
        );
    }
    if let Some(p) = parent.upgrade() {
        eprintln!(
            "DBG parent strong={} has_component={}",
            Rc::strong_count(&p),
            WindowInner::from_pub(p.window()).try_component().is_some()
        );
    }
    assert!(parent.upgrade().is_none(), "the parent window is released");
    assert!(menu.upgrade().is_none(), "the menu is released");
}
