// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

#define CATCH_CONFIG_MAIN
#include "catch2/catch_all.hpp"

#include <slint.h>
#include <thread>

#include <slint-interpreter.h>

TEST_CASE("Basic Window Visibility")
{
    using namespace slint::interpreter;
    using namespace slint;

    ComponentCompiler compiler;
    auto comp_def = compiler.build_from_source(R"(
        export component App inherits Window {
        }
    )",
                                               "");
    REQUIRE(comp_def.has_value());
    auto instance = comp_def->create();
    REQUIRE(instance->window().is_visible() == false);
    instance->show();
    REQUIRE(instance->window().is_visible() == true);
    instance->hide();
    REQUIRE(instance->window().is_visible() == false);
    instance->window().show();
    REQUIRE(instance->window().is_visible() == true);
    instance->window().hide();
    REQUIRE(instance->window().is_visible() == false);
}

TEST_CASE("Window shown with a parent")
{
    using namespace slint::interpreter;
    using namespace slint;

    ComponentCompiler compiler;
    auto comp_def = compiler.build_from_source(R"(
        export component App inherits Window {
        }
    )",
                                               "");
    REQUIRE(comp_def.has_value());
    auto parent = comp_def->create();
    auto child = comp_def->create();
    parent->show();
    REQUIRE(child->window().show_with_options(WindowOptions().with_parent(parent->window())));
    REQUIRE(child->window().is_visible());
    REQUIRE(!child->window().show_with_options(WindowOptions().with_parent(parent->window())));
    parent->hide();
    REQUIRE(!child->window().is_visible());
}

TEST_CASE("Window options with a parent that no longer exists")
{
    using namespace slint::interpreter;
    using namespace slint;

    ComponentCompiler compiler;
    auto comp_def = compiler.build_from_source(R"(
        export component App inherits Window {
        }
    )",
                                               "");
    REQUIRE(comp_def.has_value());
    std::optional<WindowOptions> options;
    {
        auto parent = comp_def->create();
        options = WindowOptions().with_parent(parent->window());
    }
    auto child = comp_def->create();
    REQUIRE(child->window().show_with_options(WindowOptions(*options)));
    REQUIRE(child->window().is_visible());
    child->hide();
}

TEST_CASE("Window Scale Factory Existence")
{
    using namespace slint::interpreter;
    using namespace slint;

    ComponentCompiler compiler;
    auto comp_def = compiler.build_from_source(R"(
        export component App inherits Window {
        }
    )",
                                               "");
    REQUIRE(comp_def.has_value());
    auto instance = comp_def->create();
    REQUIRE(instance->window().scale_factor() > 0);
}
