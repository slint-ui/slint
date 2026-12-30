#!/bin/bash -e
# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

if [ $# -lt 2 ]; then
    echo "usage: $0 path/to/slint-cpp-prebuilt.tar.gz Slint-cpp-*.tar.gz... [slint-compiler-Linux-aarch64.tar.gz]"
    echo
    echo "This combines the C++ binary packages of several platforms into one archive"
    echo "for CMake's FetchContent. Its CMakeLists.txt picks the matching package."
    exit 1
fi

output="$1"
shift
source_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
root="$staging/slint-cpp-prebuilt"
mkdir "$root"
cp "$source_dir/api/cpp/cmake/prebuilt/CMakeLists.txt" "$root/"

for package in "$@"; do
    case "$(basename "$package")" in
        # The cross-compiled package for arm64 comes without the compiler.
        slint-compiler-Linux-aarch64.tar.gz)
            mkdir -p "$root/Linux-arm64/bin"
            tar xzf "$package" -C "$root/Linux-arm64/bin"
            continue
            ;;
        *-Linux-x86_64.tar.gz) platform=Linux-x86_64 ;;
        *-Linux-arm64.tar.gz) platform=Linux-arm64 ;;
        *-Linux-armhf.tar.gz) platform=Linux-armhf ;;
        *-Darwin-arm64.tar.gz) platform=Darwin-arm64 ;;
        *-win64-MSVC-AMD64.tar.gz) platform=Windows-x86_64 ;;
        *-win64-MSVC-ARM64.tar.gz) platform=Windows-arm64 ;;
        *)
            echo "$0: unknown platform: $package" >&2
            exit 1
            ;;
    esac
    mkdir -p "$root/$platform"
    tar xzf "$package" -C "$root/$platform" --strip-components=1
done

tar czf "$output" -C "$staging" slint-cpp-prebuilt
