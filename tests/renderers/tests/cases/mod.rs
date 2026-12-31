// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Checks that every renderer must pass, run by each renderer's test binary after its `init()`.
//! A case returns early when `init()` returns false, as the renderer can't run on this machine.

mod assigned_properties;
mod shadow;
mod svg;
mod text_alignment;

/// Compiles `source` and returns the last exported component.
pub fn compile(source: &str) -> slint_interpreter::ComponentDefinition {
    let mut compiler = slint_interpreter::Compiler::default();
    compiler.set_style("fluent".into());
    let result =
        test_renderers::poll_once(compiler.build_from_source(source.into(), Default::default()))
            .unwrap();
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    result.components().last().unwrap()
}
