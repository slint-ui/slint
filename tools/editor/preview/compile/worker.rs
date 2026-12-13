// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Only the runtime result crosses threads. The editable graph stays with its compiler.

use super::{PreviewBuild, SourceCodeCache, SourceFileVersionMap};
use crate::preview::catalog;
use i_slint_compiler::poll_ready;
use i_slint_editor_preview::DocumentCache;
use lsp_types::Url;
use std::{
    cell::RefCell,
    collections::HashSet,
    rc::Rc,
    sync::{Arc, mpsc},
};
use tokio::sync::oneshot;

type ModelJob = Box<dyn FnOnce(&DocumentCache) + Send>;

/// Dropping the last handle ends the worker loop after queued jobs finish.
#[derive(Clone)]
pub(in crate::preview) struct ModelWorker {
    jobs: mpsc::Sender<ModelJob>,
    pub revision: u64,
}

impl ModelWorker {
    pub fn request<T: Send + 'static>(
        &self,
        job: impl FnOnce(&DocumentCache) -> T + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let (send, receive) = oneshot::channel();
        let _ = self.jobs.send(Box::new(move |model| {
            if !send.is_closed() {
                let _ = send.send(job(model));
            }
        }));
        receive
    }
}

pub(super) struct WorkerOutput {
    pub result: slint_interpreter::SendableCompilationResult,
    pub reads: HashSet<Url>,
    pub versions: SourceFileVersionMap,
    pub worker: ModelWorker,
}

pub(super) async fn start(
    build: PreviewBuild,
    sources: Arc<SourceCodeCache>,
    revision: u64,
) -> std::io::Result<WorkerOutput> {
    let (sender, receiver) = oneshot::channel();
    let (jobs, requests) = mpsc::channel();
    std::thread::Builder::new().name("slint-editor-compiler".into()).spawn(move || {
        let reads = Rc::new(RefCell::new(HashSet::new()));
        let (compiler, versions) = build.compiler_for_snapshot(sources.clone(), reads.clone());
        let (result, model) = poll_ready(build.build(&compiler));
        let output = WorkerOutput {
            result: result.into_send(),
            reads: reads.take(),
            versions: versions.borrow().clone(),
            worker: ModelWorker { jobs, revision },
        };
        // The preview can render before the catalog has loaded the rest of the project.
        if sender.send(output).is_err() {
            return;
        }
        let Some(model) = model else { return };
        let mut cache = DocumentCache::new_from_raw_parts(model, None, versions, build.format());
        catalog::load_project_sources(&mut cache, &sources);
        for job in requests {
            job(&cache);
        }
    })?;
    receiver.await.map_err(std::io::Error::other)
}
