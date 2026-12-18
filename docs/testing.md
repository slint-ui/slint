# Slint tests

This document describes the testing infrastructure of Slint.

## Workspace layout

Most of the test crates below (`test-driver-*`, `doctests`, `test-driver-screenshots`)
live in the separate `tests/` Cargo workspace, not the root workspace. Running their
`cargo test -p <crate>` commands from the repository root requires
`--manifest-path tests/Cargo.toml`, as shown below. `tests/run_tests.sh` already passes
this for you, so prefer it when it covers your driver (see the Rust driver section).

## Where to Put a Test

Place a test by the code it checks, not where it's easiest to write.
Use the first place that fits:

1. Diagnostics: `internal/compiler/tests/syntax/`.
   Every diagnostic of the file is checked, so a missing warning is pinned too.
   Use `//edition:` for edition-dependent behavior,
   and `//experimental: none` to disable the experimental features.
2. Language and runtime behavior, including core behavior on a compiled component: `tests/cases/`.
   All generators and the interpreter run it on the testing backend.
   Live-preview mode also runs the `rust` and `cpp` blocks on the interpreter.
   A `rust` block can use internal APIs of `i_slint_core` and `slint_testing`,
   and a custom `Platform` through `SlintContext::new` and `new_with_context`.
   Add `rust`, `cpp`, and `js` blocks where the API allows.
   Add a `python` block only to test values, models, or callbacks crossing the API.
3. Rendering: `tests/screenshots/cases/`.
   A check a reference image can't express, such as a change between frames: `tests/renderers/tests/cases/`.
   When all renderers share the checked code, such as text layout, run the check on one renderer.
4. Windowing behavior shared by all backends, such as windows, popups, menus, and the event loop:
   `tests/backends/tests/cases/`.
5. One crate's own code: its unit tests or `tests/`.
   A test of another crate's code belongs to that crate.
6. Public Rust API the places above can't reach, such as `slint!`, async runtimes, or a custom global `Platform`:
   `api/rs/slint/tests/`.

Extend an existing test before adding one.
Add a `#[test]` to `tests/driver/` or `tests/screenshots/` only to test the driver itself.

## Syntax tests

The syntax tests check that the compiler shows the right error messages in case of error.

The syntax tests are located in [internal/compiler/tests/syntax/](../internal/compiler/tests/syntax/) and it's driven by the
[`syntax_tests.rs`](../internal/compiler/tests/syntax_tests.rs) file. More info in the comments of that file.

In summary, each .slint file has comments with `> <error` like so:

```ignore
foo bar
//  > <error{parse error}
```

Meaning that there must be an error on the line above spanning `bar`, as indicated by the `>` and `<` arrows.

The diagnostic's help is a `help{…}` line after it.
Each suggestion of the help is a `suggestion{…}` line after that, spanning the code that the suggestion replaces:

```ignore
    with: 10px;
//  >  <error{Unknown property with in Rectangle}
//  help{Did you mean 'width'?}
//  >  <suggestion{width}
```

Ideally, each error message must be tested like so.

The syntax test can be run alone with

```sh
cargo test -p i-slint-compiler --features display-diagnostics --test syntax_tests
```

In order to update the failing tests, set the `SLINT_SYNTAX_TEST_UPDATE` environment variable to `1`.
```sh
SLINT_SYNTAX_TEST_UPDATE=1 cargo test -p i-slint-compiler --test syntax_tests
```
This will change the comments to add the error of the expected messages


## Driver tests

These tests make sure that features in .slint behave as expected.
All the .slint files in the sub directories will be tested by the drivers with the different
language frontends.

The `.slint` code contains a comment with some block of code which is extracted by the relevant driver.
Only the interpreter driver evaluates the `test` property by itself.
The rust, C++ and Node drivers run the `rust`, `cpp` or `js` block in that comment.
A case without the block still compiles on those drivers, asserts nothing, and the suite reports success.
Copy the block from a neighboring case.

A `//edition: 1.18` line compiles the case with that edition instead of the current one.
The syntax tests read this line too.

`tests/run_tests.sh <rust|cpp|interpreter|python|nodejs> [<filter>]` is the convenient entry
point for all five drivers below and passes `--manifest-path tests/Cargo.toml` for you; the
`cargo test -p test-driver-*` commands shown per driver are the equivalent direct invocations.

### Interpreter test

The interpreter test is the faster test to compile and run. It tests the compiler and the eval feature
as run by the viewer or such. It can be run like so:

```
cargo test --manifest-path tests/Cargo.toml -p test-driver-interpreter --
```

You can add an argument to test only for particular tests.

If the last component in the file includes a public `bool` property named `test` (declared
`out` or `in-out`), the test will verify that its value is `true`. A `private` (the default)
or `in` property is invisible to the driver, so the test passes vacuously without actually
checking anything.

example:

```slint
export component Foo inherits Rectangle {
   // test would fail if that property was false
   in-out property <bool> test: 1 + 1 == 2;
}
```

For a layout case, see [Writing a layout test case](development/layout-system.md#writing-a-layout-test-case).

### Rust driver

The rust driver will compile each snippet of code and put it in a `slint!` macro in its own module
In addition, if there are ```` ```rust ```` blocks in a comment, they are extracted into a `#[test]`
function in the same module. This is useful to test the rust api.
A name after the language, as in ```` ```rust escape_closes_popup ````, names that function.
The C++ and Node drivers print the name before running the block.
The `SLINT_TEST_FILTER` environment variable can be set while building to only build the tests
that matches the filter.
Example: to run all the layout tests:

```
SLINT_TEST_FILTER=layout cargo test --manifest-path tests/Cargo.toml -p test-driver-rust
```
or
```
tests/run_tests.sh rust layout
```

The test cases in `tests/cases/widgets` run once per widget style.
Set `SLINT_TEST_STYLES` to a comma-separated list of styles to only run them with these styles.
The build fails for an unknown style name. `qt` is skipped where Qt isn't available.
This works for every driver.
Example: to run the widget tests with the Fluent style only:

```
SLINT_TEST_FILTER=widgets SLINT_TEST_STYLES=fluent cargo test --manifest-path tests/Cargo.toml -p test-driver-rust
```

Instead of putting everything in a slint! macro, it's possible to tell the driver to do the
compilation in the build.rs, with the build-time feature:

```
SLINT_TEST_FILTER=layout cargo test --manifest-path tests/Cargo.toml -p test-driver-rust --features build-time
```
or
```
tests/run_tests.sh rust layout --features build-time
```

With the build-time feature, set `SLINT_TEST_DETERMINISTIC_OUTPUT=1` to also check that compiling each test case twice generates the same code.

### C++ driver

The C++ test driver will take each .slint and generate a .h for it. It will also generate a .cpp that
includes it, and add the ```` ```cpp ```` block in the main function.
Each program is compiled separately. And then run.

Some macro like `assert_eq` are defined to look similar to the rust equivalent.

It builds the Slint C++ library itself (see [building.md](./building.md#c-tests)):

```
cargo test --manifest-path tests/Cargo.toml -p test-driver-cpp --
```

Note that there are also C++ unit tests that can be run by CMake

### Node driver

This is used to test the NodeJS API. It takes the ```` ```js ```` blocks in comment and make .js file
with it that loads the .slint and runs node with it.
Each test is run in a different node process.

```
cargo test --manifest-path tests/Cargo.toml -p test-driver-nodejs
```

### TypeScript driver

This tests the TypeScript declarations that the compiler generates for the NodeJS API.
It compares them with the ```` ```d.ts ```` block in comment, if there's one,
and type checks the declarations of every test with `tsc`.
A ```` ```ts ```` block is type checked against the declarations of its file, without running it:
`slint` is the `.slint` file and `slintlib` is `slint-ui`, like in the ```` ```js ```` blocks.

```
cargo test --manifest-path tests/Cargo.toml -p test-driver-typescript
```

### Python driver

This is used to test the Python API. It compiles each `.slint` file with `OutputFormat::Python`,
then runs the generated `.py` file as a subprocess via `uv run`, which loads the `slint` Python
module and re-compiles the source using `slint-interpreter`.
It runs the ```` ```python ```` blocks of the file, or checks the `test` property if there are none.

```
cargo test -p test-driver-python
```

See [docs/development/python-tests.md](development/python-tests.md) for the full picture,
including how to rebuild `slint-python` after making changes.

### .NET driver

This is used to test the C# code generator and the .NET bindings.
It compiles each `.slint` file with `OutputFormat::CSharp`, builds the generated code of all cases into one runner,
then runs each case in its own process, which creates every exported component and checks its `test` property.
It then runs the ```` ```csharp ```` blocks in comment, which use `Assert` from MSTest,
and `Slint.Testing` to simulate clicks, keys, and time.
A generated class keeps the untyped `ComponentInstance` in `Instance`, which `Slint.Testing` takes.
It needs the .NET 10 SDK.

```
cargo test --manifest-path tests/Cargo.toml -p test-driver-dotnet
```

See [docs/development/dotnet-bindings.md](development/dotnet-bindings.md) for the bindings themselves.

## Screenshot tests

This is used to test renderer backends. It supports the `SoftwareRenderer` (with and without
embedded assets) and the Skia renderer, selected via the `software`, `software-embed-assets`,
and `skia` Cargo features (all enabled by default). Each `.slint` file in
`tests/screenshots/cases` will be loaded, rendered with each enabled renderer, and the results
will be compared to the reference images in the matching `tests/screenshots/references/<renderer>`
sub-directory.

To generate references images for all test files in `tests/screenshots/cases` run:

```
SLINT_CREATE_SCREENSHOTS=1 cargo test --manifest-path tests/Cargo.toml -p test-driver-screenshots
```

To start the tests run and compare images:

```
cargo test --manifest-path tests/Cargo.toml -p test-driver-screenshots
```

## Backend Tests

`tests/backends/tests/cases/` runs once per windowing backend, one process per test.
Use it only for behavior the testing backend can't show.

```
cargo test --manifest-path tests/Cargo.toml -p test-backends
```

## Renderer Tests

`tests/renderers/tests/cases/` runs once per renderer, in a window that renders offscreen.
The FemtoVG cases pass without rendering on a machine without a WGPU adapter,
unless `SLINT_TEST_REQUIRE_WGPU` is set.

```
cargo test --manifest-path tests/Cargo.toml -p test-renderers --all-features
```

## Embedded MCP Server

The testing backend includes an embedded MCP (Model Context Protocol) server that allows
AI coding tools (e.g. Claude Code) to inspect and interact with a running Slint application
in real time. Enable the `mcp` Cargo feature on the `slint` crate and set
`SLINT_MCP_PORT` to start the server.

See the [testing backend README](../internal/backends/testing/README.md) for usage instructions
and [docs/development/mcp-server.md](development/mcp-server.md) for architecture details.

## Doctests

```
cargo test --manifest-path tests/Cargo.toml -p doctests
```

The doctests extract the ```` ```slint ```` snippets from the files in the docs folder and make sure
they can be built without errors.
