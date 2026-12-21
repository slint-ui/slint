// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use std::{
    collections::HashSet,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::Arc,
};

use i_slint_compiler::object_tree::ElementLocation;
use i_slint_compiler::source_path::SourcePath;
use i_slint_core::item_tree::ItemWeak;
use i_slint_core::textlayout::sharedparley::fontique;
use lsp_types::Url;
use slint_interpreter::ComponentInstance;

use crate::inspector::{Highlight, InspectorOverlay};
use crate::preview_sessions::PreviewSessionEvent;
use crate::protocol::{
    DebuggerToPreviewMessage, DebuggerToPreviewNotification, PreviewComponent, PreviewToLsp,
    PreviewToLspMessage,
};

/// The part of a preview that serves the editor's tools,
/// shared by every preview that runs a [`crate::preview_sessions::PreviewSession`].
///
/// It forwards the `debug()` output to the editor, draws the editor's and debugger's highlight,
/// registers the fonts the editor sends, and answers the debugger's system-testing requests.
/// Pass each [`PreviewSessionEvent`] to [`Self::handle_event()`],
/// and call [`Self::show()`] for each component instance the preview puts on screen.
pub struct DebugAgent {
    inspector: Option<Rc<InspectorOverlay>>,
    editor_highlight: Option<ElementLocation>,
    debugger_highlight: Option<ItemWeak>,
    registered_fonts: HashSet<Url>,
    to_editor: Weak<dyn PreviewToLsp>,
}

/// A [`PreviewSessionEvent`] that changes what the preview shows,
/// returned by [`DebugAgent::handle_event()`] for the preview to handle.
pub enum PreviewUpdate {
    ShowPreview { component: PreviewComponent },
    ContentsChanged,
}

impl DebugAgent {
    /// Forwards the `debug()` output to `to_editor` until the agent is dropped.
    /// The agent replaces the log message handler of the global context,
    /// so keep one agent at a time.
    pub fn new(
        to_editor: Weak<dyn PreviewToLsp>,
    ) -> Result<Self, slint_interpreter::PlatformError> {
        let log_to_editor = to_editor.clone();
        i_slint_backend_selector::with_global_context(|context| {
            context.set_log_message_handler(Some(Box::new(move |message| {
                let arguments = message.message_arguments();
                let location = message
                    .location()
                    .map(|location| (PathBuf::from(location.path), location.line, location.column));
                if let Some((file, line, column)) = &location {
                    tracing::info!(
                        "DEBUG {file}:{line}:{column}> {arguments}",
                        file = file.display()
                    );
                } else {
                    tracing::info!("DEBUG> {arguments}");
                }
                let Some(to_editor) = log_to_editor.upgrade() else { return };
                to_editor
                    .send(&PreviewToLspMessage::DebugMessage {
                        location,
                        message: arguments.to_string(),
                    })
                    .ok();
            })))
        })?;
        Ok(Self {
            inspector: None,
            editor_highlight: None,
            debugger_highlight: None,
            registered_fonts: HashSet::new(),
            to_editor,
        })
    }

    /// Handles `event` for `shown`, the instance on screen,
    /// unless the event changes what the preview shows.
    pub fn handle_event(
        &mut self,
        event: PreviewSessionEvent,
        shown: Option<&ComponentInstance>,
    ) -> Option<PreviewUpdate> {
        match event {
            PreviewSessionEvent::ShowPreview { component } => {
                return Some(PreviewUpdate::ShowPreview { component });
            }
            PreviewSessionEvent::ContentsChanged => return Some(PreviewUpdate::ContentsChanged),
            PreviewSessionEvent::SetUserSettings { .. } => {}
            PreviewSessionEvent::HighlightFromEditor { url, offset } => {
                tracing::debug!("Highlighting {url:?} at {offset}");
                self.highlight_from_editor(
                    url.map(|url| ElementLocation {
                        path: SourcePath::from_url(&url),
                        offset: offset.into(),
                    }),
                    shown,
                );
            }
            PreviewSessionEvent::RegisterFont { url, contents } => {
                if !self.registered_fonts.insert(url.clone()) {
                    tracing::debug!("Font {url} already registered, skipping");
                    return None;
                }
                let len = contents.len();
                // Wrap the already-Arc-backed bytes in a Blob without copying.
                let blob = fontique::Blob::new(Arc::new(contents));
                i_slint_backend_selector::with_global_context(|context| {
                    context.font_context().borrow_mut().register_fonts(blob);
                })
                .ok();
                tracing::debug!("Registered font {url} ({len} bytes)");
            }
            PreviewSessionEvent::Debugger {
                id,
                message: DebuggerToPreviewMessage::SystemTestRequest(request),
            } => {
                crate::system_testing::answer_request(id, request, self.to_editor.clone());
            }
            // #14727
            PreviewSessionEvent::DebuggerNotification(
                DebuggerToPreviewNotification::SetInspectMode { .. },
            ) => {}
            PreviewSessionEvent::DebuggerNotification(
                DebuggerToPreviewNotification::HighlightItem { handle },
            ) => {
                let item = handle.and_then(|handle| match crate::system_testing::item(handle) {
                    Ok(item) => Some(item.downgrade()),
                    Err(error) => {
                        tracing::debug!("Cannot highlight the element {handle:?}: {error}");
                        None
                    }
                });
                self.highlight_from_debugger(item, shown);
            }
        }
        None
    }

    /// Creates the inspector overlay in `window`, unless it exists.
    /// Call it before the first [`Self::show()`].
    pub async fn create_overlay(
        &mut self,
        window: &i_slint_core::api::Window,
    ) -> anyhow::Result<()> {
        if self.inspector.is_none() {
            self.inspector = Some(Rc::new(InspectorOverlay::new(window).await?));
        }
        Ok(())
    }

    /// Draws the highlight over `instance`, which the preview just put on screen.
    pub fn show(&self, instance: &ComponentInstance) -> anyhow::Result<()> {
        let inspector =
            self.inspector.as_ref().ok_or_else(|| anyhow::anyhow!("No inspector overlay"))?;
        inspector.attach()?;
        inspector.update(Some(instance), self.highlight().as_ref());
        Ok(())
    }

    /// Removes the highlight before the preview takes its instance off screen.
    pub fn hide(&self) {
        if let Some(inspector) = &self.inspector {
            inspector.detach();
        }
    }

    /// Forgets the highlight of an editor that disconnected,
    /// and removes it from `shown`, the instance on screen.
    pub fn reset(&mut self, shown: Option<&ComponentInstance>) {
        self.editor_highlight = None;
        self.debugger_highlight = None;
        self.update_highlight(shown);
    }

    fn highlight_from_editor(
        &mut self,
        location: Option<ElementLocation>,
        shown: Option<&ComponentInstance>,
    ) {
        self.editor_highlight = location;
        self.debugger_highlight = None;
        self.update_highlight(shown);
    }

    fn highlight_from_debugger(
        &mut self,
        item: Option<ItemWeak>,
        shown: Option<&ComponentInstance>,
    ) {
        self.debugger_highlight = item;
        self.update_highlight(shown);
    }

    fn highlight(&self) -> Option<Highlight> {
        self.debugger_highlight
            .clone()
            .map(Highlight::Item)
            .or_else(|| self.editor_highlight.clone().map(Highlight::Source))
    }

    fn update_highlight(&self, shown: Option<&ComponentInstance>) {
        if let Some(inspector) = &self.inspector {
            inspector.update(shown, self.highlight().as_ref());
        }
    }
}

impl Drop for DebugAgent {
    fn drop(&mut self) {
        i_slint_backend_selector::with_global_context(|context| {
            context.set_log_message_handler(None);
        })
        .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoEditor;

    impl PreviewToLsp for NoEditor {
        fn send(&self, _: &PreviewToLspMessage) -> crate::protocol::Result<()> {
            Ok(())
        }
    }

    fn agent() -> DebugAgent {
        DebugAgent {
            inspector: None,
            editor_highlight: None,
            debugger_highlight: None,
            registered_fonts: HashSet::new(),
            to_editor: Weak::<NoEditor>::new(),
        }
    }

    fn location(offset: u32) -> ElementLocation {
        ElementLocation { path: SourcePath::new("main.slint"), offset: offset.into() }
    }

    #[test]
    fn the_last_highlight_sent_is_shown_and_the_debugger_hands_back_to_the_editor() {
        let mut agent = agent();
        agent.highlight_from_editor(Some(location(1)), None);
        agent.highlight_from_debugger(Some(ItemWeak::default()), None);
        assert!(matches!(agent.highlight(), Some(Highlight::Item(_))));
        agent.highlight_from_debugger(None, None);
        assert!(
            matches!(agent.highlight(), Some(Highlight::Source(source)) if source == location(1))
        );

        agent.highlight_from_debugger(Some(ItemWeak::default()), None);
        agent.highlight_from_editor(Some(location(2)), None);
        assert!(
            matches!(agent.highlight(), Some(Highlight::Source(source)) if source == location(2))
        );
        agent.highlight_from_debugger(None, None);
        assert!(
            matches!(agent.highlight(), Some(Highlight::Source(source)) if source == location(2))
        );
        agent.highlight_from_editor(None, None);
        assert!(agent.highlight().is_none());
    }
}
