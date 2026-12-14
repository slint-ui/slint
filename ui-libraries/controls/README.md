# Reusable Controls

**The controls API is experimental and may change without notice.**

Import behavior components and slot surfaces from [`headless.slint`](headless.slint) when supplying your own visuals.
These controls require experimental Slint features for interfaces and typed slots.
See the [Basic Controls guide](BASIC.md) for the styled controls used in the gallery.

## Custom Visuals

Headless controls supply state, input handling, and accessibility.
Supply the visuals through slots.

```slint
import { CheckBoxBase } from "headless.slint";

export component App inherits Window {
    choice := CheckBoxBase {
        text: "Show guides";
        spacing: 8px;
        content << HorizontalLayout {
            spacing: choice.spacing;
            cross-axis-alignment: center;
            Rectangle {
                width: 18px;
                height: 18px;
                background: choice.checked ? #2563eb : transparent;
                border-color: #2563eb;
                border-width: 1px;
            }
            Text { text: choice.text; }
        }
    }
}
```

Replace default visuals in inherited untyped slots with `<<`.
Use the `content` slot to arrange custom visuals in ButtonBase, CheckBoxBase, and SwitchBase.
The [API reference](API.md) lists each base's slots and required geometry inputs.

## Gallery

Run the [reusable controls gallery](examples/controls.slint) from the repository root to compare styled controls and custom slot visuals.

```sh
cargo run -p slint-viewer -- --auto-reload ui-libraries/controls/examples
```

Styled control pages provide size and disabled settings for previews, and the gallery supports light and dark palettes.
The gallery uses [preview components](examples/preview_controls.slint) to size the styled controls.
Headless examples keep their custom dimensions.
The Button page shows defaults, direct adjustments, reusable application defaults, and custom visuals through slots.
Its customization examples keep their own dimensions independently of the preview size selector.
Every control page demonstrates custom visuals through slots.
