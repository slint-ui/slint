// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore codespaces aboutslint cmakelists datepickerpopup gridbox standardlistview standardtableview timerpickerpopup

// This file is common code shared by both vscode plugin entry points

import * as vscode from "vscode";

import * as wasm_preview from "./wasm_preview";
import * as lsp_commands from "./lsp_commands";
import * as snippets from "./snippets";

import type {
    BaseLanguageClient,
    LanguageClientOptions,
} from "vscode-languageclient";

export class ClientHandle {
    #client: BaseLanguageClient | null = null;
    #updaters: ((c: BaseLanguageClient | null) => void)[] = [];

    get client(): BaseLanguageClient | null {
        return this.#client;
    }

    set client(c: BaseLanguageClient | null) {
        this.#client = c;
        for (const u of this.#updaters) {
            u(this.#client);
        }
    }

    public add_updater(u: (c: BaseLanguageClient | null) => void) {
        u(this.#client);
        this.#updaters.push(u);
    }

    async stop() {
        const to_stop = this.client;
        this.client = null;
        for (const u of this.#updaters) {
            u(this.#client);
        }

        if (to_stop) {
            // mark as stopped so that we don't detect it as a crash
            Object.defineProperty(to_stop, "slint_stopped", {
                value: true,
            });
            await to_stop.stop();
        }
    }
}

const client = new ClientHandle();

// LSP related:

// Set up our middleware. It is used to redirect/forward to the WASM preview
// as needed and makes the triggering side so much simpler!

export function languageClientOptions(
    schemes: string[],
    telemetryLogger: vscode.TelemetryLogger,
): LanguageClientOptions {
    var document_selector = [];
    for (var scheme of schemes) {
        document_selector.push({ scheme: scheme, language: "slint" });
        document_selector.push({ scheme: scheme, language: "rust" });
        document_selector.push({
            scheme: scheme,
            pattern: "**/slint-project.json",
        });
    }

    return {
        documentSelector: document_selector,
        middleware: {
            async provideCodeActions(
                document: vscode.TextDocument,
                range: vscode.Range,
                context: vscode.CodeActionContext,
                token: vscode.CancellationToken,
                next: any,
            ) {
                const actions = await next(document, range, context, token);
                if (actions) {
                    snippets.detectSnippetCodeActions(actions);
                }
                return actions;
            },
            window: {
                async showDocument(params, next: any) {
                    const cl = client.client;
                    if (!params.external && cl) {
                        // If the preview panel is open, the default behavior would be to open a document on the same column.
                        // But we want to open the document next to it instead.
                        const panel = wasm_preview.panel();
                        if (panel && panel.active) {
                            const uri = cl.protocol2CodeConverter.asUri(
                                params.uri,
                            );
                            const col = panel.viewColumn || 1;
                            const options: vscode.TextDocumentShowOptions = {
                                viewColumn: col > 1 ? col - 1 : col + 1,
                                preserveFocus: !params.takeFocus,
                            };
                            if (params.selection !== undefined) {
                                options.selection =
                                    cl.protocol2CodeConverter.asRange(
                                        params.selection,
                                    );
                            }
                            await vscode.window.showTextDocument(uri, options);

                            return { success: true };
                        }
                    }
                    return await next(params);
                },
            },
            async provideCodeLenses(document, token, next) {
                const lenses = await next(document, token);
                if (lenses && lenses.length > 0) {
                    await maybeSendStartupTelemetryEvent(telemetryLogger);
                }
                return lenses;
            },
        },
    };
}

// Setup code to be run *before* the client is started.
// Use the ClientHandle for code that runs after the client is started.

export function prepare_client(client: BaseLanguageClient) {
    client.registerFeature(new snippets.SnippetTextEditFeature());
}

// A `.slint` file, or a Rust file with a `slint!` macro, warrants the language server.
function documentUsesSlint(document: vscode.TextDocument): boolean {
    if (document.languageId === "slint") {
        return true;
    }
    if (document.languageId === "rust") {
        return document.getText().includes("slint!");
    }
    return false;
}

// VSCode Plugin lifecycle related:

export function activate(
    context: vscode.ExtensionContext,
    startClient: (_client: ClientHandle, _ctx: vscode.ExtensionContext) => void,
): vscode.StatusBarItem {
    const statusBar = vscode.window.createStatusBarItem(
        vscode.StatusBarAlignment.Left,
    );

    context.subscriptions.push(statusBar);
    statusBar.text = "Slint";

    client.add_updater((cl) => {
        wasm_preview.initClientForPreview(context, cl);
    });

    vscode.workspace.onDidChangeConfiguration(async (ev) => {
        if (ev.affectsConfiguration("slint")) {
            await client.client?.sendNotification(
                "workspace/didChangeConfiguration",
                { settings: "" },
            );
            wasm_preview.update_configuration();
        }
    });

    // Spawn the server only once a document uses Slint, not for unrelated Rust/C++ files.
    let watcher: vscode.Disposable | undefined;
    const startNow = () => {
        watcher?.dispose();
        watcher = undefined;
        startClient(client, context);
    };

    if (vscode.workspace.textDocuments.some(documentUsesSlint)) {
        startClient(client, context);
    } else {
        // Watch opens and edits, so typing `slint!` into an already-open Rust file starts it too.
        const check = (document: vscode.TextDocument) => {
            if (documentUsesSlint(document)) {
                startNow();
            }
        };
        watcher = vscode.Disposable.from(
            vscode.workspace.onDidOpenTextDocument(check),
            vscode.workspace.onDidChangeTextDocument((e) => check(e.document)),
        );
        context.subscriptions.push(watcher);
    }

    context.subscriptions.push(
        vscode.commands.registerCommand("slint.showPreview", async function () {
            const ae = vscode.window.activeTextEditor;
            if (!ae) {
                return;
            }

            await lsp_commands.showPreview(ae.document.uri.toString(), "");
        }),
    );

    const command = vscode.commands.registerCommand(
        "slint.openHelp",
        (word) => {
            const helpUrl = getHelpUrlForElement(context, word);
            if (helpUrl) {
                vscode.env.openExternal(vscode.Uri.parse(helpUrl));
            }
        },
    );

    const hoverProvider = vscode.languages.registerHoverProvider(
        { language: "slint" },
        {
            provideHover(document, position) {
                const range = document.getWordRangeAtPosition(position);
                const word = document.getText(range);

                if (getHelpUrlForElement(context, word)) {
                    const commandUri = vscode.Uri.parse(
                        `command:slint.openHelp?${encodeURIComponent(JSON.stringify([word]))}`,
                    );
                    const markdown = new vscode.MarkdownString(
                        `[${word} docs](${commandUri})`,
                    );
                    markdown.isTrusted = true;

                    return new vscode.Hover(markdown, range);
                }
            },
        },
    );
    context.subscriptions.push(hoverProvider, command);

    context.subscriptions.push(
        vscode.commands.registerCommand("slint.reload", async function () {
            statusBar.hide();
            await client.stop();
            startNow();
        }),
    );

    vscode.window.registerWebviewPanelSerializer(
        "slint-preview",
        new wasm_preview.PreviewSerializer(context),
    );

    vscode.workspace.onDidChangeConfiguration(async (ev) => {
        if (ev.affectsConfiguration("slint")) {
            await client.client?.sendNotification(
                "workspace/didChangeConfiguration",
                { settings: "" },
            );
        }
    });

    warnOnceIfCodeLensDisabled(context);

    return statusBar;
}

function warnOnceIfCodeLensDisabled(context: vscode.ExtensionContext) {
    const stateKey = "codeLensDisabledWarningShown";
    context.globalState.setKeysForSync([stateKey]);
    let showing = false;
    const check = (document: vscode.TextDocument | undefined) => {
        if (
            showing ||
            document?.languageId !== "slint" ||
            context.globalState.get<boolean>(stateKey, false) ||
            vscode.workspace
                .getConfiguration("editor", document)
                .get<boolean>("codeLens", true)
        ) {
            return;
        }
        showing = true;
        vscode.window
            .showInformationMessage(
                "Code lenses are disabled, so Slint doesn't show 'Show Preview' above components. " +
                    "Open the preview with the preview button in the editor title bar, " +
                    "the 'Slint: Show Preview' command, or the light bulb menu on a component's name.",
            )
            .then(() => context.globalState.update(stateKey, true));
    };
    check(vscode.window.activeTextEditor?.document);
    context.subscriptions.push(
        vscode.window.onDidChangeActiveTextEditor((editor) =>
            check(editor?.document),
        ),
        vscode.workspace.onDidChangeConfiguration((ev) => {
            if (ev.affectsConfiguration("editor.codeLens")) {
                check(vscode.window.activeTextEditor?.document);
            }
        }),
    );
}

export function deactivate(): Thenable<void> | undefined {
    if (!client.client) {
        return undefined;
    }
    return client.stop();
}

let telemetryEventSent = false;
async function maybeSendStartupTelemetryEvent(
    telemetryLogger: vscode.TelemetryLogger,
) {
    if (telemetryEventSent) {
        return;
    }
    telemetryEventSent = true;

    let usageData = {};

    enum ProgrammingLanguage {
        Rust = "Rust",
        Cpp = "Cpp",
        JavaScript = "JavaScript",
        Python = "Python",
    }

    const projectLanguages = new Set<ProgrammingLanguage>();

    if (vscode.workspace.workspaceFolders) {
        const workspaceFolderContents = await Promise.all(
            vscode.workspace.workspaceFolders.map((workspaceFolder) => {
                return vscode.workspace.fs.readDirectory(workspaceFolder.uri);
            }),
        );

        for (const path of workspaceFolderContents.flatMap((fileEntries) =>
            fileEntries.map((fileEntry) => fileEntry[0].toLowerCase()),
        )) {
            if (path.endsWith("cargo.toml")) {
                projectLanguages.add(ProgrammingLanguage.Rust);
            } else if (path.endsWith("cmakelists.txt")) {
                projectLanguages.add(ProgrammingLanguage.Cpp);
            } else if (path.endsWith("package.json")) {
                projectLanguages.add(ProgrammingLanguage.JavaScript);
            } else if (
                path.endsWith("pyproject.toml") ||
                path.endsWith("requirements.txt")
            ) {
                projectLanguages.add(ProgrammingLanguage.Python);
            }
        }
    }

    if (projectLanguages.size > 0) {
        usageData = Object.assign(usageData, {
            projectLanguages: Array.from(projectLanguages.values()),
        });
    }

    telemetryLogger.logUsage("extension-activated", usageData);
}

function helpBaseUrl(context: vscode.ExtensionContext): string {
    if (
        context.extensionMode === vscode.ExtensionMode.Development ||
        context.extension.packageJSON.name.endsWith("-nightly")
    ) {
        return "https://snapshots.slint.dev/master/docs/slint/reference/";
    }
    return `https://releases.slint.dev/${context.extension.packageJSON.version}/docs/slint/reference/`;
}

function getHelpUrlForElement(
    context: vscode.ExtensionContext,
    elementName: string,
): string | null {
    const elementPaths: Record<string, string> = {
        // elements
        Image: "elements/image",
        Path: "elements/path",
        Text: "elements/text",
        Rectangle: "elements/rectangle",
        // gestures
        Flickable: "gestures/flickable",
        SwipeGestureHandler: "gestures/swipegesturehandler",
        TouchArea: "gestures/toucharea",
        // keyboard-input
        FocusScope: "keyboard-input/focusscope",
        TextInput: "keyboard-input/textinput",
        TextInputInterface: "keyboard-input/textinputinterface",
        // layouts
        GridLayout: "layouts/gridlayout",
        HorizontalLayout: "layouts/horizontallayout",
        VerticalLayout: "layouts/verticallayout",
        // window
        ContextMenuArea: "window/contextmenuarea",
        Dialog: "window/dialog",
        MenuBar: "window/menubar",
        PopupWindow: "window/popupwindow",
        Window: "window/window",
        // reference
        Timer: "timer",
        // std-widgets/basic-widgets/
        Button: "std-widgets/basic-widgets/button",
        CheckBox: "std-widgets/basic-widgets/checkbox",
        ComboBox: "std-widgets/basic-widgets/combobox",
        ProgressIndicator: "std-widgets/basic-widgets/progressindicator",
        Slider: "std-widgets/basic-widgets/slider",
        SpinBox: "std-widgets/basic-widgets/spinbox",
        Spinner: "std-widgets/basic-widgets/spinner",
        StandardButton: "std-widgets/basic-widgets/standardbutton",
        Switch: "std-widgets/basic-widgets/switch",
        //std-widgets/views
        LineEdit: "std-widgets/views/lineedit",
        ListView: "std-widgets/views/listview",
        ScrollView: "std-widgets/views/scrollview",
        StandardListView: "std-widgets/views/standardlistview",
        StandardTableView: "std-widgets/views/standardtableview",
        TabWidget: "std-widgets/views/tabwidget",
        TextEdit: "std-widgets/views/textedit",
        //std-widgets/layouts
        GridBox: "std-widgets/layouts/gridbox",
        GroupBox: "std-widgets/layouts/groupbox",
        HorizontalBox: "std-widgets/layouts/horizontalbox",
        VerticalBox: "std-widgets/layouts/verticalbox",
        //std-widgets/misc
        AboutSlint: "std-widgets/misc/aboutslint",
        DatePickerPopup: "std-widgets/misc/datepickerpopup",
        TimerPickerPopup: "std-widgets/misc/timerpickerpopup",
    };

    const path = elementPaths[elementName];
    return path ? `${helpBaseUrl(context)}${path}/` : null;
}
