# Bedroom blinds

Open this folder in Slint Visual Editor 1.20 or run `slint-viewer .` here. The canvas is 800 × 480.

Tap the up or down arrow to move the blinds. Tap the square to stop them. The timer in `main.slint` stops automatically at each end.

## How it works

`blind-preview.slint` draws ten copies of one slat and clips the stack to the window. `motion-button.slint` wraps a Basic `Button` in a circle that casts a shadow.

Set `opening` between 0 and 100 for a different starting position. A longer timer interval slows the movement.
