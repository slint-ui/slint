#!/bin/sh
# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# Run the script, translate, run the script again

cd "$(dirname "$0")"

find ui -name \*.slint | xargs cargo run -p slint-tr-extractor -- -d slint-editor -o slint-editor.pot

for po in lang/*/LC_MESSAGES
    do msgmerge $po/slint-editor.po slint-editor.pot -o $po/slint-editor.po
done
