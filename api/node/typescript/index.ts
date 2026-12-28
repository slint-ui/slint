// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import { dirname } from "node:path";
import * as napi from "../binding.cjs";
export {
    Diagnostic,
    DiagnosticLevel,
    RgbaColor,
    CloseRequestResponse,
    DataTransfer,
    StyledText,
    Keys,
} from "../binding.cjs";

import { Model } from "./models";
export { Model };

/**
 * A brush describes how a shape, such as a rectangle, path or even text, is filled.
 *
 * A `brush` or `color` property takes an object with a `color`, or a brush read from another property.
 * It also takes a color string as a `.slint` file writes it, such as `"#ff000080"` or `"blue"`.
 *
 * Reading a `brush` or `color` property returns a brush whose `toString()` returns a color as `#rrggbb`,
 * or `#rrggbbaa` if it isn't opaque.
 * It returns a linear or radial gradient in the syntax of CSS, with alpha channels from 0 to 255,
 * such as `linear-gradient(90deg, rgba(255, 0, 0, 255) 0%, rgba(0, 0, 255, 255) 100%)`.
 */
export interface Brush {
    /**
     * The color of a solid color brush. If it isn't set, the brush is transparent.
     * For a gradient, the color of its first stop.
     */
    color?: napi.RgbaColor;
}

export {
    ArrayModel,
    FilterModel,
    MapModel,
    ReverseModel,
    SortModel,
} from "./models";

export { language } from "./generated/language";

import * as platform from "./platform";
export { platform };

import { Diagnostic } from "../binding.cjs";

import { fileURLToPath } from "node:url";

/**
 *  Represents a two-dimensional point.
 */
export interface Point {
    /**
     * Defines the x coordinate of the point.
     */
    x: number;

    /**
     * Defines the y coordinate of the point.
     */
    y: number;
}

/**
 *  Represents a two-dimensional size.
 */
export interface Size {
    /**
     * Defines the width length of the size.
     */
    width: number;

    /**
     * Defines the height length of the size.
     */
    height: number;
}

/**
 * Options for {@link Window.showWithOptions}.
 */
export interface WindowOptions {
    /**
     * Shows the window with `parent` as parent window.
     *
     * Use it for a window that belongs to another window, such as a tool palette, an inspector, or a non-modal dialog.
     * Apple's Human Interface Guidelines call this kind of window a [panel](https://developer.apple.com/design/human-interface-guidelines/panels).
     *
     * The window always stays above its parent, even while the parent has focus.
     * Unlike a window with `always-on-top`, it doesn't stay above other windows.
     * Hiding the parent hides the window.
     * The window doesn't block input to its parent.
     * If the platform doesn't support parent windows, Slint shows it as a normal window.
     */
    parent?: Window;
}

/**
 * This type represents a window towards the windowing system, that's used to render the
 * scene of a component. It provides API to control windowing system specific aspects such
 * as the position on the screen.
 */
export interface Window {
    /** Gets or sets the logical position of the window on the screen. */
    logicalPosition: Point;

    /** Gets or sets the physical position of the window on the screen. */
    physicalPosition: Point;

    /** Gets or sets the logical size of the window on the screen, */
    logicalSize: Size;

    /** Gets or sets the physical size of the window on the screen, */
    physicalSize: Size;

    /** Gets or sets the window's fullscreen state. */
    fullscreen: boolean;

    /** Gets or sets the window's maximized state. */
    maximized: boolean;

    /** Gets or sets the window's minimized state. */
    minimized: boolean;

    /**
     * Returns the visibility state of the window. This function can return false even if you previously called show()
     * on it, for example if the user minimized the window.
     */
    get visible(): boolean;

    /**
     * Shows the window on the screen. An additional strong reference on the
     * associated component is maintained while the window is visible.
     */
    show(): void;

    /**
     * Shows the window on the screen, like {@link Window.show}, with the given options.
     *
     * ```js
     * window.showWithOptions({ parent: mainWindow });
     * ```
     *
     * Throws an error if the options set a parent and the window is already shown,
     * or if the component of either window no longer exists.
     */
    showWithOptions(options?: WindowOptions): void;

    /** Hides the window, so that it is not visible anymore. */
    hide(): void;

    /** Issues a request to the windowing system to re-render the contents of the window. */
    requestRedraw(): void;

    /**
     * Sets the callback that's invoked when the user tries to close the window.
     * The callback returns whether to hide the window or to keep it open.
     *
     * ```js
     * app.window.onCloseRequested(() => {
     *     if (hasUnsavedChanges()) {
     *         return slint.CloseRequestResponse.KeepWindowShown;
     *     }
     *     return slint.CloseRequestResponse.HideWindow;
     * });
     * ```
     */
    onCloseRequested(callback: () => napi.CloseRequestResponse): void;

    /**
     * Dispatches a window event to the scene.
     *
     * Returns whether the scene accepted the event or rejected it.
     */
    dispatchEvent(
        event: platform.WindowEvent,
    ): platform.WindowEventDispatchResult;
}

/**
 * An image data type that can be displayed by the Image element.
 *
 * This interface is inspired by the web [ImageData](https://developer.mozilla.org/en-US/docs/Web/API/ImageData) interface.
 *
 * Use {@link ImageData.loadFromPath} or {@link ImageData.loadFromData} to load an image file,
 * or pass an object with the `width`, `height`, and RGBA `data` of the pixels.
 * Pass `undefined` for an empty image.
 *
 * ```js
 * app.icon = slint.ImageData.loadFromPath("icons/app.svg");
 * app.preview = { width: 1, height: 1, data: new Uint8Array([255, 0, 0, 255]) };
 * ```
 */
export interface ImageData {
    /**
     * Returns the path of the image, if it was loaded from disk. Otherwise
     * the property is undefined.
     */
    readonly path?: string;

    /**
     *  Returns the image as buffer.
     */
    get data(): Uint8Array;

    /**
     * Returns the width of the image in pixels.
     */
    get width(): number;

    /**
     *  Returns the height of the image in pixels.
     */
    get height(): number;
}

/**
 * Use these functions to load an {@link ImageData} from an image file.
 * The supported formats are SVG, PNG, and JPEG.
 */
export const ImageData = {
    /**
     * Loads the image from the file at `path`.
     *
     * @throws {Error} if the file can't be read or isn't a supported image.
     */
    loadFromPath(path: string): ImageData {
        return napi.SlintImageData.loadFromPath(path);
    },

    /**
     * Loads the image from `data`, the content of an image file.
     *
     * `format` is the lowercase file extension of the data, such as `"png"` or `"svg"`.
     * Without it, the format is guessed from the data.
     * Only SVG data that starts with `<?xml` or `<svg` is recognized.
     *
     * @throws {Error} if the data isn't a supported image.
     */
    loadFromData(data: Uint8Array, format?: string): ImageData {
        return napi.SlintImageData.loadFromData(data, format);
    },
};

/**
 * The key of the {@link Window} of a component.
 * `component[windowSymbol]` is the same as `component.window`.
 * Use it to access the window even when a property, callback, or function of the component is called `window`.
 */
export const windowSymbol: unique symbol = Symbol("slint.windowSymbol");

/**
 * The key of the globals of a component, by their name in JavaScript.
 * For a global `Logic`, `component[globalsSymbol].Logic` is the same as `component.Logic`.
 * Use it to access the global even when a property, callback, or function of the component is called `Logic`.
 */
export const globalsSymbol: unique symbol = Symbol("slint.globalsSymbol");

/**
 * This interface describes the public API of a Slint component that is common to all instances. Use this to
 * show() the window on the screen, access the window and subsequent window properties, or start the
 * Slint event loop with run().
 *
 * Use `windowSymbol` and `globalsSymbol` to access the window and the globals,
 * even when a property, callback, or function of the component has the same name:
 *
 * ```js
 * app[slint.windowSymbol];          // the same as app.window
 * app[slint.globalsSymbol].Logic;   // the same as app.Logic, for a global Logic
 * ```
 */
export interface ComponentHandle {
    /**
     * Shows the window and runs the event loop. The returned promise is resolved when the event loop
     * is terminated, for example when the last window is closed and the last visible system tray
     * icon is hidden, or when {@link quitEventLoop} is called.
     *
     * This function is a convenience for calling {@link show}, followed by {@link runEventLoop}, and
     * {@link hide} when the event loop's promise is resolved.
     */
    run(): Promise<unknown>;

    /**
     * Shows the component's window on the screen.
     * For a component inheriting `SystemTrayIcon`, sets its `visible` property to `true`.
     */
    show(): void;

    /**
     * Hides the component's window, so that it is not visible anymore.
     * For a component inheriting `SystemTrayIcon`, sets its `visible` property to `false`.
     */
    hide(): void;

    /**
     * Returns the {@link Window} associated with this component instance.
     * The window API can be used to control different aspects of the integration into the windowing system, such as the position on the screen.
     *
     * Throws an error when accessed on non-windowed components such as ones inheriting from `SystemTrayIcon`.
     */
    get window(): Window;

    /**
     * The {@link Window} of the component.
     */
    readonly [windowSymbol]: Window;

    /**
     * The globals of the component, by their name in JavaScript.
     */
    readonly [globalsSymbol]: Readonly<Record<string, any>>;
}

const componentInstance = Symbol("componentInstance");

/**
 * @hidden
 */
class Component implements ComponentHandle {
    [key: string]: unknown;
    declare readonly [globalsSymbol]: Readonly<Record<string, any>>;
    declare readonly [componentInstance]: napi.ComponentInstance;

    /**
     * @hidden
     */
    constructor(
        instance: napi.ComponentInstance,
        componentGlobals: Record<string, any>,
    ) {
        Object.defineProperty(this, componentInstance, { value: instance });
        Object.defineProperty(this, globalsSymbol, {
            value: Object.freeze(componentGlobals),
        });
    }

    get [windowSymbol](): Window {
        return this[componentInstance].window();
    }

    get window(): Window {
        return this[windowSymbol];
    }

    async run() {
        this[componentInstance].show();
        await runEventLoop();
        this[componentInstance].hide();
    }

    show(): void {
        this[componentInstance].show();
    }

    hide(): void {
        this[componentInstance].hide();
    }
}

const componentHandleNames = new Set(["run", "show", "hide", "window"]);

const warnings = new Set<string>();

function warnOnce(message: string, code: string) {
    if (!warnings.has(message)) {
        warnings.add(message);
        process.emitWarning(message, { code });
    }
}

function warnAboutShadowedBuiltins(definition: napi.ComponentDefinition) {
    const memberNames = new Set(
        [
            ...definition.properties.map((prop) => prop.name),
            ...definition.callbacks,
            ...definition.functions,
        ].map(translateName),
    );
    for (const name of memberNames) {
        if (componentHandleNames.has(name)) {
            warnOnce(
                `${definition.name}: '${name}' hides the built-in ${name}`,
                "SLINT_SHADOWED_BUILTIN",
            );
        }
    }
    for (const globalName of definition.globals) {
        const jsName = translateName(globalName);
        if (memberNames.has(jsName)) {
            warnOnce(
                `${definition.name}: '${jsName}' hides the global ${globalName}`,
                "SLINT_SHADOWED_BUILTIN",
            );
        } else if (componentHandleNames.has(jsName)) {
            warnOnce(
                `${definition.name}: the global ${globalName} hides the built-in ${jsName}`,
                "SLINT_SHADOWED_BUILTIN",
            );
        }
    }
}

interface MemberAccess {
    getProperty(name: string): unknown;
    setProperty(name: string, value: unknown): void;
    invoke(name: string, args: unknown[]): unknown;
    setCallback(name: string, callback: (...args: any[]) => any): void;
}

/** Defines the properties, callbacks, and functions on `target`, under their name in JavaScript. */
function defineMembers(
    target: object,
    members: {
        properties: { name: string }[];
        callbacks: string[];
        functions: string[];
    },
    access: MemberAccess,
) {
    for (const prop of members.properties) {
        Object.defineProperty(target, translateName(prop.name), {
            get: () => access.getProperty(prop.name),
            set: (value) => access.setProperty(prop.name, value),
            enumerable: true,
        });
    }
    for (const cb of members.callbacks) {
        Object.defineProperty(target, translateName(cb), {
            get:
                () =>
                (...args: unknown[]) =>
                    access.invoke(cb, args),
            set: (callback) => access.setCallback(cb, callback),
            enumerable: true,
        });
    }
    for (const fn of members.functions) {
        Object.defineProperty(target, translateName(fn), {
            get:
                () =>
                (...args: unknown[]) =>
                    access.invoke(fn, args),
            enumerable: true,
        });
    }
}

function createGlobal(
    instance: napi.ComponentInstance,
    definition: napi.ComponentDefinition,
    globalName: string,
): Record<string, unknown> {
    const globalObject = Object.create({});
    defineMembers(
        globalObject,
        {
            properties: definition.globalProperties(globalName) ?? [],
            callbacks: definition.globalCallbacks(globalName) ?? [],
            functions: definition.globalFunctions(globalName) ?? [],
        },
        {
            getProperty: (name) => instance.getGlobalProperty(globalName, name),
            setProperty: (name, value) =>
                instance.setGlobalProperty(globalName, name, value),
            invoke: (name, args) =>
                instance.invokeGlobal(globalName, name, args),
            setCallback: (name, callback) =>
                instance.setGlobalCallback(globalName, name, callback),
        },
    );
    return globalObject;
}

function formatDiagnostic(d: napi.Diagnostic): string {
    if (!d.fileName) {
        return d.message;
    }
    return `[${d.fileName}:${d.lineNumber}:${d.columnNumber}] ${d.message}`;
}

/**
 * Represents an errors that can be emitted by the compiler.
 */
export class CompileError extends Error {
    /**
     * List of {@link Diagnostic} items emitted while compiling .slint code.
     */
    diagnostics: napi.Diagnostic[];

    /**
     * Creates a new CompileError.
     *
     * @param message human-readable description of the error.
     * @param diagnostics represent a list of diagnostic items emitted while compiling .slint code.
     */
    constructor(message: string, diagnostics: napi.Diagnostic[]) {
        const formattedDiagnostics = diagnostics
            .map(formatDiagnostic)
            .join("\n");

        let formattedMessage = message;
        if (diagnostics.length > 0) {
            formattedMessage += `\nDiagnostics:\n${formattedDiagnostics}`;
        }

        super(formattedMessage);
        this.diagnostics = diagnostics;
    }
}

/**
 * LoadFileOptions are used to defines different optional parameters that can be used to configure the compiler.
 */
export interface LoadFileOptions {
    /**
     * If set to true, no warning is printed while loading.
     */
    quiet?: boolean;

    /**
     * Sets the widget style the compiler is currently using when compiling .slint files.
     */
    style?: string;

    /**
     * Sets the include paths used for looking up `.slint` imports to the specified vector of paths.
     * These paths come before the include paths of the project file.
     */
    includePaths?: Array<string>;

    /**
     * Sets library paths used for looking up `@library` imports to the specified map of library names to paths.
     * A library here replaces the project file's library of the same name.
     * The project file's other libraries stay available.
     */
    libraryPaths?: Record<string, string>;

    /**
     * @hidden
     */
    fileLoader?: (path: string) => string;

    /** @hidden */
    loadProjectFile?: boolean;
}

type LoadData =
    | {
          fileData: {
              filePath: string;
              options?: LoadFileOptions;
          };
          from: "file";
      }
    | {
          fileData: {
              source: string;
              filePath: string;
              options?: LoadFileOptions;
          };
          from: "source";
      };

function translateName(key: string): string {
    return key.replace(/-/g, "_");
}

function loadSlint(loadData: LoadData): Object {
    const { filePath, options } = loadData.fileData;

    const compiler = new napi.ComponentCompiler();
    const projectRoot = options?.loadProjectFile
        ? dirname(filePath)
        : undefined;
    if (projectRoot !== undefined) {
        compiler.projectRoot = projectRoot;
    }

    if (typeof options !== "undefined") {
        if (typeof options.style !== "undefined") {
            compiler.style = options.style;
        }
        if (typeof options.includePaths !== "undefined") {
            compiler.includePaths = options.includePaths;
        }
        if (typeof options.libraryPaths !== "undefined") {
            compiler.libraryPaths = options.libraryPaths;
        }
        if (typeof options.fileLoader !== "undefined") {
            compiler.fileLoader = options.fileLoader;
        }
    }

    let live =
        loadData.from === "file" &&
        process.env.SLINT_LIVE_PREVIEW !== undefined;
    const liveUnavailable = (reason: string) => {
        warnOnce(
            `SLINT_LIVE_PREVIEW is set, but the live preview couldn't start. ${reason}`,
            "SLINT_LIVE_PREVIEW",
        );
        live = false;
    };
    if (live && !napi.buildFeatures().includes("live-preview")) {
        liveUnavailable(
            "Install slint-ui-dev, at the same version as slint-ui, to use it.",
        );
    } else if (live && options?.fileLoader !== undefined) {
        liveUnavailable("It doesn't support a fileLoader.");
    }
    const definitions =
        loadData.from === "file"
            ? compiler.buildFromPath(filePath)
            : compiler.buildFromSource(loadData.fileData.source, filePath);
    const diagnostics = compiler.diagnostics;

    if (diagnostics.length > 0) {
        if (options?.quiet !== true) {
            for (const d of diagnostics) {
                switch (d.level) {
                    case napi.DiagnosticLevel.Warning:
                        console.warn(`Warning: ${formatDiagnostic(d)}`);
                        break;
                    case napi.DiagnosticLevel.Info:
                        console.warn(`Info: ${formatDiagnostic(d)}`);
                        break;
                    case napi.DiagnosticLevel.Note:
                        console.warn(`Note: ${formatDiagnostic(d)}`);
                        break;
                }
            }
        }

        const errors = diagnostics.filter(
            (d) => d.level === napi.DiagnosticLevel.Error,
        );

        if (errors.length > 0) {
            throw new CompileError("Could not compile " + filePath, errors);
        }
    }

    const slint_module = Object.create({});

    // generate structs
    const structs = compiler.structs;

    for (const key in compiler.structs) {
        Object.defineProperty(slint_module, translateName(key), {
            value: function (properties: any) {
                const defaultObject = structs[key] as any;
                const newObject = Object.create({});

                for (const propertyKey in defaultObject) {
                    const propertyName = translateName(propertyKey);
                    const propertyValue =
                        properties !== undefined &&
                        Object.hasOwn(properties, propertyName)
                            ? properties[propertyName]
                            : defaultObject[propertyKey];

                    Object.defineProperty(newObject, propertyName, {
                        value: propertyValue,
                        writable: true,
                        enumerable: true,
                    });
                }

                return Object.seal(newObject);
            },
        });
    }

    // generate enums
    const enums = compiler.enums;

    for (const key in enums) {
        Object.defineProperty(slint_module, translateName(key), {
            value: Object.seal(enums[key]),
            enumerable: true,
        });
    }

    Object.keys(definitions).forEach((key) => {
        const definition = definitions[key];
        if (options?.quiet !== true) {
            warnAboutShadowedBuiltins(definition);
        }

        Object.defineProperty(slint_module, translateName(definition.name), {
            value: function (properties: any) {
                let instance: napi.ComponentInstance | null = null;
                if (live) {
                    try {
                        instance = napi.createLiveInstance(filePath, key, {
                            ...options,
                            projectRoot,
                        });
                    } catch (error) {
                        liveUnavailable((error as Error).message);
                    }
                }
                instance ??= definition.create();

                if (instance == null) {
                    throw Error(
                        "Could not create a component handle for" + filePath,
                    );
                }

                // A `.slint` name may contain dashes, which JavaScript won't
                // take as a plain identifier, so the properties and callbacks
                // of a component are exposed under their translated name.
                // Accept both spellings here, so that the object passed to the
                // constructor reads like the component it initializes.
                const componentDefinition = instance.definition();
                const declaredName = new Map<string, string>();
                for (const name of [
                    ...componentDefinition.properties.map((prop) => prop.name),
                    ...componentDefinition.callbacks,
                ]) {
                    declaredName.set(name, name);
                    declaredName.set(translateName(name), name);
                }

                for (const propertyKey in properties) {
                    const value = properties[propertyKey];
                    // Unknown names are passed through, to be reported by the
                    // setter below.
                    const name = declaredName.get(propertyKey) ?? propertyKey;

                    if (value instanceof Function) {
                        instance.setCallback(name, value);
                    } else {
                        instance.setProperty(name, value);
                    }
                }

                const componentGlobals: Record<string, any> = {};
                for (const globalName of componentDefinition.globals) {
                    componentGlobals[translateName(globalName)] = createGlobal(
                        instance,
                        componentDefinition,
                        globalName,
                    );
                }

                const componentHandle = new Component(
                    instance,
                    componentGlobals,
                );
                defineMembers(componentHandle, componentDefinition, instance);
                for (const [jsName, globalObject] of Object.entries(
                    componentGlobals,
                )) {
                    if (!Object.hasOwn(componentHandle, jsName)) {
                        Object.defineProperty(componentHandle, jsName, {
                            get() {
                                return globalObject;
                            },
                            enumerable: true,
                        });
                    }
                }

                return Object.seal(componentHandle);
            },
        });
    });
    return Object.seal(slint_module);
}

/**
 * Loads the specified Slint file and returns an object containing functions to construct the exported
 * components defined within the Slint file.
 *
 * The following example loads a "Hello World" style Slint file and changes the Text label to a new greeting:
 * **`main.slint`**:
 * ```
 * export component Main inherits Window {
 *     in-out property <string> greeting <=> label.text;
 *     label := Text {
 *         text: "Hello World";
 *     }
 * }
 * ```
 *
 * **`index.js`**:
 * ```javascript
 * import * as slint from "slint-ui";
 * let ui = slint.loadFile(new URL("main.slint", import.meta.url));
 * let main = new ui.Main();
 * main.greeting = "Hello friends";
 * ```
 *
 * If `path` is a project file (`slint-project.json`) or a directory that contains one, Slint loads that project file.
 * The project file provides the settings that `options` doesn't specify.
 * It must contain a `main` entry, which specifies the `.slint` file the compiler loads.
 * A `.slint` file path does not load a project file.
 *
 * With the `SLINT_LIVE_PREVIEW` environment variable set, the components reload when one of their files changes.
 * See [Live Preview](https://slint.dev/docs/slint/guide/tooling/live-preview/).
 *
 * @param filePath The path to the file to load as `string` or `URL`. Relative paths are resolved against the process' current working directory.
 * @param options An optional {@link LoadFileOptions} to configure additional Slint compilation settings,
 *                such as include search paths, library imports, or the widget style.
 * @returns Returns an object that is immutable and provides a constructor function for each exported Window component found in the `.slint` file.
 *          For instance, in the example above, a `Main` property is available, which can be used to create instances of the `Main` component using the `new` keyword.
 *          These instances offer properties and event handlers, adhering to the {@link ComponentHandle} interface.
 *          For further information on the available properties, refer to [Instantiating A Component](/#instantiating-a-component).
 * @throws {@link CompileError} if errors occur during compilation.
 */
export function loadFile(
    filePath: string | URL,
    options?: LoadFileOptions,
): Object {
    const pathname =
        filePath instanceof URL ? fileURLToPath(filePath) : filePath;
    return loadSlint({
        fileData: { filePath: pathname, options },
        from: "file",
    });
}

/**
 * Loads the given Slint source code and returns an object that contains a functions to construct the exported
 * components of the Slint source code.
 *
 * The following example loads a "Hello World" style Slint source code and changes the Text label to a new greeting:
 * ```js
 * import * as slint from "slint-ui";
 * const source = `export component Main {
 *      in-out property <string> greeting <=> label.text;
 *      label := Text {
 *          text: "Hello World";
 *      }
 * }`; // The content of main.slint
 * let ui = slint.loadSource(source, "main.js");
 * let main = new ui.Main();
 * main.greeting = "Hello friends";
 * ```
 * @param source The Slint source code to load.
 * @param filePath A path to the file to show log and resolve relative import and images.
 *                 Relative paths are resolved against the process' current working directory.
 * @param options An optional {@link LoadFileOptions} to configure additional Slint compilation settings,
 *                such as include search paths, library imports, or the widget style.
 * @returns Returns an object that is immutable and provides a constructor function for each exported Window component found in the `.slint` file.
 *          For instance, in the example above, a `Main` property is available, which can be used to create instances of the `Main` component using the `new` keyword.
 *          These instances offer properties and event handlers, adhering to the {@link ComponentHandle} interface.
 *          For further information on the available properties, refer to [Instantiating A Component](/#instantiating-a-component).
 * @throws {@link CompileError} if errors occur during compilation.
 */
export function loadSource(
    source: string,
    filePath: string,
    options?: LoadFileOptions,
): Object {
    return loadSlint({
        fileData: { filePath, options, source },
        from: "source",
    });
}

class EventLoop {
    #quit_loop: boolean = false;
    #terminationPromise: Promise<unknown> | null = null;
    #terminateResolveFn: ((_value: unknown) => void) | null = null;

    start(
        running_callback?: Function,
        quitOnLastWindowClosed: boolean = true,
    ): Promise<unknown> {
        if (this.#terminationPromise != null) {
            return this.#terminationPromise;
        }

        this.#terminationPromise = new Promise((resolve) => {
            this.#terminateResolveFn = resolve;
        });
        this.#quit_loop = false;

        napi.setQuitOnLastWindowClosed(quitOnLastWindowClosed);

        if (running_callback !== undefined) {
            const cb = running_callback;
            napi.invokeFromEventLoop(() => {
                cb();
                running_callback = undefined;
            });
        }

        if (napi.hasIntegratedEventLoop()) {
            try {
                // Register a uv_prepare handle that pumps Slint events
                // on every libuv iteration.  The callback fires when the
                // Slint event loop terminates.
                napi.startIntegratedEventLoop(() => this.#resolve());
                return this.#terminationPromise;
            } catch {
                // process_events not supported (e.g. testing backend) —
                // fall through to the polling fallback.
            }
        }

        // Fallback for Deno and runtimes where libuv's I/O source
        // can't be watched.
        {
            const nodejsPollInterval = 16;
            const id = setInterval(() => {
                if (
                    napi.processEvents() === napi.ProcessEventsResult.Exited ||
                    this.#quit_loop
                ) {
                    clearInterval(id);
                    this.#resolve();
                    return;
                }
            }, nodejsPollInterval);
        }

        return this.#terminationPromise;
    }

    #resolve() {
        if (this.#terminateResolveFn === null) {
            return;
        }
        this.#terminateResolveFn(undefined);
        this.#terminateResolveFn = null;
        this.#terminationPromise = null;
    }

    quit() {
        try {
            napi.quitEventLoop();
        } catch {
            // Without an event loop to post the quit to, stop the polling fallback directly.
            this.#quit_loop = true;
        }
    }
}

var globalEventLoop: EventLoop = new EventLoop();

/**
 * Spins the Slint event loop and returns a promise that resolves when the loop terminates.
 *
 * If the event loop is already running, then this function returns the same promise as from
 * the earlier invocation.
 *
 * @param args As Function it defines a callback that's invoked once when the event loop is running.
 * @param args.runningCallback Optional callback that's invoked once when the event loop is running.
 *                         The function's return value is ignored.
 * @param args.quitOnLastWindowClosed if set to `true` the loop quits once the last window is closed
 *                          and the last visible system tray icon is hidden; otherwise it runs until
 *                          {@link quitEventLoop} is called. A visible SystemTrayIcon keeps the loop alive
 *                          on its own under the default, so set this to `false` only when an
 *                          application must run without any visible UI. (default true).
 *
 * On Linux, macOS, and Windows with Node.js,
 * Slint uses an efficient event loop integration that watches libuv's
 * I/O source from a background thread.
 * This provides zero idle CPU usage and near-instant response to both UI and
 * JavaScript events.
 *
 * On other runtimes (Deno),
 * the integration falls back to polling at 16 millisecond intervals,
 * which consumes a small amount of CPU when idle.
 */
export function runEventLoop(
    args?:
        | Function
        | { runningCallback?: Function; quitOnLastWindowClosed?: boolean },
): Promise<unknown> {
    if (args === undefined) {
        return globalEventLoop.start(undefined);
    }

    if (args instanceof Function) {
        return globalEventLoop.start(args);
    }

    return globalEventLoop.start(
        args.runningCallback,
        args.quitOnLastWindowClosed,
    );
}

/**
 * Stops a spinning event loop. This function returns immediately, and the promise returned
 from run_event_loop() will resolve in a later tick of the nodejs event loop.
 */
export function quitEventLoop() {
    globalEventLoop.quit();
}

/**
 * Initialize translations.
 *
 * Call this with the path where translations are located. This function internally calls the [bindtextdomain](https://man7.org/linux/man-pages/man3/bindtextdomain.3.html) function from gettext.
 *
 * Translations are expected to be found at <path>/<locale>/LC_MESSAGES/<domain>.mo, where path is the directory passed as an argument to this function, locale is a locale name (e.g., en, en_GB, fr), and domain is the package name.
 *
 * @param domain defines the domain name e.g. name of the package.
 * @param path specifies the directory as `string` or as `URL` in which gettext should search for translations.
 *
 * For example, assuming this is in a package called example and the default locale is configured to be French, it will load translations at runtime from ``/path/to/example/translations/fr/LC_MESSAGES/example.mo`.
 *
 * ```js
 * import * as slint from "slint-ui";
 * slint.initTranslations("example", new URL("translations/", import.meta.url));
 * ````
 */
export function initTranslations(domain: string, path: string | URL) {
    const pathname = path instanceof URL ? fileURLToPath(path) : path;
    napi.initTranslations(domain, pathname);
}

/**
 * Sets the application id for use on Wayland or X11 with [xdg](https://specifications.freedesktop.org/desktop-entry-spec/latest/)
 * compliant window managers. This must be set before the window is shown.
 */
export function setXdgAppId(app_id: string) {
    napi.setXdgAppId(app_id);
}

/**
 * @hidden
 */
export namespace private_api {
    export import mock_elapsed_time = napi.mockElapsedTime;
    export import get_mocked_time = napi.getMockedTime;
    export import ComponentCompiler = napi.ComponentCompiler;
    export import ComponentDefinition = napi.ComponentDefinition;
    export import ComponentInstance = napi.ComponentInstance;
    export import ValueType = napi.ValueType;
    export import Window = napi.Window;

    export import SlintBrush = napi.SlintBrush;
    export import SlintRgbaColor = napi.SlintRgbaColor;
    export import SlintSize = napi.SlintSize;
    export import SlintPoint = napi.SlintPoint;
    export import SlintImageData = napi.SlintImageData;

    export function send_mouse_click(
        component: Component,
        x: number,
        y: number,
    ) {
        component[componentInstance].sendMouseClick(x, y);
    }

    export function send_keyboard_string_sequence(
        component: Component,
        s: string,
    ) {
        component[componentInstance].sendKeyboardStringSequence(s);
    }

    export function send_key_combo(component: Component, keys: string[]) {
        component[componentInstance].sendKeyCombo(keys);
    }

    export import initTesting = napi.initTesting;

    /**
     * Returns the optional capabilities that were compiled into the loaded
     * native binary, e.g. `"testing"`, `"system-testing"` and `"mcp"`. When the
     * default binary is loaded this is empty; when the "dev" binary is loaded
     * it contains the additional features. See binding.cjs.
     */
    export import buildFeatures = napi.buildFeatures;
}
