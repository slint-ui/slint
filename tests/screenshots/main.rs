// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#[cfg(test)]
pub mod testing;

#[cfg(all(test, feature = "software"))]
pub mod software;

#[cfg(all(test, feature = "skia"))]
pub mod skia;

#[cfg(all(test, feature = "interpreter-embed-assets"))]
pub mod interpreter;

#[cfg(all(test, feature = "anyrender"))]
pub mod anyrender;

#[cfg(all(test, feature = "femtovg"))]
mod femtovg;

#[cfg(test)]
include!(concat!(env!("OUT_DIR"), "/generated.rs"));

// Cargo's `unused_dependencies` lint only sees the non-test build.
#[cfg(feature = "anyrender")]
use anyrender_serialize as _;
#[cfg(feature = "software")]
use slint as _;
use test_renderers as _;

fn main() {
    println!("Nothing to see here, please run me through cargo test :)");
}
