// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Glyphs of fonts that only have embedded bitmaps, such as Terminus in OTB format.

use super::*;

/// Fills the glyphs with `brush` if `font` only has embedded bitmaps, and returns whether it did.
/// Use it in a renderer whose glyph rasterizer only draws outlines and color bitmaps.
pub fn fill_bitmap_only_glyphs<R: GlyphRenderer>(
    item_renderer: &mut R,
    font: &parley::FontData,
    font_size: PhysicalLength,
    brush: &R::PlatformBrush,
    y_offset: PhysicalLength,
    glyphs_it: &mut dyn Iterator<Item = parley::layout::Glyph>,
) -> bool {
    let Some(font_ref) = swash::FontRef::from_index(font.data.as_ref(), font.index as usize) else {
        return false;
    };
    let has_table = |tag| font_ref.table(swash::tag_from_bytes(tag)).is_some_and(|t| !t.is_empty());
    if [b"glyf", b"CFF ", b"CFF2"].into_iter().any(has_table) || !has_table(b"EBLC") {
        return false;
    }
    let Some(context) = crate::context::SlintContext::current() else { return false };
    let mut scale_context = context.swash_scale_context().borrow_mut();
    let mut scaler = scale_context.builder(font_ref).size(font_size.get()).build();
    let mut render = swash::scale::Render::new(&[swash::scale::Source::Bitmap(
        swash::scale::StrikeWith::BestFit,
    )]);
    render.format(swash::zeno::Format::Alpha);

    for glyph in glyphs_it {
        let Some(image) = render.render(&mut scaler, glyph.id as u16) else { continue };
        let placement = image.placement;
        let left = item_renderer.snap_selection_x(glyph.x + placement.left as f32);
        let top = item_renderer.snap_y(glyph.y + y_offset.get()) - placement.top as f32;
        let width = placement.width as usize;
        if width == 0 || image.content != swash::scale::image::Content::Mask {
            continue;
        }
        // A brush has no per-pixel alpha, so a pixel is either covered or not.
        let covered = |alpha: &u8| *alpha >= 128;
        for (row, coverage) in image.data.chunks_exact(width).enumerate() {
            let mut x = 0;
            while x < width {
                if !covered(&coverage[x]) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < width && covered(&coverage[x]) {
                    x += 1;
                }
                let rect = PhysicalRect::new(
                    PhysicalPoint::new(left + start as f32, top + row as f32),
                    PhysicalSize::new((x - start) as f32, 1.),
                );
                item_renderer.fill_rectangle(rect, brush.clone(), PhysicalLength::zero(), None);
            }
        }
    }
    true
}
