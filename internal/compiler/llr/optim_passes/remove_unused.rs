// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::builtin_functions::BuiltinFunction;
use crate::embedded_resources::EmbeddedResourcesIdx;
use crate::expression_types::ImageReference;
use crate::llr::*;
use typed_index_collections::TiVec;

struct Mapping {
    prop_mapping: TiVec<PropertyIdx, Option<PropertyIdx>>,
    callback_mapping: TiVec<CallbackIdx, Option<CallbackIdx>>,
    function_mapping: TiVec<FunctionIdx, Option<FunctionIdx>>,
}

impl Mapping {
    fn keep(&self, member: &LocalMemberIndex) -> bool {
        match member {
            LocalMemberIndex::Property(p) => self.prop_mapping[*p].is_some(),
            LocalMemberIndex::Callback(c) => self.callback_mapping[*c].is_some(),
            LocalMemberIndex::Function(f) => self.function_mapping[*f].is_some(),
            LocalMemberIndex::Native { .. }
            | LocalMemberIndex::Timer(_)
            | LocalMemberIndex::Repeater(_) => true,
        }
    }
}

type ScMappings = TiVec<SubComponentIdx, Mapping>;
type GlobMappings = TiVec<GlobalIdx, Mapping>;

pub fn remove_unused(root: &mut CompilationUnit) {
    struct RemoveUnusedMappings {
        sc_mappings: ScMappings,
        glob_mappings: GlobMappings,
        resource_mapping: TiVec<EmbeddedResourcesIdx, Option<EmbeddedResourcesIdx>>,
    }
    let sc_mappings: ScMappings = root
        .sub_components
        .iter_mut()
        .map(|sc| create_mapping(&mut sc.properties, &mut sc.callbacks, &mut sc.functions))
        .collect();
    let glob_mappings: GlobMappings = root
        .globals
        .iter_mut()
        .map(|g| {
            clean_vec(&mut g.const_properties, &g.properties);
            clean_vec(&mut g.prop_analysis, &g.properties);
            create_mapping(&mut g.properties, &mut g.callbacks, &mut g.functions)
        })
        .collect();

    let state = visitor::VisitorState::new(root);

    for (idx, sc) in root.sub_components.iter_mut_enumerated() {
        let keep = |refer: &MemberReference| match refer {
            MemberReference::Repeated { sub_component, local_reference, .. } => {
                let idx = state
                    .follow_sub_components(*sub_component, &local_reference.sub_component_path);
                sc_mappings[idx].keep(&local_reference.reference)
            }
            MemberReference::Relative { parent_level, local_reference } => {
                assert_eq!(*parent_level, 0);
                let idx = state.follow_sub_components(idx, &local_reference.sub_component_path);
                sc_mappings[idx].keep(&local_reference.reference)
            }
            MemberReference::Global { global_index, member } => {
                glob_mappings[*global_index].keep(member)
            }
        };

        let mut property_init_mapping = Vec::new();
        let mut i = 0;
        sc.property_init.retain(|(x, v)| {
            if keep(x) && v.use_count.get() > 0 {
                property_init_mapping.push(Some(i));
                i += 1;
                true
            } else {
                property_init_mapping.push(None);
                false
            }
        });
        sc.change_callbacks.retain(|(x, _)| keep(x));
        sc.const_properties.retain(|x| {
            let idx = state.follow_sub_components(idx, &x.sub_component_path);
            sc_mappings[idx].keep(&x.reference)
        });
        sc.prop_analysis.retain(|x, v| {
            v.property_init = v.property_init.and_then(|x| property_init_mapping[x]);
            keep(x)
        });
        sc.animations.retain(|x, _| keep(&x.clone().into()));
        for props in sc.testable_properties.values_mut() {
            props.retain(|p| keep(&p.prop));
        }
        sc.testable_properties.retain(|_, v| !v.is_empty());
    }
    for (idx, g) in root.globals.iter_mut_enumerated() {
        g.init_values.retain(|x, _| glob_mappings[idx].keep(x));
    }

    let resource_mapping = if root.embedded_file_resources.is_empty() {
        TiVec::new()
    } else {
        struct CollectUsedResources(TiVec<EmbeddedResourcesIdx, bool>);
        impl visitor::Visitor for CollectUsedResources {
            fn visit_embedded_resource_idx(&mut self, id: &mut EmbeddedResourcesIdx) {
                self.0[*id] = true;
            }
        }
        let mut collector =
            CollectUsedResources(TiVec::from(vec![false; root.embedded_file_resources.len()]));
        visitor::visit_compilation_unit(root, &state, &mut collector);
        let mut idx = 0;
        create_vec_mapping(&mut root.embedded_file_resources, |_| {
            let used = collector.0[EmbeddedResourcesIdx(idx)];
            idx += 1;
            used
        })
    };

    let mappings = RemoveUnusedMappings { sc_mappings, glob_mappings, resource_mapping };

    macro_rules! remap_index {
        ($method:ident, $idx:ty, $field:ident) => {
            fn $method(
                &mut self,
                p: &mut $idx,
                scope: &EvaluationScope,
                _state: &visitor::VisitorState,
            ) {
                *p = match scope {
                    EvaluationScope::SubComponent(sub_component_idx, _) => {
                        self.sc_mappings[*sub_component_idx].$field[*p]
                    }
                    EvaluationScope::Global(global_idx) => {
                        self.glob_mappings[*global_idx].$field[*p]
                    }
                    EvaluationScope::Const => {
                        panic!("member reference in a constant expression")
                    }
                }
                .unwrap();
            }
        };
    }
    impl visitor::Visitor for &RemoveUnusedMappings {
        // All three remap an index through the mapping of the enclosing scope. If one of the
        // unwraps fails, count_property_use() forgot to visit something, so a member that is
        // still referenced was removed.
        remap_index!(visit_property_idx, PropertyIdx, prop_mapping);
        remap_index!(visit_callback_idx, CallbackIdx, callback_mapping);
        remap_index!(visit_function_idx, FunctionIdx, function_mapping);

        fn visit_embedded_resource_idx(&mut self, id: &mut EmbeddedResourcesIdx) {
            *id = self.resource_mapping[*id].unwrap();
        }
    }
    let mut visitor = &mappings;
    visitor::visit_compilation_unit(root, &state, &mut visitor);
}

fn create_mapping(
    properties: &mut TiVec<PropertyIdx, Property>,
    callbacks: &mut TiVec<CallbackIdx, Callback>,
    functions: &mut TiVec<FunctionIdx, Function>,
) -> Mapping {
    Mapping {
        prop_mapping: create_vec_mapping(properties, |p| p.use_count.get() > 0),
        callback_mapping: create_vec_mapping(callbacks, |c| c.use_count.get() > 0),
        function_mapping: create_vec_mapping(functions, |f| f.use_count.get() > 0),
    }
}

fn create_vec_mapping<Idx: From<usize>, T>(
    vec: &mut TiVec<Idx, T>,
    mut retain: impl FnMut(&T) -> bool,
) -> TiVec<Idx, Option<Idx>> {
    let mut map = TiVec::with_capacity(vec.len());
    let mut i = 0;
    vec.retain(|t| {
        if retain(t) {
            map.push(Some(Idx::from(i)));
            i += 1;
            true
        } else {
            map.push(None);
            false
        }
    });
    map
}

fn clean_vec<T>(vec: &mut TiVec<PropertyIdx, T>, properties: &TiVec<PropertyIdx, Property>) {
    let mut idx = 0;
    vec.retain(|_| {
        idx += 1;
        properties[PropertyIdx::from(idx - 1)].use_count.get() >= 1
    });
}

mod visitor {

    use super::*;

    pub trait Visitor {
        fn visit_property_idx(
            &mut self,
            _p: &mut PropertyIdx,
            _scope: &EvaluationScope,
            _state: &VisitorState,
        ) {
        }
        fn visit_function_idx(
            &mut self,
            _p: &mut FunctionIdx,
            _scope: &EvaluationScope,
            _state: &VisitorState,
        ) {
        }

        fn visit_callback_idx(
            &mut self,
            _p: &mut CallbackIdx,
            _scope: &EvaluationScope,
            _state: &VisitorState,
        ) {
        }

        fn visit_embedded_resource_idx(&mut self, _id: &mut EmbeddedResourcesIdx) {}
    }

    pub struct VisitorState {
        /// Copy of SubComponent::sub_components::ty
        sub_component_maps: TiVec<SubComponentIdx, TiVec<SubComponentInstanceIdx, SubComponentIdx>>,
        /// parent mapping
        parent_mapping: TiVec<SubComponentIdx, Option<SubComponentIdx>>,
    }

    impl VisitorState {
        pub fn new(cu: &CompilationUnit) -> Self {
            let mut parent_mapping = TiVec::new();
            parent_mapping.resize(cu.sub_components.len(), None);
            for (idx, sc) in cu.sub_components.iter_enumerated() {
                for r in &sc.repeated {
                    parent_mapping[r.sub_tree.root] = Some(idx);
                }
                for p in &sc.sub_windows {
                    parent_mapping[p.item_tree.root] = Some(idx);
                }
                for m in &sc.menu_item_trees {
                    parent_mapping[m.root] = Some(idx);
                }
            }
            Self {
                sub_component_maps: cu
                    .sub_components
                    .iter()
                    .map(|sc| sc.sub_components.iter().map(|x| x.ty).collect())
                    .collect(),
                parent_mapping,
            }
        }

        pub fn follow_sub_components(
            &self,
            mut sc: SubComponentIdx,
            sub_component_path: &[SubComponentInstanceIdx],
        ) -> SubComponentIdx {
            for i in sub_component_path {
                sc = self.sub_component_maps[sc][*i];
            }
            sc
        }
    }

    pub fn visit_compilation_unit(
        CompilationUnit {
            public_components,
            sub_components,
            used_sub_components: _,
            globals,
            popup_menu,
            has_debug_info: _,
            type_exports: _,
            translations: _,
            embedded_file_resources: _,
        }: &mut crate::llr::CompilationUnit,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        for c in public_components {
            visit_public_component(c, state, visitor);
        }
        for (idx, sc) in sub_components.iter_mut_enumerated() {
            visit_sub_component(idx, sc, state, visitor);
        }
        for (idx, g) in globals.iter_mut_enumerated() {
            visit_global(idx, g, state, visitor);
        }
        if let Some(p) = popup_menu {
            visit_popup_menu(p, state, visitor);
        }
    }

    pub fn visit_public_component(
        PublicComponent {
            public_properties,
            private_properties: _,
            item_tree,
            name: _,
            top_level_type: _,
        }: &mut PublicComponent,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        let scope = EvaluationScope::SubComponent(item_tree.root, None);
        for p in public_properties.values_mut() {
            visit_public_property(p, &scope, state, visitor);
        }
        visit_tree_node_z_properties(&mut item_tree.tree, &scope, state, visitor);
    }

    /// The z property paths are relative to the tree root, so `scope` must be the
    /// scope of the tree root sub-component.
    fn visit_tree_node_z_properties(
        node: &mut crate::llr::TreeNode,
        scope: &EvaluationScope,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        if let Some(z_props) = &mut node.z_sort_order_property {
            for z_source in z_props {
                if let crate::llr::ZSource::Expression(e) = z_source {
                    visit_expression(e.get_mut(), scope, state, visitor);
                }
            }
        }
        for child in &mut node.children {
            visit_tree_node_z_properties(child, scope, state, visitor);
        }
    }

    pub fn visit_sub_component(
        idx: SubComponentIdx,
        SubComponent {
            name: _,
            collection_source: _,
            properties: _,
            callbacks: _,
            functions,
            items: _,
            repeated,
            component_containers: _,
            sub_windows,
            menu_item_trees: _,
            timers,
            sub_components: _,
            property_init,
            change_callbacks,
            animations,
            two_way_bindings,
            const_properties,
            pre_init_code,
            init_code,
            geometries,
            layout_info_h,
            layout_info_v,
            child_of_layout: _,
            grid_layout_input_for_repeated,
            flexbox_layout_item_info_for_repeated,
            cross_axis_self_alignment_for_repeated,
            layout_order_for_repeated,
            layout_info_v_constrained_for_repeated,
            layout_info_v_at_cross_width_for_repeated,
            grid_row_child_cross_width,
            is_repeated_row: _,
            grid_layout_children,
            accessible_prop,
            element_infos: _,
            testable_properties,
            row_child_templates: _,
            prop_analysis,
            debug_info: _,
        }: &mut SubComponent,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        let scope = EvaluationScope::SubComponent(idx, None);
        for f in functions {
            visit_function(f, &scope, state, visitor);
        }
        for RepeatedElement {
            model,
            index_prop,
            data_prop,
            dynamic_z,
            sub_tree,
            index_in_tree: _,
            listview,
            container_item_index: _,
        } in repeated
        {
            visit_expression(model.get_mut(), &scope, state, visitor);
            let inner_scope = EvaluationScope::SubComponent(sub_tree.root, None);
            if let Some(index_prop) = index_prop {
                visitor.visit_property_idx(index_prop, &inner_scope, state);
            }
            if let Some(data_prop) = data_prop {
                visitor.visit_property_idx(data_prop, &inner_scope, state);
            }
            if let Some(dynamic_z) = dynamic_z {
                visit_member_reference(dynamic_z, &inner_scope, state, visitor);
            }

            visit_tree_node_z_properties(&mut sub_tree.tree, &inner_scope, state, visitor);

            if let Some(listview) = listview {
                visit_member_reference(&mut listview.content_y, &scope, state, visitor);
                if let Some(content_height) = &mut listview.content_height {
                    visit_member_reference(content_height, &scope, state, visitor);
                }
                if let Some(content_width) = &mut listview.content_width {
                    visit_member_reference(content_width, &scope, state, visitor);
                }
                visit_member_reference(&mut listview.listview_width, &scope, state, visitor);
                visit_member_reference(&mut listview.listview_height, &scope, state, visitor);

                visit_member_reference(&mut listview.prop_y, &inner_scope, state, visitor);
                visit_member_reference(&mut listview.prop_height, &inner_scope, state, visitor);
            }
        }

        for p in sub_windows {
            let sub_window_scope = EvaluationScope::SubComponent(p.item_tree.root, None);
            let SubWindowKind::Popup { position, .. } = &mut p.kind;
            visit_expression(position.get_mut(), &sub_window_scope, state, visitor);
            visit_tree_node_z_properties(&mut p.item_tree.tree, &sub_window_scope, state, visitor);
        }
        for t in timers {
            visit_expression(t.interval.get_mut(), &scope, state, visitor);
            visit_expression(t.triggered.get_mut(), &scope, state, visitor);
            visit_expression(t.running.get_mut(), &scope, state, visitor);
        }
        for (idx, init) in property_init {
            visit_member_reference(idx, &scope, state, visitor);
            visit_binding_expression(init, &scope, state, visitor);
        }
        for (idx, e) in change_callbacks {
            visit_member_reference(idx, &scope, state, visitor);
            visit_expression(e.get_mut(), &scope, state, visitor);
        }
        *animations = std::mem::take(animations)
            .into_iter()
            .map(|(mut k, mut v)| {
                visit_local_member_reference(&mut k, &scope, state, visitor);
                visit_expression(&mut v, &scope, state, visitor);
                (k, v)
            })
            .collect();

        for twb in two_way_bindings {
            visit_member_reference(&mut twb.prop1, &scope, state, visitor);
            visit_member_reference(&mut twb.prop2, &scope, state, visitor);
        }
        for c in const_properties {
            visit_local_member_reference(c, &scope, state, visitor);
        }
        for i in pre_init_code.iter_mut().chain(init_code) {
            visit_expression(i.get_mut(), &scope, state, visitor);
        }
        for g in geometries.iter_mut().flatten() {
            visit_expression(g.get_mut(), &scope, state, visitor);
        }
        visit_expression(layout_info_h.get_mut(), &scope, state, visitor);
        visit_expression(layout_info_v.get_mut(), &scope, state, visitor);
        if let Some(e) = grid_layout_input_for_repeated {
            visit_expression(e.get_mut(), &scope, state, visitor);
        }
        if let Some(e) = flexbox_layout_item_info_for_repeated {
            visit_expression(e.get_mut(), &scope, state, visitor);
        }
        if let Some((_, e)) = cross_axis_self_alignment_for_repeated {
            visit_expression(e.get_mut(), &scope, state, visitor);
        }
        if let Some((_, e)) = layout_order_for_repeated {
            visit_expression(e.get_mut(), &scope, state, visitor);
        }
        if let Some(e) = layout_info_v_constrained_for_repeated {
            visit_expression(e.get_mut(), &scope, state, visitor);
        }
        if let Some(e) = layout_info_v_at_cross_width_for_repeated {
            visit_expression(e.get_mut(), &scope, state, visitor);
        }
        if let Some(e) = grid_row_child_cross_width {
            visit_expression(e.get_mut(), &scope, state, visitor);
        }
        for child in grid_layout_children {
            visit_expression(child.layout_info_h.get_mut(), &scope, state, visitor);
            visit_expression(child.layout_info_v.get_mut(), &scope, state, visitor);
        }

        for a in accessible_prop.values_mut() {
            visit_expression(a.get_mut(), &scope, state, visitor);
        }

        for p in testable_properties.values_mut().flatten() {
            visit_member_reference(&mut p.prop, &scope, state, visitor);
        }

        *prop_analysis = std::mem::take(prop_analysis)
            .into_iter()
            .map(|(mut k, v)| {
                visit_member_reference(&mut k, &scope, state, visitor);
                (k, v)
            })
            .collect();
    }

    fn visit_global(
        global_idx: GlobalIdx,
        GlobalComponent {
            name: _,
            properties: _,
            callbacks: _,
            functions,
            init_values,
            change_callbacks,
            const_properties: _,
            public_properties,
            private_properties: _,
            exported: _,
            aliases: _,
            is_builtin: _,
            from_library: _,
            prop_analysis: _,
        }: &mut GlobalComponent,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        let scope = EvaluationScope::Global(global_idx);
        for f in functions {
            visit_function(f, &scope, state, visitor);
        }

        *init_values = std::mem::take(init_values)
            .into_iter()
            .map(|(mut k, mut v)| {
                visit_member_index(&mut k, &scope, state, visitor);
                visit_binding_expression(&mut v, &scope, state, visitor);
                (k, v)
            })
            .collect();

        *change_callbacks = std::mem::take(change_callbacks)
            .into_iter()
            .map(|(mut k, mut v)| {
                visitor.visit_property_idx(&mut k, &scope, state);
                visit_expression(v.get_mut(), &scope, state, visitor);
                (k, v)
            })
            .collect();

        for p in public_properties.values_mut() {
            visit_public_property(p, &scope, state, visitor);
        }
    }

    pub fn visit_popup_menu(
        PopupMenu { item_tree, sub_menu, activated, close, entries }: &mut PopupMenu,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        let scope = EvaluationScope::SubComponent(item_tree.root, None);
        visit_member_reference(sub_menu, &scope, state, visitor);
        visit_member_reference(activated, &scope, state, visitor);
        visit_member_reference(close, &scope, state, visitor);
        visit_member_reference(entries, &scope, state, visitor);
        visit_tree_node_z_properties(&mut item_tree.tree, &scope, state, visitor);
    }

    pub fn visit_public_property(
        PublicProperty { prop, .. }: &mut PublicProperty,
        scope: &EvaluationScope,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        visit_member_reference(prop, scope, state, visitor);
    }

    pub fn visit_function(
        Function { name: _, ret_ty: _, args: _, code, use_count: _ }: &mut Function,
        scope: &EvaluationScope,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        visit_expression(code.get_mut(), scope, state, visitor);
    }

    pub fn visit_expression(
        expr: &mut Expression,
        scope: &EvaluationScope,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        expr.visit_recursive_mut(&mut |expr| match expr {
            Expression::PropertyReference(p)
            | Expression::CallBackCall { callback: p, .. }
            | Expression::FunctionCall { function: p, .. }
            | Expression::PropertyAssignment { property: p, .. }
            | Expression::LayoutCacheAccess { layout_cache_prop: p, .. }
            | Expression::GridRepeaterCacheAccess { layout_cache_prop: p, .. } => {
                visit_member_reference(p, scope, state, visitor);
            }
            Expression::RepeaterPropertyReference {
                repeater, property, sub_component, ..
            } => {
                visit_member_reference(repeater, scope, state, visitor);
                visit_local_member_reference(
                    property,
                    &EvaluationScope::SubComponent(*sub_component, None),
                    state,
                    visitor,
                );
            }
            Expression::ImageReference {
                resource_ref:
                    ImageReference::EmbeddedData { resource_id, .. }
                    | ImageReference::EmbeddedTexture { resource_id },
                ..
            } => {
                visitor.visit_embedded_resource_idx(resource_id);
            }
            Expression::BuiltinFunctionCall {
                function:
                    BuiltinFunction::RegisterCustomFontByMemory
                    | BuiltinFunction::RegisterBitmapFont,
                arguments,
                ..
            } => {
                if let [Expression::NumberLiteral(resource_id)] = arguments.as_mut_slice() {
                    let mut idx = EmbeddedResourcesIdx(*resource_id as usize);
                    visitor.visit_embedded_resource_idx(&mut idx);
                    *resource_id = idx.0 as f64;
                }
            }
            _ => {}
        });
    }

    pub fn visit_binding_expression(
        BindingExpression { expression, animation, kind: _, use_count: _ }: &mut BindingExpression,
        scope: &EvaluationScope,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        visit_expression(expression.get_mut(), scope, state, visitor);
        match animation {
            Some(Animation::Static(anim) | Animation::Transition(anim)) => {
                visit_expression(anim, scope, state, visitor)
            }
            None => (),
        }
    }

    pub fn visit_member_reference(
        member: &mut MemberReference,
        scope: &EvaluationScope,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        match member {
            MemberReference::Repeated { sub_component, local_reference, .. } => {
                visit_local_member_reference(
                    local_reference,
                    &EvaluationScope::SubComponent(*sub_component, None),
                    state,
                    visitor,
                );
            }
            MemberReference::Relative { parent_level, local_reference } => {
                let &EvaluationScope::SubComponent(mut sc, _) = scope else { unreachable!() };
                for _ in 0..*parent_level {
                    sc = state.parent_mapping[sc].unwrap();
                }
                let scope = EvaluationScope::SubComponent(sc, None);
                visit_local_member_reference(local_reference, &scope, state, visitor);
            }
            MemberReference::Global { global_index, member } => {
                let scope = EvaluationScope::Global(*global_index);
                visit_member_index(member, &scope, state, visitor);
            }
        }
    }

    pub fn visit_local_member_reference(
        local_reference: &mut LocalMemberReference,
        scope: &EvaluationScope,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        let scope = match scope {
            EvaluationScope::SubComponent(sub_component_idx, _) => EvaluationScope::SubComponent(
                state
                    .follow_sub_components(*sub_component_idx, &local_reference.sub_component_path),
                None,
            ),
            scope => *scope,
        };
        visit_member_index(&mut local_reference.reference, &scope, state, visitor);
    }

    pub fn visit_member_index(
        member: &mut LocalMemberIndex,
        scope: &EvaluationScope,
        state: &VisitorState,
        visitor: &mut (impl Visitor + ?Sized),
    ) {
        match member {
            LocalMemberIndex::Property(p) => {
                visitor.visit_property_idx(p, scope, state);
            }
            LocalMemberIndex::Function(f) => {
                visitor.visit_function_idx(f, scope, state);
            }
            LocalMemberIndex::Callback(c) => {
                visitor.visit_callback_idx(c, scope, state);
            }
            LocalMemberIndex::Native { .. }
            | LocalMemberIndex::Timer(_)
            | LocalMemberIndex::Repeater(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    /// Compile `source`, lower it to the LLR (which runs the optimization passes
    /// including [`remove_unused`]), and return every declared property name
    /// across all sub-components. The names are prefixed by the element path, so
    /// callers match with `contains`.
    fn lowered_property_names(source: &str) -> std::collections::HashSet<String> {
        let unit = crate::llr::lower_test_source(source);
        unit.sub_components
            .iter()
            .flat_map(|sc| sc.properties.iter().map(|p| p.name.to_string()))
            .collect()
    }

    /// The property values below all depend on the `ext` input so they are not
    /// constant-folded away by the object-tree passes, and therefore actually
    /// exercise the LLR optimization passes.
    const SOURCE: &str = r#"
export component Foo inherits Window {
    in property <int> ext: 1;
    in property <int> ext2: 2;

    // KEPT: exposed in the public API.
    out property <int> kept_public: ext + 1;

    // REMOVED: read only from one other binding, so it is inlined into it and
    // the reader is itself unused.
    property <int> gone_inlined: ext * 2;
    property <int> gone_reader: gone_inlined + 3;

    // REMOVED: cheap enough to inline into each of its two (unused) readers.
    property <int> gone_shared: ext * 3;
    property <int> gone_shared_a: gone_shared + 1;
    property <int> gone_shared_b: gone_shared + 2;

    // KEPT: binding too expensive to inline, and read from two places.
    property <int> kept_expensive: ext * ext2 + ext2 * ext + ext * ext2;
    out property <int> exp_a: kept_expensive + 1;
    out property <int> exp_b: kept_expensive + 2;

    // REMOVED: only read from a timer's interval, which is inlined.
    property <duration> gone_timer: ext * 1ms;

    // REMOVED: read from a function that is called exactly once. The function is
    // inlined into its caller, and the property is then inlined and removed.
    property <int> gone_single_call: ext * 5;
    pure function called_once() -> int { gone_single_call }
    out property <int> single_reader: called_once();

    // REMOVED: read only from a function's body. The function itself is not
    // inlined (it is called from two places), but the property is inlined into
    // the body, so it becomes unused.
    property <int> gone_multi_call: ext * 6;
    pure function called_twice() -> int { gone_multi_call }
    out property <int> reader_a: called_twice();
    out property <int> reader_b: called_twice();

    // KEPT: has a change callback.
    property <int> kept_with_change_callback: ext * 7;
    changed kept_with_change_callback => {}

    // REMOVED: read only from a callback handler, which is inlined into like a
    // binding.
    property <int> gone_callback: ext * 8;
    callback do_it(int);
    do_it(v) => { debug(gone_callback + v); }

    Timer { interval: gone_timer; running: true; triggered => { do_it(1); } }
}
"#;

    #[test]
    fn unused_properties_are_removed_and_used_ones_kept() {
        let names = lowered_property_names(SOURCE);
        for gone in [
            "gone-inlined",
            "gone-reader",
            "gone-shared",
            "gone-timer",
            "gone-single-call",
            "gone-multi-call",
            "gone-callback",
        ] {
            assert!(
                !names.iter().any(|n| n.contains(gone)),
                "property {gone} should have been removed, got {names:?}"
            );
        }
        for kept in ["kept-public", "kept-expensive", "kept-with-change-callback"] {
            assert!(
                names.iter().any(|n| n.contains(kept)),
                "property {kept} should have been kept, got {names:?}"
            );
        }
    }

    fn lower_with_embedded_resources(
        source: &str,
        inline_all_elements: bool,
    ) -> crate::llr::CompilationUnit {
        let mut config =
            crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        config.embed_resources = crate::EmbedResourcesKind::EmbedAllResources;
        config.inline_all_elements = inline_all_elements;
        crate::llr::lower_test_source_with_config(source, config)
    }

    fn embedded_data_ids(unit: &crate::llr::CompilationUnit) -> Vec<usize> {
        let mut ids = Vec::new();
        unit.for_each_expression(&mut |e, _| {
            e.borrow().visit_recursive(&mut |expr| {
                if let crate::llr::Expression::ImageReference {
                    resource_ref:
                        crate::expression_types::ImageReference::EmbeddedData { resource_id, .. },
                    ..
                } = expr
                {
                    ids.push(resource_id.0);
                }
            });
        });
        ids
    }

    #[test]
    fn unused_embedded_resources_are_removed_and_remapped() {
        let cases = [
            // Object-tree constant propagation drops the false branch before lowering (#10728).
            (
                true,
                r#"
component GeneralSlider {
    property <bool> enable: true;
    in property <image> icon-unused: @image-url("data:image/svg+xml,<svg id='unused'/>");
    in property <image> icon-used: @image-url("data:image/svg+xml,<svg id='used'/>");
    Image { source: enable ? icon-used : icon-unused; }
}
export component InputEx inherits Window { GeneralSlider { } }
"#,
            ),
            // LLR inlining folds the single-call function and constant condition, then recounts.
            (
                false,
                r#"
export component InputEx inherits Window {
    pure function always-true() -> bool { true }
    property <image> icon-unused: @image-url("data:image/svg+xml,<svg id='unused'/>");
    property <image> icon-used: @image-url("data:image/svg+xml,<svg id='used'/>");
    Image { source: always-true() ? icon-used : icon-unused; }
}
"#,
            ),
            // Unused asset in a private global is removed while the used one is compacted.
            (
                true,
                r#"
global Icons {
    out property <image> unused: @image-url("data:image/svg+xml,<svg id='unused'/>");
    out property <image> used: @image-url("data:image/svg+xml,<svg id='used'/>");
}
export component InputEx inherits Window {
    Image { source: Icons.used; }
}
"#,
            ),
        ];

        for (inline_all_elements, source) in cases {
            let unit = lower_with_embedded_resources(source, inline_all_elements);
            assert_eq!(unit.embedded_file_resources.len(), 1, "{source}");
            let crate::embedded_resources::EmbeddedResourcesKind::DataUriPayload(bytes, _) = &unit
                .embedded_file_resources[crate::embedded_resources::EmbeddedResourcesIdx(0)]
            .kind
            else {
                panic!("expected DataUriPayload");
            };
            assert_eq!(bytes, b"<svg id='used'/>");
            assert_eq!(embedded_data_ids(&unit), vec![0]);
        }
    }

    #[test]
    fn embedded_font_resource_index_is_remapped() {
        let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut config =
            crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        config.embed_resources = crate::EmbedResourcesKind::EmbedAllResources;
        config.library_paths = std::collections::HashMap::from([(
            "fonts".into(),
            manifest_dir.join("../common/sharedfontique"),
        )]);
        let source = r#"
import "@fonts/Inter-VariableFont.ttf";
component Holder {
    property <bool> enable: false;
    in property <image> icon-unused: @image-url("data:image/svg+xml,<svg id='unused'/>");
    Image { source: enable ? icon-unused : @image-url(""); }
}
export component App inherits Window { Holder { } }
"#;
        let unit = crate::llr::lower_test_source_with_config(source, config);
        assert_eq!(unit.embedded_file_resources.len(), 1);
        assert!(matches!(
            unit.embedded_file_resources[crate::embedded_resources::EmbeddedResourcesIdx(0)].kind,
            crate::embedded_resources::EmbeddedResourcesKind::FileData
        ));

        let mut font_ids = Vec::new();
        unit.for_each_expression(&mut |e, _| {
            e.borrow().visit_recursive(&mut |expr| {
                if let crate::llr::Expression::BuiltinFunctionCall {
                    function: crate::builtin_functions::BuiltinFunction::RegisterCustomFontByMemory,
                    arguments,
                    ..
                } = expr
                    && let [crate::llr::Expression::NumberLiteral(id)] = arguments.as_slice()
                {
                    font_ids.push(*id as usize);
                }
            });
        });
        assert_eq!(font_ids, vec![0]);
    }
}
