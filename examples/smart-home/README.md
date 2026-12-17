# Smart home starters

Open any one of the six folders in Slint Visual Editor 1.20. Each folder is a complete 800 × 480 project with its own local components and icons. Copy the entire folder when starting a new project.

| Project | Try this |
| --- | --- |
| [Weather](weather/README.md) | Adjust the glass panel over the sky. |
| [Thermostat](thermostat/README.md) | Change the target temperature. |
| [Bedside light](bedside-light/README.md) | Drag the brightness slider. |
| [Bedroom blinds](blinds/README.md) | Start and stop the slats. |
| [Home scenes](home-scenes/README.md) | Switch between raised and flat tiles. |
| [Night clock](night-clock/README.md) | Toggle the alarm indicator. |

## Editing a project

Start with `main.slint` for the screen layout and demo state. Open a file in `components/` to change a control or illustration. The two projects with switches each include their own copy of the switch so they work independently.

Use the inspector for literal values such as corner radii and gradient stops. Edit expressions, callbacks and timers in the Slint source. Run the preview to interact with the controls. The demos use local state and sample data. They need no network, hardware or application backend.

Use a 1.20 build of Slint Viewer for all six projects. The weather and night clock use `backdrop-blur`, which requires a supporting renderer for the frosted look.

```sh
slint-viewer thermostat
slint-viewer --check weather
```
