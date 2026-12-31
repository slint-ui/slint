// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore fileloader notacolor
import { test, expect, vi } from "vitest";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

import {
    loadFile,
    loadSource,
    language,
    CompileError,
    StyledText,
    private_api,
    windowSymbol,
    globalsSymbol,
    type Brush,
} from "../dist/index.js";

private_api.initTesting();

const dirname = path.dirname(
    fileURLToPath(import.meta.url).replace("build", "__test__"),
);

// loadFile api
test("loadFile", () => {
    // Test the URL variant here, to ensure that it works (esp. on Windows)
    const demo = loadFile(
        new URL(
            "resources/test.slint",
            import.meta.url.replace("build", "__test__"),
        ),
    ) as any;
    const test = new demo.Test();
    expect(test.check).toBe("Test");

    const errorPath = path.join(dirname, "resources/error.slint");

    let error: CompileError | undefined;
    try {
        loadFile(errorPath);
    } catch (e) {
        error = e as CompileError;
    }
    expect(error).toBeDefined();
    expect(error).toBeInstanceOf(CompileError);

    const formattedDiagnostics = error!.diagnostics
        .map(
            (d) =>
                `[${d.fileName}:${d.lineNumber}:${d.columnNumber}] ${d.message}`,
        )
        .join("\n");
    expect(error!.message).toBe(
        "Could not compile " +
            errorPath +
            `\nDiagnostics:\n${formattedDiagnostics}`,
    );
    expect(error!.diagnostics).toStrictEqual([
        {
            columnNumber: 18,
            level: 0,
            lineNumber: 5,
            message:
                "Missing type. The syntax to declare a property is `property <type> name;`. Only two way bindings can omit the type",
            fileName: errorPath,
        },
        {
            columnNumber: 22,
            level: 0,
            lineNumber: 5,
            message: "Syntax error: expected ';'",
            fileName: errorPath,
        },
        {
            columnNumber: 22,
            level: 0,
            lineNumber: 5,
            message: "Parse error",
            fileName: errorPath,
        },
    ]);
});

test("loadFile constructor parameters", () => {
    const demo = loadFile(
        path.join(dirname, "resources/test-constructor.slint"),
    ) as any;
    let hello = "";
    let goodbye = "";
    const test = new demo.Test({
        say_hello: function () {
            hello = "hello";
        },
        // A name declared with a dash is settable under either spelling.
        say_goodbye: function () {
            goodbye = "goodbye";
        },
        check: "test",
        "check-again": "test again",
    });

    test.say_hello();
    test.say_goodbye();

    expect(test.check).toBe("test");
    expect(test.check_again).toBe("test again");
    expect(hello).toBe("hello");
    expect(goodbye).toBe("goodbye");
});

test("loadFile component instances and modules are sealed", () => {
    const demo = loadFile(path.join(dirname, "resources/test.slint")) as any;

    {
        let thrownError: any;
        try {
            demo.no_such_property = 42;
        } catch (error) {
            thrownError = error;
        }
        expect(thrownError).toBeDefined();
        expect(thrownError).toBeInstanceOf(TypeError);
    }

    const test = new demo.Test();
    expect(test.check).toBe("Test");

    {
        let thrownError: any;
        try {
            test.no_such_callback = () => {};
        } catch (error) {
            thrownError = error;
        }
        expect(thrownError).toBeDefined();
        expect(thrownError).toBeInstanceOf(TypeError);
    }
});

// loadSource api
test("loadSource", () => {
    const source = `export component Test {
        out property <string> check: "Test";
    }`;
    const path = "api.spec.ts";
    const demo = loadSource(source, path) as any;
    const test = new demo.Test();
    expect(test.check).toBe("Test");

    const errorSource = `export component Error {
        out property bool> check: "Test";
    }`;

    let error: CompileError | undefined;
    try {
        loadSource(errorSource, path);
    } catch (e) {
        error = e as CompileError;
    }
    expect(error).toBeDefined();
    expect(error).toBeInstanceOf(CompileError);

    const formattedDiagnostics = error!.diagnostics
        .map(
            (d) =>
                `[${d.fileName}:${d.lineNumber}:${d.columnNumber}] ${d.message}`,
        )
        .join("\n");
    expect(error!.message).toBe(
        "Could not compile " + path + `\nDiagnostics:\n${formattedDiagnostics}`,
    );
    // console.log(error?.diagnostics)
    expect(error!.diagnostics).toStrictEqual([
        {
            columnNumber: 22,
            level: 0,
            lineNumber: 2,
            message:
                "Missing type. The syntax to declare a property is `property <type> name;`. Only two way bindings can omit the type",
            fileName: path,
        },
        {
            columnNumber: 26,
            level: 0,
            lineNumber: 2,
            message: "Syntax error: expected ';'",
            fileName: path,
        },
        {
            columnNumber: 26,
            level: 0,
            lineNumber: 2,
            message: "Parse error",
            fileName: path,
        },
    ]);
});

test("non-windowed components have no `window` but can be shown and hidden", () => {
    const source = `
        export component Win inherits Window {
            in-out property <string> name: "world";
        }
        export component Tray inherits SystemTrayIcon {
            callback do-something();
        }
    `;
    const mod = loadSource(source, "api.spec.ts") as any;

    const win = new mod.Win();
    const tray = new mod.Tray();

    expect(win.window).toBeDefined();
    expect(win[windowSymbol].visible).toBe(false);
    expect(() => tray.window).toThrow();
    expect(() => tray[windowSymbol]).toThrow();
    tray.hide();
    tray.show();
});

test("properties, callbacks, and functions hide built-ins", () => {
    const warn = vi.spyOn(process, "emitWarning").mockImplementation(() => {});
    const source = `
        export component HidesBuiltins inherits Window {
            in-out property <int> window: 3;
            in-out property <int> run: 4;
            callback show() -> int;
            public function hide() -> int { return 2; }
        }`;
    const mod = loadSource(source, "api.spec.ts") as any;
    loadSource(source, "api.spec.ts");
    const app = new mod.HidesBuiltins({ show: () => 1 });

    expect(app.window).toBe(3);
    expect(app.run).toBe(4);
    expect(app.show()).toBe(1);
    expect(app.hide()).toBe(2);
    expect(app[windowSymbol].maximized).toBe(false);

    // Once per hidden built-in, though the source was loaded twice.
    expect(warn.mock.calls).toStrictEqual(
        ["run", "window", "show", "hide"].map((name) => [
            `HidesBuiltins: '${name}' hides the built-in ${name}`,
            { code: "SLINT_SHADOWED_BUILTIN" },
        ]),
    );
    warn.mockRestore();
});

test("a property hides a global of the same name", () => {
    const warn = vi.spyOn(process, "emitWarning").mockImplementation(() => {});
    const mod = loadSource(
        `export global settings {
            in-out property <int> val: 99;
        }
        export component HidesGlobal {
            in-out property <int> settings: 42;
        }`,
        "api.spec.ts",
    ) as any;
    const app = new mod.HidesGlobal();

    expect(app.settings).toBe(42);
    expect(app[globalsSymbol].settings.val).toBe(99);
    expect(warn).toHaveBeenCalledWith(
        "HidesGlobal: 'settings' hides the global settings",
        { code: "SLINT_SHADOWED_BUILTIN" },
    );
    warn.mockRestore();
});

test("quiet doesn't warn about hidden built-ins", () => {
    const warn = vi.spyOn(process, "emitWarning").mockImplementation(() => {});
    const mod = loadSource(
        `export component QuietTray inherits SystemTrayIcon {
            in-out property <int> window: 3;
        }`,
        "api.spec.ts",
        { quiet: true },
    ) as any;

    expect(new mod.QuietTray().window).toBe(3);
    expect(warn).not.toHaveBeenCalled();
    warn.mockRestore();
});

test("loadSource prints the warnings unless quiet", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    // The `:=` syntax to declare a component is deprecated.
    const source = "export Old := Window {}";
    loadSource(source, "api.spec.ts");
    expect(warn).toHaveBeenCalledWith(expect.stringContaining("Warning:"));
    warn.mockClear();
    loadSource(source, "api.spec.ts", { quiet: true });
    expect(warn).not.toHaveBeenCalled();
    warn.mockRestore();
});

test("loadSource constructor parameters", () => {
    const source = `export component Test {
        callback say_hello();
        callback say-goodbye();
        in-out property <string> check;
        in-out property <string> check-again;
    }`;
    const path = "api.spec.ts";
    const demo = loadSource(source, path) as any;
    let hello = "";
    let goodbye = "";
    const test = new demo.Test({
        say_hello: function () {
            hello = "hello";
        },
        // A name declared with a dash is settable under either spelling.
        "say-goodbye": function () {
            goodbye = "goodbye";
        },
        check: "test",
        check_again: "test again",
    });

    test.say_hello();
    test.say_goodbye();

    expect(test.check).toBe("test");
    expect(test.check_again).toBe("test again");
    expect(hello).toBe("hello");
    expect(goodbye).toBe("goodbye");
});

test("loadSource component instances and modules are sealed", () => {
    const source = `export component Test {
        out property <string> check: "Test";
    }`;
    const path = "api.spec.ts";
    const demo = loadSource(source, path) as any;

    {
        let thrownError: any;
        try {
            demo.no_such_property = 42;
        } catch (error) {
            thrownError = error;
        }
        expect(thrownError).toBeDefined();
        expect(thrownError).toBeInstanceOf(TypeError);
    }

    const test = new demo.Test();
    expect(test.check).toBe("Test");

    {
        let thrownError: any;
        try {
            test.no_such_callback = () => {};
        } catch (error) {
            thrownError = error;
        }
        expect(thrownError).toBeDefined();
        expect(thrownError).toBeInstanceOf(TypeError);
    }
});

test("loadFile struct", () => {
    const demo = loadFile(
        path.join(dirname, "resources/test-struct.slint"),
    ) as any;

    const test = new demo.Test({
        check: new demo.TestStruct(),
    });

    expect(test.check).toStrictEqual({ text: "", flag: false, value: 0 });
});

test("loadFile struct constructor parameters", () => {
    const demo = loadFile(
        path.join(dirname, "resources/test-struct.slint"),
    ) as any;

    const test = new demo.Test({
        check: new demo.TestStruct({ text: "text", flag: true, value: 12 }),
    });

    expect(test.check).toStrictEqual({ text: "text", flag: true, value: 12 });

    test.check = new demo.TestStruct({
        text: "hello world",
        flag: false,
        value: 8,
    });
    expect(test.check).toStrictEqual({
        text: "hello world",
        flag: false,
        value: 8,
    });
});

test("loadFile struct constructor more parameters", () => {
    const demo = loadFile(
        path.join(dirname, "resources/test-struct.slint"),
    ) as any;

    const test = new demo.Test({
        check: new demo.TestStruct({
            text: "text",
            flag: true,
            value: 12,
            noProp: "hello",
        }),
    });

    expect(test.check).toStrictEqual({ text: "text", flag: true, value: 12 });
});

test("loadFile enum", () => {
    const demo = loadFile(
        path.join(dirname, "resources/test-enum.slint"),
    ) as any;

    const test = new demo.Test({
        check: demo.TestEnum.b,
    });

    expect(test.check).toStrictEqual("b");

    test.check = demo.TestEnum.c;

    expect(test.check).toStrictEqual("c");
});

test("language builtin enums: values and round-trip", () => {
    expect(language.ColorScheme.Dark).toStrictEqual("dark");
    expect(language.ColorScheme.Light).toStrictEqual("light");
    expect(language.ColorScheme.Unknown).toStrictEqual("unknown");
    expect(language.PointerEventButton.Left).toStrictEqual("left");
    expect(language.PointerEventKind.Down).toStrictEqual("down");

    // Round-trip a builtin enum value through a Slint property.
    const source = `export component App {
        in-out property <ColorScheme> scheme: ColorScheme.unknown;
    }`;
    const demo = loadSource(source, "language.spec.ts") as any;
    const app = new demo.App();
    app.scheme = language.ColorScheme.Dark;
    expect(app.scheme).toStrictEqual("dark");

    // Type-position usage compiles: language.ColorScheme is also a type.
    const scheme: language.ColorScheme = language.ColorScheme.Light;
    expect(scheme).toStrictEqual("light");
});

test("language builtin structs: factory defaults", () => {
    // Calling a factory with no args must produce a fully-populated value with
    // the Slint-documented defaults for each field.
    const mods = language.KeyboardModifiers();
    expect(mods).toStrictEqual({
        alt: false,
        control: false,
        shift: false,
        meta: false,
    });

    const evt = language.PointerEvent();
    // PointerEventButton's first variant is `Other`, PointerEventKind's is `Cancel` —
    // these match the Rust `Default` impl for the enums.
    expect(evt.button).toStrictEqual("other");
    expect(evt.kind).toStrictEqual("cancel");
    expect(evt.touch_finger_id).toStrictEqual(0);
    expect(evt.is_activation_click).toStrictEqual(false);
    expect(evt.modifiers).toStrictEqual(language.KeyboardModifiers());
});

test("language builtin structs: factory overrides", () => {
    // Overriding selected fields keeps the defaults for the rest. The factory
    // accepts `Partial<T>` and returns the strict `T`, so consumers can rely on
    // every field being present when reading.
    const evt = language.PointerEvent({
        button: language.PointerEventButton.Left,
        kind: language.PointerEventKind.Down,
        modifiers: language.KeyboardModifiers({ control: true }),
    });
    expect(evt.button).toStrictEqual("left");
    expect(evt.kind).toStrictEqual("down");
    expect(evt.modifiers.control).toStrictEqual(true);
    expect(evt.modifiers.alt).toStrictEqual(false);
    expect(evt.touch_finger_id).toStrictEqual(0);

    // Type-position usage: the type alias is the strict shape.
    const typed: language.PointerEvent = evt;
    expect(typed.button).toStrictEqual("left");
});

test("language.DropEvent: factory produces a fully-shaped object", () => {
    const evt = language.DropEvent({ proposed_action: "copy" });
    expect(evt.proposed_action).toStrictEqual("copy");
    expect(evt.position).toStrictEqual({ x: 0, y: 0 });
    // The TypeScript type alias is the strict shape.
    const typed: language.DropEvent = evt;
    expect(typed.proposed_action).toStrictEqual("copy");
});

test("loadSource styled-text property get/set", () => {
    const source = `export component App {
        in-out property <styled-text> content;
    }`;
    const demo = loadSource(source, "api.spec.ts") as any;
    const app = new demo.App();

    const st = StyledText.fromPlainText("hello world");
    app.content = st;

    const result = app.content;
    expect(result).toBeInstanceOf(StyledText);
    expect(result.equals(st)).toBe(true);
});

test("loadSource styled-text property with markdown", () => {
    const source = `export component App {
        in-out property <styled-text> content;
    }`;
    const demo = loadSource(source, "api.spec.ts") as any;
    const app = new demo.App();

    const st = StyledText.fromMarkdown("**bold** and *italic*");
    app.content = st;

    const result = app.content;
    expect(result).toBeInstanceOf(StyledText);
    expect(result.equals(st)).toBe(true);
});

test("loadSource styled-text default is returned as StyledText", () => {
    const source = `export component App {
        in-out property <styled-text> content;
    }`;
    const demo = loadSource(source, "api.spec.ts") as any;
    const app = new demo.App();

    const result = app.content;
    expect(result).toBeInstanceOf(StyledText);
});

test("loadSource styled-text in callback argument", () => {
    const source = `export component App {
        in-out property <styled-text> content;
        callback format(styled-text) -> styled-text;
    }`;
    const demo = loadSource(source, "api.spec.ts") as any;
    const app = new demo.App({
        format: (st: InstanceType<typeof StyledText>) => {
            expect(st).toBeInstanceOf(StyledText);
            return StyledText.fromPlainText("formatted");
        },
    });

    const input = StyledText.fromPlainText("input");
    const result = app.format(input);
    expect(result).toBeInstanceOf(StyledText);
    expect(result.equals(StyledText.fromPlainText("formatted"))).toBe(true);
});

test("loadSource styled-text constructor parameter", () => {
    const source = `export component App {
        in-out property <styled-text> content;
    }`;
    const demo = loadSource(source, "api.spec.ts") as any;
    const st = StyledText.fromPlainText("initial");
    const app = new demo.App({ content: st });

    const result = app.content;
    expect(result).toBeInstanceOf(StyledText);
    expect(result.equals(st)).toBe(true);
});

test("loadSource styled-text with inline markdown expression", () => {
    const source = `export component App {
        out property <styled-text> content: @markdown("hello **world**");
    }`;
    const demo = loadSource(source, "api.spec.ts") as any;
    const app = new demo.App();

    const result = app.content;
    expect(result).toBeInstanceOf(StyledText);

    const expected = StyledText.fromMarkdown("hello **world**");
    expect(result.equals(expected)).toBe(true);
});

test("StyledText.fromMarkdown throws on unsupported HTML tag", () => {
    let thrownError: any;
    try {
        StyledText.fromMarkdown("<span>text</span>");
    } catch (error) {
        thrownError = error;
    }
    expect(thrownError).toBeDefined();
    expect(thrownError).toBeInstanceOf(Error);
    expect(thrownError.message).toBe("HTML tag <span> is not supported");
});

test("StyledText.fromMarkdown throws on unsupported markdown syntax", () => {
    let thrownError: any;
    try {
        StyledText.fromMarkdown("---");
    } catch (error) {
        thrownError = error;
    }
    expect(thrownError).toBeDefined();
    expect(thrownError).toBeInstanceOf(Error);
    expect(thrownError.message).toBe(
        "Markdown horizontal rules are not supported",
    );
});

test("StyledText.fromMarkdown throws on invalid color", () => {
    let thrownError: any;
    try {
        StyledText.fromMarkdown('<font color="notacolor">text</font>');
    } catch (error) {
        thrownError = error;
    }
    expect(thrownError).toBeDefined();
    expect(thrownError).toBeInstanceOf(Error);
    expect(thrownError.message).toBe("Invalid color value 'notacolor'");
});

test("StyledText.fromMarkdown reports multiple errors", () => {
    let thrownError: any;
    try {
        StyledText.fromMarkdown('<div>block</div>\n<img src="x">');
    } catch (error) {
        thrownError = error;
    }
    expect(thrownError).toBeDefined();
    expect(thrownError).toBeInstanceOf(Error);
    expect(thrownError.message).toContain("are not supported");
    // The message contains multiple errors separated by newlines
    const lines = thrownError.message.split("\n");
    expect(lines.length).toBeGreaterThanOrEqual(2);
});

// Images load from below the base directory only, and any other shows its alt text.
test("StyledText.fromMarkdownWithImages", () => {
    const baseDir = path.join(dirname, "resources");
    const load = (markdown: string) =>
        StyledText.fromMarkdownWithImages(markdown, baseDir);
    // A loaded image makes the text differ from the one that shows its alt text.
    const showsAlt = (markdown: string) =>
        load(markdown).equals(StyledText.fromMarkdown(markdown));

    expect(showsAlt("![a](rgb.png)")).toBe(false);
    expect(showsAlt("![a](missing.png)")).toBe(true);
    // The file exists, but outside of the base directory.
    expect(
        showsAlt("![a](../../../../logo/slint-logo-square-light-128x128.png)"),
    ).toBe(true);
    expect(() => load("---")).toThrow(
        "Markdown horizontal rules are not supported",
    );
});

test("file loader", () => {
    const testSource = `export component Test {
       in-out property <string> text: "Hello World";
    }`;
    const demo = loadFile(
        path.join(dirname, "resources/test-fileloader.slint"),
        {
            fileLoader: (path) => {
                if (path.includes("lib.slint")) {
                    return testSource;
                }
                return "";
            },
        },
    ) as any;

    const test = new demo.App();

    expect(test.test_text).toStrictEqual("Hello World");
});

test("Brush read from a color property", () => {
    const demo = loadSource(
        `export component App {
            in-out property <color> background: #336699;
            in-out property <color> faded: #33669980;
        }`,
        "",
    ) as any;
    const app = new demo.App();

    const background = app.background as private_api.SlintBrush;

    expect(background.color).toStrictEqual({
        red: 0x33,
        green: 0x66,
        blue: 0x99,
        alpha: 255,
    });
    expect(background.toString()).toBe("#336699");
    expect(background.isOpaque).toBe(true);
    expect(background.brighter(0.5).toString()).toBe("#4c99e6");
    expect(background.withAlpha(0).isTransparent).toBe(true);
    expect(app.faded.toString()).toBe("#33669980");
    expect(app.faded.transparentize(1).isTransparent).toBe(true);

    app.background = background.darker(0.5);
    expect(app.background.toString()).toBe("#224466");
});

test("assign brushes to brush and color properties", () => {
    const demo = loadSource(
        `export component App {
            in-out property <brush> gradient: @linear-gradient(90deg, red 0%, blue 100%);
            in-out property <brush> target;
            in-out property <color> color;
        }`,
        "",
    ) as any;
    const app = new demo.App();

    // The gradient used to be replaced by its first color.
    app.target = app.gradient;
    expect(app.target.toString()).toBe(app.gradient.toString());

    // A `color` property used to reject a `Brush` with a `color`.
    const plain: Brush = { color: { red: 1, green: 2, blue: 3 } };
    app.color = plain;
    expect(app.color.toString()).toBe("#010203");
});

test("assign a color string", () => {
    const demo = loadSource(
        `export component App { in-out property <color> c; }`,
        "",
    ) as any;
    const app = new demo.App();

    // A translucent color used to read back as a string it couldn't parse.
    app.c = "#33669980";
    expect(app.c.toString()).toBe("#33669980");
    app.c = app.c.toString();
    expect(app.c.toString()).toBe("#33669980");

    app.c = "#abc";
    expect(app.c.toString()).toBe("#aabbcc");
    app.c = "RebeccaPurple";
    expect(app.c.toString()).toBe("#663399");
    app.c = "transparent";
    expect(app.c.isTransparent).toBe(true);
    for (const string of ["not a color", "rgb(255, 0, 0)"]) {
        expect(() => {
            app.c = string;
        }).toThrow(`Could not convert ${string} to Brush.`);
    }
});
