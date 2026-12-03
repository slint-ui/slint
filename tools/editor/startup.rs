// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use i_slint_compiler::project_file::{self, SlintEdition};
use slint::ComponentHandle;

use crate::preview;
use crate::preview::settings::{Project, SETTINGS_FILE, TOOL_NAME, VisualEditorSettings};
use crate::preview::ui::{Api, EditorUi, Project as ProjectGlobal};

#[cfg(not(target_arch = "wasm32"))]
const NEW_PROJECT_NAME: &str = "Slint UI Project";
const NEW_PROJECT_MAIN_FILE: &str = "main.slint";
const NEW_PROJECT_MAIN_FILE_CONTENTS: &str = r#"export component MainWindow inherits Window {
    width: 390px;
    height: 720px;

    Text {
        text: "Hello from Slint";
        horizontal-alignment: center;
        vertical-alignment: center;
    }
}
"#;

pub fn load_settings() -> VisualEditorSettings {
    i_slint_editor_preview::settings_store::load(TOOL_NAME, SETTINGS_FILE)
        .and_then(|contents| VisualEditorSettings::deserialize(&contents))
        .unwrap_or_default()
}

pub fn setup(
    editor_ui: &EditorUi,
    settings: &VisualEditorSettings,
    start_project: Rc<dyn Fn(Project) -> bool>,
    close_project: Rc<dyn Fn()>,
) {
    show_startup_wizard(editor_ui, settings);

    let project = editor_ui.global::<ProjectGlobal>();

    let editor_ui_weak = editor_ui.as_weak();
    let start_existing_project = start_project.clone();
    project.on_open_existing_project(move || {
        let Some(editor_ui) = begin_startup_action(&editor_ui_weak) else { return false };
        let Some(path) = choose_project_file(Some(editor_ui.window().window_handle())) else {
            return false;
        };
        match Project::from_selected_file(path, None) {
            Ok(project) => start_existing_project(project),
            Err(error) => {
                tracing::warn!("Failed to open project: {error}");
                false
            }
        }
    });

    let editor_ui_weak = editor_ui.as_weak();
    let start_new_project = start_project.clone();
    project.on_create_new_project(move || {
        let Some(editor_ui) = begin_startup_action(&editor_ui_weak) else { return false };
        let Some(root) = choose_new_project_path(Some(editor_ui.window().window_handle())) else {
            return false;
        };
        let result = create_project_files(&root)
            .map_err(Into::into)
            .and_then(|path| Project::from_root(&root, &path, None));
        let error = match result {
            Ok(project) => {
                if start_new_project(project) {
                    return true;
                }
                tr::tr!("The editor could not open the new project.")
            }
            Err(error) => error.to_string(),
        };
        tracing::warn!("Failed to create project in {}: {error}", root.display());
        editor_ui.global::<ProjectGlobal>().set_creation_error(error.into());
        false
    });

    let editor_ui_weak = editor_ui.as_weak();
    project.on_open_recent_project(move |recent_project| {
        let Some(editor_ui) = begin_startup_action(&editor_ui_weak) else { return false };
        let root = PathBuf::from(recent_project.root_path.as_str());
        let path = PathBuf::from(recent_project.path.as_str());
        let component =
            (!recent_project.component.is_empty()).then(|| recent_project.component.to_string());
        match Project::from_root(&root, &path, component) {
            Ok(project) => start_project(project),
            Err(error) => {
                tracing::warn!("Failed to open recent project: {error}");
                let settings = preview::session_settings().unwrap_or_else(load_settings);
                preview::apply_visible_recent_projects(&editor_ui, &settings);
                false
            }
        }
    });

    let editor_ui_weak = editor_ui.as_weak();
    project.on_close_project(move || {
        close_project();
        if let Some(editor_ui) = editor_ui_weak.upgrade() {
            let settings = preview::session_settings().unwrap_or_else(load_settings);
            show_startup_wizard(&editor_ui, &settings);
        }
    });

    let editor_ui_weak = editor_ui.as_weak();
    project.on_clear_recent_projects(move || {
        let Some(editor_ui) = begin_startup_action(&editor_ui_weak) else { return };
        if preview::clear_recent_projects() {
            return;
        }
        let mut settings = load_settings();
        if settings.clear_recent_projects()
            && let Err(error) = i_slint_editor_preview::settings_store::save(
                TOOL_NAME,
                SETTINGS_FILE,
                &settings.serialize(),
            )
        {
            tracing::warn!("Failed to save visual editor settings: {error}");
        }
        preview::apply_visible_recent_projects(&editor_ui, &settings);
    });
}

fn begin_startup_action(editor_ui: &slint::Weak<EditorUi>) -> Option<EditorUi> {
    let editor_ui = editor_ui.upgrade()?;
    editor_ui.global::<ProjectGlobal>().set_creation_error(Default::default());
    Some(editor_ui)
}

fn project_file_conflict(path: &Path) -> io::Error {
    let parent = path.parent().unwrap_or(path);
    let folder = parent.file_name().unwrap_or(parent.as_os_str()).to_string_lossy();
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        tr::tr!(
            "“{}” already contains {}. Choose a different folder to create your project.",
            folder,
            file
        ),
    )
}

fn create_project_files(root: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    let main_path = root.join(NEW_PROJECT_MAIN_FILE);
    if main_path.try_exists()? {
        return Err(project_file_conflict(&main_path));
    }

    let manifest = serde_json::json!({
        "edition": SlintEdition::current(),
        "main": NEW_PROJECT_MAIN_FILE,
    });
    let manifest_path = root.join(project_file::FILE_NAME);
    write_new_file(&manifest_path, &format!("{manifest:#}\n"))?;
    if let Err(error) = write_new_file(&main_path, NEW_PROJECT_MAIN_FILE_CONTENTS) {
        let _ = std::fs::remove_file(manifest_path);
        return Err(error);
    }
    Ok(main_path)
}

fn write_new_file(path: &Path, contents: &str) -> io::Result<()> {
    let mut file = std::fs::File::create_new(path).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            project_file_conflict(path)
        } else {
            error
        }
    })?;
    if let Err(error) = file.write_all(contents.as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

fn show_startup_wizard(editor_ui: &EditorUi, settings: &VisualEditorSettings) {
    editor_ui.global::<Api>().set_startup_wizard_visible(true);

    let project = editor_ui.global::<ProjectGlobal>();
    project.set_creation_error(Default::default());
    project.set_file_tree(Default::default());
    project.set_selected_project_file(Default::default());
    preview::apply_visible_recent_projects(editor_ui, settings);
}

#[cfg(not(target_arch = "wasm32"))]
fn choose_project_file(window: Option<slint::WindowHandle>) -> Option<PathBuf> {
    crate::file_dialog::create(window)
        .set_title(tr::tr!("Open Slint Project or File"))
        .add_filter(tr::tr!("Slint projects and files"), &["slint", "json"])
        .pick_file()
}

#[cfg(target_arch = "wasm32")]
fn choose_project_file(_window: Option<slint::WindowHandle>) -> Option<PathBuf> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn unique_new_project_path(parent: &Path) -> PathBuf {
    let path = parent.join(NEW_PROJECT_NAME);
    if !path.exists() {
        return path;
    }

    for index in 2.. {
        let path = parent.join(format!("{NEW_PROJECT_NAME} {index}"));
        if !path.exists() {
            return path;
        }
    }

    unreachable!("unbounded project-name search must find a free path")
}

#[cfg(not(target_arch = "wasm32"))]
fn choose_new_project_path(window: Option<slint::WindowHandle>) -> Option<PathBuf> {
    let parent = default_new_project_parent();
    let path = unique_new_project_path(&parent);
    let file_name = path.file_name()?.to_string_lossy();

    crate::file_dialog::create(window)
        .set_title(tr::tr!("New Slint UI Project"))
        .set_directory(parent)
        .set_file_name(file_name.as_ref())
        .save_file()
}

#[cfg(target_arch = "wasm32")]
fn choose_new_project_path(_window: Option<slint::WindowHandle>) -> Option<PathBuf> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn default_new_project_parent() -> PathBuf {
    let home = std::env::home_dir();
    if let Some(documents) =
        home.as_ref().map(|home| home.join("Documents")).filter(|path| path.is_dir())
    {
        return documents;
    }
    if let Some(home) = home.filter(|path| path.is_dir()) {
        return home;
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn unique_new_project_path_uses_base_name_when_free() {
        let directory = tempfile::tempdir().unwrap();

        assert_eq!(
            unique_new_project_path(directory.path()),
            directory.path().join(NEW_PROJECT_NAME)
        );
    }

    #[test]
    fn unique_new_project_path_skips_existing_names() {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir(directory.path().join(NEW_PROJECT_NAME)).unwrap();
        fs::create_dir(directory.path().join("Slint UI Project 2")).unwrap();
        fs::write(directory.path().join("Slint UI Project 3"), "").unwrap();

        assert_eq!(
            unique_new_project_path(directory.path()),
            directory.path().join("Slint UI Project 4")
        );
    }

    #[test]
    fn create_project_in_empty_directory() {
        let directory = tempfile::tempdir().unwrap();
        assert_project_creation_succeeds(directory.path());
    }

    #[test]
    fn create_project_preserves_unrelated_files() {
        let directory = tempfile::tempdir().unwrap();
        let notes = directory.path().join("notes.txt");
        fs::write(&notes, "original notes").unwrap();

        assert_project_creation_succeeds(directory.path());

        assert_eq!(fs::read_to_string(notes).unwrap(), "original notes");
    }

    fn assert_project_creation_succeeds(root: &Path) {
        create_project_files(root).unwrap();
        let (main, _) = project_file::resolve_input(root).unwrap();
        assert_eq!(main, root.join(NEW_PROJECT_MAIN_FILE));
        assert_eq!(fs::read_to_string(main).unwrap(), NEW_PROJECT_MAIN_FILE_CONTENTS);
    }

    #[test]
    fn create_project_preserves_conflicting_file() {
        for name in [project_file::FILE_NAME, NEW_PROJECT_MAIN_FILE] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let existing = root.join(name);
            fs::write(&existing, "original").unwrap();

            let error = create_project_files(root).expect_err(name);

            assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read_to_string(existing).unwrap(), "original");
            assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        }
    }

    #[test]
    fn new_project_main_file_is_a_window_component() {
        assert!(NEW_PROJECT_MAIN_FILE_CONTENTS.contains("export component MainWindow"));
        assert!(NEW_PROJECT_MAIN_FILE_CONTENTS.contains("inherits Window"));
    }
}
