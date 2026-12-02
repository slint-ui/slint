// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Runtime side of the `ShowDialog` / `ShowDialogModal` / `HideDialog` builtins
//! for a Dialog declared within another component.

use crate::eval::{EvalContext, component_context, eval_expression, try_walk_to};
use crate::instance::SubComponentInstance;
use crate::prelude::*;
use i_slint_compiler::llr::{Expression, MemberReference};
use i_slint_core::api::WindowModality;
use i_slint_core::items::DialogModality;
use i_slint_core::window::WindowInner;

/// The arguments are `(dialog_index, [modality,] owner)`, see `lower_dialog_function`.
pub(crate) fn show_dialog(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    let (dialog_index, modality, owner_ref) = match arguments {
        [Expression::NumberLiteral(i), Expression::PropertyReference(o)] => (*i as usize, None, o),
        [Expression::NumberLiteral(i), m, Expression::PropertyReference(o)] => {
            (*i as usize, Some(m), o)
        }
        _ => panic!("internal error: invalid args to ShowDialog {arguments:?}"),
    };
    let modality: Option<DialogModality> =
        modality.map(|m| eval_expression(ctx, m).try_into().unwrap_or_default());
    let Some(owner) = owner(ctx, owner_ref) else { return Value::Void };
    let Some(slot) = owner.dialog_windows.get(dialog_index) else { return Value::Void };
    let shown =
        slot.borrow().as_ref().and_then(|w| w.upgrade()).is_some_and(|w| w.window().is_visible());
    if shown {
        return Value::Void;
    }

    let Some(parent_window_adapter) =
        owner.root.get().and_then(|r| r.upgrade()).and_then(|r| r.window_adapter_or_default())
    else {
        return Value::Void;
    };
    let dialog_window_adapter = match component_context(ctx).create_window_adapter() {
        Ok(adapter) => adapter,
        Err(err) => {
            i_slint_core::debug_log!("Cannot create a window for the Dialog: {err}");
            return Value::Void;
        }
    };

    let cu = owner.compilation_unit.clone();
    let item_tree = &cu.sub_components[owner.sub_component_idx].sub_windows[dialog_index].item_tree;
    let dialog = crate::popup::new_popup_for(&owner, item_tree);
    let _ = dialog.window_adapter.set(dialog_window_adapter.clone());
    crate::instance::init_items_and_bindings(&dialog);
    // The window only keeps a weak reference until it's shown.
    dialog.attach_to_window();
    crate::instance::finalize_instance(&dialog);
    *slot.borrow_mut() = Some(Rc::downgrade(&dialog_window_adapter));

    // While shown, the window keeps the dialog instance alive.
    let dialog_window = WindowInner::from_pub(dialog_window_adapter.window());
    let parent = parent_window_adapter.window();
    let shown_modal = modality.is_some_and(|modality| {
        let modality = match modality {
            DialogModality::ApplicationModal => WindowModality::Application(Some(parent)),
            _ => WindowModality::Window(parent),
        };
        dialog_window.show_modal(modality).is_ok()
    });
    // Not every backend supports modal windows: still show the dialog then.
    if !shown_modal {
        let _ = dialog_window.show();
    }
    Value::Void
}

/// The arguments are `(dialog_index, owner)`, see `lower_dialog_function`.
pub(crate) fn hide_dialog(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    let [Expression::NumberLiteral(dialog_index), Expression::PropertyReference(owner_ref)] =
        arguments
    else {
        panic!("internal error: invalid args to HideDialog {arguments:?}")
    };
    let window_adapter = owner(ctx, owner_ref)
        .and_then(|owner| owner.dialog_windows.get(*dialog_index as usize)?.take())
        .and_then(|w| w.upgrade());
    if let Some(window_adapter) = window_adapter {
        // Releases the dialog instance, which the window kept alive.
        let _ = window_adapter.window().hide();
    }
    Value::Void
}

fn owner(ctx: &EvalContext, owner_ref: &MemberReference) -> Option<Pin<Rc<SubComponentInstance>>> {
    let MemberReference::Relative { parent_level, local_reference } = owner_ref else {
        unreachable!("the owner of a Dialog is a relative reference")
    };
    try_walk_to(ctx, *parent_level, local_reference)
}
