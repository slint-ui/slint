<!-- cSpell: ignore slintsave -->

# File Open (macOS)

This example shows how a Slint application receives the files that macOS asks it to open,
such as when the user double-clicks a file of an associated type or chooses "Open With" in Finder.

The example is a small backup-archive inspector.
Opening a `.slintsave` file, a plain text list of entries, shows those entries in the window.

## How it works

The application registers a callback with [`slint::set_open_file_handler`]:

```rust
slint::set_open_file_handler(|path| {
    println!("Open request: {}", path.display());
})
```

The callback runs once for each file, with its path as a `PathBuf`.
macOS doesn't pass these files on the command line, and `set_open_file_handler` is only available on macOS.
Windows and Linux pass the file on the command line, so the example reads it from `std::env::args_os()` there.

## The `.slintsave` extension

For a file type to open in the app, the app bundle has to declare it.
On macOS the build script generates the bundle's `Info.plist`.
It exports a `dev.slint.backup-archive` Uniform Type Identifier that conforms to `public.data`,
maps it to the `.slintsave` extension and the `application/x-slint-backup` MIME type,
and lists it in `CFBundleDocumentTypes`.
On older macOS versions, listing the extension in `CFBundleTypeExtensions` does the same.

## Running on macOS

macOS only delivers file-open events to an `.app` bundle, never to a bare binary.
Build the example and assemble a bundle with the generated `Info.plist`:

```sh
cargo build --manifest-path examples/Cargo.toml -p file-open
BIN=target/debug/file-open
OUT_DIR=$(find target/debug/build -path '*/file-open-*/out' | head -1)
rm -rf target/FileOpen.app
mkdir -p target/FileOpen.app/Contents/MacOS
cp "$BIN" target/FileOpen.app/Contents/MacOS/
cp "$OUT_DIR/Info.plist" target/FileOpen.app/Contents/
open target/FileOpen.app
```

To trigger a file-open request, create a `.slintsave` file with some lines and open it:

```sh
printf 'save-game-1\nsave-game-2\nsettings.json\n' > example.slintsave
open example.slintsave
```

The app window lists the contents of `example.slintsave`.
If macOS opens the file in another app, right-click it in Finder and choose "Open With" > "Slint Backup Inspector".

## Running on Windows / Linux

These platforms pass the file on the command line, which the example also handles:

```sh
cargo run --manifest-path examples/Cargo.toml -p file-open -- example.slintsave
```
