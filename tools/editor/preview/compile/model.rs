// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Keep Rowan cursors on the UI thread and the editable graph with its compiler.

use super::{ByteFormat, DocumentCache, SourceFileVersion, SourceFileVersionMap, SourcePath, Url};
use i_slint_compiler::{
    object_tree::{ElementLocation, ElementProperty},
    parser::{SendableDocument, syntax_nodes},
};
use std::{collections::HashMap, rc::Rc, sync::mpsc};
use tokio::sync::oneshot;

pub(super) enum Job {
    Query(Box<dyn FnOnce(&DocumentCache) + Send>),
    Catalog(oneshot::Sender<super::Catalog>),
}

pub(super) struct Snapshot {
    documents: Vec<SendableDocument>,
    versions: SourceFileVersionMap,
    format: ByteFormat,
    scheme_hook: Option<ElementProperty>,
}

impl Snapshot {
    pub fn new(cache: &DocumentCache, mut versions: SourceFileVersionMap) -> Self {
        let documents = cache
            .all_documents()
            .filter_map(|doc| {
                let node = doc.node.as_ref()?;
                let path = node.source_file.path();
                versions.insert(path.clone(), cache.document_version_by_path(path));
                Some(node.into())
            })
            .collect();
        Self {
            documents,
            versions,
            format: cache.format,
            scheme_hook: cache.color_scheme_hook_id(),
        }
    }
}

enum Storage {
    Local(Rc<DocumentCache>),
    Worker {
        jobs: mpsc::Sender<Job>,
        documents: HashMap<SourcePath, syntax_nodes::Document>,
        versions: SourceFileVersionMap,
        format: ByteFormat,
        scheme_hook: Option<Box<ElementProperty>>,
    },
}

/// Dropping the last handle ends the worker loop once pending requests complete.
#[derive(Clone)]
pub(in crate::preview) struct Model {
    storage: Rc<Storage>,
    revision: u64,
}

impl Model {
    fn new(storage: Storage) -> Self {
        thread_local! { static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
        let revision = NEXT.with(|next| next.replace(next.get().wrapping_add(1)));
        Self { storage: Rc::new(storage), revision }
    }

    pub fn local(cache: Rc<DocumentCache>) -> Self {
        Self::new(Storage::Local(cache))
    }

    pub(super) fn worker(snapshot: Snapshot, jobs: mpsc::Sender<Job>) -> Self {
        let Snapshot { documents, versions, format, scheme_hook } = snapshot;
        let documents = documents
            .into_iter()
            .map(syntax_nodes::Document::from)
            .map(|doc| (doc.source_file.path().clone(), doc))
            .collect();
        Self::new(Storage::Worker {
            jobs,
            documents,
            versions,
            format,
            scheme_hook: scheme_hook.map(Box::new),
        })
    }

    pub fn request_catalog(&self) -> Option<oneshot::Receiver<super::Catalog>> {
        let Storage::Worker { jobs, .. } = &*self.storage else { return None };
        let (send, receive) = oneshot::channel();
        let _ = jobs.send(Job::Catalog(send));
        Some(receive)
    }

    pub fn local_cache(&self) -> Option<Rc<DocumentCache>> {
        match &*self.storage {
            Storage::Local(cache) => Some(cache.clone()),
            Storage::Worker { .. } => None,
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn query<T: Send + 'static>(
        &self,
        query: impl FnOnce(&DocumentCache) -> T + Send + 'static,
    ) -> T {
        match &*self.storage {
            Storage::Local(cache) => query(cache),
            Storage::Worker { jobs, .. } => {
                let (send, receive) = mpsc::channel();
                jobs.send(Job::Query(Box::new(move |cache| {
                    let _ = send.send(query(cache));
                })))
                .expect("preview worker stopped");
                receive.recv().expect("preview worker stopped")
            }
        }
    }

    pub fn request<T: Send + 'static>(
        &self,
        query: impl FnOnce(&DocumentCache) -> T + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let (send, receive) = oneshot::channel();
        let job = move |cache: &DocumentCache| {
            if !send.is_closed() {
                let _ = send.send(query(cache));
            }
        };
        match &*self.storage {
            Storage::Local(cache) => job(cache),
            Storage::Worker { jobs, .. } => {
                let _ = jobs.send(Job::Query(Box::new(job)));
            }
        }
        receive
    }

    pub fn document_syntax(&self, path: &SourcePath) -> Option<syntax_nodes::Document> {
        match &*self.storage {
            Storage::Local(cache) => cache.get_document_by_path(path)?.node.clone(),
            Storage::Worker { documents, .. } => documents.get(path).cloned().or_else(|| {
                // Files outside the import graph arrive with the project catalog.
                let path = path.clone();
                self.query(move |cache| {
                    cache.get_document_by_path(&path)?.node.as_ref().map(SendableDocument::from)
                })
                .map(Into::into)
            }),
        }
    }

    pub fn element_syntax(&self, location: &ElementLocation) -> Option<syntax_nodes::Element> {
        let document = self.document_syntax(&location.path)?;
        if !document.text_range().contains(location.offset) {
            return None;
        }
        document
            .token_at_offset(location.offset)
            .right_biased()?
            .parent_ancestors()
            .find_map(syntax_nodes::Element::new)
            .filter(|node| node.text_range().start() == location.offset)
    }

    pub fn document_version(&self, url: &Url) -> SourceFileVersion {
        match &*self.storage {
            Storage::Local(cache) => cache.document_version(url),
            Storage::Worker { versions, .. } => {
                versions.get(&SourcePath::from_url(url)).copied().unwrap_or_else(|| {
                    let url = url.clone();
                    self.query(move |cache| cache.document_version(&url))
                })
            }
        }
    }

    pub fn format(&self) -> ByteFormat {
        match &*self.storage {
            Storage::Local(cache) => cache.format,
            Storage::Worker { format, .. } => *format,
        }
    }

    pub fn color_scheme_hook_id(&self) -> Option<ElementProperty> {
        match &*self.storage {
            Storage::Local(cache) => cache.color_scheme_hook_id(),
            Storage::Worker { scheme_hook, .. } => scheme_hook.as_deref().cloned(),
        }
    }
}
