// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! `@ignores_pointer_events` in the compiler's `item!` definitions against the runtime items.
//!
//! Pointer dispatch skips a subtree whose node has `skip_pointer_dispatch`, which the compiler
//! sets when the item and all of its children are declared to ignore pointer events. A declaration
//! that the runtime item doesn't honor would silently swallow the events of that item, so this
//! test compiles every declared item, checks the flag of each node, and feeds every kind of
//! pointer event to the declared items.

use i_slint_backend_testing::ElementRoot;
use i_slint_core::api::ComponentHandle;
use i_slint_core::cursor::MouseCursorInner;
use i_slint_core::input::{InputEventFilterResult, InputEventResult, MouseEvent, TouchPhase};
use i_slint_core::items::*;
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::PointerEventButton;
use i_slint_core::rtti::BuiltinItem;
use i_slint_core::window::WindowInner;
use slint_interpreter::{Compiler, ComponentInstance};
use std::collections::BTreeSet;

/// Uses every item that is declared with `@ignores_pointer_events`, in each variant that native
/// class selection lowers to, and a `TouchArea` below a `Rectangle` that therefore can't be
/// skipped.
const SOURCE: &str = r#"
export component TestCase inherits Window {
    width: 200px;
    height: 200px;

    // Empty: an element without children and native properties is optimized out.
    Rectangle { x: 1px; Rectangle { background: green; } }
    // Rectangle
    Rectangle { background: red; }
    // BasicBorderRectangle
    Rectangle { border-width: 1px; border-color: black; border-radius: 2px; }
    // BorderRectangle
    Rectangle { border-width: 1px; border-color: black; border-top-left-radius: 4px; }
    // ImageItem
    Image { colorize: red; }
    // ClippedImage
    Image { source-clip-x: 1; }
    // SimpleText
    Text { text: "simple"; }
    // ComplexText
    Text { text: "complex"; letter-spacing: 1px; }
    // Path
    Path { commands: "M 0 0 L 10 10"; stroke: black; stroke-width: 1px; }
    // BoxShadow
    Rectangle { background: red; drop-shadow-blur: 4px; drop-shadow-color: black; }
    // BackdropBlur
    Rectangle { backdrop-blur: 4px; }
    // Opacity
    Rectangle { background: red; opacity: 0.5; }
    // Layer
    Rectangle { background: red; cache-rendering-hint: true; }
    // Transform
    Rectangle { background: red; transform-rotation: 10deg; }
    // Clip
    Rectangle { clip: true; }

    // Not skipped: the TouchArea handles pointer events, so neither it nor its parent skip.
    Rectangle {
        background: blue;
        Text { text: "label"; }
        TouchArea { }
    }
}
"#;

/// The class name of every runtime item that may carry `@ignores_pointer_events`, and how to
/// recognize it in an item tree. A class that the compiler declares must be listed here.
fn known_item_class(item: &ItemRc) -> Option<&'static str> {
    macro_rules! classes {
        ($($ty:ident),*) => {
            $(
                if item.downcast::<$ty>().is_some() {
                    return Some(<$ty as BuiltinItem>::name());
                }
            )*
        };
    }
    classes!(
        Empty,
        Rectangle,
        BasicBorderRectangle,
        BorderRectangle,
        ImageItem,
        ClippedImage,
        SimpleText,
        ComplexText,
        Path,
        BoxShadow,
        BackdropBlur,
        Opacity,
        Layer,
        Transform,
        Clip
    );
    None
}

/// The native classes that the compiler declares with `@ignores_pointer_events`: the classes of
/// the builtin elements and the parents that native class selection may lower them to.
fn declared_classes() -> BTreeSet<String> {
    let register = i_slint_compiler::typeregister::TypeRegister::builtin();
    let register = register.borrow();
    let mut declared = BTreeSet::new();
    for element in register.all_elements().into_values() {
        let i_slint_compiler::element_type::ElementType::Builtin(builtin) = element else {
            continue;
        };
        let mut class = Some(builtin.native_class.clone());
        while let Some(c) = class {
            if c.ignores_pointer_events {
                declared.insert(c.class_name.to_string());
            }
            class = c.parent.clone();
        }
    }
    declared
}

fn compile() -> ComponentInstance {
    i_slint_backend_testing::init_no_event_loop();
    let result = i_slint_compiler::poll_ready(
        Compiler::default().build_from_source(SOURCE.into(), Default::default()),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    result.component("TestCase").expect("component should compile").create().unwrap()
}

/// One event of every kind that pointer dispatch routes by position.
fn pointer_events() -> Vec<MouseEvent> {
    let position = LogicalPoint::new(5., 5.);
    vec![
        MouseEvent::Pressed {
            position,
            button: PointerEventButton::Left,
            click_count: 0,
            touch_finger_id: 0,
            event_time: None,
        },
        MouseEvent::Released {
            position,
            button: PointerEventButton::Left,
            click_count: 0,
            touch_finger_id: 0,
            event_time: None,
        },
        // A touch press, which carries the finger id + 1.
        MouseEvent::Pressed {
            position,
            button: PointerEventButton::Left,
            click_count: 0,
            touch_finger_id: 1,
            event_time: None,
        },
        MouseEvent::Moved {
            position,
            touch_finger_id: 0,
            event_time: None,
            history: Default::default(),
        },
        MouseEvent::Wheel { position, delta_x: 0., delta_y: 10., phase: TouchPhase::Moved },
        MouseEvent::DragMove { event: Default::default(), allowed: Default::default() },
        MouseEvent::Drop { event: Default::default(), allowed: Default::default() },
        MouseEvent::PinchGesture { position, delta: 0.1, phase: TouchPhase::Moved },
        MouseEvent::RotationGesture { position, delta: 0.1, phase: TouchPhase::Moved },
        // Outside of the item, where a clipping item intercepts the event.
        MouseEvent::Moved {
            position: LogicalPoint::new(-5., -5.),
            touch_finger_id: 0,
            event_time: None,
            history: Default::default(),
        },
        MouseEvent::Exit,
    ]
}

fn visit(item: &ItemRc, f: &mut impl FnMut(&ItemRc)) {
    f(item);
    let mut child = item.first_child();
    while let Some(c) = child {
        visit(&c, f);
        child = c.next_sibling();
    }
}

#[test]
fn declared_items_ignore_pointer_events() {
    let declared = declared_classes();
    assert!(!declared.is_empty(), "no item is declared with @ignores_pointer_events");

    let instance = compile();
    let window_adapter = WindowInner::from_pub(instance.window()).window_adapter();
    let root = ItemRc::new_root(instance.item_tree());

    let mut seen = BTreeSet::new();
    visit(&root, &mut |item| {
        let class = known_item_class(item);
        let declared_ignores = class.is_some_and(|c| declared.contains(c));

        // The compiler skips exactly the items that are declared and whose children all skip.
        let mut children_skip = true;
        let mut child = item.first_child();
        while let Some(c) = child {
            children_skip &= c.skip_pointer_dispatch();
            child = c.next_sibling();
        }
        assert_eq!(
            item.skip_pointer_dispatch(),
            declared_ignores && children_skip,
            "skip_pointer_dispatch of {}",
            class.map_or_else(
                || "an item missing from known_item_class: add it there and to SOURCE".into(),
                |c| format!("a {c} item")
            ),
        );

        let Some(class) = class.filter(|_| declared_ignores) else { return };
        seen.insert(class.to_string());

        // The runtime item honors the declaration for every kind of pointer event.
        let item_ref = item.borrow();
        for event in pointer_events() {
            let mut cursor = MouseCursorInner::default();
            let filter = item_ref.as_ref().input_event_filter_before_children(
                &event,
                &window_adapter,
                item,
                &mut cursor,
            );
            // Intercept keeps the event from the children, which ignore it as well when the
            // item is skipped, so it's equivalent to ForwardAndIgnore.
            assert!(
                matches!(
                    filter,
                    InputEventFilterResult::ForwardAndIgnore | InputEventFilterResult::Intercept
                ),
                "{class} is declared with @ignores_pointer_events in the compiler's item! \
                 definitions, but its input_event_filter_before_children returns {filter:?} \
                 for {event:?}; remove the declaration",
            );
            let result = item_ref.as_ref().input_event(&event, &window_adapter, item, &mut cursor);
            assert!(
                matches!(result, InputEventResult::EventIgnored),
                "{class} is declared with @ignores_pointer_events in the compiler's item! \
                 definitions, but its input_event returns {result:?} for {event:?}; remove the \
                 declaration",
            );
            assert_eq!(cursor, MouseCursorInner::default(), "{class} changed the cursor");
        }
    });

    let missing: Vec<_> = declared.difference(&seen).collect();
    assert!(
        missing.is_empty(),
        "items declared with @ignores_pointer_events but not covered by this test: {missing:?}; \
         add them to SOURCE and known_item_class",
    );
}
