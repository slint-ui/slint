// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore descendents dontcrash Digitall

use crate::prelude::*;
#[cfg(feature = "internal")]
use i_slint_compiler::source_path::SourcePath;
#[allow(unused_imports)]
use i_slint_core::api::ComponentHandle;

#[test]
fn stationary_pointer_cursor_follows_touch_area() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{Compiler, Value};
    use i_slint_core::api::LogicalPosition;
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::BuiltInMouseCursor;
    use i_slint_core::platform::WindowEvent;

    let code = r#"
        export component MainWindow inherits Window {
            in-out property <length> area-x: 0px;
            area := TouchArea {
                x: root.area-x;
                y: 0px;
                width: 40px;
                height: 40px;
                mouse-cursor: pointer;
            }
        }
    "#;
    let compiler = Compiler::default();
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("MainWindow").unwrap().create().unwrap();
    let cursor =
        || i_slint_backend_testing::access_testing_window(instance.window(), |w| w.mouse_cursor());
    let pointer = MouseCursorInner::BuiltIn(BuiltInMouseCursor::Pointer);
    let default_cursor = MouseCursorInner::BuiltIn(BuiltInMouseCursor::Default);

    instance
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(10., 10.) });
    assert_eq!(cursor(), pointer, "hovering the touch area sets the pointer cursor");

    instance.set_property("area-x", Value::Number(200.)).unwrap();
    i_slint_backend_testing::mock_elapsed_time(0);
    assert_eq!(
        cursor(),
        default_cursor,
        "the default cursor is restored after the touch area moves away"
    );

    instance.set_property("area-x", Value::Number(0.)).unwrap();
    i_slint_backend_testing::mock_elapsed_time(0);
    assert_eq!(
        cursor(),
        pointer,
        "the pointer cursor appears after the touch area slides underneath"
    );
}

#[test]
fn stationary_pointer_follows_cursor_and_visibility_changes() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{Compiler, Value};
    use i_slint_core::api::LogicalPosition;
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::BuiltInMouseCursor;
    use i_slint_core::platform::WindowEvent;

    let code = r#"
        export component MainWindow inherits Window {
            width: 400px;
            height: 400px;
            in-out property <bool> shown;
            in-out property <bool> busy;
            in-out property <length> other-x: 200px;
            out property <int> events;
            TouchArea {
                x: 0px;
                y: 0px;
                width: 40px;
                height: 40px;
                mouse-cursor: pointer;
                pointer-event => { root.events += 1; }
            }
            if root.shown: TouchArea {
                x: 0px;
                y: 0px;
                width: 40px;
                height: 40px;
                mouse-cursor: root.busy ? MouseCursor.wait : MouseCursor.text;
            }
            Rectangle {
                x: root.other-x;
                y: 200px;
                width: 40px;
                height: 40px;
            }
        }
    "#;
    let result = i_slint_compiler::poll_ready(
        Compiler::default().build_from_source(code.into(), Default::default()),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("MainWindow").unwrap().create().unwrap();
    let cursor =
        || i_slint_backend_testing::access_testing_window(instance.window(), |w| w.mouse_cursor());
    let builtin = MouseCursorInner::BuiltIn;

    instance
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(10., 10.) });
    assert_eq!(cursor(), builtin(BuiltInMouseCursor::Pointer));

    let events = instance.get_property("events").unwrap();
    instance.set_property("other-x", Value::Number(300.)).unwrap();
    i_slint_backend_testing::mock_elapsed_time(0);
    assert_eq!(
        instance.get_property("events").unwrap(),
        events,
        "a change away from the pointer must not send a synthetic move"
    );

    instance.set_property("shown", Value::Bool(true)).unwrap();
    // What the event loop does before rendering the next frame.
    i_slint_core::window::WindowInner::from_pub(instance.window()).ensure_tree_instantiated();
    i_slint_backend_testing::mock_elapsed_time(0);
    assert_eq!(cursor(), builtin(BuiltInMouseCursor::Text), "a new item appears under the pointer");

    instance.set_property("busy", Value::Bool(true)).unwrap();
    i_slint_backend_testing::mock_elapsed_time(0);
    assert_eq!(cursor(), builtin(BuiltInMouseCursor::Wait), "mouse-cursor changes in place");
}

#[cfg(feature = "internal")]
#[test]
fn reuse_window() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{Compiler, ComponentHandle, SharedString, Value};
    let code = r#"
        export component MainWindow inherits Window {
            in-out property<string> text_text: "foo";
            in-out property<string> text_alias: input.text;
            input := TextInput {
                text:  self.enabled ? text_text : text_text;
            }
        }
    "#;
    let handle = {
        let mut compiler = Compiler::default();
        compiler.set_style("fluent".into());
        let result = i_slint_compiler::poll_ready(
            compiler.build_from_source(code.into(), Default::default()),
        );
        assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
        let definition = result.component("MainWindow").unwrap();
        let instance = definition.create().unwrap();
        assert_eq!(
            instance.get_property("text_alias").unwrap(),
            Value::from(SharedString::from("foo"))
        );
        instance
    };

    let _handle2 = {
        let mut compiler = Compiler::default();
        compiler.set_style("fluent".into());
        let result = i_slint_compiler::poll_ready(
            compiler.build_from_source(code.into(), Default::default()),
        );
        assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
        let definition = result.component("MainWindow").unwrap();
        let instance = definition.create_with_existing_window(handle.window()).unwrap();
        drop(handle);
        assert_eq!(
            instance.get_property("text_alias").unwrap(),
            Value::from(SharedString::from("foo"))
        );
        let attached_item_tree =
            i_slint_core::window::WindowInner::from_pub(instance.window()).component();
        let detached = definition
            .create_detached_with_existing_window(instance.window(), i_slint_core::InternalToken)
            .unwrap();
        assert!(!i_slint_core::item_tree::ItemTreeRc::ptr_eq(
            &attached_item_tree,
            &detached.as_item_tree(i_slint_core::InternalToken),
        ));
        let _ = detached.window();
        assert!(i_slint_core::item_tree::ItemTreeRc::ptr_eq(
            &attached_item_tree,
            &i_slint_core::window::WindowInner::from_pub(instance.window()).component(),
        ));
        instance
    };
}

#[test]
fn set_wrong_struct() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{Compiler, Struct, Value};
    let code = r#"
struct TimeStruct {
    Clock:              string,
    Enabled:            bool,
}

export global Device {
    in-out property <TimeStruct> Time: { Clock: "11:37", Enabled: true };
}

export component Clock {
    ta := TouchArea {
        enabled: Device.Time.Enabled;
    }
    out property <bool> ta_enabled: ta.enabled;
    out property <string> time: Device.Time.Clock;
}
    "#;
    let compiler = Compiler::default();
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("Clock").unwrap();
    let instance = definition.create().unwrap();
    assert_eq!(instance.get_property("ta_enabled").unwrap(), Value::from(true));
    assert_eq!(instance.get_property("time").unwrap(), Value::String("11:37".into()));
    // This only has "Clock" but no "Enabled"
    instance
        .set_global_property(
            "Device",
            "Time",
            Struct::from_iter([("Clock".into(), Value::String("10:37".into()))]).into(),
        )
        .unwrap();
    assert_eq!(instance.get_property("ta_enabled").unwrap(), Value::from(false));
    assert_eq!(instance.get_property("time").unwrap(), Value::String("10:37".into()));

    // Setting a struct with wrong fields leads to an error
    assert_eq!(
        instance.set_global_property(
            "Device",
            "Time",
            Struct::from_iter([("Broken".into(), Value::Number(12.1))]).into(),
        ),
        Err(crate::SetPropertyError::WrongType)
    );
    assert_eq!(instance.get_property("ta_enabled").unwrap(), Value::from(false));
    assert_eq!(instance.get_property("time").unwrap(), Value::String("10:37".into()));
}

/// Run the eager instantiation pass, materializing repeaters and
/// conditionals — normally driven by the window before rendering and
/// event dispatch. Headless tests call it explicitly after creation and
/// after changing what a repeater depends on.
fn ensure_instantiated(instance: &crate::component::ComponentInstanceInner) {
    instance.0.ensure_instantiated();
}

/// Compile and create a runtime instance of a single component for tests.
fn llr_compile(code: &str, name: &str) -> crate::component::ComponentInstanceInner {
    let config = i_slint_compiler::CompilerConfiguration::new(
        i_slint_compiler::generator::OutputFormat::Interpreter,
    );
    let result = i_slint_compiler::poll_ready(crate::component::build_from_source(
        code.into(),
        Default::default(),
        config,
        crate::component::AnimationMode::Running,
        None,
        false,
    ));
    assert!(
        result
            .diagnostics
            .iter()
            .all(|d| d.level() != i_slint_compiler::diagnostics::DiagnosticLevel::Error),
        "{:?}",
        result.diagnostics
    );
    result
        .components
        .get(name)
        .expect("component should compile")
        .create_with_context(i_slint_backend_selector::with_global_context(Clone::clone).unwrap())
}

#[cfg(feature = "internal")]
fn compile_motion_test(code: &str, static_preview: bool) -> crate::ComponentInstance {
    let compiler = crate::Compiler::default();
    let result = if static_preview {
        i_slint_compiler::poll_ready(compiler.build(
            Some(code.into()),
            SourcePath::new("test.slint"),
            crate::component::AnimationMode::Static,
            None,
            false,
        ))
        .0
    } else {
        i_slint_compiler::poll_ready(
            compiler.build_from_source(code.into(), std::path::PathBuf::from("test.slint")),
        )
    };
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    result.component("MotionTest").unwrap().create().unwrap()
}

#[cfg(feature = "internal")]
#[test]
fn static_preview_stops_runtime_motion() {
    i_slint_backend_testing::init_no_event_loop();
    use Value;

    let code = r#"
        export component MotionTest {
            out property <int> timer-count: 0;
            out property <int> tick: animation-tick() / 1ms;
            out property <bool> initialized: false;
            in-out property <int> animated-value: 0;
            in-out property <int> active-index: 0;
            in-out property <int> transitioned-value: 5;

            animate animated-value { duration: 1s; }

            timer := Timer {
                interval: 100ms;
                running: true;
                triggered => { root.timer-count += 1; }
            }

            states [
                active when root.active-index == 1: {
                    transitioned-value: 200;
                    in {
                        animate transitioned-value { duration: 1s; }
                    }
                }
            ]

            init => {
                root.initialized = true;
                root.animated-value = 100;
                timer.restart();
            }

            public function update() {
                root.animated-value = 200;
                root.active-index = 1;
                timer.stop();
                timer.start();
                timer.restart();
            }
        }
    "#;

    let static_instance = compile_motion_test(code, true);
    assert_eq!(static_instance.get_property("initialized"), Ok(Value::Bool(true)));
    assert_eq!(static_instance.get_property("animated-value"), Ok(Value::Number(100.)));
    static_instance.invoke("update", &[]).unwrap();
    for (property_name, expected_value) in
        [("timer-count", 0.), ("tick", 0.), ("animated-value", 200.), ("transitioned-value", 200.)]
    {
        assert_eq!(static_instance.get_property(property_name), Ok(Value::Number(expected_value)));
    }
    i_slint_backend_testing::mock_elapsed_time(500);
    assert_eq!(static_instance.get_property("timer-count"), Ok(Value::Number(0.)));
    assert_eq!(static_instance.get_property("tick"), Ok(Value::Number(0.)));

    let dynamic_instance = compile_motion_test(code, false);
    let initial_tick = dynamic_instance.get_property("tick").unwrap();
    assert_eq!(dynamic_instance.get_property("transitioned-value"), Ok(Value::Number(5.)));
    dynamic_instance.invoke("update", &[]).unwrap();
    assert_eq!(dynamic_instance.get_property("transitioned-value"), Ok(Value::Number(5.)));
    i_slint_backend_testing::mock_elapsed_time(500);
    let Value::Number(initial_tick) = initial_tick else { unreachable!() };
    let Ok(Value::Number(dynamic_tick)) = dynamic_instance.get_property("tick") else {
        unreachable!()
    };
    let Ok(Value::Number(timer_count)) = dynamic_instance.get_property("timer-count") else {
        unreachable!()
    };
    let Ok(Value::Number(transitioned_value)) = dynamic_instance.get_property("transitioned-value")
    else {
        unreachable!()
    };
    assert!(dynamic_tick > initial_tick);
    assert!(timer_count > 0.);
    assert!(transitioned_value > 5. && transitioned_value < 200.);
}

/// Nested sub-component composition.
#[test]
fn interpreter_sub_component() {
    i_slint_backend_testing::init_no_event_loop();
    use Value;

    let instance = llr_compile(
        r#"
            component Inner {
                in property <int> value: 5;
                out property <int> doubled: value * 2;
            }
            export component Outer {
                in-out property <int> v: 11;
                inner := Inner { value: root.v; }
                out property <int> seen: inner.doubled;
            }
        "#,
        "Outer",
    );

    assert_eq!(instance.get_property("seen"), Some(Value::Number(22.)));
    instance.set_property("v", Value::Number(7.)).unwrap();
    assert_eq!(instance.get_property("seen"), Some(Value::Number(14.)));
}

/// A callback declared on a sub-component can be invoked
/// via a conditional child's `init` handler. Without inlining, `if true`
/// expands to a repeater whose init must reach the parent sub-component's
/// callbacks table.
#[test]
fn interpreter_sub_component_callback_from_if() {
    i_slint_backend_testing::init_no_event_loop();
    use Value;

    let instance = llr_compile(
        r#"
            component Inner {
                callback dontcrash();
                dontcrash => {}
                VerticalLayout {
                    if true: Rectangle {
                        init => { dontcrash(); }
                    }
                }
            }
            export component Outer {
                property <bool> ok;
                inner := Inner {
                    dontcrash => { ok = true; }
                }
                out property <length> pw: inner.preferred-width;
                out property <bool> test: ok;
            }
        "#,
        "Outer",
    );
    // Exactly mirrors `callbacks/init_access_base_compo.slint`: the
    // instantiation pass initializes the nested conditional child (running
    // its `init` code) before the boolean is evaluated.
    ensure_instantiated(&instance);
    assert_eq!(instance.get_property("test"), Some(Value::Bool(true)));
}

/// A two-way binding from a repeated sub-component's property
/// up to a parent property. The parent's value must be preserved; the inner
/// component's default binding should not clobber it.
#[test]
fn interpreter_two_way_binding_repeated_priority() {
    i_slint_backend_testing::init_no_event_loop();
    use Value;

    let instance = llr_compile(
        r#"
            component Compo {
                preferred-height: 10px;
                in-out property <int> bar: 120;
            }
            export component TestCase {
                in-out property <int> override_bar: 22;
                force_instance := VerticalLayout {
                    if true : Compo { bar <=> root.override_bar; }
                }
                out property <bool> test: force_instance.preferred-height == 10px
                    && override_bar == 22;
            }
        "#,
        "TestCase",
    );
    ensure_instantiated(&instance);
    assert_eq!(instance.get_property("test"), Some(Value::Bool(true)));
}

/// A container component with `@children` must host outer
/// children at the placeholder slot even without full element inlining.
#[test]
fn interpreter_children_placeholder() {
    i_slint_backend_testing::init_no_event_loop();
    use Value;

    let instance = llr_compile(
        r#"
            component Container inherits HorizontalLayout {
                Rectangle { width: 50px; }
                @children
                Rectangle { width: 50px; }
            }
            export component TestCase inherits Window {
                width: 300px;
                height: 100px;
                Container {
                    target := Rectangle { width: 50px; }
                }
                out property <length> target_x: target.absolute-position.x;
                out property <bool> test: target_x == 50px;
            }
        "#,
        "TestCase",
    );
    assert_eq!(instance.get_property("test"), Some(Value::Bool(true)));
}

/// Nested @children where a wrapper component has
/// `@children` placed inside a nested element (not at the root).
#[test]
fn interpreter_nested_children_placeholder() {
    i_slint_backend_testing::init_no_event_loop();
    use Value;

    let instance = llr_compile(
        r#"
            component Fgh inherits HorizontalLayout {
                Rectangle { background: red; width: 100px; }
                Rectangle {
                    background: yellow;
                    GridLayout { @children }
                }
                Rectangle { background: gray; width: 100px; }
            }
            export component TestCase inherits Window {
                width: 300px;
                height: 100px;
                Fgh { target := Rectangle {} }
                out property <length> target_x: target.absolute-position.x;
                out property <bool> test: target_x == 100px;
            }
        "#,
        "TestCase",
    );
    assert_eq!(instance.get_property("test"), Some(Value::Bool(true)));
}

/// model_data and model_index propagation through repeaters.
#[test]
fn interpreter_model_index_propagation() {
    i_slint_backend_testing::init_no_event_loop();
    use Value;

    let instance = llr_compile(
        r#"
            export component MI inherits Window {
                in property <[int]> values: [10, 20, 30];
                out property <int> total;
                out property <int> hits;
                in-out property <length> echo: layout.preferred-height;
                layout := VerticalLayout {
                    for v[i] in values: Rectangle {
                        height: v * 1px;
                        init => { root.hits += 1; root.total += v; }
                    }
                }
            }
        "#,
        "MI",
    );
    // The instantiation pass materializes the repeater and runs each
    // row's `init` block.
    ensure_instantiated(&instance);
    assert_eq!(instance.get_property("hits"), Some(Value::Number(3.)));
    assert_eq!(instance.get_property("total"), Some(Value::Number(60.)));
}

/// Simple grid layout with `for` cells using explicit row/col.
#[test]
fn interpreter_grid_with_for_cells() {
    i_slint_backend_testing::init_no_event_loop();
    use Value;

    let instance = llr_compile(
        r#"
            export component G inherits Window {
                width: 200px;
                height: 200px;
                in property <[{r: int, c: int}]> cells: [
                    { r: 0, c: 0 },
                    { r: 0, c: 1 },
                    { r: 1, c: 0 },
                ];
                GridLayout {
                    for cell[i] in cells: Rectangle {
                        row: cell.r;
                        col: cell.c;
                        width: 50px;
                        height: 50px;
                    }
                    next := Rectangle { width: 50px; height: 50px; }
                }
                out property <int> next-row: next.row;
                out property <int> next-col: next.col;
            }
        "#,
        "G",
    );
    // After 3 cells at (0,0), (0,1), (1,0), `next` should auto-place at (1,1).
    ensure_instantiated(&instance);
    assert_eq!(instance.get_property("next-row"), Some(Value::Number(1.)));
    assert_eq!(instance.get_property("next-col"), Some(Value::Number(1.)));
}

/// Exercises `Cast { to: Type::PathData }` during binding install. The LLR
/// lowers `Path { MoveTo {..} … }` to a cast over an array of builtin-struct
/// literals, which the interpreter has to recover at eval time because
/// `Value::Struct` does not carry the source struct type name. Regression
/// for the panic `binding was of the wrong type` hit when rendering paths.
#[test]
fn interpreter_path_elements() {
    i_slint_backend_testing::init_no_event_loop();

    let code = r#"
        export component Drawing {
            out property <int> dummy: 1;
            Path {
                stroke: black;
                stroke-width: 1px;
                MoveTo { x: 10; y: 20; }
                LineTo { x: 30; y: 40; }
                QuadraticTo { x: 50; y: 60; control-x: 40; control-y: 30; }
                CubicTo { x: 70; y: 80; control-1-x: 50; control-1-y: 60; control-2-x: 60; control-2-y: 70; }
                ArcTo { x: 90; y: 100; radius-x: 5; radius-y: 5; }
                Close {}
            }
            Path {
                stroke: red;
                stroke-width: 1px;
                commands: "M 0 0 L 10 10 Z";
            }
        }
    "#;

    let config = i_slint_compiler::CompilerConfiguration::new(
        i_slint_compiler::generator::OutputFormat::Interpreter,
    );
    let result = i_slint_compiler::poll_ready(crate::component::build_from_source(
        code.into(),
        Default::default(),
        config,
        crate::component::AnimationMode::Running,
        None,
        false,
    ));
    assert!(
        result
            .diagnostics
            .iter()
            .all(|d| d.level() != i_slint_compiler::diagnostics::DiagnosticLevel::Error),
        "{:?}",
        result.diagnostics
    );
    let def = result.components.get("Drawing").expect("Drawing should compile");
    // The rtti-wrapped binding closure only enforces the `PathData` type
    // check on the first `Property::get`, which happens during rendering —
    // not drivable from this harness. Creating the instance still exercises
    // the LLR walk where `cast_to_path_data` intercepts the expression;
    // end-to-end coverage comes from running an example through
    // `slint-viewer`.
    let instance = def
        .create_with_context(i_slint_backend_selector::with_global_context(Clone::clone).unwrap());
    assert_eq!(instance.get_property("dummy"), Some(Value::Number(1.)));
}

fn set_global_log_message_handler(
    handler: Option<i_slint_core::debug_log::LogMessageHandler>,
) -> Option<i_slint_core::debug_log::LogMessageHandler> {
    i_slint_backend_selector::with_global_context(|ctx| ctx.set_log_message_handler(handler))
        .unwrap()
}

#[test]
fn context_debug_handler_overrides_platform() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::Compiler;
    use Rc;
    use RefCell;

    let captured = Rc::new(RefCell::new(Vec::new()));
    let previous = set_global_log_message_handler(Some(Box::new({
        let captured = captured.clone();
        move |message: i_slint_core::debug_log::LogMessage<'_>| {
            captured.borrow_mut().push(message.message_arguments().to_string());
        }
    })));

    let code = r#"
        export component MainWindow inherits Window {
            init => { debug("from component"); }
        }
    "#;
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("MainWindow").unwrap();
    let instance = definition.create().unwrap();

    assert_eq!(captured.borrow().as_slice(), ["from component"]);
    assert!(
        i_slint_backend_testing::access_testing_window(
            instance.window(),
            |w: &i_slint_backend_testing::TestingWindow| w.take_debug_log(),
        )
        .is_empty()
    );

    set_global_log_message_handler(previous);
}

#[test]
fn log_messages_carry_the_slint_source_location() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::Compiler;
    use Rc;
    use RefCell;

    let captured = Rc::new(RefCell::new(Vec::new()));
    let previous = set_global_log_message_handler(Some(Box::new({
        let captured = captured.clone();
        move |message: i_slint_core::debug_log::LogMessage<'_>| {
            let location = message.location().map(|l| (l.path.to_string(), l.line, l.column));
            captured.borrow_mut().push((message.message_arguments().to_string(), location));
        }
    })));

    let code = r#"
export component MainWindow inherits Window {
    init => { debug("located"); }
}
"#;
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(code.into(), std::path::PathBuf::from("test.slint")),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("MainWindow").unwrap();
    let _instance = definition.create().unwrap();

    {
        let captured = captured.borrow();
        assert_eq!(captured.len(), 1, "unexpected messages: {captured:?}");
        assert_eq!(captured[0].0, "located");
        let location = captured[0].1.as_ref().expect("the message has a location");
        assert_eq!(location.0, "test.slint");
        assert_eq!(location.1, 3, "the debug() call is on line 3");
    }

    set_global_log_message_handler(previous);
}

#[test]
fn rejected_model_modification_reports_the_source_location() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::Compiler;
    use Rc;
    use RefCell;

    let captured = Rc::new(RefCell::new(Vec::new()));
    let previous = set_global_log_message_handler(Some(Box::new({
        let captured = captured.clone();
        move |message: i_slint_core::debug_log::LogMessage<'_>| {
            let location = message.location().map(|l| (l.path.to_string(), l.line));
            captured.borrow_mut().push((message.message_arguments().to_string(), location));
        }
    })));

    let code = r#"
export component MainWindow inherits Window {
    in-out property <[int]> ints: [1, 2, 3];
    public function remove-one() { ints.remove(42); }
}
"#;
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(code.into(), std::path::PathBuf::from("test.slint")),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("MainWindow").unwrap();
    let instance = definition.create().unwrap();
    instance.invoke("remove-one", &[]).unwrap();

    {
        let captured = captured.borrow();
        assert_eq!(captured.len(), 1, "unexpected messages: {captured:?}");
        assert_eq!(
            captured[0].0,
            "array.remove(): the row index is out of bounds (the model has 3 rows)"
        );
        let location = captured[0].1.as_ref().expect("the message has a location");
        assert_eq!(location.0, "test.slint");
        assert_eq!(location.1, 4, "the remove call is on line 4");
    }

    set_global_log_message_handler(previous);
}

#[test]
fn platform_debug_handler_is_fallback() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::Compiler;

    let code = r#"
        export component MainWindow inherits Window {
            init => { debug("from component"); }
        }
    "#;
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("MainWindow").unwrap();
    let instance = definition.create().unwrap();

    assert_eq!(
        i_slint_backend_testing::access_testing_window(
            instance.window(),
            |w: &i_slint_backend_testing::TestingWindow| w.take_debug_log(),
        ),
        ["from component"]
    );
}

#[test]
fn global_debug_messages_use_context_handler() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::Compiler;
    use Rc;
    use RefCell;

    let captured = Rc::new(RefCell::new(Vec::new()));
    let previous = set_global_log_message_handler(Some(Box::new({
        let captured = captured.clone();
        move |message: i_slint_core::debug_log::LogMessage<'_>| {
            captured.borrow_mut().push(message.message_arguments().to_string());
        }
    })));

    let code = r#"
        export global Logic {
            in-out property<string> greeting: {
                debug("from global");
                "hello"
            };
        }

        export component MainWindow inherits Window { }
    "#;
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("MainWindow").unwrap();
    let instance = definition.create().unwrap();

    assert_eq!(
        instance.get_global_property("Logic", "greeting").unwrap(),
        Value::from(crate::SharedString::from("hello"))
    );
    assert_eq!(captured.borrow().as_slice(), ["from global"]);
    assert!(
        i_slint_backend_testing::access_testing_window(
            instance.window(),
            |w: &i_slint_backend_testing::TestingWindow| w.take_debug_log(),
        )
        .is_empty()
    );

    set_global_log_message_handler(previous);
}

#[test]
fn popup_is_open() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{Compiler, ComponentHandle, Value};
    // `Dropdown` is used twice, so it stays a real sub-component and gets fully inlined, which moves
    // the synthesized `is-open` property to the parent's root with a mangled name -- exercising the
    // `move_declarations` fixup path. `popup.is-open` is read from `open` inside the sub-component.
    let code = r#"
component Dropdown inherits Rectangle {
    width: 40px;
    height: 20px;
    out property <bool> open: popup.is-open;
    callback do-show;
    callback do-close;
    do-show => { popup.show(); }
    do-close => { popup.close(); }
    popup := PopupWindow {
        close-policy: no-auto-close;
        x: 0; y: 20px; width: 40px; height: 40px;
        Rectangle { background: blue; }
    }
}
export component TestCase {
    width: 300px;
    height: 300px;
    out property <bool> a-open: a.open;
    out property <bool> a2-open: a2.open;
    callback show-a;
    callback close-a;
    callback show-a2;
    show-a => { a.do-show(); }
    close-a => { a.do-close(); }
    show-a2 => { a2.do-show(); }
    a := Dropdown { x: 0; y: 0; }
    a2 := Dropdown { x: 50px; y: 0; }
}
    "#;
    let compiler = Compiler::default();
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("TestCase").unwrap();
    let instance = definition.create().unwrap();
    let _ = instance.window(); // ensure window

    assert_eq!(instance.get_property("a-open").unwrap(), Value::from(false), "a before show");
    assert_eq!(instance.get_property("a2-open").unwrap(), Value::from(false), "a2 before show");

    // Showing `a` flips only `a`'s is-open to true.
    instance.invoke("show-a", &[]).unwrap();
    assert_eq!(instance.get_property("a-open").unwrap(), Value::from(true), "a after show");
    assert_eq!(instance.get_property("a2-open").unwrap(), Value::from(false), "a2 unaffected");

    // A second independent instance opens on its own.
    instance.invoke("show-a2", &[]).unwrap();
    assert_eq!(instance.get_property("a2-open").unwrap(), Value::from(true), "a2 after show");

    // Programmatic close() drops the `PopupWindow`, whose `Drop` impl resets is-open to false.
    instance.invoke("close-a", &[]).unwrap();
    assert_eq!(instance.get_property("a-open").unwrap(), Value::from(false), "a after close");
}

#[test]
fn accent_color_reachable_from_global() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::Compiler;
    // The style palette reads the accent color in a global, which has no
    // enclosing sub-component to reach the window from.
    let code = r#"
        import { Palette } from "std-widgets.slint";
        export component App inherits Window {
            out property <brush> accent: Palette.accent-background;
        }
    "#;
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("App").unwrap().create().unwrap();

    let before = instance.get_property("accent").unwrap();
    i_slint_core::context::with_existing_context(|ctx| {
        ctx.set_accent_color(i_slint_core::Color::from_argb_u8(255, 255, 0, 0))
    })
    .expect("context should already be initialized");
    let after = instance.get_property("accent").unwrap();
    assert_ne!(before, after, "accent-background should follow the system accent color");
}

#[test]
fn text_runs_belong_to_the_nearest_accessible_item() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{Compiler, ComponentHandle};
    use i_slint_core::accessibility::{
        AccessibleStringProperty, accessible_descendents, find_exposed_text_input,
        find_text_input_with_rc,
    };
    use i_slint_core::items::ItemRc;
    use i_slint_core::window::WindowInner;

    // `nested` leaves its TextInput accessible, `hidden` doesn't.
    let code = r#"
        export component App inherits Window {
            HorizontalLayout {
                nested := Rectangle {
                    accessible-role: text-input;
                    accessible-label: "nested";
                    TextInput { text: "one"; }
                }
                hidden := Rectangle {
                    accessible-role: text-input;
                    accessible-label: "hidden";
                    TextInput { text: "two"; accessible-role: none; }
                }
            }
        }
    "#;
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("App").unwrap().create().unwrap();
    instance.show().unwrap();

    let root = ItemRc::new_root(WindowInner::from_pub(instance.window()).component());
    let labeled = |label: &str| {
        accessible_descendents(&root)
            .find(|item| {
                item.accessible_string_property(AccessibleStringProperty::Label)
                    .is_some_and(|found| found == label)
            })
            .unwrap_or_else(|| panic!("no accessible item labeled {label}"))
    };

    for (label, wrapper_exposes) in [("nested", false), ("hidden", true)] {
        let wrapper = labeled(label);
        let (input, _) = find_text_input_with_rc(&wrapper).expect("input below the wrapper");
        assert_eq!(find_exposed_text_input(&wrapper).is_some(), wrapper_exposes, "{label}");
        assert_eq!(find_exposed_text_input(&input).is_some(), !wrapper_exposes, "{label}");
    }
}

/// The address of the compilation unit's sub component storage. It survives the
/// unit being moved out of its `Rc`, and changes when the unit is copied.
fn unit_storage(result: &crate::CompilationResult) -> usize {
    result
        .components
        .values()
        .next()
        .expect("needs a component")
        .inner
        .compilation_unit
        .sub_components
        .raw
        .as_ptr() as usize
}

/// The point of `into_send`: compile on a worker thread, instantiate on this one.
#[test]
fn compilation_result_moves_to_the_instantiating_thread() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{CompilationResult, Compiler, Value};

    let code = r#"
        export component App inherits Window {
            in-out property <int> counter: 40;
            out property <int> doubled: root.counter * 2;
            public function bump() { root.counter += 1; }
        }
    "#;

    // The compiler is not Send either, so the worker builds its own.
    let (sent, storage_on_the_worker) = std::thread::spawn(move || {
        let compiler = Compiler::default();
        let result = i_slint_compiler::poll_ready(
            compiler.build_from_source(code.into(), Default::default()),
        );
        let storage = unit_storage(&result);
        (result.into_send(), storage)
    })
    .join()
    .expect("compile worker panicked");
    let result = CompilationResult::from(sent);
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    assert_eq!(
        unit_storage(&result),
        storage_on_the_worker,
        "the unit was copied out of its Rc instead of moved"
    );
    let definition = result.component("App").unwrap();
    let instance = definition.create().unwrap();
    assert_eq!(instance.get_property("doubled").unwrap(), Value::Number(80.));

    // Not just readable: the item tree built from the moved unit is live.
    instance.invoke("bump", &[]).unwrap();
    assert_eq!(instance.get_property("doubled").unwrap(), Value::Number(82.));

    // The unit is shared, not copied per component, so it still feeds a second
    // independent instance.
    let other = definition.create().unwrap();
    other.set_property("counter", Value::Number(1.)).unwrap();
    assert_eq!(other.get_property("doubled").unwrap(), Value::Number(2.));
    assert_eq!(instance.get_property("doubled").unwrap(), Value::Number(82.));
}

/// Every component of the result survives the round trip, resolved to the one
/// it was compiled from rather than to a same-named component of another.
#[test]
fn every_component_survives_the_round_trip() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{CompilationResult, Compiler, Value};

    let compiler = Compiler::default();
    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
            export component First inherits Window { out property <int> v: 1; }
            export component Second inherits Window { out property <int> v: 2; }
            export component Third inherits Window { out property <int> v: 3; }
        "#
            .into(),
            Default::default(),
        ),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let before: Vec<String> = {
        let mut n: Vec<String> = result.component_names().map(String::from).collect();
        n.sort();
        n
    };

    let result = CompilationResult::from(result.into_send());
    let mut after: Vec<String> = result.component_names().map(String::from).collect();
    after.sort();
    assert_eq!(before, after);
    for (name, expected) in [("First", 1.), ("Second", 2.), ("Third", 3.)] {
        let instance = result.component(name).unwrap().create().unwrap();
        assert_eq!(instance.get_property("v").unwrap(), Value::Number(expected), "{name}");
    }
}

/// A failed compilation carries its diagnostics across, and no component.
#[test]
fn a_failed_compilation_survives_the_round_trip() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{CompilationResult, Compiler};

    let compiler = Compiler::default();
    let result = i_slint_compiler::poll_ready(
        compiler
            .build_from_source("export component App inherits { oops".into(), Default::default()),
    );
    assert!(result.has_errors());
    let expected = result.diagnostics().count();

    let result = CompilationResult::from(result.into_send());
    assert!(result.has_errors());
    assert_eq!(result.diagnostics().count(), expected);
    assert_eq!(result.components().count(), 0);
}

/// `into_send` takes the unit out of its `Rc` when nothing else holds it, and
/// copies it when something does. Exercise the copy: keep a definition alive
/// across the call, and check both it and the round-tripped result still work.
#[test]
fn a_definition_kept_alive_across_into_send_still_works() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{CompilationResult, Compiler, Value};

    let compiler = Compiler::default();
    let result = i_slint_compiler::poll_ready(compiler.build_from_source(
        "export component App inherits Window { in-out property <int> v: 7; }".into(),
        Default::default(),
    ));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());

    let kept = result.component("App").unwrap();
    let before = unit_storage(&result);
    let round_tripped = CompilationResult::from(result.into_send());
    assert_ne!(
        unit_storage(&round_tripped),
        before,
        "the kept definition still holds the unit, so it had to be copied"
    );

    let from_kept = kept.create().unwrap();
    let from_sent = round_tripped.component("App").unwrap().create().unwrap();
    from_kept.set_property("v", Value::Number(1.)).unwrap();
    from_sent.set_property("v", Value::Number(2.)).unwrap();
    assert_eq!(from_kept.get_property("v").unwrap(), Value::Number(1.));
    assert_eq!(from_sent.get_property("v").unwrap(), Value::Number(2.));
}

#[test]
#[cfg(feature = "internal")]
fn system_tray_uses_its_context() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{Compiler, Value};

    let code = r#"
        import { Palette } from "std-widgets.slint";
        export component TestCase inherits SystemTrayIcon {
            out property <ColorScheme> color-scheme: Palette.color-scheme;
            out property <brush> accent: Palette.accent-background;
            public function open(url: string) -> bool {
                return Platform.open-url(url);
            }
        }
    "#;
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("TestCase").unwrap();
    let backend = i_slint_backend_testing::TestingBackend::new(Default::default());
    let opened_url = backend.open_url.clone();
    let ctx = SlintContext::new(Box::new(backend));
    let instance = definition.create_with_context(ctx.clone()).unwrap();

    ctx.set_color_scheme(i_slint_core::items::ColorScheme::Dark);
    assert_eq!(
        instance.get_property("color-scheme").unwrap(),
        Value::EnumerationValue("ColorScheme".into(), "dark".into())
    );

    let accent = instance.get_property("accent").unwrap();
    ctx.set_accent_color(i_slint_core::Color::from_rgb_u8(255, 0, 0));
    assert_ne!(instance.get_property("accent").unwrap(), accent);

    let url = Value::String("https://slint.dev".into());
    assert_eq!(instance.invoke("open", &[url]).unwrap(), Value::Bool(true));
    assert_eq!(*opened_url.borrow(), Some("https://slint.dev".into()));
}

#[test]
#[cfg(feature = "internal")]
fn hooks_see_the_windows_of_a_sibling_context() {
    i_slint_backend_testing::init_no_event_loop();
    use Cell;
    use Rc;
    use i_slint_core::context::{SlintContext, set_window_event_hook, set_window_shown_hook};

    let sibling = SlintContext::current().unwrap().new_sharing_platform();
    let shown = Rc::new(Cell::new(0));
    let shown_ = shown.clone();
    set_window_shown_hook(Some(Box::new(move |_| {
        assert!(set_window_shown_hook(None).is_err());
        shown_.set(shown_.get() + 1)
    })))
    .unwrap();
    let events = Rc::new(Cell::new(0));
    let events_ = events.clone();
    set_window_event_hook(Some(Box::new(move |_, _, _| events_.set(events_.get() + 1)))).unwrap();

    let result = i_slint_compiler::poll_ready(crate::Compiler::default().build_from_source(
        "export component TestCase inherits Window {}".into(),
        Default::default(),
    ));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("TestCase").unwrap().create_with_context(sibling).unwrap();
    instance.show().unwrap();
    assert_eq!(shown.get(), 1);

    instance.window().dispatch_event(i_slint_core::platform::WindowEvent::PointerExited);
    assert_eq!(events.get(), 1);
}

#[test]
#[cfg(feature = "internal")]
fn a_window_shown_twice_keeps_the_event_loop_alive_once() {
    use Rc;
    use i_slint_core::platform::{EventLoopProxy, Platform, PlatformError, WindowAdapter};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct QuitCounter(Arc<AtomicUsize>);
    impl EventLoopProxy for QuitCounter {
        fn quit_event_loop(&self) -> Result<(), i_slint_core::api::EventLoopError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn invoke_from_event_loop(
            &self,
            _: Box<dyn FnOnce() + Send>,
        ) -> Result<(), i_slint_core::api::EventLoopError> {
            Ok(())
        }
    }

    struct CountingPlatform(i_slint_backend_testing::TestingBackend, Arc<AtomicUsize>);
    impl Platform for CountingPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            self.0.create_window_adapter()
        }
        fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
            Some(Box::new(QuitCounter(self.1.clone())))
        }
    }

    let quits = Arc::new(AtomicUsize::new(0));
    let ctx = SlintContext::new(Box::new(CountingPlatform(
        i_slint_backend_testing::TestingBackend::new(Default::default()),
        quits.clone(),
    )));
    let result = i_slint_compiler::poll_ready(crate::Compiler::default().build_from_source(
        "export component TestCase inherits Window {}".into(),
        Default::default(),
    ));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("TestCase").unwrap().create_with_context(ctx).unwrap();

    instance.show().unwrap();
    instance.show().unwrap();
    assert_eq!(quits.load(Ordering::SeqCst), 0);
    instance.hide().unwrap();
    assert_eq!(quits.load(Ordering::SeqCst), 1);
}

#[test]
fn diagnostic_source_file_and_url() {
    let compiler = crate::Compiler::default();
    let code = "export component App { property <int> p: unknown; }";

    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(code.into(), "ui/app.slint".into()),
    );
    let diag = result
        .diagnostics()
        .find(|d| d.level() == crate::DiagnosticLevel::Error)
        .expect("an error");
    assert_eq!(diag.source_file(), Some(std::path::Path::new("ui/app.slint")));
    let url = diag.source_url().unwrap();
    assert!(url.starts_with("file:///") && url.ends_with("/ui/app.slint"), "{url}");

    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(code.into(), "https://example.com/app.slint".into()),
    );
    let diag = result
        .diagnostics()
        .find(|d| d.level() == crate::DiagnosticLevel::Error)
        .expect("an error");
    assert_eq!(diag.source_file(), None);
    assert_eq!(diag.source_url().as_deref(), Some("https://example.com/app.slint"));
}

#[cfg(feature = "internal")]
#[test]
fn imported_fonts_load_through_the_resource_loader() {
    use Rc;
    use RefCell;
    i_slint_backend_testing::init_no_event_loop();
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/speedometer/01 Digitall.ttf"
    ))
    .unwrap();
    let requested = Rc::new(RefCell::new(Vec::new()));

    let mut compiler = crate::Compiler::default();
    compiler.set_file_loader(|path| {
        let source = (path == std::path::Path::new("slint-file:///project/widgets/label.slint"))
            .then(|| {
                Ok(r#"
import "../fonts/Label.ttf";
import "../fonts/Main.ttf";
export component Label inherits Text { }
"#
                .to_owned())
            });
        Box::pin(std::future::ready(source))
    });
    compiler.set_resource_loader(
        {
            let requested = requested.clone();
            move |path| {
                let path = path.to_string();
                let result = if path.ends_with("/Main.ttf") {
                    Ok(font.clone())
                } else {
                    Err(std::io::Error::other("not found"))
                };
                requested.borrow_mut().push(path);
                Box::pin(std::future::ready(result))
            }
        },
        i_slint_core::InternalToken,
    );

    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
import "fonts/Main.ttf";
import { Label } from "widgets/label.slint";
export component App inherits Window { Label { font-family: "01 Digitall"; } }
"#
            .into(),
            "slint-file:///project/main.slint".into(),
        ),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());

    // Each font loads once, with paths relative to an imported file resolved.
    let mut requested = requested.take();
    requested.sort();
    assert_eq!(
        requested,
        ["slint-file:///project/fonts/Label.ttf", "slint-file:///project/fonts/Main.ttf"]
    );
    let warnings = result
        .diagnostics()
        .filter(|d| d.level() == crate::DiagnosticLevel::Warning)
        .map(|d| (d.source_url(), d.message().to_string()))
        .collect::<Vec<_>>();
    assert_eq!(
        warnings,
        [(
            Some("slint-file:///project/widgets/label.slint".to_string()),
            "Cannot load the font: not found".to_string()
        )]
    );

    let instance = result.component("App").unwrap().create().unwrap();
    let context = i_slint_core::window::WindowInner::from_pub(instance.window()).context();
    assert!(
        context
            .font_context()
            .borrow_mut()
            .inner
            .collection
            .family_by_name("01 Digitall")
            .is_some()
    );
}

#[test]
#[cfg(feature = "internal")]
fn change_handlers_run_on_their_context() {
    i_slint_backend_testing::init_no_event_loop();
    use crate::{Compiler, Value};

    let code = r#"
        global Glob {
            in-out property <int> value: 1;
            out property <int> changes;
            changed value => { changes += 1; }
        }
        export component TestCase inherits Window {
            in property <int> value: 1;
            out property <int> changes;
            changed value => { changes += 1; }
            in-out property <int> global-value <=> Glob.value;
            out property <int> global-changes: Glob.changes;
        }
    "#;
    let result = i_slint_compiler::poll_ready(
        Compiler::default().build_from_source(code.into(), Default::default()),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let definition = result.component("TestCase").unwrap();
    let new_context = || {
        i_slint_core::SlintContext::new(Box::new(i_slint_backend_testing::TestingBackend::new(
            Default::default(),
        )))
    };
    // The handlers must not run on the current context, so `ctx` must be another one.
    let current = i_slint_core::SlintContext::current().unwrap_or_else(new_context);
    let ctx = new_context();
    let instance = definition.create_with_context(ctx.clone()).unwrap();

    instance.set_property("value", Value::from(5)).unwrap();
    instance.set_property("global-value", Value::from(5)).unwrap();
    current.run_change_handlers();
    assert_eq!(instance.get_property("changes").unwrap(), Value::from(0));
    assert_eq!(instance.get_property("global-changes").unwrap(), Value::from(0));

    ctx.update_timers_and_animations();
    assert_eq!(instance.get_property("changes").unwrap(), Value::from(1));
    assert_eq!(instance.get_property("global-changes").unwrap(), Value::from(1));

    // Driving a context also runs the handlers of the contexts sharing its platform.
    let sibling = definition.create_with_context(ctx.new_sharing_platform()).unwrap();
    sibling.set_property("value", Value::from(5)).unwrap();
    sibling.set_property("global-value", Value::from(5)).unwrap();
    ctx.update_timers_and_animations();
    assert_eq!(sibling.get_property("changes").unwrap(), Value::from(1));
    assert_eq!(sibling.get_property("global-changes").unwrap(), Value::from(1));
}
