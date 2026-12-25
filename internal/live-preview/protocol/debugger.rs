// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

/// A message from the debugger to a preview.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum DebuggerToPreviewMessage {
    /// A `RequestToAut` from `slint_systest.proto`.
    /// The preview answers with a [`PreviewToDebuggerMessage::SystemTestResponse`].
    SystemTestRequest(SystemTestMessage),
}

/// A message from the debugger to a preview that expects no answer.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum DebuggerToPreviewNotification {
    /// Enters or leaves inspect mode, in which a click selects an element.
    /// The preview answers each selection with
    /// [`PreviewToDebuggerNotification::InspectSelected`] and stays in inspect mode.
    /// When it leaves inspect mode on its own, such as on Escape,
    /// it sends [`PreviewToDebuggerNotification::InspectModeLeft`].
    /// Inspect mode lasts across reloads.
    SetInspectMode { enabled: bool },
    /// Highlights an element, or removes the highlight with `None`.
    /// Like [`crate::protocol::LspToPreviewMessage::HighlightFromEditor`],
    /// it replaces the highlight that's shown.
    /// While the pointer hovers an element in inspect mode, the preview highlights only that element.
    HighlightItem { handle: Option<SystemTestHandle> },
}

/// A message from a preview to the debugger.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum PreviewToDebuggerMessage {
    /// The `AutResponse` from `slint_systest.proto` to a
    /// [`DebuggerToPreviewMessage::SystemTestRequest`],
    /// or an error if the request gets no answer,
    /// such as when no preview runs or it was built without system testing.
    SystemTestResponse(Result<SystemTestMessage, String>),
}

/// A message from a preview to the debugger that answers no request.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum PreviewToDebuggerNotification {
    /// A `SubscriptionNotification` from `slint_systest.proto`,
    /// pushed by a subscription a system-testing request created.
    /// It can arrive after the debugger unsubscribed.
    SubscriptionNotification(SystemTestMessage),
    /// A compilation finished; its `Diagnostics` follow.
    /// `success` says whether it produced a component to show.
    Reloaded { success: bool },
    /// The user selected an element in inspect mode.
    /// `source` is the file and offset of its definition, when known.
    InspectSelected { handle: SystemTestHandle, source: Option<(lsp_types::Url, u32)> },
    /// The preview left inspect mode on its own, such as on Escape.
    /// It doesn't follow a [`DebuggerToPreviewNotification::SetInspectMode`]
    /// that leaves inspect mode.
    InspectModeLeft,
}

/// A `Handle` from `slint_systest.proto`, which identifies an element or a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub struct SystemTestHandle {
    pub index: u64,
    pub generation: u64,
}

#[cfg(feature = "system-testing")]
impl From<i_slint_backend_testing::systest::proto::Handle> for SystemTestHandle {
    fn from(handle: i_slint_backend_testing::systest::proto::Handle) -> Self {
        Self { index: handle.index, generation: handle.generation }
    }
}

#[cfg(feature = "system-testing")]
impl From<SystemTestHandle> for i_slint_backend_testing::systest::proto::Handle {
    fn from(handle: SystemTestHandle) -> Self {
        Self { index: handle.index, generation: handle.generation }
    }
}

/// A protobuf-encoded message from `slint_systest.proto`.
/// Human-readable formats carry it as base64, where JSON would spell out every byte as a number.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct SystemTestMessage(#[serde(with = "protobuf")] pub Vec<u8>);

mod protobuf {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&STANDARD.encode(bytes))
        } else {
            serializer.serialize_bytes(bytes)
        }
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        if deserializer.is_human_readable() {
            let encoded = String::deserialize(deserializer)?;
            STANDARD.decode(encoded).map_err(serde::de::Error::custom)
        } else {
            Vec::deserialize(deserializer)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_encodes_protobuf_as_base64() {
        let request = DebuggerToPreviewMessage::SystemTestRequest(SystemTestMessage(vec![8, 1]));
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"SystemTestRequest":"CAE="}"#);
        assert_eq!(serde_json::from_str::<DebuggerToPreviewMessage>(&json).unwrap(), request);

        for response in [Ok(SystemTestMessage(vec![8, 1])), Err("failed".to_string())] {
            let response = PreviewToDebuggerMessage::SystemTestResponse(response);
            let json = serde_json::to_string(&response).unwrap();
            assert_eq!(serde_json::from_str::<PreviewToDebuggerMessage>(&json).unwrap(), response);
        }
        let ok = PreviewToDebuggerMessage::SystemTestResponse(Ok(SystemTestMessage(vec![8, 1])));
        assert_eq!(serde_json::to_string(&ok).unwrap(), r#"{"SystemTestResponse":{"Ok":"CAE="}}"#);
    }
}
