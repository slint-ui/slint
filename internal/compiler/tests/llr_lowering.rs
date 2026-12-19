// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author David Faure <david.faure@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore Cyrl Grek

//! Regression tests that drive a source file all the way through the LLR back-end,
//! the way the native (Rust/C++) code generators do. These run with `debug_info`
//! left at its default (false), which is what real `slint-build` / `slint!` users
//! get — the test drivers force `debug_info = true`, which can mask LLR lowering
//! crashes, so those cases need to be exercised here instead.

use core::assert_matches;
use i_slint_compiler::builtin_functions::BuiltinFunction;
use i_slint_compiler::diagnostics::BuildDiagnostics;
use i_slint_compiler::generator::{self, OutputFormat};
use i_slint_compiler::parser::parse;
use i_slint_compiler::{CompilerConfiguration, compile_syntax_node, llr};

/// Compile `source` and lower it through the LLR back-end. A panic in lowering
/// surfaces as a test failure.
fn lower_to_llr(source: &str) {
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(source.into(), None, None, &mut diagnostics);
    let config = CompilerConfiguration::new(OutputFormat::Llr);
    let (doc, diagnostics, loader) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    generator::generate(
        OutputFormat::Llr,
        &mut std::io::sink(),
        None,
        &doc,
        &loader.compiler_config,
    )
    .unwrap();
}

#[test]
fn custom_listview_without_content_height_does_not_crash() {
    // A component named `ListView` that contains a `for` repeater used to crash the LLR
    // lowering: the ListView magic was triggered purely by the base type being named
    // "ListView", so the compiler fabricated references to content-height/-width/-y +
    // visible-* without checking they exist. This custom ScrollView lacks `content-height`,
    // so it must not get the ListView treatment (which references that property), and must
    // lower cleanly.
    lower_to_llr(
        r#"
component ScrollView {
    out property <length> visible-width;
    out property <length> visible-height;
    in-out property <length> content-width;
    in-out property <length> content-x;
    in-out property <length> content-y;
    Rectangle { @children }
}
component ListView inherits ScrollView { }
export component TestCase inherits Window {
    width: 164px;
    height: 164px;
    ListView {
        width: 100%;
        height: 100%;
        for entry in 666: VerticalLayout {
            HorizontalLayout {
                height: 40px;
                Text { text: entry; }
            }
        }
    }
}
"#,
    );
}

/// The `enabled` field of every lowered animation in `source`.
fn lowered_animation_enabled_fields(source: &str) -> Vec<llr::Expression> {
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(source.into(), None, None, &mut diagnostics);
    let config = CompilerConfiguration::new(OutputFormat::Llr);
    let (doc, diagnostics, loader) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let unit = llr::lower_to_item_tree::lower_to_item_tree(&doc, &loader.compiler_config);

    let mut enabled_fields = Vec::new();
    for sub_component in unit.sub_components.iter() {
        let from_bindings = sub_component
            .property_init
            .iter()
            .filter_map(|(_, binding)| binding.animation.as_ref())
            .map(|animation| match animation {
                llr::Animation::Static(e) | llr::Animation::Transition(e) => e,
            });
        for animation in from_bindings.chain(sub_component.animations.values()) {
            if let llr::Expression::Struct { values, .. } = animation {
                enabled_fields.push(values["enabled"].clone());
            }
        }
    }
    assert!(!enabled_fields.is_empty(), "the source declares an animation");
    enabled_fields
}

fn reads_the_motion_preference(expression: &llr::Expression) -> bool {
    let mut found = false;
    expression.visit_recursive(&mut |e| {
        found |= matches!(
            e,
            llr::Expression::BuiltinFunctionCall { function: BuiltinFunction::ReducedMotion, .. }
        );
    });
    found
}

const ANIMATED_PROPERTY: &str = r#"
export component TestCase inherits Window {
    in-out property <bool> wanted: true;
    in-out property <length> animated: wanted ? 10px : 20px;
    animate animated { duration: 100ms; enabled: wanted; }
}
"#;

#[test]
fn animation_enabled_also_checks_the_motion_preference() {
    for enabled in lowered_animation_enabled_fields(ANIMATED_PROPERTY) {
        let llr::Expression::BinaryExpression { lhs, rhs, op: '&' } = &enabled else {
            panic!("{enabled:?}");
        };
        assert_matches!(**lhs, llr::Expression::PropertyReference(_), "{enabled:?}");
        assert!(reads_the_motion_preference(rhs), "{enabled:?}");
    }
}

#[cfg(any(feature = "rust", feature = "cpp", feature = "renderer-software"))]
const UNUSED_ASSET_SOURCE: &str = r#"
component GeneralSlider {
    property <bool> enable: true;
    in property <image> icon-unused: @image-url("data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='2' height='2' id='unused'/>");
    in property <image> icon-used: @image-url("data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4' id='used'/>");

    Image {
        source: enable ? icon-used : icon-unused;
    }
}

export component InputEx inherits Window {
    GeneralSlider { }
}
"#;

#[cfg(feature = "rust")]
#[test]
fn unused_embedded_assets_are_not_generated_in_rust() {
    // Regression test for #10728: unused assets that survive object-tree passes
    // used to remain in the generated code after LLR optimization dropped their references.
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(UNUSED_ASSET_SOURCE.into(), None, None, &mut diagnostics);
    let mut config = CompilerConfiguration::new(OutputFormat::Rust);
    config.embed_resources = i_slint_compiler::EmbedResourcesKind::EmbedAllResources;
    let (doc, diagnostics, loader) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let mut output = Vec::new();
    generator::generate(OutputFormat::Rust, &mut output, None, &doc, &loader.compiler_config)
        .unwrap();
    let generated = String::from_utf8(output).unwrap();
    assert!(generated.contains("SLINT_EMBEDDED_RESOURCE_0"), "{generated}");
    assert!(!generated.contains("SLINT_EMBEDDED_RESOURCE_1"), "{generated}");
    assert!(generated.contains("id='used'"), "{generated}");
    assert!(!generated.contains("id='unused'"), "{generated}");
}

#[cfg(feature = "cpp")]
#[test]
fn unused_embedded_assets_are_not_generated_in_cpp() {
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(UNUSED_ASSET_SOURCE.into(), None, None, &mut diagnostics);
    let mut config = CompilerConfiguration::new(OutputFormat::Cpp(Default::default()));
    config.embed_resources = i_slint_compiler::EmbedResourcesKind::EmbedAllResources;
    let (doc, diagnostics, loader) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let mut output = Vec::new();
    generator::generate(
        OutputFormat::Cpp(Default::default()),
        &mut output,
        None,
        &doc,
        &loader.compiler_config,
    )
    .unwrap();
    let generated = String::from_utf8(output).unwrap();
    assert!(generated.contains("slint_embedded_resource_0"), "{generated}");
    assert!(!generated.contains("slint_embedded_resource_1"), "{generated}");
}

#[cfg(feature = "renderer-software")]
#[test]
fn unused_embedded_textures_are_omitted_from_pre_rendered_resources() {
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(UNUSED_ASSET_SOURCE.into(), None, None, &mut diagnostics);
    let mut config = CompilerConfiguration::new(OutputFormat::Interpreter);
    config.embed_resources = i_slint_compiler::EmbedResourcesKind::EmbedTextures;
    let (doc, diagnostics, loader) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let unit = llr::lower_to_item_tree::lower_to_item_tree(&doc, &loader.compiler_config);
    let pre_rendered = i_slint_compiler::embedded_resources::pre_rendered_resources(&unit);
    let textures: Vec<_> = pre_rendered
        .iter()
        .filter_map(|r| match r {
            Some(i_slint_common::pre_rendered::PreRenderedResource::Texture(t)) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(textures.len(), 1);
    assert_eq!(textures[0].original_size.width, 4);
    assert_eq!(textures[0].original_size.height, 4);
}

/// Inter supports Cyrillic, Greek, and Latin.
#[cfg(any(feature = "rust", feature = "cpp"))]
const INTER: &str = "../../common/sharedfontique/Inter-VariableFont.ttf";
#[cfg(feature = "cpp")]
const NOTO_SANS: &str = "../../../tests/screenshots/fonts/NotoSans-Regular.ttf";

/// Compiles a file that imports `fonts`, and returns the generated code with the compile
/// diagnostics.
#[cfg(any(feature = "rust", feature = "cpp"))]
fn generate_with_imported_fonts(
    format: OutputFormat,
    embed_resources: i_slint_compiler::EmbedResourcesKind,
    fonts: &[&str],
) -> (String, BuildDiagnostics) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/font-import.slint");
    let imports: String = fonts.iter().map(|font| format!("import \"{font}\";\n")).collect();
    let source = format!("{imports}export component Example inherits Window {{ }}\n");
    let mut diagnostics = BuildDiagnostics::default();
    let path = i_slint_compiler::source_path::SourcePath::File(path);
    let syntax_node = parse(source, Some(path), None, &mut diagnostics);
    let mut config = CompilerConfiguration::new(format.clone());
    config.embed_resources = embed_resources;
    let (doc, diagnostics, loader) =
        i_slint_compiler::poll_ready(compile_syntax_node(syntax_node, diagnostics, config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let mut output = Vec::new();
    generator::generate(format, &mut output, None, &doc, &loader.compiler_config).unwrap();
    (String::from_utf8(output).unwrap(), diagnostics)
}

#[cfg(feature = "rust")]
#[test]
fn embedded_fonts_are_registered_with_their_writing_systems() {
    // The generated code passes the writing systems that the compiler detected in the font file,
    // so that the application doesn't detect them at run time.
    let (generated, _) = generate_with_imported_fonts(
        OutputFormat::Rust,
        i_slint_compiler::EmbedResourcesKind::EmbedAllResources,
        &[INTER],
    );
    let registration = generated
        .lines()
        .find(|line| line.contains("register_font_from_memory"))
        .unwrap_or_else(|| panic!("{generated}"));
    let registration: String = registration.split_whitespace().collect();
    assert!(registration.contains(r#"&[&[*b"Cyrl",*b"Grek",*b"Latn"]]"#), "{registration}");
}

#[cfg(feature = "cpp")]
#[test]
fn fonts_loaded_at_run_time_are_registered_with_their_writing_systems() {
    // A font that the application loads from its path at run time is registered with the
    // writing systems detected when compiling, so the generated code depends on the font file.
    let (generated, diagnostics) = generate_with_imported_fonts(
        OutputFormat::Cpp(Default::default()),
        i_slint_compiler::EmbedResourcesKind::OnlyBuiltinResources,
        &[INTER],
    );
    assert!(generated.contains(r#"register_font_from_path("#), "{generated}");
    assert!(generated.contains(r#""Cyrl Grek Latn");"#), "{generated}");
    assert!(
        diagnostics
            .all_loaded_files
            .iter()
            .any(|path| path.to_string().ends_with("Inter-VariableFont.ttf")),
        "{:?}",
        diagnostics.all_loaded_files
    );
}

#[cfg(feature = "cpp")]
#[test]
fn fonts_are_registered_in_import_order() {
    // The registration order decides which font comes first among the fallbacks for a script,
    // so it follows the imports, whichever way their paths sort.
    for fonts in [[INTER, NOTO_SANS], [NOTO_SANS, INTER]] {
        let (generated, _) = generate_with_imported_fonts(
            OutputFormat::Cpp(Default::default()),
            i_slint_compiler::EmbedResourcesKind::OnlyBuiltinResources,
            &fonts,
        );
        let position = |font: &str| {
            let file = font.rsplit('/').next().unwrap();
            generated.find(&format!("{file}\"")).unwrap_or_else(|| panic!("{generated}"))
        };
        assert!(position(fonts[0]) < position(fonts[1]), "{fonts:?}");
    }
}
