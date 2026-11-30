# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: MIT

idf_component_register(
    SRCS "main.cpp"
    INCLUDE_DIRS "."
    REQUIRES esp32_p4_function_ev_board_noglib slint
    PRIV_REQUIRES esp_lcd_touch_gt911
)

# Embeds images with transparency in the order the PPA blends them, see `use_ppa` in main.cpp.
set(SLINT_COMPILER_ENV_VARS SLINT_BGRA_TEXTURES=1)
slint_target_sources(${COMPONENT_LIB} ../../ui/demo-sw-renderer.slint EDITION 1.20)
target_link_options(${COMPONENT_LIB} PUBLIC -Wl,--allow-multiple-definition)

# ESP-IDF 6 builds with a global -Werror. The GT911 config macro and
# esp_lcd_touch_config_t don't initialize every field, so keep that warning
# non-fatal for this component (the macro lives in a managed component).
target_compile_options(${COMPONENT_LIB} PRIVATE -Wno-error=missing-field-initializers)
