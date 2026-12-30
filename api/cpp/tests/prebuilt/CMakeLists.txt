# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

# cSpell: ignore DSLINT

# A stand-alone project that uses the archive made by scripts/package_cpp_prebuilt.sh.
# Configure it with -DSLINT_PREBUILT_BASE_URL=/path/to/directory, which has this archive and the packages.

cmake_minimum_required(VERSION 3.21)
project(slint_prebuilt_test LANGUAGES CXX)

include(FetchContent)
string(REPLACE "\\" "/" SLINT_PREBUILT_BASE_URL "${SLINT_PREBUILT_BASE_URL}")
FetchContent_Declare(Slint URL "${SLINT_PREBUILT_BASE_URL}/slint-cpp-prebuilt.tar.gz")
FetchContent_MakeAvailable(Slint)

add_executable(prebuilt_test main.cpp)
target_link_libraries(prebuilt_test PRIVATE Slint::Slint)
# For slint::testing. Release packages don't define it.
target_compile_definitions(prebuilt_test PRIVATE SLINT_FEATURE_EXPERIMENTAL)
slint_target_sources(prebuilt_test app.slint)
if(WIN32)
    add_custom_command(TARGET prebuilt_test POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_RUNTIME_DLLS:prebuilt_test> $<TARGET_FILE_DIR:prebuilt_test>
        COMMAND_EXPAND_LISTS)
endif()

enable_testing()
add_test(NAME prebuilt_test COMMAND prebuilt_test)
