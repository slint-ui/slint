// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Runtime side of the `ShowPopupWindow` / `ClosePopupWindow` / `ShowDialog` / `HideDialog` /
//! `SetupMenuBar` / `ShowPopupMenu` builtins: build the popup `Instance`,
//! register it with the window, and wire the menu callbacks.

use crate::eval::{
    EvalContext, eval_expression, find_window_adapter, resolve_item_rc_from_ref, store_property,
    try_walk_to,
};
use crate::instance::SubComponentInstance;
use crate::prelude::*;
use i_slint_compiler::llr::{Expression, LocalMemberIndex, MemberReference};
use i_slint_core::model::Model;

pub(crate) fn show_popup_window(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    // Expected args (from `BuiltinFunction::ShowPopupWindow`):
    //   0: NumberLiteral(popup_index) into the declaring sub-component's sub_windows
    //   1: close_policy expression
    //   2: PropertyReference to the declaring component's root (`owner_ref`): its
    //      `popup_id` and the popup's scope live here. Resolved through the full
    //      reference (parent level *and* sub-component path) so a popup shown from
    //      a nested sub-component or an inlined function resolves correctly.
    //   3: PropertyReference to the parent item used for positioning (`anchor_ref`),
    //      which may be a different (nested) item than the declaring component.
    //   4 (optional): PropertyReference to the synthesized `is-open` property,
    //      resolving in this call's own frame (see lower_show_popup_window)
    let [
        Expression::NumberLiteral(popup_index),
        close_policy_expr,
        Expression::PropertyReference(owner_ref),
        Expression::PropertyReference(anchor_ref),
        is_open_args @ ..,
    ] = arguments
    else {
        return Value::Void;
    };
    let MemberReference::Relative { parent_level, local_reference } = owner_ref else {
        return Value::Void;
    };

    let current = match ctx.current.as_ref() {
        Some(c) => c.clone(),
        None => return Value::Void,
    };
    let Some(owner) = try_walk_to(ctx, *parent_level, local_reference) else {
        return Value::Void;
    };
    let cu = owner.compilation_unit.clone();
    let sc = &cu.sub_components[owner.sub_component_idx];
    let popup = match sc.sub_windows.get(*popup_index as usize) {
        Some(p) => p,
        None => return Value::Void,
    };
    let i_slint_compiler::llr::SubWindowKind::Popup { position, is_tooltip } = &popup.kind else {
        return Value::Void;
    };

    let popup_vrc = new_popup_for(&owner, &popup.item_tree);

    let close_policy: i_slint_core::items::PopupClosePolicy =
        eval_expression(ctx, close_policy_expr).try_into().unwrap_or_default();

    let Some((parent_instance, parent_flat)) = resolve_item_rc_from_ref(ctx, anchor_ref) else {
        return Value::Void;
    };
    let parent_item_rc = i_slint_core::items::ItemRc::new(
        VRc::into_dyn(parent_instance.clone()),
        parent_flat as u32,
    );
    // The window of the declaring component, so a popup opened from a native popup
    // is registered with that popup's window, as in the generated code.
    // An embedded popup has no adapter of its own, so `window_adapter_or_default`
    // takes the nearest ancestor's adapter instead of creating a new headless one.
    let Some(adapter) = owner
        .root
        .get()
        .and_then(|w| w.upgrade())
        .and_then(|root| root.window_adapter_or_default())
    else {
        return Value::Void;
    };

    let window_kind = || {
        if *is_tooltip {
            i_slint_core::window::WindowKind::ToolTip
        } else {
            i_slint_core::window::WindowKind::Popup
        }
    };
    set_own_window_adapter(&popup_vrc, &adapter, window_kind());

    // Install bindings now but defer `init_code` until after `show_popup`,
    // so `forward-focus` calls reach a popup the window adapter already
    // considers active.
    crate::instance::init_items_and_bindings(&popup_vrc);

    // The position expression is evaluated lazily so the window can
    // re-query it after measuring the popup.
    let access_position: Box<dyn Fn() -> i_slint_core::api::LogicalPosition> = {
        let pos_expr = position.borrow().clone();
        let popup_root = popup_vrc.root_sub_component.clone();
        Box::new(move || {
            let mut popup_ctx = EvalContext::new(popup_root.clone());
            eval_expression(&mut popup_ctx, &pos_expr).try_into().unwrap_or_default()
        })
    };
    // Keeps the caller's synthesized `is-open` property in sync:
    // `show_popup` invokes this setter with `true` on show and `false` from
    // every close path. The reference resolves in the show call's own frame.
    let is_open_setter: Box<dyn Fn(bool)> = match is_open_args.first() {
        Some(Expression::PropertyReference(is_open_ref)) => {
            let is_open_ref = is_open_ref.clone();
            let current_weak = Rc::downgrade(&Pin::into_inner(current.clone()));
            Box::new(move |value: bool| {
                if let Some(current) = current_weak.upgrade() {
                    let ctx = EvalContext::new(Pin::new(current));
                    store_property(&ctx, &is_open_ref, Value::Bool(value));
                }
            })
        }
        _ => Box::new(|_| {}),
    };
    let popup_dyn = VRc::into_dyn(popup_vrc.clone());
    let popup_id = i_slint_core::window::WindowInner::from_pub(adapter.window()).show_popup(
        &popup_dyn,
        access_position,
        close_policy,
        &parent_item_rc,
        window_kind(),
        is_open_setter,
    );
    // Remember the id so `close_popup_window` can find it by popup index.
    if let Some(slot) = owner.popup_ids.get(*popup_index as usize) {
        slot.set(Some(popup_id));
    }
    // `init_code` runs now that the popup is registered, so `forward-focus`
    // calls can target items in the popup.
    crate::instance::finalize_instance(&popup_vrc);
    Value::Void
}

pub(crate) fn close_popup_window(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    // Expected args (from `BuiltinFunction::ClosePopupWindow`):
    //   0: NumberLiteral(popup_index) into the declaring sub-component's sub_windows
    //   1: PropertyReference to the declaring component's root, where `popup_id`
    //      lives — resolved through the full reference like `show_popup_window`.
    let [Expression::NumberLiteral(popup_index), Expression::PropertyReference(parent_ref)] =
        arguments
    else {
        return Value::Void;
    };
    let MemberReference::Relative { parent_level, local_reference } = parent_ref else {
        return Value::Void;
    };
    // Resolve the declaring component through the full parent item reference,
    // matching `show_popup_window` so the popup id stored there is found again.
    let Some(owner) = try_walk_to(ctx, *parent_level, local_reference) else {
        return Value::Void;
    };
    let id = owner.popup_ids.get(*popup_index as usize).and_then(|slot| slot.take());
    if let Some(id) = id
        && let Some(root_inst) = owner.root.get().and_then(|w| w.upgrade())
        && let Some(adapter) = root_inst.window_adapter_or_default()
    {
        i_slint_core::window::WindowInner::from_pub(adapter.window()).close_popup(id);
    }
    Value::Void
}

/// `ShowDialog` and `ShowDialogModal`, with the arguments `(dialog_index, [modality,] owner)`.
pub(crate) fn show_dialog(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    let (dialog_index, modality, owner_ref) = match arguments {
        [Expression::NumberLiteral(i), Expression::PropertyReference(o)] => (*i, None, o),
        [Expression::NumberLiteral(i), m, Expression::PropertyReference(o)] => (*i, Some(m), o),
        _ => return Value::Void,
    };
    let MemberReference::Relative { parent_level, local_reference } = owner_ref else {
        return Value::Void;
    };
    let Some(owner) = try_walk_to(ctx, *parent_level, local_reference) else {
        return Value::Void;
    };
    let cu = owner.compilation_unit.clone();
    let Some(dialog) =
        cu.sub_components[owner.sub_component_idx].sub_windows.get(dialog_index as usize)
    else {
        return Value::Void;
    };
    let Some(shown) = owner.shown_dialogs.get(dialog_index as usize) else { return Value::Void };
    let Some(parent_adapter) = owner
        .root
        .get()
        .and_then(|w| w.upgrade())
        .and_then(|root| root.window_adapter_or_default())
    else {
        return Value::Void;
    };
    let parent_window = i_slint_core::window::WindowInner::from_pub(parent_adapter.window());
    if shown.borrow().as_ref().is_some_and(|dialog| parent_window.is_dialog_shown(dialog)) {
        return Value::Void;
    }
    let modality: Option<i_slint_core::items::WindowModality> =
        modality.map(|m| eval_expression(ctx, m).try_into().unwrap_or_default());

    let dialog_vrc = new_popup_for(&owner, &dialog.item_tree);
    if let Some(dialog_adapter) =
        parent_window.create_child_window_adapter(i_slint_core::window::WindowKind::Dialog)
    {
        let _ = dialog_vrc.window_adapter.set(dialog_adapter.clone());
        crate::instance::init_items_and_bindings(&dialog_vrc);
        let dialog_window = i_slint_core::window::WindowInner::from_pub(dialog_adapter.window());
        // The window only keeps a weak reference until it's shown.
        dialog_window.set_component(&VRc::into_dyn(dialog_vrc.clone()));
        crate::instance::finalize_instance(&dialog_vrc);
        *shown.borrow_mut() =
            Some(i_slint_core::window::ShownDialog::Window(Rc::downgrade(&dialog_adapter)));
        let mut options =
            i_slint_core::api::WindowOptions::default().with_parent(parent_adapter.window());
        if let Some(modality) = modality {
            options = options.with_modality(modality);
        }
        // While shown, the window keeps the dialog instance alive.
        let _ = dialog_adapter.window().show_with_options(options);
    } else {
        let Some((owner_instance, owner_item)) = resolve_item_rc_from_ref(ctx, owner_ref) else {
            return Value::Void;
        };
        let owner_item =
            i_slint_core::items::ItemRc::new(VRc::into_dyn(owner_instance), owner_item as u32);
        crate::instance::init_items_and_bindings(&dialog_vrc);
        let id =
            parent_window.show_dialog_in_window(&VRc::into_dyn(dialog_vrc.clone()), &owner_item);
        *shown.borrow_mut() = Some(i_slint_core::window::ShownDialog::InWindow(id));
        crate::instance::finalize_instance(&dialog_vrc);
    }
    Value::Void
}

/// `HideDialog`, with the arguments `(dialog_index, owner)`.
pub(crate) fn hide_dialog(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    let [Expression::NumberLiteral(dialog_index), Expression::PropertyReference(owner_ref)] =
        arguments
    else {
        return Value::Void;
    };
    let MemberReference::Relative { parent_level, local_reference } = owner_ref else {
        return Value::Void;
    };
    let Some(owner) = try_walk_to(ctx, *parent_level, local_reference) else {
        return Value::Void;
    };
    let dialog = owner.shown_dialogs.get(*dialog_index as usize).and_then(|d| d.take());
    if let Some(dialog) = dialog
        && let Some(adapter) =
            owner.root.get().and_then(|w| w.upgrade()).and_then(|r| r.window_adapter_or_default())
    {
        // Releases the dialog instance, which its window kept alive.
        i_slint_core::window::WindowInner::from_pub(adapter.window()).hide_dialog(dialog);
    }
    Value::Void
}

pub(crate) fn setup_menubar(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    let [
        Expression::PropertyReference(entries_ref),
        Expression::PropertyReference(sub_menu_ref),
        Expression::PropertyReference(activated_ref),
        Expression::NumberLiteral(tree_index),
        Expression::BoolLiteral(no_native),
        condition,
        visible,
        ..,
    ] = arguments
    else {
        return Value::Void;
    };
    let (tree_index, no_native) = (*tree_index as usize, *no_native);

    let current = match ctx.current.as_ref() {
        Some(c) => c.clone(),
        None => return Value::Void,
    };
    let cu = current.compilation_unit.clone();
    let sc = &cu.sub_components[current.sub_component_idx];
    let Some(menu_tree) = sc.menu_item_trees.get(tree_index) else {
        return Value::Void;
    };

    let menu_vrc = new_popup_for(&current, menu_tree);
    crate::instance::finalize_instance(&menu_vrc);

    let menu_dyn = VRc::into_dyn(menu_vrc);
    let menu_item_tree =
        VRc::new(i_slint_core::menus::MenuFromItemTree::new_with_condition_and_visible(
            menu_dyn,
            bool_binding(&current, condition),
            bool_binding(&current, visible),
        ));

    let Some(adapter) = find_window_adapter(ctx) else { return Value::Void };
    let window_inner = i_slint_core::window::WindowInner::from_pub(adapter.window());
    let menubar = VRc::into_dyn(VRc::clone(&menu_item_tree));
    window_inner.setup_menubar_shortcuts(VRc::clone(&menubar));

    // Keep the menubar alive on the owning sub-component: the native menu bar only holds a weak
    // reference to it.
    *current.menubar.borrow_mut() = Some(VRc::clone(&menubar));

    if !no_native && window_inner.supports_native_menu_bar() {
        window_inner.setup_menubar(menubar);
        return Value::Void;
    }

    // Wire up entries/sub_menu/activated for the fallback menu bar widget.
    wire_menu_from_item_tree(ctx, entries_ref, sub_menu_ref, activated_ref, menu_item_tree);

    Value::Void
}

pub(crate) fn setup_system_tray_icon(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    // Expected args (from `lower_menus`):
    //   0: PropertyReference to the native `SystemTrayIcon` item
    //   1: NumberLiteral(tree_index) into the owning sub-component's menu_item_trees
    //   2 (optional): condition expression from `if cond : Menu { ... }`
    let [
        Expression::PropertyReference(system_tray_ref),
        Expression::NumberLiteral(tree_index),
        rest @ ..,
    ] = arguments
    else {
        return Value::Void;
    };

    let current = match ctx.current.as_ref() {
        Some(c) => c.clone(),
        None => return Value::Void,
    };
    let cu = current.compilation_unit.clone();
    let sc = &cu.sub_components[current.sub_component_idx];
    let Some(menu_tree) = sc.menu_item_trees.get(*tree_index as usize) else {
        return Value::Void;
    };

    let menu_vrc = new_popup_for(&current, menu_tree);
    crate::instance::finalize_instance(&menu_vrc);

    // `if cond : Menu { ... }` lowers the condition into a closure that
    // gates the menu's shadow tree.
    let condition: Box<dyn Fn() -> bool> = match rest.first() {
        Some(expr) => Box::new(bool_binding(&current, expr)),
        None => Box::new(|| true),
    };
    let menu_item_tree =
        VRc::new(i_slint_core::menus::MenuFromItemTree::new_with_condition_and_visible(
            VRc::into_dyn(menu_vrc),
            condition,
            || true,
        ));

    let Some((parent_inst, flat_idx)) = resolve_item_rc_from_ref(ctx, system_tray_ref) else {
        return Value::Void;
    };
    let item_rc = i_slint_core::items::ItemRc::new(VRc::into_dyn(parent_inst), flat_idx as u32);
    if let Some(tray) = item_rc.downcast::<i_slint_core::items::SystemTrayIcon>() {
        tray.as_pin_ref().set_menu(&item_rc, VRc::into_dyn(menu_item_tree));
    }
    Value::Void
}

/// Gives the popup its own window adapter when the backend can create one.
/// `WindowInner::show_popup` then shows it as a native top-level popup
/// instead of a child window rendered into the parent surface.
fn set_own_window_adapter(
    popup_vrc: &vtable::VRc<i_slint_core::item_tree::ItemTreeVTable, crate::instance::Instance>,
    parent: &i_slint_core::window::WindowAdapterRc,
    kind: i_slint_core::window::WindowKind,
) {
    if let Some(child_adapter) = i_slint_core::window::WindowInner::from_pub(parent.window())
        .create_child_window_adapter(kind)
    {
        let _ = popup_vrc.window_adapter.set(child_adapter);
    }
}

pub(crate) fn show_popup_menu(ctx: &mut EvalContext, arguments: &[Expression]) -> Value {
    let [Expression::PropertyReference(context_menu_ref), entries_expr, position_expr] = arguments
    else {
        return Value::Void;
    };

    let position: i_slint_core::api::LogicalPosition =
        eval_expression(ctx, position_expr).try_into().unwrap_or_default();

    let Some((parent_inst, context_flat_idx)) = resolve_item_rc_from_ref(ctx, context_menu_ref)
    else {
        return Value::Void;
    };
    let context_item_rc = i_slint_core::items::ItemRc::new(
        VRc::into_dyn(parent_inst.clone()),
        context_flat_idx as u32,
    );
    let context_menu_item_weak = context_item_rc.downgrade();
    // A sub-menu belongs to the window of its parent menu.
    let Some(adapter) = context_item_rc.window_adapter().or_else(|| find_window_adapter(ctx))
    else {
        return Value::Void;
    };

    let cu = ctx.current.as_ref().map(|c| c.compilation_unit.clone()).unwrap();
    let Some(popup_menu) = cu.popup_menu.as_ref() else {
        return Value::Void;
    };

    let current = ctx.current.as_ref().unwrap();
    let popup_vrc = new_popup_for(current, &popup_menu.item_tree);
    set_own_window_adapter(&popup_vrc, &adapter, i_slint_core::window::WindowKind::Menu);
    // Install bindings now but defer `init_code` until after `show_popup`,
    // so `forward-focus` calls reach a popup the window adapter already
    // considers active.
    crate::instance::init_items_and_bindings(&popup_vrc);

    // Wire entries/sub_menu/activated on the popup. Two flavors:
    //
    //   - `ShowPopupMenu` (regular `ContextMenuArea`): the entries come
    //     from a `MenuItem` tree we walk via `MenuFromItemTree`.
    //   - `ShowPopupMenuInternal` (`ContextMenuInternal`): the entries
    //     come from an array property on the user's `ContextMenu` item,
    //     and `sub_menu` / `activated` forward back to the user's
    //     callbacks rather than a shadow tree.
    let popup_ctx = crate::eval::EvalContext::new(popup_vrc.root_sub_component.clone());

    if let Expression::NumberLiteral(tree_index) = entries_expr {
        let sc = &cu.sub_components[current.sub_component_idx];
        let Some(menu_tree) = sc.menu_item_trees.get(*tree_index as usize) else {
            return Value::Void;
        };
        let menu_vrc = Instance::new_popup(
            cu.clone(),
            menu_tree,
            Rc::downgrade(&Pin::into_inner(current.clone())),
            popup_vrc.globals.clone(),
        );
        crate::instance::finalize_instance(&menu_vrc);
        let menu_item_tree =
            VRc::new(i_slint_core::menus::MenuFromItemTree::new(VRc::into_dyn(menu_vrc)));

        // Prefer the platform's native context menu; fall back to the
        // Slint-rendered popup below when the backend doesn't provide one.
        if i_slint_core::window::WindowInner::from_pub(adapter.window()).show_native_popup_menu(
            VRc::into_dyn(VRc::clone(&menu_item_tree)),
            position,
            &context_item_rc,
        ) {
            return Value::Void;
        }

        wire_menu_from_item_tree(
            &popup_ctx,
            &popup_menu.entries,
            &popup_menu.sub_menu,
            &popup_menu.activated,
            menu_item_tree,
        );
    } else {
        // ShowPopupMenuInternal: entries are an array property of the
        // `ContextMenuInternal` item; sub_menu/activated forward to the
        // user-defined callbacks on the same item.
        let entries_value = eval_expression(ctx, entries_expr);
        wire_popup_menu_prop(&popup_ctx, &popup_menu.entries, move || entries_value.clone());

        if let MemberReference::Relative { parent_level, local_reference } = context_menu_ref {
            let Some(sub_menu_owner) = try_walk_to(ctx, *parent_level, local_reference) else {
                return Value::Void;
            };
            let LocalMemberIndex::Native { item_index, .. } = &local_reference.reference else {
                return Value::Void;
            };
            let item_index_for_sub = *item_index;
            let sub_menu_owner_weak = Rc::downgrade(&Pin::into_inner(sub_menu_owner.clone()));
            wire_popup_menu_cb(&popup_ctx, &popup_menu.sub_menu, move |args| {
                let Some(owner) = sub_menu_owner_weak.upgrade() else { return Value::Void };
                let item = Pin::as_ref(&owner.items[item_index_for_sub]);
                let entry: i_slint_core::items::MenuEntry =
                    args.first().cloned().unwrap_or_default().try_into().unwrap_or_default();
                let raw = item.as_item_ref();
                use i_slint_core::items::ContextMenu;
                let Some(cm) = vtable::VRef::downcast_pin::<ContextMenu>(raw) else {
                    return Value::Void;
                };
                let mut out = i_slint_core::SharedVector::default();
                cm.sub_menu.call(&(entry,)).iter().for_each(|e| out.push(e));
                Value::Model(i_slint_core::model::ModelRc::new(
                    i_slint_core::model::VecModel::from(
                        out.into_iter().map(Value::from).collect::<Vec<_>>(),
                    ),
                ))
            });

            let activated_owner_weak = Rc::downgrade(&Pin::into_inner(sub_menu_owner.clone()));
            let item_index_for_activated = *item_index;
            wire_popup_menu_cb(&popup_ctx, &popup_menu.activated, move |args| {
                let Some(owner) = activated_owner_weak.upgrade() else { return Value::Void };
                let item = Pin::as_ref(&owner.items[item_index_for_activated]);
                let entry: i_slint_core::items::MenuEntry =
                    args.first().cloned().unwrap_or_default().try_into().unwrap_or_default();
                let raw = item.as_item_ref();
                use i_slint_core::items::ContextMenu;
                let Some(cm) = vtable::VRef::downcast_pin::<ContextMenu>(raw) else {
                    return Value::Void;
                };
                cm.activated.call(&(entry,));
                Value::Void
            });
        }
    }

    // Wire the popup menu's `close` callback so a menu item that calls
    // `root.close()` dismisses the popup. The shared `Cell` bridges the
    // popup id (only known after `show_popup`) into the close handler
    // installed before the show.
    let popup_id_cell: Rc<Cell<Option<core::num::NonZeroU32>>> = Rc::new(Cell::new(None));
    let id_cell_for_close = popup_id_cell.clone();
    let adapter_for_close = adapter.clone();
    wire_popup_menu_cb(&popup_ctx, &popup_menu.close, move |_args| {
        if let Some(id) = id_cell_for_close.take() {
            i_slint_core::window::WindowInner::from_pub(adapter_for_close.window()).close_popup(id);
        }
        Value::Void
    });

    let popup_dyn = VRc::into_dyn(popup_vrc.clone());
    let window_inner = i_slint_core::window::WindowInner::from_pub(adapter.window());
    let popup_id = window_inner.show_popup(
        &popup_dyn,
        Box::new(move || position),
        i_slint_core::items::PopupClosePolicy::CloseOnClickOutside,
        &context_item_rc,
        i_slint_core::window::WindowKind::Menu,
        Box::new(|_| {}),
    );
    popup_id_cell.set(Some(popup_id));
    // Store the popup id on the native `ContextMenu` item, so its
    // `is-open()` and `close()` member functions see this popup as the
    // active one.
    if let Some(item_rc) = context_menu_item_weak.upgrade()
        && let Some(cm) = item_rc.downcast::<i_slint_core::items::ContextMenu>()
    {
        cm.as_pin_ref().popup_id.set(Some(popup_id));
    }

    // `init_code` runs now that the popup is registered, so `forward-focus`
    // calls can target items in the popup.
    crate::instance::finalize_instance(&popup_vrc);

    Value::Void
}

/// Build a popup / menu `Instance` owned by `owner`, sharing the root
/// instance's global storage (or fresh storage when the owner is already
/// detached from a root).
fn new_popup_for(
    owner: &Pin<Rc<SubComponentInstance>>,
    item_tree: &i_slint_compiler::llr::ItemTree,
) -> VRc<ItemTreeVTable, Instance> {
    let cu = owner.compilation_unit.clone();
    let parent_weak = Rc::downgrade(&Pin::into_inner(owner.clone()));
    let globals =
        owner.root.get().and_then(|w| w.upgrade()).map(|inst| inst.globals.clone()).unwrap_or_else(
            || {
                let context = SlintContext::current()
                    .expect("a component exists, so there is a current context");
                Rc::new(crate::globals::GlobalStorage::new(&cu, context, Default::default()))
            },
        );
    Instance::new_popup(cu, item_tree, parent_weak, globals)
}

/// A closure that evaluates `expr` in `owner`'s scope on each call;
/// `false` once the owner is gone.
fn bool_binding(
    owner: &Pin<Rc<SubComponentInstance>>,
    expr: &Expression,
) -> impl Fn() -> bool + 'static {
    let expr = expr.clone();
    let weak = Rc::downgrade(&Pin::into_inner(owner.clone()));
    move || {
        let Some(owner) = weak.upgrade() else { return false };
        let mut ctx = EvalContext::new(Pin::new(owner));
        matches!(eval_expression(&mut ctx, &expr), Value::Bool(true))
    }
}

/// Wire the `entries` property and the `sub-menu` / `activated` callbacks
/// to a `MenuFromItemTree`. Shared by the menu bar fallback widget and the
/// Slint-rendered context menu popup.
fn wire_menu_from_item_tree(
    ctx: &EvalContext,
    entries: &MemberReference,
    sub_menu: &MemberReference,
    activated: &MemberReference,
    menu_item_tree: VRc<i_slint_core::menus::MenuVTable, i_slint_core::menus::MenuFromItemTree>,
) {
    fn entries_model(
        mt: &i_slint_core::menus::MenuFromItemTree,
        parent: Option<&i_slint_core::items::MenuEntry>,
    ) -> Value {
        let mut entries = i_slint_core::SharedVector::default();
        i_slint_core::menus::Menu::sub_menu(mt, parent, &mut entries);
        Value::Model(i_slint_core::model::ModelRc::new(i_slint_core::model::VecModel::from(
            entries.into_iter().map(Value::from).collect::<Vec<_>>(),
        )))
    }
    let mt = VRc::clone(&menu_item_tree);
    wire_popup_menu_prop(ctx, entries, move || entries_model(&mt, None));
    let mt = VRc::clone(&menu_item_tree);
    wire_popup_menu_cb(ctx, sub_menu, move |args| {
        let entry = args.first().cloned().unwrap_or_default().try_into().unwrap_or_default();
        entries_model(&mt, Some(&entry))
    });
    wire_popup_menu_cb(ctx, activated, move |args| {
        let entry = args.first().cloned().unwrap_or_default().try_into().unwrap_or_default();
        i_slint_core::menus::Menu::activate(&*menu_item_tree, &entry);
        Value::Void
    });
}

fn wire_popup_menu_prop(
    ctx: &EvalContext,
    mr: &MemberReference,
    binding: impl Fn() -> Value + 'static,
) {
    if let MemberReference::Relative { parent_level, local_reference } = mr
        && let Some(owner) = try_walk_to(ctx, *parent_level, local_reference)
        && let LocalMemberIndex::Property(idx) = &local_reference.reference
    {
        Pin::as_ref(&owner.properties[*idx]).set_binding(binding);
    }
}

fn wire_popup_menu_cb(
    ctx: &EvalContext,
    mr: &MemberReference,
    handler: impl Fn(&[Value]) -> Value + 'static,
) {
    if let MemberReference::Relative { parent_level, local_reference } = mr
        && let Some(owner) = try_walk_to(ctx, *parent_level, local_reference)
        && let LocalMemberIndex::Callback(idx) = &local_reference.reference
    {
        Pin::as_ref(&owner.callbacks[*idx]).set_handler(handler);
    }
}
