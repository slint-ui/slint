// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Pass that sets `animates-position` on the elements whose `x` or `y` can animate,
//! and on those with `cache-rendering-hint`,
//! so that `lower_property_to_element` gives them a `Layer`, which display planes can show while it moves.

use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::BuildDiagnostics;
use crate::element_type::ElementType;
use crate::expression_tree::{Callable, Expression, NamedReference, TwoWayBinding};
use crate::object_tree::{self, Component, Document, Element, ElementRc};
use smol_str::SmolStr;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub const ANIMATES_POSITION: &str = "animates-position";
const CACHE_RENDERING_HINT: &str = "cache-rendering-hint";

/// The elements that instantiate each component of a document.
#[derive(Default)]
pub struct Instances(HashMap<*const Component, Vec<ElementRc>>);

impl Instances {
    pub fn new(doc: &Document) -> Self {
        let mut instances = Self::default();
        doc.visit_all_used_components(|component| {
            object_tree::recurse_elem_including_sub_components_no_borrow(
                component,
                &(),
                &mut |elem, _| {
                    if let ElementType::Component(base) = &elem.borrow().base_type
                        && elem.borrow().repeated.is_none()
                    {
                        instances.0.entry(Rc::as_ptr(base)).or_default().push(elem.clone());
                    }
                },
            );
        });
        instances
    }

    /// Adds the instances of `component` that set `name` to `read`.
    /// For an instance that doesn't set it and is the root of another component, it adds that one's instances.
    fn setting(&self, component: &Component, name: &str, read: &mut Vec<(ElementRc, SmolStr)>) {
        for instance in self.0.get(&(component as *const _)).into_iter().flatten() {
            if instance.borrow().binding(name).is_some() {
                read.push((instance.clone(), SmolStr::new(name)));
            } else if let Some(outer) = root_of(instance) {
                self.setting(&outer, name, read);
            }
        }
    }
}

/// The component that `elem` is the root of.
fn root_of(elem: &ElementRc) -> Option<Rc<Component>> {
    let component = elem.borrow().enclosing_component.upgrade()?;
    Rc::ptr_eq(&component.root_element, elem).then_some(component)
}

/// Marks the elements of `component` whose position can animate.
/// It leaves out those whose size can animate too, since their layer would render again in every frame.
/// It also marks the elements with `cache-rendering-hint` whose position can't animate, while the hint holds.
/// Native code can still move them, and a plane then saves rendering what they uncover.
/// With `SLINT_DEBUG_ANIMATES_POSITION` set, it reports each element whose position can animate as a warning.
pub fn mark_animated_positions(
    component: &Rc<Component>,
    instances: &Instances,
    diag: &mut BuildDiagnostics,
) {
    let report = std::env::var_os("SLINT_DEBUG_ANIMATES_POSITION").is_some();
    let mut moves = Animated { memo: HashMap::new(), instances, through_sizes: false };
    let mut resizes = Animated { memo: HashMap::new(), instances, through_sizes: true };
    object_tree::recurse_elem_including_sub_components_no_borrow(component, &(), &mut |elem, _| {
        if root_of(elem).is_some() {
            return;
        }
        // `lower_property_to_element` wraps the root of a `for` or `if` component.
        let repeated_root = match &elem.borrow().base_type {
            ElementType::Component(base) if elem.borrow().repeated.is_some() => {
                Some(base.root_element.clone())
            }
            _ => None,
        };
        let elem = repeated_root.as_ref().unwrap_or(elem);
        let x = moves.property(elem, "x");
        let y = moves.property(elem, "y");
        if !x && !y {
            if caches_rendering(elem) && elem.borrow().binding(ANIMATES_POSITION).is_none() {
                if report {
                    diag.push_warning(
                        "'cache-rendering-hint' is set, so this element can go on a display plane while it moves".into(),
                        &*elem.borrow(),
                    );
                }
                let hint = NamedReference::new(elem, SmolStr::new_static(CACHE_RENDERING_HINT));
                elem.borrow_mut().set_binding(
                    SmolStr::new_static(ANIMATES_POSITION),
                    Expression::PropertyReference(hint).into(),
                );
            }
            return;
        }
        let resizes = resizes.property(elem, "width") || resizes.property(elem, "height");
        if report {
            let what = match (x, y) {
                (true, true) => "'x' and 'y' can",
                (true, false) => "'x' can",
                _ => "'y' can",
            };
            let outcome = if resizes {
                "but so can its size, so this element stays in the window"
            } else {
                "so this element can go on a display plane while it moves"
            };
            diag.push_warning(format!("{what} animate, {outcome}"), &*elem.borrow());
        }
        if !resizes {
            elem.borrow_mut().set_binding(
                SmolStr::new_static(ANIMATES_POSITION),
                Expression::BoolLiteral(true).into(),
            );
        }
    });
}

/// Whether a binding, a two-way binding, or an assignment sets `cache-rendering-hint` on `elem`.
fn caches_rendering(elem: &ElementRc) -> bool {
    let elem = elem.borrow();
    elem.binding(CACHE_RENDERING_HINT).is_some()
        || elem
            .property_analysis
            .borrow()
            .get(CACHE_RENDERING_HINT)
            .is_some_and(|analysis| analysis.is_set || analysis.is_linked)
}

/// Which properties can take their value from an animation,
/// directly, through `animation-tick()`,
/// or through the properties and functions that their bindings read.
/// A property that a component declares counts if it can animate in any of its instances.
/// Layouts don't count.
struct Animated<'a> {
    memo: HashMap<(*const RefCell<Element>, SmolStr), bool>,
    instances: &'a Instances,
    /// Whether reading an element's `width` or `height` counts.
    /// What resizes repaints anyway, so moving along with it gains nothing from a plane.
    through_sizes: bool,
}

impl Animated<'_> {
    fn property(&mut self, elem: &ElementRc, name: &str) -> bool {
        let key = (Rc::as_ptr(elem), SmolStr::new(name));
        if let Some(animated) = self.memo.get(&key) {
            return *animated;
        }
        // Ends dependency cycles.
        self.memo.insert(key.clone(), false);
        let animated = self.binding(elem, name);
        self.memo.insert(key, animated);
        animated
    }

    fn binding(&mut self, elem: &ElementRc, name: &str) -> bool {
        let mut read: Vec<(ElementRc, SmolStr)> = Vec::new();
        if let Some(component) = root_of(elem)
            && elem.borrow().property_declarations.contains_key(name)
        {
            self.instances.setting(&component, name, &mut read);
        }
        {
            let elem_ref = elem.borrow();
            match elem_ref.binding(name) {
                Some(binding) => {
                    if binding.animation.is_some() {
                        return true;
                    }
                    for two_way in &binding.two_way_bindings {
                        if let TwoWayBinding::Property { property, .. } = two_way {
                            read.push((property.element(), property.name().clone()));
                        }
                    }
                    let mut ticks = false;
                    binding.expression.visit_recursive(&mut |expression| match expression {
                        Expression::PropertyReference(reference)
                        | Expression::FunctionCall {
                            function: Callable::Function(reference),
                            ..
                        } => read.push((reference.element(), reference.name().clone())),
                        Expression::FunctionCall {
                            function: Callable::Builtin(BuiltinFunction::AnimationTick),
                            ..
                        } => ticks = true,
                        _ => {}
                    });
                    if ticks {
                        return true;
                    }
                }
                None => {
                    if let ElementType::Component(base) = &elem_ref.base_type {
                        read.push((base.root_element.clone(), SmolStr::new(name)));
                    }
                }
            }
        }
        let through_sizes = self.through_sizes;
        read.iter()
            .filter(|(_, name)| through_sizes || !matches!(name.as_str(), "width" | "height"))
            .any(|(elem, name)| self.property(elem, name))
    }
}
