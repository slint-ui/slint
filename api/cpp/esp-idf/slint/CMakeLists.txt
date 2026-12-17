# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

set(slint_priv_requires)
set(slint_esp_ppa ${CONFIG_SLINT_ESP_PPA})
# ESP-IDF 6.1.1 fixes a race in the PPA driver that loses queued jobs:
# https://github.com/espressif/esp-idf/pull/19047
if (IDF_TARGET STREQUAL "esp32p4"
    AND "${IDF_VERSION_MAJOR}.${IDF_VERSION_MINOR}.${IDF_VERSION_PATCH}" VERSION_GREATER_EQUAL "6.1.1")
    # ESP-IDF collects the requirements before it loads the sdkconfig, so they can't depend on
    # CONFIG_SLINT_ESP_PPA.
    list(APPEND slint_priv_requires "esp_driver_ppa" "esp_mm")
elseif (slint_esp_ppa)
    message(WARNING "CONFIG_SLINT_ESP_PPA is ignored: the PPA needs ESP-IDF 6.1.1 or newer")
    set(slint_esp_ppa OFF)
endif()

idf_component_register(
    SRCS "src/slint-esp.cpp"
    INCLUDE_DIRS "include"
    REQUIRES "esp_lcd" "esp_lcd_touch"
    PRIV_REQUIRES ${slint_priv_requires})

list(PREPEND CMAKE_MODULE_PATH "${CMAKE_SOURCE_DIR}/cmake")

if (CONFIG_IDF_TARGET_ARCH_XTENSA)
    set(rust_target "xtensa-${IDF_TARGET}-none-elf")
elseif(CONFIG_IDF_TARGET_ARCH_RISCV)
    if (CONFIG_IDF_TARGET_ESP32C6 OR CONFIG_IDF_TARGET_ESP32C5 OR CONFIG_IDF_TARGET_ESP32H2)
        set(rust_target "riscv32imac-esp-espidf")
    elseif (CONFIG_IDF_TARGET_ESP32P4)
        set(rust_target "riscv32imafc-esp-espidf")
    else ()
        set(rust_target "riscv32imc-esp-espidf")
    endif()
else()
    message(FATAL_ERROR "Architecture currently not supported")
endif()

set(SLINT_FEATURE_FREESTANDING ON)
set(SLINT_FEATURE_RENDERER_SOFTWARE ON)
if (CONFIG_SLINT_ESP_EXPERIMENTAL)
    set(SLINT_FEATURE_EXPERIMENTAL ON)
endif()
if (slint_esp_ppa)
    target_compile_definitions(${COMPONENT_LIB} PRIVATE SLINT_ESP_PPA=1)
    if (NOT CONFIG_SPIRAM_XIP_FROM_PSRAM)
        message(WARNING "The PPA can't read the embedded images in flash: "
            "set CONFIG_SPIRAM_XIP_FROM_PSRAM so that they're copied to PSRAM")
    endif()
endif()
set(SLINT_LIBRARY_CARGO_FLAGS "-Zbuild-std=core,alloc")
set(DEFAULT_SLINT_EMBED_RESOURCES "embed-for-software-renderer" CACHE STRING "")
set(CMAKE_BUILD_TYPE Release)
set(BUILD_SHARED_LIBS OFF)
set(Rust_CARGO_TARGET ${rust_target})

if (SLINT_ESP_LOCAL_EXAMPLE)
    add_subdirectory(../.. slint_build)
else()
    list(PREPEND CMAKE_MODULE_PATH "${CMAKE_CURRENT_LIST_DIR}/cmake")
    # SLINT_NIGHTLY is set when generating nightly snapshot's CMakeLists.txt.
    # Only the ESP32-P4 has a precompiled release with the experimental API.
    if (NOT SLINT_NIGHTLY AND (NOT SLINT_FEATURE_EXPERIMENTAL OR IDF_TARGET STREQUAL "esp32p4"))
        set(SLINT_PREBUILT_EXPERIMENTAL ${SLINT_FEATURE_EXPERIMENTAL})
        find_package(Slint)
        if (TARGET Slint::Slint AND SLINT_FEATURE_EXPERIMENTAL)
            get_target_property(slint_features Slint::Slint SLINT_ENABLED_FEATURES)
            if (NOT "EXPERIMENTAL" IN_LIST slint_features)
                message(FATAL_ERROR "CONFIG_SLINT_ESP_EXPERIMENTAL is set, "
                    "but the Slint package in ${Slint_DIR} lacks the experimental API")
            endif()
        endif()
    endif()

    if (TARGET Slint::Slint)
        # Imported targets are only visible in directory scope by default, but
        # for use by the application, we need to make the target global.
        set_target_properties(Slint::Slint PROPERTIES IMPORTED_GLOBAL TRUE)
    else()
        include(FetchContent)
        FetchContent_Declare(
            Slint
            GIT_REPOSITORY https://github.com/slint-ui/slint
            GIT_TAG v1.20.0
            SOURCE_SUBDIR api/cpp
        )
        FetchContent_MakeAvailable(Slint)
    endif()
endif()

target_link_libraries(${COMPONENT_LIB} PUBLIC Slint::Slint)
target_linker_script(${COMPONENT_LIB} INTERFACE "esp-println.x")
