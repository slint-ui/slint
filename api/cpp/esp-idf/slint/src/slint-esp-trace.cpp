// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore jtag

// The platform side of the tracing in api/cpp/trace.rs. It keeps the records in memory while
// the capture runs, and sends them over the console after it ends, so that sending doesn't
// disturb what the trace measures. `idf.py trace` (idf_ext.py) receives and decodes them.
//
// The capture is sent in one write: `\x1eB`, the number of bytes of records as a 32-bit
// little-endian integer, and the records. The console driver takes a write whole, so other
// output can't land inside it.

#include "slint-esp-trace.h"

#ifdef SLINT_ESP_TRACING

#    include <atomic>
#    include <cstring>
#    include <string_view>
#    include "driver/usb_serial_jtag.h"
#    include "driver/usb_serial_jtag_vfs.h"
#    include "esp_heap_caps.h"
#    include "esp_log.h"
#    include "esp_timer.h"
#    include "freertos/FreeRTOS.h"
#    include "freertos/task.h"

namespace {

// The capture skips the start-up, and ends after the duration or when the buffer is full.
// Set them with the SLINT_ESP_TRACING_DELAY_US and SLINT_ESP_TRACING_DURATION_US environment
// variables when running CMake.
#    ifndef SLINT_ESP_TRACING_DELAY_US
#        define SLINT_ESP_TRACING_DELAY_US 2'000'000
#    endif
#    ifndef SLINT_ESP_TRACING_DURATION_US
#        define SLINT_ESP_TRACING_DURATION_US 5'000'000
#    endif
constexpr int64_t DELAY_US = SLINT_ESP_TRACING_DELAY_US;
constexpr int64_t DURATION_US = SLINT_ESP_TRACING_DURATION_US;
// The size of the capture buffer and of the console driver's buffer, which holds the whole capture.
// It defaults to 30% of the PSRAM.
// Set it with the SLINT_ESP_TRACING_BUFFER_BYTES environment variable when running CMake.
#    ifndef SLINT_ESP_TRACING_BUFFER_BYTES
#        define SLINT_ESP_TRACING_BUFFER_BYTES                                                     \
            (heap_caps_get_total_size(MALLOC_CAP_SPIRAM) * 3 / 10)
#    endif
const size_t TRACING_BUFFER = SLINT_ESP_TRACING_BUFFER_BYTES;
// The stack size of the task that sends the capture. It defaults to 10% of the free internal RAM.
// Set it with the SLINT_ESP_TRACING_STACK_BYTES environment variable when running CMake.
#    ifndef SLINT_ESP_TRACING_STACK_BYTES
#        define SLINT_ESP_TRACING_STACK_BYTES                                                      \
            (heap_caps_get_free_size(MALLOC_CAP_INTERNAL | MALLOC_CAP_8BIT) / 10)
#    endif
// The buffer starts with the header that the sender fills in, and the records follow it.
constexpr std::string_view MAGIC = "\x1e"
                                   "B";
constexpr size_t HEADER_BYTES = MAGIC.size() + sizeof(uint32_t);

// Without the driver, the console drops output while the host isn't reading fast enough.
// The console switches to the driver as well, so its output doesn't bypass the driver's buffer.
// The driver allocates internal RAM, which a running application can use up, so the capture
// installs it when it starts.
void install_console_driver()
{
    if (!usb_serial_jtag_is_driver_installed()) {
        usb_serial_jtag_driver_config_t config = {};
        config.tx_buffer_size = TRACING_BUFFER;
        config.rx_buffer_size = 256;
        if (usb_serial_jtag_driver_install(&config) == ESP_OK) {
            usb_serial_jtag_vfs_use_driver();
        } else {
            ESP_LOGE("slint_trace", "Can't install the USB-Serial-JTAG driver for the capture");
        }
    }
}

struct Capture
{
    uint8_t *buffer = nullptr;
    std::atomic<uint32_t> used { HEADER_BYTES };
    std::atomic<bool> recording { false };
    // The low 32 bits of the time that the capture started, which is all the records use.
    std::atomic<uint32_t> start { 0 };

    // The body of the task that runs the capture and then sends it.
    void run()
    {
        vTaskDelay(pdMS_TO_TICKS(DELAY_US / 1000));
        install_console_driver();
        start.store(uint32_t(esp_timer_get_time()), std::memory_order_relaxed);
        recording.store(true, std::memory_order_release);
        while (uint32_t(esp_timer_get_time()) - start.load(std::memory_order_relaxed) < DURATION_US
               && recording.load(std::memory_order_relaxed)) {
            vTaskDelay(pdMS_TO_TICKS(20));
        }
        recording = false;
        // A core can still be writing a record that it started before.
        vTaskDelay(pdMS_TO_TICKS(10));

        const size_t total = used;
        const uint32_t size = total - HEADER_BYTES;
        std::memcpy(buffer, MAGIC.data(), MAGIC.size());
        std::memcpy(buffer + MAGIC.size(), &size, sizeof(size));
        if (usb_serial_jtag_write_bytes(buffer, total, portMAX_DELAY) == 0) {
            ESP_LOGE("slint_trace", "The console didn't take the capture of %u bytes",
                     unsigned(total));
        }
        vTaskDelete(nullptr);
    }

    // Returns false when the capture isn't recording, or when the record doesn't fit, which stops
    // the capture.
    bool write(const uint8_t *data, size_t length)
    {
        if (!recording.load(std::memory_order_relaxed)) {
            return false;
        }
        // Claims `length` bytes at `at`. The exchange fails when the other core claimed bytes
        // first, which refreshes `at`, and then the check and the claim run again. A record that
        // doesn't fit leaves `used` alone, so the buffer has no gap at its end.
        uint32_t at = used.load(std::memory_order_relaxed);
        do {
            if (at + length > TRACING_BUFFER) {
                if (recording.exchange(false)) {
                    ESP_LOGW("slint_trace", "The capture buffer is full, so the capture stops");
                }
                return false;
            }
        } while (!used.compare_exchange_weak(at, at + length));
        std::memcpy(buffer + at, data, length);
        return true;
    }
};

Capture capture;

}

// What trace.rs needs from the platform.
extern "C" {

void slint_trace_start()
{
    capture.buffer = static_cast<uint8_t *>(heap_caps_malloc(TRACING_BUFFER, MALLOC_CAP_SPIRAM));
    if (capture.buffer) {
        xTaskCreatePinnedToCore([](void *) { capture.run(); }, "slint_trace",
                                SLINT_ESP_TRACING_STACK_BYTES, nullptr, 1, nullptr, 0);
    } else {
        ESP_LOGE("slint_trace",
                 "Can't allocate %u bytes of PSRAM for the capture, so nothing is recorded",
                 unsigned(TRACING_BUFFER));
    }
}

bool slint_trace_connected()
{
    return capture.recording.load(std::memory_order_acquire);
}

uint64_t slint_trace_time()
{
    return uint32_t(esp_timer_get_time()) - capture.start.load(std::memory_order_relaxed);
}

size_t slint_trace_track()
{
    return size_t(xTaskGetCurrentTaskHandle());
}

const char *slint_trace_track_name(size_t track)
{
    return pcTaskGetName(TaskHandle_t(track));
}

bool slint_trace_write(const uint8_t *data, size_t length)
{
    return capture.write(data, length);
}
}

#endif
