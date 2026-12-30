#!/bin/bash -e
# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

# cSpell: ignore codesign codesigning notarytool plutil

if [ $# -ne 1 ]; then
    echo "usage: $0 path/to/Slint-cpp-*-Darwin-arm64.tar.gz"
    echo
    echo "This signs the library and the compiler in the package, notarizes them,"
    echo "and replaces the package."
    exit 1
fi

for name in MACOS_CERTIFICATE_BASE64 MACOS_CERTIFICATE_PASSWORD MACOS_KEYCHAIN_PASSWORD \
    MACOS_DEVELOPER_ID NOTARY_API_KEY_BASE64 NOTARY_API_KEY_ID NOTARY_ISSUER_ID; do
    [ -n "${!name}" ] || { echo "$0: $name is not set" >&2; exit 1; }
done

package="$1"
work="$(mktemp -d)"
keychain="$work/signing.keychain-db"
trap 'security delete-keychain "$keychain" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

printf "%s" "$MACOS_CERTIFICATE_BASE64" | base64 --decode -o "$work/certificate.p12"
printf "%s" "$NOTARY_API_KEY_BASE64" | base64 --decode -o "$work/notary.p8"
security create-keychain -p "$MACOS_KEYCHAIN_PASSWORD" "$keychain"
security unlock-keychain -p "$MACOS_KEYCHAIN_PASSWORD" "$keychain"
security import "$work/certificate.p12" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign -f pkcs12 -k "$keychain"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$MACOS_KEYCHAIN_PASSWORD" "$keychain" >/dev/null
security default-keychain -s "$keychain"

mkdir "$work/package"
tar xzf "$package" -C "$work/package"
binaries=("$work"/package/*/lib/libslint_cpp.dylib "$work"/package/*/bin/slint-compiler)
codesign --force --options runtime --timestamp --sign "$MACOS_DEVELOPER_ID" "${binaries[@]}"
codesign --verify --strict --verbose=2 "${binaries[@]}"

# Apple takes a ZIP file. A ticket can't be stapled to single binaries, so macOS looks it up online.
ditto -c -k "$work/package" "$work/notary.zip"
xcrun notarytool submit "$work/notary.zip" --key "$work/notary.p8" --key-id "$NOTARY_API_KEY_ID" \
    --issuer "$NOTARY_ISSUER_ID" --wait --output-format json >"$work/result.json"
cat "$work/result.json"
if [ "$(plutil -extract status raw -o - "$work/result.json")" != "Accepted" ]; then
    xcrun notarytool log "$(plutil -extract id raw -o - "$work/result.json")" --key "$work/notary.p8" \
        --key-id "$NOTARY_API_KEY_ID" --issuer "$NOTARY_ISSUER_ID" || true
    exit 1
fi

tar czf "$package" -C "$work/package" "$(ls "$work/package")"
