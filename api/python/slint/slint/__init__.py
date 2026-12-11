# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

r"""
.. include:: ../README.md
"""

import asyncio
import base64
import copy
import gettext
import gzip
import keyword
import logging
import os
import pathlib
import signal
import sys
import threading
import types
import typing
from collections.abc import Coroutine
from pathlib import Path
from typing import Any

from . import language
from ._native import native
from .loop import SlintEventLoop
from .models import FilterModel, ListModel, MapModel, Model, ReverseModel, SortModel

_logger = logging.getLogger(__name__)

Image = native.Image
Window = native.Window
Color = native.Color
Brush = native.Brush
Keys = native.Keys
DataTransfer = native.DataTransfer
LogicalPosition = native.LogicalPosition
LogicalSize = native.LogicalSize
StyledText = native.StyledText
Timer = native.Timer
TimerMode = native.TimerMode


Struct = native.PyStruct


class CompileError(Exception):
    message: str
    """The error message of this compile error."""

    diagnostics: list[native.PyDiagnostic]
    """A list of detailed diagnostics that were produced as part of the compilation."""

    def __init__(self, message: str, diagnostics: list[native.PyDiagnostic]):
        """@private"""
        super().__init__(message)
        self.message = message
        self.diagnostics = diagnostics
        for diag in self.diagnostics:
            self.add_note(str(diag))


class Component:
    """Component is the base class for all instances of Slint components. Use the member functions to show or hide the
    window, or run the event loop."""

    __instance__: native.ComponentInstance

    window: Window
    """The window that renders this component.
    Use it to query and change the window's position, size, and state,
    or to take a snapshot with `Window.take_snapshot()`.
    Components without a window, such as the ones that inherit from `SystemTrayIcon`, don't have this attribute.

    If your `.slint` file declares a property, callback, or function called `window`, it takes the place of this attribute."""

    def show(self) -> None:
        """Shows the window on the screen.
        If the window is already shown, brings it to the front and asks the windowing system to focus it."""

        self.__instance__.show()

    def hide(self) -> None:
        """Hides the window from the screen."""

        self.__instance__.hide()

    def run(self) -> None:
        """Shows the window, runs the event loop, hides it when the loop is quit, and returns."""
        self.show()
        run_event_loop()
        self.hide()


def _normalize_prop(name: str) -> str:
    # Like `ident` in the Python generator, which names these in the type hints
    name = name.replace("-", "_")
    return name + "_" if keyword.iskeyword(name) or name == "self" else name


_COMPONENT_METHODS = ("show", "hide", "run")


def _normalize_component_member(name: str) -> str:
    # Like `component_member_name` in the Python generator, which names these in the type hints
    name = _normalize_prop(name)
    return name + "_" if name in _COMPONENT_METHODS else name


def _build_global_class(compdef: native.ComponentDefinition, global_name: str) -> Any:
    properties_and_callbacks = {}

    for prop_name in compdef.global_properties(global_name):
        python_prop = _normalize_prop(prop_name)
        if python_prop in properties_and_callbacks:
            _logger.warning(f"Duplicated property {prop_name}")
            continue

        def mk_setter_getter(prop_or_callback_name: str) -> property:
            def getter(self: Component) -> Any:
                return self.__instance__.get_global_property(
                    global_name, prop_or_callback_name
                )

            def setter(self: Component, value: Any) -> None:
                self.__instance__.set_global_property(
                    global_name, prop_or_callback_name, value
                )

            return property(getter, setter)

        properties_and_callbacks[python_prop] = mk_setter_getter(prop_name)

    for callback_name in compdef.global_callbacks(global_name):
        python_prop = _normalize_prop(callback_name)
        if python_prop in properties_and_callbacks:
            _logger.warning(f"Duplicated callback {callback_name}")
            continue

        def mk_setter_getter(prop_or_callback_name: str) -> property:
            def getter(self: Component) -> typing.Callable[..., Any]:
                def call(*args: Any) -> Any:
                    return self.__instance__.invoke_global(
                        global_name, prop_or_callback_name, *args
                    )

                return call

            def setter(self: Component, value: typing.Callable[..., Any]) -> None:
                self.__instance__.set_global_callback(
                    global_name, prop_or_callback_name, value
                )

            return property(getter, setter)

        properties_and_callbacks[python_prop] = mk_setter_getter(callback_name)

    for function_name in compdef.global_functions(global_name):
        python_prop = _normalize_prop(function_name)
        if python_prop in properties_and_callbacks:
            _logger.warning(f"Duplicated function {function_name}")
            continue

        def mk_getter(function_name: str) -> property:
            def getter(self: Component) -> typing.Callable[..., Any]:
                def call(*args: Any) -> Any:
                    return self.__instance__.invoke_global(
                        global_name, function_name, *args
                    )

                return call

            return property(getter)

        properties_and_callbacks[python_prop] = mk_getter(function_name)

    return type("SlintGlobalClassWrapper", (), properties_and_callbacks)


def _build_class(
    compdef: native.ComponentDefinition,
) -> typing.Callable[..., Component]:
    def cls_init(self: Component, **kwargs: Any) -> Any:
        self.__instance__ = compdef.create()
        window = self.__instance__.window
        if (
            window is not None
            and "window" not in vars(self)
            and not hasattr(type(self), "window")
        ):
            self.window = window
        for name, value in self.__class__.__dict__.items():
            if hasattr(value, "slint.callback"):
                callback_info = getattr(value, "slint.callback")
                name = callback_info["name"]

                is_async = getattr(value, "slint.async", False)
                if is_async:
                    if "global_name" in callback_info:
                        global_name = callback_info["global_name"]
                        is_void = compdef.global_callback_returns_void(
                            global_name, name
                        )
                        if is_void is None:
                            raise AttributeError(
                                f"Callback '{name}' in global '{global_name}' cannot be used with a callback decorator for an async function, as it is not declared in Slint component"
                            )
                        if not is_void:
                            raise RuntimeError(
                                f"Callback '{name}' in global '{global_name}' cannot be used with a callback decorator for an async function, as it doesn't return void"
                            )
                    else:
                        is_void = compdef.callback_returns_void(
                            callback_names.get(name, name)
                        )
                        if is_void is None:
                            raise AttributeError(
                                f"Callback '{name}' cannot be used with a callback decorator for an async function, as it is not declared in Slint component"
                            )
                        if not is_void:
                            raise RuntimeError(
                                f"Callback '{name}' cannot be used with a callback decorator for an async function, as it doesn't return void"
                            )

                def mk_callback(
                    self: Any, callback: typing.Callable[..., Any]
                ) -> typing.Callable[..., Any]:
                    def invoke(*args: Any, **kwargs: Any) -> Any:
                        return callback(self, *args, **kwargs)

                    return invoke

                if "global_name" in callback_info:
                    self.__instance__.set_global_callback(
                        callback_info["global_name"], name, mk_callback(self, value)
                    )
                else:
                    self.__instance__.set_callback(
                        callback_names.get(name, name), mk_callback(self, value)
                    )

        for prop, val in kwargs.items():
            if prop in _COMPONENT_METHODS:
                raise TypeError(
                    f"'{prop}' is a method of slint.Component, use '{prop}_' to set the property"
                )
            setattr(self, prop, val)

    callback_names = {_normalize_component_member(n): n for n in compdef.callbacks}

    properties_and_callbacks: dict[Any, Any] = {"__init__": cls_init}

    for prop_name in compdef.properties:
        python_prop = _normalize_component_member(prop_name)
        if python_prop in properties_and_callbacks:
            _logger.warning(f"Duplicated property {prop_name}")
            continue

        def mk_setter_getter(prop_or_callback_name: str) -> property:
            def getter(self: Component) -> Any:
                return self.__instance__.get_property(prop_or_callback_name)

            def setter(self: Component, value: Any) -> None:
                self.__instance__.set_property(prop_or_callback_name, value)

            return property(getter, setter)

        properties_and_callbacks[python_prop] = mk_setter_getter(prop_name)

    for callback_name in compdef.callbacks:
        python_prop = _normalize_component_member(callback_name)
        if python_prop in properties_and_callbacks:
            _logger.warning(f"Duplicated callback {callback_name}")
            continue

        def mk_setter_getter(prop_or_callback_name: str) -> property:
            def getter(self: Component) -> typing.Callable[..., Any]:
                def call(*args: Any) -> Any:
                    return self.__instance__.invoke(prop_or_callback_name, *args)

                return call

            def setter(self: Component, value: typing.Callable[..., Any]) -> None:
                self.__instance__.set_callback(prop_or_callback_name, value)

            return property(getter, setter)

        properties_and_callbacks[python_prop] = mk_setter_getter(callback_name)

    for function_name in compdef.functions:
        python_prop = _normalize_component_member(function_name)
        if python_prop in properties_and_callbacks:
            _logger.warning(f"Duplicated function {function_name}")
            continue

        def mk_getter(function_name: str) -> property:
            def getter(self: Component) -> typing.Callable[..., Any]:
                def call(*args: Any) -> Any:
                    return self.__instance__.invoke(function_name, *args)

                return call

            return property(getter)

        properties_and_callbacks[python_prop] = mk_getter(function_name)

    for global_name in compdef.globals:
        global_class = _build_global_class(compdef, global_name)

        def mk_global(global_class: typing.Callable[..., Any]) -> property:
            def global_getter(self: Component) -> Any:
                wrapper = global_class()
                wrapper.__instance__ = self.__instance__
                return wrapper

            return property(global_getter)

        properties_and_callbacks[_normalize_component_member(global_name)] = mk_global(
            global_class
        )

    return type("SlintClassWrapper", (Component,), properties_and_callbacks)


def _build_struct(name: str, struct_prototype: native.PyStruct) -> type:
    def new_struct(cls: Any, *args: Any, **kwargs: Any) -> native.PyStruct:
        inst = copy.copy(struct_prototype)

        for prop, val in kwargs.items():
            setattr(inst, prop, val)

        return inst

    type_dict = {
        "__new__": new_struct,
    }

    return type(name, (), type_dict)


def _load_file(
    path: str | os.PathLike[Any] | pathlib.Path,
    quiet: bool = False,
    style: str | None = None,
    include_paths: list[os.PathLike[Any] | pathlib.Path] | None = None,
    library_paths: dict[str, os.PathLike[Any] | pathlib.Path] | None = None,
    translation_domain: str | None = None,
) -> tuple[types.SimpleNamespace, native.CompilationResult]:
    """This function is the low-level entry point into Slint for instantiating components. It loads the `.slint` file at
    the specified `path` and returns a namespace with all exported components as Python classes, as well as enums, and structs.

    * `quiet`: Set to `True` to prevent any warnings during compilation from being logged.
    * `style`: The widget style to use.
    * `include_paths`: Additional include paths used to look up `.slint` files imported from other `.slint` files.
    * `library_paths`: A dictionary that maps library names to their location in the file system. This is then used to look up
       library imports, such as `import { MyButton } from "@mylibrary";`.
    * `translation_domain`: The domain to use for looking up run-time translations in the catalog. This must match the
       translation domain used when extracting translations with `slint-tr-extractor`.

    If `path` is a project file (`slint-project.json`) or a directory that contains one, Slint loads that project file.
    The project file provides the settings that aren't set here.
    It must contain a `main` entry, which specifies the `.slint` file the compiler loads.
    A `.slint` file path does not load a project file.
    `include_paths` come before the project file's include paths,
    and `library_paths` replace the project file's libraries of the same name.

    """

    compiler = native.Compiler()

    if style is not None:
        compiler.style = style
    if include_paths is not None:
        compiler.include_paths = include_paths
    if library_paths is not None:
        compiler.library_paths = library_paths
    if translation_domain is not None:
        compiler.translation_domain = translation_domain

    result = compiler.build_from_path(Path(path))

    diagnostics = result.diagnostics
    if diagnostics:
        if not quiet:
            for diag in diagnostics:
                if diag.level == native.DiagnosticLevel.Warning:
                    _logger.warning(diag)
                if diag.level == native.DiagnosticLevel.Info:
                    _logger.info(diag)
                if diag.level == native.DiagnosticLevel.Note:
                    _logger.debug(diag)

        errors = [
            diag for diag in diagnostics if diag.level == native.DiagnosticLevel.Error
        ]
        if errors:
            raise CompileError(f"Could not compile {path}", diagnostics)

    module = types.SimpleNamespace()
    for comp_name in result.component_names:
        wrapper_class = _build_class(result.component(comp_name))

        setattr(module, comp_name, wrapper_class)

    structs, enums = result.structs_and_enums

    for name, struct_prototype in structs.items():
        name = _normalize_prop(name)
        struct_wrapper = _build_struct(name, struct_prototype)
        setattr(module, name, struct_wrapper)

    for name, enum_class in enums.items():
        name = _normalize_prop(name)
        setattr(module, name, enum_class)

    for orig_name, new_name in result.named_exports:
        orig_name = _normalize_prop(orig_name)
        new_name = _normalize_prop(new_name)
        setattr(module, new_name, getattr(module, orig_name))

    return (module, result)


def load_file(
    path: str | os.PathLike[Any] | pathlib.Path,
    quiet: bool = False,
    style: str | None = None,
    include_paths: list[os.PathLike[Any] | pathlib.Path] | None = None,
    library_paths: dict[str, os.PathLike[Any] | pathlib.Path] | None = None,
    translation_domain: str | None = None,
) -> types.SimpleNamespace:
    """This function is the low-level entry point into Slint for instantiating components. It loads the `.slint` file at
    the specified `path` and returns a namespace with all exported components as Python classes, as well as enums, and structs.

    * `quiet`: Set to `True` to prevent any warnings during compilation from being logged.
    * `style`: The widget style to use.
    * `include_paths`: Additional include paths used to look up `.slint` files imported from other `.slint` files.
    * `library_paths`: A dictionary that maps library names to their location in the file system. This is then used to look up
       library imports, such as `import { MyButton } from "@mylibrary";`.
    * `translation_domain`: The domain to use for looking up run-time translations in the catalog. This must match the
       translation domain used when extracting translations with `slint-tr-extractor`.

    If `path` is a project file (`slint-project.json`) or a directory that contains one, Slint loads that project file.
    The project file provides the settings that aren't set here.
    It must contain a `main` entry, which specifies the `.slint` file the compiler loads.
    A `.slint` file path does not load a project file.
    `include_paths` come before the project file's include paths,
    and `library_paths` replace the project file's libraries of the same name.

    """

    return _load_file(
        path, quiet, style, include_paths, library_paths, translation_domain
    )[0]


def _load_file_checked(
    path: str | os.PathLike[Any] | pathlib.Path,
    expected_api_base64_compressed: str,
    generated_file: str | os.PathLike[Any] | pathlib.Path,
    include_paths: list[str] | None = None,
    library_paths: dict[str, str] | None = None,
) -> types.SimpleNamespace:
    """@private"""

    module, compilation_result = _load_file(
        path,
        include_paths=[Path(p) for p in include_paths] if include_paths else None,
        library_paths={k: Path(v) for k, v in library_paths.items()}
        if library_paths
        else None,
    )

    expected_api = gzip.decompress(
        base64.standard_b64decode(expected_api_base64_compressed)
    ).decode("utf-8")

    generated_api_module = native.GeneratedAPI(path=generated_file, json=expected_api)
    actual_api_module = compilation_result.generated_api

    generated_api_module.compare_generated_vs_actual(
        generated=generated_api_module, actual=actual_api_module
    )

    return module


class SlintAutoLoader:
    def __init__(self, base_dir: Path | None = None):
        self.local_dirs: list[Path] | None = None
        if base_dir:
            self.local_dirs = [base_dir]

    def __getattr__(self, name: str) -> Any:
        for path in self.local_dirs or sys.path:
            if name == "slint_project" and os.path.isfile(
                Path(path) / "slint-project.json"
            ):
                type_namespace = load_file(path)
                setattr(self, name, type_namespace)
                return type_namespace

            dir_candidate = Path(path) / name
            if os.path.isdir(dir_candidate):
                loader = SlintAutoLoader(dir_candidate)
                setattr(self, name, loader)
                return loader

            file_candidate = dir_candidate.with_suffix(".slint")
            if os.path.isfile(file_candidate):
                type_namespace = load_file(file_candidate)
                setattr(self, name, type_namespace)
                return type_namespace

            dir_candidate = Path(path) / name.replace("_", "-")
            file_candidate = dir_candidate.with_suffix(".slint")
            if os.path.isfile(file_candidate):
                type_namespace = load_file(file_candidate)
                setattr(self, name, type_namespace)
                return type_namespace

        return None


loader = SlintAutoLoader()
"""Use the global `loader` object to load Slint files from the file system. It exposes two stages of attributes:
1. Any lookup of an attribute in the loader tries to match a file in `sys.path` with the `.slint` extension. For example,
   `loader.my_component` looks for a file `my_component.slint` in the directories in `sys.path`.
2. Any lookup in the object returned by the first stage tries to match an exported component in the loaded file, or a
   struct, or enum. For example, `loader.my_component.MyComponent` looks for an *exported* component named `MyComponent`
   in the file `my_component.slint`.

To load your project file (`slint-project.json`), look up `slint_project` in its directory.
The loader then passes the directory to `load_file`.
For example, `loader.ui.slint_project.MainWindow` looks for `MainWindow` in the `main` file of `ui/slint-project.json`.

**Note:** Other attributes load their `.slint` file without the project file, even if the directory has one.

**Note:** The first entry in the module search path `sys.path` is the directory that contains the input script.

Example:
```python
import slint
# Look for a file `main_window.slint` in the script's directory,
# load and compile it, and instantiate the exported `MainWindow` component.
main_window = slint.loader.main_window.MainWindow()
main_window.show()
...
```
"""


def _callback_decorator(
    callable: typing.Callable[..., Any], info: dict[str, Any]
) -> typing.Callable[..., Any]:
    if "name" not in info:
        info["name"] = typing.cast(Any, callable).__name__
    setattr(callable, "slint.callback", info)

    try:
        import inspect

        if inspect.iscoroutinefunction(callable):

            def run_as_task(*args, **kwargs) -> None:
                loop = asyncio.get_event_loop()
                loop.create_task(callable(*args, **kwargs))

            setattr(run_as_task, "slint.callback", info)
            setattr(run_as_task, "slint.async", True)
            return run_as_task
    except ImportError:
        pass

    return callable


def callback(
    global_name: typing.Callable[..., Any] | str | None = None, name: str | None = None
) -> typing.Callable[..., Any]:
    """Use the callback decorator to mark a method as a callback that can be invoked from the Slint component.

    For the decorator to work, the method must be a member of a subclass of a Slint component.

    Example:
    ```python
    import slint

    class AppMainWindow(slint.loader.main_window.MainWindow):

        # Automatically connected to a callback button_clicked()
        # in main_window.slint's MainWindow.
        @slint.callback()
        def button_clicked(self):
            print("Button clicked")

    ...
    ```

    If your Python method has a different name from the Slint component's callback, use the `name` parameter to specify
    the correct name. Similarly, use the `global_name` parameter to specify the name of the correct global singleton in
    the Slint component.

    **Note:** You can also use the callback decorator with async functions. They run as tasks in the asyncio event loop.
    This is only supported for callbacks that don't return any value, and requires Python 3.13 or newer.
    """

    if callable(global_name):
        callback = global_name
        return _callback_decorator(callback, {})
    else:
        info = {}
        if name:
            info["name"] = name
        if global_name:
            info["global_name"] = global_name
        return lambda callback: _callback_decorator(callback, info)


def set_xdg_app_id(app_id: str) -> None:
    """Sets the application id for use on Wayland or X11 with [XDG](https://specifications.freedesktop.org/desktop-entry-spec/latest/)
    compliant window managers. This id must be set before the window is shown; it only applies to Wayland or X11."""

    native.set_xdg_app_id(app_id)


quit_event = asyncio.Event()


def run_event_loop(
    main_coro: Coroutine[None, None, None] | None = None,
) -> None:
    """Runs the main Slint event loop. If specified, the coroutine `main_coro` is run in parallel. The event loop doesn't
    terminate when the coroutine finishes; it terminates when you call `quit_event_loop()`.

    Example:
    ```python
    import slint

    ...
    image_model: slint.ListModel[slint.Image] = slint.ListModel()
    ...

    async def main_receiver(image_model: slint.ListModel) -> None:
        async with aiohttp.ClientSession() as session:
            async with session.get("http://some.server/svg-image") as response:
                svg = await response.read()
                image = slint.Image.from_svg_data(svg)
                image_model.append(image)

    ...
    slint.run_event_loop(main_receiver(image_model))
    ```

    """

    # Decide whether to install our own SIGINT handler *before* asyncio.run()
    # installs its own: only claim SIGINT on the main thread and only if the
    # application hasn't set its own handler. asyncio.run()'s built-in Ctrl-C
    # handling can't help here — it relies on a Python-level signal.signal()
    # callback that never runs while we are blocked in the native event loop
    # with the GIL released. Arming it through loop.add_signal_handler() instead
    # wires up the self-pipe wakeup, so the native loop wakes on Ctrl-C even when
    # idle (see #11507 for the underlying machinery).
    interrupted = [False]
    install_sigint = (
        threading.current_thread() is threading.main_thread()
        and signal.getsignal(signal.SIGINT) is signal.default_int_handler
    )

    async def run_inner() -> None:
        loop = typing.cast(SlintEventLoop, asyncio.get_event_loop())

        quit_task = asyncio.ensure_future(quit_event.wait(), loop=loop)

        tasks: list[asyncio.Task[typing.Any]] = [quit_task]

        main_task = None
        if main_coro:
            main_task = loop.create_task(main_coro)
            tasks.append(main_task)

        if install_sigint:

            def _on_sigint() -> None:
                # Preserve Python semantics: stop the loop and re-raise
                # KeyboardInterrupt out of run_event_loop() below.
                interrupted[0] = True
                quit_event.set()

            try:
                loop.add_signal_handler(signal.SIGINT, _on_sigint)
            except (NotImplementedError, RuntimeError, ValueError):
                # add_signal_handler is Unix and main-thread only.
                pass

        done, pending = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)

        if main_task is not None and main_task in done:
            main_task.result()  # propagate exception if thrown
            if quit_task in pending:
                await quit_event.wait()

    global quit_event
    quit_event = asyncio.Event()
    asyncio.run(run_inner(), debug=False, loop_factory=SlintEventLoop)
    if interrupted[0]:
        raise KeyboardInterrupt


def quit_event_loop() -> None:
    """Quits the running event loop in the next event processing cycle. This makes an earlier call to `run_event_loop()`
    return."""
    quit_event.set()


def init_translations(translations: gettext.GNUTranslations | None) -> None:
    """Installs the specified translations object to handle translations originating from the Slint code.

    Example:
    ```python
    import gettext
    import os
    import slint

    translations_dir = os.path.join(os.path.dirname(__file__), "lang")
    try:
        translations = gettext.translation("my_app", translations_dir, ["de"])
        slint.init_translations(translations)
    except OSError:
        pass
    ```
    """
    native.init_translations(translations)


__all__ = [
    "Brush",
    "Color",
    "CompileError",
    "Component",
    "DataTransfer",
    "FilterModel",
    "Image",
    "Keys",
    "ListModel",
    "LogicalPosition",
    "LogicalSize",
    "MapModel",
    "Model",
    "ReverseModel",
    "SortModel",
    "StyledText",
    "Timer",
    "TimerMode",
    "Window",
    "_load_file_checked",
    "callback",
    "init_translations",
    "language",
    "load_file",
    "loader",
    "quit_event_loop",
    "run_event_loop",
    "set_xdg_app_id",
]
