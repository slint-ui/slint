// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore unfetched

mod element_tree;

use std::collections::HashMap;
use std::rc::Rc;

use element_tree::{ElementTree, Expansion};
use i_slint_backend_testing::systest::proto::{
    self, Handle, aut_response, request_to_aut, subscription_notification,
};
use i_slint_editor_preview::springboard::DebuggerEvent;
use i_slint_live_preview::protocol::{
    DebuggerToPreviewMessage, DebuggerToPreviewNotification, PreviewToDebuggerMessage,
    PreviewToDebuggerNotification, SystemTestMessage,
};
use prost::Message as _;
use slint::{ComponentHandle, SharedString};

use crate::preview::ui::{DebuggerApi, DebuggerUi};

/// Sends a request with its `id` to the preview.
pub type RequestSender = Box<dyn Fn(u64, DebuggerToPreviewMessage)>;
pub type NotificationSender = Box<dyn Fn(DebuggerToPreviewNotification)>;

#[derive(PartialEq)]
enum Request {
    Children(Option<Handle>),
    Unsubscribe,
}

/// What a subscription observes. `Children(None)` observes the window roots.
#[derive(Clone, Copy, PartialEq)]
enum Subscription {
    Children(Option<Handle>),
}

/// Shows the element tree of the running preview.
/// It fetches the children of an element when the user first expands it,
/// and keeps what it fetched up to date through system-testing subscriptions.
/// The preview highlights the hovered element, or the selected one when none is hovered.
/// The code editor's highlight replaces the debugger's, and hovering takes it back.
/// Other changes send the highlight only when it differs, to leave the editor's in place.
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
}

impl Inspector {
    pub fn new(ui: &DebuggerUi, send: RequestSender, notify: NotificationSender) -> Self {
        let tree = Rc::new(ElementTree::default());
        ui.global::<DebuggerApi>().set_elements(tree.clone().into());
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
            }) if !self.has_roots_subscription()
                && !self.is_requested(&Request::Children(None)) =>
            {
                self.fetch_roots()
            }
            DebuggerEvent::Notification(PreviewToDebuggerNotification::Reloaded {
                success: false,
            }) if !self.has_roots_subscription() => {
                self.set_tree_status("The preview failed to compile.")
            }
            DebuggerEvent::PreviewEnded => {
                self.reset();
                self.set_tree_status("The preview isn't running.");
            }
            _ => {}
        }
        self.update_highlight();
    }

    pub fn element_clicked(&mut self, row: usize) {
        let Some(handle) = self.tree.handle_at(row) else { return };
        self.tree.select(handle);
        match self.tree.expansion(handle) {
            Some(Expansion::Expanded) => {
                let forgotten = self.tree.collapse(handle);
                self.children_forgotten(forgotten);
            }
            Some(Expansion::Collapsed) => self.tree.expand(handle),
            Some(Expansion::Unfetched) if !self.is_requested(&Request::Children(Some(handle))) => {
                self.fetch_children(handle)
            }
            Some(Expansion::Unfetched | Expansion::Leaf) | None => {}
        }
        self.update_highlight();
    }

    fn set_tree_status(&self, status: impl Into<SharedString>) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<DebuggerApi>().set_tree_status(status.into());
        }
    }

    /// Highlights the element under the pointer, even if the preview already highlights it.
    pub fn element_hovered(&mut self, row: Option<usize>) {
        self.hovered_row = row;
        self.send_highlight();
    }

    /// Removes the highlight from the preview while the window is hidden.
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        self.hovered_row = None;
        self.send_highlight();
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
        self.request(
            Request::Children(Some(handle)),
            request_to_aut::Msg::RequestGetElementChildren(proto::RequestGetElementChildren {
                element_handle: Some(handle),
            }),
        );
    }

    fn fetch_roots(&mut self) {
        self.set_tree_status("Loading…");
        self.request(
            Request::Children(None),
            request_to_aut::Msg::RequestGetElementChildren(Default::default()),
        );
    }

    /// Forgets every element, and leaves the preview's subscriptions to end with it.
    fn reset(&mut self) {
        self.requests.clear();
        self.subscriptions.clear();
        self.tree.clear();
    }

    fn request(&mut self, request: Request, message: request_to_aut::Msg) {
        let id = self.next_id;
        self.next_id += 1;
        self.requests.insert(id, request);
        let encoded = proto::RequestToAut { msg: Some(message) }.encode_to_vec();
        (self.send)(id, DebuggerToPreviewMessage::SystemTestRequest(SystemTestMessage(encoded)));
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
            (Request::Unsubscribe, _) => {}
            (Request::Children(None), Err(error)) => self.set_tree_status(error),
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
            tracing::warn!("The debugger shows only some children of {parent:?}");
        }
        if parent.is_some_and(|parent| !self.tree.contains(parent)) {
            if response.subscription_id != 0 {
                self.unsubscribe(response.subscription_id);
            }
            return;
        }
        if parent.is_none() {
            self.set_tree_status(if !response.debug_info_available {
                "The preview was built without debug info."
            } else {
                "No window shows a component."
            });
        }
        let forgotten = self.tree.set_children(parent, response.children, response.truncated);
        self.children_forgotten(forgotten);
        if response.subscription_id != 0 {
            self.subscribe(response.subscription_id, Subscription::Children(parent));
        }
    }

    fn notified(&mut self, notification: proto::SubscriptionNotification) {
        let Some(&target) = self.subscriptions.get(&notification.subscription_id) else { return };
        match (target, notification.msg) {
            (
                Subscription::Children(parent),
                Some(subscription_notification::Msg::ChildrenChanged(change)),
            ) => {
                let forgotten = self.tree.children_changed(parent, change);
                self.children_forgotten(forgotten);
            }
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

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use slint::Model;

    use super::*;

    struct Sent {
        requests: RefCell<Vec<(u64, request_to_aut::Msg)>>,
        /// The handle index of each `HighlightItem`.
        highlights: RefCell<Vec<Option<u64>>>,
    }

    fn inspector() -> (DebuggerUi, Inspector, Rc<Sent>) {
        i_slint_backend_testing::init_no_event_loop();
        let ui = DebuggerUi::new().unwrap();
        let sent = Rc::new(Sent { requests: Default::default(), highlights: Default::default() });
        let sink = sent.clone();
        let send = Box::new(move |id, message| {
            let DebuggerToPreviewMessage::SystemTestRequest(request) = message;
            let request = proto::RequestToAut::decode(request.0.as_slice()).unwrap();
            sink.requests.borrow_mut().push((id, request.msg.unwrap()));
        });
        let sink = sent.clone();
        let notify = Box::new(move |notification| match notification {
            DebuggerToPreviewNotification::HighlightItem { handle } => {
                sink.highlights.borrow_mut().push(handle.map(|handle| handle.index));
            }
            other => panic!("Unexpected notification {other:?}"),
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
        assert!(ui.global::<DebuggerApi>().get_elements().row_data(1).unwrap().has_children);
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
        take(&sent);
        notify(
            &mut inspector,
            101,
            subscription_notification::Msg::ChildrenChanged(proto::ElementChildrenChanged {
                removed: vec![handle(2)],
                ..Default::default()
            }),
        );
        assert!(rows(&ui).iter().all(|row| !row.2));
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
        let (_ui, mut inspector, sent) = inspector();
        let [(roots_id, _)] = take(&sent).try_into().unwrap();
        inspector.handle_event(DebuggerEvent::Message {
            id: roots_id,
            message: PreviewToDebuggerMessage::SystemTestResponse(Err("No preview".into())),
        });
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
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), "The preview failed to compile.");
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
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), "No window shows a component.");
    }

    #[test]
    fn the_preview_ending_clears_the_tree() {
        let (ui, mut inspector, _sent) = loaded();
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        assert!(rows(&ui).is_empty());
        assert_eq!(ui.global::<DebuggerApi>().get_tree_status(), "The preview isn't running.");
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
        inspector.element_clicked(2);
        assert_eq!(take_highlights(&sent), [None]);
        inspector.set_visible(true);
        assert_eq!(take_highlights(&sent), [Some(3)], "The selection is highlighted again");
    }

    #[test]
    fn the_preview_ending_removes_the_highlight() {
        let (_ui, mut inspector, sent) = loaded();
        take_highlights(&sent);
        inspector.handle_event(DebuggerEvent::PreviewEnded);
        assert_eq!(take_highlights(&sent), [None]);
    }
}
