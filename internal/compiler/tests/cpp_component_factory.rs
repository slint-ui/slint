// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

#![cfg(feature = "cpp")]

use i_slint_compiler::diagnostics::BuildDiagnostics;
use i_slint_compiler::generator::{self, OutputFormat};
use i_slint_compiler::parser::parse;
use i_slint_compiler::{CompilerConfiguration, ExperimentalFeature, compile_syntax_node};

fn generate_cpp(source: &str) -> std::io::Result<()> {
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(source.into(), None, None, &mut diagnostics);
    let format = OutputFormat::Cpp(Default::default());
    let mut config = CompilerConfiguration::new(format.clone());
    config.experimental_features = ExperimentalFeature::ComponentContainer.into();
    let (doc, diagnostics, loader) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    generator::generate(format, &mut std::io::sink(), None, &doc, &loader.compiler_config)
}

#[test]
fn component_factory_is_an_error_not_a_panic() {
    for source in [
        "export component A inherits Window { in property <component-factory> f; ComponentContainer { component-factory: f; } }",
        "export global G { in-out property <component-factory> f; }
         export component A inherits Window { ComponentContainer { component-factory: G.f; } }",
        "component Inner { in property <component-factory> f; ComponentContainer { component-factory: f; } }
         export component A inherits Window { Inner {} }",
        "export component A inherits Window { private property <component-factory> f; ComponentContainer { component-factory: f; } }",
        "export component A inherits Window { ComponentContainer { component-factory: m.component-factory; } m := ComponentContainer {} }",
        "export component A inherits Window { for i in 3: ComponentContainer {} }",
        "export struct S { f: component-factory } export component A inherits Window { in property <S> s; }",
        "export component A inherits Window { in property <[component-factory]> m; }",
        "export component A inherits Window { callback c(component-factory); }",
        "export component A inherits Window { pure callback c() -> component-factory; ComponentContainer { component-factory: c(); } }",
        "export component A inherits Window { pure function f(x: component-factory) -> component-factory { x } }",
        "export global G { pure public function f(x: component-factory) -> component-factory { x } }
         export component A inherits Window {}",
        "export component A inherits Window { private property <component-factory> f; out property <bool> b: { let x = f; true }; }",
    ] {
        let error = generate_cpp(source).unwrap_err();
        assert!(error.to_string().contains("'component-factory'"), "{error}");
    }
}
