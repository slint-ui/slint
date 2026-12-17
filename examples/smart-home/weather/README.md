# Weather

Open this folder in Slint Visual Editor 1.20 or run `slint-viewer .` here. The canvas is 800 × 480.

The panel shows sample conditions. Edit the values on `Forecast` in `main.slint` to change the readings.

## How it works

`sky.slint` draws the background. `forecast.slint` lays out the readings and `sun-cloud.slint` layers the weather icon. Select `panel` in the main window to adjust the tint and backdrop blur.

Use a renderer that supports backdrop blur, such as Skia, to see the frosted effect. Other renderers may show sharp edges behind the translucent panel.
