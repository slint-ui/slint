// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore EBUSY
use super::{BUSY_RETRY_INTERVAL, BUSY_RETRY_TIMEOUT, retry_while_busy};
use nix::errno::Errno;
use std::io::Error;
use std::time::Duration;

fn errno(errno: Errno) -> Error {
    Error::from_raw_os_error(errno as i32)
}

#[test]
fn busy_is_retried_until_the_display_takes_the_frame() {
    let mut attempts = 0;
    let mut slept = Duration::ZERO;
    let result = retry_while_busy(
        || {
            attempts += 1;
            if attempts < 5 { Err(errno(Errno::EBUSY)) } else { Ok(()) }
        },
        |duration| slept += duration,
    );
    assert!(result.is_ok());
    assert_eq!(attempts, 5);
    assert_eq!(slept, BUSY_RETRY_INTERVAL * 4);
}

#[test]
fn other_errors_are_not_retried() {
    let mut attempts = 0;
    let result = retry_while_busy(
        || {
            attempts += 1;
            Err(errno(Errno::EINVAL))
        },
        |_| panic!("no retry expected"),
    );
    assert_eq!(result.unwrap_err().raw_os_error(), Some(Errno::EINVAL as i32));
    assert_eq!(attempts, 1);
}

#[test]
fn busy_is_returned_after_the_timeout() {
    let mut slept = Duration::ZERO;
    let result = retry_while_busy(|| Err(errno(Errno::EBUSY)), |duration| slept += duration);
    assert_eq!(result.unwrap_err().raw_os_error(), Some(Errno::EBUSY as i32));
    assert!(slept >= BUSY_RETRY_TIMEOUT);
    assert!(slept < BUSY_RETRY_TIMEOUT + BUSY_RETRY_INTERVAL);
}
