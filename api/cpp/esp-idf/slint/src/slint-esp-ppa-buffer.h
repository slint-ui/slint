// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore LOGW Wmissing undrawn
#pragma once

#include <algorithm>
#include <atomic>
#include <climits>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <span>
#include <utility>
#include "slint-platform.h"
#include "driver/ppa.h"
#include "esp_cache.h"
#include "esp_log.h"
#include "esp_memory_utils.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"

namespace {

// A frame buffer that hands opaque solid fills, and blends of unscaled, unrotated embedded RGB
// images and alpha maps, to the Pixel-Processing Accelerator.
// The software renderer draws everything it declines.
//
// The PPA draws in the background: the jobs run in the order they were queued, because fills and
// blends share one engine. The CPU must not touch the frame buffer while a job is in flight,
// so `line_slice()`, which the renderer calls before it draws on the CPU, waits for them,
// and so must the caller of the renderer, with `wait_idle()`, before it uses the frame buffer.
class PpaFrameBuffer
    : public slint::platform::SoftwareRenderer::TargetPixelBuffer<slint::platform::Rgb565Pixel>
{
public:
    using Pixel = slint::platform::Rgb565Pixel;
    using PhysicalRegion = slint::platform::SoftwareRenderer::PhysicalRegion;
    using DrawRectangleArgs = slint::platform::SoftwareRenderer::DrawRectangleArgs;
    using DrawTextureArgs = slint::platform::SoftwareRenderer::DrawTextureArgs;

    // Returns nothing, and logs why, when the PPA can't register its clients or can't draw into
    // one of the frame buffers.
    // The PPA driver rejects a buffer whose address or size isn't aligned to the cache line,
    // so this fills the first pixel of each frame buffer black to find out.
    // `max_in_flight` is the number of jobs that each of the two clients can have queued.
    static std::optional<PpaFrameBuffer> create(std::span<const std::span<Pixel>> frame_buffers,
                                                std::size_t stride, uint32_t max_in_flight)
    {
        PpaFrameBuffer buffer;
        buffer.max_in_flight = std::max<uint32_t>(max_in_flight, 1);
        ppa_client_config_t fill_config = {}, blend_config = {};
        fill_config.oper_type = PPA_OPERATION_FILL;
        fill_config.max_pending_trans_num = buffer.max_in_flight;
        blend_config.oper_type = PPA_OPERATION_BLEND;
        blend_config.max_pending_trans_num = buffer.max_in_flight;
        if (ppa_register_client(&fill_config, &buffer.fill_client) != ESP_OK
            || ppa_register_client(&blend_config, &buffer.blend_client) != ESP_OK) {
            ESP_LOGW(log_tag, "The PPA can't register its clients");
            return std::nullopt;
        }
        for (auto frame_buffer : frame_buffers) {
            if (!(esp_ptr_dma_capable(frame_buffer.data())
                  || esp_ptr_dma_ext_capable(frame_buffer.data()))) {
                ESP_LOGW(log_tag, "The DMA can't reach the frame buffers, so the PPA can't draw");
                return std::nullopt;
            }
            buffer.set_target(frame_buffer, stride);
            ppa_fill_oper_config_t config = {};
            buffer.set_output(config.out, 0, 0, 1);
            config.out.fill_cm = PPA_FILL_COLOR_MODE_RGB565;
            config.fill_block_w = 1;
            config.fill_block_h = 1;
            config.fill_argb_color.val = 0xff000000;
            config.mode = PPA_TRANS_MODE_BLOCKING;
            if (ppa_do_fill(buffer.fill_client, &config) != ESP_OK) {
                ESP_LOGW(log_tag, "The PPA rejects the frame buffers, so it can't draw");
                return std::nullopt;
            }
        }
        // After the probe, which waits for its own job.
        const ppa_event_callbacks_t callbacks = { .on_trans_done = on_done };
        if (ppa_client_register_event_callbacks(buffer.fill_client, &callbacks) != ESP_OK
            || ppa_client_register_event_callbacks(buffer.blend_client, &callbacks) != ESP_OK) {
            ESP_LOGW(log_tag, "The PPA can't register its callbacks");
            return std::nullopt;
        }
        return buffer;
    }

    PpaFrameBuffer(PpaFrameBuffer &&other) noexcept { *this = std::move(other); }
    PpaFrameBuffer &operator=(PpaFrameBuffer &&other) noexcept
    {
        std::swap(pixels, other.pixels);
        std::swap(stride, other.stride);
        std::swap(fill_client, other.fill_client);
        std::swap(blend_client, other.blend_client);
        std::swap(in_flight, other.in_flight);
        std::swap(max_in_flight, other.max_in_flight);
        return *this;
    }
    ~PpaFrameBuffer() override
    {
        wait_idle();
        if (fill_client) {
            ppa_unregister_client(fill_client);
        }
        if (blend_client) {
            ppa_unregister_client(blend_client);
        }
    }

    // Waits until the PPA has finished every job it was given.
    void wait_idle() { wait_until(0); }

    void set_target(std::span<Pixel> target, std::size_t target_stride)
    {
        wait_idle();
        pixels = target;
        stride = target_stride;
    }

    // A whole line, padding included: the renderer takes the stride from the length of line 0.
    std::span<Pixel> line_slice(std::size_t line) override
    {
        wait_idle();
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
        using Format = slint::cbindgen_private::TexturePixelFormat;
        bool alpha_map;
        ppa_blend_color_mode_t color_mode;
        std::size_t bytes_per_pixel;
        switch (texture.pixel_format) {
        case Format::Rgb:
            alpha_map = false;
            color_mode = PPA_BLEND_COLOR_MODE_RGB888;
            bytes_per_pixel = 3;
            break;
        case Format::AlphaMap:
            alpha_map = true;
            color_mode = PPA_BLEND_COLOR_MODE_A8;
            bytes_per_pixel = 1;
            break;
        default:
            return false;
        }
        // The DMA reads images in flash only when CONFIG_SPIRAM_XIP_FROM_PSRAM copies them to
        // PSRAM.
        if (alpha_map != (texture.colorize.alpha() != 0) || texture.rotation != 0
            || texture.has_tiling || texture.dst_width != texture.width
            || texture.dst_height != texture.height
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
                       .blend_cm = PPA_BLEND_COLOR_MODE_RGB565 },
            .in_fg = { .buffer = texture.image_data,
                       .pic_w = uint32_t(texture.byte_stride / bytes_per_pixel),
                       .pic_h = texture.height,
                       .blend_cm = color_mode },
            .out = { .blend_cm = PPA_BLEND_COLOR_MODE_RGB565 },
            // The PPA reads RGB888 blue first.
            .fg_rgb_swap = texture.pixel_format == Format::Rgb,
            .fg_alpha_update_mode = alpha != 255 ? PPA_ALPHA_SCALE : PPA_ALPHA_NO_CHANGE,
            .fg_alpha_scale_ratio = alpha / 256.f,
            .fg_fix_rgb_val = { .val = rgb888(texture.colorize) },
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
                                    return submit(ppa_do_blend, blend_client, config);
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
                                    config.out.fill_cm = PPA_FILL_COLOR_MODE_RGB565;
                                    config.fill_block_w = right - left;
                                    config.fill_block_h = bottom - top;
                                    config.fill_argb_color.val = 0xff000000 | rgb888(color);
                                    return submit(ppa_do_fill, fill_client, config);
                                });
    }

    // Queues the job and returns without waiting for it. Returns whether the driver took it.
    template<typename Config>
    bool submit(esp_err_t (*operation)(ppa_client_handle_t, const Config *),
                ppa_client_handle_t client, Config &config)
    {
        // The driver copies the config and has `max_in_flight` slots for each client.
        wait_until(max_in_flight - 1);
        config.mode = PPA_TRANS_MODE_NON_BLOCKING;
        config.user_data = in_flight.get();
        in_flight->count.fetch_add(1, std::memory_order_acq_rel);
        // In non-blocking mode the driver returns as soon as it has queued the job,
        // so there is nothing to wait for. `on_done` takes the job off the count.
        if (operation(client, &config) == ESP_OK) {
            return true;
        }
        in_flight->finish();
        return false;
    }

    // Blocks until at most `limit` jobs are in flight.
    void wait_until(int limit)
    {
        while (in_flight->count.load(std::memory_order_acquire) > limit) {
            xSemaphoreTake(in_flight->changed, portMAX_DELAY);
        }
    }

    // Runs in the interrupt of the PPA, when a job has finished.
    static bool on_done(ppa_client_handle_t, ppa_event_data_t *, void *user_data)
    {
        return static_cast<InFlight *>(user_data)->finish();
    }

    PpaFrameBuffer() = default;

    static constexpr const char *log_tag = "slint_platform";
    // The jobs in flight, and a semaphore that the interrupt gives whenever one finishes.
    // It lives on the heap, so that the interrupt finds it after the buffer moved.
    struct InFlight
    {
        std::atomic<int> count { 0 };
        SemaphoreHandle_t changed = xSemaphoreCreateBinary();
        ~InFlight() { vSemaphoreDelete(changed); }

        // Takes a finished job off the count: the one place that does. Also used when the driver
        // doesn't take a job. Returns whether the interrupt should yield.
        bool finish()
        {
            count.fetch_sub(1, std::memory_order_acq_rel);
            if (xPortInIsrContext()) {
                BaseType_t woken = pdFALSE;
                xSemaphoreGiveFromISR(changed, &woken);
                return woken == pdTRUE;
            } else {
                xSemaphoreGive(changed);
                return false;
            }
        }
    };

    std::span<Pixel> pixels;
    // More than the screen's width when each line has padding after its pixels.
    std::size_t stride = 0;
    ppa_client_handle_t fill_client = nullptr;
    ppa_client_handle_t blend_client = nullptr;
    std::unique_ptr<InFlight> in_flight = std::make_unique<InFlight>();
    // The jobs that each client can have in flight.
    int max_in_flight;
};

} // namespace
