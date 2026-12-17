# Home scenes

Open this folder in Slint Visual Editor 1.20 or run `slint-viewer .` here. The canvas is 800 × 480.

Choose Morning, Relax or Sleep. Open the gear to compare soft shadows with a flat tile style. Close the settings view with the × button.

## How it works

`scene-tile.slint` uses the Basic `Button` content slot to stack the icon above the text. `settings-button.slint` uses the same button with a single icon.

The selected scene lives in `main.slint`. Selection only changes the local preview.
