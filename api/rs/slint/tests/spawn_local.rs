// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

/// Code from https://doc.rust-lang.org/std/task/trait.Wake.html#examples
mod executor {
    use std::future::Future;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake};
    use std::thread::{self, Thread};

    /// A waker that wakes up the current thread when called.
    struct ThreadWaker(Thread);

    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    /// Run a future to completion on the current thread.
    pub fn block_on<T>(fut: impl Future<Output = T>) -> T {
        // Pin the future so it can be polled.
        let mut fut = Box::pin(fut);

        // Create a new context to be passed to the future.
        let t = thread::current();
        let waker = Arc::new(ThreadWaker(t)).into();
        let mut cx = Context::from_waker(&waker);

        // Run the future to completion.
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(res) => return res,
                Poll::Pending => thread::park(),
            }
        }
    }
}

#[test]
fn main() {
    i_slint_backend_testing::init_integration_test_with_mock_time();

    // test_spawn_local_from_thread
    std::thread::spawn(|| {
        assert_eq!(
            slint::spawn_local(async {
                panic!("the future shouldn't be run since we're in a thread")
            })
            .map(drop),
            Err(slint::EventLoopError::NoEventLoopProvider)
        );
    })
    .join()
    .unwrap();

    slint::invoke_from_event_loop(|| {
        let handle = slint::spawn_local(async { String::from("Hello") }).unwrap();
        slint::spawn_local(async move { panic!("Aborted task") }).unwrap().abort();
        let handle2 = slint::spawn_local(async move { handle.await + ", World" }).unwrap();
        std::thread::spawn(move || {
            let x = executor::block_on(handle2);
            assert_eq!(x, "Hello, World");
        });
    })
    .unwrap();

    // test_is_finished
    slint::invoke_from_event_loop(|| {
        let handle_one = slint::spawn_local(async { "Hello, World!" }).unwrap();
        assert!(!handle_one.is_finished());
        let handle_two = slint::spawn_local(async move {
            assert!(handle_one.is_finished());
        })
        .unwrap();
        std::thread::spawn(move || {
            let _ = executor::block_on(handle_two);
        });
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop().unwrap();
}

#[test]
fn with_context() {
    use i_slint_core::SlintContext;
    let ctx = SlintContext::new(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: true,
            ..Default::default()
        },
    )));
    let handle = ctx.spawn_local(async { String::from("Hello") }).unwrap();
    ctx.spawn_local(async move { panic!("Aborted task") }).unwrap().abort();
    let handle2 = ctx.spawn_local(async move { handle.await + ", World" }).unwrap();
    let proxy = ctx.event_loop_proxy().unwrap();
    std::thread::spawn(move || {
        let x = executor::block_on(handle2);
        assert_eq!(x, "Hello, World");
        proxy.quit_event_loop().unwrap();
    });
    ctx.run_event_loop().unwrap()
}

/// A minimal backend whose event loop proxy fails once the loop has terminated, like
/// winit does. Used to check that waking a still-pending future during teardown doesn't panic.
mod terminating_backend {
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use slint::platform::{EventLoopProxy, Platform, PlatformError, WindowAdapter};

    enum Event {
        Quit,
        Invoke(Box<dyn FnOnce() + Send>),
    }

    #[derive(Clone, Default)]
    pub struct Backend {
        queue: Arc<Mutex<VecDeque<Event>>>,
        terminated: Arc<AtomicBool>,
    }

    impl EventLoopProxy for Backend {
        fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
            self.queue.lock().unwrap().push_back(Event::Quit);
            Ok(())
        }

        fn invoke_from_event_loop(
            &self,
            event: Box<dyn FnOnce() + Send>,
        ) -> Result<(), slint::EventLoopError> {
            if self.terminated.load(Ordering::Relaxed) {
                return Err(slint::EventLoopError::EventLoopTerminated);
            }
            self.queue.lock().unwrap().push_back(Event::Invoke(event));
            Ok(())
        }
    }

    impl Platform for Backend {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Err(PlatformError::Unsupported)
        }

        fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
            Some(Box::new(self.clone()))
        }

        fn run_event_loop(&self) -> Result<(), PlatformError> {
            // The test enqueues everything before running, so an empty queue means we're done.
            while let Some(event) = self.queue.lock().unwrap().pop_front() {
                match event {
                    Event::Quit => break,
                    Event::Invoke(event) => event(),
                }
            }
            self.terminated.store(true, Ordering::Relaxed);
            Ok(())
        }
    }
}

#[test]
fn wake_after_event_loop_terminated() {
    use i_slint_core::SlintContext;
    use std::sync::{Arc, Mutex};
    use std::task::{Poll, Waker};

    let ctx = SlintContext::new(Box::new(terminating_backend::Backend::default()));

    // The future stays pending and hands its waker out so we can fire it after the loop quits.
    let waker: Arc<Mutex<Option<Waker>>> = Arc::default();
    let waker_clone = waker.clone();
    let _handle = ctx
        .spawn_local(std::future::poll_fn(move |cx| -> Poll<()> {
            *waker_clone.lock().unwrap() = Some(cx.waker().clone());
            Poll::Pending
        }))
        .unwrap();

    // Run the loop once so the future is polled (storing its waker), then quit.
    ctx.event_loop_proxy().unwrap().quit_event_loop().unwrap();
    ctx.run_event_loop().unwrap();

    // The event loop is gone. Waking the still-pending future used to panic with
    // "No event loop despite we checked"; now the late wake is simply dropped.
    waker.lock().unwrap().take().unwrap().wake();
}

#[test]
fn drop_spawned_futures() {
    use i_slint_core::SlintContext;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::task::Poll;

    let ctx = SlintContext::new(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: true,
            ..Default::default()
        },
    )));
    // Runs what was queued before the quit.
    let run = || {
        ctx.event_loop_proxy().unwrap().quit_event_loop().unwrap();
        ctx.run_event_loop().unwrap();
    };

    let held = Rc::new(());
    // Stands for a reactor that keeps the waker of a pending future.
    let reactor_waker = Rc::new(RefCell::new(None));
    let pending = ctx
        .spawn_local({
            let (held, reactor_waker) = (held.clone(), reactor_waker.clone());
            std::future::poll_fn(move |cx| {
                let _held = &held;
                *reactor_waker.borrow_mut() = Some(cx.waker().clone());
                Poll::<()>::Pending
            })
        })
        .unwrap();
    let ready = ctx.spawn_local(async { 42 }).unwrap();
    run();
    assert_eq!(Rc::strong_count(&held), 2);
    assert!(!pending.is_finished());

    ctx.drop_spawned_futures();
    assert_eq!(Rc::strong_count(&held), 1);
    assert!(!pending.is_finished());

    // A late wake does nothing.
    reactor_waker.take().unwrap().wake();
    run();

    // Awaiting a dropped future doesn't panic.
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(std::pin::Pin::new(&mut { pending }).poll(&mut cx).is_pending());

    // The result of a future that had finished is still available.
    assert!(ready.is_finished());
    assert_eq!(executor::block_on(ready), 42);
}
