// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#include "app.h"

int main()
{
    auto app = App::create();
    app->global<Logic>().set_value(21);
    return app->global<Logic>().get_doubled() == 42 ? 0 : 1;
}
