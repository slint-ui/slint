// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author David Faure <david.faure@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::process::Output;

fn compile(source: &str) -> Output {
    let directory = tempfile::TempDir::new().unwrap();
    let input = directory.path().join("main.slint");
    std::fs::write(&input, source).unwrap();
    std::process::Command::new(env!("CARGO_BIN_EXE_slint-compiler"))
        .arg("-f")
        .arg("llr")
        .arg("-o")
        .arg(directory.path().join("main.llr"))
        .arg(input)
        .env_remove("NO_COLOR")
        .output()
        .unwrap()
}

fn plain_stderr(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!stderr.contains('\x1b'), "{stderr}");
    stderr
}

#[test]
fn piped_errors_have_no_colors() {
    let output = compile("export component Main inherits Window { width: true; }");
    let stderr = plain_stderr(&output);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("Cannot convert bool to length"), "{stderr}");
}

#[test]
fn piped_warnings_have_no_colors() {
    let output = compile("export component Main { }");
    let stderr = plain_stderr(&output);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("doesn't inherit Window"), "{stderr}");
}
