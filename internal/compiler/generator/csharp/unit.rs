// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use crate::CompilerConfiguration;
use crate::EmbedResourcesKind;
use crate::diagnostics::BuildDiagnostics;
use crate::source_path::SourcePath;
use base64::Engine;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Compiles the root file at `path` like the interpreter does, for [`super::bundle::from_bytes()`],
/// with the images it shows as `data:` URLs and the fonts it imports, so that it runs on another machine.
/// Returns no bytes if the compilation fails.
pub async fn compile(
    path: &SourcePath,
    source_code: String,
    mut config: CompilerConfiguration,
) -> (BuildDiagnostics, Option<Vec<u8>>) {
    if std::env::var_os("SLINT_INLINING").is_none() {
        config.inline_all_elements = false;
    }
    config.embed_resources = EmbedResourcesKind::Nothing;
    // An image that stays a file URL would point at the build machine, so a missing one fails the unit.
    let unreadable = Rc::new(RefCell::new(BTreeMap::new()));
    config.resource_url_mapper = Some(Rc::new({
        let unreadable = unreadable.clone();
        move |url| {
            let file = (url.scheme() == "file").then(|| url.to_file_path().ok()).flatten();
            let mapped = file.and_then(|path| match data_url(&path) {
                Ok(url) => Some(url),
                Err(e) => {
                    unreadable.borrow_mut().insert(path, e.to_string());
                    None
                }
            });
            Box::pin(async move { mapped })
        }
    }));
    let (mut diagnostics, loader, _) =
        crate::load_root_file(path, source_code, Default::default(), config, false).await;
    for (image, error) in unreadable.borrow().iter() {
        diagnostics.push_error_with_span(
            format!("Cannot load the image {}: {error}", image.display()),
            Default::default(),
        );
    }
    let Some(document) = loader.get_document(path).filter(|_| !diagnostics.has_errors()) else {
        return (diagnostics, None);
    };
    let unit =
        crate::llr::lower_to_item_tree::lower_to_item_tree(document, &loader.compiler_config);
    let resources = crate::embedded_resources::pre_rendered_resources(document);

    let mut fonts = BTreeMap::new();
    for doc in loader.all_documents() {
        for (font, token) in &doc.custom_fonts {
            // The interpreter has the fonts of the styles built in.
            let Some(native) = font.as_native_path() else { continue };
            match std::fs::read(native) {
                Ok(data) => {
                    fonts.insert(font.to_string(), data);
                }
                Err(e) => diagnostics.push_error(format!("Cannot load the font: {e}"), token),
            }
        }
    }
    if diagnostics.has_errors() {
        return (diagnostics, None);
    }
    match super::bundle::to_bytes(&unit, &resources, fonts.into_iter().collect()) {
        Ok(bytes) => (diagnostics, Some(bytes)),
        Err(e) => {
            diagnostics
                .push_error_with_span(format!("Cannot write the unit: {e}"), Default::default());
            (diagnostics, None)
        }
    }
}

fn data_url(path: &std::path::Path) -> std::io::Result<url::Url> {
    let data = std::fs::read(path)?;
    let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    let subtype = match extension.as_deref() {
        Some("jpg") => "jpeg",
        Some("svg" | "svgz") => "svg+xml",
        Some(other) => other,
        // The runtime guesses raster formats from their content, but not SVG.
        None if data.starts_with(&[0x1f, 0x8b]) || data.trim_ascii_start().starts_with(b"<") => {
            "svg+xml"
        }
        None => "octet-stream",
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(&data);
    url::Url::parse(&format!("data:image/{subtype};base64,{encoded}"))
        .map_err(std::io::Error::other)
}

#[test]
fn data_url_without_extension() {
    let dir = std::env::temp_dir().join(format!("slint-unit-data-url-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mime = |name: &str, data: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        let url = data_url(&path).unwrap();
        url.path().split(';').next().unwrap().to_string()
    };
    assert_eq!(mime("logo.JPG", b"x"), "image/jpeg");
    assert_eq!(mime("icon", b"  <svg/>"), "image/svg+xml");
    assert_eq!(mime("packed", &[0x1f, 0x8b, 0]), "image/svg+xml");
    assert_eq!(mime("photo", b"\x89PNG"), "image/octet-stream");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_missing_image_fails_the_unit() {
    let dir = std::env::temp_dir().join(format!("slint-unit-missing-image-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("app.slint");
    let source = r#"import { CheckBox } from "std-widgets.slint";
        export component App inherits Window { VerticalLayout { CheckBox { checked: true; } Image { source: @image-url("logo.png"); } } }"#;
    std::fs::write(&path, source).unwrap();
    let mut config = CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    config.style = Some("fluent".into());
    let (diagnostics, bytes) =
        crate::poll_ready(compile(&SourcePath::new(&path), source.into(), config));
    assert!(bytes.is_none());
    let errors = diagnostics.to_string_vec().join("\n");
    assert!(errors.contains(&dir.join("logo.png").display().to_string()), "{errors}");

    std::fs::write(dir.join("logo.png"), b"\x89PNG").unwrap();
    let mut config = CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    config.style = Some("fluent".into());
    let (diagnostics, bytes) =
        crate::poll_ready(compile(&SourcePath::new(&path), source.into(), config));
    assert!(bytes.is_some(), "{}", diagnostics.to_string_vec().join("\n"));
    std::fs::remove_dir_all(&dir).unwrap();
}
