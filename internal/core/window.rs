// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore backtab componentrc datastructure subelements unmaximized unminimized

#![warn(missing_docs)]
//! Exposed Window API
use crate::api::{
    CloseRequestResponse, LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize,
    PlatformError, Window, WindowPosition, WindowSize,
};
use crate::context::ModalWindow;
use crate::cursor::{MouseCursorHandling, MouseCursorInner};
use crate::input::{
    BackendDragEvent, ClickState, DragData, FocusEvent, FocusReason, InternalKeyEvent,
    KeyEventResult, KeyEventType, KeyboardModifiers, Keys, MouseEvent, MouseInputState,
    PointerEventButton, TextCursorBlinker, TouchHistory, TouchPhase, TouchState, key_codes,
};
use crate::item_tree::{
    ItemRc, ItemTreeRc, ItemTreeRef, ItemTreeRefPin, ItemTreeVTable, ItemTreeWeak, ItemWeak,
    ParentItemTraversalMode,
};
use crate::items::{
    BuiltInMouseCursor, InputMethodHints, InputType, ItemRef, MenuEntry, PopupClosePolicy,
};
use crate::lengths::{LogicalLength, LogicalPoint, LogicalRect, LogicalVector, SizeLengths};
use crate::menus::MenuVTable;
use crate::properties::{ChangeTracker, Property, PropertyTracker};
use crate::renderer::Renderer;
use crate::{Callback, Coord, SharedString, SharedVector};
use alloc::boxed::Box;
use alloc::rc::{Rc, Weak};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::num::NonZeroU32;
use core::pin::Pin;
use euclid::num::Zero;
use vtable::{VRc, VRcMapped};

pub mod popup;

fn next_focus_item(item: ItemRc) -> ItemRc {
    item.next_focus_item()
}

fn previous_focus_item(item: ItemRc) -> ItemRc {
    item.previous_focus_item()
}

/// The window kind when creating a new child window
#[repr(u8)]
#[derive(Clone, Copy, PartialEq)]
pub enum WindowKind {
    /// Tooltip
    ToolTip,
    /// Popup Window
    Popup,
    /// Popup Menu
    Menu,
    /// A `Dialog` declared within another component and shown from Slint.
    Dialog,
}

/// This trait represents the adaptation layer between the [`Window`] API and then
/// windowing specific window representation, such as a Win32 `HWND` handle or a `wayland_surface_t`.
///
/// Implement this trait to establish the link between the two, and pass messages in both
/// directions:
///
/// - When receiving messages from the windowing system about state changes, such as the window being resized,
///   the user requested the window to be closed, input being received, etc. you need to create a
///   [`WindowEvent`](crate::platform::WindowEvent) and send it to Slint via [`Window::dispatch_event_with_result()`].
///
/// - Slint sends requests to change visibility, position, size, etc. via functions such as [`Self::set_visible`],
///   [`Self::set_size`], [`Self::set_position`], or [`Self::update_window_properties()`]. Re-implement these functions
///   and delegate the requests to the windowing system.
///
/// If the implementation of this bi-directional message passing protocol is incomplete, the user may
/// experience unexpected behavior, or the intention of the developer calling functions on the [`Window`]
/// API may not be fulfilled.
///
/// Your implementation must hold a renderer, such as `SoftwareRenderer` or `FemtoVGRenderer`.
/// In the [`Self::renderer()`] function, you must return a reference to it.
///
/// It is also required to hold a [`Window`] and return a reference to it in your
/// implementation of [`Self::window()`].
///
/// See also `slint::platform::software_renderer::MinimalSoftwareWindow`
/// for a minimal implementation of this trait using the software renderer
pub trait WindowAdapter {
    /// Returns the window API.
    fn window(&self) -> &Window;

    /// Show the window if the argument is true, hide otherwise.
    fn set_visible(&self, _visible: bool) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Returns the position of the window on the screen, in physical screen coordinates and including
    /// a window frame (if present).
    ///
    /// The default implementation returns `None`
    ///
    /// Called from [`Window::position()`]
    fn position(&self) -> Option<PhysicalPosition> {
        None
    }
    /// Sets the position of the window on the screen, in physical screen coordinates and including
    /// a window frame (if present).
    ///
    /// The default implementation does nothing
    ///
    /// Called from [`Window::set_position()`]
    fn set_position(&self, _position: WindowPosition) {}

    /// Request a new size for the window to the specified size on the screen, in physical or logical pixels
    /// and excluding a window frame (if present).
    ///
    /// This is called from [`Window::set_size()`]
    ///
    /// The default implementation does nothing
    ///
    /// This function should sent the size to the Windowing system. If the window size actually changes, you
    /// should dispatch a [`WindowEvent::Resized`](crate::platform::WindowEvent::Resized) using
    /// [`Window::dispatch_event()`] to propagate the new size to the slint view
    fn set_size(&self, _size: WindowSize) {}

    /// Return the size of the Window on the screen
    fn size(&self) -> PhysicalSize;

    /// Issues a request to the windowing system to re-render the contents of the window.
    ///
    /// This request is typically asynchronous.
    /// It is called when a property that was used during window rendering is marked as dirty.
    ///
    /// An implementation should repaint the window in a subsequent iteration of the event loop,
    /// throttled to the screen refresh rate if possible.
    /// It is important not to query any Slint properties to avoid introducing a dependency loop in the properties,
    /// including the use of the render function, which itself queries properties.
    ///
    /// See also [`Window::request_redraw()`]
    fn request_redraw(&self) {}

    /// Return the renderer.
    ///
    /// The `Renderer` trait is an internal trait that you are not expected to implement.
    /// In your implementation you should return a reference to an instance of one of the renderers provided by Slint.
    fn renderer(&self) -> &dyn Renderer;

    /// Re-implement this function to update the properties such as window title or layout constraints.
    ///
    /// This function is called before `set_visible(true)`, and will be called again when the properties
    /// that were queried on the last call are changed. If you do not query any properties, it may not
    /// be called again.
    fn update_window_properties(&self, _properties: WindowProperties<'_>) {}

    #[doc(hidden)]
    fn internal(&self, _: crate::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        None
    }

    /// Re-implement this to support exposing raw window handles (version 0.6).
    #[cfg(feature = "raw-window-handle-06")]
    fn window_handle_06(
        &self,
    ) -> Result<raw_window_handle_06::WindowHandle<'_>, raw_window_handle_06::HandleError> {
        Err(raw_window_handle_06::HandleError::NotSupported)
    }

    /// Re-implement this to support exposing raw display handles (version 0.6).
    #[cfg(feature = "raw-window-handle-06")]
    fn display_handle_06(
        &self,
    ) -> Result<raw_window_handle_06::DisplayHandle<'_>, raw_window_handle_06::HandleError> {
        Err(raw_window_handle_06::HandleError::NotSupported)
    }
}

/// What a `DragArea` offers to start a native (OS-level) drag, passed to
/// [`WindowAdapterInternal::start_drag`].
///
/// A read-only view: the backend reads the payload, allowed actions, and drag image; the source
/// item and other routing data stay in the core.
#[derive(Clone)]
#[doc(hidden)]
pub struct DragRequest {
    pub(crate) data: crate::data_transfer::DataTransfer,
    pub(crate) allowed: crate::items::AllowedDragActions,
    pub(crate) drag_image: crate::graphics::Image,
    pub(crate) drag_image_offset: euclid::default::Vector2D<i32>,
}

impl DragRequest {
    /// The data being transferred.
    pub fn data(&self) -> &crate::data_transfer::DataTransfer {
        &self.data
    }
    /// The set of actions the drag source permits.
    pub fn allowed_actions(&self) -> crate::items::AllowedDragActions {
        self.allowed
    }
    /// The image to show under the cursor while dragging.
    pub fn drag_image(&self) -> &crate::graphics::Image {
        &self.drag_image
    }
    /// The offset of the drag image relative to the cursor, in pixels.
    pub fn drag_image_offset(&self) -> euclid::default::Vector2D<i32> {
        self.drag_image_offset
    }
}

/// A drag a `DragArea` started, tracked by the core while in flight.
/// The backend sees only the [`DragRequest`]; the source and seed position stay here to report
/// completion and to arm the in-window fallback.
#[derive(Clone)]
pub(crate) struct NativePendingDrag {
    pub(crate) request: DragRequest,
    /// The `DragArea` that initiated the drag.
    pub(crate) source: ItemWeak,
    /// The pointer position that crossed the drag threshold, used to seed the in-window drag.
    pub(crate) seed_position: LogicalPosition,
}

/// Implementation details behind [`WindowAdapter`], but since this
/// trait is not exported in the public API, it is not possible for the
/// users to call or re-implement these functions.
// TODO: add events for window receiving and loosing focus
#[doc(hidden)]
pub trait WindowAdapterInternal: core::any::Any {
    /// This function is called by the generated code when a component and therefore its tree of items are created.
    fn register_item_tree(&self, _: ItemTreeRefPin) {}

    /// This function is called by the generated code when a component and therefore its tree of items are destroyed. The
    /// implementation typically uses this to free the underlying graphics resources.
    fn unregister_item_tree(
        &self,
        _component: ItemTreeRef,
        _items: &mut dyn Iterator<Item = Pin<ItemRef<'_>>>,
    ) {
    }

    /// Create a window for a popup or a dialog.
    /// This function will create only the window adapter but does not show the popup it self
    /// Use this window adapter to create a new popup window and show it with `show_popup()`
    ///
    /// If this function return None (the default implementation), then the
    /// popup will be rendered within the window itself.
    /// For [`WindowKind::Dialog`], return a top-level window, such as from
    /// [`crate::SlintContext::create_window_adapter`]: Slint shows it with this window as parent.
    fn create_child_window_adapter(
        &self,
        _window_kind: WindowKind,
    ) -> Option<Rc<dyn WindowAdapter>> {
        None
    }

    /// Set the mouse cursor, and return how the window adapter shows it.
    ///
    /// With [`MouseCursorHandling::Render`], the window draws the cursor on top of its contents,
    /// at the position last reported with [`WindowEvent::PointerMoved`](crate::platform::WindowEvent::PointerMoved).
    /// The window calls this when the cursor changes, and once before the first change, so that
    /// it knows how the initial cursor is shown.
    // TODO: Make the enum public and make public
    fn set_mouse_cursor(&self, _cursor: MouseCursorInner) -> MouseCursorHandling {
        MouseCursorHandling::Platform
    }

    /// Called when the pointer moves to `position` in the window, or leaves it with `None`.
    /// That's where the window draws a cursor shown with [`MouseCursorHandling::Render`].
    fn pointer_position_changed(&self, _position: Option<LogicalPosition>) {}

    /// This method allow editable input field to communicate with the platform about input methods
    fn input_method_request(&self, _: InputMethodRequest) {}

    /// Handle focus change
    // used for accessibility
    fn handle_focus_change(&self, _old: Option<ItemRc>, _new: Option<ItemRc>) {}

    /// Returns whether we can have a native menu bar
    fn supports_native_menu_bar(&self) -> bool {
        false
    }

    fn setup_menubar(&self, _menubar: vtable::VRc<MenuVTable>) {}

    /// Returns whether the native menu bar shows menu items with an application menu role,
    /// see [`MenuItemRole::is_application_menu_role`](crate::items::MenuItemRole::is_application_menu_role).
    fn supports_application_menu_roles(&self) -> bool {
        false
    }

    fn show_native_popup_menu(
        &self,
        _context_menu_item: vtable::VRc<MenuVTable>,
        _position: LogicalPosition,
    ) -> bool {
        false
    }

    /// Re-implement this to support exposing raw window handles (version 0.6).
    #[cfg(all(feature = "std", feature = "raw-window-handle-06"))]
    fn window_handle_06_rc(
        &self,
    ) -> Result<
        std::sync::Arc<dyn raw_window_handle_06::HasWindowHandle>,
        raw_window_handle_06::HandleError,
    > {
        Err(raw_window_handle_06::HandleError::NotSupported)
    }

    /// Re-implement this to support exposing raw display handles (version 0.6).
    #[cfg(all(feature = "std", feature = "raw-window-handle-06"))]
    fn display_handle_06_rc(
        &self,
    ) -> Result<
        std::sync::Arc<dyn raw_window_handle_06::HasDisplayHandle>,
        raw_window_handle_06::HandleError,
    > {
        Err(raw_window_handle_06::HandleError::NotSupported)
    }

    /// Brings the window to the front and focuses it.
    fn bring_to_front(&self) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Return the inset of the safe area of the Window in physical pixels.
    /// This is necessary to avoid overlapping system UI such as notches or system bars.
    fn safe_area_inset(&self) -> crate::lengths::PhysicalEdges {
        Default::default()
    }

    /// Start a native (OS-level) drag-and-drop operation.
    ///
    /// Returns `true` if the backend took the drag over (it may defer the actual start).
    /// Returns `false` (the default) when native drag is unsupported; the caller then arms the
    /// in-window drag.
    ///
    /// On completion the backend calls [`WindowInner::report_drag_finished`]
    /// (`DragAction::None` if cancelled), or [`WindowInner::start_in_window_drag`] if a native
    /// start fails after returning `true`.
    fn start_drag(&self, _request: &DragRequest) -> bool {
        false
    }

    /// Ask the windowing system to start an interactive, user-driven move of the window,
    /// as if the user had dragged the window's title bar.
    ///
    /// This is called while the user holds a mouse button pressed.
    /// The default implementation does nothing; backends without support ignore the request.
    fn start_window_move(&self) {}

    /// Re-implement this to provide an implementation of [`crate::api::Window::show_with_options`].
    ///
    /// Note that [`WindowAdapter::set_visible()`] is not called but this function should also make the window visible.
    /// Return [`PlatformError::Unsupported`] if the windowing system can't show a window with these options:
    /// Slint then shows the window with [`WindowAdapter::set_visible()`].
    /// Slint blocks input to the windows that a modal window blocks itself, whether or not the windowing system does.
    fn show_with_options(&self, _options: &crate::api::WindowOptions) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }
}

/// This is the parameter from [`WindowAdapterInternal::input_method_request()`] which lets the editable text input field
/// communicate with the platform about input methods.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum InputMethodRequest {
    /// Enables the input method with the specified properties.
    ///
    /// Ends any composition in progress without committing it,
    /// since the text input has committed it already.
    Enable(InputMethodProperties),
    /// Updates the input method with new properties.
    Update(InputMethodProperties),
    /// Disables the input method.
    Disable,
}

/// This struct holds properties related to an input method.
#[non_exhaustive]
#[derive(Clone, Default, Debug)]
pub struct InputMethodProperties {
    /// The text surrounding the cursor.
    ///
    /// This field does not include pre-edit text or composition.
    pub text: SharedString,
    /// The position of the cursor in bytes within the `text`.
    pub cursor_position: usize,
    /// When there is a selection, this is the position of the second anchor
    /// for the beginning (or the end) of the selection.
    pub anchor_position: Option<usize>,
    /// The current value of the pre-edit text as known by the input method.
    /// This is the text currently being edited but not yet committed.
    /// When empty, there is no pre-edit text.
    pub preedit_text: SharedString,
    /// When the `preedit_text` is not empty, this is the offset of the pre-edit within the `text`.
    pub preedit_offset: usize,
    /// The top-left corner of the cursor rectangle in window coordinates.
    pub cursor_rect_origin: LogicalPosition,
    /// The size of the cursor rectangle.
    pub cursor_rect_size: crate::api::LogicalSize,
    /// The position of the anchor (bottom). Only meaningful if anchor_position is Some
    pub anchor_point: LogicalPosition,
    /// The type of input for the text edit.
    pub input_type: InputType,
    /// The hints for the input method for the text edit.
    pub input_method_hints: InputMethodHints,
    /// Whether the item is a single-line field such as a `LineEdit`, not a multi-line editor.
    /// The input method picks the keyboard layout and the action key from it.
    pub single_line: bool,
    /// The clip rect in window coordinates
    pub clip_rect: Option<LogicalRect>,
}

/// This struct describes layout constraints of a resizable element, such as a window.
#[non_exhaustive]
#[derive(Copy, Clone, Debug, PartialEq, Default)]
pub struct LayoutConstraints {
    /// The minimum size.
    pub min: Option<crate::api::LogicalSize>,
    /// The maximum size.
    pub max: Option<crate::api::LogicalSize>,
    /// The preferred size.
    pub preferred: crate::api::LogicalSize,
}

/// This struct contains getters that provide access to properties of the `Window`
/// element, and is used with [`WindowAdapter::update_window_properties`].
pub struct WindowProperties<'a>(&'a WindowInner);

impl WindowProperties<'_> {
    /// Returns the Window's title
    pub fn title(&self) -> SharedString {
        self.0.window_item().map(|w| w.as_pin_ref().title()).unwrap_or_default()
    }

    /// The background color or brush of the Window
    pub fn background(&self) -> crate::Brush {
        self.0
            .window_item()
            .map(|w: VRcMapped<ItemTreeVTable, crate::items::WindowItem>| {
                w.as_pin_ref().background()
            })
            .unwrap_or_default()
    }

    /// Returns the layout constraints of the window
    pub fn layout_constraints(&self) -> LayoutConstraints {
        let component = self.0.component();
        let component = ItemTreeRc::borrow_pin(&component);
        let h = component.as_ref().layout_info(crate::layout::Orientation::Horizontal);
        let v = component.as_ref().layout_info(crate::layout::Orientation::Vertical);
        let (min, max) = crate::layout::min_max_size_for_layout_constraints(h, v);
        LayoutConstraints {
            min,
            max,
            preferred: crate::api::LogicalSize::new(
                h.preferred_bounded() as f32,
                v.preferred_bounded() as f32,
            ),
        }
    }

    /// Returns true if the window should be shown fullscreen; false otherwise.
    #[deprecated(note = "Please use `is_fullscreen` instead")]
    pub fn fullscreen(&self) -> bool {
        self.is_fullscreen()
    }

    /// Returns true if the window should be shown fullscreen; false otherwise.
    pub fn is_fullscreen(&self) -> bool {
        self.0.is_fullscreen()
    }

    /// Returns true if the window's root element is a `Dialog`.
    /// Backends can use this to show the window as a dialog of the platform.
    pub fn is_dialog(&self) -> bool {
        self.0.is_dialog()
    }

    /// true if the window is in a maximized state, otherwise false
    pub fn is_maximized(&self) -> bool {
        self.0.is_maximized()
    }

    /// true if the window is in a minimized state, otherwise false
    pub fn is_minimized(&self) -> bool {
        self.0.is_minimized()
    }
}

struct WindowPropertiesTracker {
    window_adapter_weak: Weak<dyn WindowAdapter>,
}

impl crate::properties::PropertyDirtyHandler for WindowPropertiesTracker {
    fn notify(self: Pin<&Self>) {
        let win = self.window_adapter_weak.clone();
        let Some(adapter) = win.upgrade() else { return };
        WindowInner::from_pub(adapter.window()).context().single_shot(
            Default::default(),
            move || {
                if let Some(window_adapter) = win.upgrade() {
                    WindowInner::from_pub(window_adapter.window()).update_window_properties();
                };
            },
        )
    }
}

pub(crate) struct SubWindowPropertiesTracker {
    /// The window whose window tree has the sub-window.
    parent_window_adapter_weak: Weak<dyn WindowAdapter>,
    /// ID of the sub-window this tracker belongs to, used to re-evaluate after notification
    id: NonZeroU32,
}

impl crate::properties::PropertyDirtyHandler for SubWindowPropertiesTracker {
    fn notify(self: Pin<&Self>) {
        let parent = self.parent_window_adapter_weak.clone();
        let id = self.id;
        let Some(parent_adapter) = parent.upgrade() else { return };
        // Use a timer here, so if we change multiple properties at the same time not multiple notifications are send
        // This timer will delay for the next evaluation
        WindowInner::from_pub(parent_adapter.window()).context().single_shot(
            Default::default(),
            move || {
                if let Some(parent_adapter) = parent.upgrade() {
                    WindowInner::from_pub(parent_adapter.window()).update_sub_window_properties(id);
                }
            },
        );
    }
}

struct WindowRedrawTracker {
    window_adapter_weak: Weak<dyn WindowAdapter>,
}

impl crate::properties::PropertyDirtyHandler for WindowRedrawTracker {
    fn notify(self: Pin<&Self>) {
        if let Some(window_adapter) = self.window_adapter_weak.upgrade() {
            window_adapter.request_redraw();
        };
    }
}

/// A child of a window in the window tree.
/// It's a sub-window if it has a role, such as a popup,
/// or a plain window shown with this window as its parent.
#[derive(Clone)]
pub enum ChildWindow {
    /// A window that is known to the windowing system, such as a native popup or a window
    /// shown with a parent. It owns itself while it's shown.
    Native(Weak<dyn WindowAdapter>),
    /// A popup that is drawn inside the nearest native window.
    Embedded(Rc<EmbeddedWindow>),
}

impl ChildWindow {
    /// Returns the window adapter of a native window that still exists.
    pub fn native_adapter(&self) -> Option<WindowAdapterRc> {
        match self {
            ChildWindow::Native(adapter) => adapter.upgrade(),
            ChildWindow::Embedded(_) => None,
        }
    }

    /// Returns true if this is the native window of `window_adapter`.
    pub fn is_native_window(&self, window_adapter: &WindowAdapterRc) -> bool {
        matches!(self, ChildWindow::Native(wa) if core::ptr::addr_eq(wa.as_ptr(), Rc::as_ptr(window_adapter)))
    }

    /// Returns the position of an embedded window within the native window that draws it.
    pub fn embedded_position(&self) -> Option<LogicalPoint> {
        match self {
            ChildWindow::Native(_) => None,
            ChildWindow::Embedded(window) => Some(window.position.get()),
        }
    }

    fn role(&self) -> Option<WindowRole> {
        match self {
            ChildWindow::Native(adapter) => {
                Some(WindowInner::from_pub(adapter.upgrade()?.window()).role.borrow().clone())
            }
            ChildWindow::Embedded(window) => Some(window.role.clone()),
        }
    }

    /// Returns the ID of a sub-window.
    fn sub_window_id(&self) -> Option<NonZeroU32> {
        Some(self.role()?.sub_window()?.id)
    }

    fn component(&self) -> Option<ItemTreeRc> {
        match self {
            ChildWindow::Native(adapter) => {
                WindowInner::from_pub(adapter.upgrade()?.window()).try_component()
            }
            ChildWindow::Embedded(window) => Some(window.component.clone()),
        }
    }
}

/// A sub-window, such as a popup, that is drawn inside the nearest native window,
/// in the tree of its window.
pub struct EmbeddedWindow {
    component: ItemTreeRc,
    role: WindowRole,
    position: Cell<LogicalPoint>,
    children: RefCell<Vec<ChildWindow>>,
}

/// What a window in the window tree is used for.
/// Every role but [`WindowRole::Window`] makes the window a sub-window.
#[derive(Clone)]
pub enum WindowRole {
    /// A window without a special role.
    Window,
    /// A popup, shown with [`WindowInner::show_popup`].
    Popup(Rc<PopupData>),
    /// A dialog shown inside the window of the component that declares it,
    /// with [`WindowInner::show_dialog_in_window`].
    Dialog(Rc<DialogData>),
}

impl WindowRole {
    /// Returns the data of a popup.
    pub fn popup(&self) -> Option<&Rc<PopupData>> {
        match self {
            WindowRole::Popup(popup) => Some(popup),
            WindowRole::Window | WindowRole::Dialog(_) => None,
        }
    }

    /// Returns the state of a sub-window.
    pub fn sub_window(&self) -> Option<&SubWindowData> {
        match self {
            WindowRole::Window => None,
            WindowRole::Popup(popup) => Some(&popup.sub_window),
            WindowRole::Dialog(dialog) => Some(&dialog.sub_window),
        }
    }

    fn sub_window_role(&self) -> Option<SubWindowRole> {
        match self {
            WindowRole::Window => None,
            WindowRole::Popup(popup) => Some(SubWindowRole::Popup {
                close_policy: popup.close_policy,
                window_kind: popup.window_kind,
            }),
            WindowRole::Dialog(_) => Some(SubWindowRole::Dialog),
        }
    }
}

/// The state that every sub-window has, whatever its role.
pub struct SubWindowData {
    /// The ID of the sub-window.
    pub id: NonZeroU32,
    /// The item from where the sub-window was opened.
    pub parent_item: ItemWeak,
    /// The item that had the focus in the parent window when the sub-window was opened.
    focus_item_in_parent: ItemWeak,
    /// Returns the position of the sub-window, relative to `parent_item`.
    position_access: Box<dyn Fn() -> LogicalPosition>,
    properties_tracker: Pin<Box<PropertyTracker<true, SubWindowPropertiesTracker>>>,
}

impl SubWindowData {
    fn new(
        id: NonZeroU32,
        window: &WindowInner,
        parent_item: &ItemRc,
        focus_item_in_parent: ItemWeak,
        position_access: Box<dyn Fn() -> LogicalPosition>,
    ) -> Self {
        Self {
            id,
            parent_item: parent_item.downgrade(),
            focus_item_in_parent,
            position_access,
            properties_tracker: Box::pin(PropertyTracker::new_with_dirty_handler(
                SubWindowPropertiesTracker {
                    parent_window_adapter_weak: window.window_adapter_weak.clone(),
                    id,
                },
            )),
        }
    }
}

/// Where a `Dialog` declared within another component is shown.
pub enum ShownDialog {
    /// In a window of its own.
    Window(Weak<dyn WindowAdapter>),
    /// Inside the window of the component that declares it, as the sub-window with this ID.
    InWindow(NonZeroU32),
}

/// The state of a popup shown with [`WindowInner::show_popup`].
pub struct PopupData {
    /// The state that the popup has like every sub-window.
    pub sub_window: SubWindowData,
    /// Defines the close behavior of the popup.
    pub close_policy: PopupClosePolicy,
    /// Overlay tooltip: no focus steal, unclamped placement, skipped in main mouse routing.
    /// Context / popup menu: participates in menu-chain hit testing and cascading close.
    pub window_kind: WindowKind,
    /// Keeps the parent component's `PopupWindow::is-open` property in sync.
    /// It's a no-op for popups whose parent doesn't read `is-open`, such as menus and tooltips.
    is_open_setter: Box<dyn Fn(bool)>,
}

impl Drop for PopupData {
    fn drop(&mut self) {
        (self.is_open_setter)(false);
    }
}

/// The state of a dialog shown with [`WindowInner::show_dialog_in_window`].
pub struct DialogData {
    /// The state that the dialog has like every sub-window.
    pub sub_window: SubWindowData,
}

/// The role of a sub-window in the list that [`WindowInner::sub_windows`] returns.
#[derive(Clone, Copy, PartialEq)]
pub enum SubWindowRole {
    /// A popup, shown with [`WindowInner::show_popup`].
    Popup {
        /// Defines the close behavior of the popup.
        close_policy: PopupClosePolicy,
        /// The kind of the popup.
        window_kind: WindowKind,
    },
    /// A dialog, shown with [`WindowInner::show_dialog_in_window`].
    Dialog,
}

/// A snapshot of a sub-window in the list that [`WindowInner::sub_windows`] returns.
/// Sub-windows are the [`ChildWindow`]s that have a role, such as a popup.
/// The sub-window can close while the snapshot exists,
/// but the snapshot keeps its component alive until it's dropped.
#[derive(Clone)]
pub struct SubWindow {
    /// The ID of the sub-window.
    pub id: NonZeroU32,
    /// What the sub-window is used for.
    pub role: SubWindowRole,
    /// The item from where the sub-window was opened.
    pub parent_item: ItemWeak,
    /// The component that provides the sub-window content.
    pub component: ItemTreeRc,
    native_adapter: Option<Weak<dyn WindowAdapter>>,
    embedded_position: Option<LogicalPoint>,
}

impl SubWindow {
    fn new(window: &ChildWindow) -> Option<Self> {
        let role = window.role()?;
        let data = role.sub_window()?;
        Some(Self {
            id: data.id,
            role: role.sub_window_role()?,
            parent_item: data.parent_item.clone(),
            component: window.component()?,
            native_adapter: match window {
                ChildWindow::Native(adapter) => Some(adapter.clone()),
                ChildWindow::Embedded(_) => None,
            },
            embedded_position: window.embedded_position(),
        })
    }

    /// Returns how a click closes the sub-window.
    /// Every sub-window has one; sub-windows that aren't popups use
    /// [`PopupClosePolicy::NoAutoClose`].
    pub fn close_policy(&self) -> PopupClosePolicy {
        match self.role {
            SubWindowRole::Popup { close_policy, .. } => close_policy,
            SubWindowRole::Dialog => PopupClosePolicy::NoAutoClose,
        }
    }

    /// Returns the kind of a popup, or `None` for sub-windows that aren't popups.
    pub fn window_kind(&self) -> Option<WindowKind> {
        match self.role {
            SubWindowRole::Popup { window_kind, .. } => Some(window_kind),
            SubWindowRole::Dialog => None,
        }
    }

    /// Returns the window adapter of a native sub-window.
    pub fn native_adapter(&self) -> Option<WindowAdapterRc> {
        self.native_adapter.as_ref()?.upgrade()
    }

    /// Returns true if this is a native sub-window shown in `window_adapter`.
    pub fn is_native_window(&self, window_adapter: &WindowAdapterRc) -> bool {
        self.native_adapter
            .as_ref()
            .is_some_and(|wa| core::ptr::addr_eq(wa.as_ptr(), Rc::as_ptr(window_adapter)))
    }

    /// Returns the position of an embedded sub-window within the native window that draws it,
    /// when the list was made.
    pub fn embedded_position(&self) -> Option<LogicalPoint> {
        self.embedded_position
    }
}

/// Appends the native windows in `children` and below its in-window popups to `natives`.
fn collect_native_children(
    children: &RefCell<Vec<ChildWindow>>,
    natives: &mut Vec<WindowAdapterRc>,
) {
    let children = children.borrow().clone();
    for child in children {
        match &child {
            ChildWindow::Native(adapter) => natives.extend(adapter.upgrade()),
            ChildWindow::Embedded(window) => collect_native_children(&window.children, natives),
        }
    }
}

/// Returns the preferred size of the root of `component`, within its minimum and maximum size.
fn preferred_size(component: &ItemTreeRc) -> crate::lengths::LogicalSize {
    let component = ItemTreeRc::borrow_pin(component);
    let size = |orientation| {
        let info = component.as_ref().layout_info(orientation);
        info.preferred.max(info.min).min(info.max)
    };
    crate::lengths::LogicalSize::new(
        size(crate::layout::Orientation::Horizontal),
        size(crate::layout::Orientation::Vertical),
    )
}

/// Removes the entry for which `predicate` returns true from `children` or the in-window popups
/// below them, and returns it.
fn remove_child(
    children: &RefCell<Vec<ChildWindow>>,
    predicate: &dyn Fn(&ChildWindow) -> bool,
) -> Option<ChildWindow> {
    let position = children.borrow().iter().position(predicate);
    if let Some(position) = position {
        return Some(children.borrow_mut().remove(position));
    }
    let nested: Vec<_> = children
        .borrow()
        .iter()
        .filter_map(|c| match c {
            ChildWindow::Embedded(window) => Some(window.clone()),
            ChildWindow::Native(_) => None,
        })
        .collect();
    nested.iter().find_map(|window| remove_child(&window.children, predicate))
}

#[pin_project::pin_project]
struct WindowPinnedFields {
    #[pin]
    redraw_tracker: PropertyTracker<false, WindowRedrawTracker>,
    /// Gets dirty when the layout restrictions, or some other property of the windows change
    #[pin]
    window_properties_tracker: PropertyTracker<true, WindowPropertiesTracker>,
    #[pin]
    scale_factor: Property<f32>,
    #[pin]
    active: Property<bool>,
    #[pin]
    text_input_focused: Property<bool>,
    #[pin]
    menubar_shortcuts: Property<SharedVector<MenuEntry>>,
    #[pin]
    sub_windows_generation: Property<u32>,
}

/// The outcome of dispatching a [`MouseEvent`] through [`WindowInner::process_mouse_input`].
#[derive(Copy, Clone, Debug)]
pub(crate) struct MouseDispatchResult {
    /// For `MouseEvent::DragMove` / `MouseEvent::Drop` events, the action negotiated with
    /// the accepting `DropArea` (or `None` if no `DropArea` accepted). Always `None` for
    /// other event kinds.
    pub drag_action: Option<crate::items::DragAction>,
    /// `true` if an item consumed the event (`EventAccepted`, `GrabMouse`, `StartDrag`, or
    /// a `DropArea` accepting a drag/drop). `false` if the event fell through without a taker.
    pub accepted: bool,
}

/// The program a path names, without its directory or the Windows `.exe` suffix.
/// `None` for a path that names no file, or an empty name.
#[cfg(feature = "std")]
fn program_name(path: &std::path::Path) -> Option<SharedString> {
    // A Windows program is called "foo", not "foo.exe"
    let is_exe = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    let name = if is_exe { path.file_stem()? } else { path.file_name()? };
    let name = name.to_string_lossy();
    (!name.is_empty()).then(|| name.as_ref().into())
}

/// The name of the running program, used as the window title when the application doesn't set one.
///
/// It comes from argument zero, which is also what winit derives the X11 `WM_CLASS` from, so the
/// two agree even when the program is started through a symlink.
/// Empty where the platform names the program neither way, such as on the web.
pub fn application_name() -> SharedString {
    #[cfg(feature = "std")]
    {
        static NAME: std::sync::LazyLock<SharedString> = std::sync::LazyLock::new(|| {
            std::env::args_os()
                .next()
                .and_then(|arg| program_name(std::path::Path::new(&arg)))
                .or_else(|| std::env::current_exe().ok().as_deref().and_then(program_name))
                .unwrap_or_default()
        });
        NAME.clone()
    }
    #[cfg(not(feature = "std"))]
    SharedString::default()
}

crate::thread_local! {
    static DEFAULT_WINDOW_TITLE: core::cell::RefCell<Option<SharedString>> = Default::default();
}

/// Override what [`default_window_title`] returns, for this thread.
///
/// A tool that hosts someone else's component, like the Slint viewer, says here what its windows
/// are called.
/// A window reads the title when it first applies its properties, so this only reaches windows
/// that have yet to be shown.
pub fn set_default_window_title(title: SharedString) {
    DEFAULT_WINDOW_TITLE.with(|slot| slot.replace(Some(title)));
}

/// The title a window shows when the application doesn't set one: [`set_default_window_title`]
/// if a host called it on this thread, otherwise the application name.
///
/// This is what the compiler binds `Window.title` to, through
/// `BuiltinFunction::DefaultWindowTitle`.
pub fn default_window_title() -> SharedString {
    DEFAULT_WINDOW_TITLE.with(|slot| slot.borrow().clone()).unwrap_or_else(application_name)
}

/// An image the window draws on top of its contents, outside any item tree:
/// the mouse cursor, or the image dragged from a `DragArea`.
#[derive(Clone, PartialEq)]
struct ImageOverlay {
    image: crate::graphics::Image,
    rect: LogicalRect,
}

impl ImageOverlay {
    fn new(image: crate::graphics::Image, top_left: LogicalPoint) -> Self {
        let size = crate::lengths::LogicalSize::from_untyped(image.size().cast());
        Self { image, rect: LogicalRect::new(top_left, size) }
    }
}

/// Inner datastructure for the [`crate::api::Window`]
pub struct WindowInner {
    window_adapter_weak: Weak<dyn WindowAdapter>,
    component: RefCell<ItemTreeWeak>,
    /// When the window is visible, keep a strong reference.
    /// Unless the window is a popup, also keep the event loop running.
    strong_component_ref: RefCell<Option<(ItemTreeRc, Option<crate::context::KeepAlive>)>>,
    mouse_input_state: Cell<MouseInputState>,
    touch_state: RefCell<TouchState>,
    /// How the window adapter shows the current mouse cursor, `None` before the window asked.
    mouse_cursor_handling: RefCell<Option<MouseCursorHandling>>,
    /// The pointer position for the mouse cursor the renderer draws, `None` before the pointer
    /// moves or after it exits. See [`MouseCursorHandling::Render`].
    /// Set when dispatching `PointerMoved` and `PointerExited`, whose processing then schedules
    /// the frame that shows the cursor there.
    pub(crate) software_cursor_position: Cell<Option<LogicalPoint>>,
    /// The image overlays as the frames scheduled so far draw them.
    cursor_image_overlay: RefCell<Option<ImageOverlay>>,
    drag_image_overlay: RefCell<Option<ImageOverlay>>,
    has_active_animations: Cell<bool>,

    /// ItemRC that currently have the focus (possibly an instance of TextInput)
    pub focus_item: RefCell<crate::item_tree::ItemWeak>,
    focus_item_visibility_tracker: ChangeTracker,
    focus_item_position_tracker: ChangeTracker,
    /// The last text that was sent to the input method
    pub(crate) last_ime_text: RefCell<SharedString>,
    /// Don't let ComponentContainers's instantiation change the focus.
    /// This is a workaround for a recursion when instantiating ComponentContainer because the
    /// init code for the component might have code that sets the focus, but we don't want that
    /// for the ComponentContainer
    pub(crate) prevent_focus_change: Cell<bool>,
    /// True while the focus moves between items.
    focus_changing: Cell<bool>,
    /// The position below the text cursor of the focused text input, in that item's coordinates.
    /// The text input sets it when it gets the menu key, for the context menu around it.
    pub(crate) menu_key_position: Cell<Option<LogicalPoint>>,
    cursor_blinker: RefCell<pin_weak::rc::PinWeak<crate::input::TextCursorBlinker>>,
    cursor_blink_suspended: Cell<bool>,
    pub(crate) text_input_pointer_selection: Cell<crate::items::PointerSelection>,

    pinned_fields: Pin<Box<WindowPinnedFields>>,

    menubar: RefCell<Option<vtable::VWeak<MenuVTable>>>,

    next_sub_window_id: Cell<NonZeroU32>,
    /// Set while [`Self::hide()`] closes the popups, so that callbacks can't open new ones.
    hiding: Cell<bool>,
    overlays: RefCell<Vec<ItemTreeRc>>,
    overlays_generation: Cell<u32>,
    had_popup_on_press: Cell<bool>,
    role: RefCell<WindowRole>,
    /// Bit mask of the buttons whose press an open menu blocked, indexed by `PointerEventButton as u8`.
    buttons_blocked_by_menu: Cell<u8>,
    close_requested: Callback<(), CloseRequestResponse>,
    /// Set while the root `WindowItem`'s `rejected` callback runs, so that a handler closing the
    /// window doesn't reject it again.
    rejecting: Cell<bool>,
    click_state: ClickState,
    ctx: core::cell::OnceCell<crate::SlintContext>,
    /// The native drag we started, if one is in flight.
    /// It holds the source and seed position to report completion and to arm the in-window
    /// fallback, and lets a drop back onto this same window restore the source's `DataTransfer`:
    /// the OS round-trip can't carry in-app `user_data`.
    native_drag: RefCell<Option<NativePendingDrag>>,

    parent: RefCell<Option<WindowAdapterRc>>,
    /// The popups and windows shown from this window, in z-order.
    children: RefCell<Vec<ChildWindow>>,
}

impl Drop for WindowInner {
    fn drop(&mut self) {
        if let Some(existing_blinker) = self.cursor_blinker.borrow().upgrade() {
            existing_blinker.stop();
        }
        if let Some(parent) = self.parent.get_mut().take() {
            let this = self.window_adapter_weak.as_ptr();
            let parent = WindowInner::from_pub(parent.window());
            let removed = remove_child(
                &parent.children,
                &|c| matches!(c, ChildWindow::Native(wa) if core::ptr::addr_eq(wa.as_ptr(), this)),
            );
            if removed.is_some() && self.role.get_mut().sub_window().is_some() {
                parent.bump_sub_windows_generation();
            }
        }
    }
}

/// Collects the popups that a press closes in `window_adapter` and in its child windows.
/// Only set `walk_own_popups` when the press can't be inside the top popup of `window_adapter`,
/// because the walk doesn't look at the press position.
fn collect_popups_to_close(
    window_adapter: &WindowAdapterRc,
    walk_own_popups: bool,
    to_close: &mut Vec<(WindowAdapterRc, NonZeroU32)>,
) {
    if walk_own_popups {
        to_close.extend(
            WindowInner::from_pub(window_adapter.window()).outermost_auto_close_popup_in_chain(),
        );
    }
    // Reaches popups of child windows that aren't popups themselves,
    // such as a non-modal dialog: main window -> dialog -> popup.
    // A press in the main window then closes the dialog's popup.
    for child in WindowInner::from_pub(window_adapter.window()).children() {
        // A popup window is on the chain that its parent walks.
        let is_popup = WindowInner::from_pub(child.window()).is_popup();
        collect_popups_to_close(&child, !is_popup, to_close);
    }
}

impl WindowInner {
    /// Create a new instance of the window, given the window_adapter factory fn
    pub fn new(window_adapter_weak: Weak<dyn WindowAdapter>) -> Self {
        #![allow(unused_mut)]

        let mut window_properties_tracker =
            PropertyTracker::new_with_dirty_handler(WindowPropertiesTracker {
                window_adapter_weak: window_adapter_weak.clone(),
            });

        let mut redraw_tracker = PropertyTracker::new_with_dirty_handler(WindowRedrawTracker {
            window_adapter_weak: window_adapter_weak.clone(),
        });

        #[cfg(slint_debug_property)]
        {
            window_properties_tracker
                .set_debug_name("i_slint_core::Window::window_properties_tracker".into());
            redraw_tracker.set_debug_name("i_slint_core::Window::redraw_tracker".into());
        }

        Self {
            window_adapter_weak,
            component: Default::default(),
            strong_component_ref: Default::default(),
            mouse_input_state: Default::default(),
            touch_state: Default::default(),
            mouse_cursor_handling: Default::default(),
            software_cursor_position: Default::default(),
            cursor_image_overlay: Default::default(),
            drag_image_overlay: Default::default(),
            has_active_animations: Default::default(),
            pinned_fields: Box::pin(WindowPinnedFields {
                redraw_tracker,
                window_properties_tracker,
                scale_factor: Property::new_named(1., "i_slint_core::Window::scale_factor"),
                active: Property::new_named(false, "i_slint_core::Window::active"),
                text_input_focused: Property::new_named(
                    false,
                    "i_slint_core::Window::text_input_focused",
                ),
                menubar_shortcuts: Property::new_named(
                    SharedVector::default(),
                    "i_slint_core::Window::menubar_shortcuts",
                ),
                sub_windows_generation: Property::new_named(
                    0,
                    "i_slint_core::Window::sub_windows_generation",
                ),
            }),
            focus_item: Default::default(),
            focus_item_visibility_tracker: Default::default(),
            focus_item_position_tracker: Default::default(),
            last_ime_text: Default::default(),
            cursor_blinker: Default::default(),
            cursor_blink_suspended: Default::default(),
            text_input_pointer_selection: Default::default(),
            next_sub_window_id: Cell::new(NonZeroU32::MIN),
            hiding: Default::default(),
            overlays: Default::default(),
            overlays_generation: Default::default(),
            had_popup_on_press: Default::default(),
            role: RefCell::new(WindowRole::Window),
            buttons_blocked_by_menu: Default::default(),
            close_requested: Default::default(),
            rejecting: Default::default(),
            click_state: ClickState::default(),
            prevent_focus_change: Default::default(),
            focus_changing: Default::default(),
            menu_key_position: Default::default(),
            ctx: Default::default(),
            menubar: Default::default(),
            native_drag: Default::default(),
            parent: Default::default(),
            children: Default::default(),
        }
    }

    /// Returns the native windows shown from this window or from its in-window popups.
    pub fn children(&self) -> Vec<WindowAdapterRc> {
        let mut natives = Vec::new();
        collect_native_children(&self.children, &mut natives);
        natives
    }

    /// Returns true if this window is a native popup.
    pub fn is_popup(&self) -> bool {
        self.role.borrow().popup().is_some()
    }

    /// Check if this window is a direct or indirect parent of `child_wa`
    pub fn is_parent_of(&self, child_wa: &WindowAdapterRc) -> bool {
        self.children()
            .iter()
            .any(|child| Rc::ptr_eq(child, child_wa) || child.window().0.is_parent_of(child_wa))
    }

    /// Closes the popups that a press in this window would close,
    /// for a press that a modal window keeps from reaching this window.
    pub(crate) fn close_popups_on_blocked_press(&self) {
        let mut to_close = Vec::new();
        collect_popups_to_close(&self.window_adapter(), true, &mut to_close);
        for (window_adapter, popup_id) in to_close {
            WindowInner::from_pub(window_adapter.window()).close_popup(popup_id);
        }
    }

    /// Returns whether a modal window blocks input to this window.
    ///
    /// A window-modal window blocks its ancestors.
    /// The last application-modal window shown blocks every window except itself and its descendants.
    pub fn is_blocked_by_modal_window(&self) -> bool {
        let Some(ctx) = self.try_context() else { return false };
        let modal_windows = ctx.platform_context().modal_windows();
        let this = self.window_adapter();
        let blocked_by_window_modal = modal_windows.iter().any(|modal| {
            modal.modality == crate::items::WindowModality::WindowModal
                && modal.window_adapter.upgrade().is_some_and(|modal| self.is_parent_of(&modal))
        });
        let topmost_application_modal = modal_windows
            .iter()
            .rev()
            .find(|modal| modal.modality == crate::items::WindowModality::ApplicationModal)
            .and_then(|modal| modal.window_adapter.upgrade());
        blocked_by_window_modal
            || topmost_application_modal.is_some_and(|modal| {
                !(Rc::ptr_eq(&this, &modal) || modal.window().0.is_parent_of(&this))
            })
    }

    /// Associates this window with the specified component. Further event handling and rendering, etc. will be
    /// done with that component.
    pub fn set_component(&self, component: &ItemTreeRc) {
        self.close_all_popups();
        self.clear_overlays();
        self.focus_item_visibility_tracker.clear();
        self.focus_item_position_tracker.clear();
        self.focus_item.replace(Default::default());
        self.mouse_input_state.replace(Default::default());
        self.buttons_blocked_by_menu.set(0);
        self.touch_state.replace(Default::default());
        self.attach_component(component);
    }

    /// Like [`Self::set_component`], but keeps the focus, input, popup, and overlay state.
    /// Use it for a new window whose component may already have taken the focus.
    fn attach_component(&self, component: &ItemTreeRc) {
        self.component.replace(ItemTreeRc::downgrade(component));
        self.pinned_fields.window_properties_tracker.set_dirty(); // component changed, layout constraints for sure must be re-calculated
        let window_adapter = self.window_adapter();
        window_adapter.renderer().set_window_adapter(&window_adapter);
        let scale_factor = self.scale_factor();
        self.set_window_item_geometry(window_adapter.size().to_logical(scale_factor).to_euclid());
        let inset = window_adapter
            .internal(crate::InternalToken)
            .map(|internal| internal.safe_area_inset())
            .unwrap_or_default();
        self.set_window_item_safe_area(inset.to_logical(scale_factor));
        window_adapter.request_redraw();
        let weak = Rc::downgrade(&window_adapter);
        self.context().single_shot(Default::default(), move || {
            if let Some(window_adapter) = weak.upgrade() {
                WindowInner::from_pub(window_adapter.window()).update_window_properties();
            }
        })
    }

    /// return the component.
    /// Panics if it wasn't set.
    pub fn component(&self) -> ItemTreeRc {
        self.component.borrow().upgrade().unwrap()
    }

    /// returns the component or None if it isn't set.
    pub fn try_component(&self) -> Option<ItemTreeRc> {
        self.component.borrow().upgrade()
    }

    /// Walk the component tree, active popups, and overlays to materialize every
    /// Repeater, Conditional and ComponentContainer.  Runs change handlers
    /// and the instantiation pass in a loop because init callbacks may set
    /// properties that trigger change handlers, and change handlers may
    /// make new conditionals/repeaters dirty.
    pub fn ensure_tree_instantiated(&self) {
        // Instantiation runs first so that ListView's ensure_updated_listview
        // sees the model property before any change handler can reset it.
        for _ in 0..10 {
            let mut changed = false;
            if let Some(component) = self.try_component() {
                changed |= crate::item_tree::ensure_item_tree_instantiated(&component);
            }
            let generation = self.pinned_fields.as_ref().project_ref().sub_windows_generation;
            let initial_generation = generation.get_untracked();
            let popups: Vec<_> =
                self.sub_windows().iter().map(|p| ItemTreeRc::downgrade(&p.component)).collect();
            for popup in popups {
                // Updating a tree can close the other popups.
                let Some(component) = popup.upgrade() else { continue };
                changed |= crate::item_tree::ensure_item_tree_instantiated(&component);
                if generation.get_untracked() != initial_generation {
                    // Popups opened or closed. Retry on the next pass so repeated mutations stay bounded.
                    changed = true;
                    break;
                }
            }
            let initial_overlays_generation = self.overlays_generation.get();
            let overlay_count = self.overlays.borrow().len();
            for index in 0..overlay_count {
                {
                    // An init callback can replace the overlays while this tree is updating.
                    let overlay = self.overlays.borrow()[index].clone();
                    changed |= crate::item_tree::ensure_item_tree_instantiated(&overlay);
                }
                if self.overlays_generation.get() != initial_overlays_generation {
                    changed = true;
                    break;
                }
            }
            changed |= self
                .try_context()
                .is_some_and(|ctx| ctx.platform_context().run_change_handlers_once());
            if !changed {
                return;
            }
        }
        crate::debug_log!("Slint: long callback/instantiation chain detected");
    }

    /// The window that lists this window in its active popups when it's a native popup,
    /// or the parent passed to [`Self::show_with_options`].
    pub fn parent_window_adapter(&self) -> Option<WindowAdapterRc> {
        self.parent.borrow().clone()
    }

    /// The window whose active popups include this window's popups.
    fn popups_window_adapter(&self) -> WindowAdapterRc {
        self.is_popup()
            .then(|| self.parent_window_adapter())
            .flatten()
            .unwrap_or_else(|| self.window_adapter())
    }

    /// Returns the sub-windows, such as popups, shown from this window and from its in-window
    /// sub-windows, in z-order.
    /// It doesn't include the sub-windows of native windows, such as of a native popup.
    pub fn sub_windows(&self) -> Vec<SubWindow> {
        self.sub_window_entries().iter().filter_map(SubWindow::new).collect()
    }

    /// Returns the sub-window with the given ID.
    pub fn find_sub_window(&self, id: NonZeroU32) -> Option<SubWindow> {
        self.find_sub_window_entry(id).as_ref().and_then(SubWindow::new)
    }

    /// Like [`Self::sub_windows`], but the entries of the window tree, which keep the sub-windows.
    fn sub_window_entries(&self) -> Vec<ChildWindow> {
        /// Appends the sub-windows in `children` and the in-window sub-windows below them to
        /// `sub_windows`, in z-order.
        fn collect_sub_windows(
            children: &RefCell<Vec<ChildWindow>>,
            sub_windows: &mut Vec<ChildWindow>,
        ) {
            let children = children.borrow().clone();
            for child in children {
                if child.sub_window_id().is_some() {
                    sub_windows.push(child.clone());
                }
                if let ChildWindow::Embedded(window) = &child {
                    collect_sub_windows(&window.children, sub_windows);
                }
            }
        }

        let mut sub_windows = Vec::new();
        collect_sub_windows(&self.children, &mut sub_windows);
        // A sub-window is above every one opened before it, also in other branches of the tree.
        sub_windows.sort_by_cached_key(ChildWindow::sub_window_id);
        sub_windows
    }

    fn find_sub_window_entry(&self, id: NonZeroU32) -> Option<ChildWindow> {
        self.sub_window_entries().into_iter().find(|w| w.sub_window_id() == Some(id))
    }

    fn find_sub_window_entry_by_item_tree(&self, item_tree: &ItemTreeRc) -> Option<ChildWindow> {
        self.sub_window_entries()
            .into_iter()
            .find(|w| w.component().is_some_and(|c| ItemTreeRc::ptr_eq(&c, item_tree)))
    }

    /// Use this to make a binding re-evaluate when a sub-window opens or closes.
    /// Read it before [`Self::sub_windows()`]; only changes are meaningful, not the value.
    pub fn sub_windows_generation(&self) -> u32 {
        self.pinned_fields.as_ref().project_ref().sub_windows_generation.get()
    }

    fn bump_sub_windows_generation(&self) {
        let generation = self.pinned_fields.as_ref().project_ref().sub_windows_generation;
        generation.set(generation.get_untracked().wrapping_add(1));
    }

    /// Receive a mouse event and pass it to the items of the component to
    /// change their state.
    ///
    /// This is the runtime's entry point for pointer input.
    /// Backends don't call it directly, they dispatch [`crate::platform::InternalEvent::Mouse`]
    /// through [`crate::api::Window::dispatch_event_with_result()`],
    /// so that every event they deliver takes the same path and is observed by the window event hook.
    ///
    /// Returns `None` when there is no component to dispatch to; otherwise returns a
    /// [`MouseDispatchResult`] carrying:
    /// - `accepted`: whether an item consumed the event, and
    /// - `drag_action`: for `DragMove`/`Drop` events, the negotiated
    ///   [`DragAction`](crate::items::DragAction) (or `None` if no `DropArea` accepted).
    ///
    /// Note: when a drag is in flight, the runtime rewrites a `Released` into either a
    /// `Drop` (if a `DropArea` had previously accepted the matching `DragMove`) or an
    /// `Exit` (if not). The reported `accepted` reflects the rewritten event, so a
    /// `Released` that completes a drop on a non-accepting target reports `accepted = false`.
    pub(crate) fn process_mouse_input(&self, mut event: MouseEvent) -> Option<MouseDispatchResult> {
        crate::animations::update_animations(crate::animations::Instant::now(self.context()));

        let item_tree = self.try_component()?;
        self.ensure_tree_instantiated();

        // If the focused item became invisible (e.g. a TabWidget switched away from
        // the tab holding it), drop the focus so that input methods get torn down.
        // The key-event handler does the same, but a tab is switched with a pointer
        // tap, not a key press, so it must also happen here.
        // An item that a Flickable only scrolled out of view keeps the focus:
        // the wheel that scrolled it away is pointer input too.
        if self
            .focus_item
            .borrow()
            .upgrade()
            .is_some_and(|i| !i.is_visible_or_clipped_by_flickable())
        {
            self.take_focus_item(&FocusEvent::FocusOut(FocusReason::TabNavigation));
        }

        // handle multiple press release
        event = self.click_state.check_repeat(event, self.context());

        let window_adapter = self.window_adapter();
        let mut mouse_input_state = self.mouse_input_state.take();

        let old_cursor = core::mem::replace(
            &mut mouse_input_state.cursor,
            MouseCursorInner::BuiltIn(BuiltInMouseCursor::Default),
        );

        // drag-finished firing is deferred until after dispatch so the DropArea has had
        // a chance to fire its own `dropped` callback first; that callback returns the
        // final action, which the runtime then forwards to the source.
        let mut pending_drag_finished: Option<(
            crate::item_tree::ItemWeak,
            Option<crate::item_tree::ItemWeak>,
        )> = None;

        if let Some(DragData { event: mut drop_event, allowed }) =
            mouse_input_state.drag_data.clone()
        {
            match &event {
                MouseEvent::Released { position, button: PointerEventButton::Left, .. } => {
                    mouse_input_state.drag_data = None;
                    let source = mouse_input_state.drag_source.take();
                    if let Some(target_weak) = mouse_input_state.drop_target.take() {
                        // Seed `proposed-action` for the dropped callback with the action the
                        // target last chose during hover; the callback's return value will
                        // become the final action reported to the source.
                        let hovered = target_weak
                            .upgrade()
                            .and_then(|t| t.downcast::<crate::items::DropArea>())
                            .map(|d| d.as_pin_ref().current_action())
                            .unwrap_or(crate::items::DragAction::None);
                        drop_event.proposed_action = hovered;
                        drop_event.position = crate::lengths::logical_position_to_api(*position);
                        event = MouseEvent::Drop { event: drop_event, allowed };
                        if let Some(s) = source {
                            pending_drag_finished = Some((s, Some(target_weak)));
                        }
                    } else {
                        // No DropArea accepted the most recent DragMove. Tear the drag
                        // down via Exit instead of converting to Drop so a non-accepting
                        // DropArea under the cursor doesn't fire `dropped`, and so the
                        // underlying Release doesn't reach hit-tested items as a
                        // spurious click.
                        event = MouseEvent::Exit;
                        if let Some(s) = source {
                            pending_drag_finished = Some((s, None));
                        }
                    }
                }
                MouseEvent::Moved { position, .. } => {
                    drop_event.position = crate::lengths::logical_position_to_api(*position);
                    // Recompute the proposed action from current modifier state so the target's
                    // `can-drop` callback sees an up-to-date `event.proposed-action`.
                    drop_event.proposed_action = crate::items::compute_proposed_action(
                        self.context().modifiers().get().into(),
                        allowed,
                    );
                    // Mirror the position and proposed action into the persistent state so the
                    // renderer can place the drag-image overlay without re-deriving the cursor
                    // location, and so a subsequent synthetic Moved (e.g. fired from a modifier
                    // key press) starts from the right position.
                    if let Some(d) = mouse_input_state.drag_data.as_mut() {
                        d.event.position = drop_event.position;
                        d.event.proposed_action = drop_event.proposed_action;
                    }
                    mouse_input_state.cursor =
                        MouseCursorInner::BuiltIn(BuiltInMouseCursor::NoDrop);
                    event = MouseEvent::DragMove { event: drop_event, allowed };
                }
                MouseEvent::Exit => {
                    mouse_input_state.drag_data = None;
                    mouse_input_state.drop_target = None;
                    if let Some(s) = mouse_input_state.drag_source.take() {
                        pending_drag_finished = Some((s, None));
                    }
                }
                _ => {}
            }
        } else if let MouseEvent::DragMove { event, .. } | MouseEvent::Drop { event, .. } =
            &mut event
        {
            // An incoming native drag while our own is in flight: the same operation looping
            // back onto the source window. Restore the full source data so a same-window drop
            // sees the `user_data` the OS round-trip dropped.
            if let Some(pending) = self.native_drag.borrow().as_ref() {
                event.data = pending.request.data.clone();
            }
        }

        let pressed_event = matches!(event, MouseEvent::Pressed { .. });
        let released_event = matches!(event, MouseEvent::Released { .. });
        let had_delay = mouse_input_state.has_delayed_event();

        let click_target = if pressed_event || (released_event && had_delay) {
            self.click_state.target()
        } else {
            None
        };
        if released_event {
            mouse_input_state = crate::input::resolve_delayed_event_on_release(
                &window_adapter,
                mouse_input_state,
                &event,
                click_target.as_ref(),
            );
            if had_delay && !mouse_input_state.has_delayed_event() {
                self.click_state.press_delivered(mouse_input_state.top_item());
                // The release carries the count of the press it ends.
                event = self.click_state.check_repeat(event, self.context());
            }
        }

        let is_native_popup = self.is_popup();
        let to_check_window_adapter = self.popups_window_adapter();
        let to_check_window = WindowInner::from_pub(to_check_window_adapter.window());
        let sub_windows = to_check_window.sub_windows();
        if pressed_event {
            self.had_popup_on_press.set(!sub_windows.is_empty());
        }

        let mut popup_to_close = sub_windows.last().and_then(|popup| {
            let mouse_inside_popup = || {
                if let Some(coordinates) = popup.embedded_position() {
                    event.position().is_none_or(|pos| {
                        ItemTreeRc::borrow_pin(&popup.component)
                            .as_ref()
                            .item_geometry(0)
                            .contains(pos - coordinates.to_vector())
                    })
                } else {
                    popup.is_native_window(&window_adapter)
                        && event.position().is_none_or(|pos| {
                            ItemTreeRc::borrow_pin(&item_tree)
                                .as_ref()
                                .item_geometry(0)
                                .contains(pos)
                        })
                }
            };
            match popup.close_policy() {
                PopupClosePolicy::CloseOnClick => {
                    let mouse_inside_popup = mouse_inside_popup();
                    (mouse_inside_popup && released_event && self.had_popup_on_press.get())
                        || (!mouse_inside_popup && pressed_event)
                }
                PopupClosePolicy::CloseOnClickOutside => !mouse_inside_popup() && pressed_event,
                PopupClosePolicy::NoAutoClose => false,
            }
            .then_some(popup.id)
        });

        // A press closes popups from the top down to the topmost no-auto-close popup:
        // the popups shown inside this window that it lands outside of,
        // and the native popups opened from this window when it lands outside them.
        let mut popups_to_close = Vec::new();
        if pressed_event {
            let top_is_native = {
                let outside_in_window_popup = |p: &&SubWindow| match p.embedded_position() {
                    Some(coordinates) => event.position().is_some_and(|pos| {
                        !ItemTreeRc::borrow_pin(&p.component)
                            .as_ref()
                            .item_geometry(0)
                            .contains(pos - coordinates.to_vector())
                    }),
                    None => false,
                };
                popups_to_close.extend(
                    sub_windows
                        .iter()
                        .rev()
                        .take_while(outside_in_window_popup)
                        .take_while(|p| p.close_policy() != PopupClosePolicy::NoAutoClose)
                        .map(|p| (to_check_window_adapter.clone(), p.id)),
                );
                sub_windows.last().is_some_and(|p| p.embedded_position().is_none())
            };
            if !is_native_popup || !top_is_native {
                popup_to_close = None;
            }
            collect_popups_to_close(
                &window_adapter,
                is_native_popup || top_is_native,
                &mut popups_to_close,
            );
        }

        // The snapshot keeps the popups alive, so release it before running callbacks
        // that may close them.
        drop(sub_windows);
        let grab_result =
            crate::input::handle_mouse_grab(&event, &window_adapter, &mut mouse_input_state);
        let grab_accepted = grab_result.accepted;

        let mut dispatch_accepted = false;
        mouse_input_state = if let Some(mut event) = grab_result.event {
            // The grab handler may have fired callbacks that modified models or
            // other state, so materialize any pending repeater/conditional
            // changes before hit-testing with the returned event.
            self.ensure_tree_instantiated();
            let mut item_tree = self.component.borrow().upgrade();
            let mut offset = LogicalPoint::default();
            let mut menubar_item = None;
            let mut blocked_by_menu = false;
            for popup in to_check_window.sub_windows().iter().rev() {
                if popup.window_kind() == Some(WindowKind::ToolTip) {
                    continue;
                }
                item_tree = None;
                menubar_item = None;
                blocked_by_menu = false;
                if let Some(coordinates) = popup.embedded_position() {
                    let geom = ItemTreeRc::borrow_pin(&popup.component).as_ref().item_geometry(0);
                    let mouse_inside_popup = event
                        .position()
                        .is_none_or(|pos| geom.contains(pos - coordinates.to_vector()));
                    if mouse_inside_popup {
                        item_tree = Some(popup.component.clone());
                        offset = coordinates;
                        break;
                    }
                } else if popup.is_native_window(&window_adapter) {
                    item_tree = self.component.borrow().upgrade();
                    break;
                }

                if popup.window_kind() != Some(WindowKind::Menu) {
                    break;
                } else if popup_to_close.is_some() {
                    // clicking outside of a popup menu should close all the menus
                    popup_to_close = Some(popup.id);
                }

                menubar_item = popup.parent_item.upgrade().filter(|item| {
                    item.downcast::<crate::items::ContextMenu>()
                        .is_some_and(|menu| menu.as_pin_ref().is_menu_bar())
                });
                blocked_by_menu = menubar_item.is_none();
            }

            let blocked_buttons = self.buttons_blocked_by_menu.get();
            let bit = |button: &PointerEventButton| 1u8 << *button as u8;
            match &event {
                MouseEvent::Pressed { button, .. } if blocked_by_menu => {
                    self.buttons_blocked_by_menu.set(blocked_buttons | bit(button));
                }
                MouseEvent::Released { button, .. } if blocked_buttons & bit(button) != 0 => {
                    self.buttons_blocked_by_menu.set(blocked_buttons & !bit(button));
                    item_tree = None;
                    menubar_item = None;
                }
                _ => {}
            }

            let (root, menu_owner_path) = match menubar_item {
                None => {
                    (item_tree.map(|item_tree| ItemRc::new_root(item_tree.clone())), Vec::new())
                }
                Some(menubar_item) => {
                    let mut menu_owner_path: Vec<ItemWeak> = core::iter::successors(
                        menubar_item.parent_item(ParentItemTraversalMode::StopAtPopups),
                        |item| item.parent_item(ParentItemTraversalMode::StopAtPopups),
                    )
                    .map(|item| item.downgrade())
                    .collect();
                    let root = menu_owner_path.pop().and_then(|root| root.upgrade());
                    menu_owner_path.reverse();
                    (root, menu_owner_path)
                }
            };

            if let Some(root) = root {
                event.translate(-offset.to_vector());
                let last_top_item =
                    if pressed_event { click_target.clone() } else { mouse_input_state.top_item() };
                let crate::input::MouseInputResult { mut state, accepted } =
                    crate::input::process_mouse_input(
                        root,
                        &menu_owner_path,
                        &event,
                        &window_adapter,
                        mouse_input_state,
                        last_top_item.as_ref(),
                    );
                state.offset = offset;
                dispatch_accepted = accepted;
                state
            } else {
                // When outside, send exit event
                let mut new_input_state = MouseInputState::default();
                crate::input::send_exit_events(
                    &mouse_input_state,
                    &mut new_input_state,
                    event.position(),
                    &window_adapter,
                );
                new_input_state
            }
        } else {
            mouse_input_state
        };

        let hover_position_after_drop =
            matches!(event, MouseEvent::Drop { .. }).then(|| event.position()).flatten();
        let accepted = dispatch_accepted | grab_accepted;

        // The item that holds the press. Checked on every event while grabbed: a Flickable takes
        // over a held press on a move, and the grab stays set while its holder changes.
        if (pressed_event || mouse_input_state.is_grabbed())
            && !mouse_input_state.has_delayed_event()
        {
            self.click_state.press_delivered(mouse_input_state.top_item());
        }

        if !had_delay && mouse_input_state.has_delayed_event() {
            // A delay was just set up, preserve the old cursor
            mouse_input_state.cursor = old_cursor;
        } else if (old_cursor != mouse_input_state.cursor
            || self.mouse_cursor_handling.borrow().is_none())
            && let Some(window_adapter) = window_adapter.internal(crate::InternalToken)
        {
            let handling = window_adapter.set_mouse_cursor(mouse_input_state.cursor.clone());
            self.mouse_cursor_handling.replace(Some(handling));
        }

        let drag_action = mouse_input_state.drop_target_action();
        self.mouse_input_state.set(mouse_input_state);
        self.set_image_overlay(&self.drag_image_overlay, self.drag_image_at_pointer());
        self.set_image_overlay(&self.cursor_image_overlay, self.software_cursor_at_pointer());

        if pending_drag_finished.is_some() {
            // A drag ended in-window (including after a native start fell back), so drop the
            // stash.
            self.native_drag.borrow_mut().take();
        }
        if let Some((source_weak, target_weak)) = pending_drag_finished
            && let Some(source) = source_weak.upgrade()
            && let Some(drag_area) = source.downcast::<crate::items::DragArea>()
        {
            // The action `dropped` returned is now sitting on the target's `current_action`.
            // For a cancelled drag (no target) we just report None.
            let target = target_weak
                .and_then(|w| w.upgrade())
                .and_then(|i| i.downcast::<crate::items::DropArea>());
            let action = target
                .as_ref()
                .map(|d| d.as_pin_ref().current_action())
                .unwrap_or(crate::items::DragAction::None);
            drag_area.as_pin_ref().finish_drag(action);
            // The drag is over: reset the target's `current_action` so it matches
            // `has_drag` and the docstring ("none when no drag is hovering").
            if let Some(target) = target {
                target.as_pin_ref().current_action.set(crate::items::DragAction::None);
            }
        }

        if let Some(popup_id) = popup_to_close {
            WindowInner::from_pub(to_check_window_adapter.window()).close_popup(popup_id);
        }
        for (window_adapter, popup_id) in popups_to_close {
            WindowInner::from_pub(window_adapter.window()).close_popup(popup_id);
        }

        self.ensure_tree_instantiated();
        if let Some(position) = hover_position_after_drop {
            self.process_mouse_input(MouseEvent::Moved {
                position,
                touch_finger_id: 0,
                event_time: None,
                history: Default::default(),
            });
        }

        Some(MouseDispatchResult { drag_action, accepted })
    }

    /// Dispatch a drag and drop event.
    /// Returns the action negotiated with the accepting `DropArea`, or `None` when none accepted.
    ///
    /// Drag and drop is the one kind of input that backends don't deliver through
    /// [`crate::api::Window::dispatch_event_with_result()`]:
    /// they need the negotiated action back, which [`crate::platform::WindowEventDispatchResult`] can't express,
    /// and a drag leaving the window isn't the pointer leaving the window.
    /// [`BackendDragEvent`] keeps this entry point to drag and drop,
    /// so that nothing else bypasses the window event hook.
    pub fn process_drag_event(&self, event: BackendDragEvent) -> Option<crate::items::DragAction> {
        self.process_mouse_input(event.into()).and_then(|result| result.drag_action)
    }

    /// Remember (or clear) the in-flight native drag, so a backend can report completion or fall
    /// back, and a drop back onto this window can restore the data. Set by `offer_native_drag`.
    pub(crate) fn set_native_drag(&self, drag: Option<NativePendingDrag>) {
        *self.native_drag.borrow_mut() = drag;
    }

    /// Report that the in-flight native drag finished with `action`.
    ///
    /// Backends call this when the OS drag completes (`DragAction::None` if cancelled); the
    /// source `DragArea` clears `dragging` and fires `drag-finished`.
    pub fn report_drag_finished(&self, action: crate::items::DragAction) {
        let Some(pending) = self.native_drag.borrow_mut().take() else {
            return;
        };
        if let Some(drag_area) =
            pending.source.upgrade().and_then(|i| i.downcast::<crate::items::DragArea>())
        {
            drag_area.as_pin_ref().finish_drag(action);
        }
    }

    /// Fall back to the in-window drag for the in-flight native drag.
    ///
    /// Backends call this when a native start fails after taking the drag over; subsequent mouse
    /// moves then drive `DragMove`/`Drop` and the drag-image overlay, in-process.
    pub fn start_in_window_drag(&self) {
        let (source, seed_position) = {
            let native_drag = self.native_drag.borrow();
            let Some(drag) = native_drag.as_ref() else {
                return;
            };
            (drag.source.clone(), drag.seed_position)
        };
        let Some(drag_area) = source.upgrade().and_then(|i| i.downcast::<crate::items::DragArea>())
        else {
            return;
        };
        let mut state = self.mouse_input_state.take();
        state.arm_in_window_drag(drag_area.as_pin_ref(), source, seed_position);
        self.mouse_input_state.set(state);
        self.set_image_overlay(&self.drag_image_overlay, self.drag_image_at_pointer());
    }

    /// Receive a raw touch event from a backend and either forward it as a mouse
    /// event (single finger) or synthesize `PinchGesture`/`RotationGesture` events
    /// (two fingers), producing the same events as platform gesture recognition.
    ///
    /// `position` must be in **logical coordinates** (i.e., already divided by the
    /// scale factor). Passing physical coordinates will produce incorrect gesture
    /// geometry and hit-testing.
    ///
    /// `drag_action` is taken from the *last* sub-event (including `None`), because
    /// `drag_action` reflects the current drop-target negotiation, not a per-event
    /// verdict to aggregate. For touch sequences that never produce a `DragMove`/`Drop`
    /// (the common case), this stays `None` throughout.
    pub(crate) fn process_touch_input(
        &self,
        id: i32,
        position: LogicalPoint,
        phase: TouchPhase,
        event_time: Option<crate::animations::Instant>,
        history: TouchHistory,
    ) -> Option<MouseDispatchResult> {
        let events =
            self.touch_state.borrow_mut().process(id, position, phase, event_time, history);
        let mut aggregate: Option<MouseDispatchResult> = None;
        for event in events.into_iter() {
            if let Some(r) = self.process_mouse_input(event) {
                let agg = aggregate
                    .get_or_insert(MouseDispatchResult { drag_action: None, accepted: false });
                agg.accepted |= r.accepted;
                agg.drag_action = r.drag_action;
            }
        }
        aggregate
    }

    /// Called by the input code's internal timer to send an event that was delayed
    pub(crate) fn process_delayed_event(&self) {
        let state = crate::input::process_delayed_event(
            &self.window_adapter(),
            self.mouse_input_state.take(),
            self.click_state.target().as_ref(),
        );
        if !state.has_delayed_event() {
            self.click_state.press_delivered(state.top_item());
        }
        self.mouse_input_state.set(state);
    }

    /// Receive a key event and pass it to the items of the component to
    /// change their state.
    ///
    /// Arguments:
    /// * `event`: The key event received by the windowing system.
    pub(crate) fn process_key_input(
        &self,
        mut internal_key_event: InternalKeyEvent,
    ) -> crate::input::KeyEventResult {
        self.ensure_tree_instantiated();
        self.menu_key_position.set(None);
        // NFC-normalize the event text so that shortcut matching works consistently
        // regardless of the composed/decomposed form the backend provides
        // (e.g. é as U+00E9 vs e + U+0301).
        // Note: icu_normalizer is currently only enabled if parley is enabled
        #[cfg(feature = "shared-parley")]
        {
            let normalizer = icu_normalizer::ComposingNormalizer::new_nfc();
            let normalized = normalizer.normalize(&internal_key_event.key_event.text);
            // Only replace the event text if normalization actually changed it,
            // to avoid unnecessary allocations.
            if let alloc::borrow::Cow::Owned(normalized) = normalized {
                internal_key_event.key_event.text = normalized.into();
            }
        }

        if let Some(updated_modifier) = self.context().modifiers().get().state_update(
            internal_key_event.event_type == KeyEventType::KeyPressed,
            &internal_key_event.key_event.text,
        ) {
            // Updates the key modifiers depending on the key code and pressed state.
            self.context().modifiers().set(updated_modifier);

            // If a drag is in flight, synthesize a Moved at the last drag position so
            // the new modifier state flows into `event.proposed-action` and the target's
            // `can-drop` re-runs — letting the user change copy/move/link with Ctrl/Shift
            // without having to move the mouse first.
            let drag_pos = {
                let state = self.mouse_input_state.take();
                let pos = state.drag_data.as_ref().map(|d| d.event.position);
                self.mouse_input_state.replace(state);
                pos
            };
            if let Some(pos) = drag_pos {
                self.process_mouse_input(MouseEvent::Moved {
                    position: crate::lengths::logical_point_from_api(pos),
                    touch_finger_id: 0,
                    event_time: None,
                    history: Default::default(),
                });
            }
        }

        internal_key_event.key_event.modifiers =
            self.context().modifiers().get().modifiers_for(&internal_key_event);

        // Emulate macOS menubar behavior: The OS consumes the event before it reaches any
        // Slint widgets. Therefore we process the menubar shortcuts here first and abort event
        // propagation if a shortcut matches.
        if self.process_menubar_shortcuts(&internal_key_event) == KeyEventResult::EventAccepted {
            self.ensure_tree_instantiated();
            return crate::input::KeyEventResult::EventAccepted;
        }

        let mut item = self.focus_item.borrow().clone().upgrade();

        // A hidden item loses the focus. An item that a Flickable only scrolled out of view
        // keeps it, and the key goes to it.
        if item.as_ref().is_some_and(|i| !i.is_visible_or_clipped_by_flickable()) {
            self.take_focus_item(&FocusEvent::FocusOut(FocusReason::TabNavigation));
            item = None;
        }

        let item_list = {
            let mut tmp = Vec::new();
            let mut item = item.clone();

            while let Some(i) = item {
                tmp.push(i.clone());
                item = i.parent_item(ParentItemTraversalMode::StopAtPopups);
            }

            tmp
        };

        // Check capture_key_event (going from window to focused item):
        for i in item_list.iter().rev() {
            if i.borrow().as_ref().capture_key_event(&internal_key_event, &self.window_adapter(), i)
                == crate::input::KeyEventResult::EventAccepted
            {
                self.ensure_tree_instantiated();
                return crate::input::KeyEventResult::EventAccepted;
            }
        }

        drop(item_list);

        // Deliver key_event (to focused item, going up towards the window):
        while let Some(focus_item) = item {
            if focus_item.borrow().as_ref().key_event(
                &internal_key_event,
                &self.window_adapter(),
                &focus_item,
            ) == crate::input::KeyEventResult::EventAccepted
            {
                self.ensure_tree_instantiated();
                return crate::input::KeyEventResult::EventAccepted;
            }
            item = focus_item.parent_item(ParentItemTraversalMode::StopAtPopups);
        }

        // Make Tab/Backtab handle keyboard focus
        let extra_mod = internal_key_event.key_event.modifiers.control
            || internal_key_event.key_event.modifiers.meta
            || internal_key_event.key_event.modifiers.alt;
        if internal_key_event.key_event.text.starts_with(key_codes::Tab)
            && !internal_key_event.key_event.modifiers.shift
            && !extra_mod
            && internal_key_event.event_type == KeyEventType::KeyPressed
        {
            self.focus_next_item();
            self.ensure_tree_instantiated();
            return crate::input::KeyEventResult::EventAccepted;
        } else if (internal_key_event.key_event.text.starts_with(key_codes::Backtab)
            || (internal_key_event.key_event.text.starts_with(key_codes::Tab)
                && internal_key_event.key_event.modifiers.shift))
            && internal_key_event.event_type == KeyEventType::KeyPressed
            && !extra_mod
        {
            self.focus_previous_item();
            self.ensure_tree_instantiated();
            return crate::input::KeyEventResult::EventAccepted;
        } else if internal_key_event.event_type == KeyEventType::KeyPressed
            && internal_key_event.key_event.text.starts_with(key_codes::Escape)
        {
            // Closes top most popup on ESC key pressed when policy is not no-auto-close
            let adapter = self.popups_window_adapter();
            let window = WindowInner::from_pub(adapter.window());

            let top_popup = window.sub_windows().pop();
            let close_on_escape = top_popup.as_ref().is_some_and(|popup| {
                popup.close_policy() == PopupClosePolicy::CloseOnClick
                    || popup.close_policy() == PopupClosePolicy::CloseOnClickOutside
            });

            if close_on_escape {
                window.close_top_popup();
            } else if let Some(dialog) =
                top_popup.filter(|popup| popup.role == SubWindowRole::Dialog)
            {
                window.reject_dialog_in_window(&dialog);
            } else if !self.is_popup()
                && self.window_item().is_some_and(|w| w.as_pin_ref().rejected.has_handler())
                && self.request_close()
            {
                // Like QDialog, Esc rejects a dialog.
                let _ = self.hide();
            }
            self.ensure_tree_instantiated();
            return crate::input::KeyEventResult::EventAccepted;
        }

        self.ensure_tree_instantiated();
        crate::input::KeyEventResult::EventIgnored
    }

    fn process_menubar_shortcuts(
        &self,
        internal_key_event: &InternalKeyEvent,
    ) -> crate::input::KeyEventResult {
        let event_type = internal_key_event.event_type;
        let menubar = self.menubar.borrow().as_ref().and_then(vtable::VWeak::upgrade);

        if (event_type == KeyEventType::KeyReleased || event_type == KeyEventType::KeyPressed)
            && let Some(menubar) = menubar
        {
            let shortcuts = self.pinned_fields.as_ref().project_ref().menubar_shortcuts.get();
            let mut matches = shortcuts
                .into_iter()
                .filter(|entry| entry.shortcut.matches(&internal_key_event.key_event));
            if let Some(entry) = matches.next() {
                if internal_key_event.event_type == KeyEventType::KeyPressed {
                    VRc::borrow(&menubar).activate(&entry);
                    if matches.next().is_some() {
                        crate::debug_log!(
                            "Warning: Ambiguous menubar shortcut: {}",
                            entry.shortcut
                        );
                    }
                }
                return crate::input::KeyEventResult::EventAccepted;
            }
        }
        crate::input::KeyEventResult::EventIgnored
    }

    /// Installs a binding on the specified property that's toggled whenever the text cursor is supposed to be visible or not.
    pub fn set_cursor_blink_binding(&self, prop: &crate::Property<bool>) {
        let existing_blinker = self.cursor_blinker.borrow().clone();

        let blinker = existing_blinker.upgrade().unwrap_or_else(|| {
            let new_blinker = TextCursorBlinker::new();
            *self.cursor_blinker.borrow_mut() =
                pin_weak::rc::PinWeak::downgrade(new_blinker.clone());
            new_blinker
        });

        TextCursorBlinker::set_binding(blinker, prop, self.context(), self.cursor_flash_cycle());
    }

    /// Keeps the text cursor visible without blinking while `suspended`, as touch platforms
    /// do while a text selection handle is held.
    pub fn set_cursor_blink_suspended(&self, suspended: bool) {
        self.cursor_blink_suspended.set(suspended);
        self.restart_cursor_blink();
    }

    /// Shows the text cursor and starts its blinking over, as after an edit or a cursor move.
    pub(crate) fn restart_cursor_blink(&self) {
        if let Some(blinker) = self.cursor_blinker.borrow().upgrade() {
            blinker.show(self.context(), self.cursor_flash_cycle());
        }
    }

    fn cursor_flash_cycle(&self) -> core::time::Duration {
        if self.cursor_blink_suspended.get() {
            Default::default()
        } else {
            self.context().platform().cursor_flash_cycle()
        }
    }

    /// Sets the focus to the item pointed to by item_ptr. This will remove the focus from any
    /// currently focused item. If set_focus is false, the focus is cleared.
    pub fn set_focus_item(&self, new_focus_item: &ItemRc, set_focus: bool, reason: FocusReason) {
        if self.prevent_focus_change.get() {
            return;
        }

        let popup_wa = self.sub_windows().last().and_then(|p| p.native_adapter());
        if let Some(popup_wa) = popup_wa {
            // Set the focus item on the popup's Window instead
            popup_wa.window().0.set_focus_item(new_focus_item, set_focus, reason);
            return;
        }

        let current_focus_item = self.focus_item.borrow().clone();
        if let Some(current_focus_item_rc) = current_focus_item.upgrade() {
            if set_focus {
                if current_focus_item_rc == *new_focus_item {
                    // don't send focus out and in even to the same item if focus doesn't change
                    return;
                }
            } else if current_focus_item_rc != *new_focus_item {
                // can't clear focus unless called with currently focused item.
                return;
            }
        }

        self.change_focus(reason, |old| {
            let new = if set_focus {
                self.move_focus(new_focus_item.clone(), next_focus_item, reason)
            } else {
                None
            };
            (old, new)
        });
    }

    /// Takes the focus from the focus item, then calls `move_focus` with it.
    /// `move_focus` gives the focus to another item and returns the start and new focus items.
    /// It isn't called if a FocusOut handler has already set the focus, so the latest request wins.
    ///
    /// The input method is only disabled afterwards if the new focus item isn't a text input.
    /// A read-only text input disables it itself.
    /// Disabling and then enabling it would hide the virtual keyboard and show it again (#14968).
    fn change_focus(
        &self,
        reason: FocusReason,
        move_focus: impl FnOnce(Option<ItemRc>) -> (Option<ItemRc>, Option<ItemRc>),
    ) {
        let text_input_focused = self.pinned_fields.as_ref().project_ref().text_input_focused;
        let was_text_input_focused = text_input_focused.get_untracked();
        let outermost = !self.focus_changing.replace(true);
        let old = self.take_focus_item(&FocusEvent::FocusOut(reason));
        let focus_set_during_focus_out = self.focus_item.borrow().upgrade().is_some();
        let change = (!focus_set_during_focus_out).then(|| move_focus(old));
        if outermost {
            self.focus_changing.set(false);
            if was_text_input_focused && !text_input_focused.get_untracked() {
                self.disable_input_method();
            }
        }
        if let Some((old, new)) = change
            && let Some(window_adapter) = self.window_adapter().internal(crate::InternalToken)
        {
            window_adapter.handle_focus_change(old, new);
        }
    }

    /// The item where Tab navigation starts when nothing has the focus.
    fn focus_chain_root(&self) -> ItemRc {
        ItemRc::new(self.sub_windows().pop().map_or_else(|| self.component(), |p| p.component), 0)
    }

    pub(crate) fn disable_input_method(&self) {
        if let Some(window_adapter) = self.window_adapter().internal(crate::InternalToken) {
            window_adapter.input_method_request(InputMethodRequest::Disable);
        }
    }

    /// Take the focus_item out of this Window
    ///
    /// This sends the event which must be either FocusOut or WindowLostFocus for popups
    fn take_focus_item(&self, event: &FocusEvent) -> Option<ItemRc> {
        self.focus_item_visibility_tracker.clear();
        self.focus_item_position_tracker.clear();
        let focus_item = self.focus_item.take();
        assert!(matches!(event, FocusEvent::FocusOut(_)));

        if let Some(focus_item_rc) = focus_item.upgrade() {
            focus_item_rc.borrow().as_ref().focus_event(
                event,
                &self.window_adapter(),
                &focus_item_rc,
            );
            Some(focus_item_rc)
        } else {
            None
        }
    }

    /// Publish the new focus_item to this Window and return the FocusEventResult
    ///
    /// This sends a FocusIn event!
    fn publish_focus_item(
        &self,
        item: &Option<ItemRc>,
        reason: FocusReason,
    ) -> crate::input::FocusEventResult {
        match item {
            Some(item) => {
                *self.focus_item.borrow_mut() = item.downgrade();
                let result = item.borrow().as_ref().focus_event(
                    &FocusEvent::FocusIn(reason),
                    &self.window_adapter(),
                    item,
                );
                // Reveal offscreen item when it gains focus
                if result == crate::input::FocusEventResult::FocusAccepted {
                    self.track_focus_item(item);
                    item.try_scroll_into_visible(crate::items::ScrollBehavior::Smooth);
                }

                result
            }
            None => {
                self.focus_item_visibility_tracker.clear();
                self.focus_item_position_tracker.clear();
                *self.focus_item.borrow_mut() = Default::default();
                crate::input::FocusEventResult::FocusAccepted // We were removing the focus, treat that as OK
            }
        }
    }

    fn track_focus_item(&self, item: &ItemRc) {
        // Track visibility
        let visibility_clips = item.visibility_clips();
        self.focus_item_visibility_tracker.init(
            self.context().change_handler_queue(),
            (item.downgrade(), self.window_adapter_weak.clone(), visibility_clips),
            |(_, _, visibility_clips)| {
                visibility_clips
                    .iter()
                    .all(|clip| clip.upgrade().is_some_and(|clip| !clip.as_pin_ref().clip()))
            },
            |(item, window_adapter, _), visible| {
                if *visible {
                    return;
                }
                let Some(item) = item.upgrade() else { return };
                let Some(window_adapter) = window_adapter.upgrade() else { return };
                WindowInner::from_pub(window_adapter.window()).set_focus_item(
                    &item,
                    false,
                    FocusReason::Programmatic,
                );
            },
        );
    }

    /// Calls `on_moved` whenever the position of the focused `item` in the native window changes.
    /// The tracking is reset when the item loses focus.
    ///
    /// This is called by the item itself (e.g. TextInput) rather than from `track_focus_item`,
    /// so that the window doesn't reference the item's code and pull it into the binary of
    /// applications that don't use that item.
    pub(crate) fn track_focus_item_position(
        &self,
        item: &ItemRc,
        on_moved: fn(&ItemRc, &Rc<dyn WindowAdapter>),
    ) {
        self.focus_item_position_tracker.init(
            self.context().change_handler_queue(),
            (item.downgrade(), self.window_adapter_weak.clone(), on_moved),
            |(item, _, _)| {
                let Some(item) = item.upgrade() else { return Default::default() };
                Some(item.map_to_native_window(item.geometry().origin))
            },
            |(item, window_adapter, on_moved), _| {
                let (Some(item), Some(window_adapter)) = (item.upgrade(), window_adapter.upgrade())
                else {
                    return;
                };
                on_moved(&item, &window_adapter);
            },
        );
    }

    fn move_focus(
        &self,
        start_item: ItemRc,
        forward: impl Fn(ItemRc) -> ItemRc,
        mut reason: FocusReason,
    ) -> Option<ItemRc> {
        let mut current_item = start_item.clone();
        // The walk normally comes back to `start_item`, but ends in a cycle that misses it
        // when the tree changed under it, e.g. when the focus was on a removed item.
        // Comparing against a checkpoint (Brent's cycle detection) still terminates then.
        let mut checkpoint = start_item.clone();
        let mut steps = 0usize;
        let mut next_checkpoint = 1usize;

        loop {
            let can_receive_focus = match reason {
                FocusReason::Programmatic => true,
                FocusReason::TabNavigation => current_item.is_visible_or_clipped_by_flickable(),
                _ => current_item.is_visible(),
            };
            if can_receive_focus
                && self.publish_focus_item(&Some(current_item.clone()), reason)
                    == crate::input::FocusEventResult::FocusAccepted
            {
                return Some(current_item); // Item was just published.
            }
            current_item = forward(current_item);

            if current_item == start_item || current_item == checkpoint {
                return None; // Nothing to do: We took the focus_item already
            }
            steps += 1;
            if steps == next_checkpoint {
                checkpoint = current_item.clone();
                steps = 0;
                next_checkpoint *= 2;
            }
            if reason == FocusReason::Programmatic {
                reason = FocusReason::TabNavigation;
            }
        }
    }

    /// Move keyboard focus to the next item
    pub fn focus_next_item(&self) {
        self.change_focus(FocusReason::TabNavigation, |old| {
            let start_item = old.map(next_focus_item).unwrap_or_else(|| self.focus_chain_root());
            let end_item =
                self.move_focus(start_item.clone(), next_focus_item, FocusReason::TabNavigation);
            (Some(start_item), end_item)
        });
    }

    /// Move keyboard focus to the previous item.
    pub fn focus_previous_item(&self) {
        self.change_focus(FocusReason::TabNavigation, |old| {
            let start_item = previous_focus_item(old.unwrap_or_else(|| self.focus_chain_root()));
            let end_item = self.move_focus(
                start_item.clone(),
                previous_focus_item,
                FocusReason::TabNavigation,
            );
            (Some(start_item), end_item)
        });
    }

    /// Marks the window to be the active window. This typically coincides with the keyboard
    /// focus. One exception though is when a popup is shown, in which case the window may
    /// remain active but temporarily loose focus to the popup.
    ///
    /// This results in WindowFocusReceived and WindowFocusLost events.
    pub fn set_active(&self, have_focus: bool) {
        self.pinned_fields.as_ref().project_ref().active.set(have_focus);

        let event = if have_focus {
            FocusEvent::FocusIn(FocusReason::WindowActivation)
        } else {
            FocusEvent::FocusOut(FocusReason::WindowActivation)
        };

        let focus_item = self.focus_item.borrow().upgrade();
        if let Some(focus_item) = focus_item {
            focus_item.borrow().as_ref().focus_event(&event, &self.window_adapter(), &focus_item);
        }

        // If we lost focus due to for example a global shortcut, then when we regain focus
        // should not assume that the modifiers are in the same state.
        if !have_focus {
            self.context().modifiers().take();
        }
    }

    /// Releases the keyboard modifiers that the platform reports as not held.
    /// Call it when the platform reports the modifier state.
    pub fn release_modifiers_not_held(&self, held: KeyboardModifiers) {
        let modifiers = self.context().modifiers();
        modifiers.set(modifiers.get().release_not_held(held));
    }

    /// Returns true of the window is the active window. That typically implies having the
    /// keyboard focus, except when a popup is shown and temporarily takes the focus.
    pub fn active(&self) -> bool {
        self.pinned_fields.as_ref().project_ref().active.get()
    }

    /// If the component's root item is a Window element, then this function synchronizes its properties, such as the title
    /// for example, with the properties known to the windowing system.
    pub fn update_window_properties(&self) {
        let window_adapter = self.window_adapter();

        // No `if !dirty { return; }` check here because the backend window may be newly mapped and not up-to-date, so force
        // an evaluation.
        self.pinned_fields
            .as_ref()
            .project_ref()
            .window_properties_tracker
            .evaluate_as_dependency_root(|| {
                window_adapter.update_window_properties(WindowProperties(self));
            });
    }

    /// Re-evaluates the position tracker for the sub-window with the given ID, re-subscribing to
    /// its property dependencies so subsequent changes continue to trigger notifications.
    fn update_sub_window_properties(&self, id: NonZeroU32) {
        let Some(window) = self.find_sub_window_entry(id) else { return };
        let (Some(role), Some(component)) = (window.role(), window.component()) else { return };
        let Some(sub_window) = role.sub_window() else { return };
        // Where the sub-window asks to be, in the window. Read within the tracker, so a parent
        // that moves (its layout, or its ancestors' layouts, changed) places it again too.
        let anchor = || {
            if let Some(parent) = sub_window.parent_item.clone().upgrade() {
                parent.map_to_native_window(
                    parent.geometry().origin
                        + (sub_window.position_access)().to_euclid().to_vector(),
                )
            } else {
                LogicalPoint::zero()
            }
        };
        match &window {
            ChildWindow::Embedded(window) => {
                let old_location = window.position.get();
                let (old_popup_region, new_popup_region) =
                    sub_window.properties_tracker.as_ref().evaluate_as_dependency_root(|| {
                        let offset = anchor();
                        let component = ItemTreeRc::borrow_pin(&component);
                        let root_item = component.as_ref().get_item_ref(0);
                        let window_item =
                            ItemRef::downcast_pin::<crate::items::WindowItem>(root_item)
                                .expect("Popup component is a Window item");
                        // Access the properties to set them as dependencies
                        let old_popup_region = LogicalRect::new(
                            old_location,
                            crate::lengths::LogicalSize::new(
                                window_item.width().0,
                                window_item.height().0,
                            ),
                        );

                        let width = {
                            let layout_info_h = component
                                .as_ref()
                                .layout_info(crate::layout::Orientation::Horizontal);
                            let w = layout_info_h
                                .preferred
                                .max(layout_info_h.min)
                                .min(layout_info_h.max);
                            window_item.width.set(LogicalLength::new(w));
                            w
                        };

                        let height = {
                            let layout_info_v = component
                                .as_ref()
                                .layout_info(crate::layout::Orientation::Vertical);
                            let h = layout_info_v
                                .preferred
                                .max(layout_info_v.min)
                                .min(layout_info_v.max);
                            window_item.height.set(LogicalLength::new(h));
                            h
                        };

                        let clip_region = Some(LogicalRect::new(
                            LogicalPoint::new(0.0 as crate::Coord, 0.0 as crate::Coord),
                            self.window_adapter()
                                .size()
                                .to_logical(self.scale_factor())
                                .to_euclid(),
                        ));

                        let new_region_clipped = popup::place_popup(
                            popup::Placement::Fixed(LogicalRect::new(
                                offset,
                                crate::lengths::LogicalSize::new(width, height),
                            )),
                            &clip_region,
                        );

                        (old_popup_region, new_region_clipped)
                    });
                window.position.set(new_popup_region.origin);

                self.window_adapter().request_redraw();

                if let Some(adapter) = self.window_adapter_weak.upgrade() {
                    if !old_popup_region.is_empty() {
                        adapter.renderer().mark_dirty_region(old_popup_region.into());
                    }

                    if !new_popup_region.is_empty() {
                        adapter.renderer().mark_dirty_region(new_popup_region.into());
                    }
                    adapter.request_redraw();
                }
            }
            ChildWindow::Native(adapter) => {
                // The size is already tracked in the windowadapter
                let mut new_position: Option<LogicalPosition> = None;
                sub_window.properties_tracker.as_ref().evaluate_as_dependency_root(|| {
                    new_position = Some(LogicalPosition::from_euclid(anchor()));
                });
                if let (Some(pos), Some(adapter)) = (new_position, adapter.upgrade()) {
                    adapter.window().set_position(pos);
                }
            }
        }
    }

    /// Calls the render_components to render the main component and any sub-window components, tracked by a
    /// property dependency tracker.
    ///
    /// The closure also receives a `post_render` callback. The renderer must invoke it
    /// once with its `ItemRenderer` after walking the components but before flushing,
    /// so the runtime can draw overlays that sit on top of the scene without being part
    /// of any item tree.
    ///
    /// Returns None if no component is set yet.
    pub fn draw_contents<T>(
        &self,
        render_components: impl FnOnce(
            &[(ItemTreeWeak, LogicalPoint)],
            &dyn Fn(&mut dyn crate::item_rendering::ItemRenderer),
        ) -> T,
    ) -> Option<T> {
        crate::properties::evaluate_no_tracking(|| self.ensure_tree_instantiated());
        #[cfg(feature = "shared-parley")]
        if let Some(cache) = self.window_adapter().renderer().text_layout_cache() {
            cache.begin_frame();
        }
        #[cfg(feature = "shared-parley")]
        if let Some(ctx) = self.try_context() {
            ctx.font_context().borrow_mut().begin_frame();
        }
        let component_weak = ItemTreeRc::downgrade(&self.try_component()?);
        let post_render = |renderer: &mut dyn crate::item_rendering::ItemRenderer| {
            Self::render_image_overlay(&self.drag_image_overlay, renderer);
            Self::render_image_overlay(&self.cursor_image_overlay, renderer);
        };
        let render = || {
            let has_child_popup =
                self.children.borrow().iter().any(|c| matches!(c, ChildWindow::Embedded(_)));
            let has_overlay = !self.overlays.borrow().is_empty();
            if !has_child_popup && !has_overlay {
                render_components(&[(component_weak, LogicalPoint::default())], &post_render)
            } else {
                let sub_windows = self.sub_windows();
                let overlays = self.overlays.borrow();
                let mut item_trees = Vec::with_capacity(sub_windows.len() + overlays.len() + 1);
                item_trees.push((component_weak, LogicalPoint::default()));
                for popup in sub_windows.iter() {
                    // A popup drawn inside this window is drawn at its position in the window.
                    if let Some(location) = popup.embedded_position() {
                        item_trees.push((ItemTreeRc::downgrade(&popup.component), location));
                    }
                }
                for overlay in overlays.iter() {
                    item_trees.push((ItemTreeRc::downgrade(overlay), LogicalPoint::zero()));
                }
                drop(overlays);
                render_components(&item_trees, &post_render)
            }
        };
        let (result, has_active_animations) =
            crate::animations::CURRENT_ANIMATION_DRIVER.with(|driver| {
                driver.track_active_animations(|| {
                    self.pinned_fields
                        .as_ref()
                        .project_ref()
                        .redraw_tracker
                        .evaluate_as_dependency_root(render)
                })
            });
        self.has_active_animations.set(has_active_animations);
        Some(result)
    }

    pub(crate) fn has_active_animations(&self) -> bool {
        self.has_active_animations.get()
            || crate::animations::CURRENT_ANIMATION_DRIVER
                .with(|driver| driver.has_active_animations())
    }

    /// Replaces an image overlay with how the next frame should draw it.
    ///
    /// The partial renderers don't track image overlays since they're outside any item tree:
    /// when the overlay changes, mark both where it was and where it goes as dirty, and request
    /// a frame.
    fn set_image_overlay(
        &self,
        overlay: &RefCell<Option<ImageOverlay>>,
        new: Option<ImageOverlay>,
    ) {
        if *overlay.borrow() == new {
            return;
        }
        let new_rect = new.as_ref().map(|new| new.rect);
        let old_rect = overlay.replace(new).map(|old| old.rect);
        let window_adapter = self.window_adapter();
        for rect in old_rect.into_iter().chain(new_rect) {
            window_adapter.renderer().mark_dirty_region(rect.into());
        }
        window_adapter.request_redraw();
    }

    fn render_image_overlay(
        overlay: &RefCell<Option<ImageOverlay>>,
        item_renderer: &mut dyn crate::item_rendering::ItemRenderer,
    ) {
        let Some(overlay) = overlay.borrow().clone() else { return };
        item_renderer.save_state();
        item_renderer.translate(overlay.rect.origin.to_vector());
        item_renderer.draw_image_direct(overlay.image);
        item_renderer.restore_state();
    }

    /// The source `DragArea`'s `drag-image` under the pointer, while a drag is in flight and
    /// the source has an image.
    fn drag_image_at_pointer(&self) -> Option<ImageOverlay> {
        let state = self.mouse_input_state.take();
        let position = state.drag_data.as_ref().map(|d| d.event.position);
        let source = state.drag_source.as_ref().and_then(|w| w.upgrade());
        self.mouse_input_state.set(state);

        let drag_area = source?.downcast::<crate::items::DragArea>()?;
        let drag_area = drag_area.as_pin_ref();
        let image = drag_area.drag_image();
        if image.size().is_empty() {
            return None;
        }
        let offset = LogicalVector::new(
            drag_area.drag_image_offset_x() as Coord,
            drag_area.drag_image_offset_y() as Coord,
        );
        Some(ImageOverlay::new(image, crate::lengths::logical_point_from_api(position?) - offset))
    }

    /// The cursor the renderer draws at the pointer position, if the window adapter asked for
    /// it and the pointer is in the window.
    fn software_cursor_at_pointer(&self) -> Option<ImageOverlay> {
        let position = self.software_cursor_position.get()?;
        let Some(MouseCursorHandling::Render { image, hotspot_x, hotspot_y }) =
            self.mouse_cursor_handling.borrow().clone()
        else {
            return None;
        };
        let size = image.size();
        let hotspot = LogicalVector::new(
            hotspot_x.clamp(0, size.width.saturating_sub(1) as i32) as Coord,
            hotspot_y.clamp(0, size.height.saturating_sub(1) as i32) as Coord,
        );
        Some(ImageOverlay::new(image, position - hotspot))
    }

    /// Records where the pointer is, for the mouse cursor that follows it.
    pub(crate) fn set_pointer_position(&self, position: Option<LogicalPoint>) {
        self.software_cursor_position.set(position);
        if let Some(window_adapter) = self.window_adapter().internal(crate::InternalToken) {
            window_adapter.pointer_position_changed(position.map(LogicalPosition::from_euclid));
        }
    }

    /// Asks the window adapter again how to show the current mouse cursor,
    /// for when its answer to [`WindowAdapterInternal::set_mouse_cursor`] changed.
    /// Does nothing before the window first asked.
    pub fn update_mouse_cursor(&self) {
        if self.mouse_cursor_handling.borrow().is_none() {
            return;
        }
        let mouse_input_state = self.mouse_input_state.take();
        let cursor = mouse_input_state.cursor.clone();
        self.mouse_input_state.set(mouse_input_state);
        let window_adapter = self.window_adapter();
        let Some(internal) = window_adapter.internal(crate::InternalToken) else { return };
        let handling = internal.set_mouse_cursor(cursor);
        self.mouse_cursor_handling.replace(Some(handling));
        self.set_image_overlay(&self.cursor_image_overlay, self.software_cursor_at_pointer());
    }

    /// Shows the window with `options`, see [`crate::api::Window::show_with_options`].
    pub fn show_with_options(
        &self,
        options: crate::api::WindowOptions,
    ) -> Result<(), PlatformError> {
        let parent = options.parent();
        let modality = options.modality();
        // Platforms decide the parent and the modality when the window is mapped.
        if (parent.is_some() || modality.is_some()) && self.is_visible() {
            return Err(PlatformError::Unsupported);
        }
        let adapter = self.window_adapter();
        // Fall back to set_visible() within the same show_with() call, so that the window keeps
        // its keep-alive and the event loop doesn't quit in between.
        self.show_with(|| {
            match adapter.internal(crate::InternalToken).map(|i| i.show_with_options(&options)) {
                None | Some(Err(PlatformError::Unsupported)) => adapter.set_visible(true),
                Some(result) => result,
            }
        })?;
        if let Some(parent) = parent {
            self.set_parent(Some(&parent));
            WindowInner::from_pub(parent.window())
                .children
                .borrow_mut()
                .push(ChildWindow::Native(self.window_adapter_weak.clone()));
        }
        if let Some(modality) = modality {
            let platform_context = self.context().platform_context();
            platform_context.push_modal_window(ModalWindow {
                modality,
                window_adapter: Rc::downgrade(&adapter),
            });
            if let Some(pointer_window) = platform_context.pointer_window()
                && pointer_window.window().0.is_blocked_by_modal_window()
            {
                pointer_window.window().dispatch_event(crate::platform::WindowEvent::PointerExited);
            }
        }
        Ok(())
    }

    /// Registers the window with the windowing system, in order to render the component's items and react
    /// to input events once the event loop spins.
    pub fn show(&self) -> Result<(), PlatformError> {
        self.show_with(|| self.window_adapter().set_visible(true))
    }

    fn show_with(
        &self,
        make_visible: impl FnOnce() -> Result<(), PlatformError>,
    ) -> Result<(), PlatformError> {
        let was_visible = self.is_visible();
        if let Some(component) = self.try_component() {
            let previous = self.strong_component_ref.take();
            let keepalive = match previous {
                Some((_, Some(keepalive))) => keepalive,
                _ => self.context().keep_alive(),
            };
            self.strong_component_ref.replace(Some((component, Some(keepalive))));
        }

        self.ensure_tree_instantiated();
        self.update_window_properties();
        if let Err(err) = make_visible() {
            if !was_visible {
                self.strong_component_ref.take();
            }
            return Err(err);
        }
        // Make sure that the window's inner size is in sync with the root window item's
        // width/height.
        let size = self.window_adapter().size();
        let scale_factor = self.scale_factor();
        self.set_window_item_geometry(size.to_logical(scale_factor).to_euclid());
        let inset = self
            .window_adapter()
            .internal(crate::InternalToken)
            .map(|internal| internal.safe_area_inset())
            .unwrap_or_default();
        self.set_window_item_safe_area(inset.to_logical(scale_factor));
        self.window_adapter().renderer().resize(size).unwrap();
        if let Some(hook) =
            self.context().platform_context().window_shown_hook.borrow_mut().as_mut()
        {
            hook(&self.window_adapter());
        }
        Ok(())
    }

    /// De-registers the window with the windowing system.
    pub fn hide(&self) -> Result<(), PlatformError> {
        if self.close_as_popup() {
            return Ok(());
        }
        let was_hiding = self.hiding.replace(true);
        self.hide_child_windows();
        self.close_all_popups();
        self.hiding.set(was_hiding);
        let result = self.window_adapter().set_visible(false);
        if let Some(ctx) = self.try_context() {
            ctx.platform_context().remove_modal_window(&self.window_adapter());
        }
        self.strong_component_ref.take();
        self.set_parent(None);
        result
    }

    /// Hides the windows shown with this window as their parent, except popups.
    fn hide_child_windows(&self) {
        for child in self.children() {
            let child = WindowInner::from_pub(child.window());
            if !child.is_popup() {
                let _ = child.hide();
            }
        }
    }

    /// Return whether the platform supports native menu bars
    pub fn supports_native_menu_bar(&self) -> bool {
        self.window_adapter()
            .internal(crate::InternalToken)
            .is_some_and(|x| x.supports_native_menu_bar())
    }

    /// Setup the native menu bar
    pub fn setup_menubar(&self, menubar: vtable::VRc<MenuVTable>) {
        if let Some(x) = self.window_adapter().internal(crate::InternalToken) {
            x.setup_menubar(menubar);
        }
    }

    /// Setup the shortcuts for the menubar
    /// Note: We still register the same shortcuts if the native menubar is active.
    /// Generally, the native menubar should capture the shortcuts first,
    /// but in case it doesn't, the window can still match them manually.
    pub fn setup_menubar_shortcuts(&self, menubar: VRc<MenuVTable>) {
        *self.menubar.borrow_mut() = Some(VRc::downgrade(&menubar));
        let weak = VRc::downgrade(&menubar);
        self.pinned_fields.menubar_shortcuts.set_binding(move || {
            fn flatten_menu(
                root: vtable::VRef<'_, MenuVTable>,
                parent: Option<&MenuEntry>,
            ) -> SharedVector<MenuEntry> {
                let mut menu_entries = Default::default();
                root.sub_menu(parent, &mut menu_entries);

                let mut result = menu_entries.clone();

                for entry in menu_entries {
                    result.extend(flatten_menu(root, Some(&entry)));
                }
                result
            }

            let Some(menubar) = weak.upgrade() else {
                return SharedVector::default();
            };
            flatten_menu(VRc::borrow(&menubar), None)
                .into_iter()
                .filter(|entry| {
                    entry.enabled
                        && entry.shortcut != Keys::default()
                        && !entry.role.is_application_menu_role()
                })
                .collect()
        });
    }
    /// Create a new popup window adapter
    /// This window adapter can be used on a popup component and shown with show_popup()
    pub fn create_child_window_adapter(&self, kind: WindowKind) -> Option<Rc<dyn WindowAdapter>> {
        let adapter = self
            .window_adapter()
            .internal(crate::InternalToken)
            .and_then(|s| s.create_child_window_adapter(kind))?;
        let child = WindowInner::from_pub(adapter.window());
        if let Some(ctx) = self.try_context() {
            child.set_context(ctx.clone());
        }
        child.set_parent(Some(&self.window_adapter()));
        Some(adapter)
    }

    /// Makes `parent` the parent window of this window, replacing the previous one,
    /// and removes this window from the window tree of the previous one.
    /// The parent window exists at least as long as this window.
    pub(crate) fn set_parent(&self, parent: Option<&WindowAdapterRc>) {
        let old = self.parent.replace(parent.cloned());
        if let Some(old) = old {
            let this = self.window_adapter();
            remove_child(&WindowInner::from_pub(old.window()).children, &|c| {
                c.is_native_window(&this)
            });
        }
    }

    /// Show a popup at the given position relative to the `parent_item` and returns its ID.
    /// The returned ID will always be non-zero.
    ///
    /// `is_open_setter` keeps the parent component's `PopupWindow::is-open` property in sync with this
    /// popup: it is invoked immediately with `true`, and again with `false` when the popup is closed
    /// through any path. Pass a no-op closure for popups (such as menus) that do not expose `is-open`.
    pub fn show_popup(
        &self,
        popup_componentrc: &ItemTreeRc,
        popup_access_position: Box<dyn Fn() -> LogicalPosition>,
        close_policy: PopupClosePolicy,
        parent_item: &ItemRc,
        window_kind: WindowKind,
        is_open_setter: Box<dyn Fn(bool)>,
    ) -> NonZeroU32 {
        if !self.hiding.get() {
            // Close active popups before creating a new one.
            // A dialog shares its parent item with the popups of its component.
            let siblings: Vec<_> = self
                .sub_windows()
                .iter()
                .filter(|p| {
                    p.parent_item == parent_item.downgrade()
                        && matches!(p.role, SubWindowRole::Popup { .. })
                })
                .map(|p| p.id)
                .collect();
            for sibling in siblings {
                self.close_popup(sibling);
            }
        }
        self.show_sub_window(
            popup_componentrc,
            parent_item,
            popup_access_position,
            window_kind != WindowKind::ToolTip,
            |sub_window| {
                WindowRole::Popup(Rc::new(PopupData {
                    sub_window,
                    close_policy,
                    window_kind,
                    is_open_setter,
                }))
            },
        )
    }

    /// Shows `popup_componentrc` as a sub-window of `parent_item`, with the role that `make_role`
    /// returns, and returns its ID.
    /// `popup_access_position` returns the position of the sub-window, relative to `parent_item`.
    /// With `take_focus`, the sub-window takes the focus, and returns it when it closes.
    fn show_sub_window(
        &self,
        popup_componentrc: &ItemTreeRc,
        parent_item: &ItemRc,
        popup_access_position: Box<dyn Fn() -> LogicalPosition>,
        take_focus: bool,
        make_role: impl FnOnce(SubWindowData) -> WindowRole,
    ) -> NonZeroU32 {
        let popup_component = ItemTreeRc::borrow_pin(popup_componentrc);
        let popup_root = popup_component.as_ref().get_item_ref(0);

        let popup_id = self.next_sub_window_id.get();
        self.next_sub_window_id.set(popup_id.checked_add(1).unwrap());
        if self.hiding.get() {
            return popup_id;
        }

        let root_of = |mut item_tree: ItemTreeRc| loop {
            if ItemRc::new_root(item_tree.clone()).downcast::<crate::items::WindowItem>().is_some()
            {
                return item_tree;
            }
            let mut r = crate::item_tree::ItemWeak::default();
            ItemTreeRc::borrow_pin(&item_tree).as_ref().parent_node(&mut r);
            match r.upgrade() {
                None => return item_tree,
                Some(x) => item_tree = x.item_tree().clone(),
            }
        };

        let parent_root_item_tree = root_of(parent_item.item_tree().clone());
        let parent_popup = self.find_sub_window_entry_by_item_tree(&parent_root_item_tree);
        // A popup opened from an in-window popup is a child of that popup in the window tree.
        let parent_window = match &parent_popup {
            Some(ChildWindow::Embedded(window)) => Some(window.clone()),
            _ => None,
        };
        let parent_window_adapter =
            parent_popup.and_then(|p| p.native_adapter()).unwrap_or_else(|| self.window_adapter());

        let popup_window_adapter = {
            let mut popup_window_adapter = None;
            ItemTreeRc::borrow_pin(popup_componentrc)
                .as_ref()
                .window_adapter(false, &mut popup_window_adapter);
            popup_window_adapter.expect("It must be there because we set the global")
        };

        let is_native = !Rc::ptr_eq(&parent_window_adapter, &popup_window_adapter);

        // A popup opened from a native popup is shown from that popup's own window.
        let shown_from_popup = self.is_popup();
        let focus_item = if take_focus {
            self.take_focus_item(&FocusEvent::FocusOut(FocusReason::PopupActivation))
                .map(|item| item.downgrade())
                .unwrap_or_default()
        } else {
            Default::default()
        };

        let role = make_role(SubWindowData::new(
            popup_id,
            self,
            parent_item,
            focus_item,
            popup_access_position,
        ));
        let sub_window = role.sub_window().expect("a sub-window role");

        // Instantiating the popup runs `init` callbacks, which may call `focus()` (#15408).
        // Focus changes need the popup's window to know its component, so set it already.
        // `attach_component` comes after the size calculation below, because it writes the
        // window's size into the root item.
        if is_native {
            let popup_window = WindowInner::from_pub(popup_window_adapter.window());
            popup_window.component.replace(ItemTreeRc::downgrade(popup_componentrc));
            popup_window.role.replace(role.clone());
        }

        // Popups live in their own ItemTree, which was invisible to any
        // earlier instantiation pass; materialize it before the layout queries below.
        crate::item_tree::ensure_item_tree_instantiated(popup_componentrc);
        let position = parent_item.map_to_native_window(
            parent_item.geometry().origin + (sub_window.position_access)().to_euclid().to_vector(),
        );

        let (mut w, mut h) = if let Some(window_item) =
            ItemRef::downcast_pin::<crate::items::WindowItem>(popup_root)
        {
            (window_item.width(), window_item.height())
        } else {
            (LogicalLength::zero(), LogicalLength::zero())
        };

        let layout_info_h =
            popup_component.as_ref().layout_info(crate::layout::Orientation::Horizontal);
        let layout_info_v =
            popup_component.as_ref().layout_info(crate::layout::Orientation::Vertical);

        if w <= LogicalLength::zero() {
            w = LogicalLength::new(layout_info_h.preferred);
        }
        if h <= LogicalLength::zero() {
            h = LogicalLength::new(layout_info_v.preferred);
        }
        w = w.max(LogicalLength::new(layout_info_h.min)).min(LogicalLength::new(layout_info_h.max));
        h = h.max(LogicalLength::new(layout_info_v.min)).min(LogicalLength::new(layout_info_v.max));

        let size = crate::lengths::LogicalSize::from_lengths(w, h);

        if let Some(window_item) = ItemRef::downcast_pin(popup_root) {
            let width_property =
                crate::items::WindowItem::FIELD_OFFSETS.width().apply_pin(window_item);
            let height_property =
                crate::items::WindowItem::FIELD_OFFSETS.height().apply_pin(window_item);
            width_property.set(size.width_length());
            height_property.set(size.height_length());
        };

        // A `focus-lost` or `init` handler run above may have closed the parent popup.
        let parent_closed = match &parent_window {
            Some(parent_window) => !self
                .sub_window_entries()
                .iter()
                .any(|w| matches!(w, ChildWindow::Embedded(w) if Rc::ptr_eq(w, parent_window))),
            None => shown_from_popup && !self.is_popup(),
        };
        if parent_closed {
            if is_native {
                let popup_window = WindowInner::from_pub(popup_window_adapter.window());
                popup_window.component.replace(Default::default());
                popup_window.role.replace(WindowRole::Window);
            }
            return popup_id;
        }

        // The popup is shown in a native window of its own if the backend created one for it.
        let window = if !is_native {
            // Tooltips may extend past the window (e.g. above/left of the anchor); do not clamp.
            let clip_region = Some(LogicalRect::new(
                LogicalPoint::new(0.0 as crate::Coord, 0.0 as crate::Coord),
                self.window_adapter().size().to_logical(self.scale_factor()).to_euclid(),
            ));
            let rect = popup::place_popup(
                popup::Placement::Fixed(LogicalRect::new(position, size)),
                &clip_region,
            );
            self.window_adapter().request_redraw();
            ChildWindow::Embedded(Rc::new(EmbeddedWindow {
                component: popup_componentrc.clone(),
                role: role.clone(),
                position: Cell::new(rect.origin),
                children: Default::default(),
            }))
        } else {
            let popup_window = popup_window_adapter.window();
            let popup_window_inner = WindowInner::from_pub(popup_window);
            popup_window_inner.attach_component(popup_componentrc);
            popup_window.set_position(LogicalPosition::from_euclid(position));
            popup_window.set_size(WindowSize::Logical(LogicalSize::from_euclid(size)));
            // Like any shown window, the popup owns itself until it's closed.
            popup_window_inner
                .strong_component_ref
                .replace(Some((popup_componentrc.clone(), None)));

            popup_window_adapter.set_visible(true).expect("unable to show popup window");
            ChildWindow::Native(Rc::downgrade(&popup_window_adapter))
        };

        // Called before the popup is stored so we do not hold a borrow on the window tree while
        // running user-provided code.
        if let Some(popup) = role.popup() {
            (popup.is_open_setter)(true);
        }

        match parent_window {
            Some(parent_window) => parent_window.children.borrow_mut().push(window),
            None => self.children.borrow_mut().push(window),
        }
        self.bump_sub_windows_generation();

        self.update_sub_window_properties(popup_id);

        popup_id
    }

    /// Attempt to show a native popup menu
    ///
    /// context_menu_item is an instance of a ContextMenu
    ///
    /// Returns false if the native platform doesn't support it
    pub fn show_native_popup_menu(
        &self,
        context_menu_item: vtable::VRc<MenuVTable>,
        position: LogicalPosition,
        parent_item: &ItemRc,
    ) -> bool {
        if let Some(x) = self.window_adapter().internal(crate::InternalToken) {
            let position = parent_item.map_to_native_window(
                parent_item.geometry().origin + position.to_euclid().to_vector(),
            );
            let position = crate::lengths::logical_position_to_api(position);
            x.show_native_popup_menu(context_menu_item, position)
        } else {
            false
        }
    }

    /// Closes `window`, a sub-window that is already removed from the window tree, and the
    /// sub-windows shown from it, innermost first.
    fn close_sub_window_entry(&self, window: ChildWindow) {
        let role = match &window {
            ChildWindow::Embedded(embedded) => {
                let children = embedded.children.take();
                for child in children.into_iter().rev() {
                    self.close_sub_window_entry(child);
                }
                // Refresh the area that was previously covered by the popup.
                let popup_region = crate::properties::evaluate_no_tracking(|| {
                    let popup_component = ItemTreeRc::borrow_pin(&embedded.component);
                    popup_component.as_ref().item_geometry(0)
                })
                .translate(embedded.position.get().to_vector());

                if !popup_region.is_empty() {
                    let window_adapter = self.window_adapter();
                    window_adapter.renderer().mark_dirty_region(popup_region.into());
                    window_adapter.request_redraw();
                }
                embedded.role.clone()
            }
            ChildWindow::Native(adapter) => {
                let Some(adapter) = adapter.upgrade() else { return };
                let popup_window = WindowInner::from_pub(adapter.window());
                popup_window.hide_child_windows();
                popup_window.close_all_popups();
                let role = popup_window.role.replace(WindowRole::Window);
                let _ = adapter.set_visible(false);
                // Released after this function returns, together with `adapter`.
                let _component = popup_window.strong_component_ref.take();
                role
            }
        };
        if let Some(focus) = role.sub_window().and_then(|w| w.focus_item_in_parent.upgrade()) {
            self.set_focus_item(&focus, true, FocusReason::PopupActivation);
        }
    }

    /// Closes the sub-window with the given ID, whatever its role.
    pub fn close_popup(&self, popup_id: NonZeroU32) {
        // Sub-menus are shown from their menu, so they're closed with it.
        let removed = remove_child(&self.children, &|c| c.sub_window_id() == Some(popup_id));
        if let Some(window) = removed {
            self.bump_sub_windows_generation();
            self.close_sub_window_entry(window);
        }
    }

    /// If this window is a sub-window of another window, whatever its role,
    /// closes it through that parent and returns true.
    ///
    /// The platform may close a popup window on its own, for example a Wayland compositor
    /// when the user starts moving the parent window.
    pub fn close_as_popup(&self) -> bool {
        let Some(popup_id) = self.role.borrow().sub_window().map(|w| w.id) else {
            return false;
        };
        let Some(parent_adapter) = self.parent_window_adapter() else {
            return false;
        };
        let parent = WindowInner::from_pub(parent_adapter.window());
        if parent.find_sub_window_entry(popup_id).is_none() {
            return false;
        }
        parent.close_popup(popup_id);
        true
    }

    /// Closes the sub-windows, such as popups, whose parent item no longer exists.
    /// Once the window's component no longer exists, also hides the windows shown with this
    /// window as their parent.
    /// Call it when an item tree that uses this window is destroyed.
    pub fn close_orphaned_children(&self) {
        let orphaned_popups = self
            .sub_windows()
            .iter()
            .filter_map(|p| p.parent_item.upgrade().is_none().then_some(p.id))
            .collect::<Vec<_>>();
        for popup_id in orphaned_popups {
            self.close_popup(popup_id);
        }
        if self.try_component().is_none() {
            self.hide_child_windows();
        }
    }

    /// Closes all sub-windows, whatever their role.
    /// Child windows without a role stay open.
    pub fn close_all_popups(&self) {
        let popups: Vec<_> = {
            let mut children = self.children.borrow_mut();
            let (popups, windows) = core::mem::take(&mut *children)
                .into_iter()
                .partition(|c| c.sub_window_id().is_some());
            *children = windows;
            popups
        };
        if !popups.is_empty() {
            self.bump_sub_windows_generation();
        }
        for popup in popups.into_iter().rev() {
            self.close_sub_window_entry(popup);
        }
    }

    /// Returns the outermost popup that can auto-close and sits above the
    /// topmost no-auto-close popup in the chain of native popups.
    fn outermost_auto_close_popup_in_chain(&self) -> Option<(WindowAdapterRc, NonZeroU32)> {
        let mut to_close = None;
        let mut window_adapter = self.window_adapter();
        loop {
            let popups = WindowInner::from_pub(window_adapter.window()).sub_windows();
            let Some(popup) = popups.last() else { break };
            if popup.close_policy() == PopupClosePolicy::NoAutoClose {
                to_close = None;
            } else if to_close.is_none() {
                to_close = Some((window_adapter.clone(), popup.id));
            }
            match popup.native_adapter() {
                Some(adapter) => window_adapter = adapter,
                None => break,
            }
        }
        to_close
    }

    /// Close the top-most popup.
    pub fn close_top_popup(&self) {
        if let Some(popup) = self.sub_windows().pop() {
            self.close_popup(popup.id);
        }
    }

    /// Shows `component`, the item tree of a `Dialog` that uses this window, centered inside
    /// this window and above its content, which it blocks input to.
    /// `parent_item` is the root item of the component that declares the dialog.
    /// Close the dialog with [`Self::close_popup`] and the returned ID.
    pub fn show_dialog_in_window(
        &self,
        component: &ItemTreeRc,
        parent_item: &ItemRc,
    ) -> NonZeroU32 {
        let window_adapter = self.window_adapter_weak.clone();
        let dialog = ItemTreeRc::downgrade(component);
        let parent = parent_item.downgrade();
        let position = Box::new(move || {
            let (Some(window_adapter), Some(dialog), Some(parent)) =
                (window_adapter.upgrade(), dialog.upgrade(), parent.upgrade())
            else {
                return LogicalPosition::default();
            };
            let window_size =
                WindowInner::from_pub(window_adapter.window()).window_item().map_or_else(
                    || {
                        window_adapter
                            .size()
                            .to_logical(window_adapter.window().scale_factor())
                            .to_euclid()
                    },
                    |window_item| {
                        let window_item = window_item.as_pin_ref();
                        crate::lengths::LogicalSize::from_lengths(
                            window_item.width(),
                            window_item.height(),
                        )
                    },
                );
            let dialog_size = preferred_size(&dialog);
            let centered = LogicalPoint::new(
                (window_size.width - dialog_size.width) / 2 as crate::Coord,
                (window_size.height - dialog_size.height) / 2 as crate::Coord,
            );
            let parent_origin = parent.map_to_native_window(parent.geometry().origin);
            LogicalPosition::from_euclid((centered - parent_origin).to_point())
        });
        self.show_sub_window(component, parent_item, position, true, |sub_window| {
            WindowRole::Dialog(Rc::new(DialogData { sub_window }))
        })
    }

    /// Returns whether `dialog`, shown from this window, is still shown.
    pub fn is_dialog_shown(&self, dialog: &ShownDialog) -> bool {
        match dialog {
            ShownDialog::Window(window_adapter) => {
                window_adapter.upgrade().is_some_and(|w| w.window().is_visible())
            }
            ShownDialog::InWindow(popup_id) => self.find_sub_window(*popup_id).is_some(),
        }
    }

    /// Hides `dialog`, shown from this window.
    pub fn hide_dialog(&self, dialog: ShownDialog) {
        match dialog {
            ShownDialog::Window(window_adapter) => {
                if let Some(window_adapter) = window_adapter.upgrade() {
                    let _ = window_adapter.window().hide();
                }
            }
            ShownDialog::InWindow(popup_id) => self.close_popup(popup_id),
        }
    }

    /// Returns the ID of the dialog shown inside this window whose item tree is `item_tree`.
    pub fn dialog_in_window(&self, item_tree: &ItemTreeRc) -> Option<NonZeroU32> {
        self.sub_windows()
            .into_iter()
            .find(|p| {
                p.role == SubWindowRole::Dialog && ItemTreeRc::ptr_eq(&p.component, item_tree)
            })
            .map(|p| p.id)
    }

    /// Calls the `rejected` callback of the in-window dialog `dialog` and closes it,
    /// if the callback has a handler.
    fn reject_dialog_in_window(&self, dialog: &SubWindow) {
        let window_item = ItemRc::new_root(dialog.component.clone());
        let Some(window_item) = window_item.downcast::<crate::items::WindowItem>() else { return };
        if window_item.as_pin_ref().rejected.has_handler() {
            window_item.as_pin_ref().rejected.call(&());
            self.close_popup(dialog.id);
        }
    }

    /// Adds an item tree that renders above the component and embedded popups.
    ///
    /// The item tree must have a `Window` root and use this window's adapter.
    /// Overlays don't participate in input, focus, popup closing, or accessibility.
    pub fn add_overlay(&self, component: &ItemTreeRc) -> Result<(), PlatformError> {
        let mut overlay_window_adapter = None;
        ItemTreeRc::borrow_pin(component)
            .as_ref()
            .window_adapter(false, &mut overlay_window_adapter);
        let Some(overlay_window_adapter) = overlay_window_adapter else {
            return Err(PlatformError::Other("The overlay has no window adapter".into()));
        };
        if !Rc::ptr_eq(&self.window_adapter(), &overlay_window_adapter) {
            return Err(PlatformError::Other(
                "The overlay must use the target window's adapter".into(),
            ));
        }

        crate::item_tree::ensure_item_tree_instantiated(component);
        let overlay_component = ItemTreeRc::borrow_pin(component);
        let overlay_root = overlay_component.as_ref().get_item_ref(0);
        let Some(window_item) = ItemRef::downcast_pin::<crate::items::WindowItem>(overlay_root)
        else {
            return Err(PlatformError::Other("The overlay root must be a Window".into()));
        };
        let size = self.window_adapter().size().to_logical(self.scale_factor()).to_euclid();
        window_item.width.set(size.width_length());
        window_item.height.set(size.height_length());

        self.overlays.borrow_mut().push(component.clone());
        self.overlays_generation.set(self.overlays_generation.get().wrapping_add(1));
        self.window_adapter().request_redraw();
        Ok(())
    }

    /// Removes all overlays.
    pub fn clear_overlays(&self) {
        let overlays = self.overlays.take();
        if overlays.is_empty() {
            return;
        }
        self.overlays_generation.set(self.overlays_generation.get().wrapping_add(1));
        drop(overlays);
        self.mark_overlay_region_dirty();
    }

    fn mark_overlay_region_dirty(&self) {
        let window_adapter = self.window_adapter();
        let size = window_adapter.size().to_logical(self.scale_factor()).to_euclid();
        if !size.is_empty() {
            window_adapter.renderer().mark_dirty_region(LogicalRect::from_size(size).into());
        }
        window_adapter.request_redraw();
    }

    /// Returns the scale factor set on the window, as provided by the windowing system.
    pub fn scale_factor(&self) -> f32 {
        self.pinned_fields.as_ref().project_ref().scale_factor.get()
    }

    /// Sets the scale factor for the window. This is set by the backend or for testing.
    pub(crate) fn set_scale_factor(&self, factor: f32) {
        if !self.pinned_fields.scale_factor.is_constant() {
            self.pinned_fields.scale_factor.set(factor)
        }
    }

    /// Sets the scale factor for the window.
    /// From that point on, the scale factor is constant and cannot be changed anymore.
    pub fn set_const_scale_factor(&self, factor: f32) {
        if !self.pinned_fields.scale_factor.is_constant() {
            self.pinned_fields.scale_factor.set(factor);
            self.pinned_fields.scale_factor.set_constant();
        }
    }

    /// Reads the global property `TextInputInterface.text-input-focused`
    pub fn text_input_focused(&self) -> bool {
        self.pinned_fields.as_ref().project_ref().text_input_focused.get()
    }

    /// Sets the global property `TextInputInterface.text-input-focused`
    pub fn set_text_input_focused(&self, value: bool) {
        if !value && !self.focus_changing.get() {
            self.disable_input_method();
        }
        self.pinned_fields.text_input_focused.set(value)
    }

    /// Returns true if the window is visible
    pub fn is_visible(&self) -> bool {
        self.strong_component_ref.borrow().is_some()
    }

    /// Returns the window item that is the first item in the component. When Some()
    /// is returned, it's guaranteed to be safe to downcast to `WindowItem`.
    pub fn window_item_rc(&self) -> Option<ItemRc> {
        self.try_component().and_then(|component_rc| {
            let item_rc = ItemRc::new_root(component_rc);
            if item_rc.downcast::<crate::items::WindowItem>().is_some() {
                Some(item_rc)
            } else {
                None
            }
        })
    }

    /// Returns the window item that is the first item in the component.
    pub fn window_item(&self) -> Option<VRcMapped<ItemTreeVTable, crate::items::WindowItem>> {
        self.try_component().and_then(|component_rc| {
            ItemRc::new_root(component_rc).downcast::<crate::items::WindowItem>()
        })
    }

    /// Sets the size of the window item. This method is typically called in response to receiving a
    /// window resize event from the windowing system.
    pub(crate) fn set_window_item_geometry(&self, size: crate::lengths::LogicalSize) {
        if let Some(component_rc) = self.try_component() {
            Self::set_item_tree_window_geometry(&component_rc, size);
        }
        for overlay in self.overlays.borrow().iter() {
            Self::set_item_tree_window_geometry(overlay, size);
        }
    }

    fn set_item_tree_window_geometry(component: &ItemTreeRc, size: crate::lengths::LogicalSize) {
        let component = ItemTreeRc::borrow_pin(component);
        let root_item = component.as_ref().get_item_ref(0);
        if let Some(window_item) = ItemRef::downcast_pin::<crate::items::WindowItem>(root_item) {
            window_item.width.set(size.width_length());
            window_item.height.set(size.height_length());
        }
    }

    /// The safe area of the window has changed.
    pub fn set_window_item_safe_area(&self, inset: crate::lengths::LogicalEdges) {
        if let Some(component_rc) = self.try_component() {
            let component = ItemTreeRc::borrow_pin(&component_rc);
            let root_item = component.as_ref().get_item_ref(0);
            if let Some(window_item) = ItemRef::downcast_pin::<crate::items::WindowItem>(root_item)
            {
                window_item.safe_area_insets.set(inset.into());
            }
        }
    }

    pub(crate) fn set_window_item_virtual_keyboard(
        &self,
        origin: crate::api::LogicalPosition,
        size: crate::api::LogicalSize,
    ) {
        let Some(component_rc) = self.try_component() else {
            return;
        };
        let component = ItemTreeRc::borrow_pin(&component_rc);
        let root_item = component.as_ref().get_item_ref(0);
        let Some(window_item) = ItemRef::downcast_pin::<crate::items::WindowItem>(root_item) else {
            return;
        };
        window_item.virtual_keyboard_position.set(origin);
        window_item.virtual_keyboard_size.set(size);
        if let Some(focus_item) = self.focus_item.borrow().upgrade() {
            focus_item.try_scroll_into_visible(crate::items::ScrollBehavior::Smooth);
        }
    }

    // Get geometry of the virtual keyboard if available
    pub(crate) fn window_item_virtual_keyboard(
        &self,
    ) -> Option<(crate::api::LogicalPosition, crate::api::LogicalSize)> {
        let component_rc = self.try_component()?;
        let component = ItemTreeRc::borrow_pin(&component_rc);
        let root_item = component.as_ref().get_item_ref(0);
        let window_item = ItemRef::downcast_pin::<crate::items::WindowItem>(root_item)?;
        let keyboard_size = window_item.virtual_keyboard_size();
        if keyboard_size.width == 0. || keyboard_size.height == 0. {
            None
        } else {
            Some((window_item.virtual_keyboard_position(), keyboard_size))
        }
    }

    /// Sets the close_requested callback. The callback will be run when the user tries to close a window.
    pub fn on_close_requested(&self, mut callback: impl FnMut() -> CloseRequestResponse + 'static) {
        self.close_requested.set_handler(move |()| callback());
    }

    /// Runs the close_requested callback.
    /// If the callback returns KeepWindowShown, this function returns false. That should prevent the Window from closing.
    /// Otherwise it returns true, which allows the Window to hide.
    pub fn request_close(&self) -> bool {
        // Like QDialog::closeEvent(), closing a shown dialog rejects it.
        if self.is_visible()
            && !self.rejecting.get()
            && let Some(window_item) = self.window_item()
        {
            self.rejecting.set(true);
            window_item.as_pin_ref().rejected.call(&());
            self.rejecting.set(false);
        }
        match self.close_requested.call(&()) {
            CloseRequestResponse::HideWindow => true,
            CloseRequestResponse::KeepWindowShown => false,
        }
    }

    /// Returns whether the window's root element is a `Dialog`.
    pub fn is_dialog(&self) -> bool {
        self.window_item().is_some_and(|window_item| window_item.as_pin_ref().is_dialog())
    }

    /// Returns if the window is currently in fullscreen mode
    pub fn is_fullscreen(&self) -> bool {
        if let Some(window_item) = self.window_item() {
            window_item.as_pin_ref().full_screen()
        } else {
            false
        }
    }

    /// Set or unset the window to display fullscreen.
    pub fn set_fullscreen(&self, enabled: bool) {
        if let Some(window_item) = self.window_item() {
            window_item.as_pin_ref().full_screen.set(enabled);
            self.update_window_properties()
        }
    }

    /// Returns if the window is currently maximized
    pub fn is_maximized(&self) -> bool {
        self.window_item().is_some_and(|window_item| window_item.as_pin_ref().maximized())
    }

    /// Set the window as maximized or unmaximized
    pub fn set_maximized(&self, maximized: bool) {
        if let Some(window_item) = self.window_item() {
            window_item.as_pin_ref().maximized.set(maximized);
            self.update_window_properties()
        }
    }

    /// Returns if the window is currently minimized
    pub fn is_minimized(&self) -> bool {
        self.window_item().is_some_and(|window_item| window_item.as_pin_ref().minimized())
    }

    /// Set the window as minimized or unminimized
    pub fn set_minimized(&self, minimized: bool) {
        if let Some(window_item) = self.window_item() {
            window_item.as_pin_ref().minimized.set(minimized);
            self.update_window_properties()
        }
    }

    /// Returns the (context global) xdg app id for use with wayland and x11.
    pub fn xdg_app_id(&self) -> Option<SharedString> {
        self.context().xdg_app_id()
    }

    /// Returns the upgraded window adapter
    pub fn window_adapter(&self) -> Rc<dyn WindowAdapter> {
        self.window_adapter_weak.upgrade().unwrap()
    }

    /// Private access to the WindowInner for a given window.
    pub fn from_pub(window: &crate::api::Window) -> &Self {
        &window.0
    }

    /// Provides access to the Windows' Slint context.
    pub fn context(&self) -> &crate::SlintContext {
        self.ctx
            .get_or_init(|| crate::context::GLOBAL_CONTEXT.with(|ctx| ctx.get().unwrap().clone()))
    }

    /// Like [`Self::context`], but returns `None` instead of panicking when no context is
    /// available yet.
    pub fn try_context(&self) -> Option<&crate::SlintContext> {
        if self.ctx.get().is_none()
            && let Some(ctx) = crate::context::GLOBAL_CONTEXT.with(|ctx| ctx.get().cloned())
        {
            let _ = self.ctx.set(ctx);
        }
        self.ctx.get()
    }

    /// Set the SlintContext.
    /// This needs to be called before any other functions that would use the context.
    /// A platform may hand out the same window again, so setting the window's own context
    /// again is allowed, but setting a different one panics.
    pub fn set_context(&self, ctx: crate::SlintContext) {
        if let Err(ctx) = self.ctx.set(ctx) {
            assert!(
                core::ptr::eq(&*self.ctx.get().unwrap().0, &*ctx.0),
                "the window already belongs to another context"
            );
        }
    }
}

/// Internal alias for `Rc<dyn WindowAdapter>`.
pub type WindowAdapterRc = Rc<dyn WindowAdapter>;

/// The [`crate::SlintContext`] of the item tree `root`, or the current one when the item
/// tree doesn't know its context (C++).
pub fn context_for_root(root: &ItemTreeRc) -> crate::SlintContext {
    let mut result = None;
    vtable::VRc::borrow_pin(root).as_ref().slint_context(&mut result);
    result
        .or_else(crate::SlintContext::current)
        .expect("an item tree exists, so there is a current context")
}

/// This module contains the functions needed to interface with the event loop and window traits
/// from outside the Rust language.
#[cfg(feature = "ffi")]
pub mod ffi {
    #![allow(unsafe_code)]
    #![allow(clippy::missing_safety_doc)]
    #![allow(missing_docs)]

    use super::*;
    #[cfg(feature = "std")]
    use crate::SharedVector;
    use crate::api::{RenderingNotifier, RenderingState, SetRenderingNotifierError};
    use crate::graphics::IntSize;
    #[cfg(feature = "std")]
    use crate::graphics::Rgba8Pixel;
    use crate::graphics::Size;
    use crate::items::WindowItem;
    use core::ffi::c_void;

    /// This enum describes a low-level access to specific graphics APIs used
    /// by the renderer.
    #[repr(u8)]
    pub enum GraphicsAPI {
        /// The rendering is done using APIs inaccessible from C++, such as WGPU.
        Inaccessible,
        /// The rendering is done using OpenGL.
        OpenGL,
        #[cfg(cbindgen)]
        /// \deprecated Use OpenGL instead.
        #[deprecated(note = "Use OpenGL instead")]
        NativeOpenGL = OpenGL,
        /// The rendering is done using OpenGL ES.
        OpenGLES,
        /// The rendering is done using Apple's Metal framework.
        Metal,
        /// The rendering is done using Vulkan.
        Vulkan,
        /// The rendering is done using Direct3D.
        Direct3D,
    }

    struct WithUserData<T> {
        callback: T,
        drop_user_data: extern "C" fn(*mut c_void),
        user_data: *mut c_void,
    }

    impl<T> Drop for WithUserData<T> {
        fn drop(&mut self) {
            (self.drop_user_data)(self.user_data)
        }
    }

    impl WithUserData<extern "C" fn(user_data: *mut c_void, pos: &mut LogicalPosition)> {
        fn call(&self) -> LogicalPosition {
            let mut logical_position = LogicalPosition::default();
            (self.callback)(self.user_data, &mut logical_position);
            logical_position
        }
    }

    impl WithUserData<extern "C" fn(user_data: *mut c_void) -> CloseRequestResponse> {
        fn call(&self) -> CloseRequestResponse {
            (self.callback)(self.user_data)
        }
    }

    impl WithUserData<extern "C" fn(user_data: *mut c_void, is_open: bool)> {
        fn call(&self, is_open: bool) {
            (self.callback)(self.user_data, is_open)
        }
    }

    /// Same layout as WindowAdapterRc
    #[repr(C)]
    pub struct WindowAdapterRcOpaque(*const c_void, *const c_void);

    /// The fields of [`crate::api::WindowOptions`], for the duration of one call.
    #[repr(C)]
    pub struct WindowOptions {
        /// Null when the window has no parent.
        pub parent: *const WindowAdapterRcOpaque,
        /// Null when the window isn't modal.
        pub modality: *const crate::items::WindowModality,
    }

    impl WindowOptions {
        /// # Safety
        /// `parent` and `modality` must be null or point to valid values.
        unsafe fn to_window_options(&self) -> crate::api::WindowOptions {
            let mut options = crate::api::WindowOptions::default();
            if let Some(parent) = unsafe { (self.parent as *const Rc<dyn WindowAdapter>).as_ref() }
            {
                options = options.with_parent(parent.window());
            }
            if let Some(modality) = unsafe { self.modality.as_ref() } {
                options = options.with_modality(*modality);
            }
            options
        }
    }

    /// Releases the reference to the windowrc held by handle.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_drop(handle: *mut WindowAdapterRcOpaque) {
        unsafe {
            assert_eq!(
                core::mem::size_of::<Rc<dyn WindowAdapter>>(),
                core::mem::size_of::<WindowAdapterRcOpaque>()
            );
            assert_eq!(
                core::mem::size_of::<Option<Rc<dyn WindowAdapter>>>(),
                core::mem::size_of::<WindowAdapterRcOpaque>()
            );
            drop(core::ptr::read(handle as *mut Option<Rc<dyn WindowAdapter>>));
        }
    }

    /// Releases the reference to the component window held by handle.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_clone(
        source: *const WindowAdapterRcOpaque,
        target: *mut WindowAdapterRcOpaque,
    ) {
        unsafe {
            assert_eq!(
                core::mem::size_of::<Rc<dyn WindowAdapter>>(),
                core::mem::size_of::<WindowAdapterRcOpaque>()
            );
            let window = &*(source as *const Rc<dyn WindowAdapter>);
            core::ptr::write(target as *mut Rc<dyn WindowAdapter>, window.clone());
        }
    }

    /// Ensure repeaters, conditionals and component containers are instantiated.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_ensure_tree_instantiated(
        handle: *const WindowAdapterRcOpaque,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).ensure_tree_instantiated();
        }
    }

    /// Calls [`Window::show()`].
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_show(handle: *const WindowAdapterRcOpaque) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);

            window_adapter.window().show().unwrap();
        }
    }

    /// Shows the window with the given options.
    /// Returns false if the window is already shown and the options have a parent or a modality.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_show_with_options(
        handle: *const WindowAdapterRcOpaque,
        options: &WindowOptions,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            match window_adapter.window().show_with_options(options.to_window_options()) {
                Ok(()) => true,
                Err(PlatformError::Unsupported) => false,
                Err(err) => panic!("{err}"),
            }
        }
    }

    /// Calls [`Window::hide()`].
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_hide(handle: *const WindowAdapterRcOpaque) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().hide().unwrap();
        }
    }

    /// Returns the visibility state of the window. This function can return false even if you previously called show()
    /// on it, for example if the user minimized the window.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_is_visible(
        handle: *const WindowAdapterRcOpaque,
    ) -> bool {
        unsafe {
            let window = &*(handle as *const Rc<dyn WindowAdapter>);
            window.window().is_visible()
        }
    }

    /// Returns the window scale factor.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_get_scale_factor(
        handle: *const WindowAdapterRcOpaque,
    ) -> f32 {
        unsafe {
            assert_eq!(
                core::mem::size_of::<Rc<dyn WindowAdapter>>(),
                core::mem::size_of::<WindowAdapterRcOpaque>()
            );
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).scale_factor()
        }
    }

    /// Sets the window scale factor, merely for testing purposes.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_const_scale_factor(
        handle: *const WindowAdapterRcOpaque,
        value: f32,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).set_const_scale_factor(value)
        }
    }

    /// Returns the text-input-focused property value.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_get_text_input_focused(
        handle: *const WindowAdapterRcOpaque,
    ) -> bool {
        unsafe {
            assert_eq!(
                core::mem::size_of::<Rc<dyn WindowAdapter>>(),
                core::mem::size_of::<WindowAdapterRcOpaque>()
            );
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).text_input_focused()
        }
    }

    /// Set the text-input-focused property.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_text_input_focused(
        handle: *const WindowAdapterRcOpaque,
        value: bool,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).set_text_input_focused(value)
        }
    }

    /// Sets the focus item.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_focus_item(
        handle: *const WindowAdapterRcOpaque,
        focus_item: &ItemRc,
        set_focus: bool,
        reason: FocusReason,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window())
                .set_focus_item(focus_item, set_focus, reason)
        }
    }

    /// Associates the window with the given component.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_component(
        handle: *const WindowAdapterRcOpaque,
        component: &ItemTreeRc,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).set_component(component)
        }
    }

    /// Show a popup and return its ID. The returned ID will always be non-zero.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_show_popup(
        handle: *const WindowAdapterRcOpaque,
        popup: &ItemTreeRc,
        position: extern "C" fn(user_data: *mut c_void, pos: &mut LogicalPosition),
        drop_user_data: extern "C" fn(user_data: *mut c_void),
        user_data: *mut c_void,
        close_policy: PopupClosePolicy,
        parent_item: &ItemRc,
        window_kind: WindowKind,
        is_open_setter: extern "C" fn(user_data: *mut c_void, is_open: bool),
        is_open_setter_drop_user_data: extern "C" fn(user_data: *mut c_void),
        is_open_setter_user_data: *mut c_void,
    ) -> NonZeroU32 {
        unsafe {
            let with_user_data = WithUserData { callback: position, drop_user_data, user_data };
            let is_open_with_user_data = WithUserData {
                callback: is_open_setter,
                drop_user_data: is_open_setter_drop_user_data,
                user_data: is_open_setter_user_data,
            };
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).show_popup(
                popup,
                Box::new(move || with_user_data.call()),
                close_policy,
                parent_item,
                window_kind,
                Box::new(move |is_open| is_open_with_user_data.call(is_open)),
            )
        }
    }

    /// Create a popup window adapter. Returns true if a new adapter was created and written to result.
    /// Returns false if the backend does not support top-level popups.
    /// This can be used to set the correct window adapter on a popup component before showing it.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_create_child_window_adapter(
        handle: *const WindowAdapterRcOpaque,
        window_kind: WindowKind,
        result: *mut WindowAdapterRcOpaque,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            match WindowInner::from_pub(window_adapter.window())
                .create_child_window_adapter(window_kind)
            {
                Some(wa) => {
                    core::ptr::write(result as *mut Rc<dyn WindowAdapter>, wa);
                    true
                }
                None => false,
            }
        }
    }

    /// A boxed [`ShownDialog`], or null while the dialog isn't shown.
    #[repr(C)]
    pub struct ShownDialogOpaque(*mut c_void);

    impl ShownDialogOpaque {
        /// # Safety
        /// The pointer must be null or come from [`Self::set`].
        unsafe fn take(&mut self) -> Option<ShownDialog> {
            let ptr = core::mem::replace(&mut self.0, core::ptr::null_mut());
            (!ptr.is_null()).then(|| *unsafe { Box::from_raw(ptr as *mut ShownDialog) })
        }

        /// # Safety
        /// The pointer must be null or come from [`Self::set`].
        unsafe fn set(&mut self, dialog: ShownDialog) {
            drop(unsafe { self.take() });
            self.0 = Box::into_raw(Box::new(dialog)) as *mut c_void;
        }
    }

    /// Forgets where the dialog is shown, without hiding it.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_shown_dialog_drop(dialog: &mut ShownDialogOpaque) {
        drop(unsafe { dialog.take() });
    }

    /// Records that the dialog is shown in `dialog_window`, a window of its own.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_shown_dialog_set_window(
        dialog: &mut ShownDialogOpaque,
        dialog_window: *const WindowAdapterRcOpaque,
    ) {
        unsafe {
            let dialog_window = &*(dialog_window as *const Rc<dyn WindowAdapter>);
            dialog.set(ShownDialog::Window(Rc::downgrade(dialog_window)));
        }
    }

    /// Calls [`WindowInner::is_dialog_shown`]. Returns false if `dialog` is null.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_is_dialog_shown(
        handle: *const WindowAdapterRcOpaque,
        dialog: &ShownDialogOpaque,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            (dialog.0 as *const ShownDialog).as_ref().is_some_and(|dialog| {
                WindowInner::from_pub(window_adapter.window()).is_dialog_shown(dialog)
            })
        }
    }

    /// Calls [`WindowInner::show_dialog_in_window`] and records the dialog in `dialog`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_show_dialog_in_window(
        handle: *const WindowAdapterRcOpaque,
        component: &ItemTreeRc,
        parent_item: &ItemRc,
        dialog: &mut ShownDialogOpaque,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            let id = WindowInner::from_pub(window_adapter.window())
                .show_dialog_in_window(component, parent_item);
            dialog.set(ShownDialog::InWindow(id));
        }
    }

    /// Calls [`WindowInner::hide_dialog`] and resets `dialog` to null. Does nothing if it's null.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_hide_dialog(
        handle: *const WindowAdapterRcOpaque,
        dialog: &mut ShownDialogOpaque,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            if let Some(dialog) = dialog.take() {
                WindowInner::from_pub(window_adapter.window()).hide_dialog(dialog);
            }
        }
    }

    /// Close the popup by the given ID.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_close_popup(
        handle: *const WindowAdapterRcOpaque,
        popup_id: NonZeroU32,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).close_popup(popup_id);
        }
    }

    /// C binding to the set_rendering_notifier() API of Window
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_rendering_notifier(
        handle: *const WindowAdapterRcOpaque,
        callback: extern "C" fn(
            rendering_state: RenderingState,
            graphics_api: GraphicsAPI,
            user_data: *mut c_void,
        ),
        drop_user_data: extern "C" fn(user_data: *mut c_void),
        user_data: *mut c_void,
        error: *mut SetRenderingNotifierError,
    ) -> bool {
        unsafe {
            struct CNotifier {
                callback: extern "C" fn(
                    rendering_state: RenderingState,
                    graphics_api: GraphicsAPI,
                    user_data: *mut c_void,
                ),
                drop_user_data: extern "C" fn(*mut c_void),
                user_data: *mut c_void,
            }

            impl Drop for CNotifier {
                fn drop(&mut self) {
                    (self.drop_user_data)(self.user_data)
                }
            }

            impl RenderingNotifier for CNotifier {
                fn notify(
                    &mut self,
                    state: RenderingState,
                    graphics_api: &crate::api::GraphicsAPI,
                ) {
                    let cpp_graphics_api = match graphics_api {
                        crate::api::GraphicsAPI::NativeOpenGL { .. } => GraphicsAPI::OpenGL,
                        crate::api::GraphicsAPI::WebGL { .. } => unreachable!(), // We don't support wasm with C++
                        #[cfg(feature = "unstable-wgpu-30")]
                        crate::api::GraphicsAPI::WGPU30 { .. } => GraphicsAPI::Inaccessible, // There is no C++ API for wgpu (maybe wgpu c in the future?)
                        #[cfg(feature = "unstable-wgpu-31")]
                        crate::api::GraphicsAPI::WGPU31 { .. } => GraphicsAPI::Inaccessible, // There is no C++ API for wgpu (maybe wgpu c in the future?)
                    };
                    (self.callback)(state, cpp_graphics_api, self.user_data)
                }
            }

            let window = &*(handle as *const Rc<dyn WindowAdapter>);
            match window.renderer().set_rendering_notifier(Box::new(CNotifier {
                callback,
                drop_user_data,
                user_data,
            })) {
                Ok(()) => true,
                Err(err) => {
                    *error = err;
                    false
                }
            }
        }
    }

    /// C binding to the on_close_requested() API of Window
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_on_close_requested(
        handle: *const WindowAdapterRcOpaque,
        callback: extern "C" fn(user_data: *mut c_void) -> CloseRequestResponse,
        drop_user_data: extern "C" fn(user_data: *mut c_void),
        user_data: *mut c_void,
    ) {
        unsafe {
            let with_user_data = WithUserData { callback, drop_user_data, user_data };
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().on_close_requested(move || with_user_data.call());
        }
    }

    /// This function issues a request to the windowing system to redraw the contents of the window.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_request_redraw(handle: *const WindowAdapterRcOpaque) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.request_redraw();
        }
    }

    /// Returns the position of the window on the screen, in physical screen coordinates and including
    /// a window frame (if present).
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_position(
        handle: *const WindowAdapterRcOpaque,
        pos: &mut euclid::default::Point2D<i32>,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            *pos = window_adapter.position().unwrap_or_default().to_euclid()
        }
    }

    /// Sets the position of the window on the screen, in physical screen coordinates and including
    /// a window frame (if present).
    /// Note that on some windowing systems, such as Wayland, this functionality is not available.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_physical_position(
        handle: *const WindowAdapterRcOpaque,
        pos: &euclid::default::Point2D<i32>,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.set_position(crate::api::PhysicalPosition::new(pos.x, pos.y).into());
        }
    }

    /// Sets the position of the window on the screen, in physical screen coordinates and including
    /// a window frame (if present).
    /// Note that on some windowing systems, such as Wayland, this functionality is not available.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_logical_position(
        handle: *const WindowAdapterRcOpaque,
        pos: &euclid::default::Point2D<f32>,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.set_position(LogicalPosition::new(pos.x, pos.y).into());
        }
    }

    /// Returns the size of the window on the screen, in physical screen coordinates and excluding
    /// a window frame (if present).
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_size(handle: *const WindowAdapterRcOpaque) -> IntSize {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.size().to_euclid().cast()
        }
    }

    /// Resizes the window to the specified size on the screen, in physical pixels and excluding
    /// a window frame (if present).
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_physical_size(
        handle: *const WindowAdapterRcOpaque,
        size: &IntSize,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter
                .window()
                .set_size(crate::api::PhysicalSize::new(size.width, size.height));
        }
    }

    /// Resizes the window to the specified size on the screen, in physical pixels and excluding
    /// a window frame (if present).
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_logical_size(
        handle: *const WindowAdapterRcOpaque,
        size: &Size,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().set_size(crate::api::LogicalSize::new(size.width, size.height));
        }
    }

    /// Return whether the platform supports native menu bars
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_supports_native_menu_bar(
        handle: *const WindowAdapterRcOpaque,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter
                .internal(crate::InternalToken)
                .is_some_and(|x| x.supports_native_menu_bar())
        }
    }

    /// Setup the native menu bar
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_setup_native_menu_bar(
        handle: *const WindowAdapterRcOpaque,
        menu_instance: &vtable::VRc<MenuVTable>,
    ) {
        let window_adapter = unsafe { &*(handle as *const Rc<dyn WindowAdapter>) };
        let window = window_adapter.window();
        window.0.setup_menubar(vtable::VRc::clone(menu_instance));
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_setup_menu_bar_shortcuts(
        handle: *const WindowAdapterRcOpaque,
        menu_instance: &vtable::VRc<MenuVTable>,
    ) {
        let window_adapter = unsafe { &*(handle as *const Rc<dyn WindowAdapter>) };
        let window = window_adapter.window();
        window.0.setup_menubar_shortcuts(vtable::VRc::clone(menu_instance));
    }

    /// Show a native context menu
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_show_native_popup_menu(
        handle: *const WindowAdapterRcOpaque,
        context_menu: &vtable::VRc<MenuVTable>,
        position: LogicalPosition,
        parent_item: &ItemRc,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            WindowInner::from_pub(window_adapter.window()).show_native_popup_menu(
                context_menu.clone(),
                position,
                parent_item,
            )
        }
    }

    /// Return the default-font-size property of the WindowItem
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_resolved_default_font_size(
        item_tree: &ItemTreeRc,
    ) -> f32 {
        WindowItem::resolved_default_font_size(item_tree.clone()).get()
    }

    /// Dispatch a key pressed or release event
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_dispatch_key_event(
        handle: *const WindowAdapterRcOpaque,
        event_type: crate::input::KeyEventType,
        text: &SharedString,
        repeat: bool,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().dispatch_event(crate::platform::WindowEvent::internal(
                InternalKeyEvent {
                    event_type,
                    key_event: crate::items::KeyEvent {
                        text: text.clone(),
                        repeat,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ));
        }
    }

    /// Dispatch a mouse event
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_dispatch_pointer_event(
        handle: *const WindowAdapterRcOpaque,
        event: &crate::input::BackendMouseEvent,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().dispatch_event(crate::platform::WindowEvent::internal(*event));
        }
    }

    /// Dispatch a window event
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_dispatch_event(
        handle: *const WindowAdapterRcOpaque,
        event: &crate::platform::WindowEvent,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().dispatch_event(event.clone());
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_is_fullscreen(
        handle: *const WindowAdapterRcOpaque,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().is_fullscreen()
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_is_minimized(
        handle: *const WindowAdapterRcOpaque,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().is_minimized()
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_is_maximized(
        handle: *const WindowAdapterRcOpaque,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().is_maximized()
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_fullscreen(
        handle: *const WindowAdapterRcOpaque,
        value: bool,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().set_fullscreen(value)
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_minimized(
        handle: *const WindowAdapterRcOpaque,
        value: bool,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().set_minimized(value)
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_set_maximized(
        handle: *const WindowAdapterRcOpaque,
        value: bool,
    ) {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            window_adapter.window().set_maximized(value)
        }
    }

    /// Takes a snapshot of the window contents and returns it as RGBA8 encoded pixel buffer.
    #[cfg(feature = "std")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_take_snapshot(
        handle: *const WindowAdapterRcOpaque,
        data: &mut SharedVector<Rgba8Pixel>,
        width: &mut u32,
        height: &mut u32,
    ) -> bool {
        unsafe {
            let window_adapter = &*(handle as *const Rc<dyn WindowAdapter>);
            if let Ok(snapshot) = window_adapter.window().take_snapshot() {
                *data = snapshot.data.clone();
                *width = snapshot.width();
                *height = snapshot.height();
                true
            } else {
                false
            }
        }
    }
}

/// This module contains the functions needed to interface with window handles from outside the Rust language.
#[cfg(all(feature = "ffi", feature = "raw-window-handle-06"))]
pub mod ffi_window {
    #![allow(unsafe_code)]
    #![allow(clippy::missing_safety_doc)]

    use super::ffi::WindowAdapterRcOpaque;
    use super::*;
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::Arc;

    /// Helper to grab the `HasWindowHandle` for the `WindowAdapter` behind `handle`.
    fn has_window_handle(
        handle: *const WindowAdapterRcOpaque,
    ) -> Option<Arc<dyn raw_window_handle_06::HasWindowHandle>> {
        let window_adapter = unsafe { &*(handle as *const Rc<dyn WindowAdapter>) };
        let window_adapter = window_adapter.internal(crate::InternalToken)?;
        window_adapter.window_handle_06_rc().ok()
    }

    /// Helper to grab the `HasDisplayHandle` for the `WindowAdapter` behind `handle`.
    fn has_display_handle(
        handle: *const WindowAdapterRcOpaque,
    ) -> Option<Arc<dyn raw_window_handle_06::HasDisplayHandle>> {
        let window_adapter = unsafe { &*(handle as *const Rc<dyn WindowAdapter>) };
        let window_adapter = window_adapter.internal(crate::InternalToken)?;
        window_adapter.display_handle_06_rc().ok()
    }

    /// Returns the `HWND` associated with this window, or null if it doesn't exist or isn't created yet.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_hwnd_win32(
        handle: *const WindowAdapterRcOpaque,
    ) -> *mut c_void {
        use raw_window_handle_06::HasWindowHandle;

        if let Some(has_window_handle) = has_window_handle(handle)
            && let Ok(window_handle) = has_window_handle.window_handle()
            && let raw_window_handle_06::RawWindowHandle::Win32(win32) = window_handle.as_raw()
        {
            isize::from(win32.hwnd) as *mut c_void
        } else {
            null_mut()
        }
    }

    /// Returns the `HINSTANCE` associated with this window, or null if it doesn't exist or isn't created yet.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_hinstance_win32(
        handle: *const WindowAdapterRcOpaque,
    ) -> *mut c_void {
        use raw_window_handle_06::HasWindowHandle;

        if let Some(has_window_handle) = has_window_handle(handle)
            && let Ok(window_handle) = has_window_handle.window_handle()
            && let raw_window_handle_06::RawWindowHandle::Win32(win32) = window_handle.as_raw()
        {
            win32
                .hinstance
                .map(|hinstance| isize::from(hinstance) as *mut c_void)
                .unwrap_or_default()
        } else {
            null_mut()
        }
    }

    /// Returns the `wl_surface` associated with this window, or null if it doesn't exist or isn't created yet.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_wlsurface_wayland(
        handle: *const WindowAdapterRcOpaque,
    ) -> *mut c_void {
        use raw_window_handle_06::HasWindowHandle;

        if let Some(has_window_handle) = has_window_handle(handle)
            && let Ok(window_handle) = has_window_handle.window_handle()
            && let raw_window_handle_06::RawWindowHandle::Wayland(wayland) = window_handle.as_raw()
        {
            wayland.surface.as_ptr()
        } else {
            null_mut()
        }
    }

    /// Returns the `wl_display` associated with this window, or null if it doesn't exist or isn't created yet.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_wldisplay_wayland(
        handle: *const WindowAdapterRcOpaque,
    ) -> *mut c_void {
        use raw_window_handle_06::HasDisplayHandle;

        if let Some(has_display_handle) = has_display_handle(handle)
            && let Ok(display_handle) = has_display_handle.display_handle()
            && let raw_window_handle_06::RawDisplayHandle::Wayland(wayland) =
                display_handle.as_raw()
        {
            wayland.display.as_ptr()
        } else {
            null_mut()
        }
    }

    /// Returns the `NSView` associated with this window, or null if it doesn't exist or isn't created yet.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_windowrc_nsview_appkit(
        handle: *const WindowAdapterRcOpaque,
    ) -> *mut c_void {
        use raw_window_handle_06::HasWindowHandle;

        if let Some(has_window_handle) = has_window_handle(handle)
            && let Ok(window_handle) = has_window_handle.window_handle()
            && let raw_window_handle_06::RawWindowHandle::AppKit(appkit) = window_handle.as_raw()
        {
            appkit.ns_view.as_ptr()
        } else {
            null_mut()
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    fn name_of(path: &str) -> Option<SharedString> {
        program_name(std::path::Path::new(path))
    }

    #[test]
    fn a_program_name_is_the_bare_file_name() {
        assert_eq!(name_of("/usr/bin/gallery").as_deref(), Some("gallery"));
        assert_eq!(name_of("gallery").as_deref(), Some("gallery"));
        assert_eq!(name_of("./gallery").as_deref(), Some("gallery"));
        assert_eq!(name_of("/opt/my-tool.v2").as_deref(), Some("my-tool.v2"));
        // Windows spells the suffix either way, and its file names don't care
        assert_eq!(name_of("gallery.exe").as_deref(), Some("gallery"));
        assert_eq!(name_of("GALLERY.EXE").as_deref(), Some("GALLERY"));
        // A leading dot makes it the whole name, not a suffix
        assert_eq!(name_of(".exe").as_deref(), Some(".exe"));
        assert_eq!(name_of(""), None);
        assert_eq!(name_of("/"), None);
        assert_eq!(name_of("some/dir/").as_deref(), Some("dir"));
    }

    #[test]
    fn a_host_overrides_the_default_title() {
        // The test binary is the running program, so the name is never empty here
        assert!(!default_window_title().is_empty());
        set_default_window_title("Some Viewer".into());
        assert_eq!(default_window_title(), "Some Viewer");
        DEFAULT_WINDOW_TITLE.with(|slot| slot.replace(None));
        assert_eq!(default_window_title(), application_name());
    }
}
