// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Blending many pixels at once.
//!
//! The pixel types made of 8-bit channels blend each byte of the buffer alike,
//! `dst * (255 - alpha) / 255 + src`, 32 pixels at a time: with SIMD instructions where the CPU
//! has them, and elsewhere in the bytes of a `usize`.
//! `Rgb565Pixel` blends 16 pixels at a time where the CPU has SIMD instructions.
//! Translucent images blend into `PremultipliedRgbaColor` and `Argb8888Pixel` 8 pixels at a time,
//! into `Rgb565Pixel` 16 and into `Rgb8Pixel` 32 at a time, only where the CPU has SIMD
//! instructions.

use crate::target_pixel::{PremultipliedRgbaColor, RgbaTexel, TargetPixel, blend_opaque_per_pixel};
use fearless_simd::{Level, Simd, SimdBase, u8x16, u8x32, u16x16};
use i_slint_core::graphics::{Rgb8Pixel, Rgb565Pixel, Rgba8Pixel};

const GROUP: usize = 32;

#[inline(always)]
fn level() -> Level {
    #[cfg(all(test, feature = "std"))]
    if tests::FALLBACK.get() {
        return Level::fallback();
    }
    Level::try_detect().unwrap_or(Level::baseline())
}

/// Whether `simd_dispatch!` at `level()` runs SIMD instructions: not at the fallback level, and
/// not on x86 targets without SSE2.
#[inline(always)]
pub(crate) fn has_simd() -> bool {
    !cfg!(all(any(target_arch = "x86", target_arch = "x86_64"), not(target_feature = "sse2")))
        && !level().is_fallback()
}

/// `dispatch!`, except on x86 targets without SSE2, such as UEFI, where LLVM can't build its
/// SIMD arms.
macro_rules! simd_dispatch {
    ($level:expr, $simd:ident => $op:expr) => {{
        #[cfg(not(all(any(target_arch = "x86", target_arch = "x86_64"), not(target_feature = "sse2"))))]
        {
            fearless_simd::dispatch!($level, $simd => $op)
        }
        #[cfg(all(any(target_arch = "x86", target_arch = "x86_64"), not(target_feature = "sse2")))]
        {
            let _ = $level;
            let $simd = fearless_simd::Fallback::new();
            $op
        }
    }};
}

/// `t / 255`, rounded down, for `t` below 65535.
#[inline(always)]
fn div255<S: Simd>(t: u16x16<S>) -> u16x16<S> {
    (t + (t >> 8) + 1) >> 8
}

/// `bytes * factor / 255 + add` for each byte, rounded down and wrapping like `u8`.
#[inline(always)]
fn scale_add<S: Simd>(simd: S, bytes: &mut [u8; 32], factor: u8, add: &[u8; 32]) {
    if simd.level().is_fallback() {
        scale_add_words(bytes, factor, add)
    } else {
        scale_add_simd(simd, bytes, factor, add)
    }
}

#[inline(always)]
fn scale_add_simd<S: Simd>(simd: S, bytes: &mut [u8; 32], factor: u8, add: &[u8; 32]) {
    let x = u8x32::from_slice(simd, bytes);
    let (low, high) = simd.widening_mul_u8x32(x, simd.splat_u8x32(factor));
    let scaled = simd.narrow_u16x16(div255(low), div255(high));
    (scaled + u8x32::from_slice(simd, add)).store_slice(bytes);
}

/// Every other byte, in the low half of 16-bit lanes where the products fit: one multiply for
/// several bytes.
#[inline(always)]
fn scale_add_words(bytes: &mut [u8; 32], factor: u8, add: &[u8; 32]) {
    const LOW: usize = usize::MAX / 0xffff * 0xff;
    const ONES: usize = usize::MAX / 0xffff;
    const N: usize = core::mem::size_of::<usize>();
    let factor = factor as usize;
    let scale_add = |x: usize, add: usize| {
        let t = (x & LOW) * factor;
        (((t + ((t >> 8) & LOW) + ONES) >> 8) + (add & LOW)) & LOW
    };
    for (word, add) in bytes.as_chunks_mut::<N>().0.iter_mut().zip(add.as_chunks::<N>().0) {
        let (x, add) = (usize::from_ne_bytes(*word), usize::from_ne_bytes(*add));
        *word = (scale_add(x, add) | (scale_add(x >> 8, add >> 8) << 8)).to_ne_bytes();
    }
}

/// [`scale_add`] on the bytes of a group of pixels.
#[inline(always)]
fn scale_add_pixels<S: Simd, P: bytemuck::Pod>(
    simd: S,
    pixels: &mut [P; GROUP],
    factor: u8,
    add: &[P; GROUP],
) {
    let bytes = bytemuck::cast_slice_mut::<P, u8>(pixels).as_chunks_mut::<32>().0;
    let add = bytemuck::cast_slice::<P, u8>(add).as_chunks::<32>().0;
    for (bytes, add) in bytes.iter_mut().zip(add) {
        scale_add(simd, bytes, factor, add);
    }
}

/// [`TargetPixel::blend_slice`], `pixel` being `color` as a pixel, with its alpha if it has one.
#[inline(always)]
pub(crate) fn blend_slice<P: TargetPixel + bytemuck::Pod>(
    slice: &mut [P],
    color: PremultipliedRgbaColor,
    pixel: P,
) {
    if color.alpha == u8::MAX {
        return slice.fill(P::from_rgb(color.red, color.green, color.blue));
    }
    let (groups, rest) = slice.as_chunks_mut::<GROUP>();
    if !groups.is_empty() {
        simd_dispatch!(level(), simd => fill(simd, groups, 255 - color.alpha, &[pixel; GROUP]));
    }
    for pix in rest {
        pix.blend(color);
    }
}

#[inline(always)]
fn fill<S: Simd, P: bytemuck::Pod>(
    simd: S,
    groups: &mut [[P; GROUP]],
    factor: u8,
    add: &[P; GROUP],
) {
    for group in groups {
        scale_add_pixels(simd, group, factor, add);
    }
}

#[inline(always)]
pub(crate) fn blend_opaque<P: TargetPixel + bytemuck::Pod>(
    slice: &mut [P],
    src: &[Rgba8Pixel],
    alpha: u8,
) {
    let (groups, rest) = slice.as_chunks_mut::<GROUP>();
    let (src_groups, src_rest) = src.as_chunks::<GROUP>();
    if alpha == 0xff {
        for (group, src) in groups.iter_mut().zip(src_groups) {
            *group = src.map(|p| P::from_rgb(p.r, p.g, p.b));
        }
    } else if !groups.is_empty() {
        simd_dispatch!(level(), simd => fade(simd, groups, src_groups, alpha));
    }
    blend_opaque_per_pixel(rest, src_rest, alpha);
}

#[inline(always)]
fn fade<S: Simd, P: TargetPixel + bytemuck::Pod>(
    simd: S,
    groups: &mut [[P; GROUP]],
    src_groups: &[[Rgba8Pixel; GROUP]],
    alpha: u8,
) {
    for (group, src) in groups.iter_mut().zip(src_groups) {
        let mut colors = src.map(|p| P::from_rgb(p.r, p.g, p.b));
        scale_add_pixels(simd, &mut colors, alpha, &[P::zeroed(); GROUP]);
        scale_add_pixels(simd, group, 255 - alpha, &colors);
    }
}

/// [`TargetPixel::blend_rgba_slice`] for 4-byte pixels and texels of any alpha, `to_pixel`
/// converting a premultiplied color. `round_alpha` is whether the alpha of `P` blends like that of
/// `PremultipliedRgbaColor`: `dst + src - dst * src / 255`, which is `dst * (255 - src) / 255`
/// rounded up.
#[inline(always)]
pub(crate) fn blend_translucent<P: TargetPixel + bytemuck::Pod, T: RgbaTexel>(
    slice: &mut [P],
    src: &[T],
    alpha: u8,
    to_pixel: fn(PremultipliedRgbaColor) -> P,
    round_alpha: bool,
) {
    let level = level();
    let (groups, rest) =
        if level.is_fallback() { (&mut [][..], slice) } else { slice.as_chunks_mut::<8>() };
    let (src_groups, _) = src.as_chunks::<8>();
    let src_rest = &src[groups.len() * 8..];
    if !groups.is_empty() {
        // The texel byte that makes each byte of a pixel.
        let order = bytemuck::cast(to_pixel(PremultipliedRgbaColor {
            red: 0,
            green: 1,
            blue: 2,
            alpha: 3,
        }));
        simd_dispatch!(level, simd => translucent(simd, groups, src_groups, alpha, order, round_alpha));
    }
    for (pix, p) in rest.iter_mut().zip(src_rest) {
        p.blend_into(pix, alpha);
    }
}

#[inline(always)]
fn translucent<S: Simd, P: bytemuck::Pod, T: RgbaTexel>(
    simd: S,
    groups: &mut [[P; 8]],
    src_groups: &[[T; 8]],
    alpha: u8,
    order: [u8; 4],
    round_alpha: bool,
) {
    // Within each block of 16 bytes, the texel byte that makes each byte of a pixel, and the texel
    // alpha for each byte.
    let shuffle =
        |of: [u8; 4]| -> [u8; 32] { core::array::from_fn(|i| (i % 16 / 4 * 4) as u8 + of[i % 4]) };
    let to_pixel = u8x32::from_slice(simd, &shuffle(order));
    let to_alpha = u8x32::from_slice(simd, &shuffle([3; 4]));
    let is_alpha = |i: usize| order[i % 4] == 3;
    // Straight colors keep an opaque alpha, which the premultiplication turns into their own.
    let opaque: [u8; 32] =
        core::array::from_fn(|i| if is_alpha(i) && !T::PREMULTIPLIED { 0xff } else { 0 });
    let opaque = u8x32::from_slice(simd, &opaque);
    let bias: [u16; 16] =
        core::array::from_fn(|i| if round_alpha && is_alpha(i) { 254 } else { 0 });
    let bias = u16x16::from_slice(simd, &bias);
    for (pixels, src) in groups.iter_mut().zip(src_groups) {
        let pixels: &mut [u8; 32] = bytemuck::cast_mut(pixels);
        let texels = u8x32::from_slice(simd, bytemuck::cast_ref::<_, [u8; 32]>(src));
        let texel_alpha = simd.swizzle_dyn_within_blocks_u8x32(texels, to_alpha);
        let color = simd.swizzle_dyn_within_blocks_u8x32(texels, to_pixel) | opaque;
        let dst = u8x32::from_slice(simd, pixels);
        blend_bytes::<S, T>(simd, texel_alpha, color, dst, alpha, bias).store_slice(pixels);
    }
}

/// [`TargetPixel::blend_rgba_slice`] for `Rgb8Pixel` and texels of any alpha.
pub(crate) fn rgb8_blend_translucent<T: RgbaTexel>(slice: &mut [Rgb8Pixel], src: &[T], alpha: u8) {
    let level = level();
    let (groups, rest) =
        if level.is_fallback() { (&mut [][..], slice) } else { slice.as_chunks_mut::<GROUP>() };
    let (src_groups, _) = src.as_chunks::<GROUP>();
    let src_rest = &src[groups.len() * GROUP..];
    if !groups.is_empty() {
        simd_dispatch!(level, simd => rgb8_translucent(simd, groups, src_groups, alpha));
    }
    for (pix, p) in rest.iter_mut().zip(src_rest) {
        p.blend_into(pix, alpha);
    }
}

/// [`translucent`] for `Rgb8Pixel`: the 96 bytes of 32 pixels fill 6 blocks of 16 bytes, each
/// made of the bytes of two blocks of the texels.
#[inline(always)]
fn rgb8_translucent<S: Simd, T: RgbaTexel>(
    simd: S,
    groups: &mut [[Rgb8Pixel; GROUP]],
    src_groups: &[[T; GROUP]],
    alpha: u8,
) {
    // The first of the two texel blocks that each block of pixels takes its bytes from, and
    // within those, the texel byte that makes each byte of a pixel, and the texel alpha for each
    // byte.
    let first = |block: usize| block + block / 3;
    let shuffle = |block: usize, of: fn(usize) -> usize| {
        let indices: [u8; 16] =
            core::array::from_fn(|i| (of(block * 16 + i) - first(block) * 16) as u8);
        u8x16::from_slice(simd, &indices)
    };
    let to_pixel: [_; 6] = core::array::from_fn(|block| shuffle(block, |i| i / 3 * 4 + i % 3));
    let to_alpha: [_; 6] = core::array::from_fn(|block| shuffle(block, |i| i / 3 * 4 + 3));
    let bias = simd.splat_u16x16(0);
    for (pixels, src) in groups.iter_mut().zip(src_groups) {
        let texels = bytemuck::cast_ref::<_, [u8; GROUP * 4]>(src).as_chunks::<16>().0;
        let texels: [_; 8] = core::array::from_fn(|i| u8x16::from_slice(simd, &texels[i]));
        // Two blocks of pixel bytes, each picked by `to` from two blocks of texels.
        let pick = |block: usize, to: &[u8x16<S>; 6]| {
            let pick = |block: usize| {
                let first = first(block);
                simd.concat_swizzle_dyn_u8x16(texels[first], texels[first + 1], to[block])
            };
            simd.combine_u8x16(pick(block), pick(block + 1))
        };
        let pixels = bytemuck::cast_mut::<_, [u8; GROUP * 3]>(pixels).as_chunks_mut::<32>().0;
        for (half, pixels) in pixels.iter_mut().enumerate() {
            let (texel_alpha, color) = (pick(half * 2, &to_alpha), pick(half * 2, &to_pixel));
            let dst = u8x32::from_slice(simd, pixels);
            blend_bytes::<S, T>(simd, texel_alpha, color, dst, alpha, bias).store_slice(pixels);
        }
    }
}

/// `dst` blended with the texels whose alpha and color `texel_alpha` and `color` hold for each
/// byte, with [`blend_lanes`].
#[inline(always)]
fn blend_bytes<S: Simd, T: RgbaTexel>(
    simd: S,
    texel_alpha: u8x32<S>,
    mut color: u8x32<S>,
    dst: u8x32<S>,
    alpha: u8,
    bias: u16x16<S>,
) -> u8x32<S> {
    if T::PREMULTIPLIED {
        // Skipped by `blend_into`, whatever the color.
        let transparent = simd.simd_eq_u8x32(texel_alpha, simd.splat_u8x32(0));
        color = simd.select_u8x32(transparent, simd.splat_u8x32(0), color);
    }
    let (a, color, dst) =
        (simd.widen_u8x32(texel_alpha), simd.widen_u8x32(color), simd.widen_u8x32(dst));
    simd.narrow_u16x16(
        blend_lanes::<S, T>(a.0, color.0, dst.0, alpha, bias),
        blend_lanes::<S, T>(a.1, color.1, dst.1, alpha, bias),
    )
}

/// [`translucent`] with a byte per 16-bit lane: `(dst * (255 - a) + bias) / 255 + color`, `a` and
/// `color` being those of the texel at opacity `alpha`.
#[inline(always)]
fn blend_lanes<S: Simd, T: RgbaTexel>(
    texel_alpha: u16x16<S>,
    color: u16x16<S>,
    dst: u16x16<S>,
    alpha: u8,
    bias: u16x16<S>,
) -> u16x16<S> {
    let a = if alpha == 0xff { texel_alpha } else { div255(texel_alpha * alpha as u16) };
    let color = match (T::PREMULTIPLIED, alpha) {
        (true, 0xff) => color,
        (true, _) => div255(color * alpha as u16),
        (false, _) => div255(color * a),
    };
    div255(dst * (a ^ 0xff) + bias) + color
}

/// [`TargetPixel::blend_slice`] for `Rgb565Pixel`.
#[inline]
pub(crate) fn rgb565_blend_slice(slice: &mut [Rgb565Pixel], color: PremultipliedRgbaColor) {
    if color.alpha == u8::MAX {
        return slice.fill(Rgb565Pixel::from_rgb(color.red, color.green, color.blue));
    }
    let level = level();
    let (groups, rest) = rgb565_groups(level, slice);
    if !groups.is_empty() {
        simd_dispatch!(level, simd => rgb565_fill(simd, groups, color));
    }
    for pix in rest {
        pix.blend(color);
    }
}

/// [`blend_opaque`] for `Rgb565Pixel`.
pub(crate) fn rgb565_blend_opaque(slice: &mut [Rgb565Pixel], src: &[Rgba8Pixel], alpha: u8) {
    let level = level();
    let (groups, rest) =
        if alpha == 0xff { (&mut [][..], slice) } else { rgb565_groups(level, slice) };
    let (src_groups, _) = src.as_chunks::<16>();
    let src_rest = &src[groups.len() * 16..];
    if !groups.is_empty() {
        simd_dispatch!(level, simd => rgb565_fade(simd, groups, src_groups, alpha));
    }
    blend_opaque_per_pixel(rest, src_rest, alpha);
}

#[inline(always)]
fn rgb565_fill<S: Simd>(simd: S, groups: &mut [[Rgb565Pixel; 16]], color: PremultipliedRgbaColor) {
    let src = [
        simd.splat_u16x16((color.red >> 3) as u16),
        simd.splat_u16x16((color.green >> 2) as u16),
        simd.splat_u16x16((color.blue >> 3) as u16),
    ];
    let alpha = simd.splat_u16x16(color.alpha as u16);
    for pixels in groups {
        blend_rgb565(simd, pixels, alpha, src);
    }
}

#[inline(always)]
fn rgb565_fade<S: Simd>(
    simd: S,
    groups: &mut [[Rgb565Pixel; 16]],
    src_groups: &[[Rgba8Pixel; 16]],
    alpha: u8,
) {
    let alpha = simd.splat_u16x16(alpha as u16);
    for (pixels, src) in groups.iter_mut().zip(src_groups) {
        let src = [
            rgb565_channel(simd, src.map(|p| p.r), alpha, 5),
            rgb565_channel(simd, src.map(|p| p.g), alpha, 6),
            rgb565_channel(simd, src.map(|p| p.b), alpha, 5),
        ];
        blend_rgb565(simd, pixels, alpha, src);
    }
}

/// [`TargetPixel::blend_rgba_slice`] for `Rgb565Pixel` and pixels of any alpha.
pub(crate) fn rgb565_blend_translucent<T: RgbaTexel>(
    slice: &mut [Rgb565Pixel],
    src: &[T],
    alpha: u8,
) {
    let level = level();
    let (groups, rest) = rgb565_groups(level, slice);
    let (src_groups, _) = src.as_chunks::<16>();
    let src_rest = &src[groups.len() * 16..];
    if !groups.is_empty() {
        simd_dispatch!(level, simd => rgb565_translucent(simd, groups, src_groups, alpha));
    }
    for (pix, p) in rest.iter_mut().zip(src_rest) {
        p.blend_into(pix, alpha);
    }
}

#[inline(always)]
fn rgb565_translucent<S: Simd, T: RgbaTexel>(
    simd: S,
    groups: &mut [[Rgb565Pixel; 16]],
    src_groups: &[[T; 16]],
    alpha: u8,
) {
    let alpha = simd.splat_u16x16(alpha as u16);
    for (pixels, src) in groups.iter_mut().zip(src_groups) {
        let src: &[PremultipliedRgbaColor; 16] = bytemuck::cast_ref(src);
        // Skipped by `blend_into`, whatever the color.
        let src =
            src.map(|p| if T::PREMULTIPLIED && p.alpha == 0 { Default::default() } else { p });
        let a = div255(u16x16::from_slice(simd, &src.map(|p| p.alpha as u16)) * alpha);
        let scale = if T::PREMULTIPLIED { alpha } else { a };
        let src = [
            rgb565_channel(simd, src.map(|p| p.red), scale, 5),
            rgb565_channel(simd, src.map(|p| p.green), scale, 6),
            rgb565_channel(simd, src.map(|p| p.blue), scale, 5),
        ];
        blend_rgb565(simd, pixels, a, src);
    }
}

/// `c * alpha / 255`, reduced to `bits` bits.
#[inline(always)]
fn rgb565_channel<S: Simd>(simd: S, c: [u8; 16], alpha: u16x16<S>, bits: u32) -> u16x16<S> {
    div255(u16x16::from_slice(simd, &c.map(u16::from)) * alpha) >> (8 - bits)
}

/// The groups of 16 pixels to blend with SIMD instructions, and the rest.
#[inline(always)]
fn rgb565_groups(
    level: Level,
    slice: &mut [Rgb565Pixel],
) -> (&mut [[Rgb565Pixel; 16]], &mut [Rgb565Pixel]) {
    if level.is_fallback() { (&mut [], slice) } else { slice.as_chunks_mut() }
}

/// `Rgb565Pixel::blend` with a channel per 16-bit lane, `alpha` being the alpha of each pixel and
/// `src` the premultiplied red, green and blue, reduced to 5, 6 and 5 bits.
#[inline(always)]
fn blend_rgb565<S: Simd>(
    simd: S,
    pixels: &mut [Rgb565Pixel; 16],
    alpha: u16x16<S>,
    [r, g, b]: [u16x16<S>; 3],
) {
    let factor = (simd.splat_u16x16(255 + 4) - alpha) >> 3;
    let v = u16x16::from_slice(simd, bytemuck::cast_slice(pixels));
    #[inline(always)]
    fn channel<S: Simd>(x: u16x16<S>, mask: u16, factor: u16x16<S>, src: u16x16<S>) -> u16x16<S> {
        ((((x & mask) * factor) >> 5) + src) & mask
    }
    let out = (channel(v >> 11, 31, factor, r) << 11)
        | (channel(v >> 5, 63, factor, g) << 5)
        | channel(v, 31, factor, b);
    out.store_slice(bytemuck::cast_slice_mut(pixels));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Argb8888Pixel;
    use crate::target_pixel::{RgbaTexel, blend_rgba_slice_in_bulk};
    use alloc::vec::Vec;
    use i_slint_core::InternalToken;

    #[cfg(feature = "std")]
    std::thread_local! {
        /// Whether [`level`] is the fallback, as on targets without SIMD instructions.
        pub(super) static FALLBACK: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
    }

    fn random(len: usize, seed: &mut u32) -> Vec<u32> {
        (0..len)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 17;
                *seed ^= *seed << 5;
                *seed
            })
            .collect()
    }

    /// Compares the trait's `blend_rgba_slice` and `blend_rgba_texels`, and blending opaque chunks
    /// with `blend_opaque_per_pixel`, with blending pixel by pixel.
    fn rgba_matches_per_pixel<P: TargetPixel + PartialEq + core::fmt::Debug, S: RgbaTexel>(
        dst: &[P],
        src: &[S],
        alpha: u8,
    ) {
        let mut expected = dst.to_vec();
        expected.iter_mut().zip(src).for_each(|(pix, p)| p.blend_into(pix, alpha));
        let mut a = dst.to_vec();
        TargetPixel::blend_rgba_slice(&mut a, src, alpha, InternalToken);
        assert_eq!(a, expected, "alpha {alpha}");
        let mut a = dst.to_vec();
        let mut texels = src.iter().copied();
        TargetPixel::blend_rgba_texels(&mut a, || texels.next().unwrap(), alpha, InternalToken);
        assert_eq!(a, expected, "alpha {alpha}");
        // Without SIMD instructions, `PremultipliedRgbaColor` blends opaque chunks like this.
        let mut a = dst.to_vec();
        blend_rgba_slice_in_bulk(
            &mut a,
            src,
            alpha,
            |slice, src, alpha| blend_opaque_per_pixel(slice, src, alpha),
            |slice, src, alpha| {
                slice.iter_mut().zip(src).for_each(|(pix, p)| p.blend_into(pix, alpha))
            },
        );
        assert_eq!(a, expected, "alpha {alpha}");
    }

    /// Compares the trait's `blend_slice`, `blend_rgba_slice` and `blend_rgba_texels` with
    /// blending pixel by pixel, with SIMD instructions where the CPU has them and at the fallback
    /// level.
    fn matches_per_pixel<P: TargetPixel + PartialEq + core::fmt::Debug>(pixel: impl Fn(u32) -> P) {
        matches_per_pixel_at_level(&pixel);
        #[cfg(feature = "std")]
        {
            FALLBACK.set(true);
            matches_per_pixel_at_level(&pixel);
            FALLBACK.set(false);
        }
    }

    fn matches_per_pixel_at_level<P: TargetPixel + PartialEq + core::fmt::Debug>(
        pixel: impl Fn(u32) -> P,
    ) {
        let mut seed = 1;
        for len in [0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 50, 63, 64, 65, 129] {
            let dst: Vec<P> = random(len, &mut seed).into_iter().map(&pixel).collect();
            let src: Vec<Rgba8Pixel> = random(len, &mut seed)
                .iter()
                .map(|p| bytemuck::cast::<[u8; 4], Rgba8Pixel>(p.to_le_bytes()))
                .collect();
            for alpha in [0, 1, 0x7f, 0x80, 0xfe, 0xff] {
                let [r, g, b, _] = random(1, &mut seed)[0].to_le_bytes();
                let premultiply = |c: u8| (c as u16 * alpha as u16 / 255) as u8;
                // A random color, and the extremes: channels at 0 or at the alpha.
                for (red, green, blue) in [
                    (premultiply(r), premultiply(g), premultiply(b)),
                    (0, alpha, alpha),
                    (alpha, 0, alpha),
                    (alpha, alpha, 0),
                    (alpha, alpha, alpha),
                ] {
                    let color = PremultipliedRgbaColor { alpha, red, green, blue };
                    let (mut a, mut b) = (dst.clone(), dst.clone());
                    TargetPixel::blend_slice(&mut a, color);
                    b.iter_mut().for_each(|p| p.blend(color));
                    assert_eq!(a, b, "{color:?}");
                }

                // Opaque, transparent and mixed chunks: of any alpha, or only opaque and
                // transparent pixels.
                let alphas: [fn(u8) -> u8; 4] =
                    [|_| 0xff, |_| 0, |a| a, |a| if a & 1 == 0 { 0 } else { 0xff }];
                for src_alpha in alphas {
                    let src: Vec<_> =
                        src.iter().map(|p| Rgba8Pixel { a: src_alpha(p.a), ..*p }).collect();
                    rgba_matches_per_pixel(&dst, &src, alpha);
                    // Transparent pixels keep their color, which blending has to ignore.
                    let premultiplied: Vec<_> = src
                        .iter()
                        .map(|p| {
                            let pm = |c: u8| {
                                if p.a == 0 { c } else { (c as u16 * p.a as u16 / 255) as u8 }
                            };
                            PremultipliedRgbaColor {
                                red: pm(p.r),
                                green: pm(p.g),
                                blue: pm(p.b),
                                alpha: p.a,
                            }
                        })
                        .collect();
                    rgba_matches_per_pixel(&dst, &premultiplied, alpha);
                }
            }
        }
    }

    #[test]
    fn argb8888() {
        matches_per_pixel(Argb8888Pixel);
    }

    impl PartialEq for PremultipliedRgbaColor {
        fn eq(&self, other: &Self) -> bool {
            bytemuck::bytes_of(self) == bytemuck::bytes_of(other)
        }
    }

    #[test]
    fn premultiplied_rgba() {
        matches_per_pixel(bytemuck::cast::<u32, PremultipliedRgbaColor>);
    }

    #[test]
    fn rgb8() {
        matches_per_pixel(|v| {
            let [r, g, b, _] = v.to_le_bytes();
            Rgb8Pixel::new(r, g, b)
        });
    }

    #[test]
    fn rgb565() {
        matches_per_pixel(|v| Rgb565Pixel(v as u16));
    }

    #[test]
    fn scale_add_is_exact() {
        for x in 0..=255u8 {
            for f in 0..=255u8 {
                let expected = [((x as u16 * f as u16 / 255) as u8).wrapping_add(3); 32];
                let mut bytes = [x; 32];
                scale_add_words(&mut bytes, f, &[3; 32]);
                assert_eq!(bytes, expected, "{x} * {f}");
                let mut bytes = [x; 32];
                simd_dispatch!(level(), simd => scale_add_simd(simd, &mut bytes, f, &[3; 32]));
                assert_eq!(bytes, expected, "{x} * {f}");
            }
        }
    }
}
