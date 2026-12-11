// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore NSURL

//! Receives the files macOS asks the editor to open, such as on a double-click in Finder.
//!
//! macOS doesn't pass these on the command line.
//! AppKit calls `application:openURLs:` on the application delegate instead,
//! both at launch and while the app is running.
//! The Slint winit backend installs a delegate without that method, so `install` adds it to its class.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSURL};

type OpenUrls = extern "C-unwind" fn(&AnyObject, Sel, &NSApplication, &NSArray<NSURL>);

thread_local! {
    static OPEN_FILE: RefCell<Option<Box<dyn Fn(PathBuf)>>> = RefCell::new(None);
}

/// Calls `open_file` with the file macOS asks the editor to open.
///
/// When several files are opened at once, only the first one is passed.
///
/// Call this after the winit event loop exists and before it runs,
/// or the file that launched the app is missed.
pub fn install(open_file: impl Fn(PathBuf) + 'static) {
    let mtm =
        MainThreadMarker::new().expect("The editor sets up the event loop on the main thread");
    let Some(delegate) = NSApplication::sharedApplication(mtm).delegate() else {
        tracing::warn!("No application delegate to receive the files macOS opens");
        return;
    };
    let delegate: &AnyObject = delegate.as_ref();
    let class: *const AnyClass = delegate.class();
    // SAFETY: `open_urls` matches the `v@:@@` encoding of
    // `application:openURLs:`, a void method taking the application and an array of URLs.
    // Adding a method to a registered class is allowed, and doesn't replace an existing one.
    let added = unsafe {
        objc2::ffi::class_addMethod(
            class.cast_mut(),
            sel!(application:openURLs:),
            std::mem::transmute::<OpenUrls, Imp>(open_urls),
            c"v@:@@".as_ptr(),
        )
    };
    if !added.as_bool() {
        tracing::warn!("The application delegate already implements application:openURLs:");
        return;
    }
    OPEN_FILE.set(Some(Box::new(open_file)));
}

extern "C-unwind" fn open_urls(
    _delegate: &AnyObject,
    _cmd: Sel,
    _application: &NSApplication,
    urls: &NSArray<NSURL>,
) {
    let Some(path) = urls.iter().find_map(|url| url.to_file_path()) else {
        return;
    };
    // At launch, AppKit calls this from inside `finishLaunching`, before winit is done starting up.
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        OPEN_FILE.with_borrow(|open_file| {
            if let Some(open_file) = open_file {
                open_file(path);
            }
        })
    });
}
