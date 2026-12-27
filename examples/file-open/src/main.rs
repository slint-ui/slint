// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT
// cSpell: ignore slintsave

// A backup-archive inspector that lists the entries of the `.slintsave` file it's asked to open.
// See README.md.

slint::include_modules!();

use slint::{SharedString, VecModel};
use std::io::Read;
use std::path::Path;

/// Returns the entries of a backup archive, a text file with one entry per line.
/// A real application would parse its own format here.
fn inspect_backup(path: &Path) -> Vec<SharedString> {
    let mut contents = String::new();
    match std::fs::File::open(path).and_then(|mut f| f.read_to_string(&mut contents)) {
        Ok(_) => {
            let total = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let mut entries =
                Vec::from_iter(contents.lines().filter(|l| !l.is_empty()).map(SharedString::from));
            if entries.is_empty() {
                entries.push(SharedString::from(format!("(archive is empty, {total} bytes)")));
            }
            entries
        }
        Err(err) => {
            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            vec![SharedString::from(format!("{name}: could not be read ({err})"))]
        }
    }
}

fn display_backup(window: &MainWindow, path: &Path) {
    window.set_current_file_name(path.display().to_string().into());
    let entries = inspect_backup(path);
    window.set_archive_entries(slint::ModelRc::new(VecModel::from(entries)));
}

/// Register the handler that receives the files macOS asks the app to open,
/// on a double-click or with "Open With".
#[cfg(target_os = "macos")]
fn install_open_file_handler(window: &MainWindow) -> Result<(), slint::PlatformError> {
    let weak = window.as_weak();
    slint::set_open_file_handler(move |path| {
        if let Some(window) = weak.upgrade() {
            display_backup(&window, &path);
        }
    })
}

fn main() -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;

    // macOS doesn't pass the file on the command line; Windows and Linux do.
    #[cfg(target_os = "macos")]
    install_open_file_handler(&window)?;
    #[cfg(not(target_os = "macos"))]
    if let Some(path) = std::env::args_os().nth(1) {
        display_backup(&window, Path::new(&path));
    }

    window.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_backup_lists_entries() {
        let dir = std::env::temp_dir();
        let path = dir.join("slint-file-open-test.archive");
        std::fs::write(&path, "save-game-1\nsave-game-2\n\nsettings.json\n").unwrap();

        let entries = inspect_backup(&path);
        assert_eq!(
            entries,
            vec![
                SharedString::from("save-game-1"),
                SharedString::from("save-game-2"),
                SharedString::from("settings.json"),
            ]
        );

        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn inspect_backup_handles_missing_file() {
        let entries = inspect_backup(Path::new("/nonexistent/slintsave.archive"));
        assert_eq!(entries.len(), 1);
        assert!(entries[0].as_str().contains("could not be read"));
    }
}
