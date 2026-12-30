// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Finds the optional features of the runtime library that the generated code relies on.

use crate::expression_types::ImageReference;
use crate::llr::{CompilationUnit, Expression};

/// An optional feature of the runtime library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuntimeFeature {
    /// Loading images that aren't pre-rendered by the compiler
    Images,
    /// Loading SVG images, in addition to [`Self::Images`]
    Svg,
    /// Loading images in other formats than PNG, JPEG, and SVG, in addition to [`Self::Images`]
    ImageFormats,
    /// The `Path` element
    Path,
    /// The Qt widgets
    NativeStyle,
    /// The `SystemTrayIcon` element
    SystemTray,
}

/// Returns the features that `unit` can't work without.
/// Each comes with a description of a use, to complete the sentence "The Slint code uses …".
pub fn required_runtime_features(
    unit: &CompilationUnit,
) -> std::collections::BTreeMap<RuntimeFeature, String> {
    let mut features = std::collections::BTreeMap::new();

    unit.for_each_expression(&mut |expr, _| {
        expr.borrow().visit_recursive(&mut |expr| {
            if let Expression::ImageReference { resource_ref, .. } = expr
                && let Some((image, format_feature)) = encoded_image(resource_ref, unit)
            {
                if let Some(feature) = format_feature {
                    features.entry(feature).or_insert_with(|| image.clone());
                }
                features.entry(RuntimeFeature::Images).or_insert(image);
            }
        })
    });

    let items = unit.sub_components.iter().flat_map(|sc| &sc.items);
    let builtin_globals = unit.globals.iter().filter(|g| g.is_builtin && g.must_generate());
    for name in items.map(|item| &item.ty.class_name).chain(builtin_globals.map(|g| &g.name)) {
        if name == "Path" {
            features.insert(RuntimeFeature::Path, "the 'Path' element".into());
        } else if name == "SystemTrayIcon" {
            features.insert(RuntimeFeature::SystemTray, "the 'SystemTrayIcon' element".into());
        } else if name.starts_with("Native") {
            features.insert(RuntimeFeature::NativeStyle, "the 'qt' style".into());
        }
    }

    features
}

/// Describes the image if the runtime has to decode it,
/// and returns the feature that its format needs in addition to [`RuntimeFeature::Images`].
fn encoded_image(
    image: &ImageReference,
    unit: &CompilationUnit,
) -> Option<(String, Option<RuntimeFeature>)> {
    let (path, extension) = match image {
        ImageReference::None | ImageReference::EmbeddedTexture { .. } => return None,
        // Only the browser loads images from a URL.
        ImageReference::Source { path, .. } if path.as_native_path().is_none() => return None,
        ImageReference::Source { path, .. } => (Some(path), path.extension().unwrap_or_default()),
        ImageReference::EmbeddedData { resource_id, extension, .. } => {
            (unit.embedded_file_resources[*resource_id].path.as_ref(), extension.as_str())
        }
        ImageReference::DataUri(_) => {
            unreachable!("data: URIs are embedded before code generation")
        }
    };
    let description = match path.and_then(|path| path.file_name()) {
        Some(name) => format!("the image '{name}'"),
        None => "the image in a data URI".into(),
    };
    let format_feature = match extension.to_ascii_lowercase().as_str() {
        "svg" | "svgz" => Some(RuntimeFeature::Svg),
        // The extensions that the `image` crate recognizes
        "avif" | "bmp" | "dds" | "exr" | "ff" | "gif" | "hdr" | "ico" | "pam" | "pbm" | "pgm"
        | "pnm" | "ppm" | "qoi" | "tga" | "tif" | "tiff" | "webp" => {
            Some(RuntimeFeature::ImageFormats)
        }
        _ => None,
    };
    Some((description, format_feature))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EmbedResourcesKind::{self, *};
    use RuntimeFeature::*;

    /// Only what remains in the generated code counts, so an unused component
    /// or an image that the compiler rasterized doesn't require a feature.
    #[test]
    fn required_features() {
        let usages = |source: &str, embed_resources: EmbedResourcesKind| {
            let mut config =
                crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
            config.embed_resources = embed_resources;
            required_runtime_features(&crate::llr::lower_test_source_with_config(source, config))
        };
        let required = |source: &str, embed_resources| {
            usages(source, embed_resources).into_keys().collect::<Vec<_>>()
        };
        let image = |url: &str| {
            format!(
                "export component A inherits Window {{ Image {{ source: @image-url(\"{url}\"); }} }}"
            )
        };

        let svg = image(
            "data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'></svg>",
        );
        let svg_usages = usages(&svg, EmbedAllResources);
        assert_eq!(svg_usages.keys().copied().collect::<Vec<_>>(), [Images, Svg]);
        assert_eq!(svg_usages[&Svg], "the image in a data URI");
        #[cfg(feature = "renderer-software")]
        assert_eq!(required(&svg, EmbedTextures), []);

        assert_eq!(required(&image("https://example.com/a.svg"), Nothing), []);
        assert_eq!(required(&image("data:image/png;base64,AAAA"), EmbedAllResources), [Images]);
        assert_eq!(
            required(&image("data:image/webp;base64,AAAA"), EmbedAllResources),
            [Images, ImageFormats]
        );

        let check_box = usages(
            r#"import { CheckBox } from "std-widgets.slint";
            export component A inherits Window { CheckBox { } }"#,
            OnlyBuiltinResources,
        );
        assert_eq!(check_box[&Svg], "the image '_check-mark.svg'");

        assert_eq!(
            required(
                "export component A inherits Window { if true: Path { commands: \"M 0 0\"; } }",
                Nothing
            ),
            [Path]
        );
        assert_eq!(
            required(
                "component Unused { Path { } } export component A inherits Window { }",
                Nothing
            ),
            []
        );
        assert_eq!(
            required("export component A inherits SystemTrayIcon { }", Nothing),
            [SystemTray]
        );
    }
}
