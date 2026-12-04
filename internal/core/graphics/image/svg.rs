// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use super::{SharedImageBuffer, SharedPixelBuffer};
use crate::lengths::PhysicalPx;
use resvg::{tiny_skia, usvg};

/// A parsed SVG document.
pub struct ParsedSVG {
    svg_tree: usvg::Tree,
    weight_in_bytes: usize,
}

impl core::fmt::Debug for ParsedSVG {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("ParsedSVG").finish()
    }
}

impl ParsedSVG {
    fn new(svg_tree: usvg::Tree, source_size: usize) -> Self {
        // The parsed tree typically costs a few times the source size, and outlining
        // a short `<text>` element expands it far more; charge a generous multiple of
        // the source size, plus a constant for the fixed cost of even a tiny tree,
        // so that the cache stays bounded without measuring the tree.
        let weight_in_bytes = source_size.saturating_mul(16).saturating_add(8192);
        Self { svg_tree, weight_in_bytes }
    }

    /// Returns the size of the document in pixels.
    pub fn size(&self) -> crate::graphics::IntSize {
        tree_size(&self.svg_tree)
    }

    /// Approximate number of bytes the parsed tree keeps alive, for cache accounting.
    pub fn weight_in_bytes(&self) -> usize {
        self.weight_in_bytes
    }

    /// Like [`Self::render`], with no buffer for an empty image, and the other errors logged.
    pub fn render_to_buffer(
        &self,
        size: Option<euclid::Size2D<u32, PhysicalPx>>,
    ) -> Option<SharedImageBuffer> {
        match self.render(size) {
            Ok(buffer) => Some(buffer),
            // A 0x0 image is just empty.
            Err(usvg::Error::InvalidSize) => None,
            Err(err) => {
                std::eprintln!("Error rendering SVG: {err}");
                None
            }
        }
    }

    /// Renders the SVG with the specified size, if no size is specified, get the size from the image
    #[allow(clippy::unnecessary_cast)] // Coord
    pub fn render(
        &self,
        size: Option<euclid::Size2D<u32, PhysicalPx>>,
    ) -> Result<SharedImageBuffer, usvg::Error> {
        let tree = &self.svg_tree;

        let (target_size, transform) = match size {
            Some(size) => {
                let source_size = tree.size().to_int_size();
                let target_size = super::aspect_preserving_render_size(
                    [source_size.width(), source_size.height()].into(),
                    size,
                );
                let target_size =
                    tiny_skia::IntSize::from_wh(target_size.width, target_size.height)
                        .ok_or(usvg::Error::InvalidSize)?;
                let target_size_f = target_size.to_size();

                let transform = tiny_skia::Transform::from_scale(
                    target_size_f.width() as f32 / tree.size().width() as f32,
                    target_size_f.height() as f32 / tree.size().height() as f32,
                );
                (target_size, transform)
            }
            None => (tree.size().to_int_size(), tiny_skia::Transform::default()),
        };

        let mut buffer = SharedPixelBuffer::new(target_size.width(), target_size.height());
        let mut skia_buffer = tiny_skia::PixmapMut::from_bytes(
            buffer.make_mut_bytes(),
            target_size.width(),
            target_size.height(),
        )
        .ok_or(usvg::Error::InvalidSize)?;

        resvg::render(tree, transform, &mut skia_buffer);
        Ok(SharedImageBuffer::RGBA8Premultiplied(buffer))
    }
}

/// Resolves SVG `<text>` fonts through the shared [`sharedfontique::svg`] bridge
/// against the running `SlintContext`'s collection, so SVG text uses the same fonts
/// as the rest of the UI.
/// Without a context the text stays unresolved, which never happens for a displayable
/// image since the platform is up by then.
///
/// Gated on `shared-parley`: without Slint's text engine there is no text layout, so
/// SVG text resolution would be moot.
#[cfg(feature = "shared-parley")]
fn svg_options() -> usvg::Options<'static> {
    use i_slint_common::sharedfontique::{self, fontique};

    fn find_font(
        families: &[fontique::QueryFamily],
        attributes: fontique::Attributes,
        require_char: Option<char>,
    ) -> Option<fontique::QueryFont> {
        crate::context::GLOBAL_CONTEXT.with(|p| {
            let ctx = p.get()?;
            let mut font_context = ctx.font_context().try_borrow_mut().ok()?;
            let parley::FontContext { collection, source_cache } = &mut font_context.inner;
            sharedfontique::svg::query_font(
                collection,
                source_cache,
                families,
                attributes,
                require_char,
            )
        })
    }

    sharedfontique::svg::options(find_font)
}

#[cfg(not(feature = "shared-parley"))]
fn svg_options() -> usvg::Options<'static> {
    usvg::Options::default()
}

pub fn load_from_data(slice: &[u8]) -> Result<ParsedSVG, usvg::Error> {
    usvg::Tree::from_data(slice, &svg_options()).map(|svg| ParsedSVG::new(svg, slice.len()))
}

fn tree_size(tree: &usvg::Tree) -> crate::graphics::IntSize {
    let size = tree.size().to_int_size();
    [size.width(), size.height()].into()
}

/// Returns the size in pixels of the SVG document `data`.
/// It converts only the root element where that element alone tells the size.
pub(super) fn size_from_data(data: &[u8]) -> Result<crate::graphics::IntSize, usvg::Error> {
    match sized_root_element(data) {
        Some(root) => {
            usvg::Tree::from_str(&root, &usvg::Options::default()).map(|tree| tree_size(&tree))
        }
        None => load_from_data(data).map(|svg| svg.size()),
    }
}

/// Returns a document of the root element of the SVG document `data`, without its content,
/// if usvg gives that document the size of `data`.
///
/// usvg's `resolve_svg_size` reads the size from the root's `width`, `height`, and `viewBox`.
/// It measures the content instead if a length is missing or a percentage without a
/// `viewBox`, and an `em` or `ex` length depends on the font size, which a style sheet can set.
fn sized_root_element(data: &[u8]) -> Option<alloc::string::String> {
    let decompressed;
    let data = if data.starts_with(&[0x1f, 0x8b]) {
        decompressed = usvg::decompress_svgz(data).ok()?;
        &decompressed
    } else {
        data
    };
    let options = usvg::roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let document =
        usvg::roxmltree::Document::parse_with_options(core::str::from_utf8(data).ok()?, options)
            .ok()?;
    let root = document.root_element();
    if !root.has_tag_name(("http://www.w3.org/2000/svg", "svg")) {
        return None;
    }
    let attributes = ["width", "height", "viewBox"].map(|name| (name, root.attribute(name)));
    let [(_, width), (_, height), (_, view_box)] = attributes;
    let font_relative = |length: &str| {
        let length = length.trim_end();
        length.ends_with("em") || length.ends_with("ex")
    };
    if [width, height].into_iter().flatten().any(font_relative) {
        return None;
    }
    let fixed = |length: Option<&str>| length.is_some_and(is_fixed_length);
    if !view_box.is_some_and(is_view_box) && !(fixed(width) && fixed(height)) {
        return None;
    }
    let mut root = alloc::string::String::from(r#"<svg xmlns="http://www.w3.org/2000/svg""#);
    for (name, value) in attributes {
        if let Some(value) = value {
            let value = value.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
            root.push_str(&alloc::format!(r#" {name}="{value}""#));
        }
    }
    root.push_str("/>");
    Some(root)
}

/// Returns true if `number` is decimal digits with an optional fraction.
fn is_decimal(number: &str) -> bool {
    number.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.')
        && number.parse::<f32>().is_ok()
}

/// Returns true if `length` is a number of user units, or of a unit that's a fixed number of
/// them. It accepts less than usvg does.
fn is_fixed_length(length: &str) -> bool {
    let number = ["px", "pt", "pc", "mm", "cm", "in"]
        .iter()
        .find_map(|unit| length.strip_suffix(unit))
        .unwrap_or(length);
    is_decimal(number)
}

/// Returns true if `view_box` is four numbers with a positive width and height.
/// It accepts less than usvg does.
fn is_view_box(view_box: &str) -> bool {
    let mut numbers = alloc::vec::Vec::new();
    for group in view_box.split(',') {
        let count = numbers.len();
        numbers.extend(group.split_ascii_whitespace());
        if numbers.len() == count {
            return false;
        }
    }
    let [x, y, width, height] = numbers[..] else { return false };
    let positive =
        |number: &str| is_decimal(number) && number.parse::<f32>().is_ok_and(|number| number > 0.);
    [x, y].iter().all(|number| is_decimal(number.strip_prefix('-').unwrap_or(number)))
        && positive(width)
        && positive(height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(root_attributes: &str, content: &str) -> alloc::string::String {
        alloc::format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" {root_attributes}>{content}</svg>"#
        )
    }

    const RECT: &str = r#"<rect width="30" height="20"/>"#;

    #[test]
    // memchr's manually aligned SIMD loads are a false positive under -Zmiri-symbolic-alignment-check
    #[cfg_attr(miri, ignore)]
    fn size_from_root_element() {
        for (root_attributes, size) in [
            (r#"width="320" height="200""#, [320, 200]),
            (r#"width="1in" height="72pt""#, [96, 96]),
            (r#"viewBox="0 0 24 12""#, [24, 12]),
            (r#"viewBox="0,0,24,12" width="48""#, [48, 24]),
            (r#"viewBox="-5 -5 10 10" width="50%" height="100%""#, [5, 10]),
        ] {
            let data = svg(root_attributes, RECT);
            assert!(sized_root_element(data.as_bytes()).is_some(), "{root_attributes}");
            assert_eq!(size_from_data(data.as_bytes()).unwrap(), size.into(), "{root_attributes}");
            let parsed = load_from_data(data.as_bytes()).unwrap();
            assert_eq!(parsed.size(), size.into(), "{root_attributes}");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn size_from_content() {
        for root_attributes in [
            "",
            r#"width="100""#,
            r#"width="50%" height="40""#,
            r#"viewBox="0 0 0 10""#,
            r#"viewBox="0 0 24 12" width="2em""#,
            r#"width="1e2" height="40""#,
        ] {
            let data = svg(root_attributes, RECT);
            assert!(sized_root_element(data.as_bytes()).is_none(), "{root_attributes}");
            assert_eq!(
                size_from_data(data.as_bytes()).unwrap(),
                load_from_data(data.as_bytes()).unwrap().size(),
                "{root_attributes}"
            );
        }
        // Without a size on the root, the content gives it.
        assert_eq!(size_from_data(svg("", RECT).as_bytes()).unwrap(), [30, 20].into());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn size_of_invalid_documents() {
        assert!(size_from_data(b"AaBbCcDd").is_err());
        assert!(size_from_data(br#"<html xmlns="http://www.w3.org/1999/xhtml"/>"#).is_err());
        assert!(size_from_data(svg(r#"width="0" height="10""#, "").as_bytes()).is_err());
    }

    /// The size read from the root element is the size of the parsed document,
    /// for the SVG files of the repository.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn size_from_root_element_matches_parsed_size() {
        fn visit(dir: &std::path::Path, from_root: &mut usize) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    let name = path.file_name().unwrap();
                    if name != "target" && name != "node_modules" {
                        visit(&path, from_root);
                    }
                } else if path.extension().is_some_and(|extension| extension == "svg") {
                    let data = std::fs::read(&path).unwrap();
                    *from_root += usize::from(sized_root_element(&data).is_some());
                    assert_eq!(
                        size_from_data(&data).ok(),
                        load_from_data(&data).ok().map(|svg| svg.size()),
                        "{}",
                        path.display()
                    );
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut from_root = 0;
        for dir in ["internal/compiler/widgets", "demos", "examples", "ui-libraries"] {
            visit(&root.join(dir), &mut from_root);
        }
        assert!(from_root > 100, "only {from_root} sizes were read from the root element");
    }
}
