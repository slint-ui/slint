// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::{
    displays,
    ui::{self, Display},
    workspace_edit,
};
use i_slint_compiler::diagnostics::SourceFile;
use i_slint_editor_preview::{ByteFormat, util};
use jsonc_parser::{ParseOptions, ast, common::Ranged};
use serde::{Deserialize, Serialize};
use slint::ComponentHandle;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
struct VisualEditorSettings {
    #[serde(default, rename = "canvas-presets")]
    displays: Vec<Display>,
}

fn parse(source: &str) -> Result<ast::Value<'_>, String> {
    jsonc_parser::parse_to_ast(
        source,
        &Default::default(),
        &ParseOptions {
            allow_comments: true,
            allow_loose_object_property_names: false,
            allow_trailing_commas: false,
            allow_missing_commas: false,
            allow_single_quoted_strings: false,
            allow_hexadecimal_numbers: false,
            allow_unary_plus_numbers: false,
            allow_bare_decimal_point_numbers: false,
            allow_non_finite_numbers: false,
            allow_extended_string_escapes: false,
        },
    )
    .map_err(|error| error.to_string())?
    .value
    .ok_or_else(|| "Project file must contain a JSON object".into())
}

fn property<'tree, 'source>(
    object: &'tree ast::Object<'source>,
    name: &str,
) -> Result<Option<&'tree ast::Value<'source>>, String> {
    let mut properties = object.properties.iter().filter(|property| property.name.as_str() == name);
    let value = properties.next().map(|property| &property.value);
    if properties.next().is_some() {
        return Err(format!("Duplicate '{name}' property"));
    }
    Ok(value)
}

fn object<'tree, 'source>(
    value: &'tree ast::Value<'source>,
    name: &str,
) -> Result<&'tree ast::Object<'source>, String> {
    value.as_object().ok_or_else(|| format!("'{name}' must be an object"))
}

fn child_property<'tree, 'source>(
    value: Option<&'tree ast::Value<'source>>,
    parent: &str,
    name: &str,
) -> Result<Option<&'tree ast::Value<'source>>, String> {
    value.map(|value| property(object(value, parent)?, name)).transpose().map(Option::flatten)
}

fn validate_displays(displays: &[Display]) -> Result<(), String> {
    if displays.iter().any(|display| display.width <= 0 || display.height <= 0) {
        return Err("Display width and height must be positive integers".into());
    }
    Ok(())
}

pub(super) fn read_displays(source: &str) -> Result<Vec<Display>, String> {
    let root = parse(source)?;
    let displays = property(object(&root, "Project file")?, "metadata")
        .and_then(|metadata| child_property(metadata, "metadata", "visual-editor"))
        .and_then(|settings| child_property(settings, "visual-editor", "canvas-presets"))?;
    let Some(displays) = displays else { return Ok(Vec::new()) };
    let displays = displays.as_array().ok_or("'canvas-presets' must be an array")?;
    let displays = displays
        .elements
        .iter()
        .map(|display| {
            let display = object(display, "Display")?;
            let dimension = |name| {
                property(display, name)?
                    .and_then(ast::Value::as_number_lit)
                    .and_then(|number| number.value.parse::<i32>().ok())
                    .ok_or_else(|| format!("Display '{name}' must be a positive integer"))
            };
            let width = dimension("width")?;
            let height = dimension("height")?;
            let name = match property(display, "name")? {
                Some(value) => value
                    .as_string_lit()
                    .ok_or("Display name must be a string")?
                    .value
                    .as_ref()
                    .into(),
                None => slint::format!("{width} × {height}"),
            };
            Ok(Display { width, height, name })
        })
        .collect::<Result<Vec<_>, String>>()?;
    validate_displays(&displays)?;
    Ok(displays)
}

pub(super) fn update_displays_edit(
    source_file: &SourceFile,
    version: Option<i32>,
    displays: &[Display],
    format: ByteFormat,
) -> Result<lsp_types::WorkspaceEdit, String> {
    validate_displays(displays)?;
    let source = source_file.source().ok_or("Project file has no contents")?;
    let settings = serde_json::to_string(&VisualEditorSettings { displays: displays.to_vec() })
        .map_err(|error| error.to_string())?;
    let root = parse(source)?;
    let root = object(&root, "Project file")?;
    let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let (root_indent, property_indent) = object_indentation(source, root, "", "    ");
    let indent = property_indent
        .strip_prefix(&root_indent)
        .filter(|indent| !indent.is_empty())
        .unwrap_or("    ");
    let (range, replacement) = match property(root, "metadata")? {
        Some(metadata) => {
            let metadata = object(metadata, "metadata")?;
            match property(metadata, "visual-editor")? {
                Some(value) => (value.range().start..value.range().end, settings),
                None => {
                    let (base, child) =
                        object_indentation(source, metadata, &property_indent, indent);
                    insert_property(
                        source,
                        metadata,
                        "visual-editor",
                        &settings,
                        &base,
                        &child,
                        newline,
                    )
                }
            }
        }
        None => {
            let value = format!(
                "{{{newline}{property_indent}{indent}\"visual-editor\": {settings}{newline}{property_indent}}}"
            );
            insert_property(
                source,
                root,
                "metadata",
                &value,
                &root_indent,
                &property_indent,
                newline,
            )
        }
    };
    let edit = lsp_types::TextEdit {
        range: lsp_types::Range::new(
            util::text_size_to_lsp_position(source_file, (range.start as u32).into(), format),
            util::text_size_to_lsp_position(source_file, (range.end as u32).into(), format),
        ),
        new_text: replacement,
    };
    let document = lsp_types::TextDocumentEdit {
        text_document: lsp_types::OptionalVersionedTextDocumentIdentifier {
            uri: source_file.path().to_url().ok_or("Project file has no URL")?,
            version,
        },
        edits: vec![lsp_types::OneOf::Left(edit)],
    };
    Ok(i_slint_editor_preview::editing::create_workspace_edit_from_text_document_edits(vec![
        document,
    ]))
}

fn line_indentation(source: &str, offset: usize) -> Option<&str> {
    let line_start = source[..offset].rfind('\n').map_or(0, |offset| offset + 1);
    let prefix = &source[line_start..offset];
    prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t')).then_some(prefix)
}

fn object_indentation(
    source: &str,
    object: &ast::Object<'_>,
    fallback: &str,
    indent: &str,
) -> (String, String) {
    let base = line_indentation(source, object.range.start)
        .or_else(|| line_indentation(source, object.range.end - 1))
        .unwrap_or(fallback)
        .to_string();
    let child = object
        .properties
        .iter()
        .find_map(|property| line_indentation(source, property.range.start))
        .map_or_else(|| format!("{base}{indent}"), str::to_string);
    (base, child)
}

fn insert_property(
    source: &str,
    object: &ast::Object<'_>,
    name: &str,
    value: &str,
    base: &str,
    indent: &str,
    newline: &str,
) -> (std::ops::Range<usize>, String) {
    let closing = object.range.end - 1;
    let closing_indent = line_indentation(source, closing);
    let insertion = closing - closing_indent.map_or(0, str::len);
    let last = object.properties.last();
    let start = last.map_or(object.range.start + 1, |property| property.value.range().end);
    let mut replacement = if last.is_some() { ",".to_owned() } else { String::new() };
    replacement.push_str(&source[start..insertion]);
    if !replacement.ends_with('\n') {
        replacement.push_str(newline);
    }
    replacement.push_str(&format!("{indent}\"{name}\": {value}{newline}"));
    if closing_indent.is_none() {
        replacement.push_str(base);
    }
    (start..insertion, replacement)
}

fn project_url(state: &super::PreviewState) -> Option<lsp_types::Url> {
    state.current_project_root.as_ref()?.join(i_slint_compiler::project_file::FILE_NAME).ok()
}

fn relative_main_file(root: &std::path::Path, path: &std::path::Path) -> Result<String, String> {
    let path = i_slint_compiler::source_path::clean_path(&root.join(path));
    let relative =
        path.strip_prefix(root).map_err(|_| tr::tr!("Choose a file inside the project folder."))?;
    if !relative.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("slint")) {
        return Err(tr::tr!("Choose a file with the .slint extension."));
    }
    Ok(relative.to_str().ok_or("Invalid main file path")?.replace(std::path::MAIN_SEPARATOR, "/"))
}

fn entered_main_file(root: &std::path::Path, name: &str) -> Result<String, String> {
    let path = std::path::Path::new(name.trim());
    if path.file_name().is_none() {
        return Err(tr::tr!("Enter a main file name."));
    }
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("slint")) {
        return relative_main_file(root, path);
    }
    relative_main_file(root, &path.with_added_extension("slint"))
}

#[derive(Default, PartialEq)]
pub(super) enum SetupState {
    #[default]
    WaitingForSync,
    WaitingForFiles,
    Done,
}

pub(super) fn files_scanned() {
    super::PREVIEW_STATE.with_borrow_mut(|state| {
        if state.setup_state == SetupState::WaitingForFiles {
            offer_setup(state, None);
        }
    });
}

// Initial sync ends with SetConfiguration for an empty workspace, or ShowPreview
// when the host loaded a source. Later file selections must respect dismissal.
pub(super) fn offer_setup(state: &mut super::PreviewState, source: Option<&lsp_types::Url>) {
    use slint::Model;
    if state.setup_state == SetupState::Done || state.current_project_root.is_none() {
        return;
    }
    state.setup_state = SetupState::Done;
    let Some(editor) = &state.editor_ui else { return };
    let project = editor.global::<ui::Project>();
    if project.get_project_file_state() != ui::ProjectFileState::Missing {
        return;
    }
    let main = if let Some(source) = source {
        let Some(root) =
            state.current_project_root.as_ref().and_then(|url| url.to_file_path().ok())
        else {
            return;
        };
        let Ok(path) = source.to_file_path() else { return };
        let Ok(main) = relative_main_file(&root, &path) else { return };
        main
    } else if !project.get_files_scanned() {
        state.setup_state = SetupState::WaitingForFiles;
        return;
    } else if project
        .get_file_tree()
        .iter()
        .any(|row| row.indent_level == 0 && row.kind == ui::FileTreeNodeKind::File)
    {
        String::new()
    } else {
        "main.slint".into()
    };
    project.set_setup_main_file(main.into());
    project.set_setup_visible(true);
}

pub(super) fn setup_timed_out(state: &super::PreviewState) {
    if let Some(editor) = &state.editor_ui {
        let project = editor.global::<ui::Project>();
        if project.get_setup_visible()
            && project_url(state).is_some_and(|url| state.pending_documents.contains(&url))
        {
            project.set_setup_error(
                tr::tr!("The editor did not receive the project file. Try again.").into(),
            );
        }
    }
}

pub(super) fn setup(editor: &ui::EditorUi) {
    let project = editor.global::<ui::Project>();
    #[cfg(not(target_arch = "wasm32"))]
    project.on_choose_main_file(|| {
        let Some((editor, root, generation)) = super::PREVIEW_STATE.with_borrow(|state| {
            Some((
                state.editor_ui.as_ref()?.clone_strong(),
                state.current_project_root.as_ref()?.to_file_path().ok()?,
                state.project_generation,
            ))
        }) else {
            return;
        };
        // TODO: Unify this with the image picker. A remote host's native dialog
        // would open on the wrong machine.
        let Some(path) = crate::file_dialog::create(Some(editor.window().window_handle()))
            .set_title(tr::tr!("Choose Main File"))
            .set_directory(&root)
            .add_filter(tr::tr!("Slint files"), &["slint"])
            .pick_file()
        else {
            return;
        };
        if !super::is_current_project_generation(generation) {
            return;
        }
        let project = editor.global::<ui::Project>();
        match relative_main_file(&root, &path) {
            Ok(main) => {
                project.set_setup_main_file(main.into());
                project.set_setup_error(Default::default());
            }
            Err(error) => project.set_setup_error(error.into()),
        }
    });
    project.on_trimmed(|text| text.trim().into());
    let weak = editor.as_weak();
    project.on_save_project_file(move |main| {
        let Some(editor) = weak.upgrade() else { return };
        let project = editor.global::<ui::Project>();
        project.set_setup_error(Default::default());
        if let Err(error) = save_project_file(&main) {
            project.set_setup_error(error.into());
        }
    });
}

fn setup_edit(
    source: Option<&SourceFile>,
    main: &str,
    format: ByteFormat,
) -> Result<lsp_types::TextEdit, String> {
    let Some(file) = source else {
        let manifest = serde_json::json!({ "edition": i_slint_compiler::project_file::SlintEdition::current(), "main": main });
        return Ok(lsp_types::TextEdit::new(Default::default(), format!("{manifest:#}\n")));
    };
    let source = file.source().ok_or("Project file has no contents")?;
    let root = parse(source)?;
    let root = object(&root, "Project file")?;
    let value = serde_json::Value::from(main).to_string();
    let (range, replacement) = if let Some(old) = property(root, "main")? {
        (old.range().start..old.range().end, value)
    } else {
        let (base, indent) = object_indentation(source, root, "", "    ");
        let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
        insert_property(source, root, "main", &value, &base, &indent, newline)
    };
    Ok(lsp_types::TextEdit::new(
        lsp_types::Range::new(
            util::text_size_to_lsp_position(file, (range.start as u32).into(), format),
            util::text_size_to_lsp_position(file, (range.end as u32).into(), format),
        ),
        replacement,
    ))
}

fn save_project_file(main: &str) -> Result<(), String> {
    use i_slint_editor_preview::editing;
    use lsp_types::{CreateFile, CreateFileOptions, DocumentChangeOperation, ResourceOp};
    let (url, source, format) = super::PREVIEW_STATE
        .with_borrow(|state| {
            let url = project_url(state)?;
            let source = state.source_code.get(&url).map(|entry| {
                let file =
                    std::sync::Arc::new(i_slint_compiler::diagnostics::SourceFileInner::new(
                        i_slint_compiler::source_path::SourcePath::from_url(&url),
                        entry.code.to_string(),
                    ));
                (file, entry.version)
            });
            Some((url, source, state.format()))
        })
        .ok_or("No project available")?;
    let root = url.to_file_path().map_err(|_| "Expected a local project")?;
    let root = root.parent().ok_or("Missing project root")?;
    let main = entered_main_file(root, main)?;
    let edit = setup_edit(source.as_ref().map(|(file, _)| file), &main, format)?;
    if let Some((_, version)) = source {
        let edit = editing::create_workspace_edit(url, version, vec![edit]);
        workspace_edit::send_with_callback(
            "Update project file".into(),
            edit,
            true,
            Default::default(),
            |sent| {
                if !sent {
                    super::PREVIEW_STATE.with_borrow(|state| {
                        if let Some(editor) = &state.editor_ui {
                            editor.global::<ui::Project>().set_setup_error(
                                tr::tr!("Could not submit project file changes.").into(),
                            );
                        }
                    });
                }
            },
        );
    } else {
        let main_url =
            lsp_types::Url::from_file_path(root.join(&main)).map_err(|_| "Invalid main file")?;
        let initial = lsp_types::TextEdit::new(
            Default::default(),
            crate::startup::DEFAULT_MAIN_FILE_CONTENTS.into(),
        );
        let mut operations = Vec::new();
        // The source cache doesn't include every file in the project. Let the host
        // create the main file only if it doesn't already exist.
        for (uri, options, edit) in [
            (
                main_url,
                Some(CreateFileOptions { ignore_if_exists: Some(true), overwrite: None }),
                initial,
            ),
            (url.clone(), None, edit),
        ] {
            let create = CreateFile { uri: uri.clone(), options, annotation_id: None };
            let document = editing::create_text_document_edit(uri, None, vec![edit]);
            operations.push(DocumentChangeOperation::Op(ResourceOp::Create(create)));
            operations.push(DocumentChangeOperation::Edit(document));
        }
        workspace_edit::send_file_operations(operations)?;
        super::PREVIEW_STATE
            .with_borrow_mut(|state| state.wait_for_documents(std::iter::once(&url)));
    }
    Ok(())
}

pub(super) fn reset() {
    displays::restore_selection();
    let snapshot = super::PREVIEW_STATE
        .with_borrow(|state| Some((state.editor_ui.as_ref()?.clone_strong(), project_url(state))));
    let Some((editor, url)) = snapshot else { return };
    let project = editor.global::<ui::Project>();
    project.set_setup_visible(false);
    project.set_setup_main_file(Default::default());
    project.set_setup_error(Default::default());
    project.set_project_file_state(ui::ProjectFileState::Missing);
    displays::publish(&editor.global::<ui::Displays>(), false, Vec::new());
    if let Some(url) = url {
        refresh(&url, false);
    }
}

pub(super) fn refresh(url: &lsp_types::Url, received_pending: bool) {
    let snapshot = super::PREVIEW_STATE.with_borrow(|state| {
        if project_url(state).as_ref() != Some(url) {
            return None;
        }
        Some((
            state.editor_ui.as_ref()?.clone_strong(),
            state.source_code.get(url).map(|source| source.code.to_string()),
        ))
    });
    let Some((editor, source)) = snapshot else { return };
    let project = editor.global::<ui::Project>();
    let mut main = None;
    let (file_state, displays) = match source {
        None => (ui::ProjectFileState::Missing, Vec::new()),
        Some(source) => {
            let parsed = i_slint_compiler::project_file::ProjectFile::parse(
                i_slint_compiler::source_path::SourcePath::from_url(url),
                source.as_bytes().to_vec(),
            )
            .map_err(|error| error.to_string())
            .and_then(|manifest| {
                if received_pending && project.get_setup_visible() {
                    main = manifest.main().and_then(|path| path.to_url());
                }
                read_displays(&source)
            });
            match parsed {
                Ok(displays) => (ui::ProjectFileState::Available, displays),
                Err(error) => {
                    tracing::warn!("Cannot load project displays: {error}");
                    (ui::ProjectFileState::Invalid, Vec::new())
                }
            }
        }
    };
    if file_state != ui::ProjectFileState::Missing {
        if file_state == ui::ProjectFileState::Available
            && let Some(main) = main
        {
            super::request_preview(super::PreviewComponent { url: main, component: None });
        }
        project.set_setup_visible(false);
    }
    project.set_project_file_state(file_state);
    displays::publish(&editor.global::<ui::Displays>(), false, displays);
}

pub(super) fn update(
    displays: &[Display],
    accepted: impl FnOnce() + 'static,
) -> Result<(), String> {
    let (url, version, source) = super::PREVIEW_STATE
        .with_borrow(|state| {
            let editor = state.editor_ui.as_ref()?;
            if editor.global::<ui::Project>().get_project_file_state()
                != ui::ProjectFileState::Available
            {
                return None;
            }
            let url = project_url(state)?;
            let source = state.source_code.get(&url)?;
            Some((url, source.version, source.code.to_string()))
        })
        .ok_or("No editable project file")?;
    let source_file = std::sync::Arc::new(i_slint_compiler::diagnostics::SourceFileInner::new(
        i_slint_compiler::source_path::SourcePath::from_url(&url),
        source,
    ));
    let format = super::PREVIEW_STATE.with_borrow(super::PreviewState::format);
    let edit = update_displays_edit(&source_file, version, displays, format)?;
    let edited = i_slint_editor_preview::editing::text_edit::apply_workspace_edit_with_source(
        &edit,
        format,
        |_| Some(source_file.clone()),
    )
    .map_err(|error| error.to_string())?;
    if edited.iter().all(|edited| source_file.source() == Some(edited.contents.as_str())) {
        accepted();
        return Ok(());
    }
    if !workspace_edit::send_with_callback(
        "Update displays".into(),
        edit,
        true,
        Default::default(),
        move |sent| {
            if sent {
                accepted();
            }
        },
    ) {
        return Err("Could not submit display changes".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_compiler::diagnostics::SourceFileInner;
    use slint::Model;
    use ui::DisplayId;

    fn project_editor(root: &std::path::Path) -> ui::EditorUi {
        let editor = crate::preview::tests::availability_test_editor();
        crate::preview::tests::apply_availability_test_source(
            &editor,
            "export component Main inherits Rectangle {}",
            true,
        );
        crate::preview::PREVIEW_STATE.with_borrow_mut(|state| {
            state.current_project_root = Some(lsp_types::Url::from_directory_path(root).unwrap())
        });
        displays::setup(&editor);
        displays::load_settings();
        reset();
        editor
    }

    fn display(width: i32, height: i32) -> Display {
        Display { name: slint::format!("{width} × {height}"), width, height }
    }

    fn project_id(index: i32) -> DisplayId {
        DisplayId { personal: false, index }
    }

    fn publish_file(root: &std::path::Path, contents: String) {
        let url = lsp_types::Url::from_file_path(root.join("slint-project.json")).unwrap();
        crate::preview::set_contents(
            &i_slint_live_preview::protocol::VersionedUrl::new(url, None),
            contents,
        );
    }

    fn contents(widths: &[i32]) -> String {
        let displays: Vec<_> = widths.iter().map(|width| display(*width, 1080)).collect();
        serde_json::json!({"edition":"1.20","metadata":{"visual-editor":{"canvas-presets":displays}}}).to_string()
    }

    #[test]
    fn project_displays_follow_received_contents_and_require_a_manifest() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let editor = project_editor(root);
        let project = editor.global::<ui::Project>();
        let displays = editor.global::<ui::Displays>();
        let path = root.join("slint-project.json");
        assert_eq!(project.get_project_file_state(), ui::ProjectFileState::Missing);
        assert!(!displays.invoke_add_project_display(display(640, 480)));
        assert!(!path.exists());
        publish_file(root, contents(&[720, 1920]));
        assert_eq!(project.get_project_file_state(), ui::ProjectFileState::Available);
        assert!(displays.invoke_add_project_display(display(800, 600)));
        assert_eq!(displays.get_project_edit_generation(), 1);
        assert!(!displays.invoke_add_project_display(display(800, 600)));
        assert_eq!(displays.get_project_edit_generation(), 1);
        assert_eq!(displays.get_project_displays().row_count(), 2);
        for invalid in
            ["{", r#"{"unknown":true}"#, r#"{"main":42}"#, r#"{"metadata":{"visual-editor":null}}"#]
        {
            publish_file(root, invalid.into());
            assert_eq!(project.get_project_file_state(), ui::ProjectFileState::Invalid);
            assert!(!displays.invoke_add_project_display(display(640, 480)));
        }
        publish_file(root, contents(&[500]));
        assert_eq!(displays.get_project_displays().row_data(0).unwrap().width, 500);
        crate::preview::delete_document(&lsp_types::Url::from_file_path(&path).unwrap());
        assert_eq!(project.get_project_file_state(), ui::ProjectFileState::Missing);
        assert_eq!(displays.get_project_displays().row_count(), 0);
        assert!(!path.exists());
    }

    #[test]
    fn display_selection_survives_reopen_and_falls_back_after_contents_arrive() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let editor = project_editor(&root);
        let displays = editor.global::<ui::Displays>();
        let path = root.join("main.slint");
        std::fs::write(&path, "export component Main {}").unwrap();
        crate::preview::PREVIEW_STATE.with_borrow_mut(|state| {
            let mut recent =
                crate::preview::settings::Project::from_root(&root, &path, Some("Main".into()))
                    .unwrap();
            recent.selected_display_id = project_id(1);
            state.settings.add_recent_project(recent);
        });
        displays::load_settings();
        assert!(displays.get_selected_display_id().personal);
        publish_file(&root, contents(&[720, 1920]));
        assert_eq!(displays.get_selected_display_id(), project_id(1));
        assert_eq!(displays.get_selected_display().width, 1920);
        publish_file(&root, "{".into());
        assert!(displays.get_selected_display_id().personal);
        assert!(
            displays
                .invoke_update_display(DisplayId { personal: true, index: 0 }, display(800, 600))
        );
        publish_file(&root, contents(&[720, 1920]));
        assert_eq!(displays.get_selected_display_id(), project_id(1));
        let serialized =
            crate::preview::PREVIEW_STATE.with_borrow(|state| state.settings.serialize());
        crate::preview::reset_project_state(Some(
            lsp_types::Url::from_directory_path(&root).unwrap(),
        ));
        crate::preview::set_user_settings(
            crate::preview::settings::SETTINGS_FILE.into(),
            serialized,
        );
        publish_file(&root, contents(&[720, 1920]));
        assert_eq!(displays.get_selected_display_id(), project_id(1));
        publish_file(&root, contents(&[720]));
        assert_eq!(displays.get_selected_display_id(), project_id(0));
        let personal = DisplayId { personal: true, index: 1 };
        displays.invoke_select_display(personal);
        publish_file(&root, contents(&[]));
        assert_eq!(displays.get_selected_display_id(), personal);
        assert_eq!(
            crate::preview::PREVIEW_STATE
                .with_borrow(|state| state.settings.selected_display_id(&root)),
            personal
        );
    }

    #[test]
    fn display_model_changes_only_with_values_or_project_reset() {
        let directory = tempfile::tempdir().unwrap();
        let editor = project_editor(directory.path());
        let displays = editor.global::<ui::Displays>();
        let personal = displays.get_personal_displays();
        publish_file(directory.path(), contents(&[720, 1920]));
        let original = displays.get_project_displays();
        publish_file(directory.path(), format!("{}\n// comment", contents(&[720, 1920])));
        assert_eq!(displays.get_project_displays(), original);
        publish_file(directory.path(), contents(&[720, 1280]));
        assert_ne!(displays.get_project_displays(), original);
        let other = tempfile::tempdir().unwrap();
        crate::preview::reset_project_state(Some(
            lsp_types::Url::from_directory_path(other.path()).unwrap(),
        ));
        assert_eq!(displays.get_project_displays().row_count(), 0);
        assert_eq!(displays.get_personal_displays(), personal);
    }

    #[test]
    fn out_of_bounds_display_selection_uses_the_first_available_row() {
        let directory = tempfile::tempdir().unwrap();
        let editor = project_editor(directory.path());
        let displays = editor.global::<ui::Displays>();
        for index in [-1, 99] {
            displays.invoke_select_display(project_id(index));
            assert_eq!(displays.get_selected_display().name, "Desktop");
        }
        publish_file(directory.path(), contents(&[720]));
        displays.invoke_select_display(project_id(99));
        assert_eq!(displays.get_selected_display().width, 720);
        publish_file(directory.path(), contents(&[]));
        let first_personal = DisplayId { personal: true, index: 0 };
        while displays.get_personal_displays().row_count() > 1 {
            assert!(displays.invoke_delete_display(first_personal));
        }
        assert!(!displays.invoke_delete_display(first_personal));
        assert_eq!(displays.get_selected_display_id(), first_personal);
        assert_eq!(displays.get_selected_display().name, "Tablet");
        let settings = crate::preview::session_settings().unwrap();
        let reopened =
            crate::preview::settings::VisualEditorSettings::deserialize(&settings.serialize())
                .unwrap();
        assert_eq!(reopened.personal_displays, [displays.get_selected_display()]);
    }

    #[test]
    fn display_names_are_trimmed_and_must_not_be_blank() {
        let directory = tempfile::tempdir().unwrap();
        let editor = project_editor(directory.path());
        let displays = editor.global::<ui::Displays>();
        let named = |name: &str| Display { name: name.into(), ..display(800, 600) };
        let count = displays.get_personal_displays().row_count();
        for blank in ["", "   ", "\t", "\u{a0}"] {
            assert!(!displays.invoke_add_personal_display(named(blank)));
        }
        assert_eq!(displays.get_personal_displays().row_count(), count);
        assert!(displays.invoke_add_personal_display(named("  Wall panel\t")));
        let added = DisplayId { personal: true, index: count as i32 };
        let name = |id: DisplayId| {
            displays.get_personal_displays().row_data(id.index as usize).unwrap().name
        };
        assert_eq!(name(added), "Wall panel");
        assert!(!displays.invoke_update_display(added, named(" ")));
        assert!(displays.invoke_update_display(added, named(" Kiosk ")));
        assert_eq!(name(added), "Kiosk");
    }

    #[test]
    fn identical_display_update_does_not_block_a_subsequent_edit() {
        let directory = tempfile::tempdir().unwrap();
        let editor = project_editor(directory.path());
        let displays = vec![display(390, 1080)];
        let json =
            serde_json::to_string(&VisualEditorSettings { displays: displays.clone() }).unwrap();
        publish_file(
            directory.path(),
            format!(r#"{{"edition":"1.20","metadata":{{"visual-editor":{json}}}}}"#),
        );
        assert!(update(&displays, || {}).is_ok());
        assert!(!workspace_edit::is_pending());

        assert!(update(&[], || {}).is_ok());
        assert!(workspace_edit::is_pending());
        assert!(update(&[], || {}).is_err());

        publish_file(directory.path(), contents(&[]));
        assert!(!workspace_edit::is_pending());
        assert!(!editor.global::<ui::Api>().get_undo_enabled());
    }

    #[test]
    fn deleting_displays_shifts_selection_and_allows_an_empty_project() {
        let directory = tempfile::tempdir().unwrap();
        let editor = project_editor(directory.path());
        let displays = editor.global::<ui::Displays>();
        publish_file(directory.path(), contents(&[390, 720]));
        displays.invoke_select_display(project_id(1));
        for stale in [-1, 2] {
            assert!(!displays.invoke_delete_display(project_id(stale)));
        }
        assert!(displays.invoke_delete_display(project_id(0)));
        publish_file(directory.path(), contents(&[720]));
        assert_eq!(displays.get_selected_display_id(), project_id(0));
        assert_eq!(displays.get_selected_display().width, 720);
        crate::preview::PREVIEW_STATE.with_borrow_mut(|state| state.pending_documents.clear());
        assert!(displays.invoke_delete_display(project_id(0)));
        publish_file(directory.path(), contents(&[]));
        assert!(displays.get_selected_display_id().personal);
    }

    #[test]
    fn invalid_display_dimensions_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let editor = project_editor(directory.path());
        let displays = editor.global::<ui::Displays>();
        for (width, height) in [(0, 1), (-1, 1), (1, 0)] {
            assert!(!displays.invoke_add_personal_display(display(width, height)));
        }
        assert!(
            !displays.invoke_add_personal_display(Display { name: "".into(), ..display(1, 1) })
        );
        assert_eq!(displays.get_personal_displays().row_count(), 3);
    }

    #[test]
    fn row_and_add_callbacks_submit_fresh_proposals() {
        let directory = tempfile::tempdir().unwrap();
        let editor = project_editor(directory.path());
        let displays = editor.global::<ui::Displays>();
        publish_file(directory.path(), contents(&[720]));
        let published = displays.get_project_displays();
        assert!(displays.invoke_update_display(project_id(0), display(800, 600)));
        assert_eq!(published.row_data(0).unwrap().width, 720);
        assert_eq!(displays.get_project_displays(), published);
        crate::preview::PREVIEW_STATE.with_borrow_mut(|state| state.pending_documents.clear());
        assert!(displays.invoke_add_project_display(display(320, 240)));
        assert_eq!(published.row_count(), 1);
        assert!(!displays.invoke_update_display(project_id(5), display(640, 480)));
    }

    fn displays() -> Vec<Display> {
        vec![display(720, 1280), display(1920, 1080)]
    }

    #[test]
    fn main_file_is_relative_to_the_project_root() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for path in [
            std::path::PathBuf::from("ui/app.slint"),
            root.join("ui/app.slint"),
            root.join("ui/../ui/app.slint"),
        ] {
            assert_eq!(relative_main_file(root, &path).unwrap(), "ui/app.slint");
        }
        assert!(relative_main_file(root, &root.join("../other.slint")).is_err());
        assert!(relative_main_file(root, &root.join("notes.txt")).is_err());
        assert!(relative_main_file(root, &root.join("app")).is_err());
        assert_eq!(entered_main_file(root, "ui/app").unwrap(), "ui/app.slint");
        assert_eq!(entered_main_file(root, "ui/app.slint").unwrap(), "ui/app.slint");
        assert_eq!(entered_main_file(root, " ui/app ").unwrap(), "ui/app.slint");
        assert!(entered_main_file(root, "   ").is_err());
    }

    #[test]
    fn setup_changes_only_main() {
        for (original, main, expected) in [
            (
                None,
                "ui/App.slint",
                "{\n  \"edition\": \"1.20\",\n  \"main\": \"ui/App.slint\"\n}\n",
            ),
            (Some("{}"), "main.slint", "{\n    \"main\": \"main.slint\"\n}"),
            (
                Some("{\n  \"edition\": \"1.18\" // keep\n}"),
                "ui/main.slint",
                "{\n  \"edition\": \"1.18\", // keep\n  \"main\": \"ui/main.slint\"\n}",
            ),
            (
                Some(r#"{"main":"old.slint",/* keep */"metadata":{"name":"🦊"},"edition":"1.19"}"#),
                "new.slint",
                r#"{"main":"new.slint",/* keep */"metadata":{"name":"🦊"},"edition":"1.19"}"#,
            ),
        ] {
            let file = std::sync::Arc::new(SourceFileInner::new(
                i_slint_editor_preview::test::test_file_name("slint-project.json"),
                original.unwrap_or_default().to_string(),
            ));
            let format = ByteFormat::Utf16;
            let edit = setup_edit(original.map(|_| &file), main, format).unwrap();
            let mut editor =
                i_slint_editor_preview::editing::text_edit::TextEditor::new(file).unwrap();
            editor.apply(&edit, format).unwrap();
            assert_eq!(editor.finalize().unwrap().0, expected);
        }
    }

    #[test]
    fn edits_preserve_surrounding_source() {
        // cspell:ignore metad deditor

        let settings =
            serde_json::to_string(&VisualEditorSettings { displays: displays() }).unwrap();
        let fixtures = [
            (
                r#"{
    }"#,
                r#"{
    "metadata": {
        "visual-editor": SETTINGS
    }
    }"#,
            ),
            (
                r#"{}"#,
                r#"{
    "metadata": {
        "visual-editor": SETTINGS
    }
}"#,
            ),
            (
                r#"{/* retained */}"#,
                r#"{/* retained */
    "metadata": {
        "visual-editor": SETTINGS
    }
}"#,
            ),
            (
                r#"{"main":"🦊.slint"}"#,
                r#"{"main":"🦊.slint",
    "metadata": {
        "visual-editor": SETTINGS
    }
}"#,
            ),
            (
                r#"{
  "main": "🦊.slint" // retained
}"#,
                r#"{
  "main": "🦊.slint", // retained
  "metadata": {
    "visual-editor": SETTINGS
  }
}"#,
            ),
            (
                r#"{
    "main": "main.slint" /* retained */
    // retained before closing brace
}"#,
                r#"{
    "main": "main.slint", /* retained */
    // retained before closing brace
    "metadata": {
        "visual-editor": SETTINGS
    }
}"#,
            ),
            (
                r#"{"metadata":{/* before */"other":42/* after */}}"#,
                r#"{"metadata":{/* before */"other":42,/* after */
        "visual-editor": SETTINGS
    }}"#,
            ),
            (
                r#"{
    "metadata": {
        "other": 42 // keep
    }
}"#,
                r#"{
    "metadata": {
        "other": 42, // keep
        "visual-editor": SETTINGS
    }
}"#,
            ),
            (
                r#"{
    "metadata": {
    }
}"#,
                r#"{
    "metadata": {
        "visual-editor": SETTINGS
    }
}"#,
            ),
            (
                r#"{"metadata":{}}"#,
                r#"{"metadata":{
        "visual-editor": SETTINGS
    }}"#,
            ),
            (
                r#"{"metadata":{"visual-editor" /* keep */: /* keep */ { /* discard */ "unknown":true } /* keep */,"other":42}}"#,
                r#"{"metadata":{"visual-editor" /* keep */: /* keep */ SETTINGS /* keep */,"other":42}}"#,
            ),
            (
                r#"{"metad\u0061ta":{"visual\u002deditor":null}}"#,
                r#"{"metad\u0061ta":{"visual\u002deditor":SETTINGS}}"#,
            ),
            (
                r#"{"main":"🦊.slint","metadata":{"visual-editor":{}}}"#,
                r#"{"main":"🦊.slint","metadata":{"visual-editor":SETTINGS}}"#,
            ),
            (
                "{\n\t\"main\": \"main.slint\" // keep\n}",
                "{\n\t\"main\": \"main.slint\", // keep\n\t\"metadata\": {\n\t\t\"visual-editor\": SETTINGS\n\t}\n}",
            ),
        ];
        for (source, expected) in fixtures {
            for crlf in [false, true] {
                let mut source = source.to_owned();
                let mut expected = expected.replace("SETTINGS", &settings);
                if crlf {
                    source = source.replace('\n', "\r\n");
                    expected = expected.replace('\n', "\r\n");
                    if !source.contains("\r\n") {
                        source.push_str("\r\n");
                        expected.push_str("\r\n");
                    }
                }
                for format in [ByteFormat::Utf8, ByteFormat::Utf16] {
                    let source_file = std::sync::Arc::new(SourceFileInner::new(
                        i_slint_editor_preview::test::test_file_name("slint-project.json"),
                        source.clone(),
                    ));
                    let edit =
                        update_displays_edit(&source_file, Some(7), &displays(), format).unwrap();
                    let Some(lsp_types::DocumentChanges::Edits(documents)) = edit.document_changes
                    else {
                        panic!("Expected document edits");
                    };
                    assert_eq!(documents.len(), 1);
                    assert_eq!(documents[0].text_document.version, Some(7));
                    let mut editor =
                        i_slint_editor_preview::editing::text_edit::TextEditor::new(source_file)
                            .unwrap();
                    for edit in &documents[0].edits {
                        let lsp_types::OneOf::Left(edit) = edit else {
                            panic!("Expected text edit");
                        };
                        editor.apply(edit, format).unwrap();
                    }
                    let result = editor.finalize().unwrap().0;
                    assert_eq!(result, expected);
                    assert_eq!(read_displays(&result).unwrap(), displays());
                }
            }
        }
    }

    #[test]
    fn absent_settings_and_invalid_settings() {
        let legacy =
            r#"{"metadata":{"visual-editor":{"canvas-presets":[{"width":800,"height":480}]}}}"#;
        assert_eq!(read_displays(legacy).unwrap(), [display(800, 480)]);
        for source in ["{}", r#"{"metadata":{}}"#, r#"{"metadata":{"visual-editor":{}}}"#] {
            assert!(read_displays(source).unwrap().is_empty());
        }
        for source in [
            "",
            " \t\r\n",
            "// comment",
            "/* comment */",
            r#"{ "metadata": { this is not json! } }"#,
            "{",
            "[]",
            "{'metadata':{}}",
            "{metadata:{}}",
            "{\"metadata\":{},}",
            r#"{"metadata":null}"#,
            r#"{"metadata":{"visual-editor":null}}"#,
            r#"{"metadata":{"visual-editor":{"canvas-presets":[],"canvas-presets":[]}}}"#,
            r#"{"metadata":{},"metadata":{}}"#,
            r#"{"metadata":{"visual-editor":{},"visual-editor":{}}}"#,
            r#"{"metadata":{"visual-editor":{"canvas-presets":null}}}"#,
            r#"{"metadata":{"visual-editor":{"canvas-presets":[{"width":0,"height":2}]}}}"#,
            r#"{"metadata":{"visual-editor":{"canvas-presets":[{"width":1.5,"height":2}]}}}"#,
            r#"{"metadata":{"visual-editor":{"canvas-presets":[{"width":2147483648,"height":2}]}}}"#,
            r#"{"metadata":{"visual-editor":{"canvas-presets":[{"height":2}]}}}"#,
        ] {
            assert!(read_displays(source).is_err(), "{source}");
        }
    }

    #[test]
    fn rejects_ambiguous_or_invalid_updates() {
        for source in [
            "",
            " \t\r\n",
            "// comment",
            "/* comment */",
            r#"{ "metadata": { this is not json! } }"#,
            "{",
            "[]",
            r#"{"metadata":null}"#,
            r#"{"metadata":{},"metadata":{}}"#,
            r#"{"metadata":{"visual-editor":{},"visual-editor":{}}}"#,
        ] {
            let source_file = std::sync::Arc::new(SourceFileInner::new(
                i_slint_editor_preview::test::test_file_name("slint-project.json"),
                source.into(),
            ));
            assert!(
                update_displays_edit(&source_file, None, &displays(), ByteFormat::Utf8).is_err()
            );
        }
        let source_file = std::sync::Arc::new(SourceFileInner::new(
            i_slint_editor_preview::test::test_file_name("slint-project.json"),
            "{}".into(),
        ));
        for display in [display(-1, 10), display(10, 0)] {
            assert!(
                update_displays_edit(&source_file, None, &[display], ByteFormat::Utf8).is_err()
            );
        }
    }
}
