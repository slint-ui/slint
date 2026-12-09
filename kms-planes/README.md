# KMS Planes Tooling

Tools for developing multi-plane rendering in the linuxkms backend.
This directory lives only on `simon/layers` and never goes into a pull request.

## Environment

`environment-setup.sh` is the cloud environment's setup script.
It builds a User-Mode Linux 6.18 kernel with VKMS into `/opt/kms-uml/linux`,
patched to keep the last frame it composed in debugfs,
and to give overlay planes the `alpha` and `pixel blend mode` properties.
It also installs two commands:

- `run-in-kms CMD...` boots the kernel and runs `CMD` as root with `/dev/dri/card0`.
  VKMS has one primary plane, 8 overlay planes and a cursor plane.
- `kms-frame OUT.ppm` saves the frame VKMS composed.
  Run it inside `run-in-kms`, while the app shows the frame.

## Door Harness

`door-harness` runs the home-automation demo with Skia over dma-buf,
with a fixed date and time and a settable door position.
Its doors' position animates, so display planes can show them.

```bash
kms-planes/door-harness/prepare.sh
```

```bash
SLINT_ENABLE_EXPERIMENTAL_FEATURES=display-planes cargo build --release --manifest-path kms-planes/door-harness/Cargo.toml --target-dir target
```

Capture the frames VKMS composes at fixed door positions, from closed (0) to open (1):

```bash
SLINT_WGPU_CPU=1 DOOR_STEPS="0 0.01 0.05 0.1 0.25 0.5 0.75 0.9 1" OUT_DIR=$PWD/out run-in-kms target/release/door-harness
```

Play the opening animation, slowed down ten times:

```bash
SLINT_WGPU_CPU=1 SLINT_SLOW_ANIMATIONS=10 SLINT_SKIA_PARTIAL_RENDERING=log DOOR_ANIMATE=1 run-in-kms target/release/door-harness
```

`SLINT_SKIA_PARTIAL_RENDERING=log` prints the share of the screen each frame repaints.
Add `DOOR_REDRAW=<seconds>` to change the clock that long after the opening starts, and four more times a quarter of a second apart.
The frames that follow show when plane buffers are freed.

To compare frames with planes and without, build the harness once more without the experimental feature.

For frame times, set `SLINT_KMS_PLANES_LOG`, described in [Plane Diagnostics](#plane-diagnostics).

Timings only compare runs with each other:
the guest has one CPU, and its CPU time comes in 10 ms steps.

## Plane Diagnostics

These work in any application, on hardware too.
Set `SLINT_KMS_PLANES_LOG` when running a program that renders over dma-buf:

- `frames`: a line per frame.
- `summary`: a line every 5 seconds, with the means and maxima over that time.

A frame line gives the frame's wall and process CPU time, whether the window was drawn,
and the time taken by the scan for candidates, the choice of planes, and showing and painting the layers.
It then counts the layers promoted to planes and demoted from them, and the megabytes of plane buffers.
Each candidate follows as `[C][*](+|-|x)[r](x,y wxh)[&(x,y wxh)][<n][^(x,y wxh)]`:

- `C`: it has `cache-rendering-hint`.
- `*`: it counts as moving. A small one doesn't, nor, until it stops, one whose plane rendered it in 3 frames in a row.
- `+` or `-`: it's on a plane or not.
- `x`: it's not, since the window paints over it.
- `r`: it was painted again this frame.
- `&(x,y wxh)`: the part that a clip or the window's edges let through.
- `<n`: it's inside candidate `n`, counting from 0.
- `^(x,y wxh)`: for a covered candidate, the bounds of what the window paints after it.

To list the elements whose position can animate, set `SLINT_DEBUG_ANIMATES_POSITION=1` when compiling `.slint` files
with `SLINT_ENABLE_EXPERIMENTAL_FEATURES=display-planes`.
The compiler then warns at each of them, and says whether it stays in the window because its size can animate too.

## Pointer

`mouse.py` creates a mouse with uinput and moves it at given times, in milliseconds after it starts.
`"3000:-10:-10 3500:4:4"` moves it 10 pixels up and left after 3 s, and back by 4 after 3.5 s.
libinput accelerates the moves, and the pointer starts in the middle of the screen.

The app needs Slint's `backend-linuxkms-libinput` feature,
and libinput needs udev running in the guest:

```bash
SLINT_WGPU_CPU=1 run-in-kms sh -c "/usr/lib/systemd/systemd-udevd --daemon; python3 kms-planes/mouse.py '3000:-10:-10' & sleep 1; APP & sleep 5; kms-frame out.ppm; wait"
```

VKMS's cursor plane shows the cursor.
To have the window draw it instead, turn the plane off with `KMS_KERNEL_ARGS=vkms.enable_cursor=0`.

## Overlay Test

`overlays_show_above_the_primary_plane` in the linuxkms backend shows two overlays
cropped at the screen edges.
It's ignored by default, since it needs a KMS device no display server uses.

```bash
cargo test -p i-slint-backend-linuxkms --features renderer-skia-vulkan --no-run
```

Run the test binary that prints inside the guest.
`SLINT_KMS_TEST_HOLD_SECS` keeps the frame on screen, so `kms-frame` can capture it:

```bash
SLINT_WGPU_CPU=1 SLINT_KMS_TEST_HOLD_SECS=6 run-in-kms sh -c "target/debug/deps/i_slint_backend_linuxkms-<hash> --ignored overlays_show & sleep 4; kms-frame out.ppm; wait"
```
