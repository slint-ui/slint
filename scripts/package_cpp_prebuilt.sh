#!/bin/bash -e
# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

if [ $# -lt 2 ]; then
    echo "usage: $0 path/to/slint-cpp-prebuilt.tar.gz Slint-cpp-*.tar.gz... slint-compiler-*.tar.gz..."
    echo
    echo "This creates a small archive for CMake's FetchContent."
    echo "Its CMakeLists.txt downloads the matching one of the given files from the GitHub release,"
    echo "and checks its hash."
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
list="$root/packages.cmake"

version=""
for file in "$@"; do
    name="$(basename "$file")"
    kind=package
    if [[ "$name" == Slint-cpp-dev-* ]]; then
        kind=dev_package
    fi
    case "$name" in
        Slint-cpp-*-Linux-x86_64.tar.gz) entry=${kind}_Linux-x86_64 ;;
        Slint-cpp-*-Linux-arm64.tar.gz) entry=${kind}_Linux-arm64 ;;
        Slint-cpp-*-Linux-armhf.tar.gz) entry=${kind}_Linux-armhf ;;
        Slint-cpp-*-Darwin-arm64.tar.gz) entry=${kind}_Darwin-arm64 ;;
        Slint-cpp-*-win64-MSVC-AMD64.tar.gz) entry=${kind}_Windows-x86_64 ;;
        Slint-cpp-*-win64-MSVC-ARM64.tar.gz) entry=${kind}_Windows-arm64 ;;
        slint-compiler-Linux-x86_64.tar.gz) entry=compiler_Linux-x86_64 ;;
        slint-compiler-Linux-aarch64.tar.gz) entry=compiler_Linux-arm64 ;;
        slint-compiler-Darwin-arm64.tar.gz) entry=compiler_Darwin-arm64 ;;
        slint-compiler-Windows-AMD64.tar.gz) entry=compiler_Windows-x86_64 ;;
        slint-compiler-Windows-ARM64.tar.gz) entry=compiler_Windows-arm64 ;;
        *)
            echo "$0: unknown platform: $file" >&2
            exit 1
            ;;
    esac
    if [[ "$name" =~ ^Slint-cpp-(dev-)?(nightly|[0-9]+\.[0-9]+\.[0-9]+)- ]]; then
        if [ -n "$version" ] && [ "$version" != "${BASH_REMATCH[2]}" ]; then
            echo "$0: $name isn't version $version" >&2
            exit 1
        fi
        version="${BASH_REMATCH[2]}"
    fi
    hash="$(cmake -E sha256sum "$file" | cut -d ' ' -f 1)"
    echo "set($entry \"$name\")" >> "$list"
    echo "set(${entry}_sha256 $hash)" >> "$list"
done

if [ -z "$version" ]; then
    echo "$0: no version in the names of the packages" >&2
    exit 1
fi
tag="$version"
if [ "$version" != nightly ]; then
    tag="v$version"
fi
echo "set(default_base_url \"https://github.com/slint-ui/slint/releases/download/$tag\")" >> "$list"

tar czf "$output" -C "$staging" slint-cpp-prebuilt
