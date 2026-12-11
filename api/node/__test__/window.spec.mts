// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

import { test, expect } from "vitest";

import {
    CloseRequestResponse,
    language,
    loadSource,
    platform,
    private_api,
} from "../dist/index.js";
import type { Window } from "../dist/index.d.ts";

private_api.initTesting();

test("Window constructor", () => {
    let thrownError: any;
    try {
        new private_api.Window();
    } catch (error) {
        thrownError = error;
    }
    expect(thrownError).toBeDefined();
    expect(thrownError.code).toBe("GenericFailure");
    expect(thrownError.message).toBe(
        "Window can only be created by using a Component.",
    );
});

test("Window show / hide", () => {
    const compiler = new private_api.ComponentCompiler();
    const definition = compiler.buildFromSource(
        `

    export component App inherits Window {
        width: 300px;
        height: 300px;
    }`,
        "",
    );
    expect(definition.App).not.toBeNull();

    const instance = definition.App!.create();
    expect(instance).not.toBeNull();

    const window = instance!.window();
    expect(window.visible).toBe(false);
    window.show();
    expect(window.visible).toBe(true);
    window.hide();
    expect(window.visible).toBe(false);
});

/// Yield to the event loop and run a full GC pass. V8 needs a microtask
/// checkpoint before weak references are cleared.
function gcAndYield(): Promise<void> {
    return new Promise((resolve) => {
        setTimeout(() => {
            global.gc!({ type: "major", execution: "sync" });
            resolve();
        }, 0);
    });
}

test("Window showWithOptions", async () => {
    const App = (
        loadSource(
            "export component App inherits Window { width: 100px; height: 100px; }",
            "",
        ) as any
    ).App;

    const parentComponent = new App();
    const childComponent = new App();
    const parent: Window = parentComponent.window;
    const child: Window = childComponent.window;
    parent.show();
    child.showWithOptions({ parent });
    expect(child.visible).toBe(true);
    parent.hide();
    expect(child.visible).toBe(false);

    // A window whose component was garbage-collected.
    function windowOfCollectedComponent(): [Window, WeakRef<object>] {
        const component = new App();
        return [component.window, new WeakRef(component)];
    }
    const [orphan, orphanComponent] = windowOfCollectedComponent();
    await gcAndYield();
    expect(orphanComponent.deref()).toBeUndefined();
    // The native component is finalized after the object is collected.
    await gcAndYield();

    expect(() => orphan.showWithOptions()).toThrow(
        "The component of this window no longer exists",
    );
    expect(() => child.showWithOptions({ parent: orphan })).toThrow(
        "The component of this window no longer exists",
    );
    expect(child.visible).toBe(false);

    // Showing a window that's already shown with a parent reports the backend's error.
    child.show();
    expect(() => child.showWithOptions({ parent })).toThrow(
        "The operation is not supported by the current platform",
    );
});

test("Window logicalSize setter honors the scale factor", () => {
    const compiler = new private_api.ComponentCompiler();
    const definition = compiler.buildFromSource(
        `
    export component App inherits Window {
        out property <length> win-width: self.width;
        out property <length> win-height: self.height;
    }`,
        "",
    );
    expect(definition.App).not.toBeNull();

    const instance = definition.App!.create();
    expect(instance).not.toBeNull();

    const window = instance!.window() as Window;
    window.dispatchEvent({ type: "scale-factor-changed", scaleFactor: 2 });
    window.logicalSize = { width: 200.5, height: 100 };
    expect(instance.getProperty("win-width")).toBe(200.5);
    expect(instance.getProperty("win-height")).toBe(100);
});

test("Window dispatch pointer event", () => {
    const compiler = new private_api.ComponentCompiler();
    const definition = compiler.buildFromSource(
        `
    import { Button } from "std-widgets.slint";
    export component App inherits Window {
        out property <bool> clicked;
        width: 300px;
        height: 300px;

        Button {
            x: 0;
            y: 0;
            width: 50px;
            height: 50px;
            clicked => { root.clicked = true; }
        }
    }`,
        "",
    );
    expect(definition.App).not.toBeNull();

    const instance = definition.App!.create();
    expect(instance).not.toBeNull();

    const window = instance!.window() as Window;
    window.dispatchEvent({
        type: "pointer-pressed",
        button: language.PointerEventButton.Left,
        position: { x: 51, y: 51 },
    });
    window.dispatchEvent({
        type: "pointer-released",
        button: language.PointerEventButton.Left,
        position: { x: 51, y: 51 },
    });
    expect(instance.getProperty("clicked")).toBe(false);

    window.dispatchEvent({
        type: "pointer-pressed",
        button: language.PointerEventButton.Left,
        position: { x: 49, y: 49 },
    });
    window.dispatchEvent({
        type: "pointer-released",
        button: language.PointerEventButton.Left,
        position: { x: 49, y: 49 },
    });
    expect(instance.getProperty("clicked")).toBe(true);
});

test("Window dispatch pointer moved event", () => {
    const compiler = new private_api.ComponentCompiler();
    const definition = compiler.buildFromSource(
        `
    export component App inherits Window {
        out property <length> mouse-x <=> ta.mouse-x;
        out property <length> mouse-y <=> ta.mouse-y;
        width: 300px;
        height: 300px;

        ta := TouchArea {
            width: 100%;
            height: 100%;
        }
    }`,
        "",
    );
    expect(definition.App).not.toBeNull();

    const instance = definition.App!.create();
    expect(instance).not.toBeNull();

    const window = instance!.window() as Window;

    window.dispatchEvent({
        type: "pointer-pressed",
        button: language.PointerEventButton.Left,
        position: { x: 1, y: 1 },
    });
    window.dispatchEvent({
        type: "pointer-moved",
        position: { x: 10, y: 20 },
    });
    expect(instance.getProperty("mouse-x")).toBe(10);
    expect(instance.getProperty("mouse-y")).toBe(20);

    window.dispatchEvent({
        type: "pointer-moved",
        position: { x: 30, y: 40 },
    });
    expect(instance.getProperty("mouse-x")).toBe(30);
    expect(instance.getProperty("mouse-y")).toBe(40);
});

test("Window dispatch pointer scrolled event", () => {
    const compiler = new private_api.ComponentCompiler();
    const definition = compiler.buildFromSource(
        `
    export component App inherits Window {
        out property <length> scroll-delta-x;
        out property <length> scroll-delta-y;
        width: 300px;
        height: 300px;

        TouchArea {
            width: 100%;
            height: 100%;
            scroll-event(event) => {
                root.scroll-delta-x = event.delta-x;
                root.scroll-delta-y = event.delta-y;
                accept
            }
        }
    }`,
        "",
    );
    expect(definition.App).not.toBeNull();

    const instance = definition.App!.create();
    expect(instance).not.toBeNull();

    const window = instance!.window() as Window;

    window.dispatchEvent({
        type: "pointer-scrolled",
        position: { x: 100, y: 100 },
        deltaX: 5,
        deltaY: -10,
    });
    expect(instance.getProperty("scroll-delta-x")).toBe(5);
    expect(instance.getProperty("scroll-delta-y")).toBe(-10);
});

test("Window dispatch key events", () => {
    const compiler = new private_api.ComponentCompiler();
    const definition = compiler.buildFromSource(
        `
    export component App inherits Window {
        out property <string> text-pressed;
        out property <string> text-released;
        width: 300px;
        height: 300px;
        forward-focus: fs;

        fs := FocusScope {
            width: 100%;
            height: 100%;
            key-pressed(event) => {
                root.text-pressed = event.text;
                accept
            }
            key-released(event) => {
                root.text-released = event.text;
                accept
            }
        }
    }`,
        "",
    );
    expect(definition.App).not.toBeNull();

    const instance = definition.App!.create();
    expect(instance).not.toBeNull();

    const window = instance!.window() as Window;
    expect(instance.getProperty("text-pressed")).toBe("");
    expect(instance.getProperty("text-released")).toBe("");

    window.dispatchEvent({
        type: "key-pressed",
        text: "a",
    });
    expect(instance.getProperty("text-pressed")).toBe("a");
    expect(instance.getProperty("text-released")).toBe("");

    window.dispatchEvent({
        type: "key-released",
        text: "b",
    });
    expect(instance.getProperty("text-released")).toBe("b");
});

test("Window dispatch event result", () => {
    const compiler = new private_api.ComponentCompiler();
    const definition = compiler.buildFromSource(
        `
    export component App inherits Window {
        width: 100px;
        height: 100px;

        TouchArea {
            x: 0;
            y: 0;
            width: 50px;
            height: 50px;
        }
    }`,
        "",
    );
    expect(definition.App).not.toBeNull();

    const instance = definition.App!.create();
    expect(instance).not.toBeNull();

    const window = instance!.window() as Window;

    expect(window.dispatchEvent({ type: "pointer-exited" })).toBe(
        platform.WindowEventDispatchResult.Accepted,
    );

    expect(
        window.dispatchEvent({
            type: "pointer-pressed",
            button: language.PointerEventButton.Left,
            position: { x: 10, y: 10 },
        }),
    ).toBe(platform.WindowEventDispatchResult.Accepted);
    window.dispatchEvent({
        type: "pointer-released",
        button: language.PointerEventButton.Left,
        position: { x: 10, y: 10 },
    });

    expect(
        window.dispatchEvent({
            type: "pointer-pressed",
            button: language.PointerEventButton.Left,
            position: { x: 90, y: 90 },
        }),
    ).toBe(platform.WindowEventDispatchResult.Rejected);

    expect(window.dispatchEvent({ type: "key-pressed", text: "a" })).toBe(
        platform.WindowEventDispatchResult.Rejected,
    );
});

test("Window close request", () => {
    const app = new (
        loadSource(
            "export component App inherits Window { width: 10px; height: 10px; }",
            "",
        ) as any
    ).App();
    const close = () => app.window.dispatchEvent({ type: "close-requested" });

    let keepShown = true;
    // Returning nothing, which TypeScript rejects, hides the window too.
    app.window.onCloseRequested(() => {
        if (keepShown) {
            return CloseRequestResponse.KeepWindowShown;
        }
    });

    global.gc!({ type: "major", execution: "sync" });

    app.show();
    expect(close()).toBe(platform.WindowEventDispatchResult.Rejected);
    expect(app.window.visible).toBe(true);
    keepShown = false;
    expect(close()).toBe(platform.WindowEventDispatchResult.Accepted);
    expect(app.window.visible).toBe(false);

    for (const callback of [
        () => {
            throw new Error("close failed");
        },
        () => "not a response",
    ]) {
        app.window.onCloseRequested(callback);
        app.show();
        close();
        expect(app.window.visible).toBe(false);
    }
});
