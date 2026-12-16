// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::ui;
use i_slint_compiler::object_tree::ElementProperty;
use i_slint_core::Property;
use slint_interpreter::{ComponentInstance, Value};
use std::{cell::RefCell, collections::HashMap, pin::Pin, rc::Rc};

type OverrideProperty = Pin<Rc<Property<Option<DebugHookOverride>>>>;

#[derive(Default)]
pub(super) struct DebugHookOverrides {
    properties: RefCell<HashMap<ElementProperty, HookEntry>>,
}

#[derive(Default)]
struct HookEntry {
    value: OverrideProperty,
    /// The inspector can create this entry just by reading a property.
    /// Only the interpreter sets this flag when it reads the hook.
    used_by_interpreter: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct DebugHookOverride {
    pub(super) value: Value,
    pub(super) expression: Option<String>,
    pub(super) fill: Option<ui::FillData>,
}

impl From<Value> for DebugHookOverride {
    fn from(value: Value) -> Self {
        Self { value, expression: None, fill: None }
    }
}

impl DebugHookOverrides {
    /// Finds a hook without registering a new one.
    pub(super) fn lookup(&self, id: &ElementProperty) -> Option<OverrideProperty> {
        self.properties.borrow().get(id).map(|entry| entry.value.clone())
    }

    pub(super) fn interpreter_hook(&self, id: &ElementProperty) -> Option<OverrideProperty> {
        self.properties
            .borrow()
            .get(id)
            .filter(|entry| entry.used_by_interpreter)
            .map(|entry| entry.value.clone())
    }

    pub(super) fn get_or_create(&self, id: &ElementProperty) -> OverrideProperty {
        if let Some(property) = self.lookup(id) {
            return property;
        }
        self.properties.borrow_mut().entry(id.clone()).or_default().value.clone()
    }

    /// Tracks future changes even when the first read precedes the first override.
    pub(super) fn observe(&self, id: &ElementProperty) -> Option<DebugHookOverride> {
        self.get_or_create(id).as_ref().get()
    }

    pub(super) fn set_override(&self, id: &ElementProperty, value: Option<Value>) {
        if let Some(value) = value {
            self.get_or_create(id).set(Some(value.into()));
        } else if let Some(property) = self.lookup(id) {
            property.set(None);
        }
    }

    pub(super) fn finite_number(&self, id: &ElementProperty) -> Option<f64> {
        let value = self.lookup(id)?.as_ref().get()?.value;
        if let Value::Number(number) = value
            && number.is_finite()
        {
            Some(number)
        } else {
            tracing::debug!("Property override '{id:?}' is not a finite number");
            None
        }
    }

    pub(super) fn reset_except(&self, preserved: Option<&ElementProperty>) {
        for (id, entry) in self.properties.borrow().iter() {
            if Some(id) != preserved {
                entry.value.set(None);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn active_ids(&self) -> Vec<ElementProperty> {
        self.properties
            .borrow()
            .iter()
            .filter(|(_, entry)| entry.value.as_ref().get().is_some())
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(super) fn clear(&self) {
        self.properties.borrow_mut().clear();
    }

    pub(super) fn install_for_instance(
        self: &Rc<Self>,
        instance: &ComponentInstance,
        scheme_hook: Option<&ElementProperty>,
        api: slint::Weak<ui::Api<'static>>,
    ) {
        // Source offsets can change after a recompile.
        self.clear();
        if let Some(id) = scheme_hook {
            self.install_color_scheme_override(id, api);
        }
        self.install_debug_hook_callback(instance);
    }

    fn install_color_scheme_override(
        &self,
        id: &ElementProperty,
        api: slint::Weak<ui::Api<'static>>,
    ) {
        self.get_or_create(id).as_ref().set_binding(move || {
            let scheme = api.upgrade()?.get_preview_color_scheme();
            (scheme != i_slint_core::items::ColorScheme::Unknown)
                .then(|| DebugHookOverride::from(Value::from(scheme)))
        });
    }

    pub(super) fn install_debug_hook_callback(self: &Rc<Self>, instance: &ComponentInstance) {
        let overrides = Rc::clone(self);
        instance.set_debug_hook_callback(Some(Box::new(move |id| {
            let property = {
                let mut properties = overrides.properties.borrow_mut();
                let entry = properties.entry(id.clone()).or_default();
                entry.used_by_interpreter = true;
                entry.value.clone()
            };
            property.as_ref().get().map(|property| property.value)
        })));
    }
}
