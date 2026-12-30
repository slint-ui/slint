# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

# cSpell: ignore TOLOWER Yocto

# The top-level file of slint-cpp-prebuilt.tar.gz, for use with FetchContent.
# It downloads the binary package for the target platform.
# scripts/package_cpp_prebuilt.sh puts it next to packages.cmake, which lists the packages.

cmake_minimum_required(VERSION 3.21)
if(POLICY CMP0135)
    cmake_policy(SET CMP0135 NEW)
endif()
project(SlintPrebuilt LANGUAGES CXX)

include(CheckCXXSourceCompiles)
include(FetchContent)
include("${CMAKE_CURRENT_SOURCE_DIR}/packages.cmake")

# The default has the version in it, so keep it out of the cache.
set(SLINT_PREBUILT_BASE_URL "" CACHE STRING
    "URL or directory to get the Slint binary packages from, instead of the GitHub release")
if(SLINT_PREBUILT_BASE_URL)
    string(REPLACE "\\" "/" base_url "${SLINT_PREBUILT_BASE_URL}")
else()
    set(base_url "${default_base_url}")
endif()

option(SLINT_PREBUILT_DEV "Use the package for development, which has the MCP server and system testing" OFF)

# Download ${kind}_${platform} from packages.cmake, and set ${out} to the extracted directory.
function(_slint_fetch kind platform out)
    set(name "slint_prebuilt_${kind}")
    # It has no CMakeLists.txt, so this only downloads and extracts it.
    FetchContent_Declare(${name}
        URL "${base_url}/${${kind}_${platform}}"
        URL_HASH "SHA256=${${kind}_${platform}_sha256}")
    FetchContent_MakeAvailable(${name})
    set(${out} "${${name}_SOURCE_DIR}" PARENT_SCOPE)
endfunction()

function(_slint_normalize_arch arch out)
    string(TOLOWER "${arch}" arch)
    if(arch MATCHES "^(x64|amd64|x86_64)$")
        set(arch x86_64)
    elseif(arch MATCHES "^(aarch64|arm64)$")
        set(arch arm64)
    elseif(arch MATCHES "^(arm|armv7.*|armhf)$")
        set(arch armhf)
    endif()
    set(${out} "${arch}" PARENT_SCOPE)
endfunction()

# CMAKE_SYSTEM_PROCESSOR is the host's when Visual Studio builds for another architecture.
if(MSVC)
    _slint_normalize_arch("${MSVC_CXX_ARCHITECTURE_ID}" arch)
elseif(APPLE AND CMAKE_OSX_ARCHITECTURES)
    _slint_normalize_arch("${CMAKE_OSX_ARCHITECTURES}" arch)
else()
    _slint_normalize_arch("${CMAKE_SYSTEM_PROCESSOR}" arch)
endif()
set(platform "${CMAKE_SYSTEM_NAME}-${arch}")

# Yocto uses "arm" for all 32-bit Arm processors.
if(platform STREQUAL "Linux-armhf")
    set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
    check_cxx_source_compiles("
        #if __ARM_ARCH < 7 || !defined(__ARM_PCS_VFP)
        #error
        #endif" SLINT_PREBUILT_HAS_ARMV7_HARD_FLOAT)
    if(NOT SLINT_PREBUILT_HAS_ARMV7_HARD_FLOAT)
        set(platform "Linux-arm")
        set(arch "Arm without ARMv7 and hardware floating point")
    endif()
endif()

if(NOT DEFINED "package_${platform}" OR (WIN32 AND NOT MSVC))
    message(FATAL_ERROR
        "There is no pre-built Slint for ${CMAKE_SYSTEM_NAME} on ${arch} with ${CMAKE_CXX_COMPILER_ID}. "
        "Build Slint from source instead: https://docs.slint.dev/latest/docs/cpp/cmake#build-from-sources")
endif()

if(SLINT_PREBUILT_DEV)
    _slint_fetch(dev_package "${platform}" package_dir)
else()
    _slint_fetch(package "${platform}" package_dir)
endif()

# The packages for Linux on Arm come without the Slint compiler, and when cross-compiling,
# the one in the package doesn't run on the host.
# SlintConfig.cmake caches "download", an empty value, or the compiler that it downloaded.
# None of these is the user's choice, so check for them when configuring again.
string(FIND "${SLINT_COMPILER}" "${CMAKE_BINARY_DIR}/slint-prebuilt/" position)
if(position EQUAL 0)
    unset(SLINT_COMPILER CACHE)
endif()
if(NOT SLINT_COMPILER OR SLINT_COMPILER STREQUAL "download")
    _slint_normalize_arch("${CMAKE_HOST_SYSTEM_PROCESSOR}" host_arch)
    set(host_platform "${CMAKE_HOST_SYSTEM_NAME}-${host_arch}")
    file(GLOB package_compiler "${package_dir}/bin/slint-compiler*")
    if(DEFINED compiler_${host_platform} AND NOT (package_compiler AND host_platform STREQUAL platform))
        _slint_fetch(compiler "${host_platform}" compiler_dir)
        file(GLOB SLINT_COMPILER "${compiler_dir}/slint-compiler*")
    endif()
endif()

# find_package() depends on the toolchain file, on Slint_DIR in the cache, and on OVERRIDE_FIND_PACKAGE.
include("${package_dir}/lib/cmake/Slint/SlintConfig.cmake")

# Make the imported targets visible in the project that uses FetchContent.
foreach(target IN ITEMS Slint::Slint Slint::slint_cpp slint_cpp-shared slint_cpp-static)
    if(TARGET ${target})
        set_target_properties(${target} PROPERTIES IMPORTED_GLOBAL TRUE)
    endif()
endforeach()
