// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use i_slint_core::platform::Clipboard;
use i_slint_live_preview::protocol::PreviewComponent;
use lsp_types::Url;
use slint::{
    ComponentHandle as _, Image, Model, ModelRc, SharedString, ToSharedString as _, VecModel,
};

use super::{Api, EditorSurfaceMode, FileTreeNode, FileTreeNodeKind, ImageAssetPreview, Project};

pub(in crate::preview) type SharedFileTreeController = Rc<RefCell<Option<FileTreeController>>>;

const NEW_COMPONENT_NAME: &str = "NewComponent";
const NEW_COMPONENT_CONTENTS: &str = "export component NewComponent {\n}\n";

pub fn setup(
    api: &Api<'_>,
    api_weak: slint::Weak<Api<'static>>,
    project: &Project<'_>,
    project_weak: slint::Weak<Project<'static>>,
) -> SharedFileTreeController {
    project.set_file_tree(Default::default());
    project.set_selected_project_file(Default::default());
    project.set_selected_file_tree_index(-1);

    let controller: SharedFileTreeController = Rc::new(RefCell::new(None));

    let controller_for_create = controller.clone();
    let project_weak_for_create = project_weak.clone();
    project.on_create_new_slint_file(move || {
        let Some(project) = project_weak_for_create.upgrade() else {
            return Default::default();
        };
        let mut controller = controller_for_create.borrow_mut();
        let Some(controller) = controller.as_mut() else {
            return Default::default();
        };
        controller.create_new_slint_file(&project).err().map_or_else(
            SharedString::default,
            |error| {
                tracing::warn!(
                    "Failed to create a Slint file in {}: {error}",
                    controller.root.display()
                );
                error.to_shared_string()
            },
        )
    });

    let controller_for_select = controller.clone();
    let api_weak_for_select = api_weak.clone();
    let project_weak_for_select = project_weak.clone();
    api.on_file_tree_select(move |path| {
        if let Some(api) = api_weak_for_select.upgrade()
            && let Some(project) = project_weak_for_select.upgrade()
            && let Some(controller) = controller_for_select.borrow_mut().as_mut()
        {
            controller.open_from_file_tree(Path::new(path.as_str()), &api, &project);
        }
    });

    let project_weak_for_row_index = project_weak.clone();
    api.on_file_tree_row_index(move |path| {
        let Some(project) = project_weak_for_row_index.upgrade() else { return -1 };
        let rows = project.get_file_tree();
        rows.iter()
            .position(|row| row.path == path)
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1)
    });

    let controller_for_toggle = controller.clone();
    let project_weak_for_toggle = project_weak.clone();
    api.on_file_tree_toggle(move |path| {
        if let Some(project) = project_weak_for_toggle.upgrade()
            && let Some(controller) = controller_for_toggle.borrow_mut().as_mut()
        {
            controller.toggle(Path::new(path.as_str()), &project);
        }
    });

    project.on_delete_file(|path| {
        if let Ok(uri) = Url::from_file_path(path.as_str())
            && let Err(error) =
                super::super::send_file_edit(lsp_types::ResourceOp::Delete(lsp_types::DeleteFile {
                    uri,
                    options: None,
                }))
        {
            tracing::warn!("Failed to send file deletion: {error}");
        }
    });
    let controller_for_rename = controller.clone();
    api.on_file_tree_rename(move |path, name| {
        let path = Path::new(path.as_str());
        let mut controller = controller_for_rename.borrow_mut();
        let Some(tree) = controller.as_mut() else { return tr::tr!("No project available").into() };
        tree.rename_target(path, name.as_str())
            .and_then(|target| {
                let follow_image =
                    tree.selected_path.as_deref() == Some(path) && is_image_file(path);
                let destination_available = follow_image && !target.exists();
                let local_uri = |path: &Path| {
                    Url::from_file_path(path).map_err(|_| tr::tr!("Expected a local file"))
                };
                let rename = lsp_types::RenameFile {
                    old_uri: local_uri(path)?,
                    new_uri: local_uri(&target)?,
                    options: None,
                    annotation_id: None,
                };
                super::super::send_file_edit(lsp_types::ResourceOp::Rename(rename))?;
                if follow_image {
                    tree.pending_image_rename = destination_available.then_some(target);
                }
                Ok(())
            })
            .err()
            .unwrap_or_default()
            .into()
    });

    api.on_image_nine_slice_expression(format_nine_slice_expression);
    api.on_image_nine_slice_preview(nine_slice_preview_image);

    api.on_copy_nine_slice_expression(|value| copy_to_clipboard(&value, "nine-slice expression"));
    api.on_copy_file_path(|path| copy_to_clipboard(&path, "file path"));
    api.on_open_file(|path| open_with_default_application(Path::new(path.as_str())));

    controller
}

fn copy_to_clipboard(text: &str, what: &str) {
    if let Err(err) = i_slint_backend_selector::with_platform(|platform| {
        platform.set_clipboard_text(text, Clipboard::DefaultClipboard);
        Ok(())
    }) {
        tracing::warn!("Failed to copy {what} to clipboard: {err}");
    }
}

fn open_with_default_application(path: &Path) {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");

    if let Err(err) = command.arg(path).spawn() {
        tracing::warn!("Failed to open {}: {err}", path.display());
    }
}

/// Shows `path` selected in the system file manager.
pub(super) fn open_file_manager(
    path: &Path,
    #[cfg_attr(not(target_os = "linux"), expect(unused_variables))] window: &slint::Window,
) {
    cfg_select! {
        target_os = "windows" => {
            use std::os::windows::process::CommandExt as _;
            // explorer.exe doesn't follow the usual quoting rules for `/select,`.
            let result = std::process::Command::new("explorer")
                .raw_arg(format!("/select,\"{}\"", dunce::simplified(path).display()))
                .spawn();
        }
        target_os = "macos" => {
            let result = std::process::Command::new("open").arg("-R").arg(path).spawn();
        }
        target_os = "linux" => {
            open_directory_with_activation_token(path, window);
            let result = std::io::Result::Ok(());
        }
        _ => {
            open_parent_directory(path);
            let result = std::io::Result::Ok(());
        }
    }

    if let Err(err) = result {
        tracing::warn!("Failed to show {} in the file manager: {err}", path.display());
    }
}

// TODO use https://github.com/slint-ui/slint/pull/14566 when merged

/// Wayland compositors only let the file manager take focus with an activation token from this window.
/// winit delivers the token asynchronously as `WindowEvent::ActivationTokenDone`.
#[cfg(target_os = "linux")]
fn open_directory_with_activation_token(path: &Path, window: &slint::Window) {
    use slint::winit_031::{EventResult, WinitWindowAccessor as _, winit};
    use winit::platform::startup_notify::WindowExtStartupNotify as _;

    let Some(serial) =
        window.with_winit_window(|window| window.request_activation_token().ok()).flatten()
    else {
        open_directory(path, None);
        return;
    };
    let mut path = Some(path.to_path_buf());
    window.on_winit_window_event(move |_, event| {
        if let winit::event::WindowEvent::ActivationTokenDone { serial: done, token } = event
            && *done == serial
            && let Some(path) = path.take()
        {
            open_directory(&path, Some(token.clone().into_raw()));
        }
        EventResult::Propagate
    });
}

#[cfg(target_os = "linux")]
fn open_directory(path: &Path, activation_token: Option<String>) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        if let Err(err) = open_directory_portal(&path, activation_token) {
            tracing::debug!("OpenDirectory portal failed: {err}");
            open_parent_directory(&path);
        }
    });
}

/// `org.freedesktop.portal.OpenURI.OpenDirectory` opens the file manager with the file selected,
/// both inside and outside a Flatpak sandbox.
#[cfg(target_os = "linux")]
fn open_directory_portal(
    path: &Path,
    activation_token: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::fd::AsFd as _;
    let file = std::fs::File::open(path)?;
    let mut options: std::collections::HashMap<&str, zbus::zvariant::Value> = Default::default();
    if let Some(token) = activation_token {
        options.insert("activation_token", token.into());
    }
    zbus::blocking::Connection::session()?.call_method(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        Some("org.freedesktop.portal.OpenURI"),
        "OpenDirectory",
        &("", zbus::zvariant::Fd::from(file.as_fd()), options),
    )?;
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn open_parent_directory(path: &Path) {
    let directory = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
    if let Err(err) = std::process::Command::new("xdg-open").arg(directory).spawn() {
        tracing::warn!("Failed to open {}: {err}", directory.display());
    }
}

pub(in crate::preview) struct FileTreeController {
    root: PathBuf,
    expanded: HashSet<PathBuf>,
    selected_path: Option<PathBuf>,
    pending_image_rename: Option<PathBuf>,
    active_folder_path: PathBuf,
}

impl FileTreeController {
    fn new(root: PathBuf, selected_path: Option<PathBuf>) -> Self {
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let mut expanded = HashSet::new();
        expanded.insert(root.clone());

        let selected_path = selected_path
            .and_then(|path| std::fs::canonicalize(path).ok())
            .filter(|path| path.starts_with(&root));
        let active_folder_path = selected_path
            .as_deref()
            .and_then(active_folder_for_path)
            .unwrap_or(&root)
            .to_path_buf();

        Self { root, expanded, selected_path, pending_image_rename: None, active_folder_path }
    }

    fn open_from_file_tree(&mut self, path: &Path, api: &Api<'_>, project: &Project<'_>) {
        let Some(path) = self.path_in_root(path) else {
            return;
        };
        if is_slint_file(&path) {
            if self.selected_path.as_deref() == Some(&path) {
                return;
            }
            super::super::request_preview_path(&path, None);
        } else if is_image_file(&path) {
            self.select(&path);
            self.publish(project);
            api.set_selected_image_asset(load_image_asset_preview(&self.root, &path));
            api.set_image_nine_slice_top(0);
            api.set_image_nine_slice_right(0);
            api.set_image_nine_slice_bottom(0);
            api.set_image_nine_slice_left(0);
            api.set_editor_surface_mode(EditorSurfaceMode::Image);
        }
    }

    fn create_new_slint_file(&mut self, project: &Project<'_>) -> std::io::Result<()> {
        let path = create_new_component_file(&self.root)?;
        self.publish(project);
        if !super::super::request_preview_path(&path, Some(NEW_COMPONENT_NAME.into())) {
            tracing::warn!("Failed to open new Slint file {}", path.display());
        }
        Ok(())
    }

    fn select(&mut self, path: &Path) {
        self.pending_image_rename = None;
        self.selected_path = Some(path.to_path_buf());
        self.active_folder_path = active_folder_for_path(path).unwrap_or(&self.root).to_path_buf();
    }

    fn open_preview(&mut self, path: &Path) -> bool {
        let Some(path) = self.path_in_root(path) else { return false };
        self.select(&path);
        true
    }

    fn toggle(&mut self, path: &Path, project: &Project<'_>) {
        let Some(path) = self.path_in_root(path) else {
            return;
        };
        if !is_directory(&path) {
            return;
        }

        if self.expanded.contains(&path) {
            self.expanded.remove(&path);
        } else {
            self.expanded.insert(path);
        }
        self.publish(project);
    }

    fn rename_target(&self, path: &Path, name: &str) -> Result<PathBuf, String> {
        let path = self.path_in_root(path).ok_or_else(|| tr::tr!("File is outside the project"))?;
        if !std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_file()) {
            return Err(tr::tr!("Only files can be renamed"));
        }
        let mut components = Path::new(name).components();
        if !matches!(components.next(), Some(Component::Normal(_)))
            || components.next().is_some()
            || name.contains('\\')
        {
            return Err(tr::tr!("Enter a valid file name"));
        }

        let target = path.parent().ok_or_else(|| tr::tr!("File has no parent folder"))?.join(name);
        if self.selected_path.as_ref() == Some(&path)
            && file_surface_kind(&path) != file_surface_kind(&target)
        {
            return Err(tr::tr!("Keep the file type when renaming the open file"));
        }
        Ok(target)
    }

    fn publish(&self, project: &Project<'_>) {
        let rows = build_file_tree_rows(
            &self.root,
            &self.expanded,
            self.selected_path.as_deref(),
            &self.active_folder_path,
        );
        let selected_index = rows
            .iter()
            .position(|row| row.is_selected)
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1);
        let current = project.get_file_tree();
        if let Some(model) = current.as_any().downcast_ref::<VecModel<FileTreeNode>>()
            && model.row_count() == rows.len()
            && model.iter().zip(&rows).all(|(old, new)| old.path == new.path)
        {
            for (index, (old, new)) in model.iter().zip(rows).enumerate() {
                if old != new {
                    model.set_row_data(index, new);
                }
            }
        } else {
            project.set_file_tree(ModelRc::new(VecModel::from(rows)));
        }
        project.set_selected_file_tree_index(selected_index);
        project.set_selected_project_file(
            selected_project_file(&self.root, self.selected_path.as_deref()).into(),
        );
    }

    fn path_in_root(&self, path: &Path) -> Option<PathBuf> {
        let path = std::fs::canonicalize(path).ok()?;
        (path == self.root || path.starts_with(&self.root)).then_some(path)
    }
}

fn create_new_component_file(root: &Path) -> std::io::Result<PathBuf> {
    for index in 1.. {
        let suffix = if index == 1 { String::new() } else { index.to_string() };
        let path = root.join(format!("{NEW_COMPONENT_NAME}{suffix}.slint"));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = file.write_all(NEW_COMPONENT_CONTENTS.as_bytes()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
    unreachable!("unbounded file-name search must find a free path")
}

pub(in crate::preview) fn refresh_parent(url: &Url) {
    let Ok(path) = url.to_file_path() else { return };
    super::super::PREVIEW_STATE.with_borrow(|state| {
        let Some(editor) = &state.editor_ui else { return };
        let Some(controller) = &state.file_tree_controller else { return };
        let mut controller = controller.borrow_mut();
        let Some(tree) = controller.as_mut() else { return };
        if !path.parent().is_some_and(|parent| parent.starts_with(&tree.root)) {
            return;
        }
        if tree.selected_path.as_deref() == Some(&path) && !path.is_file() {
            let api = editor.global::<Api>();
            if let Some(target) = tree.pending_image_rename.take().filter(|target| target.is_file())
            {
                tree.open_from_file_tree(&target, &api, &editor.global::<Project>());
                return;
            }
            tree.selected_path = None;
            api.set_selected_image_asset(Default::default());
            api.set_editor_surface_mode(EditorSurfaceMode::Component);
        }
        tree.publish(&editor.global::<Project>());
    });
}

pub(in crate::preview) fn open_project(
    controller: &SharedFileTreeController,
    root: &Url,
    api: &Api<'_>,
    project: &Project<'_>,
) {
    let Ok(root) = root.to_file_path() else { return };
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    *controller.borrow_mut() = Some(FileTreeController::new(root, None));

    if let Some(file_tree) = controller.borrow().as_ref() {
        file_tree.publish(project);
    }
    api.set_editor_surface_mode(EditorSurfaceMode::Component);
    api.set_startup_wizard_visible(false);
}

pub(in crate::preview) fn open_preview(
    controller: &SharedFileTreeController,
    component: &PreviewComponent,
    api: &Api<'_>,
    project: &Project<'_>,
) {
    let selected = component
        .url
        .to_file_path()
        .ok()
        .and_then(|path| controller.borrow_mut().as_mut().map(|tree| tree.open_preview(&path)))
        .unwrap_or(false);
    if selected && let Some(file_tree) = controller.borrow().as_ref() {
        file_tree.publish(project);
    }
    api.set_editor_surface_mode(EditorSurfaceMode::Component);
    api.set_startup_wizard_visible(false);
}

fn active_folder_for_path(path: &Path) -> Option<&Path> {
    match std::fs::symlink_metadata(path).ok()?.file_type() {
        file_type if file_type.is_dir() => Some(path),
        file_type if file_type.is_file() => path.parent(),
        _ => path.parent(),
    }
}

fn is_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir())
}

fn is_slint_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("slint"))
}

pub(in crate::preview) fn is_image_file(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| {
        matches!(extension.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "svg")
    })
}

pub(super) fn image_source_file_name(source: SharedString) -> SharedString {
    let source = source.trim();
    if source.is_empty() {
        return tr::tr!("No image selected").into();
    }

    image_url_path(source)
        .and_then(|path| {
            path.file_name().map(|name| SharedString::from(name.to_string_lossy().as_ref()))
        })
        .unwrap_or_else(|| tr::tr!("Custom expression").into())
}

fn image_url_path(source: &str) -> Option<PathBuf> {
    let source = source.strip_prefix("@image-url(")?.trim_start();
    let length = i_slint_compiler::lexer::lex_string(source, &mut Default::default());
    let (literal, rest) = source.split_at(length);
    let rest = rest.trim();
    if rest != ")" && !(rest.starts_with(',') && rest.ends_with(')')) {
        return None;
    }
    i_slint_compiler::literals::unescape_string(literal)
        .map(|path| PathBuf::from(path.replace('\\', "/")))
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn choose_image_file(
    source_uri: &str,
    window: Option<slint::WindowHandle>,
) -> SharedString {
    let Some(source_path) = source_path(source_uri) else {
        return Default::default();
    };
    let Some(source_directory) = source_path.parent() else {
        return Default::default();
    };

    let dialog = crate::file_dialog::create(window)
        .set_title(tr::tr!("Choose Image"))
        .set_directory(source_directory)
        .add_filter(tr::tr!("Images"), &["png", "jpg", "jpeg", "svg"]);
    let Some(image_path) = dialog.pick_file() else {
        return Default::default();
    };

    image_url_expression(&source_path, &image_path).unwrap_or_default().into()
}

#[cfg(target_arch = "wasm32")]
pub(super) fn choose_image_file(
    _source_uri: &str,
    _window: Option<slint::WindowHandle>,
) -> SharedString {
    Default::default()
}

fn source_path(source_uri: &str) -> Option<PathBuf> {
    i_slint_compiler::source_path::SourcePath::from(Url::parse(source_uri).ok()?).into_native_path()
}

pub(in crate::preview) fn image_url_expression(
    source_path: &Path,
    image_path: &Path,
) -> Option<String> {
    let source_directory = source_path.parent()?;
    let relative_path = pathdiff::diff_paths(image_path, source_directory)
        .unwrap_or_else(|| image_path.to_path_buf());
    let path = relative_path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    Some(format!("@image-url(\"{}\")", escape_slint_string(&path)))
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum FileSurfaceKind {
    Component,
    Image,
    Unsupported,
}

fn file_surface_kind(path: &Path) -> FileSurfaceKind {
    if is_slint_file(path) {
        FileSurfaceKind::Component
    } else if is_image_file(path) {
        FileSurfaceKind::Image
    } else {
        FileSurfaceKind::Unsupported
    }
}

fn load_image_asset_preview(root: &Path, path: &Path) -> ImageAssetPreview {
    let relative_path = project_relative_path(root, path);
    let format = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_uppercase())
        .unwrap_or_default();
    let path_string = path_to_shared_string(path);

    match Image::load_from_path(path) {
        Ok(image) => ImageAssetPreview {
            path: path_string,
            relative_path: relative_path.into(),
            format: format.into(),
            image,
            error: SharedString::default(),
        },
        Err(_) => ImageAssetPreview {
            path: path_string,
            relative_path: relative_path.into(),
            format: format.into(),
            image: Image::default(),
            error: "Failed to load image".into(),
        },
    }
}

fn project_relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn selected_project_file(root: &Path, selected_path: Option<&Path>) -> String {
    let Some(path) = selected_path else { return String::new() };
    if !is_slint_file(path) && !is_image_file(path) {
        return String::new();
    }
    project_relative_path(root, path)
}

fn format_nine_slice_expression(
    path: SharedString,
    top: i32,
    right: i32,
    bottom: i32,
    left: i32,
) -> SharedString {
    format!(
        "@image-url(\"{}\", nine-slice({} {} {} {}))",
        escape_slint_string(path.as_str()),
        top.max(0),
        right.max(0),
        bottom.max(0),
        left.max(0)
    )
    .into()
}

fn escape_slint_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn nine_slice_preview_image(source: Image, top: i32, right: i32, bottom: i32, left: i32) -> Image {
    let mut image = source;
    image.set_nine_slice_edges(
        nine_slice_edge_to_u16(top),
        nine_slice_edge_to_u16(right),
        nine_slice_edge_to_u16(bottom),
        nine_slice_edge_to_u16(left),
    );
    image
}

fn nine_slice_edge_to_u16(value: i32) -> u16 {
    value.clamp(0, u16::MAX as i32) as u16
}

fn build_file_tree_rows(
    root: &Path,
    expanded: &HashSet<PathBuf>,
    selected_path: Option<&Path>,
    active_folder_path: &Path,
) -> Vec<FileTreeNode> {
    let mut rows = Vec::new();
    append_node(root, None, 0, expanded, selected_path, active_folder_path, &mut rows);
    rows
}

fn append_node(
    path: &Path,
    parent: Option<&Path>,
    indent_level: i32,
    expanded: &HashSet<PathBuf>,
    selected_path: Option<&Path>,
    active_folder_path: &Path,
    rows: &mut Vec<FileTreeNode>,
) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else { return };
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return;
    }

    let is_folder = file_type.is_dir();
    let is_expanded = is_folder && expanded.contains(path);
    let children = if is_folder { read_directory_entries(path) } else { Vec::new() };
    rows.push(FileTreeNode {
        label: label_for_path(path),
        rename_selection_end: rename_selection_end(path, is_folder),
        path: path_to_shared_string(path),
        parent_path: parent.map(path_to_shared_string).unwrap_or_default(),
        indent_level,
        has_children: !children.is_empty(),
        is_expanded,
        is_selected: selected_path.is_some_and(|selected| selected == path),
        is_slint_file: !is_folder && is_slint_file(path),
        show_selected_guide: parent.is_some_and(|parent| parent == active_folder_path),
        kind: file_tree_node_kind(path, is_folder),
    });

    if !is_expanded {
        return;
    }

    for child in children {
        append_node(
            &child.path,
            Some(path),
            indent_level + 1,
            expanded,
            selected_path,
            active_folder_path,
            rows,
        );
    }
}

fn read_directory_entries(path: &Path) -> Vec<DirectoryEntry> {
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };

    let mut entries = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let file_type = entry.file_type().ok()?;
            if file_type.is_symlink() {
                return None;
            }
            let kind = if file_type.is_dir() {
                DirectoryEntryKind::Folder
            } else if file_type.is_file() {
                DirectoryEntryKind::File
            } else {
                return None;
            };
            Some(DirectoryEntry { path: entry.path(), kind })
        })
        .collect::<Vec<_>>();

    entries.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| file_name_sort_key(&a.path).cmp(&file_name_sort_key(&b.path)))
            .then_with(|| a.path.cmp(&b.path))
    });
    entries
}

fn label_for_path(path: &Path) -> SharedString {
    path.file_name()
        .map(|name| name.to_string_lossy().to_shared_string())
        .unwrap_or_else(|| path.display().to_string().into())
}

fn rename_selection_end(path: &Path, is_folder: bool) -> i32 {
    let name = path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
    if is_folder {
        return name.len() as i32;
    }
    path.file_stem().map(|stem| stem.to_string_lossy().len() as i32).unwrap_or(name.len() as i32)
}

fn path_to_shared_string(path: &Path) -> SharedString {
    path.to_string_lossy().to_shared_string()
}

fn file_name_sort_key(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn file_tree_node_kind(path: &Path, is_folder: bool) -> FileTreeNodeKind {
    if is_folder {
        return FileTreeNodeKind::Folder;
    }

    if is_image_file(path) { FileTreeNodeKind::Image } else { FileTreeNodeKind::File }
}

struct DirectoryEntry {
    path: PathBuf,
    kind: DirectoryEntryKind,
}

#[derive(Copy, Clone, Eq, Ord, PartialEq, PartialOrd)]
enum DirectoryEntryKind {
    Folder,
    File,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempTree {
        root: PathBuf,
    }

    impl TempTree {
        fn new() -> Self {
            static TEMP_TREE_COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let index = TEMP_TREE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("slint-file-tree-{}-{unique}-{index}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn dir(&self, path: &str) -> PathBuf {
            let path = self.root.join(path);
            fs::create_dir_all(&path).unwrap();
            path
        }

        fn file(&self, path: &str) -> PathBuf {
            let path = self.root.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, "").unwrap();
            path
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn labels(rows: &[FileTreeNode]) -> Vec<String> {
        rows.iter().map(|row| row.label.to_string()).collect()
    }

    #[test]
    fn publish_replaces_model_when_rows_change() {
        use slint::ComponentHandle;

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::super::EditorUi::new().unwrap();
        let project = editor.global::<Project>();
        let tree = TempTree::new();
        let folder = tree.dir("components");
        tree.file("components/child.slint");
        let source = tree.file("a.slint");
        tree.file("z.slint");
        let mut controller = FileTreeController::new(tree.root.clone(), None);
        controller.publish(&project);
        let initial = project.get_file_tree();
        let initial_labels = labels(&initial.iter().collect::<Vec<_>>());

        controller.toggle(&folder, &project);
        let expanded = project.get_file_tree();
        assert_ne!(expanded, initial);
        assert_eq!(
            labels(&expanded.iter().collect::<Vec<_>>())[1..],
            ["components", "child.slint", "a.slint", "z.slint"]
        );

        controller.toggle(&folder, &project);
        let collapsed = project.get_file_tree();
        assert_ne!(collapsed, expanded);
        assert_eq!(labels(&collapsed.iter().collect::<Vec<_>>()), initial_labels);

        fs::rename(&source, tree.root.join("zz.slint")).unwrap();
        controller.publish(&project);
        let renamed = project.get_file_tree();
        assert_ne!(renamed, collapsed);
        assert_eq!(renamed.row_count(), collapsed.row_count());
        assert_eq!(
            labels(&renamed.iter().collect::<Vec<_>>())[1..],
            ["components", "z.slint", "zz.slint"]
        );
    }

    #[test]
    fn publish_updates_selected_index_without_replacing_rows() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::super::EditorUi::new().unwrap();
        let project = editor.global::<Project>();
        let tree = TempTree::new();
        let first = tree.file("a.slint");
        let second = tree.file("b.slint");
        let mut controller = FileTreeController::new(tree.root.clone(), Some(first));
        controller.publish(&project);
        let rows = project.get_file_tree();
        assert_eq!(project.get_selected_file_tree_index(), 1);
        assert!(rows.row_data(1).unwrap().is_selected);

        assert!(controller.open_preview(&second));
        controller.publish(&project);

        assert_eq!(project.get_file_tree(), rows);
        assert_eq!(project.get_selected_project_file(), "b.slint");
        assert_eq!(project.get_selected_file_tree_index(), 2);
        assert!(rows.row_data(2).unwrap().is_selected);
        assert!(!rows.row_data(1).unwrap().is_selected);
    }

    #[test]
    fn new_component_files_use_unique_names_and_stub_contents() {
        let tree = TempTree::new();

        let first = create_new_component_file(&tree.root).unwrap();
        let second = create_new_component_file(&tree.root).unwrap();

        assert_eq!(first, tree.root.join("NewComponent.slint"));
        assert_eq!(second, tree.root.join("NewComponent2.slint"));
        assert_eq!(fs::read_to_string(first).unwrap(), NEW_COMPONENT_CONTENTS);
        assert_eq!(fs::read_to_string(second).unwrap(), NEW_COMPONENT_CONTENTS);
    }

    #[test]
    fn root_row_appears() {
        let tree = TempTree::new();
        let rows =
            build_file_tree_rows(&tree.root, &HashSet::from([tree.root.clone()]), None, &tree.root);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, path_to_shared_string(&tree.root));
        assert_eq!(rows[0].kind, FileTreeNodeKind::Folder);
        assert!(rows[0].is_expanded);
    }

    #[test]
    fn directories_sort_before_files_case_insensitively() {
        let tree = TempTree::new();
        tree.file("z.slint");
        tree.dir("Beta");
        tree.file("a.slint");
        tree.dir("alpha");

        let rows =
            build_file_tree_rows(&tree.root, &HashSet::from([tree.root.clone()]), None, &tree.root);

        assert_eq!(labels(&rows)[1..], ["alpha", "Beta", "a.slint", "z.slint"]);
    }

    #[test]
    fn collapsed_directories_do_not_emit_children() {
        let tree = TempTree::new();
        let dir = tree.dir("components");
        tree.file("components/button.slint");

        let rows =
            build_file_tree_rows(&tree.root, &HashSet::from([tree.root.clone()]), None, &tree.root);

        assert_eq!(
            labels(&rows),
            vec![label_for_path(&tree.root).to_string(), "components".into()]
        );
        assert!(
            rows.iter().find(|row| row.path == path_to_shared_string(&dir)).unwrap().has_children
        );
    }

    #[test]
    fn expanded_directories_emit_direct_children() {
        let tree = TempTree::new();
        let dir = tree.dir("components");
        tree.file("components/button.slint");

        let rows = build_file_tree_rows(
            &tree.root,
            &HashSet::from([tree.root.clone(), dir]),
            None,
            &tree.root,
        );

        assert_eq!(
            labels(&rows),
            vec![
                label_for_path(&tree.root).to_string(),
                "components".into(),
                "button.slint".into()
            ]
        );
    }

    #[test]
    fn selected_file_marks_parent_branch_only() {
        let tree = TempTree::new();
        let components = tree.dir("components");
        let nested = tree.dir("components/nested");
        let selected = tree.file("components/button.slint");
        tree.file("components/nested/deeper.slint");

        let rows = build_file_tree_rows(
            &tree.root,
            &HashSet::from([tree.root.clone(), components.clone(), nested]),
            Some(&selected),
            &components,
        );

        let button = rows.iter().find(|row| row.label == "button.slint").unwrap();
        let nested = rows.iter().find(|row| row.label == "nested").unwrap();
        let deeper = rows.iter().find(|row| row.label == "deeper.slint").unwrap();
        assert!(button.show_selected_guide);
        assert!(nested.show_selected_guide);
        assert!(!deeper.show_selected_guide);
    }

    #[test]
    fn image_files_use_image_kind() {
        let tree = TempTree::new();
        tree.file("diagram.png");
        tree.file("photo.jpeg");
        tree.file("icon.svg");
        tree.file("source.slint");

        let rows =
            build_file_tree_rows(&tree.root, &HashSet::from([tree.root.clone()]), None, &tree.root);

        for label in ["diagram.png", "photo.jpeg", "icon.svg"] {
            assert_eq!(
                rows.iter().find(|row| row.label == label).unwrap().kind,
                FileTreeNodeKind::Image
            );
        }
        assert_eq!(
            rows.iter().find(|row| row.label == "source.slint").unwrap().kind,
            FileTreeNodeKind::File
        );
    }

    #[test]
    fn image_source_field_shows_only_the_file_name() {
        for source in [
            r#"@image-url("assets/icons/checker.svg")"#,
            r#"@image-url("assets/check\u{65}r.svg")"#,
            r#"@image-url("assets\\icons\\checker.svg")"#,
            r#"@image-url("C:\\project\\assets\\checker.svg")"#,
            r#"@image-url("assets\\icons/checker.svg")"#,
        ] {
            assert_eq!(image_source_file_name(source.into()), "checker.svg");
        }
        assert_eq!(
            image_source_file_name(r#"@image-url("assets/panel.png", nine-slice(1 2 3 4))"#.into()),
            "panel.png"
        );
        assert_eq!(
            image_source_file_name(
                r#"enabled ? @image-url("on.svg") : @image-url("off.svg")"#.into()
            ),
            "Custom expression"
        );
        assert_eq!(image_source_file_name(SharedString::default()), "No image selected");
    }

    #[test]
    fn image_picker_normalizes_source_uri_separators() {
        // `\` only separates directories in a Windows path.
        #[cfg(windows)]
        {
            let source = std::env::temp_dir().join("ui/pages/main.slint");
            let uri = Url::from_file_path(&source).unwrap();
            let windows_path = ["/ui", "pages", "main.slint"].join("%5C");
            let uri = uri.as_str().replace("/ui/pages/main.slint", &windows_path);
            assert_eq!(source_path(&uri), Some(source));
        }
        assert!(source_path("https://example.com/main.slint").is_none());
        assert!(source_path("vscode-remote://host/main.slint").is_none());
    }

    #[test]
    fn chosen_image_is_relative_to_the_edited_slint_file() {
        assert_eq!(
            image_url_expression(
                Path::new("ui/pages/main.slint"),
                Path::new("ui/assets/panel.png"),
            )
            .as_deref(),
            Some(r#"@image-url("../assets/panel.png")"#)
        );
    }

    #[test]
    fn slint_files_are_marked_openable() {
        let tree = TempTree::new();
        tree.file("view.slint");
        tree.file("image.png");

        let rows =
            build_file_tree_rows(&tree.root, &HashSet::from([tree.root.clone()]), None, &tree.root);

        assert!(rows.iter().find(|row| row.label == "view.slint").unwrap().is_slint_file);
        assert!(!rows.iter().find(|row| row.label == "image.png").unwrap().is_slint_file);
    }

    #[test]
    fn image_asset_preview_loads_metadata() {
        let tree = TempTree::new();
        let path = tree.file("assets/panel.svg");
        fs::write(&path, r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="7"></svg>"#)
            .unwrap();

        let preview = load_image_asset_preview(&tree.root, &path);

        assert_eq!(preview.path, path_to_shared_string(&path));
        assert_eq!(preview.relative_path, "assets/panel.svg");
        assert_eq!(preview.format, "SVG");
        assert_eq!(preview.error, "");
        assert_eq!(preview.image.size().width, 12);
        assert_eq!(preview.image.size().height, 7);
    }

    #[test]
    fn image_asset_preview_reports_load_errors_without_stale_image() {
        let tree = TempTree::new();
        let path = tree.file("broken.png");

        let preview = load_image_asset_preview(&tree.root, &path);

        assert_eq!(preview.relative_path, "broken.png");
        assert_eq!(preview.format, "PNG");
        assert_eq!(preview.error, "Failed to load image");
        assert_eq!(preview.image.size().width, 0);
        assert_eq!(preview.image.size().height, 0);
    }

    #[test]
    fn selected_project_file_is_project_relative_for_openable_files() {
        let tree = TempTree::new();
        let slint = tree.file("ui/main.slint");
        let image = tree.file("assets/title-frame.png");

        assert_eq!(selected_project_file(&tree.root, Some(&slint)), "ui/main.slint");
        assert_eq!(selected_project_file(&tree.root, Some(&image)), "assets/title-frame.png");
    }

    #[test]
    fn selected_project_file_is_blank_without_openable_file() {
        let tree = TempTree::new();
        let folder = tree.dir("ui");
        let unsupported = tree.file("notes.txt");

        assert_eq!(selected_project_file(&tree.root, None), "");
        assert_eq!(selected_project_file(&tree.root, Some(&folder)), "");
        assert_eq!(selected_project_file(&tree.root, Some(&unsupported)), "");
    }

    #[test]
    fn nine_slice_expression_uses_slint_order_and_escapes_path() {
        let expression =
            format_nine_slice_expression("icons/quote\"slash\\tab\t.png".into(), 1, 2, 3, 4);

        assert_eq!(
            expression,
            "@image-url(\"icons/quote\\\"slash\\\\tab\\t.png\", nine-slice(1 2 3 4))"
        );
    }

    #[test]
    fn nine_slice_expression_clamps_negative_values() {
        let expression = format_nine_slice_expression("panel.png".into(), -1, 2, -3, 4);

        assert_eq!(expression, "@image-url(\"panel.png\", nine-slice(0 2 0 4))");
    }

    #[test]
    fn nine_slice_preview_image_preserves_image_size() {
        let tree = TempTree::new();
        let path = tree.file("panel.svg");
        fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="10"></svg>"#,
        )
        .unwrap();
        let source = Image::load_from_path(&path).unwrap();

        let preview = nine_slice_preview_image(source, 1, 2, 3, 4);

        assert_eq!(preview.size().width, 16);
        assert_eq!(preview.size().height, 10);
    }

    #[test]
    fn nine_slice_edges_clamp_to_u16() {
        assert_eq!(nine_slice_edge_to_u16(-1), 0);
        assert_eq!(nine_slice_edge_to_u16(12), 12);
        assert_eq!(nine_slice_edge_to_u16(i32::MAX), u16::MAX);
    }

    #[test]
    fn callback_paths_must_remain_inside_root() {
        let tree = TempTree::new();
        let child = tree.file("inside.slint");
        let outside_tree = TempTree::new();
        let outside = outside_tree.file("outside.slint");
        let controller = FileTreeController::new(tree.root.clone(), None);
        let child = std::fs::canonicalize(child).unwrap();

        assert_eq!(controller.path_in_root(&child), Some(child));
        assert_eq!(controller.path_in_root(&outside), None);
    }

    #[test]
    fn toggle_targets_must_be_directories() {
        let tree = TempTree::new();
        let dir = tree.dir("components");
        let file = tree.file("components/button.slint");

        assert!(is_directory(&dir));
        assert!(!is_directory(&file));
    }

    #[test]
    fn rename_file_rejects_surface_change_for_selected_file() {
        let tree = TempTree::new();
        let source = tree.file("source.slint");
        let controller = FileTreeController::new(tree.root.clone(), Some(source.clone()));

        assert_eq!(
            controller.rename_target(&source, "source.png").unwrap_err(),
            "Keep the file type when renaming the open file"
        );
        assert!(source.exists());
    }

    #[test]
    fn rename_file_rejects_folders_and_paths() {
        let tree = TempTree::new();
        let folder = tree.dir("folder");
        let source = tree.file("source.slint");
        let controller = FileTreeController::new(tree.root.clone(), None);

        assert_eq!(
            controller.rename_target(&folder, "renamed").unwrap_err(),
            "Only files can be renamed"
        );
        for name in ["", ".", "..", "nested/name.slint", "nested\\name.slint"] {
            assert!(controller.rename_target(&source, name).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn rename_file_rejects_windows_prefix() {
        let tree = TempTree::new();
        let source = tree.file("source.slint");
        let controller = FileTreeController::new(tree.root.clone(), None);

        assert_eq!(
            controller.rename_target(&source, "C:name.slint").unwrap_err(),
            "Enter a valid file name"
        );
        assert!(source.exists());
    }

    #[test]
    fn rename_selection_excludes_only_the_last_extension() {
        let path = Path::new("archive.tar.gz");
        let dot_file = Path::new(".gitignore");
        let unicode = Path::new("föö.slint");

        assert_eq!(rename_selection_end(path, false), "archive.tar".len() as i32);
        assert_eq!(rename_selection_end(dot_file, false), ".gitignore".len() as i32);
        assert_eq!(rename_selection_end(unicode, false), "föö".len() as i32);
    }

    #[test]
    fn open_project_replaces_file_tree_root() {
        let first_tree = TempTree::new();
        let second_tree = TempTree::new();
        let first_file = first_tree.file("first.slint");
        let mut controller =
            Some(FileTreeController::new(first_tree.root.clone(), Some(first_file)));
        assert_eq!(
            controller.as_ref().unwrap().root,
            std::fs::canonicalize(&first_tree.root).unwrap()
        );

        controller = Some(FileTreeController::new(second_tree.root.clone(), None));
        assert_eq!(controller.unwrap().root, std::fs::canonicalize(&second_tree.root).unwrap());
    }

    #[test]
    fn unavailable_project_root_replaces_the_previous_tree() {
        use slint::ComponentHandle;
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::super::EditorUi::new().unwrap();
        let project = editor.global::<Project>();
        let api = editor.global::<Api>();
        let tree = TempTree::new();
        tree.file("old.slint");
        let controller = Rc::new(RefCell::new(None));
        open_project(&controller, &Url::from_directory_path(&tree.root).unwrap(), &api, &project);
        assert!(project.get_file_tree().iter().any(|row| row.label == "old.slint"));
        let missing = tree.root.join("unavailable");
        open_project(&controller, &Url::from_directory_path(&missing).unwrap(), &api, &project);
        assert_eq!(controller.borrow().as_ref().unwrap().root, missing);
        assert!(!project.get_file_tree().iter().any(|row| row.label == "old.slint"));
    }

    #[test]
    fn open_preview_preserves_file_tree_root() {
        let tree = TempTree::new();
        let first_file = tree.file("first.slint");
        let second_file = std::fs::canonicalize(tree.file("second.slint")).unwrap();
        let expected_root = std::fs::canonicalize(&tree.root).unwrap();
        let mut controller = FileTreeController::new(tree.root.clone(), Some(first_file));

        assert!(controller.open_preview(&second_file));
        assert_eq!(controller.root, expected_root);
        assert_eq!(controller.selected_path, Some(second_file));
    }

    #[test]
    fn open_preview_outside_root_preserves_selection() {
        let tree = TempTree::new();
        let outside_tree = TempTree::new();
        let first_file = std::fs::canonicalize(tree.file("first.slint")).unwrap();
        let outside_file = std::fs::canonicalize(outside_tree.file("outside.slint")).unwrap();
        let mut controller = FileTreeController::new(tree.root.clone(), Some(first_file.clone()));

        assert!(!controller.open_preview(&outside_file));
        assert_eq!(controller.selected_path, Some(first_file));
    }
}
