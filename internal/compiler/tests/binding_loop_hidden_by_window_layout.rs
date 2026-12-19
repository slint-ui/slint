// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author David Faure <david.faure@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! A binding loop through the window layout is only a warning.
//! Before edition 1.19, an error loop whose bindings are all part of such a warning
//! loop stays unreported, also when some of the bindings are in the widgets.
//! Syntax tests can't check the notes those loops report in the widgets' files.

use i_slint_compiler::diagnostics::BuildDiagnostics;
use i_slint_compiler::generator::OutputFormat;
use i_slint_compiler::parser::parse;
use i_slint_compiler::project_file::SlintEdition;
use i_slint_compiler::{CompilerConfiguration, compile_syntax_node};

/// Some bindings of the inner loop are in the widgets.
const WIDGET_SOURCE: &str = r#"
import { TabWidget, TextEdit, VerticalBox } from "std-widgets.slint";
export component TestCase inherits Window {
    VerticalLayout {
        TabWidget {
            Tab {
                VerticalBox {
                    TextEdit { width: parent.width * 0.9; }
                }
            }
        }
    }
}
"#;

fn compile(source: &str, edition: Option<SlintEdition>) -> BuildDiagnostics {
    let mut diag = BuildDiagnostics::default();
    let syntax_node = parse(source.into(), None, edition, &mut diag);
    let mut config = CompilerConfiguration::new(OutputFormat::Llr);
    config.style = Some("fluent".into());
    config.edition = edition;
    let (_doc, diag, _loader) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diag, config));
    diag
}

fn binding_loops(diag: &BuildDiagnostics) -> Vec<String> {
    diag.to_string_vec().into_iter().filter(|d| d.contains("is part of a binding loop")).collect()
}

#[test]
fn hidden_loop_through_a_widget_is_not_reported_before_1_19() {
    for edition in [None, Some("1.18".parse().unwrap())] {
        let diag = compile(WIDGET_SOURCE, edition);
        assert!(!diag.has_errors(), "{edition:?}: {:?}", binding_loops(&diag));
        assert_eq!(binding_loops(&diag).len(), 1, "{edition:?}: {:?}", binding_loops(&diag));
    }
}

#[test]
fn hidden_loop_through_a_widget_is_an_error_from_1_19() {
    assert!(compile(WIDGET_SOURCE, Some(SlintEdition::V1_19)).has_errors());
}
