// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use rayon::prelude::*;
use std::path::Path;
use std::process::Command;

// To add a new fixture: drop `<name>.slint`, or a `<name>` project directory,
// and `<name>.expected.pot` into tests/fixtures/, then append the input here.
const CASES: &[&str] = &["sample.slint", "project", "project/slint-project.json"];

// Normalize a .pot file for comparison:
// - strip the REUSE/SPDX header that reference files carry (but the extractor doesn't emit)
// - redact the POT-Creation-Date value, which changes every run
fn normalize(pot: &str) -> String {
    let mut lines = pot.lines().peekable();
    while let Some(line) = lines.peek() {
        if line.starts_with("# Copyright") || line.starts_with("# SPDX-") || line.is_empty() {
            lines.next();
        } else {
            break;
        }
    }
    let mut out = String::with_capacity(pot.len());
    for line in lines {
        if line.starts_with("\"POT-Creation-Date:") {
            out.push_str("\"POT-Creation-Date: REDACTED\\n\"");
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn run_case(fixtures: &Path, input: &str) -> Result<(), String> {
    let first_component = Path::new(input).components().next().unwrap().as_os_str();
    let name = Path::new(first_component).file_stem().unwrap().to_string_lossy();
    let bin = env!("CARGO_BIN_EXE_slint-tr-extractor");
    let tmp = tempfile::tempdir().map_err(|e| format!("[{input}] tempdir: {e}"))?;
    let out = tmp.path().join(format!("{name}.pot"));

    let status = Command::new(bin)
        .current_dir(fixtures)
        .arg("-o")
        .arg(&out)
        .arg(input)
        .status()
        .map_err(|e| format!("[{input}] spawn: {e}"))?;
    if !status.success() {
        return Err(format!("[{input}] extractor exited with {status}"));
    }

    let actual = normalize(
        &std::fs::read_to_string(&out).map_err(|e| format!("[{input}] read output: {e}"))?,
    );
    let expected_path = fixtures.join(format!("{name}.expected.pot"));
    let expected = normalize(
        &std::fs::read_to_string(&expected_path)
            .map_err(|e| format!("[{input}] read {}: {e}", expected_path.display()))?,
    );

    if actual != expected {
        return Err(format!(
            "[{input}] generated .pot does not match reference\n--- expected ---\n{expected}\n--- actual ---\n{actual}"
        ));
    }
    Ok(())
}

#[test]
fn pot_fixtures() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures");

    let failures: Vec<String> =
        CASES.par_iter().filter_map(|input| run_case(&fixtures, input).err()).collect();

    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn piped_errors_have_no_colors() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("main.slint");
    std::fs::write(&input, "export component Main { width: ; }").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_slint-tr-extractor"))
        .arg("-o")
        .arg(tmp.path().join("main.pot"))
        .arg(&input)
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("invalid expression"), "{stderr}");
    assert!(!stderr.contains('\x1b'), "{stderr}");
}
