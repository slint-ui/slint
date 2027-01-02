// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use i_slint_compiler::diagnostics::BuildDiagnostics;
use i_slint_compiler::generator::OutputFormat;
use i_slint_compiler::object_tree::recurse_elem;
use i_slint_compiler::parser::parse;
use i_slint_compiler::{CompilerConfiguration, compile_syntax_node};

/// A role of `none` set on a base component's root exposes no accessibility properties on the
/// instance, just like setting it directly on the element.
#[test]
fn inherited_role_none_exposes_nothing() {
    let source = r#"
component Silent inherits Text { accessible-role: none; }
export component Demo inherits Window {
    VerticalLayout {
        direct := Text { text: "direct"; accessible-role: none; }
        inherited := Silent { text: "inherited"; }
    }
}
"#;
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(source.into(), None, None, &mut diagnostics);
    let config = CompilerConfiguration::new(OutputFormat::Interpreter);
    let (doc, diagnostics, _) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let root = doc.last_exported_component().unwrap().root_element.clone();
    let mut checked = 0;
    recurse_elem(&root, &(), &mut |e, _| {
        let e = e.borrow();
        if e.id.starts_with("direct-") || e.id.starts_with("inherited-") {
            checked += 1;
            assert!(
                e.accessibility_props.0.is_empty(),
                "{}: {:?}",
                e.id,
                e.accessibility_props.0.keys().collect::<Vec<_>>()
            );
        }
    });
    assert_eq!(checked, 2);
}
