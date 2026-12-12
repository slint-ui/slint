// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// cSpell: ignore deque pico

#![doc = include_str!("README.md")]
#![doc(html_logo_url = "https://slint.dev/logo/slint-logo-square-light.svg")]
#![no_std]

extern crate alloc;

#[cfg(feature = "pico-st7789")]
#[path = "pico_st7789/pico_st7789.rs"]
mod pico_st7789;
#[cfg(feature = "pico-st7789")]
pub use pico_st7789::*;

#[cfg(feature = "pico2-st7789")]
#[path = "pico2_st7789/pico2_st7789.rs"]
mod pico2_st7789;
#[cfg(feature = "pico2-st7789")]
pub use pico2_st7789::*;

#[cfg(feature = "pico2-touch-lcd-2-8")]
#[path = "pico2_touch_lcd_2_8/pico2_touch_lcd_2_8.rs"]
mod pico2_touch_lcd_2_8;
#[cfg(feature = "pico2-touch-lcd-2-8")]
pub use pico2_touch_lcd_2_8::*;

#[cfg(feature = "stm32h735g")]
#[path = "stm32h735g/stm32h735g.rs"]
mod stm32h735g;
#[cfg(feature = "stm32h735g")]
pub use stm32h735g::*;

#[cfg(feature = "stm32u5g9j-dk2")]
#[path = "stm32u5g9j_dk2/stm32u5g9j_dk2.rs"]
mod stm32u5g9j_dk2;
#[cfg(feature = "stm32u5g9j-dk2")]
pub use stm32u5g9j_dk2::*;

#[cfg(feature = "esp32-s3-box-3")]
#[path = "esp32_s3_box_3/esp32_s3_box_3.rs"]
mod esp32_s3_box_3;
#[cfg(feature = "esp32-s3-box-3")]
pub use esp_hal::main as entry;
#[cfg(feature = "esp32-s3-box-3")]
pub use esp32_s3_box_3::*;

#[cfg(feature = "esp32-s3-lcd-ev-board")]
#[path = "esp32_s3_lcd_ev_board/esp32_s3_lcd_ev_board.rs"]
mod esp32_s3_lcd_ev_board;
#[cfg(feature = "esp32-s3-lcd-ev-board")]
pub use esp_hal::main as entry;
#[cfg(feature = "esp32-s3-lcd-ev-board")]
pub use esp32_s3_lcd_ev_board::*;

#[cfg(feature = "esope-sld-c-w-s3")]
#[path = "esope_sld_c_w_s3/esope_sld_c_w_s3.rs"]
mod esope_sld_c_w_s3;
#[cfg(feature = "esope-sld-c-w-s3")]
pub use esope_sld_c_w_s3::*;
#[cfg(feature = "esope-sld-c-w-s3")]
pub use esp_hal::main as entry;

#[cfg(feature = "waveshare-esp32-s3-touch-amoled-1-8")]
#[path = "waveshare_esp32_s3_touch_amoled_1_8/waveshare_esp32_s3_touch_amoled_1_8.rs"]
mod waveshare_esp32_s3_touch_amoled_1_8;
#[cfg(feature = "waveshare-esp32-s3-touch-amoled-1-8")]
pub use esp_hal::main as entry;
#[cfg(feature = "waveshare-esp32-s3-touch-amoled-1-8")]
pub use waveshare_esp32_s3_touch_amoled_1_8::*;

#[cfg(feature = "m5stack-cores3")]
#[path = "m5stack_cores3/m5stack_cores3.rs"]
mod m5stack_cores3;
#[cfg(feature = "m5stack-cores3")]
pub use esp_hal::main as entry;
#[cfg(feature = "m5stack-cores3")]
pub use m5stack_cores3::*;

#[cfg(feature = "m5stack-stopwatch")]
#[path = "m5stack_stopwatch/m5stack_stopwatch.rs"]
mod m5stack_stopwatch;
#[cfg(feature = "m5stack-stopwatch")]
pub use esp_hal::main as entry;
#[cfg(feature = "m5stack-stopwatch")]
pub use m5stack_stopwatch::*;

#[cfg(not(any(
    feature = "pico-st7789",
    feature = "pico2-st7789",
    feature = "pico2-touch-lcd-2-8",
    feature = "stm32h735g",
    feature = "stm32u5g9j-dk2",
    feature = "esp32-s3-box-3",
    feature = "esp32-s3-lcd-ev-board",
    feature = "esope-sld-c-w-s3",
    feature = "waveshare-esp32-s3-touch-amoled-1-8",
    feature = "m5stack-cores3",
    feature = "m5stack-stopwatch"
)))]
pub use i_slint_core_macros::identity as entry;

#[cfg(not(any(
    feature = "pico-st7789",
    feature = "pico2-st7789",
    feature = "pico2-touch-lcd-2-8",
    feature = "stm32h735g",
    feature = "stm32u5g9j-dk2",
    feature = "esp32-s3-box-3",
    feature = "esp32-s3-lcd-ev-board",
    feature = "esope-sld-c-w-s3",
    feature = "waveshare-esp32-s3-touch-amoled-1-8",
    feature = "m5stack-cores3",
    feature = "m5stack-stopwatch"
)))]
pub fn init() {}

#[cfg(any(feature = "stm32u5g9j-dk2", feature = "pico2-touch-lcd-2-8"))]
mod embassy;

#[cfg(any(feature = "esp32-s3-box-3", feature = "m5stack-cores3"))]
mod esp32_s3_usb_serial;

#[cfg(feature = "simulator")]
mod simulator;
#[cfg(feature = "simulator")]
pub use simulator::init_with_host_link;

/// The channel to the computer that drives the device, such as the USB serial port of an
/// ESP32-S3, and what the device can tell that computer about itself.
/// A board that has one returns it from `init_with_host_link()`, which initializes the
/// board like `init()`. After a panic, the board then prints the message and restarts.
pub trait HostLink {
    /// Reads into `buffer` what the computer sent, and returns how many bytes that is.
    /// Waits at most for a short pause in the data, and returns 0 if nothing arrived.
    fn read(&mut self, buffer: &mut [u8]) -> usize;
    /// Sends `bytes` to the computer. The board's log output goes out on the same channel,
    /// and the two never interleave.
    fn write(&mut self, bytes: &[u8]);
    fn board_name(&self) -> &str;
    /// The name of the port to open on the computer, if the device knows it,
    /// such as the pseudo-terminal of a simulator.
    fn port_name(&self) -> Option<&str> {
        None
    }
    /// The heap memory left, if the board can tell.
    fn free_memory(&self) -> Option<usize> {
        None
    }
}

pub mod prelude {
    #[cfg(any(
        feature = "esp32-s3-box-3",
        feature = "esp32-s3-lcd-ev-board",
        feature = "esope-sld-c-w-s3",
        feature = "waveshare-esp32-s3-touch-amoled-1-8",
        feature = "m5stack-cores3",
        feature = "m5stack-stopwatch"
    ))]
    pub use esp_hal;
}
