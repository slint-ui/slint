# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cSpell: ignore jtag

set(slint_tracing OFF)
if ("$ENV{SLINT_ESP_TRACING}" STREQUAL "1")
    if ("${IDF_VERSION_MAJOR}.${IDF_VERSION_MINOR}" VERSION_GREATER_EQUAL "5.3")
        set(slint_tracing ON)
    else()
        message(WARNING "SLINT_ESP_TRACING needs ESP-IDF 5.3 or newer, so tracing is off")
    endif()
endif()

set(slint_private_requires)
if (slint_tracing)
    # The tracing capture is sent through this driver, see src/slint-esp-trace.cpp.
    set(slint_private_requires PRIV_REQUIRES "esp_driver_usb_serial_jtag")
endif()

idf_component_register(
    SRCS "src/slint-esp.cpp" "src/slint-esp-trace.cpp"
    INCLUDE_DIRS "include"
    REQUIRES "esp_lcd" "esp_lcd_touch" "esp_timer"
    ${slint_private_requires})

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
if (SLINT_ESP_EXPERIMENTAL OR "$ENV{SLINT_ESP_EXPERIMENTAL}" STREQUAL "1")
    # The software renderer API for recording frames is still experimental.
    set(SLINT_FEATURE_EXPERIMENTAL ON)
endif()
if (slint_tracing)
    set(SLINT_INTERNAL_TRACING ON)
    target_compile_definitions(${COMPONENT_LIB} PRIVATE SLINT_ESP_TRACING=1)
    foreach (setting SLINT_ESP_TRACING_DELAY_US SLINT_ESP_TRACING_DURATION_US
                     SLINT_ESP_TRACING_BUFFER_BYTES SLINT_ESP_TRACING_STACK_BYTES)
        if (DEFINED ENV{${setting}})
            target_compile_definitions(${COMPONENT_LIB} PRIVATE ${setting}=$ENV{${setting}})
        endif()
    endforeach()
    # Only the Rust library uses src/slint-esp-trace.cpp, which comes before it when linking.
    target_link_libraries(${COMPONENT_LIB} INTERFACE "-u slint_trace_start")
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
    # The precompiled release lacks the experimental API and tracing, so build from source for them.
    if (NOT SLINT_NIGHTLY AND NOT SLINT_FEATURE_EXPERIMENTAL AND NOT SLINT_INTERNAL_TRACING)
        find_package(Slint)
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
