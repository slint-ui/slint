# Visual Editor Agent Notes

Do not add `ChangeLog:` commit trailers unless the user explicitly requests them.

Read [Test Best Practices](TESTING.md) before changing or running Visual Editor tests.
Follow the additional UI guidance in [ui/AGENTS.md](ui/AGENTS.md) when editing the editor shell.

## Editor Host and Preview

Treat the editor host and the preview as separate processes, even when the standalone Visual Editor runs them in one process.
Use the [live-preview protocol](../../docs/development/lsp-architecture.md#live-preview) for all requests and state updates between them.
Each side owns its state. Only the editor accesses the file system directly. Only the preview updates its UI.
For example, the preview requests a file rename, the host editor applies it to disk, and the preview updates its file tree from the resulting file changes the editor reports.

Direct filesystem access in `preview/ui/file_tree.rs` violates this boundary and needs a future fix, so never follow its example.

## Performing Edits

The core feature of the visual editor is to modify Slint code from its UI.

To perform such an edit, use the following code paths:

1. Preview the change immediately using debug hooks if possible (see Editing Properties)
2. Use `workspace_edit::send` from the Preview to the Host (see ./preview/workspace_edit.rs)
    * Set the test_edit flag unless you can guarantee that the edit cannot leave the Slint source in an error state by construction.
3. If you need to update anything **after** the edit was made, use `workspace_edit::send_with_post_edit` with a `PostEdit` and `callback`.
    * If this is not sufficient for the behavior the user asks for flag it for discussion!
    * Do not add workarounds to react to edit outcomes in other ways without explicit user discussion and authorization!

Keep controls visible and visually unchanged while a workspace edit is pending.
Disable input until the preview is ready, even if that means ignoring a quick second edit.
This avoids flicker during reloads.

## Property Inspector Architecture and Workflow

### Property Classification and Editor Selection

**Rust decides whether the inspector can edit a binding as a value.**
Slint uses `Properties.editor-property-value-data(name)` to select the editor and display the value.
Reuse the same `PropertyValue` for both decisions.
It reflects the active edit while one is in progress and the source binding otherwise.

| Field | Meaning |
| --- | --- |
| `is-expression` | Show an expression chip when true and a value editor when false. |
| `value-type` | The underlying property type, even when the inspector shows a chip. |
| `value-resolved` | Whether evaluation produced a value. |

For example, `root.width` can resolve to `100px` and still require an expression chip.
Editing it as a number would replace the binding.
In Slint, never use source text, type, or evaluation success to decide whether to show an expression chip.

When the inspector shows the wrong editor, check the `PropertyValue` it receives first.

- If the source classification is wrong, fix `map_property_to_ui()` or its helpers in [property_view.rs](preview/ui/property_view.rs).
  Cover the case in the `inspector_property_values` test table.
- If the classification is wrong only during an edit, check how the Rust debug hook supplies the override.
- If the classification is correct, fix the Slint component that consumes it.
- If the UI needs information that `PropertyValue` lacks, extend the shared API.

When adding support for a new binding form, update the Rust classification and the Slint editor together.
Use the Visual Editor's editing requirements to decide which behavior to keep from the LSP live preview.

### Editing Properties

In order to provide instant feedback without updating the Slint source and waiting for a reload, the editor should use this workflow when editing properties:

1. Apply immediate changes using the Slint debug hooks
    - Use `Properties.inspector-preview(name, value)` with a `PropertyEditValue` to stage and preview each property change.
    - This shows the value in the runtime immediately as-if the value had been set in the source
    - Should be used e.g. while dragging a slider
2. Commit the value to source once the user interaction ends
    - Use `Properties.inspector-commit()` when the interaction ends to commit all staged changes together.
    - The backend compares them with source, so callers do not need their own equality checks.
    - After the source edit arrives, the preview will reload, the debug hook will clear and the actual source value will be set.
    - Use `Properties.inspector-cancel()` to discard the staged changes and restore the previous overrides.

If you need to display a property value using a different API, explain why and ask the user how to proceed.

**Without explicit approval, DO NOT:**

- Fall back to the runtime value
- Try to track the pending edit in the Slint UI
- Track the WorkspaceEdit through the source-edit cycle.
    - After the source edit completes, the debug hooks will clear and the property inspector will show the source values again.
    - The editor must not anticipate any particular source edit. It must always react to the source as it is on disk. The source is authoritative.

### Property APIs

- Use `Properties.editor-property-value-data(name)` for both `is-expression` and the displayed value.
  For geometry fields, use it for `is-expression` and keep reading coordinates and dimensions from the selection geometry APIs.
- Use `Properties.hooked-property-value-data(hook-name, fallback)` when hook and source names differ or a custom fallback is needed.
  It returns the active debug-hook override, otherwise the supplied fallback.
- Use `Properties.source-property-value-data(name, fallback)` only when you need the authored source independent of pending edits,
  such as translation context, original units, binding presence, or comparisons before submitting edits.
- Use `Properties.runtime-property-value-data(name, fallback)` only when the actual running value is required, such as matching rendered text.
  It includes active debug hooks; wrapping it in another hook lookup is redundant.
