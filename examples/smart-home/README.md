# Smart home starters

Open any one of the six folders in Slint Visual Editor 1.20. Each project has its own 800 × 480 canvas, components and icons. Open the project folder so Slint loads its library paths and experimental features.

| Project | Try this |
| --- | --- |
| [Weather](weather/README.md) | Adjust the glass panel over the sky. |
| [Thermostat](thermostat/README.md) | Change the target temperature. |
| [Bedside light](bedside-light/README.md) | Drag the brightness slider. |
| [Bedroom blinds](blinds/README.md) | Start and stop the slats. |
| [Home scenes](home-scenes/README.md) | Switch between raised and flat tiles. |
| [Night clock](night-clock/README.md) | Toggle the alarm indicator. |

## Preview light and dark themes

Use the sun and moon buttons in the Visual Editor toolbar to switch the canvas between light and dark.
Each project's `components/theme.slint` reads `Palette.color-scheme` and defines the colors and gradients for both modes.
The five interactive projects also use `BasicThemeProvider` to match their Basic controls to the same scheme.

To compare both themes in Slint Viewer, run these commands from this directory.

```sh
slint-viewer --style fluent-light thermostat
slint-viewer --style fluent-dark thermostat
```

## Editing a project

Start with `main.slint` for the screen layout and demo state. Open a file in `components/` to change a control or illustration. The controls import `Button`, `Switch` and `Slider` from `@basic`. Basic supplies the interaction logic through Headless. Weather uses graphics and text only.

The five interactive projects share Basic and Headless from this Slint checkout.
Each `slint-project.json` maps `@basic` to `../../../tools/headless/basic.slint` and enables the same experimental features as the Basic gallery.
If you move a project outside the repository, point `library-paths.basic` to `tools/headless/basic.slint` in your Slint checkout.
Keep project-specific controls in `components/`.

Use the inspector for literal values such as corner radii and gradient stops. Edit expressions, callbacks and timers in the Slint source. Run the preview to interact with the controls. The demos use local state and sample data. They need no network, hardware or application backend.

Use a 1.20 build of Slint Viewer for all six projects. The weather and night clock use `backdrop-blur`, which requires a supporting renderer for the frosted look.

```sh
slint-viewer thermostat
slint-viewer --check weather
```
