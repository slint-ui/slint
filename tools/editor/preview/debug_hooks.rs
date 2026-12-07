// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use super::*;

/// Property overrides the editor pushes into the previewed instance, keyed by debug hook id.
pub(super) type DebugHookOverrides = Rc<
    RefCell<HashMap<ElementProperty, Pin<Box<i_slint_core::Property<Option<DebugHookOverride>>>>>>,
>;

#[derive(Clone, PartialEq, Debug)]
pub(super) struct DebugHookOverride {
    pub(super) value: slint_interpreter::Value,
    pub(super) expression: Option<String>,
    pub(super) fill: Option<ui::FillData>,
}

impl From<slint_interpreter::Value> for DebugHookOverride {
    fn from(value: slint_interpreter::Value) -> Self {
        Self { value, expression: None, fill: None }
    }
}

/// Routes `instance`'s debug hooks through `overrides`, so that the editor can override a
/// property of the previewed element without going through the source.
pub(super) fn install_debug_hook_callback(
    instance: &ComponentInstance,
    overrides: DebugHookOverrides,
) {
    instance.set_debug_hook_callback(Some(Box::new(move |id| {
        let mut hooks = (*overrides).borrow_mut();
        if let Some(property) = hooks.get(id) {
            return property.as_ref().get().map(|override_value| override_value.value);
        }
        tracing::trace!("Inserting Property override: {id:?}");
        let property = Box::pin(i_slint_core::Property::<Option<DebugHookOverride>>::new(None));
        let value = property.as_ref().get().map(|override_value| override_value.value);
        hooks.insert(id.clone(), property);
        value
    })));
}

pub(super) fn set_override(id: &ElementProperty, value: Option<slint_interpreter::Value>) {
    let value = value.map(DebugHookOverride::from);

    PREVIEW_STATE.with_borrow(|state| {
        let mut overrides = (*state.debug_hook_overrides).borrow_mut();
        if value.is_some() {
            let property = overrides
                .entry(id.clone())
                .or_insert_with(|| Box::pin(i_slint_core::Property::new(None)));
            property.as_ref().set(value);
        } else if let Some(property) = overrides.get(id) {
            property.as_ref().set(None);
        }
    });
    if let Some(instance) = component_instance() {
        instance.window().request_redraw();
    }
}

fn install_color_scheme_override(
    debug_hook_overrides: &mut HashMap<
        ElementProperty,
        Pin<Box<i_slint_core::Property<Option<DebugHookOverride>>>>,
    >,
    color_scheme_id: &Option<ElementProperty>,
    api: slint::Weak<ui::Api<'static>>,
) {
    if let Some(id) = color_scheme_id {
        let property = Box::pin(i_slint_core::Property::new(None));
        property.as_ref().set_binding(move || {
            let scheme = api.upgrade()?.get_preview_color_scheme();
            (scheme != i_slint_core::items::ColorScheme::Unknown)
                .then(|| DebugHookOverride::from(slint_interpreter::Value::from(scheme)))
        });
        debug_hook_overrides.insert(id.clone(), property);
    }
}

pub(super) fn reset_overrides(
    overrides: &DebugHookOverrides,
    scheme_hook: Option<ElementProperty>,
) {
    for (id, property) in (**overrides).borrow().iter() {
        if Some(id) != scheme_hook.as_ref() {
            property.as_ref().set(None);
        }
    }
}

pub(super) fn install_for_instance(
    instance: &ComponentInstance,
    shared_overrides: &DebugHookOverrides,
    scheme_hook: &Option<ElementProperty>,
    weak_api: slint::Weak<ui::Api<'static>>,
) {
    // Hook ids may point to other elements after a recompile,
    // so drop stale overrides and reinstall color scheme hook.
    {
        let mut shared_overrides_mut = (**shared_overrides).borrow_mut();
        shared_overrides_mut.clear();
        install_color_scheme_override(&mut shared_overrides_mut, scheme_hook, weak_api);
    }
    install_debug_hook_callback(instance, Rc::clone(shared_overrides));
}
