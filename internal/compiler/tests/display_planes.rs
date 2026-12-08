// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! `animates-position` is part of the `display-planes` experimental feature.
//! The syntax tests can't verify the gate because they always enable experimental features.

use i_slint_compiler::diagnostics::{BuildDiagnostics, DiagnosticLevel};
use i_slint_compiler::generator::OutputFormat;
use i_slint_compiler::parser::parse;
use i_slint_compiler::{CompilerConfiguration, ExperimentalFeature, compile_syntax_node};

fn errors(
    source: &str,
    experimental_features: i_slint_compiler::ExperimentalFeatures,
) -> Vec<String> {
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(source.into(), None, None, &mut diagnostics);
    let mut config = CompilerConfiguration::new(OutputFormat::Interpreter);
    config.experimental_features = experimental_features;
    let (_, diagnostics, _) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    diagnostics
        .iter()
        .filter(|d| d.level() == DiagnosticLevel::Error)
        .map(|d| d.message().to_owned())
        .collect()
}

const HINTED: &str = r#"
export component TestCase inherits Window {
    in property <bool> moving;
    Rectangle { animates-position: true; }
    Rectangle { animates-position <=> root.moving; }
}
"#;

#[test]
fn animates_position_is_rejected_without_the_feature() {
    let error = "'animates-position' is experimental. Add 'display-planes' to the SLINT_ENABLE_EXPERIMENTAL_FEATURES environment variable or to 'experimental-features' in the project file";
    assert_eq!(errors(HINTED, Default::default()), [error, error]);
}

#[test]
fn animates_position_is_accepted_with_the_feature() {
    assert_eq!(errors(HINTED, ExperimentalFeature::DisplayPlanes.into()), [] as [String; 0]);
}
