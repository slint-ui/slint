// Copyright © 2026 Klarälvdalens Datakonsult AB, a KDAB Group company <info@kdab.com>, author Nathan Collins <nathan.collins@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

mod console;
mod inspector;

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use i_slint_editor_preview as editor_preview;
use slint::ComponentHandle;

use crate::preview::ui::{DebuggerApi, DebuggerUi, EditorUi, Preview};
use crate::{DebuggerEvents, EditorToSessionMessage};
use console::ConsolePane;
use inspector::Inspector;

pub fn connect(
    editor_ui: &EditorUi,
    session: crossbeam_channel::Sender<EditorToSessionMessage>,
    mut events: DebuggerEvents,
    open: bool,
) {
    let debugger = Rc::new(DebuggerWindow::new(session));
    let inspector = debugger.inspector.clone();
    let console = debugger.console.clone();
    let spawned = slint::spawn_local(async move {
        while let Some(event) = events.recv().await {
            console.borrow_mut().handle_event(&event);
            if let Some(inspector) = inspector.borrow_mut().as_mut() {
                inspector.handle_event(event);
            }
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("The Slint Debugger can't receive events from the preview: {err}");
    }
    close_with_editor(editor_ui, debugger.clone());
    editor_ui.on_show_debugger(move || {
        if let Err(err) = debugger.show() {
            tracing::warn!("Failed to show the Slint Debugger window: {err}");
        }
    });
    editor_ui.set_debugger_available(true);
    if open {
        editor_ui.invoke_show_debugger();
    }
}

struct DebuggerWindow {
    ui: OnceCell<DebuggerUi>,
    inspector: Rc<RefCell<Option<Inspector>>>,
    console: Rc<RefCell<ConsolePane>>,
    session: crossbeam_channel::Sender<EditorToSessionMessage>,
}

impl DebuggerWindow {
    fn new(session: crossbeam_channel::Sender<EditorToSessionMessage>) -> Self {
        Self {
            ui: OnceCell::new(),
            inspector: Default::default(),
            console: Rc::new(RefCell::new(ConsolePane::new(
                crate::preview::ui::diagnostics::project_root,
            ))),
            session,
        }
    }

    fn show(&self) -> Result<&DebuggerUi, slint::PlatformError> {
        let ui = match self.ui.get() {
            Some(ui) => ui,
            None => {
                let ui = create(&self.session)?;
                let request_sender = self.session.clone();
                let send = Box::new(move |id, message| {
                    request_sender.send(EditorToSessionMessage::Debugger { id, message }).ok();
                });
                let notification_sender = self.session.clone();
                let notify = Box::new(move |notification| {
                    notification_sender
                        .send(EditorToSessionMessage::DebuggerNotification(notification))
                        .ok();
                });
                *self.inspector.borrow_mut() = Some(Inspector::new(&ui, send, notify));
                console::attach(&self.console, &ui);
                let inspector = Rc::downgrade(&self.inspector);
                ui.global::<DebuggerApi>().on_element_clicked(move |row| {
                    let (Some(inspector), Ok(row)) = (inspector.upgrade(), usize::try_from(row))
                    else {
                        return;
                    };
                    if let Some(inspector) = inspector.borrow_mut().as_mut() {
                        inspector.element_clicked(row);
                    }
                });
                let inspector = Rc::downgrade(&self.inspector);
                ui.global::<DebuggerApi>().on_inspect_toggled(move || {
                    let Some(inspector) = inspector.upgrade() else { return };
                    if let Some(inspector) = inspector.borrow_mut().as_mut() {
                        inspector.inspect_toggled();
                    }
                });
                let inspector = Rc::downgrade(&self.inspector);
                ui.global::<DebuggerApi>().on_element_hovered(move |row| {
                    let Some(inspector) = inspector.upgrade() else { return };
                    if let Some(inspector) = inspector.borrow_mut().as_mut() {
                        inspector.element_hovered(usize::try_from(row).ok());
                    }
                });
                let inspector = Rc::downgrade(&self.inspector);
                ui.window().on_close_requested(move || {
                    if let Some(inspector) = inspector.upgrade()
                        && let Some(inspector) = inspector.borrow_mut().as_mut()
                    {
                        inspector.set_visible(false);
                    }
                    slint::CloseRequestResponse::HideWindow
                });
                self.ui.get_or_init(|| ui)
            }
        };
        // winit can't raise an open window on Wayland, but compositors focus a newly mapped one.
        if ui.window().is_visible() && is_wayland_window(ui.window()) {
            ui.hide()?;
        }
        ui.show()?;
        if let Some(inspector) = self.inspector.borrow_mut().as_mut() {
            inspector.set_visible(true);
        }
        crate::preview::bring_to_front(ui.window())?;
        Ok(ui)
    }

    fn hide(&self) {
        if let Some(inspector) = self.inspector.borrow_mut().as_mut() {
            inspector.set_visible(false);
        }
        if let Some(Err(err)) = self.ui.get().map(ComponentHandle::hide) {
            tracing::warn!("Failed to hide the Slint Debugger window: {err}");
        }
    }
}

fn is_wayland_window(window: &slint::Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::winit_031::{WinitWindowAccessor, winit::raw_window_handle};

    window
        .with_winit_window(|window| {
            window
                .window_handle()
                .is_ok_and(|handle| matches!(handle.as_raw(), RawWindowHandle::Wayland(_)))
        })
        .unwrap_or(false)
}

fn close_with_editor(editor_ui: &EditorUi, debugger: Rc<DebuggerWindow>) {
    editor_ui.window().on_close_requested(move || {
        debugger.hide();
        slint::CloseRequestResponse::HideWindow
    });
}

fn create(
    session: &crossbeam_channel::Sender<EditorToSessionMessage>,
) -> Result<DebuggerUi, slint::PlatformError> {
    let debugger = DebuggerUi::new()?;

    let run_sender = session.clone();
    debugger.global::<Preview>().on_run(move || {
        run_sender.send(EditorToSessionMessage::RunPreview).ok();
    });

    let springboard = debugger.global::<editor_preview::springboard_ui::Springboard>();
    let springboard = <editor_preview::springboard_ui::Springboard as slint::Global<
        '_,
        DebuggerUi,
    >>::as_weak(&springboard);
    session.send(EditorToSessionMessage::AttachSpringboardUi(springboard)).ok();

    // TODO: Enable starting only once the debugger knows what to run.
    debugger.set_can_start(true);
    // TODO: Report busy from the live preview client.
    debugger.set_busy(false);

    #[cfg(target_os = "macos")]
    debugger.on_perform_native_window_zoom(crate::preview::macos_titlebar::setup(&debugger));

    Ok(debugger)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attached_uis(
        receiver: &crossbeam_channel::Receiver<EditorToSessionMessage>,
    ) -> Vec<slint::Weak<editor_preview::springboard_ui::Springboard<'static>>> {
        receiver
            .try_iter()
            .filter_map(|message| match message {
                EditorToSessionMessage::AttachSpringboardUi(global) => Some(global),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn show_debugger_creates_one_window_and_reuses_it() {
        i_slint_backend_testing::init_no_event_loop();
        let editor_ui = crate::preview::ui::create_ui().unwrap();
        assert!(!editor_ui.get_debugger_available());
        let (sender, receiver) = crossbeam_channel::unbounded();

        let (_to_debugger, events) = tokio::sync::mpsc::unbounded_channel();
        connect(&editor_ui, sender, events, false);
        assert!(editor_ui.get_debugger_available());
        assert!(attached_uis(&receiver).is_empty());

        editor_ui.invoke_show_debugger();
        assert_eq!(attached_uis(&receiver).len(), 1);

        editor_ui.invoke_show_debugger();
        assert!(attached_uis(&receiver).is_empty());
    }

    #[test]
    fn closing_the_editor_hides_the_debugger() {
        i_slint_backend_testing::init_no_event_loop();
        let editor_ui = crate::preview::ui::create_ui().unwrap();
        let (sender, _receiver) = crossbeam_channel::unbounded();
        let debugger = Rc::new(DebuggerWindow::new(sender));
        let debugger_ui = debugger.show().unwrap().as_weak();
        close_with_editor(&editor_ui, debugger);
        assert!(debugger_ui.upgrade().unwrap().window().is_visible());

        editor_ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
        assert!(!debugger_ui.upgrade().unwrap().window().is_visible());
    }

    #[test]
    fn scrolling_to_a_row_shows_it() {
        use crate::preview::ui::DebuggerElementRow;

        i_slint_backend_testing::init_no_event_loop();
        let (sender, _receiver) = crossbeam_channel::unbounded();
        let ui = create(&sender).unwrap();
        ui.window().set_size(slint::LogicalSize::new(800., 600.));
        ui.show().unwrap();
        let rows: Vec<_> = (0..100)
            .map(|row| DebuggerElementRow {
                type_name: "Row".into(),
                id: row.to_string().into(),
                ..Default::default()
            })
            .collect();
        ui.global::<DebuggerApi>().set_elements(Rc::new(slint::VecModel::from(rows)).into());
        let row_visible = |label: &str| {
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, label)
                .next()
                .is_some_and(|row| {
                    let y = row.absolute_position().y;
                    y >= 0. && y + row.size().height <= 600.
                })
        };
        assert!(!row_visible("Row 90"));

        ui.invoke_scroll_to_row(90);
        assert!(row_visible("Row 90"));
    }

    #[test]
    fn leaving_the_tree_forgets_a_hovered_row_that_was_replaced() {
        use crate::preview::ui::DebuggerElementRow;
        use slint::platform::WindowEvent;

        i_slint_backend_testing::init_no_event_loop();
        let (sender, _receiver) = crossbeam_channel::unbounded();
        let ui = create(&sender).unwrap();
        ui.window().set_size(slint::LogicalSize::new(800., 600.));
        ui.show().unwrap();
        let hovered = Rc::new(RefCell::new(Vec::new()));
        ui.global::<DebuggerApi>().on_element_hovered({
            let hovered = hovered.clone();
            move |row| hovered.borrow_mut().push(row)
        });
        let rows = |count| {
            let rows: Vec<_> = (0..count)
                .map(|row| DebuggerElementRow {
                    type_name: "Row".into(),
                    id: row.to_string().into(),
                    ..Default::default()
                })
                .collect();
            ui.global::<DebuggerApi>().set_elements(Rc::new(slint::VecModel::from(rows)).into());
        };
        rows(3);
        let row = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Row 2")
            .next()
            .unwrap();
        let mut position = row.absolute_position();
        position.x += row.size().width / 2.;
        position.y += row.size().height / 2.;
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        assert_eq!(hovered.take(), [2]);

        rows(1);
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerExited);
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        assert_eq!(hovered.take(), [-1]);
    }
}
