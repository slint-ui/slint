// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

namespace Slint.Tests;

[TestClass]
public sealed class AsyncTests
{
    [TestMethod]
    public void AwaitContinuesOnTheSlintThread() => SlintThread.Run(() =>
    {
        var slintThread = Environment.CurrentManagedThreadId;
        var threads = new List<int>();
        EventLoop.Run(async () =>
        {
            Assert.IsInstanceOfType<SlintSynchronizationContext>(SynchronizationContext.Current);
            threads.Add(Environment.CurrentManagedThreadId);
            await Task.Delay(5);
            threads.Add(Environment.CurrentManagedThreadId);
            await Task.Run(() => Thread.Sleep(5));
            threads.Add(Environment.CurrentManagedThreadId);
        });
        CollectionAssert.AreEqual(new[] { slintThread, slintThread, slintThread }, threads);
        Assert.IsNotInstanceOfType<SlintSynchronizationContext>(SynchronizationContext.Current);
    });

    [TestMethod]
    public void RunRethrowsTheExceptionOfMain() => SlintThread.Run(() =>
    {
        var e = Assert.ThrowsExactly<InvalidOperationException>(() => EventLoop.Run(async () =>
        {
            await Task.Yield();
            throw new InvalidOperationException("async");
        }));
        Assert.AreEqual("async", e.Message);
    });

    [TestMethod]
    public void AMainThatOutlivesItsRunDoesNotQuitALaterRun() => SlintThread.Run(() =>
    {
        var finish = new TaskCompletionSource();
        EventLoop.Run(async () =>
        {
            EventLoop.Quit();
            await finish.Task;
        });
        // Main completes in the next run.
        finish.SetResult();
        var ticks = 0;
        using var timer = new Timer();
        timer.Start(TimerMode.Repeated, TimeSpan.FromMilliseconds(10), () =>
        {
            if (++ticks == 3)
            {
                EventLoop.Quit();
            }
        });
        EventLoop.Run();
        Assert.AreEqual(3, ticks);
    });

    [TestMethod]
    public void AsyncCallbacksUpdateProperties() => SlintThread.Run(() =>
    {
        using var app = ModelTests.Create("""
            export component App {
                in-out property <string> status: "idle";
                callback load();
                public function start() { root.load(); }
            }
            """);
        var loaded = new TaskCompletionSource();
        // The load completes only after the test saw "loading".
        var data = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        app.SetCallback("load", args =>
        {
            async Task LoadAsync()
            {
                app.SetProperty("status", "loading");
                app.SetProperty("status", await data.Task);
                loaded.SetResult();
            }
            _ = LoadAsync();
        });

        EventLoop.Run(async () =>
        {
            app.Invoke("start");
            Assert.AreEqual("loading", app.GetProperty("status"));
            _ = Task.Run(() => data.SetResult("done"));
            await loaded.Task;
        });
        Assert.AreEqual("done", app.GetProperty("status"));
    });

    [TestMethod]
    public void SendRunsSynchronouslyFromOtherThreads() => SlintThread.Run(() =>
    {
        var ranOn = 0;
        EventLoop.Run(async () =>
        {
            var context = SynchronizationContext.Current!;
            await Task.Run(() => context.Send(_ => ranOn = Environment.CurrentManagedThreadId, null));
        });
        Assert.AreEqual(Environment.CurrentManagedThreadId, ranOn);
    });
}
