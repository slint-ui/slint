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
use slint::{
    ComponentHandle, FilterModel, MapModel, Model, ModelNotify, ModelRc, ModelTracker, SharedString,
};

use crate::preview::ui::{
    DebuggerConsoleApi, DebuggerConsoleRow, DebuggerUi, Diagnostic, DiagnosticLevel, diagnostics,
};

type ShownRows = FilterModel<Rc<ConsoleRows>, Box<dyn Fn(&Row) -> bool>>;

/// Shows a [`Console`] in the debugger window, filtered by text and level.
/// It collects the output while the window is hidden.
pub struct ConsolePane {
    console: Console,
    rows: Rc<ConsoleRows>,
    filter: Rc<RefCell<Filter>>,
    shown: Rc<ShownRows>,
    /// The row that Shift+click selects from.
    selection_anchor: Option<Rc<Entry>>,
    /// Locations are shown relative to this directory.
    project_root: fn() -> Option<PathBuf>,
}

impl ConsolePane {
    pub fn new(project_root: fn() -> Option<PathBuf>) -> Self {
        let rows = Rc::new(ConsoleRows::default());
        let filter = Rc::new(RefCell::new(Filter::default()));
        let shown = {
            let filter = filter.clone();
            Rc::new(FilterModel::new(
                rows.clone(),
                Box::new(move |row: &Row| filter.borrow().matches(&row.entry)) as Box<_>,
            ))
        };
        Self {
            console: Console::default(),
            rows,
            filter,
            shown,
            selection_anchor: None,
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
        let cleared = self.console.reloaded();
        self.rows.set_diagnostics(Vec::new());
        if cleared {
            self.rows.clear_log();
        }
    }

    fn set_diagnostics(&mut self, uri: Url, diagnostics: Vec<lsp_types::Diagnostic>) {
        self.console.set_diagnostics(uri, diagnostics);
        let project_root = (self.project_root)();
        let rows = self
            .console
            .diagnostics()
            .iter()
            .flat_map(|(url, diagnostics)| {
                let project_root = project_root.as_deref();
                diagnostics.iter().map(move |diagnostic| {
                    Row::new(Entry::diagnostic(url, diagnostic, project_root))
                })
            })
            .collect();
        self.rows.set_diagnostics(rows);
    }

    fn push_debug_message(&mut self, location: Option<(PathBuf, usize, usize)>, message: String) {
        let dropped = self.console.push_debug_message(location, message);
        self.rows.drop_log_front(dropped);
        let Some(newest) = self.console.debug_messages().back() else { return };
        self.rows.push_log(Row::new(Entry::debug_message(
            newest.location.as_ref(),
            &newest.message,
            (self.project_root)().as_deref(),
        )));
    }

    fn set_auto_clear(&mut self, auto_clear: bool) {
        self.console.set_auto_clear(auto_clear);
    }

    fn set_filter(&mut self, filter: Filter) {
        *self.filter.borrow_mut() = filter;
        self.shown.reset();
    }

    fn clear(&mut self) {
        self.console.clear_debug_messages();
        self.rows.clear_log();
    }

    /// `row` is a shown row.
    /// `toggle` adds or removes the row from the selection,
    /// and `extend` selects the shown rows from the last clicked one.
    /// With both, the range is added to the selection.
    fn row_clicked(&mut self, row: usize, toggle: bool, extend: bool) {
        if row >= self.shown.row_count() {
            return;
        }
        let row = self.shown.unfiltered_row(row);
        let anchor = self.selection_anchor.as_ref().filter(|_| extend);
        match anchor.and_then(|anchor| self.rows.position(anchor)) {
            Some(anchor) => {
                let range = anchor.min(row)..=anchor.max(row);
                let filter = self.filter.borrow();
                self.rows.select(|index, shown| {
                    (toggle && shown.selected)
                        || (range.contains(&index) && filter.matches(&shown.entry))
                });
            }
            None if toggle => {
                self.rows.select(|index, shown| shown.selected != (index == row));
                self.selection_anchor = self.rows.entry(row);
            }
            None => {
                self.rows.select(|index, _| index == row);
                self.selection_anchor = self.rows.entry(row);
            }
        }
    }

    /// Only the shown rows are copied, even if hidden rows are still selected.
    fn selection_text(&self) -> String {
        let project_root = (self.project_root)();
        self.shown
            .iter()
            .filter(|row| row.selected)
            .map(|row| {
                diagnostics::format_diagnostic(&row.entry.diagnostic, project_root.as_deref())
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The source of the shown `row`.
    fn source(&self, row: usize) -> Option<(Url, lsp_types::Position)> {
        self.shown.row_data(row)?.entry.source.clone()
    }

    fn view(&self) -> ModelRc<DebuggerConsoleRow> {
        ModelRc::new(MapModel::new(self.shown.clone(), |row: Row| row.to_ui()))
    }
}

/// Connects the console pane in `ui` to `pane`.
pub fn attach(pane: &Rc<RefCell<ConsolePane>>, ui: &DebuggerUi) {
    let api = ui.global::<DebuggerConsoleApi>();
    {
        let pane = pane.borrow();
        api.set_rows(pane.view());
        api.set_auto_clear(pane.console.auto_clear());
    }

    let weak_pane = Rc::downgrade(pane);
    let weak_ui = ui.as_weak();
    api.on_filter_changed(move || {
        if let (Some(pane), Some(ui)) = (weak_pane.upgrade(), weak_ui.upgrade()) {
            pane.borrow_mut().set_filter(Filter::new(&ui.global::<DebuggerConsoleApi>()));
        }
    });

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

    let weak_pane = Rc::downgrade(pane);
    api.on_row_clicked(move |row, toggle, extend| {
        if let (Some(pane), Ok(row)) = (weak_pane.upgrade(), usize::try_from(row)) {
            pane.borrow_mut().row_clicked(row, toggle, extend);
        }
    });

    let weak_pane = Rc::downgrade(pane);
    api.on_copy_selection(move || {
        let Some(pane) = weak_pane.upgrade() else { return };
        let text = pane.borrow().selection_text();
        if !text.is_empty() {
            diagnostics::set_clipboard_text(&text, "console output");
        }
    });

    let weak_pane = Rc::downgrade(pane);
    api.on_location_clicked(move |row| {
        let Some(pane) = weak_pane.upgrade() else { return };
        let source = usize::try_from(row).ok().and_then(|row| pane.borrow().source(row));
        if let Some((url, position)) = source {
            crate::preview::show_source_position(url, position);
        }
    });
}

/// A diagnostic or `debug()` message, formatted once when it arrives.
struct Entry {
    diagnostic: Diagnostic,
    location: SharedString,
    lowercase_message: String,
    /// The file and the zero-based position that clicking the location opens.
    source: Option<(Url, lsp_types::Position)>,
}

impl Entry {
    fn new(
        diagnostic: Diagnostic,
        source: Option<(Url, lsp_types::Position)>,
        project_root: Option<&Path>,
    ) -> Self {
        let location = diagnostics::format_location(&diagnostic, project_root);
        let lowercase_message = diagnostic.message.to_lowercase();
        Self { diagnostic, location, lowercase_message, source }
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
            path.map(|_| (url.clone(), start)),
            project_root,
        )
    }

    fn debug_message(
        location: Option<&DebugLocation>,
        message: &str,
        project_root: Option<&Path>,
    ) -> Self {
        let path = location.and_then(|location| location.url.to_file_path().ok());
        let source = location.zip(path.as_ref()).and_then(|(location, _)| {
            let line = u32::try_from(location.line).ok()?.checked_sub(1)?;
            let character = u32::try_from(location.column).ok()?.saturating_sub(1);
            Some((location.url.clone(), lsp_types::Position { line, character }))
        });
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
            source,
            project_root,
        )
    }
}

struct Filter {
    lowercase_text: String,
    errors: bool,
    warnings: bool,
    infos: bool,
    debug: bool,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            lowercase_text: String::new(),
            errors: true,
            warnings: true,
            infos: true,
            debug: true,
        }
    }
}

impl Filter {
    fn new(api: &DebuggerConsoleApi) -> Self {
        Self {
            lowercase_text: api.get_filter_text().to_lowercase(),
            errors: api.get_show_errors(),
            warnings: api.get_show_warnings(),
            infos: api.get_show_infos(),
            debug: api.get_show_debug(),
        }
    }

    fn matches(&self, entry: &Entry) -> bool {
        let level = match entry.diagnostic.level {
            DiagnosticLevel::Error => self.errors,
            DiagnosticLevel::Warning => self.warnings,
            DiagnosticLevel::Info | DiagnosticLevel::Note => self.infos,
            DiagnosticLevel::Debug => self.debug,
        };
        level && entry.lowercase_message.contains(&self.lowercase_text)
    }
}

/// A row of the console, before filtering.
#[derive(Clone)]
struct Row {
    entry: Rc<Entry>,
    selected: bool,
}

impl Row {
    fn new(entry: Entry) -> Self {
        Self { entry: Rc::new(entry), selected: false }
    }

    fn to_ui(&self) -> DebuggerConsoleRow {
        DebuggerConsoleRow {
            entry: self.entry.diagnostic.clone(),
            location: self.entry.location.clone(),
            can_open: self.entry.source.is_some(),
            selected: self.selected,
        }
    }
}

/// All rows: the diagnostics, then the `debug()` output.
#[derive(Default)]
struct ConsoleRows {
    diagnostics: RefCell<Vec<Row>>,
    log: RefCell<VecDeque<Row>>,
    notify: ModelNotify,
}

impl ConsoleRows {
    fn set_diagnostics(&self, rows: Vec<Row>) {
        let old = self.diagnostics.replace(rows);
        self.notify.row_removed(0, old.len());
        self.notify.row_added(0, self.diagnostics.borrow().len());
    }

    fn clear_log(&self) {
        let old = std::mem::take(&mut *self.log.borrow_mut());
        self.notify.row_removed(self.diagnostics.borrow().len(), old.len());
    }

    fn push_log(&self, row: Row) {
        self.log.borrow_mut().push_back(row);
        self.notify.row_added(self.row_count() - 1, 1);
    }

    fn drop_log_front(&self, count: usize) {
        self.log.borrow_mut().drain(..count);
        self.notify.row_removed(self.diagnostics.borrow().len(), count);
    }

    fn entry(&self, row: usize) -> Option<Rc<Entry>> {
        self.row_data(row).map(|row| row.entry)
    }

    fn position(&self, entry: &Rc<Entry>) -> Option<usize> {
        let diagnostics = self.diagnostics.borrow();
        let log = self.log.borrow();
        diagnostics.iter().chain(log.iter()).position(|row| Rc::ptr_eq(&row.entry, entry))
    }

    /// Selects each row for which `selected(index, row)` is true.
    fn select(&self, selected: impl Fn(usize, &Row) -> bool) {
        let mut changed = Vec::new();
        {
            let mut diagnostics = self.diagnostics.borrow_mut();
            let mut log = self.log.borrow_mut();
            for (index, row) in diagnostics.iter_mut().chain(log.iter_mut()).enumerate() {
                let new = selected(index, row);
                if row.selected != new {
                    row.selected = new;
                    changed.push(index);
                }
            }
        }
        // Views read the changed rows back while they're notified.
        for index in changed {
            self.notify.row_changed(index);
        }
    }
}

impl Model for ConsoleRows {
    type Data = Row;

    fn row_count(&self) -> usize {
        self.diagnostics.borrow().len() + self.log.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        let diagnostics = self.diagnostics.borrow();
        match row.checked_sub(diagnostics.len()) {
            None => diagnostics.get(row).cloned(),
            Some(row) => self.log.borrow().get(row).cloned(),
        }
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;

    use i_slint_core::model::{ModelChangeListener, ModelChangeListenerContainer};

    use super::*;

    #[derive(Debug, PartialEq)]
    enum Change {
        Added(usize, usize),
        Removed(usize, usize),
    }

    #[derive(Default)]
    struct Recorder(RefCell<Vec<Change>>);

    impl ModelChangeListener for Recorder {
        fn row_changed(self: Pin<&Self>, row: usize) {
            panic!("The console changed row {row} in place");
        }
        fn row_added(self: Pin<&Self>, index: usize, count: usize) {
            self.0.borrow_mut().push(Change::Added(index, count));
        }
        fn row_removed(self: Pin<&Self>, index: usize, count: usize) {
            self.0.borrow_mut().push(Change::Removed(index, count));
        }
        fn reset(self: Pin<&Self>) {
            panic!("The console reset the view");
        }
    }

    fn record(pane: &ConsolePane) -> Pin<Box<ModelChangeListenerContainer<Recorder>>> {
        let recorder = Box::pin(ModelChangeListenerContainer::<Recorder>::default());
        pane.shown.model_tracker().attach_peer(recorder.as_ref().model_peer());
        recorder
    }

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

    fn rows(pane: &ConsolePane) -> Vec<DebuggerConsoleRow> {
        pane.view().iter().collect()
    }

    fn messages(pane: &ConsolePane) -> Vec<String> {
        rows(pane).iter().map(|row| row.entry.message.to_string()).collect()
    }

    fn selected(pane: &ConsolePane) -> Vec<usize> {
        rows(pane).iter().enumerate().filter(|(_, row)| row.selected).map(|(i, _)| i).collect()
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

        let levels: Vec<_> = rows(&pane).iter().map(|row| row.entry.level).collect();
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
        let locations: Vec<_> = rows(&pane).iter().map(|row| row.location.to_string()).collect();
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
    fn a_reload_without_auto_clear_only_removes_the_diagnostic_rows() {
        let mut pane = pane();
        pane.set_auto_clear(false);
        let recorder = record(&pane);
        pane.reloaded();
        assert_eq!(*recorder.0.borrow(), [Change::Removed(0, 2)]);
        assert_eq!(messages(&pane), ["Hello", "World"]);
    }

    #[test]
    fn the_oldest_debug_message_is_dropped_beyond_the_cap() {
        let mut pane = pane();
        for index in 0..Console::MAX_DEBUG_MESSAGES - 1 {
            pane.push_debug_message(None, index.to_string());
        }
        let recorder = record(&pane);
        pane.push_debug_message(None, (Console::MAX_DEBUG_MESSAGES - 1).to_string());
        let last_row = 2 + Console::MAX_DEBUG_MESSAGES - 1;
        assert_eq!(*recorder.0.borrow(), [Change::Removed(2, 1), Change::Added(last_row, 1)]);
        let messages = messages(&pane);
        assert_eq!(messages.len(), 2 + Console::MAX_DEBUG_MESSAGES);
        assert_eq!(messages[..3], ["broken", "odd", "0"]);
        assert_eq!(messages.last(), Some(&(Console::MAX_DEBUG_MESSAGES - 1).to_string()));
    }

    #[test]
    fn the_filter_matches_level_and_text() {
        let mut pane = pane();
        pane.set_diagnostics(
            url("b.slint"),
            vec![diagnostic("hint", Some(lsp_types::DiagnosticSeverity::HINT))],
        );
        pane.set_filter(Filter { errors: false, ..Filter::default() });
        assert_eq!(messages(&pane), ["odd", "hint", "Hello", "World"]);

        pane.set_filter(Filter { infos: false, debug: false, ..Filter::default() });
        assert_eq!(messages(&pane), ["broken", "odd"]);

        pane.set_filter(Filter { lowercase_text: "a.slint".into(), ..Filter::default() });
        assert!(messages(&pane).is_empty());

        pane.set_filter(Filter { lowercase_text: "wor".into(), ..Filter::default() });
        assert_eq!(messages(&pane), ["World"]);
        pane.push_debug_message(None, "Hello World".into());
        pane.push_debug_message(None, "Hello".into());
        assert_eq!(messages(&pane), ["World", "Hello World"]);
    }

    #[test]
    fn the_oldest_shown_debug_message_is_dropped_beyond_the_cap() {
        let mut pane = ConsolePane::new(|| None);
        pane.set_filter(Filter { lowercase_text: "even".into(), ..Filter::default() });
        for index in 0..Console::MAX_DEBUG_MESSAGES {
            let parity = if index % 2 == 0 { "even" } else { "odd" };
            pane.push_debug_message(None, format!("{parity} {index}"));
        }
        assert_eq!(pane.shown.row_count(), Console::MAX_DEBUG_MESSAGES / 2);

        pane.push_debug_message(None, "odd".into());
        pane.push_debug_message(None, "odd".into());
        let messages = messages(&pane);
        assert_eq!(messages.len(), Console::MAX_DEBUG_MESSAGES / 2 - 1);
        assert_eq!(messages.first().map(String::as_str), Some("even 2"));
    }

    #[test]
    fn clicks_select_toggle_and_extend() {
        let mut pane = pane();
        pane.row_clicked(1, false, false);
        assert_eq!(selected(&pane), [1]);
        pane.row_clicked(3, false, true);
        assert_eq!(selected(&pane), [1, 2, 3]);
        pane.row_clicked(2, true, false);
        assert_eq!(selected(&pane), [1, 3]);
        pane.row_clicked(0, false, true);
        assert_eq!(selected(&pane), [0, 1, 2]);
        pane.row_clicked(3, false, false);
        assert_eq!(selected(&pane), [3]);
        pane.row_clicked(4, false, false);
        assert_eq!(selected(&pane), [3]);
        pane.row_clicked(0, true, false);
        pane.row_clicked(1, true, true);
        assert_eq!(selected(&pane), [0, 1, 3]);
    }

    #[test]
    fn shown_rows_survive_clicks_and_output() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = DebuggerUi::new().unwrap();
        let pane = Rc::new(RefCell::new(pane()));
        attach(&pane, &ui);
        ui.show().unwrap();
        let shown =
            i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "ConsoleRow")
                .count();
        assert_eq!(shown, 4);

        ui.global::<DebuggerConsoleApi>().invoke_row_clicked(1, false, false);
        assert_eq!(selected(&pane.borrow()), [1]);

        pane.borrow_mut().push_debug_message(None, "later".into());
        pane.borrow_mut().set_diagnostics(url("a.slint"), Vec::new());
        ui.global::<DebuggerConsoleApi>().invoke_clear();
        pane.borrow_mut().reloaded();
        assert!(messages(&pane.borrow()).is_empty());
    }

    #[test]
    fn modified_clicks_select_and_ctrl_c_copies() {
        use i_slint_backend_testing::ElementHandle;
        use slint::platform::{Key, PointerEventButton, WindowEvent};

        i_slint_backend_testing::init_no_event_loop();
        let ui = DebuggerUi::new().unwrap();
        ui.window().set_size(slint::LogicalSize::new(800., 600.));
        let pane = Rc::new(RefCell::new(pane()));
        attach(&pane, &ui);
        ui.show().unwrap();

        let press = |text: slint::SharedString| {
            ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        };
        let release = |text: slint::SharedString| {
            ui.window().dispatch_event(WindowEvent::KeyReleased { text });
        };
        let click = |row: usize, modifier: Option<Key>| {
            let row = ElementHandle::find_by_element_type_name(&ui, "ConsoleRow").nth(row).unwrap();
            let mut position = row.absolute_position();
            position.x += row.size().width / 2.;
            position.y += row.size().height / 2.;
            if let Some(key) = modifier {
                press(key.into());
            }
            let button = PointerEventButton::Left;
            ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
            ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
            if let Some(key) = modifier {
                release(key.into());
            }
        };

        click(1, None);
        assert_eq!(selected(&pane.borrow()), [1]);
        click(3, Some(Key::Shift));
        assert_eq!(selected(&pane.borrow()), [1, 2, 3]);
        click(2, Some(Key::Control));
        assert_eq!(selected(&pane.borrow()), [1, 3]);

        press(Key::Control.into());
        press("c".into());
        release("c".into());
        release(Key::Control.into());
        let copied = i_slint_backend_selector::with_platform(|platform| {
            Ok(platform.clipboard_text(slint::platform::Clipboard::DefaultClipboard))
        });
        assert_eq!(copied.unwrap().as_deref(), Some("a.slint:3:5: warning: odd\ndebug: World"));
    }

    #[test]
    fn an_empty_console_says_whether_the_filter_hides_the_output() {
        use i_slint_backend_testing::ElementHandle;

        i_slint_backend_testing::init_no_event_loop();
        let ui = DebuggerUi::new().unwrap();
        let pane = Rc::new(RefCell::new(ConsolePane::new(|| None)));
        attach(&pane, &ui);
        ui.show().unwrap();
        let shows = |text| ElementHandle::find_by_accessible_label(&ui, text).next().is_some();
        assert!(shows("No output."));

        ui.global::<DebuggerConsoleApi>().set_show_debug(false);
        assert!(shows("No matching output."));
    }

    #[test]
    fn the_range_starts_at_the_anchor_after_older_rows_go() {
        let mut pane = pane();
        for index in 0..Console::MAX_DEBUG_MESSAGES - 2 {
            pane.push_debug_message(None, index.to_string());
        }
        pane.row_clicked(3, false, false);
        pane.push_debug_message(None, "dropping".into());
        pane.set_diagnostics(url("b.slint"), Vec::new());
        assert_eq!(messages(&pane)[..4], ["broken", "odd", "World", "0"]);
        pane.row_clicked(4, false, true);
        assert_eq!(selected(&pane), [2, 3, 4]);

        pane.push_debug_message(None, "dropping".into());
        pane.row_clicked(4, false, true);
        assert_eq!(selected(&pane), [4]);
    }

    #[test]
    fn the_selection_survives_a_filter_change() {
        let mut pane = pane();
        pane.set_filter(Filter { errors: false, ..Filter::default() });
        assert_eq!(messages(&pane), ["odd", "Hello", "World"]);
        pane.row_clicked(0, false, false);
        pane.row_clicked(2, false, true);
        assert_eq!(selected(&pane), [0, 1, 2]);

        pane.set_filter(Filter::default());
        assert_eq!(selected(&pane), [1, 2, 3]);
    }

    #[test]
    fn a_range_selects_only_the_shown_rows() {
        let mut pane = pane();
        pane.row_clicked(0, false, false);
        pane.set_filter(Filter { warnings: false, ..Filter::default() });
        assert_eq!(messages(&pane), ["broken", "Hello", "World"]);
        pane.row_clicked(1, false, true);
        assert_eq!(pane.selection_text(), "a.slint:3:5: error: broken\na.slint:7:9: debug: Hello");

        pane.set_filter(Filter::default());
        assert_eq!(selected(&pane), [0, 2]);
    }

    #[test]
    fn hidden_selected_rows_are_not_copied() {
        let mut pane = pane();
        pane.row_clicked(0, false, false);
        pane.row_clicked(3, true, false);
        pane.set_filter(Filter { errors: false, ..Filter::default() });
        assert_eq!(pane.selection_text(), "debug: World");
    }

    #[test]
    fn the_selection_is_copied_in_row_order() {
        let mut pane = pane();
        assert_eq!(pane.selection_text(), "");
        pane.row_clicked(3, false, false);
        pane.row_clicked(0, true, false);
        pane.row_clicked(2, true, false);
        assert_eq!(
            pane.selection_text(),
            "a.slint:3:5: error: broken\na.slint:7:9: debug: Hello\ndebug: World"
        );
    }

    #[test]
    fn only_file_locations_open() {
        let mut pane = pane();
        let builtin = Url::parse("builtin:/fluent/std-widgets.slint").unwrap();
        pane.set_diagnostics(builtin, vec![diagnostic("style", None)]);
        assert_eq!(messages(&pane), ["style", "broken", "odd", "Hello", "World"]);
        assert_eq!(pane.source(0), None);
        assert_eq!(pane.source(1), Some((url("a.slint"), lsp_types::Position::new(2, 4))));
        assert_eq!(pane.source(3), Some((url("a.slint"), lsp_types::Position::new(6, 8))));
        assert_eq!(pane.source(4), None);
        assert_eq!(pane.source(5), None);
        let can_open: Vec<_> = rows(&pane).iter().map(|row| row.can_open).collect();
        assert_eq!(can_open, [false, true, true, true, false]);
    }
}
