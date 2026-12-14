// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore NSURL

//! Receives the files macOS asks the application to open, such as on a double-click in Finder.
//!
//! macOS doesn't pass these on the command line.
//! AppKit calls `application:openURLs:` on the application delegate instead,
//! both at launch and while the app is running.

use alloc::format;
use alloc::rc::Rc;
use core::cell::{Cell, RefCell};
use std::path::PathBuf;

use objc2::runtime::{AnyClass, AnyObject, Imp, NSObjectProtocol, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSURL};

use crate::api::PlatformError;

type OpenUrls = extern "C-unwind" fn(&AnyObject, Sel, &NSApplication, &NSArray<NSURL>);

std::thread_local! {
    static HANDLER: RefCell<Option<Rc<dyn Fn(PathBuf)>>> = const { RefCell::new(None) };
    static INSTALLED_ON: Cell<*const AnyClass> = const { Cell::new(core::ptr::null()) };
}

/// Calls `handler` with each file that macOS asks the application to open.
/// Replaces the handler set by a previous call.
///
/// Call this on the main thread, after the platform backend installed its application delegate,
/// and before the event loop runs, or the file that launched the application is missed.
pub fn set_open_file_handler(handler: impl Fn(PathBuf) + 'static) -> Result<(), PlatformError> {
    let mtm = main_thread()?;
    let delegate = NSApplication::sharedApplication(mtm).delegate().ok_or_else(|| {
        PlatformError::Other(
            "The platform has no application delegate to receive the files macOS opens".into(),
        )
    })?;
    let selector = sel!(application:openURLs:);
    let class: *const AnyClass = AnyObject::class(delegate.as_ref());
    if INSTALLED_ON.get() != class {
        // `class_addMethod` would shadow an inherited implementation,
        // and `respondsToSelector:` also covers delegates that forward the message.
        if delegate.respondsToSelector(selector) {
            return Err(already_implemented(delegate.as_ref()));
        }
        #[allow(unsafe_code)]
        // SAFETY: `open_urls` matches the `v@:@@` encoding of
        // `application:openURLs:`, a void method taking the application and an array of URLs.
        // Adding a method to a registered class is allowed, and doesn't replace an existing one.
        let added = unsafe {
            objc2::ffi::class_addMethod(
                class.cast_mut(),
                selector,
                core::mem::transmute::<OpenUrls, Imp>(open_urls),
                c"v@:@@".as_ptr(),
            )
        };
        if !added.as_bool() {
            return Err(already_implemented(delegate.as_ref()));
        }
        INSTALLED_ON.set(class);
    }
    HANDLER.set(Some(Rc::new(handler)));
    Ok(())
}

/// Returns an error unless called on the main thread, where AppKit delivers the files.
pub fn main_thread() -> Result<MainThreadMarker, PlatformError> {
    MainThreadMarker::new().ok_or_else(|| {
        PlatformError::Other("The open-file handler must be set on the main thread".into())
    })
}

fn already_implemented(delegate: &AnyObject) -> PlatformError {
    PlatformError::Other(format!(
        "The application delegate {} already implements application:openURLs:",
        delegate.class().name().to_string_lossy()
    ))
}

extern "C-unwind" fn open_urls(
    _delegate: &AnyObject,
    _cmd: Sel,
    _application: &NSApplication,
    urls: &NSArray<NSURL>,
) {
    let paths: alloc::vec::Vec<PathBuf> =
        urls.iter().filter_map(|url| url.to_file_path()).collect();
    if paths.is_empty() {
        return;
    }
    // At launch, AppKit calls this from inside `finishLaunching`, before the backend is done starting up.
    crate::timers::Timer::single_shot(core::time::Duration::ZERO, move || {
        let Some(handler) = HANDLER.try_with(|handler| handler.borrow().clone()).ok().flatten()
        else {
            return;
        };
        for path in paths {
            handler(path);
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn setting_the_handler_off_the_main_thread_fails() {
        // The test harness runs tests on worker threads.
        assert!(super::set_open_file_handler(|_| {}).is_err());
    }
}
