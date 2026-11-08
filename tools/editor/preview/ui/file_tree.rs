// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::preview::workspace_edit;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use i_slint_core::platform::Clipboard;
use i_slint_live_preview::protocol::PreviewComponent;
use lsp_types::Url;
use slint::{
    ComponentHandle as _, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString,
    ToSharedString as _, VecModel,
};

use super::{
    Api, EditorSurfaceMode, FileTreeFolderRole, FileTreeNode, FileTreeNodeKind, ImageAssetPreview,
    Project,
};

pub(in crate::preview) type SharedFileTreeController = Rc<RefCell<Option<FileTreeController>>>;

const NEW_COMPONENT_NAME: &str = "NewComponent";
const NEW_COMPONENT_CONTENTS: &str = "export component NewComponent {\n}\n";
const SKIPPED_FOLDERS: [&str; 2] = ["node_modules", "target"];
const INDEX_FILE_NAME: &str = "index.slint";
const IMAGE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "svg"];
const FONT_EXTENSIONS: [&str; 5] = ["ttf", "otf", "ttc", "woff", "woff2"];
const THUMBNAIL_PIXELS: u32 = 64;

pub fn setup(
    api: &Api<'_>,
    api_weak: slint::Weak<Api<'static>>,
    project: &Project<'_>,
    project_weak: slint::Weak<Project<'static>>,
) -> SharedFileTreeController {
    clear(project);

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
            && let Err(error) = workspace_edit::send_file_edit(lsp_types::ResourceOp::Delete(
                lsp_types::DeleteFile { uri, options: None },
            ))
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
                let follow_image = is_image_file(path)
                    && tree.selected_path.as_deref().map(dunce::simplified) == Some(path);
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
                workspace_edit::send_file_edit(lsp_types::ResourceOp::Rename(rename))?;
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
    api.on_open_file(|path| match Url::from_file_path(path.as_str()) {
        Ok(url) => super::super::open_in_vscode(&url, None),
        Err(()) => tracing::warn!("Cannot open {path} in VS Code: invalid file path"),
    });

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

pub(in crate::preview) fn open_with_default_application(target: &std::ffi::OsStr) {
    #[cfg(target_os = "windows")]
    let mut command = {
        use std::os::windows::process::CommandExt as _;
        let mut command = std::process::Command::new("explorer");
        command.raw_arg(format!("\"{}\"", target.to_string_lossy()));
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");

    #[cfg(not(target_os = "windows"))]
    command.arg(target);

    let target = target.to_string_lossy().into_owned();
    match command.spawn() {
        #[cfg(not(target_os = "windows"))]
        Ok(mut child) => {
            std::thread::spawn(move || match child.wait() {
                Ok(status) if !status.success() => {
                    tracing::warn!("Failed to open {target}: {status}");
                }
                Err(err) => tracing::warn!("Failed to open {target}: {err}"),
                Ok(_) => {}
            });
        }
        #[cfg(target_os = "windows")]
        Ok(_) => {}
        Err(err) => tracing::warn!("Failed to open {target}: {err}"),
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
    files: ProjectFiles,
    files_scanned: bool,
    thumbnails: HashMap<PathBuf, (SystemTime, Image)>,
    scan_generation: u64,
    expanded: HashSet<PathBuf>,
    selected_path: Option<PathBuf>,
    pending_image_rename: Option<PathBuf>,
    active_folder_path: PathBuf,
}

impl FileTreeController {
    fn new(root: PathBuf, selected_path: Option<PathBuf>) -> Self {
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let mut controller = Self {
            files: ProjectFiles::default(),
            files_scanned: false,
            thumbnails: HashMap::new(),
            scan_generation: 0,
            expanded: HashSet::new(),
            selected_path: None,
            pending_image_rename: None,
            active_folder_path: root.clone(),
            root,
        };
        if let Some(path) = selected_path
            .and_then(|path| std::fs::canonicalize(path).ok())
            .filter(|path| path.starts_with(&controller.root))
        {
            controller.select(&path);
        }
        controller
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
        } else if is_font_file(&path) {
            self.select(&path);
            self.publish(project);
        }
    }

    fn create_new_slint_file(&mut self, project: &Project<'_>) -> std::io::Result<()> {
        let path = create_new_component_file(&self.root)?;
        self.scan_and_publish(project);
        if !super::super::request_preview_path(&path, Some(NEW_COMPONENT_NAME.into())) {
            tracing::warn!("Failed to open new Slint file {}", path.display());
        }
        Ok(())
    }

    fn select(&mut self, path: &Path) {
        self.pending_image_rename = None;
        self.selected_path = Some(path.to_path_buf());
        self.active_folder_path = active_folder_for_path(path).unwrap_or(&self.root).to_path_buf();
        let ancestors = path
            .ancestors()
            .skip(1)
            .take_while(|folder| *folder != self.root && folder.starts_with(&self.root))
            .map(Path::to_path_buf)
            .collect::<Vec<_>>();
        self.expanded.extend(ancestors);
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

        if self.expanded.remove(&path) {
            self.publish(project);
        } else {
            self.expanded.insert(path);
            self.scan_and_publish(project);
        }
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

    fn rows(&self, folder: &Folder) -> Vec<FileTreeNode> {
        let mut rows = Vec::new();
        append_rows(
            folder,
            0,
            -1,
            &RowContext {
                expanded: &self.expanded,
                selected_path: self.selected_path.as_deref(),
                active_folder_path: &self.active_folder_path,
                thumbnails: &self.thumbnails,
            },
            &mut rows,
        );
        rows
    }

    fn scan_and_publish(&mut self, project: &Project<'_>) {
        self.scan_generation += 1;
        let generation = self.scan_generation;
        let root = self.root.clone();
        let known_thumbnails = self
            .thumbnails
            .iter()
            .map(|(path, (modified, _))| (path.clone(), *modified))
            .collect::<HashMap<_, _>>();
        if cfg!(test) {
            self.apply_scan(ProjectScan::run(&root, &known_thumbnails));
            self.publish(project);
            return;
        }
        self.publish(project);
        std::thread::spawn(move || {
            let scan = ProjectScan::run(&root, &known_thumbnails);
            let delivered =
                slint::invoke_from_event_loop(move || deliver_scan(&root, generation, scan));
            if let Err(err) = delivered {
                tracing::warn!("Failed to deliver the project file scan: {err}");
            }
        });
    }

    fn apply_scan(&mut self, scan: ProjectScan) {
        for thumbnail in scan.thumbnails {
            self.thumbnails
                .insert(thumbnail.path, (thumbnail.modified, Image::from_rgba8(thumbnail.pixels)));
        }
        let mut image_paths = HashSet::new();
        scan.files.assets.collect_files(&mut image_paths);
        self.thumbnails.retain(|path, _| image_paths.contains(path));
        self.files = scan.files;
        self.files_scanned = true;
    }

    fn publish(&self, project: &Project<'_>) {
        if let Some(model) =
            updated_model(project.get_file_tree(), self.rows(&self.files.slint_files))
        {
            project.set_file_tree(model);
        }
        if let Some(model) = updated_model(project.get_asset_tree(), self.rows(&self.files.assets))
        {
            project.set_asset_tree(model);
        }
        project.set_files_scanned(self.files_scanned);
        project.set_root_path(path_to_shared_string(&self.root));
        project.set_selected_project_file(
            selected_project_file(&self.root, self.selected_path.as_deref()).into(),
        );
    }

    fn path_in_root(&self, path: &Path) -> Option<PathBuf> {
        let path = std::fs::canonicalize(path).ok()?;
        (path == self.root || path.starts_with(&self.root)).then_some(path)
    }
}

fn updated_model(
    current: ModelRc<FileTreeNode>,
    rows: Vec<FileTreeNode>,
) -> Option<ModelRc<FileTreeNode>> {
    if let Some(model) = current.as_any().downcast_ref::<VecModel<FileTreeNode>>()
        && model.row_count() == rows.len()
        && model.iter().zip(&rows).all(|(old, new)| old.path == new.path)
    {
        for (index, (old, new)) in model.iter().zip(rows).enumerate() {
            if old != new {
                model.set_row_data(index, new);
            }
        }
        return None;
    }
    Some(ModelRc::new(VecModel::from(rows)))
}

pub(in crate::preview) fn clear(project: &Project<'_>) {
    project.set_root_path(Default::default());
    project.set_file_tree(Default::default());
    project.set_asset_tree(Default::default());
    project.set_files_scanned(false);
    project.set_selected_project_file(Default::default());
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

fn editor_and_controller() -> Option<(super::EditorUi, SharedFileTreeController)> {
    super::super::PREVIEW_STATE.with_borrow(|state| {
        Some((state.editor_ui.as_ref()?.clone_strong(), state.file_tree_controller.clone()?))
    })
}

fn deliver_scan(root: &Path, generation: u64, scan: ProjectScan) {
    let Some((editor, controller)) = editor_and_controller() else { return };
    let mut controller = controller.borrow_mut();
    let Some(tree) = controller.as_mut() else { return };
    if tree.root != root || tree.scan_generation != generation {
        return;
    }
    tree.apply_scan(scan);
    tree.publish(&editor.global::<Project>());
    super::super::project_file::files_scanned();
}

pub(in crate::preview) fn refresh_parent(url: &Url) {
    let Ok(path) = url.to_file_path() else { return };
    let Some((editor, controller)) = editor_and_controller() else { return };
    let mut controller = controller.borrow_mut();
    let Some(tree) = controller.as_mut() else { return };
    if !path.parent().is_some_and(|parent| parent.starts_with(dunce::simplified(&tree.root))) {
        return;
    }
    let project = editor.global::<Project>();
    if tree.selected_path.as_deref().map(dunce::simplified) == Some(path.as_path())
        && !path.is_file()
    {
        let api = editor.global::<Api>();
        if let Some(target) = tree.pending_image_rename.take().filter(|target| target.is_file()) {
            tree.open_from_file_tree(&target, &api, &project);
        } else {
            tree.selected_path = None;
            api.set_selected_image_asset(Default::default());
            api.set_editor_surface_mode(EditorSurfaceMode::Component);
        }
    }
    tree.scan_and_publish(&project);
}

pub(in crate::preview) fn open_project(
    controller: &SharedFileTreeController,
    root: &Url,
    api: &Api<'_>,
    project: &Project<'_>,
) {
    let Ok(root) = root.to_file_path() else { return };
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let mut file_tree = FileTreeController::new(root, None);
    file_tree.scan_and_publish(project);
    *controller.borrow_mut() = Some(file_tree);
    api.set_editor_surface_mode(EditorSurfaceMode::Component);
    api.set_startup_wizard_visible(false);
}

pub(in crate::preview) fn open_preview(
    controller: &SharedFileTreeController,
    component: &PreviewComponent,
    api: &Api<'_>,
    project: &Project<'_>,
) {
    if let Ok(path) = component.url.to_file_path()
        && let Some(tree) = controller.borrow_mut().as_mut()
        && tree.open_preview(&path)
    {
        tree.scan_and_publish(project);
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

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| {
        extensions.iter().any(|candidate| extension.eq_ignore_ascii_case(candidate))
    })
}

pub(in crate::preview) fn is_image_file(path: &Path) -> bool {
    has_extension(path, &IMAGE_EXTENSIONS)
}

fn is_font_file(path: &Path) -> bool {
    has_extension(path, &FONT_EXTENSIONS)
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

#[derive(Default)]
struct Folder {
    path: PathBuf,
    folders: Vec<Folder>,
    files: Vec<PathBuf>,
}

impl Folder {
    fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), ..Default::default() }
    }

    fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.files.is_empty()
    }

    fn collect_files(&self, files: &mut HashSet<PathBuf>) {
        files.extend(self.files.iter().cloned());
        for folder in &self.folders {
            folder.collect_files(files);
        }
    }

    fn holds_only_index_file(&self) -> bool {
        self.folders.is_empty()
            && matches!(self.files.as_slice(), [file] if file.file_name().is_some_and(|name| name.eq_ignore_ascii_case(INDEX_FILE_NAME)))
    }
}

#[derive(Default)]
struct ProjectFiles {
    slint_files: Folder,
    assets: Folder,
}

struct Thumbnail {
    path: PathBuf,
    modified: SystemTime,
    pixels: SharedPixelBuffer<Rgba8Pixel>,
}

struct ProjectScan {
    files: ProjectFiles,
    thumbnails: Vec<Thumbnail>,
}

impl ProjectScan {
    fn run(root: &Path, known_thumbnails: &HashMap<PathBuf, SystemTime>) -> Self {
        let files = ProjectFiles::scan(root);
        let mut image_paths = HashSet::new();
        files.assets.collect_files(&mut image_paths);
        let thumbnails = image_paths
            .into_iter()
            .filter(|path| !has_extension(path, &["svg"]) && is_image_file(path))
            .filter_map(|path| {
                let modified = std::fs::metadata(&path).and_then(|data| data.modified()).ok()?;
                if known_thumbnails.get(&path) == Some(&modified) {
                    return None;
                }
                let pixels = decode_thumbnail(&path)?;
                Some(Thumbnail { path, modified, pixels })
            })
            .collect();
        Self { files, thumbnails }
    }
}

fn decode_thumbnail(path: &Path) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let image = image::open(path).ok()?.thumbnail(THUMBNAIL_PIXELS, THUMBNAIL_PIXELS).into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(image.as_raw(), image.width(), image.height()))
}

impl ProjectFiles {
    fn scan(path: &Path) -> Self {
        let mut files = Self { slint_files: Folder::new(path), assets: Folder::new(path) };
        for entry in read_directory_entries(path) {
            let name =
                entry.path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            match entry.kind {
                DirectoryEntryKind::Folder => {
                    if SKIPPED_FOLDERS.contains(&name.as_ref()) {
                        continue;
                    }
                    let child = Self::scan(&entry.path);
                    if !child.slint_files.is_empty() && !child.slint_files.holds_only_index_file() {
                        files.slint_files.folders.push(child.slint_files);
                    }
                    if !child.assets.is_empty() {
                        files.assets.folders.push(child.assets);
                    }
                }
                DirectoryEntryKind::File => {
                    if is_slint_file(&entry.path) {
                        files.slint_files.files.push(entry.path);
                    } else if is_image_file(&entry.path) || is_font_file(&entry.path) {
                        files.assets.files.push(entry.path);
                    }
                }
            }
        }
        files
    }
}

fn folder_role(path: &Path) -> FileTreeFolderRole {
    let name = path.file_name().map(|name| name.to_string_lossy().to_lowercase());
    match name.as_deref() {
        Some("components") => FileTreeFolderRole::Components,
        Some("views") => FileTreeFolderRole::Views,
        _ => FileTreeFolderRole::Plain,
    }
}

struct RowContext<'a> {
    expanded: &'a HashSet<PathBuf>,
    selected_path: Option<&'a Path>,
    active_folder_path: &'a Path,
    thumbnails: &'a HashMap<PathBuf, (SystemTime, Image)>,
}

fn append_rows(
    folder: &Folder,
    indent_level: i32,
    parent_index: i32,
    context: &RowContext<'_>,
    rows: &mut Vec<FileTreeNode>,
) {
    let show_selected_guide = folder.path == context.active_folder_path;
    for child in &folder.folders {
        let is_expanded = context.expanded.contains(&child.path);
        rows.push(FileTreeNode {
            label: label_for_path(&child.path),
            rename_selection_end: rename_selection_end(&child.path, true),
            path: path_to_shared_string(&child.path),
            indent_level,
            parent_index,
            is_expanded,
            show_selected_guide,
            kind: FileTreeNodeKind::Folder,
            folder_role: folder_role(&child.path),
            ..Default::default()
        });
        if is_expanded {
            append_rows(child, indent_level + 1, rows.len() as i32 - 1, context, rows);
        }
    }
    for file in &folder.files {
        let kind = file_tree_node_kind(file);
        rows.push(FileTreeNode {
            label: label_for_path(file),
            rename_selection_end: rename_selection_end(file, false),
            path: path_to_shared_string(file),
            indent_level,
            parent_index,
            is_selected: context.selected_path == Some(file.as_path()),
            show_selected_guide,
            kind,
            thumbnail: match context.thumbnails.get(file) {
                Some((_, thumbnail)) => thumbnail.clone(),
                None if kind == FileTreeNodeKind::Image && has_extension(file, &["svg"]) => {
                    Image::load_from_path(file).unwrap_or_default()
                }
                None => Image::default(),
            },
            ..Default::default()
        });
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
    // Keep canonical paths inside the tree. On Windows a long file can require
    // the verbatim prefix even when its project root doesn't.
    dunce::simplified(path).to_string_lossy().to_shared_string()
}

fn file_name_sort_key(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn file_tree_node_kind(path: &Path) -> FileTreeNodeKind {
    if is_image_file(path) {
        FileTreeNodeKind::Image
    } else if is_font_file(path) {
        FileTreeNodeKind::Font
    } else {
        FileTreeNodeKind::File
    }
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

    fn scanned_controller(root: PathBuf, selected_path: Option<PathBuf>) -> FileTreeController {
        let mut controller = FileTreeController::new(root, selected_path);
        controller.apply_scan(ProjectScan::run(&controller.root, &HashMap::new()));
        controller
    }

    fn labels(rows: &[FileTreeNode]) -> Vec<String> {
        rows.iter().map(|row| row.label.to_string()).collect()
    }

    fn slint_files(files: &ProjectFiles) -> &Folder {
        &files.slint_files
    }

    fn assets(files: &ProjectFiles) -> &Folder {
        &files.assets
    }

    fn expanded_rows(
        tree: &TempTree,
        tree_folder: fn(&ProjectFiles) -> &Folder,
        expanded: &[&str],
    ) -> Vec<FileTreeNode> {
        let mut controller = scanned_controller(tree.root.clone(), None);
        let root = controller.root.clone();
        controller.expanded.extend(expanded.iter().map(|path| root.join(path)));
        controller.rows(tree_folder(&controller.files))
    }

    #[test]
    fn file_tree_rows_match_diagnostics_from_file_urls() {
        use super::super::{DiagnosticLevel, Diagnostics, EditorUi, diagnostics};
        use slint::ComponentHandle;

        i_slint_backend_testing::init_no_event_loop();
        let editor = EditorUi::new().unwrap();
        let global = editor.global::<Diagnostics>();
        diagnostics::setup(&global);
        let tree = TempTree::new();
        let file = tree.file("Main.slint");
        let controller = scanned_controller(tree.root.clone(), None);
        let rows = controller.rows(slint_files(&controller.files));
        let url = Url::from_file_path(fs::canonicalize(file).unwrap()).unwrap();
        let path = url.to_file_path().unwrap();
        diagnostics::append_diagnostic(
            &global,
            DiagnosticLevel::Error,
            Some((path.to_string_lossy().as_ref().into(), 1, 1)),
            "Message",
        );
        assert_eq!(global.invoke_file_diagnostics(rows[0].path.clone()).error_count, 1);
    }

    #[cfg(windows)]
    #[test]
    fn long_file_in_short_project_root_can_be_selected() {
        let tree = TempTree::new();
        let folder = "a".repeat(120);
        let file = tree.file(&format!("{folder}/{folder}/Main.slint"));
        let mut controller = scanned_controller(tree.root.clone(), None);
        assert!(controller.open_preview(&file));
        let rows = controller.rows(slint_files(&controller.files));
        assert!(rows.iter().any(|row| row.label == "Main.slint" && row.is_selected));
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
        let mut controller = scanned_controller(tree.root.clone(), None);
        controller.publish(&project);
        let initial = project.get_file_tree();
        let initial_labels = labels(&initial.iter().collect::<Vec<_>>());

        controller.toggle(&folder, &project);
        let expanded = project.get_file_tree();
        assert_ne!(expanded, initial);
        assert_eq!(
            labels(&expanded.iter().collect::<Vec<_>>()),
            ["components", "child.slint", "a.slint", "z.slint"]
        );

        controller.toggle(&folder, &project);
        let collapsed = project.get_file_tree();
        assert_ne!(collapsed, expanded);
        assert_eq!(labels(&collapsed.iter().collect::<Vec<_>>()), initial_labels);

        fs::rename(&source, tree.root.join("zz.slint")).unwrap();
        controller.scan_and_publish(&project);
        let renamed = project.get_file_tree();
        assert_ne!(renamed, collapsed);
        assert_eq!(renamed.row_count(), collapsed.row_count());
        assert_eq!(
            labels(&renamed.iter().collect::<Vec<_>>()),
            ["components", "z.slint", "zz.slint"]
        );
    }

    #[test]
    fn publish_updates_selection_without_replacing_rows() {
        use slint::ComponentHandle;

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::super::EditorUi::new().unwrap();
        let project = editor.global::<Project>();
        let tree = TempTree::new();
        let first = tree.file("a.slint");
        let second = tree.file("b.slint");
        let mut controller = scanned_controller(tree.root.clone(), Some(first));
        controller.publish(&project);
        let rows = project.get_file_tree();
        assert!(rows.row_data(0).unwrap().is_selected);

        assert!(controller.open_preview(&second));
        controller.publish(&project);

        assert_eq!(project.get_file_tree(), rows);
        assert_eq!(project.get_selected_project_file(), "b.slint");
        assert!(rows.row_data(1).unwrap().is_selected);
        assert!(!rows.row_data(0).unwrap().is_selected);
    }

    #[test]
    fn toggling_a_folder_expands_it_in_both_trees() {
        use slint::ComponentHandle;

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::super::EditorUi::new().unwrap();
        let project = editor.global::<Project>();
        let tree = TempTree::new();
        let folder = tree.dir("ui");
        tree.file("ui/main.slint");
        tree.file("ui/logo.png");
        let mut controller = scanned_controller(tree.root.clone(), None);

        controller.toggle(&folder, &project);

        for rows in [project.get_file_tree(), project.get_asset_tree()] {
            assert_eq!(rows.row_data(0).unwrap().parent_index, -1);
            assert_eq!(rows.row_data(1).unwrap().parent_index, 0);
        }
        assert_eq!(
            labels(&project.get_asset_tree().iter().collect::<Vec<_>>()),
            ["ui", "logo.png"]
        );
        assert_eq!(
            labels(&project.get_file_tree().iter().collect::<Vec<_>>()),
            ["ui", "main.slint"]
        );
        assert_eq!(project.get_root_path(), path_to_shared_string(&controller.root));
    }

    #[test]
    fn expanding_a_folder_shows_files_added_since_the_last_scan() {
        use slint::ComponentHandle;

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::super::EditorUi::new().unwrap();
        let project = editor.global::<Project>();
        let tree = TempTree::new();
        let folder = tree.dir("images");
        tree.file("images/logo.png");
        let mut controller = scanned_controller(tree.root.clone(), None);
        tree.file("images/banner.png");

        controller.toggle(&folder, &project);

        assert_eq!(
            labels(&project.get_asset_tree().iter().collect::<Vec<_>>()),
            ["images", "banner.png", "logo.png"]
        );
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
    fn root_row_is_hidden() {
        let tree = TempTree::new();
        tree.file("main.slint");

        let rows = expanded_rows(&tree, slint_files, &[]);

        assert_eq!(labels(&rows), ["main.slint"]);
        assert_eq!(rows[0].indent_level, 0);
        assert!(expanded_rows(&TempTree::new(), slint_files, &[]).is_empty());
    }

    #[test]
    fn files_tree_shows_only_slint_files_and_their_folders() {
        let tree = TempTree::new();
        tree.file("slint-project.json");
        tree.file("Cargo.toml");
        tree.file("logo.png");
        tree.file("ui/main.slint");
        tree.file("ui/README.md");
        tree.file("docs/guide.md");
        tree.file("assets/icon.svg");

        let rows = expanded_rows(&tree, slint_files, &["ui"]);

        assert_eq!(labels(&rows), ["ui", "main.slint"]);
        assert_eq!(rows[1].kind, FileTreeNodeKind::File);
        assert_eq!(rows[1].indent_level, 1);
    }

    #[test]
    fn assets_tree_shows_images_and_fonts_with_their_folders() {
        let tree = TempTree::new();
        tree.file("main.slint");
        tree.file("notes.txt");
        tree.file("assets/fonts/Inter.ttf");
        tree.file("assets/fonts/License.txt");
        tree.file("assets/images/diagram.png");
        tree.file("assets/images/photo.JPEG");
        tree.file("assets/images/icon.svg");
        tree.file("ui/main.slint");

        let rows = expanded_rows(&tree, assets, &["assets", "assets/fonts", "assets/images"]);

        assert_eq!(
            labels(&rows),
            ["assets", "fonts", "Inter.ttf", "images", "diagram.png", "icon.svg", "photo.JPEG"]
        );
        let kind = |label: &str| rows.iter().find(|row| row.label == label).unwrap().kind;
        assert_eq!(kind("Inter.ttf"), FileTreeNodeKind::Font);
        for label in ["diagram.png", "icon.svg", "photo.JPEG"] {
            assert_eq!(kind(label), FileTreeNodeKind::Image);
        }
    }

    #[test]
    fn image_rows_carry_a_thumbnail() {
        let tree = TempTree::new();
        fs::write(
            tree.file("icon.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="7"></svg>"#,
        )
        .unwrap();
        tree.file("broken.png");
        tree.file("Inter.ttf");

        let rows = expanded_rows(&tree, assets, &[]);

        assert_eq!(labels(&rows), ["broken.png", "icon.svg", "Inter.ttf"]);
        let widths = rows.iter().map(|row| row.thumbnail.size().width).collect::<Vec<_>>();
        assert_eq!(widths, [0, 12, 0]);
    }

    #[test]
    fn raster_thumbnails_are_downscaled() {
        let tree = TempTree::new();
        image::RgbaImage::new(640, 320).save(tree.file("photo.png")).unwrap();

        let rows = expanded_rows(&tree, assets, &[]);

        assert_eq!((rows[0].thumbnail.size().width, rows[0].thumbnail.size().height), (64, 32));
    }

    #[test]
    fn clicking_a_font_selects_its_row() {
        use slint::ComponentHandle;

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::super::EditorUi::new().unwrap();
        let project = editor.global::<Project>();
        let api = editor.global::<Api>();
        let tree = TempTree::new();
        let font = tree.file("fonts/Inter.ttf");
        let mut controller = scanned_controller(tree.root.clone(), None);

        controller.open_from_file_tree(&font, &api, &project);

        let rows = project.get_asset_tree().iter().collect::<Vec<_>>();
        assert_eq!(labels(&rows), ["fonts", "Inter.ttf"]);
        assert!(rows[1].is_selected);
    }

    #[test]
    fn scan_skips_hidden_and_build_folders() {
        let tree = TempTree::new();
        tree.file(".git/hooks/hook.slint");
        tree.file(".hidden.slint");
        tree.file("node_modules/package/ui.slint");
        tree.file("target/debug/generated.slint");
        tree.file("main.slint");

        assert_eq!(labels(&expanded_rows(&tree, slint_files, &[])), ["main.slint"]);
    }

    #[test]
    fn files_tree_hides_folders_holding_only_an_index_file() {
        let tree = TempTree::new();
        tree.file("widgets/index.slint");
        tree.file("views/index.slint");
        tree.file("views/home/index.slint");
        tree.file("views/settings/index.slint");
        tree.file("views/settings/page.slint");
        tree.file("theme/index.slint");
        tree.file("theme/logo.png");
        tree.file("layout/Index.slint");
        tree.file("index.slint");

        let rows = expanded_rows(&tree, slint_files, &["views", "views/settings"]);

        assert_eq!(
            labels(&rows),
            ["views", "settings", "index.slint", "page.slint", "index.slint", "index.slint"]
        );
        assert_eq!(labels(&expanded_rows(&tree, assets, &[])), ["theme"]);
    }

    #[test]
    fn components_and_views_folders_carry_their_role() {
        let tree = TempTree::new();
        tree.file("Components/button.slint");
        tree.file("views/home.slint");
        tree.file("widgets/card.slint");

        let roles: Vec<_> = expanded_rows(&tree, slint_files, &[])
            .iter()
            .map(|row| (row.label.to_string(), row.folder_role))
            .collect();

        assert_eq!(
            roles,
            [
                ("Components".to_string(), FileTreeFolderRole::Components),
                ("views".to_string(), FileTreeFolderRole::Views),
                ("widgets".to_string(), FileTreeFolderRole::Plain),
            ]
        );
    }

    #[test]
    fn directories_sort_before_files_case_insensitively() {
        let tree = TempTree::new();
        tree.file("z.slint");
        tree.file("Beta/b.slint");
        tree.file("a.slint");
        tree.file("alpha/a.slint");

        let rows = expanded_rows(&tree, slint_files, &[]);

        assert_eq!(labels(&rows), ["alpha", "Beta", "a.slint", "z.slint"]);
    }

    #[test]
    fn collapsed_directories_do_not_emit_children() {
        let tree = TempTree::new();
        tree.file("components/button.slint");

        assert_eq!(labels(&expanded_rows(&tree, slint_files, &[])), ["components"]);
    }

    #[test]
    fn selected_file_marks_parent_branch_only() {
        let tree = TempTree::new();
        tree.file("components/nested/deeper.slint");
        let selected = tree.file("components/button.slint");
        let mut controller = scanned_controller(tree.root.clone(), Some(selected));
        let nested = controller.root.join("components/nested");
        controller.expanded.insert(nested);

        let rows = controller.rows(&controller.files.slint_files);

        let row = |label: &str| rows.iter().find(|row| row.label == label).unwrap();
        assert!(row("button.slint").is_selected);
        assert!(row("button.slint").show_selected_guide);
        assert!(row("nested").show_selected_guide);
        assert!(!row("deeper.slint").show_selected_guide);
        assert!(!row("components").show_selected_guide);
    }

    #[test]
    fn selecting_a_file_expands_its_folders() {
        let tree = TempTree::new();
        let image = tree.file("assets/images/logo.png");
        tree.file("assets/images/screen.slint");
        let mut controller = scanned_controller(tree.root.clone(), None);

        assert!(controller.open_preview(&image));

        assert_eq!(
            labels(&controller.rows(&controller.files.assets)),
            ["assets", "images", "logo.png"]
        );
        assert_eq!(
            labels(&controller.rows(&controller.files.slint_files)),
            ["assets", "images", "screen.slint"]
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
        let controller = scanned_controller(tree.root.clone(), None);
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
        let controller = scanned_controller(tree.root.clone(), Some(source.clone()));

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
        let controller = scanned_controller(tree.root.clone(), None);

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
        let controller = scanned_controller(tree.root.clone(), None);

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
        let mut controller = Some(scanned_controller(first_tree.root.clone(), Some(first_file)));
        assert_eq!(
            controller.as_ref().unwrap().root,
            std::fs::canonicalize(&first_tree.root).unwrap()
        );

        controller = Some(scanned_controller(second_tree.root.clone(), None));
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
        let mut controller = scanned_controller(tree.root.clone(), Some(first_file));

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
        let mut controller = scanned_controller(tree.root.clone(), Some(first_file.clone()));

        assert!(!controller.open_preview(&outside_file));
        assert_eq!(controller.selected_path, Some(first_file));
    }
}
