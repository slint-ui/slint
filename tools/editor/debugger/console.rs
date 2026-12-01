// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use i_slint_editor_preview::console::{Console, DebugLocation};
use i_slint_editor_preview::springboard::DebuggerEvent;
use i_slint_live_preview::protocol::PreviewToDebuggerNotification;
use lsp_types::Url;
use slint::{ComponentHandle, Model, ModelNotify, ModelTracker, SharedString};

use crate::preview::ui::{
    DebuggerConsoleApi, DebuggerConsoleRow, DebuggerUi, Diagnostic, DiagnosticLevel, diagnostics,
};

/// Shows a [`Console`] in the debugger window.
/// It collects the output while the window is hidden.
pub struct ConsolePane {
    console: Console,
    diagnostics: Vec<Rc<Entry>>,
    /// One entry for each of the console's `debug()` messages.
    log: VecDeque<Rc<Entry>>,
    rows: Rc<ConsoleRows>,
    /// Locations are shown relative to this directory.
    project_root: fn() -> Option<PathBuf>,
}

impl ConsolePane {
    pub fn new(project_root: fn() -> Option<PathBuf>) -> Self {
        Self {
            console: Console::default(),
            diagnostics: Vec::new(),
            log: VecDeque::new(),
            rows: Default::default(),
            project_root,
        }
    }

    pub fn handle_event(&mut self, event: &DebuggerEvent) {
        match event {
            DebuggerEvent::Diagnostics { uri, diagnostics } => {
                self.set_diagnostics(uri.clone(), diagnostics.clone())
            }
            DebuggerEvent::DebugMessage { location, message } => {
                self.push_debug_message(location.clone(), message.clone())
            }
            DebuggerEvent::Notification(PreviewToDebuggerNotification::Reloaded { .. }) => {
                self.reloaded()
            }
            _ => {}
        }
    }

    fn reloaded(&mut self) {
        self.console.reloaded();
        self.diagnostics.clear();
        if self.console.debug_messages().is_empty() {
            self.log.clear();
        }
        self.update_rows();
    }

    fn set_diagnostics(&mut self, uri: Url, diagnostics: Vec<lsp_types::Diagnostic>) {
        self.console.set_diagnostics(uri, diagnostics);
        let project_root = (self.project_root)();
        self.diagnostics = self
            .console
            .diagnostics()
            .iter()
            .flat_map(|(url, diagnostics)| {
                let project_root = project_root.as_deref();
                diagnostics.iter().map(move |diagnostic| {
                    Rc::new(Entry::diagnostic(url, diagnostic, project_root))
                })
            })
            .collect();
        self.rows.set_diagnostics(self.diagnostics.clone());
    }

    fn push_debug_message(&mut self, location: Option<(PathBuf, usize, usize)>, message: String) {
        self.console.push_debug_message(location, message);
        if self.log.len() == Console::MAX_DEBUG_MESSAGES {
            self.log.pop_front();
            self.rows.pop_log_front();
        }
        let Some(newest) = self.console.debug_messages().back() else { return };
        let entry = Rc::new(Entry::debug_message(
            newest.location.as_ref(),
            &newest.message,
            (self.project_root)().as_deref(),
        ));
        self.rows.push_log(entry.clone());
        self.log.push_back(entry);
    }

    fn set_auto_clear(&mut self, auto_clear: bool) {
        self.console.set_auto_clear(auto_clear);
    }

    fn clear(&mut self) {
        self.console.clear_debug_messages();
        self.log.clear();
        self.rows.set_log(VecDeque::new());
    }

    fn update_rows(&mut self) {
        self.rows.set_diagnostics(self.diagnostics.clone());
        self.rows.set_log(self.log.clone());
    }
}

/// Connects the console pane in `ui` to `pane`.
pub fn attach(pane: &Rc<RefCell<ConsolePane>>, ui: &DebuggerUi) {
    let api = ui.global::<DebuggerConsoleApi>();
    {
        let pane = pane.borrow();
        api.set_rows(pane.rows.clone().into());
        api.set_auto_clear(pane.console.auto_clear());
    }

    let weak_pane = Rc::downgrade(pane);
    let weak_ui = ui.as_weak();
    api.on_auto_clear_changed(move || {
        if let (Some(pane), Some(ui)) = (weak_pane.upgrade(), weak_ui.upgrade()) {
            pane.borrow_mut().set_auto_clear(ui.global::<DebuggerConsoleApi>().get_auto_clear());
        }
    });

    let weak_pane = Rc::downgrade(pane);
    api.on_clear(move || {
        if let Some(pane) = weak_pane.upgrade() {
            pane.borrow_mut().clear();
        }
    });
}

/// A diagnostic or `debug()` message, formatted once when it arrives.
struct Entry {
    diagnostic: Diagnostic,
    location: SharedString,
}

impl Entry {
    fn new(diagnostic: Diagnostic, project_root: Option<&Path>) -> Self {
        let location = diagnostics::format_location(&diagnostic, project_root);
        Self { diagnostic, location }
    }

    fn diagnostic(
        url: &Url,
        diagnostic: &lsp_types::Diagnostic,
        project_root: Option<&Path>,
    ) -> Self {
        // `to_file_path` also converts other schemes, such as `builtin:`.
        let path = (url.scheme() == "file").then(|| url.to_file_path().ok()).flatten();
        let start = diagnostic.range.start;
        Self::new(
            Diagnostic {
                file: path
                    .as_ref()
                    .map_or_else(|| url.to_string(), |path| path.to_string_lossy().into_owned())
                    .into(),
                line: start.line.saturating_add(1) as i32,
                column: start.character.saturating_add(1) as i32,
                message: diagnostic.message.as_str().into(),
                level: match diagnostic.severity {
                    Some(lsp_types::DiagnosticSeverity::WARNING) => DiagnosticLevel::Warning,
                    Some(lsp_types::DiagnosticSeverity::INFORMATION) => DiagnosticLevel::Info,
                    Some(lsp_types::DiagnosticSeverity::HINT) => DiagnosticLevel::Note,
                    _ => DiagnosticLevel::Error,
                },
            },
            project_root,
        )
    }

    fn debug_message(
        location: Option<&DebugLocation>,
        message: &str,
        project_root: Option<&Path>,
    ) -> Self {
        let path = location.and_then(|location| location.url.to_file_path().ok());
        Self::new(
            Diagnostic {
                file: path
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_default()
                    .into(),
                line: location.map_or(0, |location| location.line as i32),
                column: location.map_or(0, |location| location.column as i32),
                message: message.into(),
                level: DiagnosticLevel::Debug,
            },
            project_root,
        )
    }
}

/// The diagnostics, then the `debug()` output.
#[derive(Default)]
struct ConsoleRows {
    diagnostics: RefCell<Vec<Rc<Entry>>>,
    log: RefCell<VecDeque<Rc<Entry>>>,
    notify: ModelNotify,
}

impl ConsoleRows {
    fn set_diagnostics(&self, rows: Vec<Rc<Entry>>) {
        let old = self.diagnostics.replace(rows);
        self.notify.row_removed(0, old.len());
        self.notify.row_added(0, self.diagnostics.borrow().len());
    }

    fn set_log(&self, rows: VecDeque<Rc<Entry>>) {
        let start = self.diagnostics.borrow().len();
        let old = self.log.replace(rows);
        self.notify.row_removed(start, old.len());
        self.notify.row_added(start, self.log.borrow().len());
    }

    fn push_log(&self, row: Rc<Entry>) {
        self.log.borrow_mut().push_back(row);
        self.notify.row_added(self.row_count() - 1, 1);
    }

    fn pop_log_front(&self) {
        if self.log.borrow_mut().pop_front().is_some() {
            self.notify.row_removed(self.diagnostics.borrow().len(), 1);
        }
    }
}

impl Model for ConsoleRows {
    type Data = DebuggerConsoleRow;

    fn row_count(&self) -> usize {
        self.diagnostics.borrow().len() + self.log.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        let diagnostics = self.diagnostics.borrow();
        let log = self.log.borrow();
        let entry = match row.checked_sub(diagnostics.len()) {
            None => diagnostics.get(row),
            Some(row) => log.get(row),
        }?;
        Some(DebuggerConsoleRow {
            entry: entry.diagnostic.clone(),
            location: entry.location.clone(),
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    fn url(name: &str) -> Url {
        Url::from_file_path(path(name)).unwrap()
    }

    fn diagnostic(
        message: &str,
        severity: Option<lsp_types::DiagnosticSeverity>,
    ) -> lsp_types::Diagnostic {
        lsp_types::Diagnostic {
            range: lsp_types::Range::new(
                lsp_types::Position::new(2, 4),
                lsp_types::Position::new(2, 6),
            ),
            severity,
            message: message.into(),
            ..Default::default()
        }
    }

    fn messages(pane: &ConsolePane) -> Vec<String> {
        pane.rows.iter().map(|row| row.entry.message.to_string()).collect()
    }

    fn pane() -> ConsolePane {
        let mut pane = ConsolePane::new(|| Some(std::env::temp_dir()));
        pane.set_diagnostics(
            url("a.slint"),
            vec![
                diagnostic("broken", Some(lsp_types::DiagnosticSeverity::ERROR)),
                diagnostic("odd", Some(lsp_types::DiagnosticSeverity::WARNING)),
            ],
        );
        pane.push_debug_message(Some((path("a.slint"), 7, 9)), "Hello".into());
        pane.push_debug_message(None, "World".into());
        pane
    }

    #[test]
    fn diagnostics_come_before_the_debug_output() {
        let mut pane = pane();
        pane.push_debug_message(None, "later".into());
        pane.set_diagnostics(
            url("b.slint"),
            vec![diagnostic("hint", Some(lsp_types::DiagnosticSeverity::HINT))],
        );
        assert_eq!(messages(&pane), ["broken", "odd", "hint", "Hello", "World", "later"]);

        let levels: Vec<_> = pane.rows.iter().map(|row| row.entry.level).collect();
        assert_eq!(
            levels,
            [
                DiagnosticLevel::Error,
                DiagnosticLevel::Warning,
                DiagnosticLevel::Note,
                DiagnosticLevel::Debug,
                DiagnosticLevel::Debug,
                DiagnosticLevel::Debug,
            ]
        );
        let locations: Vec<_> = pane.rows.iter().map(|row| row.location.to_string()).collect();
        assert_eq!(locations, ["a.slint:3:5", "a.slint:3:5", "b.slint:3:5", "a.slint:7:9", "", ""]);
    }

    #[test]
    fn events_reach_the_console() {
        let mut pane = ConsolePane::new(|| None);
        pane.handle_event(&DebuggerEvent::DebugMessage { location: None, message: "old".into() });
        pane.handle_event(&DebuggerEvent::Notification(PreviewToDebuggerNotification::Reloaded {
            success: true,
        }));
        pane.handle_event(&DebuggerEvent::Diagnostics {
            uri: url("a.slint"),
            diagnostics: vec![diagnostic("broken", None)],
        });
        pane.handle_event(&DebuggerEvent::DebugMessage { location: None, message: "new".into() });
        pane.handle_event(&DebuggerEvent::PreviewEnded);
        assert_eq!(messages(&pane), ["broken", "new"]);
    }

    #[test]
    fn reload_and_clear_keep_the_current_diagnostics() {
        let mut pane = pane();
        pane.clear();
        assert_eq!(messages(&pane), ["broken", "odd"]);

        pane.push_debug_message(None, "Hello".into());
        pane.reloaded();
        assert!(messages(&pane).is_empty());

        pane.set_auto_clear(false);
        pane.push_debug_message(None, "kept".into());
        pane.reloaded();
        pane.set_diagnostics(url("a.slint"), vec![diagnostic("new", None)]);
        assert_eq!(messages(&pane), ["new", "kept"]);
    }

    #[test]
    fn the_oldest_debug_message_is_dropped_beyond_the_cap() {
        let mut pane = pane();
        for index in 0..Console::MAX_DEBUG_MESSAGES {
            pane.push_debug_message(None, index.to_string());
        }
        let messages = messages(&pane);
        assert_eq!(messages.len(), 2 + Console::MAX_DEBUG_MESSAGES);
        assert_eq!(messages[..3], ["broken", "odd", "0"]);
        assert_eq!(messages.last(), Some(&(Console::MAX_DEBUG_MESSAGES - 1).to_string()));
    }
}
