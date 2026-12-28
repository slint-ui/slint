// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore unfetched

mod element_tree;

use std::collections::HashMap;
use std::rc::Rc;

use element_tree::{Changed, ElementTree};
use i_slint_backend_testing::systest::proto::{
    self, Handle, aut_response, request_to_aut, subscription_notification,
};
use i_slint_editor_preview::springboard::DebuggerEvent;
use i_slint_live_preview::protocol::{
    DebuggerToPreviewMessage, DebuggerToPreviewNotification, PreviewToDebuggerMessage,
    PreviewToDebuggerNotification, SystemTestMessage,
};
use prost::Message as _;
use slint::{ComponentHandle, Model, VecModel};

use crate::preview::ui::{
    DebuggerApi, DebuggerElementExpansion, DebuggerPropertiesStatus, DebuggerProperty,
    DebuggerTreeStatus, DebuggerUi,
};

/// Sends a request with its `id` to the preview.
pub type RequestSender = Box<dyn Fn(u64, DebuggerToPreviewMessage)>;
pub type NotificationSender = Box<dyn Fn(DebuggerToPreviewNotification)>;

#[derive(PartialEq)]
enum Request {
    Children(Option<Handle>),
    Properties(Handle),
    Ancestors(Handle),
    Unsubscribe,
}

/// What a subscription observes. `Children(None)` observes the window roots.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Subscription {
    Children(Option<Handle>),
    Properties(Handle),
}

/// An element picked in the preview that the tree doesn't contain yet.
struct Reveal {
    target: Handle,
    /// The elements `target` is listed under, from a window root down,
    /// once the preview sent them.
    ancestors: Option<Vec<Handle>>,
    /// The index in `ancestors` of the next one to expand.
    next: usize,
}

/// Shows the element tree of the running preview, and the properties of the selected element.
/// It fetches the children of an element when the user first expands it,
/// and keeps what it fetched up to date through system-testing subscriptions.
/// After a reload, it expands and selects again the elements the user expanded and selected.
/// While the window is hidden, it forgets the elements and ends its subscriptions,
/// and it fetches them again, expanded and selected, when the window shows.
/// The preview highlights the hovered element, or the selected one when none is hovered.
/// The code editor's highlight replaces the debugger's, and hovering takes it back.
/// Other changes send the highlight only when it differs, to leave the editor's in place.
/// In inspect mode, the element the user picks in the preview is selected,
/// after fetching the elements it's listed under.
pub struct Inspector {
    ui: slint::Weak<DebuggerUi>,
    send: RequestSender,
    notify: NotificationSender,
    next_id: u64,
    requests: HashMap<u64, Request>,
    subscriptions: HashMap<u64, Subscription>,
    tree: Rc<ElementTree>,
    /// The row under the pointer, which keeps its index when the rows change.
    hovered_row: Option<usize>,
    /// What the preview was last told to highlight.
    highlighted: Option<Handle>,
    visible: bool,
    preview_running: bool,
    tree_status: DebuggerTreeStatus,
    /// The element whose properties are shown.
    properties_of: Option<Handle>,
    /// The latest properties request, the only one whose response is shown.
    properties_request: Option<u64>,
    properties: Rc<VecModel<DebuggerProperty>>,
    inspecting: bool,
    reveal: Option<Reveal>,
}

impl Inspector {
    pub fn new(ui: &DebuggerUi, send: RequestSender, notify: NotificationSender) -> Self {
        let tree = Rc::new(ElementTree::default());
        let properties = Rc::new(VecModel::default());
        ui.global::<DebuggerApi>().set_elements(tree.clone().into());
        ui.global::<DebuggerApi>().set_properties(properties.clone().into());
        let mut inspector = Self {
            ui: ui.as_weak(),
            send,
            notify,
            next_id: 1,
            requests: HashMap::new(),
            subscriptions: HashMap::new(),
            tree,
            hovered_row: None,
            highlighted: None,
            visible: true,
            preview_running: true,
            tree_status: DebuggerTreeStatus::Loading,
            properties_of: None,
            properties_request: None,
            properties,
            inspecting: false,
            reveal: None,
        };
        inspector.fetch_roots();
        inspector
    }

    pub fn handle_event(&mut self, event: DebuggerEvent) {
        match event {
            DebuggerEvent::Message {
                id,
                message: PreviewToDebuggerMessage::SystemTestResponse(response),
            } => self.response_received(id, response),
            DebuggerEvent::Notification(
                PreviewToDebuggerNotification::SubscriptionNotification(notification),
            ) => match proto::SubscriptionNotification::decode(notification.0.as_slice()) {
                Ok(notification) => self.notified(notification),
                Err(err) => tracing::warn!("Undecodable subscription notification: {err}"),
            },
            DebuggerEvent::Notification(PreviewToDebuggerNotification::Reloaded {
                success: true,
            }) => {
                self.set_preview_running(true);
                self.reveal = None;
                if self.visible {
                    self.tree.start_reload();
                    self.fetch_roots_once();
                }
            }
            DebuggerEvent::Notification(PreviewToDebuggerNotification::Reloaded {
                success: false,
            }) if !self.has_roots_subscription() => {
                self.set_tree_status(DebuggerTreeStatus::CompileFailed)
            }
            DebuggerEvent::Notification(PreviewToDebuggerNotification::InspectSelected {
                handle,
                ..
            }) => {
                if self.visible {
                    self.reveal(handle.into());
                }
            }
            DebuggerEvent::Notification(PreviewToDebuggerNotification::InspectModeLeft) => {
                self.set_inspecting(false);
            }
            DebuggerEvent::PreviewEnded => {
                self.set_preview_running(false);
                self.set_inspecting(false);
                self.reset();
                self.set_tree_status(DebuggerTreeStatus::NotRunning);
            }
            _ => {}
        }
        self.continue_reveal();
        self.update_properties();
        self.update_highlight();
    }

    /// Enters inspect mode, or leaves it.
    pub fn inspect_toggled(&mut self) {
        let enabled = !self.inspecting;
        if enabled && !self.can_inspect() {
            return;
        }
        self.set_inspecting(enabled);
        (self.notify)(DebuggerToPreviewNotification::SetInspectMode { enabled });
    }

    fn set_inspecting(&mut self, inspecting: bool) {
        self.inspecting = inspecting;
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<DebuggerApi>().set_inspecting(inspecting);
        }
    }

    fn set_preview_running(&mut self, running: bool) {
        self.preview_running = running;
        self.update_can_inspect();
    }

    fn can_inspect(&self) -> bool {
        self.preview_running && self.tree_status == DebuggerTreeStatus::Loaded
    }

    fn update_can_inspect(&self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<DebuggerApi>().set_can_inspect(self.can_inspect());
        }
    }

    pub fn element_clicked(&mut self, row: usize) {
        self.reveal = None;
        let Some(handle) = self.tree.handle_at(row) else { return };
        if self.tree.selected() == Some(handle)
            && self.properties_request.is_none()
            && self.properties_subscription().is_none()
        {
            self.fetch_properties(handle);
        }
        self.tree.select(handle);
        match self.tree.expansion(handle) {
            Some(DebuggerElementExpansion::Expanded) => {
                let forgotten = self.tree.collapse(handle);
                self.children_forgotten(forgotten);
            }
            Some(DebuggerElementExpansion::Collapsed | DebuggerElementExpansion::Unfetched) => {
                if self.tree.expand(handle) {
                    self.fetch_children(handle);
                }
            }
            Some(DebuggerElementExpansion::Leaf) | None => {}
        }
        self.update_properties();
        self.update_highlight();
    }

    fn set_tree_status(&mut self, status: DebuggerTreeStatus) {
        self.tree_status = status;
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<DebuggerApi>().set_tree_status(status);
        }
        self.update_can_inspect();
    }

    /// Highlights the element under the pointer, even if the preview already highlights it.
    pub fn element_hovered(&mut self, row: Option<usize>) {
        self.hovered_row = row;
        self.send_highlight();
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        self.hovered_row = None;
        if visible {
            if self.preview_running {
                self.fetch_roots_once();
            }
        } else {
            if self.inspecting {
                self.set_inspecting(false);
                (self.notify)(DebuggerToPreviewNotification::SetInspectMode { enabled: false });
            }
            self.reveal = None;
            let subscriptions = self.subscriptions.keys().copied().collect::<Vec<_>>();
            for subscription in subscriptions {
                self.unsubscribe(subscription);
            }
            self.tree.forget_elements();
        }
        self.update_properties();
        self.update_highlight();
    }

    fn highlight(&self) -> Option<Handle> {
        let hovered = self.hovered_row.and_then(|row| self.tree.handle_at(row));
        hovered.or(self.tree.selected()).filter(|_| self.visible)
    }

    fn update_highlight(&mut self) {
        if self.highlight() != self.highlighted {
            self.send_highlight();
        }
    }

    fn send_highlight(&mut self) {
        self.highlighted = self.highlight();
        let handle = self.highlighted.map(Into::into);
        (self.notify)(DebuggerToPreviewNotification::HighlightItem { handle });
    }

    fn fetch_children(&mut self, handle: Handle) {
        if self.is_requested(&Request::Children(Some(handle))) {
            return;
        }
        self.request(
            Request::Children(Some(handle)),
            request_to_aut::Msg::RequestGetElementChildren(proto::RequestGetElementChildren {
                element_handle: Some(handle),
            }),
        );
    }

    /// Shows the selected element, and moves the properties subscription to it when it changed.
    fn update_properties(&mut self) {
        let selected = self.tree.selected();
        if let Some(ui) = self.ui.upgrade() {
            let (type_name, id) =
                selected.and_then(|handle| self.tree.type_name_and_id(handle)).unwrap_or_default();
            let api = ui.global::<DebuggerApi>();
            api.set_selected_type_name(type_name);
            api.set_selected_id(id);
        }
        if selected == self.properties_of {
            return;
        }
        if let Some(subscription) = self.properties_subscription() {
            self.unsubscribe(subscription);
        }
        self.properties_of = selected;
        match selected {
            Some(handle) => self.fetch_properties(handle),
            None => {
                self.properties_request = None;
                self.properties.clear();
                self.set_properties_status(DebuggerPropertiesStatus::NotSelected);
            }
        }
    }

    fn fetch_properties(&mut self, handle: Handle) {
        self.properties.clear();
        self.set_properties_status(DebuggerPropertiesStatus::Loading);
        self.properties_request = Some(self.request(
            Request::Properties(handle),
            request_to_aut::Msg::RequestSubscribeElementProperties(
                proto::RequestSubscribeElementProperties { element_handle: Some(handle) },
            ),
        ));
    }

    fn properties_subscription(&self) -> Option<u64> {
        self.subscriptions
            .iter()
            .find_map(|(id, target)| matches!(target, Subscription::Properties(_)).then_some(*id))
    }

    fn set_properties_status(&self, status: DebuggerPropertiesStatus) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<DebuggerApi>().set_properties_status(status);
        }
    }

    fn fetch_roots_once(&mut self) {
        if !self.has_roots_subscription() && !self.is_requested(&Request::Children(None)) {
            self.fetch_roots();
        }
    }

    fn fetch_roots(&mut self) {
        self.set_tree_status(DebuggerTreeStatus::Loading);
        self.request(
            Request::Children(None),
            request_to_aut::Msg::RequestGetElementChildren(Default::default()),
        );
    }

    /// Selects `target` and shows its row,
    /// once the tree contains the elements it's listed under.
    fn reveal(&mut self, target: Handle) {
        if self.tree.contains(target) {
            self.reveal = None;
            self.show_revealed(target);
            return;
        }
        self.request(
            Request::Ancestors(target),
            request_to_aut::Msg::RequestGetElementAncestors(proto::RequestGetElementAncestors {
                element_handle: Some(target),
            }),
        );
        self.reveal = Some(Reveal { target, ancestors: None, next: 0 });
    }

    fn show_revealed(&mut self, target: Handle) {
        for ancestor in self.tree.ancestors(target).unwrap_or_default() {
            self.tree.expand(ancestor);
        }
        self.tree.select(target);
        if let (Some(ui), Some(row)) = (self.ui.upgrade(), self.tree.row_of(target)) {
            ui.invoke_scroll_to_row(row as i32);
        }
    }

    /// Expands the ancestors of the element being revealed from the root down,
    /// and waits for the children of each one that isn't fetched yet.
    fn continue_reveal(&mut self) {
        let Some(mut reveal) = self.reveal.take() else { return };
        if reveal.ancestors.is_none() {
            self.reveal = Some(reveal);
            return;
        }
        while let Some(ancestor) =
            reveal.ancestors.as_ref().and_then(|ancestors| ancestors.get(reveal.next)).copied()
        {
            match self.tree.expansion(ancestor) {
                Some(DebuggerElementExpansion::Unfetched) => {
                    if self.tree.expand(ancestor) {
                        self.fetch_children(ancestor);
                    }
                    self.reveal = Some(reveal);
                    return;
                }
                Some(DebuggerElementExpansion::Collapsed | DebuggerElementExpansion::Expanded) => {
                    self.tree.expand(ancestor);
                }
                Some(DebuggerElementExpansion::Leaf) | None => {
                    tracing::warn!(
                        "The debugger can't reveal {:?} under {ancestor:?}",
                        reveal.target
                    );
                    return;
                }
            }
            reveal.next += 1;
        }
        if self.tree.contains(reveal.target) {
            self.show_revealed(reveal.target);
        } else {
            tracing::warn!("The debugger can't find {:?} under its parent", reveal.target);
        }
    }

    /// The element whose children the reveal waits for.
    fn reveal_waits_for(&self) -> Option<Handle> {
        let reveal = self.reveal.as_ref()?;
        reveal.ancestors.as_ref()?.get(reveal.next).copied()
    }

    /// Forgets every element, and leaves the preview's subscriptions to end with it.
    fn reset(&mut self) {
        self.reveal = None;
        self.requests.clear();
        self.subscriptions.clear();
        self.tree.clear();
    }

    fn request(&mut self, request: Request, message: request_to_aut::Msg) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.requests.insert(id, request);
        let encoded = proto::RequestToAut { msg: Some(message) }.encode_to_vec();
        (self.send)(id, DebuggerToPreviewMessage::SystemTestRequest(SystemTestMessage(encoded)));
        id
    }

    fn is_requested(&self, request: &Request) -> bool {
        self.requests.values().any(|pending| pending == request)
    }

    fn has_roots_subscription(&self) -> bool {
        self.subscriptions.values().any(|target| *target == Subscription::Children(None))
    }

    fn subscribe(&mut self, id: u64, target: Subscription) {
        self.subscriptions.retain(|_, existing| *existing != target);
        self.subscriptions.insert(id, target);
    }

    fn unsubscribe(&mut self, subscription: u64) {
        self.subscriptions.remove(&subscription);
        self.request(
            Request::Unsubscribe,
            request_to_aut::Msg::RequestUnsubscribe(proto::RequestUnsubscribe {
                subscription_id: subscription,
            }),
        );
    }

    fn response_received(&mut self, id: u64, response: Result<SystemTestMessage, String>) {
        let Some(request) = self.requests.remove(&id) else { return };
        let response = response.and_then(|response| {
            match proto::AutResponse::decode(response.0.as_slice()).map(|r| r.msg) {
                Ok(Some(aut_response::Msg::Error(error))) => Err(error.message),
                Ok(Some(message)) => Ok(message),
                Ok(None) => Err("The preview sent an empty response.".into()),
                Err(err) => Err(format!("The preview sent an undecodable response: {err}")),
            }
        });
        match (request, response) {
            (Request::Children(parent), Ok(aut_response::Msg::GetElementChildrenResponse(r))) => {
                self.children_received(parent, r)
            }
            (
                Request::Properties(handle),
                Ok(aut_response::Msg::SubscribeElementPropertiesResponse(r)),
            ) => self.properties_received(id, handle, r),
            (Request::Ancestors(target), Ok(aut_response::Msg::Elements(r))) => {
                if let Some(reveal) = self.reveal.as_mut().filter(|reveal| reveal.target == target)
                {
                    reveal.ancestors = Some(r.element_handles);
                }
            }
            (Request::Ancestors(target), Err(error)) => {
                tracing::warn!("The debugger couldn't find the picked element: {error}");
                if self.reveal.as_ref().is_some_and(|reveal| reveal.target == target) {
                    self.reveal = None;
                }
            }
            (Request::Unsubscribe, _) => {}
            (Request::Children(Some(parent)), Err(error))
                if self.reveal_waits_for() == Some(parent) =>
            {
                tracing::warn!("The debugger couldn't fetch the children to reveal: {error}");
                self.reveal = None;
            }
            (Request::Children(None), Err(error)) => {
                tracing::warn!("The debugger couldn't fetch the element tree: {error}");
                self.set_tree_status(DebuggerTreeStatus::Failed);
            }
            (Request::Properties(_), Err(error)) if self.properties_request == Some(id) => {
                tracing::warn!("The debugger couldn't fetch the properties: {error}");
                self.properties_request = None;
                self.set_properties_status(DebuggerPropertiesStatus::Failed);
            }
            (_, Err(error)) => tracing::debug!("Debugger request {id} failed: {error}"),
            (_, Ok(response)) => tracing::warn!("Unexpected debugger response {response:?}"),
        }
    }

    fn children_received(
        &mut self,
        parent: Option<Handle>,
        response: proto::GetElementChildrenResponse,
    ) {
        if response.truncated {
            match parent {
                Some(parent) => {
                    tracing::debug!("The debugger shows only some children of {parent:?}")
                }
                None => tracing::warn!("The debugger shows only some window roots"),
            }
        }
        let unwanted = match parent {
            Some(parent) => !self.tree.contains(parent),
            None => !self.visible,
        };
        if unwanted {
            if response.subscription_id != 0 {
                self.unsubscribe(response.subscription_id);
            }
            return;
        }
        if parent.is_none() {
            self.set_tree_status(if response.debug_info_available {
                DebuggerTreeStatus::Loaded
            } else {
                DebuggerTreeStatus::NoDebugInfo
            });
        }
        let changed = self.tree.set_children(parent, response.children, response.truncated);
        if response.subscription_id != 0 {
            self.subscribe(response.subscription_id, Subscription::Children(parent));
        }
        self.apply(changed);
    }

    fn properties_received(
        &mut self,
        id: u64,
        handle: Handle,
        response: proto::SubscribeElementPropertiesResponse,
    ) {
        if self.properties_request != Some(id) {
            if response.available {
                self.unsubscribe(response.subscription_id);
            }
            return;
        }
        self.properties_request = None;
        if !response.available {
            self.set_properties_status(DebuggerPropertiesStatus::Unavailable);
            return;
        }
        self.subscribe(response.subscription_id, Subscription::Properties(handle));
        self.properties.set_vec(response.properties.into_iter().map(property).collect::<Vec<_>>());
        self.set_properties_status(DebuggerPropertiesStatus::Loaded);
    }

    fn notified(&mut self, notification: proto::SubscriptionNotification) {
        let Some(&target) = self.subscriptions.get(&notification.subscription_id) else { return };
        match (target, notification.msg) {
            (
                Subscription::Children(parent),
                Some(subscription_notification::Msg::ChildrenChanged(change)),
            ) => {
                let changed = self.tree.children_changed(parent, change);
                self.apply(changed);
            }
            (
                Subscription::Properties(_),
                Some(subscription_notification::Msg::PropertiesChanged(change)),
            ) => self.properties_changed(change),
            (_, Some(subscription_notification::Msg::Ended(_))) => {
                self.subscriptions.remove(&notification.subscription_id);
                self.subscription_ended(target);
            }
            (_, message) => tracing::warn!("Unexpected subscription notification {message:?}"),
        }
    }

    fn subscription_ended(&mut self, target: Subscription) {
        match target {
            Subscription::Children(None) => self.fetch_roots(),
            Subscription::Children(Some(handle)) => {
                let forgotten = self.tree.collapse_and_forget_children(handle);
                self.children_forgotten(forgotten);
            }
            Subscription::Properties(handle) if self.properties_of == Some(handle) => {
                self.properties.clear();
                self.set_properties_status(DebuggerPropertiesStatus::ElementGone);
            }
            Subscription::Properties(_) => {}
        }
    }

    fn properties_changed(&mut self, change: proto::ElementPropertiesChanged) {
        for changed in change.changed {
            let row = self.properties.iter().position(|row| row.name == changed.name);
            match row {
                Some(row) => self.properties.set_row_data(row, property(changed)),
                None => self.properties.push(property(changed)),
            }
        }
    }

    fn apply(&mut self, changed: Changed) {
        self.children_forgotten(changed.forgotten);
        for handle in changed.to_fetch {
            self.fetch_children(handle);
        }
    }

    /// Ends the subscriptions to the children of `parents`, whose children the tree forgot.
    fn children_forgotten(&mut self, parents: Vec<Handle>) {
        let subscriptions = self
            .subscriptions
            .iter()
            .filter(|(_, target)| {
                matches!(target, Subscription::Children(Some(parent)) if parents.contains(parent))
            })
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for subscription in subscriptions {
            self.unsubscribe(subscription);
        }
    }
}

fn property(property: proto::TestableProperty) -> DebuggerProperty {
    DebuggerProperty {
        name: property.name.into(),
        type_name: property.type_name.into(),
        has_value: property.value.is_some(),
        value: property.value.unwrap_or_default().into(),
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;
    use std::cell::RefCell;

    use super::*;

    struct Sent {
        requests: RefCell<Vec<(u64, request_to_aut::Msg)>>,
        /// The id and element of each properties request, which `requests` leaves out.
        properties: RefCell<Vec<(u64, Handle)>>,
        /// The handle index of each `HighlightItem`.
        highlights: RefCell<Vec<Option<u64>>>,
        /// The `enabled` of each `SetInspectMode`.
        inspect_modes: RefCell<Vec<bool>>,
    }

    fn inspector() -> (DebuggerUi, Inspector, Rc<Sent>) {
        i_slint_backend_testing::init_no_event_loop();
        let ui = DebuggerUi::new().unwrap();
        let sent = Rc::new(Sent {
            requests: Default::default(),
            properties: Default::default(),
            highlights: Default::default(),
            inspect_modes: Default::default(),
        });
        let sink = sent.clone();
        let send = Box::new(move |id, message| {
            let DebuggerToPreviewMessage::SystemTestRequest(request) = message;
            let request = proto::RequestToAut::decode(request.0.as_slice()).unwrap();
            match request.msg.unwrap() {
                request_to_aut::Msg::RequestSubscribeElementProperties(request) => {
                    sink.properties.borrow_mut().push((id, request.element_handle.unwrap()));
                }
                request => sink.requests.borrow_mut().push((id, request)),
            }
        });
        let sink = sent.clone();
        let notify = Box::new(move |notification| match notification {
            DebuggerToPreviewNotification::HighlightItem { handle } => {
                sink.highlights.borrow_mut().push(handle.map(|handle| handle.index));
            }
            DebuggerToPreviewNotification::SetInspectMode { enabled } => {
                sink.inspect_modes.borrow_mut().push(enabled);
            }
        });
        let inspector = Inspector::new(&ui, send, notify);
        (ui, inspector, sent)
    }

    fn handle(index: u64) -> Handle {
        Handle { index, generation: 1 }
    }

    fn child(index: u64, type_name: &str, has_children: bool) -> proto::ElementChild {
        proto::ElementChild {
            handle: Some(handle(index)),
            type_names_and_ids: vec![proto::ElementTypeNameAndId {
                type_name: type_name.into(),
                id: format!("App::{type_name}-{index}").to_lowercase(),
            }],
            has_children,
        }
    }

    fn respond(inspector: &mut Inspector, id: u64, response: aut_response::Msg) {
        let encoded = proto::AutResponse { msg: Some(response) }.encode_to_vec();
        inspector.handle_event(DebuggerEvent::Message {
            id,
            message: PreviewToDebuggerMessage::SystemTestResponse(Ok(SystemTestMessage(encoded))),
        });
    }

    fn notify(
        inspector: &mut Inspector,
        subscription_id: u64,
        msg: subscription_notification::Msg,
    ) {
        let encoded =
            proto::SubscriptionNotification { subscription_id, msg: Some(msg) }.encode_to_vec();
        inspector.handle_event(DebuggerEvent::Notification(
            PreviewToDebuggerNotification::SubscriptionNotification(SystemTestMessage(encoded)),
        ));
    }

    fn children(children: Vec<proto::ElementChild>, subscription_id: u64) -> aut_response::Msg {
        aut_response::Msg::GetElementChildrenResponse(proto::GetElementChildrenResponse {
            children,
            truncated: false,
            debug_info_available: true,
            subscription_id,
        })
    }

    fn rows(ui: &DebuggerUi) -> Vec<(String, i32, bool)> {
        ui.global::<DebuggerApi>()
            .get_elements()
            .iter()
            .map(|row| (format!("{} {}", row.type_name, row.id), row.depth, row.selected))
            .collect()
    }

    fn take(sent: &Sent) -> Vec<(u64, request_to_aut::Msg)> {
        std::mem::take(&mut sent.requests.borrow_mut())
    }

    fn take_properties(sent: &Sent) -> Vec<(u64, Handle)> {
        std::mem::take(&mut sent.properties.borrow_mut())
    }

    fn title(value: &str) -> proto::TestableProperty {
        proto::TestableProperty {
            name: "title".into(),
            type_name: "string".into(),
            value: Some(value.into()),
        }
    }

    fn properties_response(
        subscription_id: u64,
        properties: Vec<proto::TestableProperty>,
    ) -> aut_response::Msg {
        aut_response::Msg::SubscribeElementPropertiesResponse(
            proto::SubscribeElementPropertiesResponse {
                subscription_id,
                properties,
                available: true,
            },
        )
    }

    fn property_values(ui: &DebuggerUi) -> Vec<String> {
        ui.global::<DebuggerApi>().get_properties().iter().map(|p| p.value.into()).collect()
    }

    fn properties_status(ui: &DebuggerUi) -> DebuggerPropertiesStatus {
        ui.global::<DebuggerApi>().get_properties_status()
    }

    /// `loaded` with the properties of the selected `Window`, subscribed with subscription 150.
    fn loaded_with_properties() -> (DebuggerUi, Inspector, Rc<Sent>) {
        let (ui, mut inspector, sent) = loaded();
        let [(properties_id, _)] = take_properties(&sent).try_into().unwrap();
        respond(&mut inspector, properties_id, properties_response(150, vec![title("Hello")]));
        (ui, inspector, sent)
    }

    fn take_highlights(sent: &Sent) -> Vec<Option<u64>> {
        std::mem::take(&mut sent.highlights.borrow_mut())
    }

    /// Loads one `Window` root with a `Button` and a `Text` child, and selects the root.
    fn loaded() -> (DebuggerUi, Inspector, Rc<Sent>) {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![child(1, "Window", true)], 100));
        inspector.element_clicked(0);
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        respond(
            &mut inspector,
            children_id,
            children(vec![child(2, "Button", false), child(3, "Text", false)], 101),
        );
        (ui, inspector, sent)
    }

    #[test]
    fn clicking_an_element_selects_it_and_toggles_its_children() {
        let (ui, mut inspector, sent) = loaded();
        assert_eq!(
            rows(&ui),
            [
                ("Window window-1".into(), 0, true),
                ("Button button-2".into(), 1, false),
                ("Text text-3".into(), 1, false),
            ]
        );

        inspector.element_clicked(0);
        assert_eq!(rows(&ui), [("Window window-1".into(), 0, true)]);
        inspector.element_clicked(0);
        assert_eq!(rows(&ui).len(), 3);
        assert!(take(&sent).is_empty(), "Expanding again reuses the fetched children");
    }

    fn truncated(children: Vec<proto::ElementChild>) -> aut_response::Msg {
        aut_response::Msg::GetElementChildrenResponse(proto::GetElementChildrenResponse {
            children,
            truncated: true,
            debug_info_available: true,
            subscription_id: 0,
        })
    }

    fn children_requested(sent: &Sent) -> Option<Handle> {
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] =
            <[_; 1]>::try_from(take(sent)).unwrap()
        else {
            panic!("Expected a children request");
        };
        request.element_handle
    }

    #[test]
    fn collapsing_truncated_children_forgets_them() {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![child(1, "Window", true)], 100));
        inspector.element_clicked(0);
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, children_id, truncated(vec![child(2, "Button", false)]));
        assert_eq!(rows(&ui).len(), 2);

        inspector.element_clicked(0);
        assert_eq!(rows(&ui).len(), 1);
        assert!(!inspector.tree.contains(handle(2)));
        inspector.element_clicked(0);
        assert_eq!(children_requested(&sent), Some(handle(1)));
    }

    #[test]
    fn collapsing_a_parent_forgets_truncated_children_below_it() {
        let (_ui, mut inspector, sent) = loaded();
        change_window_children(
            &mut inspector,
            proto::ElementChildrenChanged {
                updated: vec![child(3, "Text", true)],
                ..Default::default()
            },
        );
        inspector.element_clicked(2);
        let [(text_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, text_id, truncated(vec![child(4, "Image", true)]));
        inspector.element_clicked(3);
        let [(image_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, image_id, children(vec![child(5, "Path", false)], 103));

        inspector.element_clicked(0);
        assert_eq!(unsubscribed(&sent), [103]);
        inspector.element_clicked(0);
        assert!(take(&sent).is_empty(), "The complete children of the window are kept");
        inspector.element_clicked(2);
        assert_eq!(children_requested(&sent), Some(handle(3)));
    }

    #[test]
    fn children_notifications_update_the_tree() {
        let (ui, mut inspector, _sent) = loaded();
        notify(
            &mut inspector,
            101,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                removed: vec![handle(2)],
                inserted: vec![proto::InsertedChildren {
                    after: Some(handle(3)),
                    children: vec![child(4, "Image", false)],
                }],
                updated: vec![child(3, "Text", true)],
            }),
        );
        let rows = rows(&ui);
        assert_eq!(
            rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
            ["Window window-1", "Text text-3", "Image image-4"]
        );
        assert_eq!(
            ui.global::<DebuggerApi>().get_elements().row_data(1).unwrap().expansion,
            DebuggerElementExpansion::Unfetched
        );
    }

    #[test]
    fn updates_for_unknown_children_are_ignored() {
        let (ui, mut inspector, _sent) = loaded();
        notify(
            &mut inspector,
            101,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                updated: vec![child(9, "Image", false)],
                ..Default::default()
            }),
        );
        assert!(!inspector.tree.contains(handle(9)));
        assert_eq!(rows(&ui).len(), 3);
    }

    fn unsubscribed(sent: &Sent) -> Vec<u64> {
        take(sent)
            .into_iter()
            .filter_map(|(_, request)| match request {
                request_to_aut::Msg::RequestUnsubscribe(request) => Some(request.subscription_id),
                _ => None,
            })
            .collect()
    }

    fn change_window_children(inspector: &mut Inspector, change: proto::ElementChildrenChanged) {
        notify(inspector, 101, subscription_notification::Msg::ChildrenChanged(change));
    }

    /// Gives the `Text` of `loaded` an `Image` child, fetched with subscription 102.
    fn text_expanded() -> (DebuggerUi, Inspector, Rc<Sent>) {
        let (ui, mut inspector, sent) = loaded();
        change_window_children(
            &mut inspector,
            proto::ElementChildrenChanged {
                updated: vec![child(3, "Text", true)],
                ..Default::default()
            },
        );
        inspector.element_clicked(2);
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, children_id, children(vec![child(4, "Image", false)], 102));
        (ui, inspector, sent)
    }

    #[test]
    fn removing_an_expanded_element_ends_its_subscription() {
        let (_ui, mut inspector, sent) = text_expanded();
        change_window_children(
            &mut inspector,
            proto::ElementChildrenChanged { removed: vec![handle(3)], ..Default::default() },
        );
        assert_eq!(unsubscribed(&sent), [102]);
    }

    #[test]
    fn an_element_losing_its_children_ends_their_subscription() {
        let (_ui, mut inspector, sent) = text_expanded();
        change_window_children(
            &mut inspector,
            proto::ElementChildrenChanged {
                updated: vec![child(3, "Text", false)],
                ..Default::default()
            },
        );
        assert_eq!(unsubscribed(&sent), [102]);
    }

    #[test]
    fn children_of_a_removed_element_end_their_subscription() {
        let (_ui, mut inspector, sent) = loaded();
        change_window_children(
            &mut inspector,
            proto::ElementChildrenChanged {
                updated: vec![child(3, "Text", true)],
                ..Default::default()
            },
        );
        inspector.element_clicked(2);
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        change_window_children(
            &mut inspector,
            proto::ElementChildrenChanged { removed: vec![handle(3)], ..Default::default() },
        );
        respond(&mut inspector, children_id, children(vec![child(4, "Image", false)], 102));
        assert_eq!(unsubscribed(&sent), [102]);
        assert!(!inspector.tree.contains(handle(4)));
    }

    #[test]
    fn removing_the_selected_element_deselects_it() {
        let (ui, mut inspector, sent) = loaded();
        inspector.element_clicked(1);
        let [_, (properties_id, _)] = take_properties(&sent).try_into().unwrap();
        respond(&mut inspector, properties_id, properties_response(150, vec![title("Hello")]));
        notify(
            &mut inspector,
            101,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                removed: vec![handle(2)],
                ..Default::default()
            }),
        );
        assert!(rows(&ui).iter().all(|row| !row.2));
        assert_eq!(unsubscribed(&sent), [150]);
        assert!(property_values(&ui).is_empty());
        assert_eq!(properties_status(&ui), DebuggerPropertiesStatus::NotSelected);
        assert_eq!(ui.global::<DebuggerApi>().get_selected_type_name(), "");
    }

    #[test]
    fn selecting_an_element_shows_its_properties() {
        let (ui, _inspector, _sent) = loaded_with_properties();
        let api = ui.global::<DebuggerApi>();
        assert_eq!(api.get_selected_type_name(), "Window");
        assert_eq!(api.get_selected_id(), "window-1");
        assert_eq!(property_values(&ui), ["Hello"]);
        assert_eq!(properties_status(&ui), DebuggerPropertiesStatus::Loaded);
    }

    #[test]
    fn selecting_another_element_moves_the_properties_subscription() {
        let (ui, mut inspector, sent) = loaded_with_properties();
        inspector.element_clicked(2);
        assert_eq!(unsubscribed(&sent), [150]);
        let [(_, element)] = take_properties(&sent).try_into().unwrap();
        assert_eq!(element, handle(3));
        assert!(property_values(&ui).is_empty());
        assert_eq!(properties_status(&ui), DebuggerPropertiesStatus::Loading);
        assert_eq!(ui.global::<DebuggerApi>().get_selected_type_name(), "Text");
    }

    #[test]
    fn only_the_latest_properties_response_keeps_its_subscription() {
        let (_ui, mut inspector, sent) = loaded();
        inspector.element_clicked(1);
        inspector.element_clicked(2);
        inspector.element_clicked(1);
        let properties = take_properties(&sent);
        for (&(id, _), subscription_id) in properties.iter().zip(200..) {
            respond(&mut inspector, id, properties_response(subscription_id, Vec::new()));
        }
        assert_eq!(unsubscribed(&sent), [200, 201, 202]);
        assert_matches!(
            inspector.subscriptions.get(&203),
            Some(Subscription::Properties(selected)) if *selected == handle(2),
        );
    }

    #[test]
    fn properties_notifications_update_the_properties() {
        let (ui, mut inspector, _sent) = loaded_with_properties();
        let other = proto::TestableProperty { name: "other".into(), ..title("New") };
        notify(
            &mut inspector,
            150,
            subscription_notification::Msg::PropertiesChanged(proto::ElementPropertiesChanged {
                changed: vec![title("Bye"), other],
            }),
        );
        assert_eq!(property_values(&ui), ["Bye", "New"]);
    }

    #[test]
    fn the_end_of_the_properties_subscription_says_the_element_is_gone() {
        let (ui, mut inspector, _sent) = loaded_with_properties();
        notify(&mut inspector, 150, subscription_notification::Msg::Ended(Default::default()));
        assert!(property_values(&ui).is_empty());
        assert_eq!(properties_status(&ui), DebuggerPropertiesStatus::ElementGone);
    }

    #[test]
    fn properties_without_debug_info_are_unavailable() {
        let (ui, mut inspector, sent) = loaded();
        let [(properties_id, _)] = take_properties(&sent).try_into().unwrap();
        respond(
            &mut inspector,
            properties_id,
            aut_response::Msg::SubscribeElementPropertiesResponse(Default::default()),
        );
        assert_eq!(properties_status(&ui), DebuggerPropertiesStatus::Unavailable);
        assert!(
            inspector.subscriptions.values().all(|s| !matches!(s, Subscription::Properties(_)))
        );
    }

    #[test]
    fn clicking_the_selected_element_again_retries_its_failed_properties() {
        let (ui, mut inspector, sent) = loaded();
        let [(properties_id, _)] = take_properties(&sent).try_into().unwrap();
        inspector.handle_event(DebuggerEvent::Message {
            id: properties_id,
            message: PreviewToDebuggerMessage::SystemTestResponse(Err("Gone".into())),
        });
        assert_eq!(properties_status(&ui), DebuggerPropertiesStatus::Failed);

        inspector.element_clicked(0);
        let [(_, element)] = take_properties(&sent).try_into().unwrap();
        assert_eq!(element, handle(1));
        assert_eq!(properties_status(&ui), DebuggerPropertiesStatus::Loading);
    }

    #[test]
    fn the_end_of_the_roots_subscription_fetches_them_again() {
        let (ui, mut inspector, sent) = loaded();
        notify(&mut inspector, 100, subscription_notification::Msg::Ended(Default::default()));
        let requests: [_; 1] = take(&sent).try_into().unwrap();
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] = requests else {
            panic!("Expected a roots request");
        };
        assert_eq!(request.element_handle, None);
        assert_eq!(rows(&ui).len(), 3, "The tree stays until the new roots arrive");
    }

    fn send_reloaded(inspector: &mut Inspector) {
        inspector.handle_event(DebuggerEvent::Notification(
            PreviewToDebuggerNotification::Reloaded { success: true },
        ));
    }

    #[test]
    fn a_reload_leaves_the_roots_to_their_subscription() {
        let (_ui, mut inspector, sent) = loaded();
        send_reloaded(&mut inspector);
        assert!(take(&sent).is_empty());
    }

    #[test]
    fn a_reload_fetches_the_roots_that_failed_to_load() {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        inspector.handle_event(DebuggerEvent::Message {
            id: roots_id,
            message: PreviewToDebuggerMessage::SystemTestResponse(Err("No preview".into())),
        });
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), DebuggerTreeStatus::Failed);
        send_reloaded(&mut inspector);
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] =
            <[_; 1]>::try_from(take(&sent)).unwrap()
        else {
            panic!("Expected a roots request");
        };
        assert_eq!(request.element_handle, None);
    }

    #[test]
    fn a_reload_waits_for_the_pending_roots() {
        let (_ui, mut inspector, sent) = inspector();
        take(&sent);
        send_reloaded(&mut inspector);
        assert!(take(&sent).is_empty());
    }

    #[test]
    fn clicking_again_waits_for_the_pending_children() {
        let (_ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![child(1, "Window", true)], 100));
        inspector.element_clicked(0);
        assert_eq!(take(&sent).len(), 1);
        inspector.element_clicked(0);
        assert!(take(&sent).is_empty());
    }

    #[test]
    fn a_failed_compile_after_the_preview_ended_says_so() {
        let (ui, mut inspector, _sent) = loaded();
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        inspector.handle_event(DebuggerEvent::Notification(
            PreviewToDebuggerNotification::Reloaded { success: false },
        ));
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), DebuggerTreeStatus::CompileFailed);
    }

    #[test]
    fn a_failed_compile_keeps_the_status_of_a_running_preview() {
        let (ui, mut inspector, _sent) = loaded();
        inspector.handle_event(DebuggerEvent::Notification(
            PreviewToDebuggerNotification::Reloaded { success: false },
        ));
        send_reloaded(&mut inspector);
        notify(
            &mut inspector,
            100,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                removed: vec![handle(1)],
                ..Default::default()
            }),
        );
        assert!(rows(&ui).is_empty());
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), DebuggerTreeStatus::Loaded);
    }

    /// `child` with the handle a reload gives it.
    fn reloaded(index: u64, type_name: &str, has_children: bool) -> proto::ElementChild {
        proto::ElementChild {
            handle: Some(handle(index + 10)),
            ..child(index, type_name, has_children)
        }
    }

    /// Replaces the roots like a successful reload does.
    fn reload_roots(inspector: &mut Inspector, old: Vec<Handle>, new: Vec<proto::ElementChild>) {
        send_reloaded(inspector);
        replace_roots(inspector, old, new);
    }

    fn replace_roots(inspector: &mut Inspector, old: Vec<Handle>, new: Vec<proto::ElementChild>) {
        notify(
            inspector,
            100,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                removed: old,
                inserted: vec![proto::InsertedChildren { after: None, children: new }],
                ..Default::default()
            }),
        );
    }

    fn reload(inspector: &mut Inspector) {
        reload_roots(inspector, vec![handle(1)], vec![reloaded(1, "Window", true)]);
    }

    /// The requests other than unsubscribing, which forgetting the old elements sends.
    fn take_subscribing(sent: &Sent) -> Vec<(u64, request_to_aut::Msg)> {
        take(sent)
            .into_iter()
            .filter(|(_, request)| !matches!(request, request_to_aut::Msg::RequestUnsubscribe(_)))
            .collect()
    }

    #[test]
    fn a_reload_keeps_the_expanded_elements_expanded() {
        let (ui, mut inspector, sent) = loaded();
        reload(&mut inspector);
        let requests: [_; 1] = take_subscribing(&sent).try_into().unwrap();
        let [(children_id, request_to_aut::Msg::RequestGetElementChildren(request))] = requests
        else {
            panic!("Expected a children request");
        };
        assert_eq!(request.element_handle, Some(handle(11)));
        respond(
            &mut inspector,
            children_id,
            children(vec![reloaded(2, "Button", false), reloaded(3, "Text", false)], 201),
        );
        assert_eq!(
            rows(&ui).iter().map(|row| (row.0.as_str(), row.1)).collect::<Vec<_>>(),
            [("Window window-1", 0), ("Button button-2", 1), ("Text text-3", 1)]
        );
    }

    #[test]
    fn a_reload_waits_for_the_roots_to_be_replaced() {
        let (_ui, mut inspector, sent) = loaded();
        send_reloaded(&mut inspector);
        notify(
            &mut inspector,
            100,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                updated: vec![child(1, "Window", true)],
                ..Default::default()
            }),
        );
        replace_roots(&mut inspector, vec![handle(1)], vec![reloaded(1, "Window", true)]);
        let requests: [_; 1] = take_subscribing(&sent).try_into().unwrap();
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] = requests else {
            panic!("Expected a children request");
        };
        assert_eq!(request.element_handle, Some(handle(11)));
    }

    #[test]
    fn the_end_of_a_children_subscription_collapses_without_fetching_them_again() {
        let (ui, mut inspector, sent) = loaded();
        notify(&mut inspector, 101, subscription_notification::Msg::Ended(Default::default()));
        assert!(take(&sent).is_empty());
        assert_eq!(rows(&ui), [("Window window-1".into(), 0, true)]);
    }

    #[test]
    fn a_reload_keeps_collapsed_elements_collapsed() {
        let (ui, mut inspector, sent) = loaded();
        inspector.element_clicked(0);
        reload(&mut inspector);
        assert!(take_subscribing(&sent).is_empty());
        assert_eq!(rows(&ui).len(), 1);
    }

    #[test]
    fn a_reload_selects_the_selected_element_again() {
        let (ui, mut inspector, sent) = loaded();
        inspector.element_clicked(2);
        take_properties(&sent);
        reload(&mut inspector);
        let [(children_id, _)] = take_subscribing(&sent).try_into().unwrap();
        respond(
            &mut inspector,
            children_id,
            children(vec![reloaded(2, "Button", false), reloaded(3, "Text", false)], 201),
        );
        assert_eq!(rows(&ui)[2], ("Text text-3".into(), 1, true));
        let [(_, element)] = take_properties(&sent).try_into().unwrap();
        assert_eq!(element, handle(13));
    }

    #[test]
    fn a_new_preview_starts_collapsed() {
        let (ui, mut inspector, sent) = loaded();
        inspector.element_clicked(2);
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        send_reloaded(&mut inspector);
        let [(roots_id, _)] = take_subscribing(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![reloaded(1, "Window", true)], 200));
        assert!(take_subscribing(&sent).is_empty());
        assert_eq!(rows(&ui), [("Window window-1".into(), 0, false)]);
    }

    fn repeated(index: u64) -> proto::ElementChild {
        proto::ElementChild { handle: Some(handle(index)), ..child(0, "Row", true) }
    }

    /// Loads a `Row` root and expands it, then inserts a `Row` with the same id before it.
    fn loaded_with_a_repeated_element_inserted_before() -> (DebuggerUi, Inspector, Rc<Sent>) {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![repeated(1)], 100));
        inspector.element_clicked(0);
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, children_id, children(vec![child(3, "Text", false)], 101));
        notify(
            &mut inspector,
            100,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                inserted: vec![proto::InsertedChildren {
                    after: None,
                    children: vec![repeated(2)],
                }],
                ..Default::default()
            }),
        );
        (ui, inspector, sent)
    }

    #[test]
    fn a_reload_expands_the_element_that_moved_behind_a_repeated_sibling() {
        let (_ui, mut inspector, sent) = loaded_with_a_repeated_element_inserted_before();
        reload_roots(&mut inspector, vec![handle(2), handle(1)], vec![repeated(12), repeated(11)]);
        let requests: [_; 1] = take_subscribing(&sent).try_into().unwrap();
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] = requests else {
            panic!("Expected a children request");
        };
        assert_eq!(request.element_handle, Some(handle(11)));
    }

    #[test]
    fn a_reload_selects_the_element_that_moved_behind_a_repeated_sibling() {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![repeated(1)], 100));
        inspector.element_clicked(0);
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, children_id, children(vec![child(3, "Text", false)], 101));
        inspector.element_clicked(1);
        notify(
            &mut inspector,
            100,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                inserted: vec![proto::InsertedChildren {
                    after: None,
                    children: vec![repeated(2)],
                }],
                ..Default::default()
            }),
        );
        reload_roots(&mut inspector, vec![handle(2), handle(1)], vec![repeated(12), repeated(11)]);
        let [(children_id, _)] = take_subscribing(&sent).try_into().unwrap();
        respond(&mut inspector, children_id, children(vec![reloaded(3, "Text", false)], 201));
        assert_eq!(rows(&ui)[2], ("Text text-3".into(), 1, true));
    }

    #[test]
    fn collapsing_the_element_that_moved_behind_a_repeated_sibling_forgets_its_path() {
        let (ui, mut inspector, sent) = loaded_with_a_repeated_element_inserted_before();
        inspector.element_clicked(1);
        assert_eq!(rows(&ui).len(), 2);
        reload_roots(&mut inspector, vec![handle(2), handle(1)], vec![repeated(12), repeated(11)]);
        assert!(take_subscribing(&sent).is_empty());
    }

    #[test]
    fn a_reload_restores_the_descendants_of_an_element_that_moves_while_it_restores() {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![repeated(1)], 100));
        inspector.element_clicked(0);
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, children_id, children(vec![child(3, "Text", true)], 101));
        inspector.element_clicked(1);
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, children_id, children(vec![child(4, "Image", false)], 102));

        reload_roots(&mut inspector, vec![handle(1)], vec![repeated(11)]);
        let [(children_id, _)] = take_subscribing(&sent).try_into().unwrap();
        notify(
            &mut inspector,
            100,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                inserted: vec![proto::InsertedChildren {
                    after: None,
                    children: vec![repeated(12)],
                }],
                ..Default::default()
            }),
        );
        respond(&mut inspector, children_id, children(vec![reloaded(3, "Text", true)], 201));

        let requests: [_; 1] = take_subscribing(&sent).try_into().unwrap();
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] = requests else {
            panic!("Expected a children request");
        };
        assert_eq!(request.element_handle, Some(handle(13)));
        assert_eq!(rows(&ui)[2], ("Text text-3".into(), 1, true));
    }

    /// Loads two `Row` roots with the same id, as a repeater makes them.
    fn loaded_with_repeated_roots() -> (DebuggerUi, Inspector, Rc<Sent>) {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![repeated(1), repeated(2)], 100));
        (ui, inspector, sent)
    }

    fn remove_root(inspector: &mut Inspector, removed: Handle) {
        notify(
            inspector,
            100,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                removed: vec![removed],
                ..Default::default()
            }),
        );
    }

    #[test]
    fn a_removed_element_is_not_selected_through_the_sibling_that_takes_its_path() {
        let (ui, mut inspector, sent) = loaded_with_repeated_roots();
        inspector.element_clicked(0);
        take(&sent);
        remove_root(&mut inspector, handle(1));
        assert_eq!(rows(&ui), [("Row row-0".into(), 0, false)]);
        reload_roots(&mut inspector, vec![handle(2)], vec![repeated(12)]);
        assert!(rows(&ui).iter().all(|row| !row.2));
    }

    #[test]
    fn a_removed_element_is_not_expanded_through_the_sibling_that_takes_its_path() {
        let (_ui, mut inspector, sent) = loaded_with_repeated_roots();
        inspector.element_clicked(0);
        take(&sent);
        remove_root(&mut inspector, handle(1));
        assert!(take_subscribing(&sent).is_empty());
        reload_roots(&mut inspector, vec![handle(2)], vec![repeated(12)]);
        assert!(take_subscribing(&sent).is_empty());
    }

    #[test]
    fn a_removed_element_is_forgotten_after_a_reload_that_only_inserts_the_roots() {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(Vec::new(), 100));
        reload_roots(&mut inspector, Vec::new(), vec![repeated(1), repeated(2)]);
        inspector.element_clicked(0);
        take(&sent);
        remove_root(&mut inspector, handle(1));
        reload_roots(&mut inspector, vec![handle(2)], vec![repeated(12)]);
        assert!(rows(&ui).iter().all(|row| !row.2));
    }

    #[test]
    fn the_preview_ending_clears_the_tree() {
        let (ui, mut inspector, _sent) = loaded();
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        assert!(rows(&ui).is_empty());
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), DebuggerTreeStatus::NotRunning);
    }

    #[test]
    fn the_preview_highlights_the_hovered_or_else_the_selected_element() {
        let (_ui, mut inspector, sent) = loaded();
        assert_eq!(take_highlights(&sent), [Some(1)]);

        inspector.element_hovered(Some(1));
        inspector.element_hovered(Some(2));
        assert_eq!(take_highlights(&sent), [Some(2), Some(3)]);

        inspector.element_hovered(None);
        assert_eq!(take_highlights(&sent), [Some(1)]);
        inspector.element_clicked(2);
        assert_eq!(take_highlights(&sent), [Some(3)]);
    }

    #[test]
    fn removing_the_hovered_row_highlights_the_row_that_moves_under_the_pointer() {
        let (_ui, mut inspector, sent) = loaded();
        inspector.element_hovered(Some(1));
        take_highlights(&sent);
        let remove = |handles| {
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                removed: handles,
                ..Default::default()
            })
        };
        notify(&mut inspector, 101, remove(vec![handle(2)]));
        assert_eq!(take_highlights(&sent), [Some(3)]);
        notify(&mut inspector, 101, remove(vec![handle(3)]));
        assert_eq!(take_highlights(&sent), [Some(1)], "No row is under the pointer");
    }

    #[test]
    fn hovering_highlights_even_an_element_the_preview_already_highlights() {
        let (_ui, mut inspector, sent) = loaded();
        take_highlights(&sent);
        inspector.element_hovered(Some(0));
        assert_eq!(take_highlights(&sent), [Some(1)]);
    }

    #[test]
    fn hiding_the_window_removes_the_highlight() {
        let (_ui, mut inspector, sent) = loaded();
        inspector.element_hovered(Some(1));
        take_highlights(&sent);
        inspector.set_visible(false);
        assert_eq!(take_highlights(&sent), [None]);
    }

    #[test]
    fn hiding_the_window_ends_every_subscription() {
        let (ui, mut inspector, sent) = loaded_with_properties();
        take(&sent);
        inspector.set_visible(false);
        let mut unsubscribed = unsubscribed(&sent);
        unsubscribed.sort();
        assert_eq!(unsubscribed, [100, 101, 150]);
        assert!(rows(&ui).is_empty());
        assert_eq!(properties_status(&ui), DebuggerPropertiesStatus::NotSelected);
    }

    #[test]
    fn showing_the_window_expands_and_selects_the_elements_again() {
        let (ui, mut inspector, sent) = loaded();
        inspector.element_clicked(2);
        inspector.set_visible(false);
        take(&sent);
        take_properties(&sent);
        take_highlights(&sent);

        inspector.set_visible(true);
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![child(1, "Window", true)], 200));
        let [(children_id, _)] = take(&sent).try_into().unwrap();
        respond(
            &mut inspector,
            children_id,
            children(vec![child(2, "Button", false), child(3, "Text", false)], 201),
        );
        assert_eq!(rows(&ui)[2], ("Text text-3".into(), 1, true));
        let [(_, element)] = take_properties(&sent).try_into().unwrap();
        assert_eq!(element, handle(3));
        assert_eq!(take_highlights(&sent), [Some(3)]);
    }

    #[test]
    fn a_response_while_hidden_ends_its_subscription() {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        inspector.set_visible(false);
        respond(&mut inspector, roots_id, children(vec![child(1, "Window", true)], 100));
        assert_eq!(unsubscribed(&sent), [100]);
        assert!(rows(&ui).is_empty());
    }

    #[test]
    fn showing_the_window_fetches_the_roots_once() {
        let (_ui, mut inspector, sent) = loaded();
        inspector.set_visible(false);
        take(&sent);
        send_reloaded(&mut inspector);
        assert!(take(&sent).is_empty());
        inspector.set_visible(true);
        inspector.set_visible(false);
        inspector.set_visible(true);
        let requests = take_subscribing(&sent);
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] = requests.as_slice()
        else {
            panic!("Expected one roots request");
        };
        assert_eq!(request.element_handle, None);
    }

    #[test]
    fn showing_the_window_fetches_the_roots_that_failed_to_load() {
        let (_ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        inspector.handle_event(DebuggerEvent::Message {
            id: roots_id,
            message: PreviewToDebuggerMessage::SystemTestResponse(Err("No preview".into())),
        });
        inspector.set_visible(false);
        inspector.set_visible(true);
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] =
            <[_; 1]>::try_from(take(&sent)).unwrap()
        else {
            panic!("Expected a roots request");
        };
        assert_eq!(request.element_handle, None);
    }

    #[test]
    fn showing_the_window_after_the_preview_ended_fetches_nothing() {
        let (ui, mut inspector, sent) = loaded();
        inspector.set_visible(false);
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        take(&sent);
        inspector.set_visible(true);
        assert!(take(&sent).is_empty());
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), DebuggerTreeStatus::NotRunning);
    }

    #[test]
    fn a_failed_compile_while_hidden_after_the_preview_ended_says_so() {
        let (ui, mut inspector, sent) = loaded();
        inspector.set_visible(false);
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        inspector.handle_event(DebuggerEvent::Notification(
            PreviewToDebuggerNotification::Reloaded { success: false },
        ));
        take(&sent);
        inspector.set_visible(true);
        assert!(take(&sent).is_empty());
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), DebuggerTreeStatus::CompileFailed);
    }

    #[test]
    fn a_failed_compile_while_hidden_keeps_fetching_the_running_preview() {
        let (ui, mut inspector, sent) = loaded();
        inspector.set_visible(false);
        inspector.handle_event(DebuggerEvent::Notification(
            PreviewToDebuggerNotification::Reloaded { success: false },
        ));
        take(&sent);
        inspector.set_visible(true);
        let requests = take_subscribing(&sent);
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] = requests.as_slice()
        else {
            panic!("Expected one roots request");
        };
        assert_eq!(request.element_handle, None);
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), DebuggerTreeStatus::Loading);
    }

    #[test]
    fn the_preview_ending_removes_the_highlight() {
        let (_ui, mut inspector, sent) = loaded();
        take_highlights(&sent);
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        assert_eq!(take_highlights(&sent), [None]);
    }

    fn take_inspect_modes(sent: &Sent) -> Vec<bool> {
        std::mem::take(&mut sent.inspect_modes.borrow_mut())
    }

    fn inspecting(ui: &DebuggerUi) -> bool {
        ui.global::<DebuggerApi>().get_inspecting()
    }

    fn send_notification(inspector: &mut Inspector, notification: PreviewToDebuggerNotification) {
        inspector.handle_event(DebuggerEvent::Notification(notification));
    }

    fn inspect_selected(inspector: &mut Inspector, index: u64) {
        send_notification(
            inspector,
            PreviewToDebuggerNotification::InspectSelected {
                handle: handle(index).into(),
                source: None,
            },
        );
    }

    /// `text_expanded` with the `Text` collapsed.
    fn text_collapsed() -> (DebuggerUi, Inspector, Rc<Sent>) {
        let (ui, mut inspector, sent) = text_expanded();
        inspector.element_clicked(2);
        inspector.element_clicked(0);
        inspector.element_clicked(0);
        take(&sent);
        take_properties(&sent);
        (ui, inspector, sent)
    }

    fn ancestors_requested(sent: &Sent) -> Handle {
        let [(_, request_to_aut::Msg::RequestGetElementAncestors(request))] =
            <[_; 1]>::try_from(take(sent)).unwrap()
        else {
            panic!("Expected an ancestors request");
        };
        request.element_handle.unwrap()
    }

    fn ancestors(handles: Vec<Handle>) -> aut_response::Msg {
        aut_response::Msg::Elements(proto::ElementsResponse { element_handles: handles })
    }

    #[test]
    fn the_inspect_button_toggles_inspect_mode() {
        let (ui, mut inspector, sent) = loaded();
        assert!(ui.global::<DebuggerApi>().get_can_inspect());
        inspector.inspect_toggled();
        assert!(inspecting(&ui));
        inspector.inspect_toggled();
        assert!(!inspecting(&ui));
        assert_eq!(take_inspect_modes(&sent), [true, false]);
    }

    #[test]
    fn inspecting_needs_a_loaded_tree() {
        let (ui, mut inspector, sent) = inspector();
        assert!(!ui.global::<DebuggerApi>().get_can_inspect());
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        inspector.handle_event(DebuggerEvent::Message {
            id: roots_id,
            message: PreviewToDebuggerMessage::SystemTestResponse(Err("No preview".into())),
        });
        assert!(!ui.global::<DebuggerApi>().get_can_inspect());
        inspector.inspect_toggled();
        assert!(take_inspect_modes(&sent).is_empty());

        send_reloaded(&mut inspector);
        assert!(!ui.global::<DebuggerApi>().get_can_inspect());
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(&mut inspector, roots_id, children(vec![child(1, "Window", true)], 100));
        assert!(ui.global::<DebuggerApi>().get_can_inspect());
    }

    #[test]
    fn inspecting_needs_debug_info() {
        let (ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(
            &mut inspector,
            roots_id,
            aut_response::Msg::GetElementChildrenResponse(proto::GetElementChildrenResponse {
                children: vec![child(1, "Window", true)],
                truncated: false,
                debug_info_available: false,
                subscription_id: 100,
            }),
        );
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), DebuggerTreeStatus::NoDebugInfo);
        assert!(!ui.global::<DebuggerApi>().get_can_inspect());
        inspector.inspect_toggled();
        assert!(take_inspect_modes(&sent).is_empty());
    }

    #[test]
    fn the_preview_leaving_inspect_mode_turns_the_button_off() {
        let (ui, mut inspector, sent) = loaded();
        inspector.inspect_toggled();
        send_notification(&mut inspector, PreviewToDebuggerNotification::InspectModeLeft);
        assert!(!inspecting(&ui));
        assert_eq!(take_inspect_modes(&sent), [true]);
    }

    #[test]
    fn inspect_mode_stays_on_after_a_selection() {
        let (ui, mut inspector, sent) = text_collapsed();
        inspector.inspect_toggled();
        inspect_selected(&mut inspector, 4);
        assert!(inspecting(&ui));
        assert!(take(&sent).is_empty());
        assert_eq!(inspector.tree.selected(), Some(handle(4)));
        assert_eq!(rows(&ui)[3], ("Image image-4".into(), 2, true));

        inspect_selected(&mut inspector, 2);
        assert!(inspecting(&ui));
        assert_eq!(inspector.tree.selected(), Some(handle(2)));

        inspector.inspect_toggled();
        assert!(!inspecting(&ui));
        assert_eq!(take_inspect_modes(&sent), [true, false]);
    }

    #[test]
    fn the_preview_ending_turns_inspect_mode_off() {
        let (ui, mut inspector, sent) = loaded();
        inspector.inspect_toggled();
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        assert!(!inspecting(&ui));
        assert!(!ui.global::<DebuggerApi>().get_can_inspect());
        inspector.inspect_toggled();
        assert_eq!(take_inspect_modes(&sent), [true]);
    }

    #[test]
    fn inspect_mode_lasts_across_reloads() {
        let (ui, mut inspector, sent) = loaded();
        inspector.inspect_toggled();
        send_reloaded(&mut inspector);
        assert!(inspecting(&ui));
        send_notification(
            &mut inspector,
            PreviewToDebuggerNotification::Reloaded { success: false },
        );
        assert!(inspecting(&ui));
        assert_eq!(take_inspect_modes(&sent), [true]);
    }

    #[test]
    fn inspect_mode_can_be_left_without_a_loaded_tree() {
        let (ui, mut inspector, sent) = loaded();
        inspector.inspect_toggled();
        notify(&mut inspector, 100, subscription_notification::Msg::Ended(Default::default()));
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        respond(
            &mut inspector,
            roots_id,
            aut_response::Msg::GetElementChildrenResponse(proto::GetElementChildrenResponse {
                children: vec![child(1, "Window", true)],
                truncated: false,
                debug_info_available: false,
                subscription_id: 102,
            }),
        );
        assert!(!ui.global::<DebuggerApi>().get_can_inspect());
        inspector.inspect_toggled();
        assert!(!inspecting(&ui));
        assert_eq!(take_inspect_modes(&sent), [true, false]);
    }

    #[test]
    fn hiding_the_window_leaves_inspect_mode() {
        let (ui, mut inspector, sent) = loaded();
        inspector.inspect_toggled();
        inspector.set_visible(false);
        assert!(!inspecting(&ui));
        assert_eq!(take_inspect_modes(&sent), [true, false]);
        inspector.set_visible(true);
        inspector.set_visible(false);
        assert!(take_inspect_modes(&sent).is_empty());
    }

    #[test]
    fn picking_an_element_in_the_tree_selects_and_shows_it() {
        let (ui, mut inspector, sent) = text_collapsed();
        assert_eq!(rows(&ui).len(), 3);
        inspect_selected(&mut inspector, 4);
        assert!(take(&sent).is_empty());
        assert_eq!(
            rows(&ui),
            [
                ("Window window-1".into(), 0, false),
                ("Button button-2".into(), 1, false),
                ("Text text-3".into(), 1, false),
                ("Image image-4".into(), 2, true),
            ]
        );
        let [(_, element)] = take_properties(&sent).try_into().unwrap();
        assert_eq!(element, handle(4));
    }

    /// `loaded` with an element picked below the `Image` child of the `Text`,
    /// and its ancestors received, so the children of the `Text` are requested.
    fn revealing() -> (DebuggerUi, Inspector, Rc<Sent>, u64) {
        let (ui, mut inspector, sent) = loaded();
        take_properties(&sent);
        change_window_children(
            &mut inspector,
            proto::ElementChildrenChanged {
                updated: vec![child(3, "Text", true)],
                ..Default::default()
            },
        );
        inspect_selected(&mut inspector, 5);
        assert_eq!(ancestors_requested(&sent), handle(5));
        let ancestors_id = inspector.next_id - 1;
        respond(&mut inspector, ancestors_id, ancestors(vec![handle(1), handle(3), handle(4)]));
        let text_id = inspector.next_id - 1;
        assert_eq!(children_requested(&sent), Some(handle(3)));
        (ui, inspector, sent, text_id)
    }

    #[test]
    fn picking_an_element_fetches_the_levels_above_it() {
        let (ui, mut inspector, sent, text_id) = revealing();
        respond(&mut inspector, text_id, children(vec![child(4, "Image", true)], 102));
        assert_eq!(children_requested(&sent), Some(handle(4)));
        assert_eq!(inspector.tree.selected(), Some(handle(1)), "The element isn't selected yet");

        let image_id = inspector.next_id - 1;
        respond(&mut inspector, image_id, children(vec![child(5, "Path", false)], 103));
        assert_eq!(rows(&ui)[4], ("Path path-5".into(), 3, true));
        let [(_, element)] = take_properties(&sent).try_into().unwrap();
        assert_eq!(element, handle(5));
    }

    #[test]
    fn a_row_click_cancels_revealing() {
        let (ui, mut inspector, sent, text_id) = revealing();
        inspector.element_clicked(1);
        respond(&mut inspector, text_id, children(vec![child(4, "Image", true)], 102));
        assert!(take(&sent).is_empty());
        assert_eq!(rows(&ui)[1], ("Button button-2".into(), 1, true));
    }

    #[test]
    fn a_reload_cancels_revealing() {
        let (_ui, mut inspector, sent, text_id) = revealing();
        send_reloaded(&mut inspector);
        respond(&mut inspector, text_id, children(vec![child(4, "Image", true)], 102));
        assert!(take(&sent).is_empty());
    }

    #[test]
    fn a_failed_children_request_ends_revealing() {
        let (_ui, mut inspector, sent, text_id) = revealing();
        inspector.handle_event(DebuggerEvent::Message {
            id: text_id,
            message: PreviewToDebuggerMessage::SystemTestResponse(Err("Destroyed".into())),
        });
        notify(
            &mut inspector,
            999,
            subscription_notification::Msg::PropertiesChanged(Default::default()),
        );
        assert!(take(&sent).is_empty(), "The children aren't requested again");
    }

    #[test]
    fn a_failed_ancestors_request_leaves_the_tree_as_is() {
        let (ui, mut inspector, sent) = text_collapsed();
        let before = rows(&ui);
        inspect_selected(&mut inspector, 5);
        ancestors_requested(&sent);
        inspector.handle_event(DebuggerEvent::Message {
            id: inspector.next_id - 1,
            message: PreviewToDebuggerMessage::SystemTestResponse(Err("Destroyed".into())),
        });
        assert_eq!(rows(&ui), before);
        assert!(take(&sent).is_empty());
        assert!(take_properties(&sent).is_empty());
    }

    #[test]
    fn revealed_ancestors_expand_again_after_a_reload() {
        let (ui, mut inspector, sent) = text_collapsed();
        inspect_selected(&mut inspector, 4);
        reload(&mut inspector);
        let [(children_id, _)] = take_subscribing(&sent).try_into().unwrap();
        respond(
            &mut inspector,
            children_id,
            children(vec![reloaded(2, "Button", false), reloaded(3, "Text", true)], 201),
        );
        assert_eq!(children_requested_subscribing(&sent), Some(handle(13)));
        assert_eq!(rows(&ui).len(), 3);
    }

    fn children_requested_subscribing(sent: &Sent) -> Option<Handle> {
        let [(_, request_to_aut::Msg::RequestGetElementChildren(request))] =
            <[_; 1]>::try_from(take_subscribing(sent)).unwrap()
        else {
            panic!("Expected a children request");
        };
        request.element_handle
    }
}
