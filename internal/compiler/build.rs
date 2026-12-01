// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

fn main() -> std::io::Result<()> {
    println!("cargo:rustc-check-cfg=cfg(slint_debug_property)");

    let cargo_manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let library_dir = PathBuf::from("widgets");

    println!("cargo:rerun-if-changed={}", library_dir.display());

    let output_file_path = Path::new(&std::env::var_os("OUT_DIR").unwrap())
        .join(Path::new("included_library").with_extension("rs"));

    let mut file = BufWriter::new(std::fs::File::create(&output_file_path)?);
    write!(
        file,
        r#"
fn widget_library() -> &'static [(&'static str, &'static BuiltinDirectory<'static>)] {{
    &[
"#
    )?;

    // Sorted so the generated code, and with it the binaries, don't depend on
    // the file system's directory order.
    let mut styles: Vec<PathBuf> = cargo_manifest_dir
        .join(&library_dir)
        .read_dir()?
        .filter_map(Result::ok)
        .filter(|style| style.file_type().is_ok_and(|f| f.is_dir()))
        .map(|style| style.path())
        .collect();
    styles.sort();
    for path in styles {
        writeln!(
            file,
            "(\"{}\", &[{}]),",
            path.file_name().unwrap().to_string_lossy(),
            process_style(&cargo_manifest_dir, &path)?
        )?;
    }

    writeln!(file, "]\n}}")?;
    file.flush()?;

    println!("cargo:rustc-env=SLINT_WIDGETS_LIBRARY={}", output_file_path.display());

    write_format_fingerprint(&cargo_manifest_dir)?;

    Ok(())
}

/// Writes `llr_format.rs`, a hash of the sources that define the format of serialized
/// compilation units, see `llr::serialize::FORMAT`. Builds from the same sources agree on it,
/// also when they come from a modified checkout, where the version and the git revision
/// don't tell them apart.
fn write_format_fingerprint(cargo_manifest_dir: &Path) -> std::io::Result<()> {
    // The compiler's own sources, without those that don't define types of the unit,
    // and those of i-slint-common, which defines the builtin enums and structs,
    // where they're next to the compiler: they aren't, in a package from crates.io.
    let mut roots = vec![(cargo_manifest_dir.to_path_buf(), "compiler")];
    let common = cargo_manifest_dir.join("../common");
    if common.join("Cargo.toml").is_file() {
        roots.push((common, "common"));
    }
    let mut files = Vec::new();
    for (root, name) in &roots {
        println!("cargo:rerun-if-changed={}", root.display());
        collect_sources(root, Path::new(name), &mut files)?;
    }
    // Sorted, and by relative path, so that the hash doesn't depend on the directory
    // order or on where the sources are, such as in a container.
    files.sort();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut fnv = |bytes: &[u8]| {
        for byte in bytes {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for (relative, path) in &files {
        fnv(relative.as_bytes());
        fnv(&std::fs::read(path)?);
    }
    let output = Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("llr_format.rs");
    std::fs::write(output, format!("0x{hash:016x}_u64\n"))
}

/// The `.rs` and `.slint` files below `dir`, with their path relative to the root, with `/`.
fn collect_sources(
    dir: &Path,
    relative: &Path,
    files: &mut Vec<(String, PathBuf)>,
) -> std::io::Result<()> {
    for entry in dir.read_dir()? {
        let entry = entry?;
        let name = entry.file_name();
        let relative = relative.join(&name);
        if entry.file_type()?.is_dir() {
            if !matches!(name.to_str(), Some("tests" | "benches" | "fuzz" | "widgets" | "target")) {
                collect_sources(&entry.path(), &relative, files)?;
            }
        } else if matches!(entry.path().extension().and_then(|e| e.to_str()), Some("rs" | "slint"))
        {
            let relative = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            files.push((relative, entry.path()));
        }
    }
    Ok(())
}

fn process_style(cargo_manifest_dir: &Path, path: &Path) -> std::io::Result<String> {
    let mut library_files: Vec<PathBuf> = cargo_manifest_dir
        .join(path)
        .read_dir()?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_type().is_ok_and(|f| !f.is_dir())
                && entry
                    .path()
                    .extension()
                    .map(|ext| {
                        ext == std::ffi::OsStr::new("slint")
                            || ext == std::ffi::OsStr::new("60")
                            || ext == std::ffi::OsStr::new("svg")
                            || ext == std::ffi::OsStr::new("svgz")
                    })
                    .unwrap_or_default()
        })
        .map(|entry| entry.path())
        .collect();
    library_files.sort();

    Ok(library_files
        .iter()
        .map(|file| {
            format!(
                "&BuiltinFile {{path: r#\"{}\"# , contents: include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), r#\"/{}\"#))}}",
                file.file_name().unwrap().to_string_lossy(),
                file.strip_prefix(cargo_manifest_dir).unwrap().display()
            )
        })
        .collect::<Vec<_>>()
        .join(","))
}
