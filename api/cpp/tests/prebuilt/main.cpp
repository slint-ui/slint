// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#include "app.h"
#include <slint-testing.h>
#include <string_view>

int main(int argc, char **argv)
{
    // For connecting to the MCP server
    if (argc > 1 && std::string_view(argv[1]) == "--run") {
        App::create()->run();
        return 0;
    }

    // Works without a display
    slint::testing::init();

    auto app = App::create();
    app->global<Logic>().set_value(21);
    return app->global<Logic>().get_doubled() == 42 ? 0 : 1;
}
