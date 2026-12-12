// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::collections::BTreeMap;

use lsp_types::Url;

use super::{PairingRejection, PreviewComponent, Result, SourceFileVersion};

/// Where the local preview is rendered. Remote viewers are layered on top
/// of one of these via [`super::LspToPreviewMessage::RemoteConnectionState`];
/// they aren't a target of their own.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewTarget {
    ChildProcess,
    EmbeddedWasm,
    Dummy,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[cfg_attr(test, derive(PartialEq))]
pub enum PreviewToLspMessage {
    /// Report diagnostics to editor.
    Diagnostics {
        uri: Url,
        version: SourceFileVersion,
        #[serde(with = "json_encoded")]
        diagnostics: Vec<lsp_types::Diagnostic>,
    },
    /// Show a document in the editor.
    ShowDocument { file: Url, selection: lsp_types::Range, take_focus: bool },
    /// Switch between native and WASM preview (if supported)
    PreviewTypeChanged { target: PreviewTarget },
    /// Request all documents and configuration to be sent from the LSP to the
    /// Preview. `settings` names the user-settings files the preview wants
    /// restored; the LSP replies with a
    /// [`super::LspToPreviewMessage::SetUserSettings`] for each one that exists.
    RequestState {
        #[serde(default)]
        files: Vec<Url>,
        #[serde(default)]
        settings: Vec<String>,
    },
    /// Persist a user-settings blob. The LSP writes `contents` verbatim to the
    /// file named `name`; it never interprets the payload.
    UpdateUserSettings { name: String, contents: String },
    /// Pass a `WorkspaceEdit` on to the editor
    SendWorkspaceEdit {
        label: Option<String>,
        edit: lsp_types::WorkspaceEdit,
        /// Source revisions to check before writing to disk in the standalone Visual Editor.
        #[serde(default)]
        fingerprints: BTreeMap<Url, u64>,
    },
    /// Pass a `ShowMessage` notification on to the editor
    SendShowMessage { message: lsp_types::ShowMessageParams },
    /// Send a telemetry event
    TelemetryEvent(serde_json::Map<String, serde_json::Value>),
    /// A debug message from the preview, to be shown by the LSP
    DebugMessage {
        /// location is the file path, plus the line and column
        location: Option<(std::path::PathBuf, usize, usize)>,
        message: String,
    },
    /// The preview UI asked to connect to a remote viewer. The LSP main
    /// process owns the WebSocket; the addresses are tried in order.
    ConnectRemote { addresses: Vec<String>, port: u16 },
    /// The preview UI asked to disconnect the remote viewer.
    DisconnectRemote,
    /// The user typed a pairing code into the preview UI. Carries the code
    /// itself; the LSP runs the SPAKE2 exchange with it.
    SubmitPairingCode { code: String },
    /// The user dismissed the pairing prompt in the preview UI.
    CancelPairing,
    /// The user agreed to connect to a viewer that has pairing disabled,
    /// knowing the session will not be encrypted.
    AcceptUnpairedConnection,
    /// Answer to [`super::LspToPreviewMessage::Ping`], consumed by the LSP's
    /// WebSocket connector.
    Pong,
    /// Ask the LSP to load a component and answer with
    /// [`super::LspToPreviewMessage::ShowPreview`].
    RequestPreview { component: PreviewComponent },
    /// First message on a remote connection: the viewer is ready for
    /// [`super::LspToPreviewMessage::PairingHello`]. See [`super::pairing`].
    PairingReady,
    /// The client offered no usable token, so the viewer is now showing a
    /// pairing code and waiting for the user to type it. `element` starts
    /// the SPAKE2 exchange the code is established through; a fresh one is
    /// sent for every attempt. `code_digits` is the length of the code, which
    /// may be longer than [`super::pairing::CODE_DIGITS`] if it's pinned.
    PairingRequired {
        attempts_left: u8,
        expires_in_seconds: u16,
        code_digits: u8,
        element: super::pairing::Element,
    },
    /// The client announced a token this viewer issued, so the viewer opens
    /// the reconnect exchange, with the token as the secret and nobody on
    /// the screen. Answered like a code prompt, by
    /// [`super::LspToPreviewMessage::PairingResponse`].
    PairingTokenChallenge { element: super::pairing::Element },
    /// The viewer derived the same key, and proves it. The session is
    /// sealed from the next frame on.
    PairingConfirm { confirmation: super::pairing::Confirmation },
    /// Pairing is disabled on this viewer, so there is nothing to prove and
    /// the session stays plaintext. Nothing else ends with this message: a
    /// code or token exchange ends with [`Self::PairingConfirm`].
    PairingAccepted,
    /// The client is not authenticated. Whether retrying is worthwhile is
    /// [`PairingRejection::is_terminal`].
    PairingRejected { reason: PairingRejection },
    /// The preview exited.
    Exited,
    /// Clear the highlight in the visual editor run preview.
    ClearHighlight,
    /// Highlight an element in the visual editor run preview without showing it in the editor.
    /// `None` clears the highlight.
    HighlightInRunPreview { url: Option<Url>, offset: u32 },
    /// The preview UI asked to show the design on a microcontroller connected to
    /// this serial port. The LSP main process compiles the design and sends it.
    ConnectSerial { port: String },
    /// A message for the debugger.
    /// The Springboard passes it on, the LSP drops it.
    /// It carries the `id` of the [`super::LspToPreviewMessage::Debugger`] it answers.
    Debugger { id: u64, message: super::PreviewToDebuggerMessage },
    /// A message for the debugger that answers no request.
    /// The Springboard passes it on, the LSP drops it.
    DebuggerNotification(super::PreviewToDebuggerNotification),
    /// Restore the confirmed snapshot in the standalone Visual Editor.
    RestoreFiles { files: BTreeMap<Url, RestoreFile> },
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct RestoreFile {
    /// Fingerprint of the preview's cached contents. When absent, Restore overwrites or recreates the file.
    pub expected: Option<u64>,
    pub contents: Vec<u8>,
}

impl PreviewToLspMessage {
    /// Whether the LSP takes this message from a remote viewer.
    ///
    /// A remote viewer runs on someone else's machine: it may report what it
    /// compiled and ask for the files it needs, and nothing else. That, not
    /// "does it reach the editor", is where the line is — a viewer's whole job
    /// is to send back diagnostics.
    ///
    /// Listed positively on purpose: a new variant stays refused until it is
    /// deliberately allowed.
    pub fn is_allowed_from_remote_viewer(&self) -> bool {
        matches!(
            self,
            Self::Diagnostics { .. } | Self::DebugMessage { .. } | Self::RequestState { .. }
        )
    }
}

/// `lsp_types` omits empty optional fields when serializing, which the
/// remote preview's postcard encoding can't read back, so these travel as JSON.
mod json_encoded {
    use serde::{Deserialize as _, de::Error as _, ser::Error as _};

    pub fn serialize<S: serde::Serializer, T: serde::Serialize>(
        value: &T,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&serde_json::to_string(value).map_err(S::Error::custom)?)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
        deserializer: D,
    ) -> Result<T, D::Error> {
        serde_json::from_str(&String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

/// One transport from a preview back to the LSP.
pub trait PreviewToLsp {
    fn send(&self, message: &PreviewToLspMessage) -> Result<()>;

    /// Tell the editor about diagnostics
    ///
    /// Sends the files in URL order, so every receiver sees a compilation's diagnostics in the same order.
    fn notify_diagnostics(
        &self,
        diagnostics: BTreeMap<lsp_types::Url, (SourceFileVersion, Vec<lsp_types::Diagnostic>)>,
    ) -> Result<()> {
        for (uri, (version, diagnostics)) in diagnostics {
            self.send(&PreviewToLspMessage::Diagnostics { uri, version, diagnostics })?;
        }
        Ok(())
    }

    /// Ask the editor to show some document
    fn ask_editor_to_show_document(
        &self,
        file: lsp_types::Url,
        selection: lsp_types::Range,
        take_focus: bool,
    ) -> Result<()> {
        if selection.start.character == 0 || selection.end.character == 0 {
            return Ok(());
        }
        self.send(&PreviewToLspMessage::ShowDocument { file, selection, take_focus })
    }

    /// Sends a telemetry event
    fn send_telemetry(&self, data: &mut [(String, serde_json::Value)]) -> Result<()> {
        let object = {
            let mut object = serde_json::Map::new();
            for (name, value) in data.iter_mut() {
                object.insert(std::mem::take(name), std::mem::take(value));
            }
            object
        };
        if let Err(err) = self.send(&PreviewToLspMessage::TelemetryEvent(object)) {
            tracing::error!("Failed to send telemetry event: {err}");
            return Err(err);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_survive_the_wire_format() {
        let message = PreviewToLspMessage::Diagnostics {
            uri: Url::parse("file:///app.slint").unwrap(),
            version: Some(3),
            diagnostics: vec![lsp_types::Diagnostic {
                severity: Some(lsp_types::DiagnosticSeverity::WARNING),
                message: "unused property".into(),
                ..Default::default()
            }],
        };
        let bytes = postcard::to_allocvec(&message).unwrap();
        let PreviewToLspMessage::Diagnostics { version, diagnostics, .. } =
            postcard::from_bytes(&bytes).unwrap()
        else {
            panic!("Expected diagnostics");
        };
        assert_eq!(version, Some(3));
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].severity, Some(lsp_types::DiagnosticSeverity::WARNING));
        assert_eq!(diagnostics[0].message, "unused property");
    }
}
