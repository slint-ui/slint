# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

# cSpell: ignore TOLOWER

# The top-level file of slint-cpp-prebuilt.tar.gz, for use with FetchContent.
# scripts/package_cpp_prebuilt.sh puts it next to one directory per platform.

cmake_minimum_required(VERSION 3.21)
project(SlintPrebuilt LANGUAGES CXX)

function(_slint_normalize_arch arch out)
    string(TOLOWER "${arch}" arch)
    if(arch MATCHES "^(x64|amd64|x86_64)$")
        set(arch x86_64)
    elseif(arch MATCHES "^(aarch64|arm64)$")
        set(arch arm64)
    elseif(arch MATCHES "^(armv7.*|armhf)$")
        set(arch armhf)
    endif()
    set(${out} "${arch}" PARENT_SCOPE)
endfunction()

# CMAKE_SYSTEM_PROCESSOR is the host's when Visual Studio builds for another architecture.
if(MSVC)
    _slint_normalize_arch("${MSVC_CXX_ARCHITECTURE_ID}" arch)
else()
    _slint_normalize_arch("${CMAKE_SYSTEM_PROCESSOR}" arch)
endif()
set(package_dir "${CMAKE_CURRENT_SOURCE_DIR}/${CMAKE_SYSTEM_NAME}-${arch}")

if(NOT EXISTS "${package_dir}" OR (WIN32 AND NOT MSVC))
    message(FATAL_ERROR
        "There is no pre-built Slint for ${CMAKE_SYSTEM_NAME} on ${arch} with ${CMAKE_CXX_COMPILER_ID}. "
        "Build Slint from source instead: https://docs.slint.dev/latest/docs/cpp/cmake#build-from-sources")
endif()

# When cross-compiling, use the host's compiler from this archive.
# Without one, the package downloads it.
if(NOT DEFINED SLINT_COMPILER)
    _slint_normalize_arch("${CMAKE_HOST_SYSTEM_PROCESSOR}" host_arch)
    file(GLOB host_compiler "${CMAKE_CURRENT_SOURCE_DIR}/${CMAKE_HOST_SYSTEM_NAME}-${host_arch}/bin/slint-compiler*")
    if(host_compiler)
        set(SLINT_COMPILER "${host_compiler}")
    endif()
endif()

find_package(Slint CONFIG REQUIRED PATHS "${package_dir}" NO_DEFAULT_PATH)

# Make the imported targets visible in the project that uses FetchContent.
foreach(target IN ITEMS Slint::Slint Slint::slint_cpp slint_cpp-shared slint_cpp-static)
    if(TARGET ${target})
        set_target_properties(${target} PROPERTIES IMPORTED_GLOBAL TRUE)
    endif()
endforeach()
