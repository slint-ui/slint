// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore unfetched

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use i_slint_backend_testing::systest::proto::{self, Handle};
use slint::{Model, ModelNotify, ModelTracker, SharedString};

use crate::preview::ui::{DebuggerElementExpansion, DebuggerElementRow};

/// Identifies an element across reloads, which give every element a new handle.
/// Each step from a window root is the element's type and qualified id,
/// and how many siblings before it have the same ones.
type ElementPath = Vec<PathStep>;
type PathStep = (SharedString, usize);

struct Node {
    parent: Option<Handle>,
    /// The type and qualified id.
    key: SharedString,
    /// `None` until the node is numbered among its siblings.
    step: Option<PathStep>,
    type_name: SharedString,
    id: SharedString,
    has_children: bool,
    expanded: bool,
    /// `None` until the children are fetched.
    children: Option<Vec<Handle>>,
    /// Whether the fetched children are only some of them.
    truncated: bool,
}

impl Node {
    fn expansion(&self) -> DebuggerElementExpansion {
        if !self.has_children {
            DebuggerElementExpansion::Leaf
        } else if self.expanded {
            DebuggerElementExpansion::Expanded
        } else if self.children.is_some() {
            DebuggerElementExpansion::Collapsed
        } else {
            DebuggerElementExpansion::Unfetched
        }
    }
}

#[derive(Clone, Copy)]
struct Row {
    handle: Handle,
    depth: i32,
}

#[derive(Default)]
struct State {
    nodes: HashMap<Handle, Node>,
    roots: Vec<Handle>,
    /// The visible elements, in display order.
    rows: Vec<Row>,
    selected: Option<Handle>,
    /// The elements the user expanded, which expand again when they reappear.
    expanded_paths: HashSet<ElementPath>,
    /// The selected element, which is selected again when it reappears.
    selected_path: Option<ElementPath>,
    /// Whether removed elements keep their paths, at any depth,
    /// until the reload replaces the roots.
    reloading: bool,
}

/// What the inspector has to do after a change of the tree.
#[derive(Default)]
pub struct Changed {
    /// The elements whose fetched children are forgotten.
    pub forgotten: Vec<Handle>,
    /// The elements to expand again, whose children have to be fetched.
    pub to_fetch: Vec<Handle>,
}

/// The element tree of the preview, as a model of its visible rows in display order.
/// Every change reports the rows it adds, removes, or changes, so the view keeps the other rows.
#[derive(Default)]
pub struct ElementTree {
    state: RefCell<State>,
    notify: ModelNotify,
}

impl ElementTree {
    pub fn handle_at(&self, row: usize) -> Option<Handle> {
        self.state.borrow().rows.get(row).map(|row| row.handle)
    }

    pub fn contains(&self, handle: Handle) -> bool {
        self.state.borrow().nodes.contains_key(&handle)
    }

    pub fn expansion(&self, handle: Handle) -> Option<DebuggerElementExpansion> {
        Some(self.state.borrow().nodes.get(&handle)?.expansion())
    }

    /// The elements `handle` is listed under, from its root down to its parent.
    pub fn ancestors(&self, handle: Handle) -> Option<Vec<Handle>> {
        let state = self.state.borrow();
        let mut ancestors = Vec::new();
        let mut current = state.nodes.get(&handle)?.parent;
        while let Some(parent) = current {
            ancestors.push(parent);
            current = state.nodes.get(&parent)?.parent;
        }
        ancestors.reverse();
        Some(ancestors)
    }

    /// The row that shows `handle`, if it's visible.
    pub fn row_of(&self, handle: Handle) -> Option<usize> {
        self.state.borrow().row_of(handle)
    }

    pub fn selected(&self) -> Option<Handle> {
        self.state.borrow().selected
    }

    /// The type and unqualified id of `handle`.
    pub fn type_name_and_id(&self, handle: Handle) -> Option<(SharedString, SharedString)> {
        let state = self.state.borrow();
        let node = state.nodes.get(&handle)?;
        Some((node.type_name.clone(), node.id.clone()))
    }

    pub fn select(&self, handle: Handle) {
        let old = {
            let mut state = self.state.borrow_mut();
            state.selected_path = state.path(handle);
            state.selected.replace(handle)
        };
        if old != Some(handle) {
            for handle in old.into_iter().chain([handle]) {
                self.row_changed(handle);
            }
        }
    }

    /// Shows the children of `handle`, and expands it again when it reappears after a reload.
    /// Returns whether its children have to be fetched first.
    pub fn expand(&self, handle: Handle) -> bool {
        let children = {
            let mut state = self.state.borrow_mut();
            let Some(path) = state.path(handle) else { return false };
            state.expanded_paths.insert(path);
            let node = state.nodes.get_mut(&handle).unwrap();
            if node.expanded {
                return false;
            }
            let Some(children) = node.children.clone() else { return node.has_children };
            node.expanded = true;
            children
        };
        self.row_changed(handle);
        self.insert_children_rows(Some(handle), None, &children);
        false
    }

    /// Hides the children of `handle`, and keeps them for the next `expand`,
    /// except truncated ones, which have to be fetched again.
    /// Returns the elements whose fetched children are forgotten.
    pub fn collapse(&self, handle: Handle) -> Vec<Handle> {
        {
            let mut state = self.state.borrow_mut();
            if let Some(path) = state.path(handle) {
                state.expanded_paths.remove(&path);
            }
        }
        self.hide_children(handle);
        let mut truncated = Vec::new();
        self.state.borrow().truncated_in(handle, &mut truncated);
        let mut forgotten = Vec::new();
        for truncated in truncated {
            self.forget_children(truncated, &mut forgotten);
        }
        self.row_changed(handle);
        forgotten
    }

    /// Collapses `handle` and forgets its children, which have to be fetched again.
    pub fn collapse_and_forget_children(&self, handle: Handle) -> Vec<Handle> {
        let mut forgotten = Vec::new();
        self.forget_children(handle, &mut forgotten);
        self.row_changed(handle);
        forgotten
    }

    /// Keeps the paths of removed elements until the reload replaces the roots,
    /// since a reload replaces every element.
    pub fn start_reload(&self) {
        self.state.borrow_mut().reloading = true;
    }

    /// Replaces the children of `parent`, or the roots if it's `None`, and expands `parent`.
    /// `truncated` marks the children of `parent` as only some of them.
    pub fn set_children(
        &self,
        parent: Option<Handle>,
        children: Vec<proto::ElementChild>,
        truncated: bool,
    ) -> Changed {
        let mut forgotten = Vec::new();
        if parent.is_some_and(|parent| !self.contains(parent)) {
            return Changed::default();
        }
        let visible = self.state.borrow().visible_children_range(parent);
        if let Some(visible) = visible {
            self.remove_rows(visible);
        }
        let children = children
            .into_iter()
            .filter_map(|child| self.set_node(parent, child, &mut forgotten))
            .collect::<Vec<_>>();
        {
            let mut state = self.state.borrow_mut();
            let old = match parent {
                None => std::mem::replace(&mut state.roots, children.clone()),
                Some(parent) => {
                    let Some(node) = state.nodes.get_mut(&parent) else {
                        return Changed { forgotten, to_fetch: Vec::new() };
                    };
                    node.expanded = true;
                    node.has_children = !children.is_empty();
                    node.truncated = truncated;
                    node.children.replace(children.clone()).unwrap_or_default()
                }
            };
            for handle in old.into_iter().filter(|handle| !children.contains(handle)) {
                state.forget(handle, &mut forgotten);
            }
            state.renumber(parent);
            if parent.is_none() {
                state.reloading = false;
            }
        }
        if let Some(parent) = parent {
            self.row_changed(parent);
        }
        self.insert_children_rows(parent, None, &children);
        Changed { forgotten, to_fetch: self.restore(&children) }
    }

    /// Applies a change to the fetched children of `parent`, or the roots if it's `None`.
    /// An element that's removed outside of a reload is gone,
    /// so it and its descendants aren't expanded or selected again.
    pub fn children_changed(
        &self,
        parent: Option<Handle>,
        change: proto::ElementChildrenChanged,
    ) -> Changed {
        let mut forgotten = Vec::new();
        if self.state.borrow().children(parent).is_none() {
            return Changed::default();
        }

        let mut removed_any = false;
        for removed in change.removed {
            let rows = {
                let mut state = self.state.borrow_mut();
                let children = state.children(parent).unwrap();
                let Some(index) = children.iter().position(|handle| *handle == removed) else {
                    continue;
                };
                removed_any = true;
                if !state.reloading
                    && let Some(path) = state.path(removed)
                {
                    state.drop_paths_under(&path);
                }
                state.children_mut(parent).unwrap().remove(index);
                state.row_of(removed).map(|row| row..state.subtree_end(row))
            };
            if let Some(rows) = rows {
                self.remove_rows(rows);
            }
            self.state.borrow_mut().forget(removed, &mut forgotten);
        }

        let inserted_any = !change.inserted.is_empty();
        for run in change.inserted {
            let index = match run.after {
                None => Some(0),
                Some(after) => {
                    let state = self.state.borrow();
                    let children = state.children(parent).unwrap();
                    children.iter().position(|handle| *handle == after).map(|index| index + 1)
                }
            };
            let Some(index) = index else {
                tracing::warn!("The preview inserted children after unknown {:?}", run.after);
                continue;
            };
            let inserted = run
                .children
                .into_iter()
                .filter_map(|child| self.set_node(parent, child, &mut forgotten))
                .collect::<Vec<_>>();
            let previous = {
                let mut state = self.state.borrow_mut();
                let children = state.children_mut(parent).unwrap();
                let previous = index.checked_sub(1).map(|previous| children[previous]);
                children.splice(index..index, inserted.iter().copied());
                previous
            };
            self.insert_children_rows(parent, previous, &inserted);
        }

        for updated in change.updated {
            let Some(handle) = updated
                .handle
                .filter(|handle| self.state.borrow().children(parent).unwrap().contains(handle))
            else {
                continue;
            };
            self.set_node(parent, updated, &mut forgotten);
            self.row_changed(handle);
        }

        let children = {
            let mut state = self.state.borrow_mut();
            state.renumber(parent);
            match parent {
                None if removed_any || inserted_any => state.reloading = false,
                None => {}
                Some(parent) => {
                    let has_children = !state.children(Some(parent)).unwrap().is_empty();
                    state.nodes.get_mut(&parent).unwrap().has_children = has_children;
                }
            }
            state.children(parent).unwrap().clone()
        };
        if let Some(parent) = parent {
            self.row_changed(parent);
        }
        Changed { forgotten, to_fetch: self.restore(&children) }
    }

    /// Forgets every element, and expands and selects them again when they reappear.
    pub fn forget_elements(&self) {
        let rows = 0..self.state.borrow().rows.len();
        self.remove_rows(rows);
        let mut state = self.state.borrow_mut();
        *state = State {
            expanded_paths: std::mem::take(&mut state.expanded_paths),
            selected_path: state.selected_path.take(),
            ..State::default()
        };
    }

    /// Forgets every element.
    pub fn clear(&self) {
        let rows = 0..self.state.borrow().rows.len();
        self.remove_rows(rows);
        *self.state.borrow_mut() = State::default();
    }

    // Each step below releases the state before it notifies,
    // since the view may read rows then and must see the rows of that step.

    fn row_changed(&self, handle: Handle) {
        let row = self.state.borrow().row_of(handle);
        if let Some(row) = row {
            self.notify.row_changed(row);
        }
    }

    /// Inserts the rows of `handles`, which are children of `parent`, after the rows of
    /// their sibling `previous`, if `parent`'s children are visible.
    fn insert_children_rows(
        &self,
        parent: Option<Handle>,
        previous: Option<Handle>,
        handles: &[Handle],
    ) {
        let added = {
            let mut state = self.state.borrow_mut();
            let Some((start, depth)) = state.children_rows(parent) else { return };
            let at = match previous.and_then(|previous| state.row_of(previous)) {
                Some(row) => state.subtree_end(row),
                None => start,
            };
            let mut rows = Vec::new();
            state.flatten(handles, depth, &mut rows);
            let count = rows.len();
            state.rows.splice(at..at, rows);
            at..at + count
        };
        if !added.is_empty() {
            self.notify.row_added(added.start, added.len());
        }
    }

    fn remove_rows(&self, rows: Range<usize>) {
        if !rows.is_empty() {
            self.state.borrow_mut().rows.drain(rows.clone());
            self.notify.row_removed(rows.start, rows.len());
        }
    }

    fn hide_children(&self, handle: Handle) {
        let rows = {
            let mut state = self.state.borrow_mut();
            let Some(node) = state.nodes.get_mut(&handle) else { return };
            if !std::mem::take(&mut node.expanded) {
                return;
            }
            state.row_of(handle).map(|row| row + 1..state.subtree_end(row))
        };
        if let Some(rows) = rows {
            self.remove_rows(rows);
        }
    }

    fn forget_children(&self, handle: Handle, forgotten: &mut Vec<Handle>) {
        self.hide_children(handle);
        let mut state = self.state.borrow_mut();
        let Some(node) = state.nodes.get_mut(&handle) else { return };
        node.truncated = false;
        let Some(children) = node.children.take() else { return };
        forgotten.push(handle);
        for child in children {
            state.forget(child, forgotten);
        }
    }

    /// Adds or updates the node of `child`, keeping what's known about an existing one,
    /// unless it has no children any more.
    fn set_node(
        &self,
        parent: Option<Handle>,
        child: proto::ElementChild,
        forgotten: &mut Vec<Handle>,
    ) -> Option<Handle> {
        let handle = child.handle?;
        if !child.has_children {
            self.forget_children(handle, forgotten);
        }
        let (type_name, id) = child
            .type_names_and_ids
            .first()
            .map(|name| (name.type_name.as_str(), name.id.as_str()))
            .unwrap_or_default();
        let mut state = self.state.borrow_mut();
        let node = state.nodes.entry(handle).or_insert_with(|| Node {
            parent,
            key: SharedString::new(),
            step: None,
            type_name: SharedString::new(),
            id: SharedString::new(),
            has_children: false,
            expanded: false,
            children: None,
            truncated: false,
        });
        node.key = slint::format!("{type_name}#{id}");
        node.type_name = type_name.into();
        node.id = unqualified(id).into();
        node.has_children = child.has_children;
        Some(handle)
    }

    /// Selects or expands again each of `handles` that was selected or expanded before.
    /// Returns the elements to expand, whose children have to be fetched.
    fn restore(&self, handles: &[Handle]) -> Vec<Handle> {
        let mut to_fetch = Vec::new();
        let mut selected = None;
        {
            let mut state = self.state.borrow_mut();
            for &handle in handles {
                let Some(node) = state.nodes.get(&handle) else { continue };
                let restores_expansion = node.has_children
                    && node.children.is_none()
                    && !state.expanded_paths.is_empty();
                let restores_selection = state.selected.is_none() && state.selected_path.is_some();
                if !restores_expansion && !restores_selection {
                    continue;
                }
                let Some(path) = state.path(handle) else { continue };
                if restores_selection && state.selected_path.as_ref() == Some(&path) {
                    state.selected = Some(handle);
                    selected = Some(handle);
                }
                if restores_expansion && state.expanded_paths.contains(&path) {
                    to_fetch.push(handle);
                }
            }
        }
        if let Some(selected) = selected {
            self.row_changed(selected);
        }
        to_fetch
    }
}

impl State {
    fn path(&self, handle: Handle) -> Option<ElementPath> {
        let mut path = ElementPath::new();
        let mut current = Some(handle);
        while let Some(handle) = current {
            let node = self.nodes.get(&handle)?;
            path.push(node.step.clone()?);
            current = node.parent;
        }
        path.reverse();
        Some(path)
    }

    /// Numbers the children of `parent` among their siblings with the same key,
    /// and moves the remembered paths under the renumbered ones,
    /// including those of descendants that aren't fetched.
    fn renumber(&mut self, parent: Option<Handle>) {
        let Some(parent_path) = parent.map_or(Some(ElementPath::new()), |parent| self.path(parent))
        else {
            return;
        };
        let Some(children) = self.children(parent).cloned() else { return };
        let mut occurrences = HashMap::<SharedString, usize>::new();
        let mut moves = Vec::new();
        for handle in children {
            let Some(node) = self.nodes.get_mut(&handle) else { continue };
            let occurrence = occurrences.entry(node.key.clone()).or_default();
            let step = (node.key.clone(), *occurrence);
            *occurrence += 1;
            if let Some(old) = node.step.replace(step.clone())
                && old != step
            {
                moves.push((old, step));
            }
        }
        if moves.is_empty() {
            return;
        }
        let depth = parent_path.len();
        let moved = |path: &ElementPath| {
            if path.len() <= depth || !path.starts_with(&parent_path) {
                return None;
            }
            let (_, new) = moves.iter().find(|(old, _)| *old == path[depth])?;
            let mut path = path.clone();
            path[depth] = new.clone();
            Some(path)
        };
        self.expanded_paths = std::mem::take(&mut self.expanded_paths)
            .into_iter()
            .map(|path| moved(&path).unwrap_or(path))
            .collect();
        if let Some(path) = self.selected_path.as_ref().and_then(moved) {
            self.selected_path = Some(path);
        }
    }

    /// Stops expanding or selecting the element at `path` and its descendants again.
    fn drop_paths_under(&mut self, path: &ElementPath) {
        self.expanded_paths.retain(|expanded| !expanded.starts_with(path));
        if self.selected_path.as_ref().is_some_and(|selected| selected.starts_with(path)) {
            self.selected_path = None;
        }
    }

    fn row_of(&self, handle: Handle) -> Option<usize> {
        self.rows.iter().position(|row| row.handle == handle)
    }

    /// The row after the last visible descendant of `row`.
    fn subtree_end(&self, row: usize) -> usize {
        let depth = self.rows[row].depth;
        self.rows[row + 1..]
            .iter()
            .position(|next| next.depth <= depth)
            .map_or(self.rows.len(), |offset| row + 1 + offset)
    }

    /// Where the rows of the children of `parent` start, and their depth, if they're visible.
    fn children_rows(&self, parent: Option<Handle>) -> Option<(usize, i32)> {
        let Some(parent) = parent else { return Some((0, 0)) };
        if !self.nodes.get(&parent)?.expanded {
            return None;
        }
        let row = self.row_of(parent)?;
        Some((row + 1, self.rows[row].depth + 1))
    }

    fn visible_children_range(&self, parent: Option<Handle>) -> Option<Range<usize>> {
        let (start, _) = self.children_rows(parent)?;
        let end = match parent {
            None => self.rows.len(),
            Some(_) => self.subtree_end(start - 1),
        };
        Some(start..end)
    }

    fn children(&self, parent: Option<Handle>) -> Option<&Vec<Handle>> {
        match parent {
            None => Some(&self.roots),
            Some(parent) => self.nodes.get(&parent)?.children.as_ref(),
        }
    }

    fn children_mut(&mut self, parent: Option<Handle>) -> Option<&mut Vec<Handle>> {
        match parent {
            None => Some(&mut self.roots),
            Some(parent) => self.nodes.get_mut(&parent)?.children.as_mut(),
        }
    }

    fn flatten(&self, handles: &[Handle], depth: i32, rows: &mut Vec<Row>) {
        for &handle in handles {
            let Some(node) = self.nodes.get(&handle) else { continue };
            rows.push(Row { handle, depth });
            if node.expanded {
                self.flatten(node.children.as_deref().unwrap_or_default(), depth + 1, rows);
            }
        }
    }

    /// Collects `handle` and its fetched descendants whose children are truncated.
    fn truncated_in(&self, handle: Handle, truncated: &mut Vec<Handle>) {
        let Some(node) = self.nodes.get(&handle) else { return };
        if node.truncated {
            truncated.push(handle);
        }
        for &child in node.children.iter().flatten() {
            self.truncated_in(child, truncated);
        }
    }

    /// Forgets `handle` and its descendants, whose rows must already be gone.
    fn forget(&mut self, handle: Handle, forgotten: &mut Vec<Handle>) {
        let Some(node) = self.nodes.remove(&handle) else { return };
        if self.selected == Some(handle) {
            self.selected = None;
        }
        if let Some(children) = node.children {
            forgotten.push(handle);
            for child in children {
                self.forget(child, forgotten);
            }
        }
    }
}

impl Model for ElementTree {
    type Data = DebuggerElementRow;

    fn row_count(&self) -> usize {
        self.state.borrow().rows.len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        let state = self.state.borrow();
        let Row { handle, depth } = *state.rows.get(row)?;
        let node = state.nodes.get(&handle)?;
        Some(DebuggerElementRow {
            type_name: node.type_name.clone(),
            id: node.id.clone(),
            depth,
            expansion: node.expansion(),
            truncated: node.truncated,
            selected: state.selected == Some(handle),
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

/// Element ids are qualified with their component, as in `App::button`.
fn unqualified(id: &str) -> &str {
    id.rsplit_once("::").map_or(id, |(_, id)| id)
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::rc::Rc;

    use i_slint_core::model::{ModelChangeListener, ModelChangeListenerContainer};

    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Change {
        Added(usize, usize),
        Removed(usize, usize),
        Changed(usize),
    }

    /// Mirrors the rows of a tree from its notifications alone,
    /// reading the rows each notification reports as it arrives.
    struct Recorder {
        tree: Rc<ElementTree>,
        rows: RefCell<Vec<String>>,
        changes: RefCell<Vec<Change>>,
    }

    impl Recorder {
        fn read(&self, rows: Range<usize>) -> Vec<String> {
            rows.map(|row| describe(&self.tree.row_data(row).unwrap())).collect()
        }

        fn record(&self, change: Change) {
            self.changes.borrow_mut().push(change);
            assert_eq!(self.rows.borrow().len(), self.tree.row_count(), "Row count at {change:?}");
        }
    }

    impl ModelChangeListener for Recorder {
        fn row_changed(self: Pin<&Self>, row: usize) {
            self.rows.borrow_mut()[row] = self.read(row..row + 1).remove(0);
            self.record(Change::Changed(row));
        }
        fn row_added(self: Pin<&Self>, index: usize, count: usize) {
            let added = self.read(index..index + count);
            self.rows.borrow_mut().splice(index..index, added);
            self.record(Change::Added(index, count));
        }
        fn row_removed(self: Pin<&Self>, index: usize, count: usize) {
            self.rows.borrow_mut().drain(index..index + count);
            self.record(Change::Removed(index, count));
        }
        fn reset(self: Pin<&Self>) {
            panic!("The element tree resets the view");
        }
    }

    struct Mirror {
        tree: Rc<ElementTree>,
        recorder: Pin<Box<ModelChangeListenerContainer<Recorder>>>,
        rows: Vec<String>,
    }

    impl Mirror {
        fn new() -> Self {
            let tree = Rc::new(ElementTree::default());
            let recorder = Box::pin(ModelChangeListenerContainer::new(Recorder {
                tree: tree.clone(),
                rows: Default::default(),
                changes: Default::default(),
            }));
            tree.model_tracker().attach_peer(recorder.as_ref().model_peer());
            Self { tree, recorder, rows: Vec::new() }
        }

        /// Checks the mirrored rows match the tree's, and returns the recorded changes.
        fn changes(&mut self) -> Vec<Change> {
            let changes = std::mem::take(&mut *self.recorder.changes.borrow_mut());
            let actual = self.tree.iter().map(|row| describe(&row)).collect::<Vec<_>>();
            assert_eq!(*self.recorder.rows.borrow(), actual, "Rows after {changes:?}");
            self.rows = actual;
            changes
        }
    }

    fn describe(row: &DebuggerElementRow) -> String {
        let marker = match row.expansion {
            DebuggerElementExpansion::Leaf => " ",
            DebuggerElementExpansion::Unfetched | DebuggerElementExpansion::Collapsed => "+",
            DebuggerElementExpansion::Expanded => "-",
        };
        let truncated = if row.truncated { "…" } else { "" };
        let selected = if row.selected { "*" } else { "" };
        format!("{}{marker}{}{truncated}{selected}", "  ".repeat(row.depth as usize), row.id)
    }

    fn handle(index: u64) -> Handle {
        Handle { index, generation: 1 }
    }

    fn child(index: u64, has_children: bool) -> proto::ElementChild {
        proto::ElementChild {
            handle: Some(handle(index)),
            type_names_and_ids: vec![proto::ElementTypeNameAndId {
                type_name: "Rectangle".into(),
                id: format!("App::e{index}"),
            }],
            has_children,
        }
    }

    /// Loads `e1` with children `e2` and `e3`, and `e2` with children `e4` and `e5`.
    fn loaded() -> Mirror {
        let mut mirror = Mirror::new();
        mirror.tree.set_children(None, vec![child(1, true)], false);
        mirror.tree.set_children(Some(handle(1)), vec![child(2, true), child(3, false)], false);
        mirror.tree.set_children(Some(handle(2)), vec![child(4, false), child(5, false)], false);
        mirror.changes();
        assert_eq!(mirror.rows, ["-e1", "  -e2", "     e4", "     e5", "   e3"]);
        mirror
    }

    #[test]
    fn fetching_children_adds_their_rows() {
        let mut mirror = Mirror::new();
        mirror.tree.set_children(None, vec![child(1, true), child(2, false)], false);
        assert_eq!(mirror.changes(), [Change::Added(0, 2)]);
        mirror.tree.set_children(Some(handle(1)), vec![child(3, false)], false);
        assert_eq!(mirror.changes(), [Change::Changed(0), Change::Added(1, 1)]);
        assert_eq!(mirror.rows, ["-e1", "   e3", " e2"]);
    }

    #[test]
    fn fetching_no_children_makes_a_leaf() {
        let mut mirror = loaded();
        mirror.tree.set_children(Some(handle(2)), vec![], false);
        mirror.changes();
        assert_eq!(mirror.rows, ["-e1", "   e2", "   e3"]);
        assert_eq!(mirror.tree.expansion(handle(2)), Some(DebuggerElementExpansion::Leaf));
    }

    #[test]
    fn fetching_children_of_an_unknown_element_adds_nothing() {
        let mut mirror = loaded();
        mirror.tree.set_children(Some(handle(9)), vec![child(6, false)], false);
        assert_eq!(mirror.changes(), []);
        assert!(!mirror.tree.contains(handle(6)));
    }

    #[test]
    fn ancestors_go_from_the_root_down_to_the_parent() {
        let mirror = loaded();
        assert_eq!(mirror.tree.ancestors(handle(5)), Some(vec![handle(1), handle(2)]));
        assert_eq!(mirror.tree.ancestors(handle(1)), Some(vec![]));
        assert_eq!(mirror.tree.ancestors(handle(9)), None);
    }

    #[test]
    fn only_visible_elements_have_a_row() {
        let mirror = loaded();
        assert_eq!(mirror.tree.row_of(handle(3)), Some(4));
        mirror.tree.collapse(handle(2));
        assert_eq!(mirror.tree.row_of(handle(3)), Some(2));
        assert_eq!(mirror.tree.row_of(handle(5)), None);
    }

    #[test]
    fn collapsing_and_expanding_keeps_the_other_rows() {
        let mut mirror = loaded();
        mirror.tree.collapse(handle(2));
        assert_eq!(mirror.changes(), [Change::Removed(2, 2), Change::Changed(1)]);
        mirror.tree.collapse(handle(1));
        assert_eq!(mirror.changes(), [Change::Removed(1, 2), Change::Changed(0)]);
        mirror.tree.expand(handle(1));
        assert_eq!(mirror.changes(), [Change::Changed(0), Change::Added(1, 2)]);
        assert_eq!(mirror.rows, ["-e1", "  +e2", "   e3"]);
        assert_eq!(mirror.tree.expansion(handle(2)), Some(DebuggerElementExpansion::Collapsed));
    }

    #[test]
    fn truncated_children_mark_their_parent_until_it_collapses() {
        let mut mirror = loaded();
        mirror.tree.set_children(Some(handle(2)), vec![child(4, false)], true);
        mirror.changes();
        assert_eq!(mirror.rows, ["-e1", "  -e2…", "     e4", "   e3"]);
        mirror.tree.collapse(handle(2));
        assert_eq!(mirror.changes(), [Change::Removed(2, 1), Change::Changed(1)]);
        assert_eq!(mirror.rows, ["-e1", "  +e2", "   e3"]);
    }

    #[test]
    fn collapsing_forgets_truncated_children_below() {
        let mut mirror = loaded();
        mirror.tree.set_children(Some(handle(2)), vec![child(4, false)], true);
        mirror.changes();
        let forgotten = mirror.tree.collapse(handle(1));
        assert_eq!(forgotten, [handle(2)]);
        assert_eq!(mirror.changes(), [Change::Removed(1, 3), Change::Changed(0)]);
        mirror.tree.expand(handle(1));
        mirror.changes();
        assert_eq!(mirror.rows, ["-e1", "  +e2", "   e3"]);
        assert_eq!(mirror.tree.expansion(handle(2)), Some(DebuggerElementExpansion::Unfetched));
    }

    #[test]
    fn selecting_changes_the_old_and_new_row() {
        let mut mirror = loaded();
        mirror.tree.select(handle(4));
        assert_eq!(mirror.changes(), [Change::Changed(2)]);
        mirror.tree.select(handle(3));
        assert_eq!(mirror.changes(), [Change::Changed(2), Change::Changed(4)]);
        mirror.tree.select(handle(3));
        assert_eq!(mirror.changes(), []);
    }

    #[test]
    fn children_changes_splice_rows_under_an_expanded_element() {
        let mut mirror = loaded();
        mirror.tree.select(handle(2));
        mirror.changes();
        let changed = mirror.tree.children_changed(
            Some(handle(1)),
            proto::ElementChildrenChanged {
                removed: vec![handle(2)],
                inserted: vec![
                    proto::InsertedChildren { after: None, children: vec![child(6, false)] },
                    proto::InsertedChildren {
                        after: Some(handle(3)),
                        children: vec![child(7, false), child(8, false)],
                    },
                ],
                updated: vec![child(3, true)],
            },
        );
        assert_eq!(changed.forgotten, [handle(2)]);
        assert_eq!(
            mirror.changes(),
            [
                Change::Removed(1, 3),
                Change::Added(1, 1),
                Change::Added(3, 2),
                Change::Changed(2),
                Change::Changed(0),
            ]
        );
        assert_eq!(mirror.rows, ["-e1", "   e6", "  +e3", "   e7", "   e8"]);
        assert!(!mirror.tree.contains(handle(4)));
    }

    #[test]
    fn inserting_after_an_expanded_child_skips_its_rows() {
        let mut mirror = loaded();
        mirror.tree.children_changed(
            Some(handle(1)),
            proto::ElementChildrenChanged {
                inserted: vec![proto::InsertedChildren {
                    after: Some(handle(2)),
                    children: vec![child(6, false)],
                }],
                ..Default::default()
            },
        );
        assert_eq!(mirror.changes(), [Change::Added(4, 1), Change::Changed(0)]);
        assert_eq!(mirror.rows, ["-e1", "  -e2", "     e4", "     e5", "   e6", "   e3"]);
    }

    #[test]
    fn inserting_after_an_unknown_child_is_skipped() {
        let mut mirror = loaded();
        mirror.tree.children_changed(
            Some(handle(1)),
            proto::ElementChildrenChanged {
                inserted: vec![proto::InsertedChildren {
                    after: Some(handle(9)),
                    children: vec![child(6, false)],
                }],
                ..Default::default()
            },
        );
        assert_eq!(mirror.changes(), [Change::Changed(0)]);
        assert!(!mirror.tree.contains(handle(6)));
    }

    #[test]
    fn inserting_then_dropping_children_reports_each_step() {
        let mut mirror = loaded();
        mirror.tree.children_changed(
            Some(handle(1)),
            proto::ElementChildrenChanged {
                inserted: vec![proto::InsertedChildren {
                    after: Some(handle(2)),
                    children: vec![child(6, false)],
                }],
                updated: vec![child(2, false)],
                ..Default::default()
            },
        );
        assert_eq!(
            mirror.changes(),
            [Change::Added(4, 1), Change::Removed(2, 2), Change::Changed(1), Change::Changed(0)]
        );
        assert_eq!(mirror.rows, ["-e1", "   e2", "   e6", "   e3"]);
    }

    #[test]
    fn changes_under_a_collapsed_element_add_no_rows() {
        let mut mirror = loaded();
        mirror.tree.collapse(handle(1));
        mirror.changes();
        mirror.tree.children_changed(
            Some(handle(2)),
            proto::ElementChildrenChanged {
                removed: vec![handle(4)],
                inserted: vec![proto::InsertedChildren {
                    after: None,
                    children: vec![child(6, false)],
                }],
                ..Default::default()
            },
        );
        assert_eq!(mirror.changes(), []);
        mirror.tree.expand(handle(1));
        mirror.changes();
        assert_eq!(mirror.rows, ["-e1", "  -e2", "     e6", "     e5", "   e3"]);
    }

    #[test]
    fn an_update_without_children_forgets_them() {
        let mut mirror = loaded();
        let changed = mirror.tree.children_changed(
            Some(handle(1)),
            proto::ElementChildrenChanged { updated: vec![child(2, false)], ..Default::default() },
        );
        assert_eq!(changed.forgotten, [handle(2)]);
        assert_eq!(
            mirror.changes(),
            [Change::Removed(2, 2), Change::Changed(1), Change::Changed(0)]
        );
        assert_eq!(mirror.rows, ["-e1", "   e2", "   e3"]);
        assert!(!mirror.tree.contains(handle(4)));
    }

    #[test]
    fn removing_an_element_forgets_its_fetched_descendants() {
        let mut mirror = loaded();
        mirror.tree.children_changed(
            Some(handle(2)),
            proto::ElementChildrenChanged { updated: vec![child(4, true)], ..Default::default() },
        );
        mirror.tree.set_children(Some(handle(4)), vec![child(6, false)], false);
        mirror.changes();
        let changed = mirror.tree.children_changed(
            Some(handle(1)),
            proto::ElementChildrenChanged { removed: vec![handle(2)], ..Default::default() },
        );
        assert_eq!(changed.forgotten, [handle(2), handle(4)]);
        assert_eq!(mirror.changes(), [Change::Removed(1, 4), Change::Changed(0)]);
        assert!(!mirror.tree.contains(handle(6)));
    }

    #[test]
    fn fetching_children_again_replaces_their_rows() {
        let mut mirror = loaded();
        let changed = mirror.tree.set_children(
            Some(handle(1)),
            vec![child(3, false), child(6, false)],
            false,
        );
        assert_eq!(changed.forgotten, [handle(2)]);
        assert_eq!(
            mirror.changes(),
            [Change::Removed(1, 4), Change::Changed(0), Change::Added(1, 2)]
        );
        assert_eq!(mirror.rows, ["-e1", "   e3", "   e6"]);
    }

    #[test]
    fn fetching_again_forgets_the_children_of_a_kept_element_without_them() {
        let mut mirror = loaded();
        let changed = mirror.tree.set_children(None, vec![child(1, false)], false);
        assert_eq!(changed.forgotten, [handle(1), handle(2)]);
        assert_eq!(mirror.changes(), [Change::Removed(0, 5), Change::Added(0, 1)]);
        assert_eq!(mirror.rows, [" e1"]);
        assert!(!mirror.tree.contains(handle(2)));
    }

    #[test]
    fn clearing_removes_every_row() {
        let mut mirror = loaded();
        mirror.tree.clear();
        assert_eq!(mirror.changes(), [Change::Removed(0, 5)]);
        assert!(!mirror.tree.contains(handle(1)));
    }
}
