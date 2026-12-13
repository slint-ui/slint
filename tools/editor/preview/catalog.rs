// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! The palette lists components from the whole project, including files outside the import graph.

use super::{PREVIEW_STATE, SourceCodeCache, document_cache, element_catalog, reload_preview, ui};
use i_slint_compiler::{diagnostics::BuildDiagnostics, source_path::SourcePath};
use i_slint_editor_preview::{
    DocumentCache,
    component_catalog::{self, ComponentInformation},
};
use std::rc::Rc;

pub(super) fn refresh(model: Rc<DocumentCache>) -> Rc<DocumentCache> {
    let Some(worker) = PREVIEW_STATE.with_borrow(|state| state.model_worker.clone()) else {
        let project = project_model(&model);
        publish(collect(&project));
        PREVIEW_STATE.with_borrow(|state| state.document_cache.replace(Some(project.clone())));
        return project;
    };

    PREVIEW_STATE.with_borrow(|state| {
        if let Some(api) = state.api.upgrade() {
            api.set_catalog_loading(state.known_components.is_empty());
        }
    });
    let requested = Rc::downgrade(&model);
    let response = worker.request(collect);
    slint::spawn_local(async move {
        let catalog = response.await;
        let Some(current) = document_cache() else { return };
        if !requested.ptr_eq(&Rc::downgrade(&current)) {
            return;
        }
        if PREVIEW_STATE.with_borrow(|state| state.input_revision != worker.revision) {
            reload_preview();
            return;
        }
        publish(catalog.unwrap_or_else(|_| collect(&project_model(&current))));
    })
    .unwrap();
    model
}

pub(super) fn load_project_sources(
    document_cache: &mut DocumentCache,
    source_code: &SourceCodeCache,
) {
    for (url, cache_entry) in source_code {
        if SourcePath::from_url(url).file_name() == Some(i_slint_compiler::project_file::FILE_NAME)
        {
            continue;
        }
        if document_cache.get_document(url).is_none() {
            i_slint_editor_preview::util::poll_once(document_cache.load_url(
                url,
                cache_entry.version,
                cache_entry.code.to_string(),
                &mut BuildDiagnostics::default(),
            ));
        }
    }
}

pub(super) fn project_model(cache: &DocumentCache) -> Rc<DocumentCache> {
    let mut snapshot = cache.snapshot().unwrap();
    let sources = PREVIEW_STATE.with_borrow(|state| state.source_code.clone());
    load_project_sources(&mut snapshot, &sources);
    Rc::new(snapshot)
}

fn collect(document_cache: &DocumentCache) -> Vec<ComponentInformation> {
    let mut components = Vec::new();
    component_catalog::builtin_components(document_cache, &mut components);
    component_catalog::all_exported_components(
        document_cache,
        &mut |component| !component.is_global && !component.is_interface,
        &mut components,
    );
    for widget in element_catalog::WIDGETS {
        if !components
            .iter()
            .any(|component| component.is_std_widget && component.name == widget.type_name)
        {
            components.push(component_catalog::std_widgets_info(widget.type_name, false));
        }
    }

    for url in document_cache.all_urls().filter(|url| url.scheme() != "builtin") {
        component_catalog::file_local_components(document_cache, &url, &mut components);
    }

    components
}

fn publish(components: Vec<ComponentInformation>) {
    PREVIEW_STATE.with_borrow_mut(|state| {
        state.known_components = components;
        if let Some(api) = state.api.upgrade() {
            ui::ui_set_project_components(&api, &state.known_components);
            api.set_catalog_loading(false);
        }
    });
}
