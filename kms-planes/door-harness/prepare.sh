#!/bin/sh
# Copies the home-automation UI into ui/ and applies doors-harness.patch to the copy.
set -e
cd "$(dirname "$0")"
rm -rf ui
cp -rL ../../demos/home-automation/ui ui
patch -s -p4 -d ui < doors-harness.patch
