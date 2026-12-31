// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! The images of `@markdown` resolve like `@image-url`, and reach `ParseMarkdown` as an array.

use i_slint_compiler::builtin_functions::BuiltinFunction;
use i_slint_compiler::diagnostics::{BuildDiagnostics, Spanned};
use i_slint_compiler::expression_tree::{Callable, Expression};
use i_slint_compiler::expression_types::ImageReference;
use i_slint_compiler::generator::OutputFormat;
use i_slint_compiler::parser::parse;
use i_slint_compiler::source_path::SourcePath;
use i_slint_compiler::{CompilerConfiguration, EmbedResourcesKind, compile_syntax_node};
use std::path::Path;

/// Compiles a component whose `md` property is `@markdown("<markdown>")`, in a file in the
/// `tests` directory.
/// Returns the image array of `md`, and each error with the source text it spans.
fn compile_images(
    markdown: &str,
    embed_resources: EmbedResourcesKind,
) -> (Vec<Expression>, Vec<(String, String)>) {
    let source = format!(
        r#"export component T inherits Window {{ out property <styled-text> md: @markdown("{markdown}"); }}"#
    );
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(
        source.clone(),
        Some(SourcePath::new(tests.join("main.slint"))),
        None,
        &mut diagnostics,
    );
    let mut config = CompilerConfiguration::new(OutputFormat::Interpreter);
    config.embed_resources = embed_resources;
    config.library_paths = [("lib".into(), tests.join("typeloader/library"))].into_iter().collect();
    let (doc, diagnostics, _) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    let errors = diagnostics
        .iter()
        .filter(|d| d.level() == i_slint_compiler::diagnostics::DiagnosticLevel::Error)
        .map(|d| {
            (d.message().to_string(), source[d.span().offset..][..d.span().length].to_string())
        })
        .collect::<Vec<_>>();

    let root = doc.last_exported_component().unwrap().root_element.clone();
    let root = root.borrow();
    let binding = root.binding_cell_including_synthetic("md").unwrap().borrow();
    let Expression::FunctionCall { function, arguments, .. } = binding.value_expression() else {
        panic!("md is not a function call")
    };
    assert!(matches!(function, Callable::Builtin(BuiltinFunction::ParseMarkdown)));
    let Expression::Array { values, .. } = &arguments[2] else { panic!("no image array") };
    (values.clone(), errors)
}

/// The path of each file image, the URI of each `data:` image, or `None` for no image.
fn sources(images: &[Expression]) -> Vec<Option<String>> {
    images
        .iter()
        .map(|image| match image {
            Expression::ImageReference { resource_ref, .. } => match resource_ref {
                ImageReference::None => None,
                ImageReference::Source { path, .. } => Some(path.to_string().replace('\\', "/")),
                ImageReference::DataUri(uri) => Some(uri.to_string()),
                other => panic!("unexpected {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

/// Each image source resolves as `@image-url` does, and keeps the location of its image.
#[test]
fn sources_resolve_like_image_url_in_source_order() {
    let (images, errors) = compile_images(
        "![a](a.png) ![b](@lib/b.png) ![c ![nested](no.png)](data:,c)\\n\\n![d]() ![e][ref]\\n\\n[ref]: sub/e.png",
        EmbedResourcesKind::Nothing,
    );
    assert!(errors.is_empty(), "{errors:?}");
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let file = |path: &str| Some(tests.join(path).to_string_lossy().replace('\\', "/"));
    assert_eq!(
        sources(&images),
        [
            file("a.png"),
            file("typeloader/library/b.png"),
            Some("data:,c".into()),
            None,
            file("sub/e.png"),
        ]
    );
    let locations = images
        .iter()
        .map(|image| {
            let Expression::ImageReference { source_location: Some(location), .. } = image else {
                panic!("no location")
            };
            location.span.length
        })
        .collect::<Vec<_>>();
    let expected = ["![a](a.png)", "![b](@lib/b.png)", "![c ![nested](no.png)](data:,c)"];
    assert_eq!(locations[..3], expected.map(str::len));
    assert_eq!(locations[3..], ["![d]()", "![e][ref]"].map(str::len));
}

/// A missing file is reported on its image, and only by a build that embeds it.
#[test]
fn a_missing_file_is_an_error_only_when_embedding() {
    // The interpolation makes the image longer in the source than in the format string
    let markdown = r#"text ![\{"alt"}](missing.png) end"#;

    let (_, errors) = compile_images(markdown, EmbedResourcesKind::OnlyBuiltinResources);
    assert!(errors.is_empty(), "{errors:?}");

    let (_, errors) = compile_images(markdown, EmbedResourcesKind::EmbedAllResources);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].0.starts_with("Cannot find image file"), "{errors:?}");
    assert_eq!(errors[0].1, r#"![\{"alt"}](missing.png)"#);
}

/// Only embedding textures decodes an image at compile time.
#[cfg(feature = "renderer-software")]
#[test]
fn an_undecodable_file_is_an_error_when_embedding_textures() {
    // Any file that is no image
    let markdown = "text ![a](syntax_tests.rs)";

    let (_, errors) = compile_images(markdown, EmbedResourcesKind::EmbedAllResources);
    assert!(errors.is_empty(), "{errors:?}");

    let (_, errors) = compile_images(markdown, EmbedResourcesKind::EmbedTextures);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].0.starts_with("Cannot load image file"), "{errors:?}");
    assert_eq!(errors[0].1, "![a](syntax_tests.rs)");
}
