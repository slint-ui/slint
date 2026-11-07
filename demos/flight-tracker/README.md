<!-- cSpell: ignore earthdata ESDIS GIBS lavapipe -->

# Slint Flight Tracker

Follow a flight across a globe of the earth, like on the moving map of an airplane's entertainment system.
wgpu renders the globe and the flight's route, and Slint draws the aircraft, the airports, the city names, and the panels with the flight's details on top.
The globe shows the day and night sides as they are right now, with the lights of the cities on the night side.

The demo opens with the camera rising from the night side until the sun comes up over the horizon.
It does so where the sun rises or sets over the lights of cities.
At the hours of the day at which it finds too few of them, the demo's sun is an hour or two ahead of the real one or behind it.
A click or tap skips that.
Then the globe shrinks to its place beside the planner, where it floats over a pattern that Slint draws.
The globe turns slowly, and shows the route of the flight you pick as it comes around.
Take off, and the globe grows to fill the window as the flight boards.
After landing, the globe shrinks back beside the planner, and the next flight starts where this one landed.
On its own, the demo picks the flights like a kiosk, and during a flight it switches between following the aircraft, showing the whole route, and showing the globe.
The flights are sped up, but the speed, altitude, temperature, and the time to go are those of a real flight.

Search for the airports by city, name, country, or code, and during a flight, Plan a flight returns to the planner.
Drag to move the map, twist with two fingers to turn it, and scroll, pinch, or double-click to zoom.
This works beside the planner too, where the globe waits a moment before it turns on its own again.
After a minute without input, the random flights take over again.

The panels look like an airport's departures board.
The codes, the readings, and the options show on split flaps.
Each character has a flap of its own, which flips when that character changes.

## Running the Demo

```sh
cargo run --release -p flight-tracker --manifest-path demos/Cargo.toml
```

## Running in a Browser

The web build renders Slint's UI with Skia's Graphite on the browser's WebGPU, through wgpu.
This is experimental, and builds Skia from source with the [Emscripten SDK](https://emscripten.org/docs/getting_started/downloads.html).
Bindgen also needs libclang 20 or later.

Uncomment the `#wasm#` lines in `Cargo.toml`, point `EMSDK` at the Emscripten SDK, then build and serve this directory:

```sh
export EMSDK=~/emsdk
wasm-pack build --release --target web
python3 -m http.server
```

If your default libclang is older, set `LIBCLANG_PATH`, for example to `/usr/lib/llvm-20/lib`.
Open <http://localhost:8000> in a browser with WebGPU.

## Imagery From the Network

Zoomed in, the demo fetches map tiles from `gibs.earthdata.nasa.gov`.
To run it without the network:

- Turn off Online imagery in the settings.
- Build with `--no-default-features`, which leaves out the `online-imagery` feature and its HTTP client.
- Set `FLIGHT_TRACKER_TILES=off`, or to a directory of tiles to show those alone.
  The directory holds the tiles as `<zoom>/<row>/<column>.jpg`, and those of the night's lights as `night/<zoom>/<row>/<column>.png`, like the cache does.

For a device without a network, such as an embedded board, embed the tiles in the binary.
Set `FLIGHT_TRACKER_EMBED_TILES` when building:

- `1` fetches the whole world's tiles with `curl` into `flight-tracker-tiles` in Cargo's target directory, once, and embeds them.
  That's 8400 tiles, which add about 150 MB to the binary.
- A directory of tiles embeds those, without fetching any.

```sh
FLIGHT_TRACKER_EMBED_TILES=1 cargo build --release -p flight-tracker --manifest-path demos/Cargo.toml --target aarch64-unknown-linux-gnu
```

`cross` passes the variable on to its container.

## How It Works

Slint renders with wgpu, and the demo renders the globe on Slint's own device:

- `main.rs` requires wgpu with `BackendSelector::require_wgpu_30()`, and gets the device in the rendering notifier.
  Before Slint renders each frame, the demo renders the globe into a texture, and shows it in an `Image` underneath the UI.
- `globe.wgsl` draws the globe as a mesh that's fixed to it, in patches along the grid of the map tiles.
  `patches.rs` decides once per frame which imagery each patch shows, so that a pixel of the ground takes one sample of it, which small GPUs keep up with at the display's resolution.
  The mesh is lit per vertex.
  The atmosphere's glow, the sun's glare, and the stars are meshes of their own.
  The ground is NASA's Blue Marble for July, and the lights on the night side are its Black Marble, both 4096 pixels wide.
  `compress.rs` compresses it to BC1 or ETC2, whichever the GPU supports, to an eighth of its size in GPU memory.
- `tiles.rs` shows sharper imagery where the camera looks, once it comes close.
  It fetches the same Blue Marble as tiles from NASA's GIBS, up to ten times as fine, and replaces the globe's own imagery around that point.
  On the night side, it fetches the lights of the Black Marble the same way, except in low quality.
  The tiles are small JPEG and PNG files, and natively they stay in the user's cache directory.
  Natively, `renderer.rs` draws them onto the GPU from a buffer, uncompressed.
  Copying them into a texture stalls NXP's Vivante Vulkan driver for about 100 ms at a time.
  Without a network, the globe keeps its own imagery.
  `build.rs` can put the tiles into the binary instead, and `gibs.rs` names them for both.
- `clouds.rs` generates the clouds from noise, shaped like the earth's weather, so that they add nothing to the download.
  They fade out as the camera comes close, and the settings turn them off.
- `background.rs` decodes and compresses the imagery and generates the clouds while the intro plays, so that it starts without waiting for them.
- `map.rs` computes a map with mip levels from the outlines in `data/` at startup.
  It holds the distances to the coasts, so that the shader draws them sharp at any zoom.
- The land borders and the flight's route are lines of constant width on the screen, so that they stay sharp at any angle.
- Beside the planner, the frame is transparent but for the globe and its atmosphere, so Slint's background shows through.
  The globe's place there shows the middle of a frame rendered for the whole window, so it grows to the window seamlessly, as space and the stars fade in.
- `adaptive.rs` keeps the frame rate near 60 fps, or near what the display reaches: it lowers the globe's render scale first, then the quality.
  High quality blurs the globe behind the panels, and medium and low show flat panels.
  Low also filters the imagery more simply, and renders the globe at no more than one pixel per logical pixel.
  The settings pick a quality, or Auto.
- The aircraft, the airports, and the city names are ordinary Slint elements.
  Each frame, `main.rs` projects them to the screen with the camera's matrices, and passes their positions to Slint.

The map data comes from [Natural Earth](https://www.naturalearthdata.com/), the airports from [OurAirports](https://ourairports.com/), and the imagery from [NASA's Visible Earth](https://visibleearth.nasa.gov/), all in the public domain.
We acknowledge the use of imagery provided by services from NASA's [Global Imagery Browse Services (GIBS)](https://nasa-gibs.github.io/gibs-api-docs/), part of NASA's Earth Science Data and Information System (ESDIS).
The flaps use [JetBrains Mono](https://www.jetbrains.com/lp/mono/), under the SIL Open Font License.
`ui/fonts/subset.py` reduces it to the characters that the demo shows in it.
`data/convert.py` converts them into the files in `data/`.

Without a GPU, set `SLINT_WGPU_CPU=1` to render on the CPU, for example with Mesa's lavapipe.
