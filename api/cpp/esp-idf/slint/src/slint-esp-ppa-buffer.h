// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore LOGW Wmissing undrawn
#pragma once

#include <algorithm>
#include <climits>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <span>
#include <type_traits>
#include <utility>
#include "slint-platform.h"
#include "driver/ppa.h"
#include "esp_cache.h"
#include "esp_log.h"
#include "esp_memory_utils.h"

namespace {

// The PPA clients that buffers draw with. A client serves one thread at a time.
struct PpaClients
{
    ppa_client_handle_t fill = nullptr;
    ppa_client_handle_t blend = nullptr;

    // Returns null, and logs why, when the PPA can't register its clients.
    static std::shared_ptr<PpaClients> create()
    {
        ppa_client_config_t fill_config = {}, blend_config = {};
        fill_config.oper_type = PPA_OPERATION_FILL;
        blend_config.oper_type = PPA_OPERATION_BLEND;
        auto clients = std::make_shared<PpaClients>();
        if (ppa_register_client(&fill_config, &clients->fill) != ESP_OK
            || ppa_register_client(&blend_config, &clients->blend) != ESP_OK) {
            ESP_LOGW("slint_platform", "The PPA can't register its clients");
            return nullptr;
        }
        return clients;
    }

    ~PpaClients()
    {
        if (fill) {
            ppa_unregister_client(fill);
        }
        if (blend) {
            ppa_unregister_client(blend);
        }
    }
};

// A buffer that hands opaque solid fills, and blends of unscaled, unrotated embedded images,
// to the Pixel-Processing Accelerator.
// Images with transparency only reach it as Bgra, which the compiler embeds with
// SLINT_BGRA_TEXTURES=1, since the PPA's channel swap moves alpha too.
// The software renderer draws everything it declines.
// Into a buffer of Bgra8Pixel, which holds a layer, the PPA only fills: nothing here has
// checked the alpha that its blend leaves in such a buffer.
template<typename PixelType>
class PpaBuffer : public slint::platform::SoftwareRenderer::TargetPixelBuffer<PixelType>
{
public:
    using Pixel = PixelType;
    using PreparedPixel = slint::Bgra8Pixel;
    using PhysicalRegion = slint::platform::SoftwareRenderer::PhysicalRegion;
    using DrawRectangleArgs = slint::platform::SoftwareRenderer::DrawRectangleArgs;
    using DrawTextureArgs = slint::platform::SoftwareRenderer::DrawTextureArgs;

    static constexpr bool is_layer = std::is_same_v<Pixel, slint::Bgra8Pixel>;
    static constexpr ppa_fill_color_mode_t fill_color_mode =
            is_layer ? PPA_FILL_COLOR_MODE_ARGB8888 : PPA_FILL_COLOR_MODE_RGB565;
    static constexpr ppa_blend_color_mode_t blend_color_mode =
            is_layer ? PPA_BLEND_COLOR_MODE_ARGB8888 : PPA_BLEND_COLOR_MODE_RGB565;

    // A buffer over `pixels`, each line `stride` pixels wide, that draws with `clients`.
    PpaBuffer(std::shared_ptr<PpaClients> clients, std::span<Pixel> pixels, std::size_t stride)
        : pixels(pixels), stride(stride), clients(std::move(clients))
    {
    }

    // Returns nothing, and logs why, when the PPA can't register its clients or can't draw into
    // one of the frame buffers.
    // The PPA driver rejects a buffer whose address or size isn't aligned to the cache line,
    // so this fills the first pixel of each frame buffer black to find out.
    static std::optional<PpaBuffer> create(std::span<const std::span<Pixel>> frame_buffers,
                                           std::size_t stride)
    {
        auto clients = PpaClients::create();
        if (!clients) {
            return std::nullopt;
        }
        PpaBuffer buffer(clients, {}, 0);
        for (auto frame_buffer : frame_buffers) {
            if (!(esp_ptr_dma_capable(frame_buffer.data())
                  || esp_ptr_dma_ext_capable(frame_buffer.data()))) {
                ESP_LOGW(log_tag, "The DMA can't reach the frame buffers, so the PPA can't draw");
                return std::nullopt;
            }
            buffer.set_target(frame_buffer, stride);
            ppa_fill_oper_config_t config = {};
            buffer.set_output(config.out, 0, 0, 1);
            config.out.fill_cm = fill_color_mode;
            config.fill_block_w = 1;
            config.fill_block_h = 1;
            config.fill_argb_color.val = 0xff000000;
            config.mode = PPA_TRANS_MODE_BLOCKING;
            if (ppa_do_fill(buffer.clients->fill, &config) != ESP_OK) {
                ESP_LOGW(log_tag, "The PPA rejects the frame buffers, so it can't draw");
                return std::nullopt;
            }
        }
        return buffer;
    }

    void set_target(std::span<Pixel> target, std::size_t target_stride)
    {
        pixels = target;
        stride = target_stride;
    }

    // A whole line, padding included: the renderer takes the stride from the length of line 0.
    std::span<Pixel> line_slice(std::size_t line) override
    {
        return pixels.subspan(line * stride, stride);
    }

    std::size_t num_lines() override { return pixels.size() / stride; }

    bool fill_background(const slint::Brush &brush, const PhysicalRegion &clip) override
    {
        return is_opaque_color(brush)
                && fill_clipped(INT_MIN, INT_MIN, INT_MAX, INT_MAX, brush.color(), clip);
    }

    bool draw_rectangle(const DrawRectangleArgs &args, const PhysicalRegion &clip) override
    {
        const bool square = args.top_left_radius == 0 && args.top_right_radius == 0
                && args.bottom_right_radius == 0 && args.bottom_left_radius == 0;
        const bool borderless = args.border_width == 0
                || (is_solid(args.border) && args.border.color().alpha() == 0);
        if (!square || !borderless || args.alpha != 255 || !is_opaque_color(args.background)) {
            return false;
        }
        // Rounded the same way as the software renderer's own rectangles.
        return fill_clipped(std::lround(args.x), std::lround(args.y),
                            std::lround(args.x + args.width), std::lround(args.y + args.height),
                            args.background.color(), clip);
    }

    bool draw_texture(const DrawTextureArgs &texture, const PhysicalRegion &clip) override
    {
        if (is_layer) {
            return false;
        }
        using Format = slint::cbindgen_private::TexturePixelFormat;
        ppa_blend_color_mode_t color_mode;
        std::size_t bytes_per_pixel;
        switch (texture.pixel_format) {
        case Format::Bgra:
            color_mode = PPA_BLEND_COLOR_MODE_ARGB8888;
            bytes_per_pixel = 4;
            break;
        case Format::Rgb:
            color_mode = PPA_BLEND_COLOR_MODE_RGB888;
            bytes_per_pixel = 3;
            break;
        default:
            return false;
        }
        // The DMA reads images in flash only when CONFIG_SPIRAM_XIP_FROM_PSRAM copies them to
        // PSRAM.
        if (texture.colorize.alpha() != 0 || texture.rotation != 0 || texture.has_tiling
            || texture.dst_width != texture.width || texture.dst_height != texture.height
            || !(esp_ptr_dma_capable(texture.image_data)
                 || esp_ptr_dma_ext_capable(texture.image_data))) {
            return false;
        }
        const unsigned alpha = texture.alpha;
        // The blocks are set for each clip rectangle below, the rest stays zero.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wmissing-field-initializers"
        ppa_blend_oper_config_t config = {
            .in_bg = { .buffer = pixels.data(),
                       .pic_w = uint32_t(stride),
                       .pic_h = uint32_t(num_lines()),
                       .blend_cm = blend_color_mode },
            .in_fg = { .buffer = texture.image_data,
                       .pic_w = uint32_t(texture.byte_stride / bytes_per_pixel),
                       .pic_h = texture.height,
                       .blend_cm = color_mode },
            .out = { .blend_cm = blend_color_mode },
            // The PPA reads RGB888 blue first.
            .fg_rgb_swap = texture.pixel_format == Format::Rgb,
            .fg_alpha_update_mode = alpha != 255 ? PPA_ALPHA_SCALE : PPA_ALPHA_NO_CHANGE,
            .fg_alpha_scale_ratio = alpha / 256.f,
            .fg_fix_rgb_val = { .val = rgb888(texture.colorize) },
            .mode = PPA_TRANS_MODE_BLOCKING,
        };
#pragma GCC diagnostic pop
        const int x0 = texture.dst_x, y0 = texture.dst_y;
        // An opaque RGB image is copied, so drawing it again gives the same pixels.
        const bool redraw_is_safe = texture.pixel_format == Format::Rgb && alpha == 255;
        return for_each_clipped(x0, y0, x0 + texture.dst_width, y0 + texture.dst_height, clip,
                                redraw_is_safe, [&](int left, int top, int right, int bottom) {
                                    config.in_bg.block_w = config.in_fg.block_w = right - left;
                                    config.in_bg.block_h = config.in_fg.block_h = bottom - top;
                                    config.in_bg.block_offset_x = left;
                                    config.in_bg.block_offset_y = top;
                                    config.in_fg.block_offset_x = left - x0;
                                    config.in_fg.block_offset_y = top - y0;
                                    set_output(config.out, left, top, bottom);
                                    return ppa_do_blend(clients->blend, &config) == ESP_OK;
                                });
    }

private:
    static bool is_solid(const slint::Brush &brush) { return brush == slint::Brush(brush.color()); }
    static bool is_opaque_color(const slint::Brush &brush)
    {
        return is_solid(brush) && brush.color().alpha() == 255;
    }
    static uint32_t rgb888(slint::Color color)
    {
        return uint32_t(color.red()) << 16 | uint32_t(color.green()) << 8 | color.blue();
    }

    // Calls `f` with each part of the rectangle inside `clip`, until it returns false.
    // A failure is logged. The renderer draws the whole command again when this returns false.
    // That is harmless when drawing over finished parts gives the same pixels
    // (`redraw_is_safe`) or when no part is finished yet. Otherwise a blend would apply twice,
    // so this returns true and the rest stays undrawn.
    template<typename F>
    static bool for_each_clipped(int x0, int y0, int x1, int y1, const PhysicalRegion &clip,
                                 bool redraw_is_safe, F f)
    {
        bool drew_any = false;
        for (auto rect : clip.rectangles()) {
            const int left = std::max(x0, int(rect.origin.x));
            const int top = std::max(y0, int(rect.origin.y));
            const int right = std::min(x1, int(rect.origin.x) + int(rect.size.width));
            const int bottom = std::min(y1, int(rect.origin.y) + int(rect.size.height));
            if (left >= right || top >= bottom) {
                continue;
            }
            if (!f(left, top, right, bottom)) {
                if (!drew_any || redraw_is_safe) {
                    ESP_LOGW(log_tag, "The PPA failed, so the software renderer draws it");
                    return false;
                }
                ESP_LOGE(log_tag, "The PPA failed after drawing part of a region");
                return true;
            }
            drew_any = true;
        }
        return true;
    }

    // Sets `out` to the frame buffer, at the block from (x, top) down to `bottom`. For blend and
    // fill operations, the PPA driver only invalidates the block's rows, rounded out to whole
    // cache lines. That would drop pixels the CPU drew there and, past the ends of the frame
    // buffer, changes to neighboring heap memory. Writing back first, rounded out further than
    // any cache line, leaves only clean lines to invalidate.
    void set_output(ppa_out_pic_blk_config_t &out, int x, int top, int bottom)
    {
        out.buffer = pixels.data();
        out.buffer_size = pixels.size_bytes();
        out.pic_w = stride;
        out.pic_h = num_lines();
        out.block_offset_x = x;
        out.block_offset_y = top;
        constexpr std::uintptr_t rounding = 256;
        const auto start = reinterpret_cast<std::uintptr_t>(pixels.data() + top * stride);
        const auto end = reinterpret_cast<std::uintptr_t>(pixels.data() + bottom * stride);
        const auto aligned_start = start & ~(rounding - 1);
        const auto aligned_end = (end + rounding - 1) & ~(rounding - 1);
        esp_cache_msync(reinterpret_cast<void *>(aligned_start), aligned_end - aligned_start,
                        ESP_CACHE_MSYNC_FLAG_DIR_C2M);
    }

    bool fill_clipped(int x0, int y0, int x1, int y1, slint::Color color,
                      const PhysicalRegion &clip)
    {
        return for_each_clipped(x0, y0, x1, y1, clip, true,
                                [&](int left, int top, int right, int bottom) {
                                    ppa_fill_oper_config_t config = {};
                                    set_output(config.out, left, top, bottom);
                                    config.out.fill_cm = fill_color_mode;
                                    config.fill_block_w = right - left;
                                    config.fill_block_h = bottom - top;
                                    config.fill_argb_color.val = 0xff000000 | rgb888(color);
                                    config.mode = PPA_TRANS_MODE_BLOCKING;
                                    return ppa_do_fill(clients->fill, &config) == ESP_OK;
                                });
    }

    static constexpr const char *log_tag = "slint_platform";

    std::span<Pixel> pixels;
    // More than the screen's width when each line has padding after its pixels.
    std::size_t stride = 0;
    std::shared_ptr<PpaClients> clients;
};

using PpaFrameBuffer = PpaBuffer<slint::platform::Rgb565Pixel>;
using PpaLayerBuffer = PpaBuffer<slint::Bgra8Pixel>;

} // namespace
