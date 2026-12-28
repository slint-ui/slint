// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const html = readFileSync(new URL("../view.html.in", import.meta.url), "utf8");
const scripts = html.split('<script type="module">');
assert.equal(scripts.length, 2);
const script = scripts[1]
    .split("</script>")[0]
    .replace("__INTERPRETER_URL__", "https://example.com/interpreter.js")
    .replace("__CHANNEL__", "snapshot");
const importParts = script.split("import(INTERPRETER_URL + tag)");
assert.equal(
    importParts.length,
    2,
    "the view must have one interpreter import",
);
const testScript = importParts.join("importInterpreter()");

function startView({
    fetch,
    captureError,
    compile,
    toolCallError,
    failFirstCallTo,
    callTool = () => ({}),
    requestAnimationFrame = (callback) => setTimeout(callback, 0),
} = {}) {
    const captures = [];
    let requestedPreviewId;
    const handleToolCall = (params) => {
        if (params.name !== "poll_preview_capture") return callTool(params);
        const { previewId } = params.arguments;
        if (requestedPreviewId === previewId) return {};
        requestedPreviewId = previewId;
        return {
            structuredContent: { active: true, captureId: "test-capture" },
        };
    };
    let onMessage;
    let resolveCapture;
    const captured = new Promise((resolve) => {
        resolveCapture = resolve;
    });
    const element = () => ({
        style: { setProperty() {} },
        addEventListener() {},
        setAttribute() {},
        hidePopover() {},
        dataset: {},
        classList: { add() {}, remove() {} },
        textContent: "",
        className: "",
        children: [],
        hidden: false,
        width: 320,
        height: 160,
        offsetWidth: 320,
        offsetHeight: 160,
        clientWidth: 320,
        getBoundingClientRect() {
            return this.hidden
                ? { left: 0, right: 0, top: 0, height: 0 }
                : { left: 0, right: this.width, top: 0, height: this.height };
        },
        cloneNode() {
            return element();
        },
        replaceWith() {},
        replaceChildren(...children) {
            this.children = children;
        },
        toDataURL() {
            if (captureError) throw new Error(captureError);
            return "data:image/png;base64,cGl4ZWxz";
        },
    });
    const elements = new Map(
        ["root", "preview-content", "status", "preview", "diagnostics", "stage", "crash", "crash-details", "retry", "preview-frame", "annotate",
            "annotation-layer", "annotation-snapshot", "annotation-pin",
            "annotation-editor", "annotation-comment", "annotation-send", "annotation-error",
            "preview-tools", "preview-light", "preview-dark"].map((id) => [
            id,
            element(),
        ]),
    );
    elements.get("preview").hidden = true;
    elements.get("crash").hidden = true;
    const window = {
        innerWidth: 320,
        innerHeight: 600,
        matchMedia: () => ({ matches: false, dispatchEvent() {} }),
        addEventListener(type, listener) {
            if (type === "message") onMessage = listener;
        },
        parent: {
            postMessage(message) {
                if (message.method === "tools/call") {
                    const args = message.params.arguments;
                    if (args.png || args.error) {
                        captures.push(args);
                        resolveCapture(args);
                    }
                }
                let error = toolCallError;
                if (
                    failFirstCallTo &&
                    message.params?.name === failFirstCallTo
                ) {
                    failFirstCallTo = undefined;
                    error = { code: -32000, message: "Request timed out" };
                }
                if (message.id !== undefined)
                    queueMicrotask(() =>
                        onMessage({
                            source: window.parent,
                            data: {
                                jsonrpc: "2.0",
                                id: message.id,
                                ...(error &&
                                message.method === "tools/call"
                                    ? { error }
                                    : {
                                          result:
                                              message.method === "tools/call"
                                                  ? handleToolCall(
                                                        message.params,
                                                    )
                                                  : {},
                                      }),
                            },
                        }),
                    );
            },
        },
    };
    Object.defineProperty(window, "devicePixelRatio", {
        get: () => 1,
        configurable: true,
    });
    class MouseEvent {}
    for (const axis of ["offsetX", "offsetY"]) {
        Object.defineProperty(MouseEvent.prototype, axis, {
            get: () => 0,
            configurable: true,
        });
    }
    class HTMLCanvasElement {
        getContext() {}
    }
    class HTMLImageElement {}
    Object.defineProperty(HTMLImageElement.prototype, "src", {
        get() {},
        set() {},
        configurable: true,
    });
    const instance = {
        show: async () => {},
    };
    const interpreter = {
        default: async () => {},
        run_event_loop() {},
        compile_from_string:
            compile ??
            (async () => ({
                component: { create: async () => instance },
                diagnostics: [],
            })),
    };
    const context = {
        window,
        document: {
            addEventListener() {},
            getElementById: (id) => elements.get(id),
            documentElement: { style: {} },
            createElement: element,
        },
        MouseEvent,
        HTMLCanvasElement,
        HTMLImageElement,
        getComputedStyle: () => ({ bottom: "10px" }),
        ResizeObserver: class {
            observe() {}
        },
        console: { error() {} },
        URL,
        WebAssembly,
        Event,
        setTimeout,
        clearTimeout,
        queueMicrotask,
        requestAnimationFrame,
        fetch:
            fetch ??
            (async () => ({ json: async () => ({ version: "1.19.0" }) })),
        importInterpreter: async () => interpreter,
    };
    // The browser loads Wasm here; these tests exercise the view's surrounding lifecycle.
    const ready = runInNewContext(`(async () => {${testScript}})()`, context);
    return {
        captured,
        captures,
        status: elements.get("status"),
        diagnostics: elements.get("diagnostics"),
        element: (id) => elements.get(id),
        retry: () => elements.get("retry").onclick(),
        panic() {
            context.console.error(
                "panicked at test.rs:1:1:\ntest panic\nhttps://example.com/interpreter.js#instance-1:1:1",
            );
        },
        async preview({ result = "structuredContent" } = {}) {
            const preview = { source: "export component Preview {}" };
            await ready;
            onMessage({
                source: window.parent,
                data: {
                    jsonrpc: "2.0",
                    method: "ui/notifications/tool-input",
                    params: {
                        arguments: { source: "export component Preview {}" },
                    },
                },
            });
            onMessage({
                source: window.parent,
                data: {
                    jsonrpc: "2.0",
                    method: "ui/notifications/tool-result",
                    params: {
                        structuredContent: { structuredContent: { previewId: "test-preview", preview } },
                        content: {
                            content: [{ type: "text", text: JSON.stringify({ previewId: "test-preview", preview }) }],
                            isError: false,
                        },
                        _meta: { _meta: { "slint/previewId": "test-preview", "slint/preview": preview } },
                    }[result],
                },
            });
        },
    };
}

test("renders without waiting for version metadata", {
    timeout: 3000,
}, async () => {
    const view = startView({ fetch: () => new Promise(() => {}) });
    await view.preview();
    const capture = await view.captured;
    assert.equal(capture.captureId, "test-capture");
    assert.equal(capture.png, "cGl4ZWxz");
    assert.ok(capture.runtime.startsWith("Slint ("));
});

test("renders when version metadata fails", { timeout: 3000 }, async () => {
    const view = startView({
        fetch: async () => {
            throw new Error("offline");
        },
    });
    await view.preview();
    assert.equal((await view.captured).png, "cGl4ZWxz");
});

for (const result of ["content", "_meta"]) {
    test(`renders a preview restored from the tool result's ${result}`, { timeout: 3000 }, async () => {
        const view = startView({ fetch: () => new Promise(() => {}) });
        await view.preview({ result });
        assert.equal((await view.captured).png, "cGl4ZWxz");
    });
}

test("hides compiler warnings and notes", {
    timeout: 3000,
}, async () => {
    const view = startView({
        compile: async () => ({
            component: { create: async () => ({ show: async () => {} }) },
            diagnostics: [
                {
                    level: 1,
                    message: "test warning",
                    lineNumber: 1,
                    columnNumber: 2,
                },
                {
                    level: 2,
                    message: "test note",
                    lineNumber: 3,
                    columnNumber: 4,
                },
            ],
        }),
    });
    await view.preview();
    assert.equal((await view.captured).png, "cGl4ZWxz");
    assert.equal(view.diagnostics.children.length, 0);
});

test("shows compiler errors without warnings and notes", {
    timeout: 3000,
}, async () => {
    const view = startView({
        compile: async () => ({
            component: null,
            diagnostics: [
                {
                    level: 0,
                    message: "test error",
                    lineNumber: 1,
                    columnNumber: 2,
                },
                {
                    level: 1,
                    message: "test warning",
                    lineNumber: 3,
                    columnNumber: 4,
                },
                {
                    level: 2,
                    message: "test note",
                    lineNumber: 5,
                    columnNumber: 6,
                },
            ],
        }),
    });
    await view.preview();
    const capture = await view.captured;
    assert.equal(capture.error, "main.slint:1:2: error: test error");
    assert.equal(view.diagnostics.children.length, 1);
    assert.equal(view.diagnostics.children[0].className, "error");
    assert.equal(view.diagnostics.children[0].textContent, capture.error);
});

test("retry replaces a late crash with a new preview and clears the panel", {
    timeout: 3000,
}, async () => {
    const calls = [];
    const view = startView({
        callTool({ name, arguments: args }) {
            if (name === "check_slint") {
                calls.push(args.source);
                return { structuredContent: { previewId: "retry-preview" } };
            }
            if (name === "publish_preview")
                return {
                    structuredContent: {
                        previewId: "retry-preview",
                        preview: { source: "export component Preview {}" },
                    },
                };
            return {};
        },
    });
    await view.preview();
    await view.captured;
    view.element("retry").disabled = true;
    view.panic();
    const failure = view.captures.at(-1);
    assert.ok(failure.error.includes("test panic"));
    assert.equal(failure.png, undefined);
    assert.equal(failure.runtime, "Slint 1.19.0 (snapshot)");
    assert.equal(view.element("crash").hidden, false);
    assert.equal(view.element("retry").disabled, false);
    assert.ok(view.element("crash-details").textContent.includes("test panic"));
    assert.equal(view.element("status").textContent, "");
    await view.retry();
    assert.deepEqual(calls, ["export component Preview {}"]);
    assert.equal(view.captures.at(-1).previewId, "retry-preview");
    assert.equal(view.captures.at(-1).png, "cGl4ZWxz");
    assert.equal(view.element("crash").hidden, true);
    assert.equal(view.element("retry").disabled, false);
});

test("a failed retry leaves the crash panel available", {
    timeout: 3000,
}, async () => {
    const view = startView({
        callTool: ({ name }) =>
            name === "check_slint"
                ? {
                      isError: true,
                      content: [{ type: "text", text: "connection lost" }],
                  }
                : {},
    });
    await view.preview();
    await view.captured;
    view.panic();
    await view.retry();
    assert.equal(view.element("crash").hidden, false);
    assert.ok(view.element("status").textContent.includes("connection lost"));
    assert.equal(view.element("retry").disabled, false);
});

test("reports an error for the requested capture when canvas capture fails", {
    timeout: 3000,
}, async () => {
    const view = startView({ captureError: "canvas unavailable" });
    await view.preview();
    const capture = await view.captured;
    assert.equal(capture.previewId, "test-preview");
    assert.equal(capture.captureId, "test-capture");
    assert.ok(
        capture.error.includes(
            "Couldn't capture the preview: canvas unavailable",
        ),
    );
    assert.equal(capture.png, undefined);
});

test("shows the message of a refused tool call", {
    timeout: 3000,
}, async () => {
    const view = startView({
        toolCallError: {
            code: -32000,
            message: "Tool 'publish_preview_capture' is not permitted",
        },
    });
    await view.preview();
    while (!view.status.textContent.startsWith("Couldn't capture")) {
        await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(
        view.status.textContent,
        "Couldn't capture the preview: Tool 'publish_preview_capture' is not permitted",
    );
});

// Browsers run no animation frames in a hidden page or an off-screen iframe.
// Slint can't draw there, so the view must not offer the empty canvas as a screenshot.
test("reports a paused preview until the browser draws it", {
    timeout: 5000,
}, async () => {
    const waitingFrames = [];
    let visible = false;
    let reportPaused;
    const paused = new Promise((resolve) => (reportPaused = resolve));
    const stages = [];
    const view = startView({
        requestAnimationFrame: (callback) =>
            visible ? setTimeout(callback, 0) : waitingFrames.push(callback),
        callTool: ({ name, arguments: { stage } }) => {
            if (name === "publish_preview_capture" && stage) stages.push(stage);
            if (stage === "paused") reportPaused();
            return {};
        },
    });
    await view.preview();
    await paused;
    assert.deepEqual(stages, ["started", "loading", "compiling", "rendering", "paused"]);
    assert.equal(view.captures.length, 0);

    visible = true;
    for (const callback of waitingFrames.splice(0)) callback();
    assert.equal((await view.captured).png, "cGl4ZWxz");
    assert.deepEqual(stages.slice(5), ["rendering", "ready"]);
});

// A first frame that blocks the page runs shortly after the timer that would report the preview as paused.
test("doesn't report a visible preview with a slow first frame as paused", {
    timeout: 5000,
}, async () => {
    const stages = [];
    const view = startView({
        requestAnimationFrame: (callback) => setTimeout(callback, 550),
        callTool: ({ name, arguments: { stage } }) => {
            if (name === "publish_preview_capture" && stage) stages.push(stage);
            return {};
        },
    });
    await view.preview();
    await view.captured;
    assert.ok(!stages.includes("paused"));
});

test("keeps answering capture requests after a poll fails", {
    timeout: 3000,
}, async () => {
    const view = startView({ failFirstCallTo: "poll_preview_capture" });
    await view.preview();
    const capture = await view.captured;
    assert.equal(capture.captureId, "test-capture");
    assert.equal(capture.png, "cGl4ZWxz");
});
