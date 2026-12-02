// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

using System.Runtime.InteropServices;
using Slint.Interop;

namespace Slint;

/// <summary>
/// A live instance of a component.
/// Values are converted as listed in <see cref="ValueType"/>; numbers accept any .NET numeric type.
/// </summary>
/// <remarks>
/// Rust keeps each callback delegate alive until the instance is dropped,
/// so a delegate that captures its own instance keeps the instance alive until disposed.
/// </remarks>
public sealed unsafe class ComponentInstance : IDisposable
{
    private readonly ComponentInstanceHandle _handle;

    internal ComponentInstance(ComponentInstanceHandle handle)
    {
        _handle = handle;
    }

    internal ComponentInstanceHandle Handle => _handle;

    /// <summary>The window of the component.</summary>
    /// <exception cref="InvalidOperationException">The component inherits <c>SystemTrayIcon</c>, which has no window.</exception>
    public Window Window => field ??= NativeError.CheckSentinel(NativeMethods.slint_dotnet_component_instance_is_window(_handle), false)
        ? new Window(_handle)
        : throw new InvalidOperationException("The component inherits SystemTrayIcon, which has no window.");

    /// <summary>Returns the value of the public property <paramref name="name"/>.</summary>
    public object? GetProperty(string name)
    {
        using var nameStr = new PinnedUtf8(name);
        return ValueConverter.TakeFromNative(
            NativeError.CheckValue(NativeMethods.slint_dotnet_component_instance_get_property(_handle, nameStr.Str)));
    }

    /// <summary>Sets the public property <paramref name="name"/>.</summary>
    public void SetProperty(string name, object? value)
    {
        using var nameStr = new PinnedUtf8(name);
        var native = ValueConverter.ToNative(value);
        try
        {
            NativeError.Check(NativeMethods.slint_dotnet_component_instance_set_property(_handle, nameStr.Str, native));
        }
        finally
        {
            NativeMethods.slint_dotnet_value_free(native);
        }
    }

    /// <summary>Returns the value of the property <paramref name="name"/> of the global <paramref name="global"/>.</summary>
    public object? GetGlobalProperty(string global, string name)
    {
        using var globalStr = new PinnedUtf8(global);
        using var nameStr = new PinnedUtf8(name);
        return ValueConverter.TakeFromNative(NativeError.CheckValue(
            NativeMethods.slint_dotnet_component_instance_get_global_property(_handle, globalStr.Str, nameStr.Str)));
    }

    /// <summary>Sets the property <paramref name="name"/> of the global <paramref name="global"/>.</summary>
    public void SetGlobalProperty(string global, string name, object? value)
    {
        using var globalStr = new PinnedUtf8(global);
        using var nameStr = new PinnedUtf8(name);
        var native = ValueConverter.ToNative(value);
        try
        {
            NativeError.Check(NativeMethods.slint_dotnet_component_instance_set_global_property(
                _handle, globalStr.Str, nameStr.Str, native));
        }
        finally
        {
            NativeMethods.slint_dotnet_value_free(native);
        }
    }

    /// <summary>Calls the callback or function <paramref name="name"/> and returns its result, or <c>null</c> for <c>void</c>.</summary>
    public object? Invoke(string name, params object?[] args)
    {
        var nameBytes = System.Text.Encoding.UTF8.GetBytes(name);
        return ValueConverter.WithNativeArgs(args, native =>
        {
            fixed (byte* namePtr = nameBytes)
            fixed (nint* argsPtr = native)
            {
                return ValueConverter.TakeFromNative(NativeError.CheckValue(
                    NativeMethods.slint_dotnet_component_instance_invoke(
                        _handle, new Utf8Str(namePtr, (nuint)nameBytes.Length), argsPtr, (nuint)native.Length)));
            }
        });
    }

    /// <summary>Calls the callback or function <paramref name="name"/> of the global <paramref name="global"/>.</summary>
    public object? InvokeGlobal(string global, string name, params object?[] args)
    {
        var globalBytes = System.Text.Encoding.UTF8.GetBytes(global);
        var nameBytes = System.Text.Encoding.UTF8.GetBytes(name);
        return ValueConverter.WithNativeArgs(args, native =>
        {
            fixed (byte* globalPtr = globalBytes)
            fixed (byte* namePtr = nameBytes)
            fixed (nint* argsPtr = native)
            {
                return ValueConverter.TakeFromNative(NativeError.CheckValue(
                    NativeMethods.slint_dotnet_component_instance_invoke_global(
                        _handle,
                        new Utf8Str(globalPtr, (nuint)globalBytes.Length),
                        new Utf8Str(namePtr, (nuint)nameBytes.Length),
                        argsPtr,
                        (nuint)native.Length)));
            }
        });
    }

    /// <summary>
    /// Sets the handler of the callback <paramref name="name"/>.
    /// The handler receives the arguments and returns the result, or <c>null</c> for <c>void</c>.
    /// </summary>
    public void SetCallback(string name, Func<object?[], object?> handler)
    {
        using var nameStr = new PinnedUtf8(name);
        using var lease = new HandleLease(_handle);
        // The native side owns the handle from here, also on failure.
        var userData = GCHandle.ToIntPtr(GCHandle.Alloc(handler));
        NativeError.Check(NativeMethods.slint_dotnet_component_instance_set_callback(
            _handle, nameStr.Str, &CallbackTrampoline.Invoke, userData, &CallbackTrampoline.Release));
    }

    /// <summary>Sets the handler of a callback that returns <c>void</c>.</summary>
    public void SetCallback(string name, Action<object?[]> handler) =>
        SetCallback(name, args =>
        {
            handler(args);
            return null;
        });

    /// <summary>Sets the handler of the callback <paramref name="name"/> of the global <paramref name="global"/>.</summary>
    public void SetGlobalCallback(string global, string name, Func<object?[], object?> handler)
    {
        using var globalStr = new PinnedUtf8(global);
        using var nameStr = new PinnedUtf8(name);
        using var lease = new HandleLease(_handle);
        var userData = GCHandle.ToIntPtr(GCHandle.Alloc(handler));
        NativeError.Check(NativeMethods.slint_dotnet_component_instance_set_global_callback(
            _handle, globalStr.Str, nameStr.Str, &CallbackTrampoline.Invoke, userData, &CallbackTrampoline.Release));
    }

    /// <summary>Sets the handler of a global callback that returns <c>void</c>.</summary>
    public void SetGlobalCallback(string global, string name, Action<object?[]> handler) =>
        SetGlobalCallback(global, name, args =>
        {
            handler(args);
            return null;
        });

    /// <summary>
    /// Calls <paramref name="changed"/> on the Slint thread after the property's value changes, until the result is disposed.
    /// Slint checks once per frame, so several changes between two frames call it once.
    /// </summary>
    /// <exception cref="SlintException">The component has no property <paramref name="name"/>.</exception>
    public IDisposable WatchProperty(string name, Action changed) => Watch("", name, changed);

    /// <summary>Like <see cref="WatchProperty"/>, for a property of the global <paramref name="global"/>.</summary>
    public IDisposable WatchGlobalProperty(string global, string name, Action changed) => Watch(global, name, changed);

    private IDisposable Watch(string global, string name, Action changed)
    {
        ArgumentNullException.ThrowIfNull(changed);
        using var globalStr = new PinnedUtf8(global);
        using var nameStr = new PinnedUtf8(name);
        using var lease = new HandleLease(_handle);
        var tracker = NativeMethods.slint_dotnet_property_tracker_new(
            _handle, globalStr.Str, nameStr.Str, &ActionTrampoline.Invoke, ActionTrampoline.Alloc(changed), &ActionTrampoline.Release);
        NativeError.Check(tracker);
        return tracker;
    }

    /// <summary>Shows the window of the component.</summary>
    public void Show() => NativeError.Check(NativeMethods.slint_dotnet_component_instance_show(_handle));

    /// <summary>Hides the window of the component.</summary>
    public void Hide() => NativeError.Check(NativeMethods.slint_dotnet_component_instance_hide(_handle));

    /// <summary>Shows the window, runs the event loop until the last window closes, then hides the window.</summary>
    public void Run() => EventLoop.RunNative(() => NativeMethods.slint_dotnet_component_instance_run(_handle));

    /// <summary>Releases the instance.</summary>
    public void Dispose() => _handle.Dispose();
}
internal static unsafe class CallbackTrampoline
{
    [UnmanagedCallersOnly]
    public static void Invoke(nint userData, nint* args, nuint count, nint* result)
    {
        try
        {
            var handler = (Func<object?[], object?>)GCHandle.FromIntPtr(userData).Target!;
            var managedArgs = new object?[(int)count];
            for (var i = 0; i < managedArgs.Length; i++)
            {
                managedArgs[i] = ValueConverter.FromNative(args[i]);
            }
            var value = handler(managedArgs);
            *result = value is null ? 0 : ValueConverter.ToNative(value);
        }
        catch (Exception e)
        {
            NativeError.SetPending(e);
        }
    }

    [UnmanagedCallersOnly]
    public static void Release(nint userData) => GCHandle.FromIntPtr(userData).Free();
}
