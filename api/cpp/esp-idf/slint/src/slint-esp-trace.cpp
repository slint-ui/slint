// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore jtag

// The platform side of the tracing in api/cpp/trace.rs. It keeps the records in memory while
// the capture runs, and sends them over the console after it ends, so that sending doesn't
// disturb what the trace measures. `idf.py trace` (idf_ext.py) receives and decodes them.
//
// Each packet is `\x1eB`, the escaped sequence number and up to CHUNK_BYTES of records, and
// `\n`. `\x1eE\n` ends the capture. Escaping keeps `\n` and `\r` out of packets, so they pass
// the console.

#include "slint-esp-trace.h"

#ifdef SLINT_ESP_TRACING

#    include <algorithm>
#    include <atomic>
#    include <cstdio>
#    include <cstring>
#    include "esp_heap_caps.h"
#    include "esp_timer.h"
#    include "freertos/FreeRTOS.h"
#    include "freertos/task.h"
#    if __has_include("soc/soc_caps.h")
#        include "soc/soc_caps.h"
#    endif
#    if SOC_USB_SERIAL_JTAG_SUPPORTED
#        include "driver/usb_serial_jtag.h"
#        include "driver/usb_serial_jtag_vfs.h"
#    endif

namespace {

// The capture skips the start-up, and ends after the duration or when the buffer is full.
constexpr int64_t DELAY_US = 2'000'000;
constexpr int64_t DURATION_US = 5'000'000;
constexpr size_t BUFFER_BYTES = 4u << 20;
constexpr size_t CHUNK_BYTES = 480;

uint8_t *buffer = nullptr;
std::atomic<uint32_t> used { 0 };
std::atomic<bool> recording { false };
int64_t capture_start = 0;

// Without the driver, the console drops output while the host isn't reading fast enough.
// The console switches to the driver as well, so its output doesn't bypass the driver's buffer.
// The driver allocates internal RAM, which a running application can use up, so the capture
// installs it when it starts.
void install_console_driver()
{
#    if SOC_USB_SERIAL_JTAG_SUPPORTED
    if (!usb_serial_jtag_is_driver_installed()) {
        usb_serial_jtag_driver_config_t config = {};
        config.tx_buffer_size = 8192;
        config.rx_buffer_size = 256;
        if (usb_serial_jtag_driver_install(&config) == ESP_OK) {
            usb_serial_jtag_vfs_use_driver();
        }
    }
#    endif
}

void write_all(const uint8_t *data, size_t length)
{
#    if SOC_USB_SERIAL_JTAG_SUPPORTED
    if (usb_serial_jtag_is_driver_installed()) {
        while (length > 0) {
            const int written = usb_serial_jtag_write_bytes(data, length, portMAX_DELAY);
            if (written <= 0) {
                return;
            }
            data += written;
            length -= written;
        }
        return;
    }
#    endif
    fwrite(data, 1, length, stdout);
    fflush(stdout);
}

void append_escaped(uint8_t *packet, size_t &length, uint8_t byte)
{
    if (byte == '\n' || byte == '\r' || byte == 0x1b || byte == 0x1e) {
        packet[length++] = 0x1b;
        packet[length++] = byte ^ 0x40;
    } else {
        packet[length++] = byte;
    }
}

void send_packet(const uint8_t *bytes, size_t count, uint32_t sequence)
{
    // Room for the prefix, an escaped sequence number and chunk, and the newline.
    uint8_t packet[1024];
    packet[0] = 0x1e;
    packet[1] = 'B';
    size_t length = 2;
    for (; sequence >= 0x80; sequence >>= 7) {
        append_escaped(packet, length, uint8_t(sequence) | 0x80);
    }
    append_escaped(packet, length, uint8_t(sequence));
    for (size_t i = 0; i < count; ++i) {
        append_escaped(packet, length, bytes[i]);
    }
    packet[length++] = '\n';
    write_all(packet, length);
}

void capture_task(void *)
{
    vTaskDelay(pdMS_TO_TICKS(DELAY_US / 1000));
    install_console_driver();
    capture_start = esp_timer_get_time();
    recording = true;
    while (esp_timer_get_time() - capture_start < DURATION_US && used < BUFFER_BYTES) {
        vTaskDelay(pdMS_TO_TICKS(20));
    }
    recording = false;
    // A core can still be writing a record that it started before.
    vTaskDelay(pdMS_TO_TICKS(10));

    const size_t size = std::min<size_t>(used, BUFFER_BYTES);
    uint32_t sequence = 0;
    for (size_t offset = 0; offset < size; offset += CHUNK_BYTES) {
        send_packet(buffer + offset, std::min(CHUNK_BYTES, size - offset), sequence++);
    }
    write_all(reinterpret_cast<const uint8_t *>("\x1e"
                                                "E\n"),
              3);
    vTaskDelete(nullptr);
}

}

// What trace.rs needs from the platform.
extern "C" {

void slint_trace_start()
{
    buffer = static_cast<uint8_t *>(heap_caps_malloc(BUFFER_BYTES, MALLOC_CAP_SPIRAM));
    if (buffer) {
        xTaskCreatePinnedToCore(capture_task, "slint_trace", 4096, nullptr, 1, nullptr, 0);
    }
}

bool slint_trace_connected()
{
    return recording.load(std::memory_order_relaxed);
}

uint64_t slint_trace_time()
{
    return esp_timer_get_time() - capture_start;
}

size_t slint_trace_track()
{
    return size_t(xTaskGetCurrentTaskHandle());
}

const char *slint_trace_track_name(size_t track)
{
    return pcTaskGetName(TaskHandle_t(track));
}

// Returns false when the buffer is full, or isn't recording.
bool slint_trace_write(const uint8_t *data, size_t length)
{
    if (!recording.load(std::memory_order_relaxed)) {
        return false;
    }
    const uint32_t at = used.fetch_add(length);
    if (at + length > BUFFER_BYTES) {
        return false;
    }
    std::memcpy(buffer + at, data, length);
    return true;
}
}

#endif
