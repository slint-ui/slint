// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author David Faure <david.faure@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::process::Output;

const ERROR_SOURCE: &str = "export component Main inherits Window { width: true; }";

fn compile_with_env(source: &str, env: &[(&str, &str)]) -> Output {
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
        .env_remove("CLICOLOR_FORCE")
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

fn compile(source: &str) -> Output {
    compile_with_env(source, &[])
}

fn plain_stderr(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!stderr.contains('\x1b'), "{stderr}");
    stderr
}

#[test]
fn piped_errors_have_no_colors() {
    let output = compile(ERROR_SOURCE);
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

#[test]
fn clicolor_force_colors_piped_errors() {
    let output = compile_with_env(ERROR_SOURCE, &[("CLICOLOR_FORCE", "1")]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("Cannot convert bool to length"), "{stderr}");
    assert!(stderr.contains('\x1b'), "{stderr}");
}

#[test]
fn clicolor_force_zero_keeps_piped_errors_plain() {
    plain_stderr(&compile_with_env(ERROR_SOURCE, &[("CLICOLOR_FORCE", "0")]));
}

#[test]
fn no_color_wins_over_clicolor_force() {
    plain_stderr(&compile_with_env(ERROR_SOURCE, &[("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")]));
}
