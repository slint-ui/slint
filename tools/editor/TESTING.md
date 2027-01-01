# Test Best Practices

- Default to `headless-skia` for local automated tests.
  Use visible windows only for explicit manual checks or native window behavior.
- Test the real `slint-editor` from the current checkout; rebuild after Rust or editor-shell changes.
- Wait for observable state, never fixed delays: `wait_for_source` before input, `expect` for asserted state, and `SourceSnapshot.wait_for_applied` after edits.
  Bound waits and poll throughout negative-assertion observation periods.
- Reuse helpers in `ui_driver`, `canvas_interactions`, `gradient_interactions`, `inspector_interactions`, and `source_snapshot`.
  Never import another test module or duplicate interaction, synchronization, or coordinate logic.
- Share production validation and history paths for equivalent single-value, color, and batch edits.
  Cover stale targets and rejected edits.
- Use scoped, stable labels or IDs.
  Look elements up with `element()`: each read or action of the returned element runs its query again, so it follows replaced elements.
  Avoid layout-dependent screen coordinates.
- Exercise real pointer/keyboard input for gesture and focus contracts; assert observable behavior.
- Compare exact project source and applied preview; check atomic undo/redo and unchanged source after cancellation or rejection.
  Use `wait_for_source_change` when the saved bytes are not known in advance.
  It waits for preview application because in-place writes can produce non-empty torn reads.
- Isolate fixtures for independent, parallel runs; delete redundant setup or wrappers.
- Parameterize distinct behaviors instead of every combination of independent inputs.
  Cover each control, outcome, and boundary.
  Repeat combinations when their interaction exercises different behavior.
- Reproduce failures; never weaken assertions, add skips, or replace screenshot references merely to pass.
- Inspect renders for visual changes and account for logical-to-physical pixel scaling.
- Before committing editor code changes locally, run focused Rust and UI tests that cover the affected behavior.
  Report failures and remaining skips from those checks.
- Run `mise run ci:autofix:fix` and CI's strict Clippy check.
- Require the full Visual Editor Rust and UI suites to pass in [CI](../../.github/workflows/ci.yaml) before merging.

Build the UI test binary from the repository root:

```sh
SLINT_EMIT_DEBUG_INFO=1 SLINT_ENABLE_EXPERIMENTAL_FEATURES=interfaces,shadowable,closures,named-slots,match,custom-mouse-cursor,component-container,new-with-existing-window,testable,internal-types \
  cargo build --release --locked -p slint-editor --all-features --features slint/mcp
```

From `tools/editor/ui-tests`, pass the relevant test files or a `-k` filter to the runner.

```sh
SLINT_EDITOR_UI_TEST_BACKEND=headless-skia ./run-tests.sh tests/test_canvas_zoom.py
```

Set `SLINT_EDITOR_BINARY` when using a different build profile or output directory.
Use the Visual Editor CI job for current Rust test and lint commands.
Pass a test name filter to `cargo test` for a focused run.

## Benchmark frame times locally

Build the release editor as shown above and use the same machine and renderer for each comparison.
From `tools/editor/ui-tests`, run the suite or select specific tests:

```sh
./run-tests.sh --frame-times
./run-tests.sh --frame-times -k 'hover or reload'
```

The benchmark runs serially and opens windows with Winit and Skia.
The headless test backend only renders on snapshot requests.
On Linux without a display, use `SLINT_EDITOR_UI_TEST_BACKEND=winit-skia-software xvfb-run -a ./run-tests.sh --frame-times`.

Each sample measures active time from the start of the event-loop turn that requested a redraw until rendering finishes.
The clock excludes system-test screenshot work and waits for events, even when Winit delivers the redraw in a later turn.
Each attempt saves raw nanoseconds in `frame-times.ns` in its pytest temporary directory.
The summary excludes the first rendered frame of each attempt.

The summary reports the percentage of frames over 1/30 s across the initial run.
Each affected test runs once more with fresh fixtures.
Compare the slow frame counts and maximum durations for both attempts to spot repeatable delays.
Slow frames leave the exit status unchanged.
Functional failures in either attempt still fail the run.

## Retrying Assertions

Use element assertions for asynchronous element state:

```python
field = element(window, "Width", role=slint_testing.AccessibleRole.TextInput)
expect(field).to_have_value("240")
expect(query(window, "Progress")).to_be_hidden()
```

Each attempt reads the element again, and for a `query()`, looks up its only match again.
This lets the assertion survive an item-tree rebuild when the replacement has the same role, name, or ID.
Counting assertions (`to_be_visible()`, `to_be_hidden()`) need a `query()`, since an element can't count matches.

Use `expect.poll()` for state outside the element tree or state composed from several observations:

```python
expect.poll(
    lambda: target.is_file() and not source.exists(),
    message="renamed file exists and original is gone",
).to_equal(True)
```

Use `wait_until()` when the operation must return a value for later steps.
It's `slint_testing.wait_until()`: it calls the function until it returns a true value, and returns that value.
A result like `0`, `""`, or `[]` counts as not met yet, so compare such values instead of returning them.

Assertions and `wait_until()` retry with growing pauses of up to 200ms.
Don't wait for a state that lasts shorter than that, such as an animation in progress; wait for the state that follows it, or act while the earlier state holds.
Keep an ordinary `assert` when the result must be correct immediately.
An eventual assertion can hide a transient wrong value when immediacy is part of the contract.

`to_be_hidden()` proves that the testing query eventually has no match.
It doesn't prove that an element never appeared.
To observe a value throughout a time interval, assert it in a loop until the interval ends.

Visibility means discoverability through the testing query.
It doesn't prove that the element can receive pointer input or that another item doesn't cover it.

Assertion timeouts use seconds, matching `element()` and the existing UI-test helpers.
Failures distinguish a mismatched observation from a target that never became available.
