// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! This module contains the GraphicsWindow that used to be within corelib.

// cspell:ignore accesskit borderless capslock corelib metaclass nesw webgl winit winsys xlib

use core::cell::{Cell, RefCell};
#[cfg(target_os = "macos")]
use std::cell::OnceCell;
use std::rc::Rc;
use std::rc::Weak;
use std::sync::Arc;

use euclid::approxeq::ApproxEq;

#[cfg(muda)]
use i_slint_core::api::LogicalPosition;
use i_slint_core::cursor::{MouseCursorHandling, MouseCursorInner, scaled_hotspot};
use i_slint_core::items::{PopupAnchorLocation, PopupConstraintAdjustment, PopupGravity};
use i_slint_core::lengths::{PhysicalPx, ScaleFactor};
#[cfg(muda)]
use i_slint_core::menus::MenuVTable;
use i_slint_core::renderer::DrawOutcome;
use i_slint_core::window::WindowKind;
use winit::event_loop::ActiveEventLoop;
#[cfg(target_arch = "wasm32")]
use winit::platform::web::WindowExtWeb;
#[cfg(target_family = "windows")]
use winit::platform::windows::WindowExtWindows;
use winit::window::WindowPositioner;

use crate::drag_resize_window::{handle_cursor_move_for_resize, handle_resize};
#[cfg(muda)]
use crate::muda::MudaType;
use crate::renderer::WinitCompatibleRenderer;

use corelib::SharedString;
use corelib::input::{BackendMouseEvent, InternalKeyEvent, KeyEvent, KeyEventType, TouchPhase};
use corelib::item_tree::ItemTreeRc;
#[cfg(enable_accesskit)]
use corelib::item_tree::{ItemTreeRef, ItemTreeRefPin};
use corelib::items::{BuiltInMouseCursor, ColorScheme, PointerEventButton};
#[cfg(enable_accesskit)]
use corelib::items::{ItemRc, ItemRef};

use crate::drag_and_drop::{self, PendingNativeDrag};
use crate::{EventResult, SharedBackendData};
use corelib::api::PhysicalSize;
use corelib::layout::Orientation;
use corelib::lengths::{LogicalLength, LogicalPoint, LogicalRect, logical_size_from_api};
use corelib::platform::{PlatformError, WindowEvent};
use corelib::window::{DragRequest, WindowAdapter, WindowAdapterInternal, WindowInner};
use corelib::{Coord, graphics::*};
use i_slint_core::{self as corelib};
use winit::cursor::CustomCursorSource;
use winit::event::WindowEvent as WinitWindowEvent;
use winit::keyboard::Key;
use winit::window::{ResizeDirection, WindowAttributes, WindowButtons, WindowType};

fn winit_touch_phase(phase: winit::event::TouchPhase) -> corelib::input::TouchPhase {
    match phase {
        winit::event::TouchPhase::Started => corelib::input::TouchPhase::Started,
        winit::event::TouchPhase::Moved => TouchPhase::Moved,
        winit::event::TouchPhase::Ended => corelib::input::TouchPhase::Ended,
        winit::event::TouchPhase::Cancelled => TouchPhase::Cancelled,
    }
}

pub(crate) fn position_to_winit(pos: &corelib::api::WindowPosition) -> winit::dpi::Position {
    match pos {
        corelib::api::WindowPosition::Logical(pos) => {
            winit::dpi::Position::new(winit::dpi::LogicalPosition::new(pos.x, pos.y))
        }
        corelib::api::WindowPosition::Physical(pos) => {
            winit::dpi::Position::new(winit::dpi::PhysicalPosition::new(pos.x, pos.y))
        }
    }
}

/// The scale factor `SLINT_SCALE_FACTOR` sets, if any.
fn overriding_scale_factor() -> Option<f32> {
    static OVERRIDE: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *OVERRIDE.get_or_init(|| {
        std::env::var("SLINT_SCALE_FACTOR")
            .ok()
            .and_then(|x| x.parse::<f32>().ok())
            .filter(|f| *f > 0.)
    })
}

/// A logical size is in Slint's logical pixels, which are winit's unless `SLINT_SCALE_FACTOR`
/// overrides the factor: then it is converted here, at Slint's factor, so winit does not
/// convert it at the system's. Without the override the logical size is left to winit, which
/// knows the monitor the window lands on before Slint does.
fn size_for_winit(size: winit::dpi::Size) -> winit::dpi::Size {
    match overriding_scale_factor() {
        Some(sf) => size.to_physical::<u32>(sf as f64).into(),
        None => size,
    }
}

/// See [`size_for_winit`].
fn position_for_winit(position: winit::dpi::Position) -> winit::dpi::Position {
    match overriding_scale_factor() {
        Some(sf) => position.to_physical::<i32>(sf as f64).into(),
        None => position,
    }
}

fn window_size_to_winit(size: &corelib::api::WindowSize) -> winit::dpi::Size {
    match size {
        corelib::api::WindowSize::Logical(size) => {
            winit::dpi::Size::new(logical_size_to_winit(*size))
        }
        corelib::api::WindowSize::Physical(size) => {
            winit::dpi::Size::new(physical_size_to_winit(*size))
        }
    }
}

pub fn physical_size_to_slint(size: &winit::dpi::PhysicalSize<u32>) -> corelib::api::PhysicalSize {
    corelib::api::PhysicalSize::new(size.width, size.height)
}

fn physical_position_to_slint(
    position: winit::dpi::PhysicalPosition<f64>,
    scale_factor: f32,
) -> LogicalPoint {
    let position = position.to_logical(scale_factor as f64);
    euclid::point2(position.x, position.y)
}

fn logical_size_to_winit(s: i_slint_core::api::LogicalSize) -> winit::dpi::LogicalSize<f64> {
    winit::dpi::LogicalSize::new(s.width as f64, s.height as f64)
}

fn physical_size_to_winit(size: PhysicalSize) -> winit::dpi::PhysicalSize<u32> {
    winit::dpi::PhysicalSize::new(size.width, size.height)
}

fn filter_out_zero_width_or_height(
    size: winit::dpi::LogicalSize<f64>,
) -> winit::dpi::LogicalSize<f64> {
    fn filter(v: f64) -> f64 {
        if v.approx_eq(&0.) {
            // Some width or height is better than zero
            10.
        } else {
            v
        }
    }
    winit::dpi::LogicalSize { width: filter(size.width), height: filter(size.height) }
}

/// The smallest integer logical size whose physical size is at least
/// `logical * scale_factor`.
///
/// A requested logical size materializes as `round(logical * scale_factor)`
/// physical pixels: winit converts logical sizes that way on every platform,
/// and Wayland only accepts integer logical sizes in the first place. With a
/// fractional scale factor the rounding can land below
/// `logical * scale_factor`, making the window slightly smaller than requested
/// and cutting off content measured to fit exactly.
fn round_up_logical(logical: f64, scale_factor: f64) -> f64 {
    // For positive x, round(x) = floor(x + 0.5), so the physical size reaches
    // the target integer ceil(target) once result * scale_factor >= ceil(target) - 0.5.
    let target = logical * scale_factor;
    let result = logical.ceil().max(((target.ceil() - 0.5) / scale_factor).ceil());
    // The division can land an ulp below the exact quotient, making the outer
    // ceil() undershoot by one; verify against the actual rounding.
    if (result * scale_factor).round() < target { result + 1. } else { result }
}

#[test]
fn test_round_up_logical() {
    assert_eq!(round_up_logical(228., 1.), 228.);
    // 228 * 1.3 = 296.4 rounds down to 296 = 227.7 logical; 229 * 1.3 = 297.7
    // rounds to 298 = 229.2 logical.
    assert_eq!(round_up_logical(228., 1.3), 229.);
    // 227.5 * 2 is exact after the ceil.
    assert_eq!(round_up_logical(227.5, 2.), 228.);
    // 12 * 0.2 = 2.4 rounds down to 2 physical; 13 * 0.2 = 2.6 rounds to 3.
    assert_eq!(round_up_logical(12., 0.2), 13.);
    // 21..=24 all round to 2 physical at scale 0.1; 25 * 0.1 = 2.5 rounds to 3.
    assert_eq!(round_up_logical(21., 0.1), 25.);
}

/// Clears the window's redirection bitmap to transparent black on `WM_ERASEBKGND`
/// while the renderer presents with alpha.
///
/// GDI, OpenGL, and software rendering present into the redirection bitmap,
/// and DirectComposition visuals are composited on top of it.
/// winit's window class has no background brush (see <https://github.com/rust-windowing/winit/issues/2570>),
/// so Windows never clears the bitmap and it shows through transparent pixels, as white or as resize artifacts.
/// Creating the window with `no_redirection_bitmap` would avoid that, but only suits DirectX,
/// and the renderer picks its graphics API after the window exists.
#[cfg(target_os = "windows")]
fn subclass_window_for_transparent_erase(
    winit_window: &dyn winit::window::Window,
    adapter: Weak<WinitWindowAdapter>,
) {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, FillRect, GetStockObject, HBRUSH, HDC};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowThreadProcessId, WM_ERASEBKGND, WM_NCDESTROY,
    };

    unsafe extern "system" fn erase_background(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        adapter: usize,
    ) -> LRESULT {
        let adapter = adapter as *mut Weak<WinitWindowAdapter>;
        match msg {
            // SAFETY: `adapter` lives until WM_NCDESTROY, the last message the window receives.
            WM_ERASEBKGND
                if unsafe { &*adapter }.upgrade().is_some_and(|adapter| {
                    adapter.renderer().presentation_may_use_transparency()
                }) =>
            {
                let mut rect = RECT::default();
                // SAFETY: for WM_ERASEBKGND, `wparam` is the device context to draw into.
                // <https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-erasebkgnd>
                unsafe {
                    if GetClientRect(hwnd, &mut rect).is_ok() {
                        FillRect(
                            HDC(wparam.0 as *mut _),
                            &rect,
                            HBRUSH(GetStockObject(BLACK_BRUSH).0),
                        );
                    }
                }
                LRESULT(1)
            }
            WM_NCDESTROY => {
                // SAFETY: WM_NCDESTROY is the last message the window receives, so nothing uses
                // `adapter` afterwards.
                // <https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-ncdestroy>
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(erase_background), id);
                    drop(Box::from_raw(adapter));
                    DefSubclassProc(hwnd, msg, wparam, lparam)
                }
            }
            // SAFETY: forwards the message unchanged.
            _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
        }
    }

    let Ok(handle) = winit_window.window_handle() else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    // SAFETY: neither of these functions have preconditions
    if unsafe { GetWindowThreadProcessId(hwnd, None) } != unsafe { GetCurrentThreadId() } {
        i_slint_core::debug_log!(
            "Slint: not subclassing window for transparency: \
            called from a different thread than the one that created the window"
        );
        return;
    }
    let adapter = Box::into_raw(Box::new(adapter));
    // SAFETY: SetWindowSubclass must run on the thread that created the hwnd, which
    // is enforced by the thread ID comparison above
    if !unsafe { SetWindowSubclass(hwnd, Some(erase_background), 0, adapter as usize) }.as_bool() {
        // SAFETY: the subclass wasn't installed, so it doesn't own `adapter`.
        drop(unsafe { Box::from_raw(adapter) });
    }
}

/// Whether the platform assigns the window its size, so requesting one is pointless.
///
/// On iOS and friends the window covers whatever the system hands it, and winit's UIKit
/// backend ignores resize requests but turns an initial size into the UIWindow's frame,
/// confining the app to a corner of the screen.
fn platform_dictates_window_size() -> bool {
    cfg!(ios_and_friends)
}

fn apply_scale_factor_to_logical_sizes_in_attributes(
    attributes: &mut WindowAttributes,
    scale_factor: f64,
) {
    let fixup = |maybe_size: &mut Option<winit::dpi::Size>| {
        if let Some(size) = maybe_size.as_mut() {
            *size = winit::dpi::Size::Physical(size.to_physical::<u32>(scale_factor))
        }
    };

    fixup(&mut attributes.surface_size);
    if let Some(winit::dpi::Position::Logical(position)) = attributes.position {
        attributes.position = Some(position.to_physical::<i32>(scale_factor).into());
    }
    fixup(&mut attributes.min_surface_size);
    fixup(&mut attributes.max_surface_size);
    fixup(&mut attributes.surface_resize_increments);
}

fn icon_to_winit(
    icon: corelib::graphics::Image,
    size: euclid::Size2D<Coord, PhysicalPx>,
) -> Option<winit::icon::Icon> {
    let pixels =
        corelib::graphics::image_to_rgba8_with_target_size(&icon, size.cast().to_untyped())?;
    Some(
        winit::icon::RgbaIcon::new(pixels.as_bytes().to_vec(), pixels.width(), pixels.height())
            .ok()?
            .into(),
    )
}

/// Images without a cache key, such as ones made from a pixel buffer, compare by identity (#13609).
fn is_same_icon(previous: &Image, next: &Image) -> bool {
    let (previous, next): (&ImageInner, &ImageInner) = (previous.into(), next.into());
    match (ImageCacheKey::new(previous), ImageCacheKey::new(next)) {
        (Some(previous_key), Some(next_key)) => previous_key == next_key,
        (None, None) => {
            matches!((previous, next), (ImageInner::None, ImageInner::None)) || previous == next
        }
        _ => false,
    }
}

#[test]
fn test_is_same_icon() {
    let pixels = || Image::from_rgba8(SharedPixelBuffer::new(16, 16));
    let icon = pixels();

    assert!(is_same_icon(&Image::default(), &Image::default()));
    assert!(!is_same_icon(&Image::default(), &icon));
    assert!(!is_same_icon(&icon, &Image::default()));
    assert!(is_same_icon(&icon, &icon.clone()));
    assert!(!is_same_icon(&icon, &pixels()));
}

fn window_is_resizable(
    min_size: Option<corelib::api::LogicalSize>,
    max_size: Option<corelib::api::LogicalSize>,
) -> bool {
    if let Some((
        corelib::api::LogicalSize { width: min_width, height: min_height, .. },
        corelib::api::LogicalSize { width: max_width, height: max_height, .. },
    )) = min_size.zip(max_size)
    {
        min_width < max_width || min_height < max_height
    } else {
        true
    }
}

#[allow(clippy::large_enum_variant)]
enum WinitWindowOrNone {
    HasWindow {
        window: Arc<dyn winit::window::Window>,
        frame_throttle: Box<dyn crate::frame_throttle::FrameThrottle>,
        #[cfg(enable_accesskit)]
        accesskit_adapter: RefCell<crate::accesskit::AccessKitAdapter>,
        #[cfg(muda)]
        muda_adapter: RefCell<Option<crate::muda::MudaAdapter>>,
        #[cfg(muda)]
        context_menu_muda_adapter: RefCell<Option<crate::muda::MudaAdapter>>,
        #[cfg(target_os = "ios")]
        keyboard_curve_sampler: super::ios::KeyboardCurveSampler,
        #[cfg(target_os = "ios")]
        _color_scheme_observer: Option<super::ios::TraitChangeObserver>,
        #[cfg(target_os = "ios")]
        _font_size_observer: Option<super::ios::TraitChangeObserver>,
    },
    None(RefCell<WindowAttributes>),
}

impl WinitWindowOrNone {
    fn as_window(&self) -> Option<Arc<dyn winit::window::Window>> {
        match self {
            Self::HasWindow { window, .. } => Some(window.clone()),
            Self::None { .. } => None,
        }
    }

    fn set_window_icon(&self, icon: Option<winit::icon::Icon>) {
        match self {
            Self::HasWindow { window, .. } => {
                #[cfg(target_family = "windows")]
                window.set_taskbar_icon(icon.as_ref().cloned());
                window.set_window_icon(icon);
            }
            Self::None(attributes) => attributes.borrow_mut().window_icon = icon,
        }
    }

    fn set_title(&self, title: &str) {
        match self {
            Self::HasWindow { window, .. } => window.set_title(title),
            Self::None(attributes) => attributes.borrow_mut().title = title.into(),
        }
    }

    fn window_type(&self) -> WindowType {
        match self {
            Self::HasWindow { window, .. } => window.window_type(),
            Self::None(attributes) => attributes.borrow().window_type(),
        }
    }

    fn set_decorations(&self, decorations: bool) {
        // winit-appkit applies a titled style mask even to popups.
        if self.window_type() != WindowType::Window {
            return;
        }
        match self {
            Self::HasWindow { window, .. } => window.set_decorations(decorations),
            Self::None(attributes) => attributes.borrow_mut().decorations = decorations,
        }
    }

    fn fullscreen(&self) -> Option<winit::monitor::Fullscreen> {
        match self {
            Self::HasWindow { window, .. } => window.fullscreen(),
            Self::None(attributes) => attributes.borrow().fullscreen.clone(),
        }
    }

    fn set_fullscreen(&self, fullscreen: Option<winit::monitor::Fullscreen>) {
        match self {
            Self::HasWindow { window, .. } => window.set_fullscreen(fullscreen),
            Self::None(attributes) => attributes.borrow_mut().fullscreen = fullscreen,
        }
    }

    fn set_window_level(&self, level: winit::window::WindowLevel) {
        match self {
            Self::HasWindow { window, .. } => window.set_window_level(level),
            Self::None(attributes) => attributes.borrow_mut().window_level = level,
        }
    }

    fn set_visible(&self, visible: bool) {
        match self {
            Self::HasWindow { window, .. } => window.set_visible(visible),
            Self::None(attributes) => attributes.borrow_mut().visible = visible,
        }
    }

    fn set_maximized(&self, maximized: bool) {
        match self {
            Self::HasWindow { window, .. } => window.set_maximized(maximized),
            Self::None(attributes) => attributes.borrow_mut().maximized = maximized,
        }
    }

    fn set_minimized(&self, minimized: bool) {
        match self {
            Self::HasWindow { window, .. } => window.set_minimized(minimized),
            Self::None(..) => { /* TODO: winit is missing attributes.borrow_mut().minimized = minimized*/
            }
        }
    }

    fn set_resizable(&self, resizable: bool) {
        match self {
            Self::HasWindow { window, .. } => {
                window.set_resizable(resizable);
            }
            Self::None(attributes) => attributes.borrow_mut().resizable = resizable,
        }
    }

    fn set_min_surface_size(&self, min_surface_size: Option<winit::dpi::Size>) {
        match self {
            Self::HasWindow { window, .. } => window.set_min_surface_size(min_surface_size),
            Self::None(attributes) => {
                attributes.borrow_mut().min_surface_size = min_surface_size;
            }
        }
    }

    fn set_max_surface_size(&self, max_surface_size: Option<winit::dpi::Size>) {
        match self {
            Self::HasWindow { window, .. } => window.set_max_surface_size(max_surface_size),
            Self::None(attributes) => {
                attributes.borrow_mut().max_surface_size = max_surface_size;
            }
        }
    }
}

#[derive(Default, PartialEq, Clone, Copy)]
pub(crate) enum WindowVisibility {
    #[default]
    Hidden,
    /// This implies that we might resize the window the first time it's shown.
    ShownFirstTime,
    Shown,
}

/// GraphicsWindow is an implementation of the [WindowAdapter][`crate::eventloop::WindowAdapter`] trait. This is
/// typically instantiated by entry factory functions of the different graphics back ends.
pub struct WinitWindowAdapter {
    pub shared_backend_data: Rc<SharedBackendData>,
    window: corelib::api::Window,
    pub(crate) self_weak: Weak<Self>,
    pending_redraw: Cell<bool>,
    constraints: Cell<corelib::window::LayoutConstraints>,
    /// Indicates if the window is shown, from the perspective of the API user.
    shown: Cell<WindowVisibility>,
    window_level: Cell<winit::window::WindowLevel>,
    maximized: Cell<bool>,
    minimized: Cell<bool>,
    fullscreen: Cell<bool>,
    /// Specifies if the current platform supports native popup
    /// with winit or not
    support_native_popup: Cell<bool>,
    /// Mirrors the transparency the live window was given, so that a property update only
    /// reaches the NSWindow when the value actually changes.
    #[cfg(target_os = "macos")]
    transparent: Cell<bool>,

    pub(crate) renderer: Box<dyn WinitCompatibleRenderer>,
    /// We cache the size because winit_window.surface_size() can return different value between calls (eg, on X11)
    /// And we wan see the newer value before the Resized event was received, leading to inconsistencies
    size: Cell<PhysicalSize>,
    /// We requested a size to be set, but we didn't get the resize event from winit yet
    pending_requested_size: Cell<Option<winit::dpi::Size>>,
    /// On Wayland, a physical size requested before the window exists. Winit resolves it
    /// against a scale factor of 1 until the window is mapped, so the size is applied again
    /// when the scale factor changes. A newer request or a resize to another size drops it.
    physical_size_before_scale_factor: Cell<Option<winit::dpi::PhysicalSize<u32>>>,

    /// Whether the size has been set explicitly via `set_size`.
    /// If that's the case, we should't resize to the preferred size in set_visible
    has_explicit_size: Cell<bool>,

    /// Indicate whether we've ever received a resize event from winit after showing the window.
    pending_resize_event_after_show: Cell<bool>,
    /// The parent window passed to `show_with_options`, until the window is hidden.
    /// The native parent is looked up when the native window is created.
    parent_window: RefCell<Option<Weak<Self>>>,
    /// The attributes the window was created with, including the ones from the
    /// application's window attributes hook. Used when the native window is destroyed.
    initial_attributes: WindowAttributes,

    has_presentable_frame: Cell<bool>,

    #[cfg(target_arch = "wasm32")]
    virtual_keyboard_helper: RefCell<Option<super::wasm_input_helper::WasmInputHelper>>,

    /// Whether the input method has a composition in progress.
    ime_composing: Cell<bool>,

    /// Set while a shown window waits for its first frame, see [`crate::macos::RevealOnFirstFrame`].
    #[cfg(target_os = "macos")]
    reveal_on_first_frame: RefCell<Option<crate::macos::RevealOnFirstFrame>>,

    pub(crate) window_event_filter: Cell<
        Option<Box<dyn FnMut(&corelib::api::Window, &winit::event::WindowEvent) -> EventResult>>,
    >,

    winit_window_or_none: RefCell<WinitWindowOrNone>,
    window_existence_wakers: RefCell<Vec<core::task::Waker>>,

    #[cfg(target_os = "macos")]
    macos_color_observer: OnceCell<
        objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>,
    >,

    // The component owns the menu item tree, which reaches this adapter through the globals. Holding
    // it weakly here keeps the adapter out of that ownership cycle.
    #[cfg(muda)]
    menubar_weak: RefCell<Option<vtable::VWeak<MenuVTable>>>,

    #[cfg(muda)]
    context_menu: RefCell<Option<vtable::VRc<MenuVTable>>>,

    #[cfg(all(muda, target_os = "macos"))]
    muda_enable_default_menu_bar: bool,

    /// Winit's window_icon API has no way of checking if the window icon is
    /// the same as a previously set one, so keep track of that here.
    window_icon: RefCell<Image>,

    custom_cursor_source: Cell<Option<CustomCursorSource>>,

    /// Last seen cursor position.
    cursor_pos: Cell<LogicalPoint>,
    /// The *mouse* buttons currently pressed, one bit per `PointerEventButton`.
    /// Touch input is handled separately via `process_touch_input` and does not affect this.
    pressed_buttons: Cell<u8>,
    /// The window that received the first press of the held mouse buttons,
    /// and receives the moves and the releases until the last button is released.
    pointer_grab_target: RefCell<Weak<Self>>,
    current_resize_direction: Cell<Option<ResizeDirection>>,
    /// Allocates small i32 finger ids for winit's per-device u64 touch ids.
    touch_finger_ids: RefCell<crate::touch_finger_id::TouchFingerIdAllocator>,
}

impl WinitWindowAdapter {
    /// Creates a new reference-counted instance.
    pub(crate) fn new(
        shared_backend_data: Rc<SharedBackendData>,
        renderer: Box<dyn WinitCompatibleRenderer>,
        window_attributes: winit::window::WindowAttributes,
        #[cfg(all(muda, target_os = "macos"))] muda_enable_default_menu_bar: bool,
    ) -> Rc<Self> {
        let self_rc = Rc::new_cyclic(|self_weak| Self {
            shared_backend_data: shared_backend_data.clone(),
            window: corelib::api::Window::new(self_weak.clone() as _),
            self_weak: self_weak.clone(),
            pending_redraw: Default::default(),
            ime_composing: Default::default(),
            constraints: Default::default(),
            shown: Default::default(),
            window_level: Default::default(),
            maximized: Cell::default(),
            minimized: Cell::default(),
            fullscreen: Cell::default(),
            #[cfg(target_os = "macos")]
            transparent: Cell::default(),
            initial_attributes: window_attributes.clone(),
            winit_window_or_none: RefCell::new(WinitWindowOrNone::None(window_attributes.into())),
            window_existence_wakers: RefCell::new(Vec::default()),
            size: Cell::default(),
            pending_requested_size: Cell::new(None),
            physical_size_before_scale_factor: Cell::new(None),
            has_explicit_size: Default::default(),
            pending_resize_event_after_show: Default::default(),
            parent_window: Default::default(),
            has_presentable_frame: Default::default(),
            renderer,
            #[cfg(target_arch = "wasm32")]
            virtual_keyboard_helper: Default::default(),
            #[cfg(target_os = "macos")]
            reveal_on_first_frame: Default::default(),
            window_event_filter: Cell::new(None),
            #[cfg(target_os = "macos")]
            macos_color_observer: OnceCell::new(),
            #[cfg(muda)]
            menubar_weak: Default::default(),
            #[cfg(muda)]
            context_menu: Default::default(),
            #[cfg(all(muda, target_os = "macos"))]
            muda_enable_default_menu_bar,
            // We don't know it yet if we have native support because X11 does not, while Wayland has
            support_native_popup: Cell::new(cfg!(any(target_os = "windows", target_os = "macos"))),
            window_icon: Default::default(),
            custom_cursor_source: Cell::new(None),
            cursor_pos: Default::default(),
            pressed_buttons: Default::default(),
            pointer_grab_target: Default::default(),
            current_resize_direction: Default::default(),
            touch_finger_ids: Default::default(),
        });

        // The renderer must be set, because otherwise for text layout infos the scale factor is not available
        <Self as WindowAdapter>::renderer(&self_rc)
            .set_window_adapter(&(self_rc.clone() as Rc<dyn WindowAdapter>));

        self_rc.shared_backend_data.register_inactive_window((self_rc.clone()) as _);

        self_rc
    }

    pub(crate) fn renderer(&self) -> &dyn WinitCompatibleRenderer {
        self.renderer.as_ref()
    }

    /// The preferred logical size of the component, or None if it has no positive preferred size.
    ///
    /// The size is rounded up so that the physical window cannot end up smaller
    /// than the component's preferred logical size (see [`round_up_logical`]):
    /// content measured to fit it exactly (e.g. a wrapping FlexboxLayout whose
    /// preferred width is precisely its one-line width) would get cut off.
    fn preferred_size(&self) -> Option<winit::dpi::LogicalSize<Coord>> {
        let runtime_window = WindowInner::from_pub(self.window());
        let component_rc = runtime_window.try_component()?;
        let component = ItemTreeRc::borrow_pin(&component_rc);
        let scale_factor = runtime_window.scale_factor() as f64;
        let layout_info_h = component.as_ref().layout_info(Orientation::Horizontal);
        let width = round_up_logical(layout_info_h.preferred_bounded() as f64, scale_factor);
        let layout_info_v = match runtime_window.window_item() {
            // The height may depend on the width, so query it at the preferred width. Restore
            // the width afterwards: it may hold a size set explicitly before the window is shown.
            Some(window_item) => {
                let current_width = window_item.as_pin_ref().width();
                window_item.width.set(LogicalLength::new(width as Coord));
                let layout_info_v = component.as_ref().layout_info(Orientation::Vertical);
                window_item.width.set(current_width);
                layout_info_v
            }
            None => component.as_ref().layout_info(Orientation::Vertical),
        };
        let height = round_up_logical(layout_info_v.preferred_bounded() as f64, scale_factor);
        let size = winit::dpi::LogicalSize::new(width as Coord, height as Coord);
        (size.width > 0 as Coord && size.height > 0 as Coord).then_some(size)
    }

    /// winit asks for a transparent window with `backgroundColor = clear`, and AppKit then
    /// leaves the whole window frame unpainted, the native title bar included. So ask for
    /// transparency only where it buys something: a translucent background has to blend with
    /// what's behind the window, and a frameless one needs it so the rounded corners aren't
    /// filled in.
    #[cfg(target_os = "macos")]
    fn wants_transparent(window_item: core::pin::Pin<&corelib::items::WindowItem>) -> bool {
        !window_item.background().is_opaque() || window_item.no_frame()
    }

    pub fn ensure_window(
        &self,
        active_event_loop: &dyn ActiveEventLoop,
    ) -> Result<Arc<dyn winit::window::Window>, PlatformError> {
        #[allow(unused_mut)]
        let mut window_attributes = match &*self.winit_window_or_none.borrow() {
            WinitWindowOrNone::HasWindow { window, .. } => return Ok(window.clone()),
            WinitWindowOrNone::None(attributes) => attributes.borrow().clone(),
        };

        #[cfg(all(
            unix,
            not(any(target_vendor = "apple", target_os = "android")),
            any(feature = "wayland", feature = "x11")
        ))]
        {
            use winit::platform::startup_notify::{
                EventLoopExtStartupNotify, reset_activation_token_env,
            };
            let xdg_app_id = WindowInner::from_pub(self.window()).xdg_app_id();
            let activation_token = active_event_loop.read_token_from_env();
            reset_activation_token_env();
            #[cfg(feature = "wayland")]
            if winit_wayland::ActiveEventLoopExtWayland::is_wayland(active_event_loop) {
                self.support_native_popup.set(true);
                if xdg_app_id.is_some() || activation_token.is_some() {
                    let mut attributes = winit_wayland::WindowAttributesWayland::default();
                    if let Some(xdg_app_id) = &xdg_app_id {
                        attributes = attributes.with_name(xdg_app_id.as_str(), "");
                    }
                    if let Some(token) = activation_token.clone() {
                        attributes = attributes.with_activation_token(token);
                    }
                    window_attributes =
                        window_attributes.with_platform_attributes(Box::new(attributes));
                }
            }

            #[cfg(feature = "x11")]
            if winit_x11::ActiveEventLoopExtX11::is_x11(active_event_loop) {
                // Currently x11 does not support native popups
                self.support_native_popup.set(false);
                if xdg_app_id.is_some() || activation_token.is_some() {
                    let mut attributes = winit_x11::WindowAttributesX11::default();
                    if let Some(xdg_app_id) = &xdg_app_id {
                        attributes = attributes.with_name(xdg_app_id.as_str(), "");
                    }
                    if let Some(token) = activation_token {
                        attributes = attributes.with_activation_token(token);
                    }
                    window_attributes =
                        window_attributes.with_platform_attributes(Box::new(attributes));
                }
            }
        }

        // Keeps the parent's native window alive until the window is created.
        let _parent_window = self.apply_parent_window(active_event_loop, &mut window_attributes)?;

        if let Some(window_item) = WindowInner::from_pub(self.window()).window_item()
            && let Some(icon) = icon_to_winit(
                window_item.as_pin_ref().icon(),
                i_slint_core::lengths::LogicalSize::new(64., 64.)
                    * ScaleFactor::new(self.window().scale_factor()),
            )
        {
            window_attributes.window_icon = Some(icon);
        }

        // Never show the window right away, as we
        //  a) need to compute the correct size based on the scale factor before it's shown on the screen (handled by set_visible)
        //  b) need to create the accesskit adapter before it's shown on the screen, as required by accesskit.
        let show_after_creation = std::mem::replace(&mut window_attributes.visible, false);
        let resizable = window_attributes.resizable;

        let overriding_scale_factor = overriding_scale_factor();

        if let Some(sf) = overriding_scale_factor {
            apply_scale_factor_to_logical_sizes_in_attributes(&mut window_attributes, sf as f64)
        }

        // Work around issue with menu bar appearing translucent in fullscreen (#8793)
        #[cfg(all(muda, target_os = "windows"))]
        if self.menubar().is_some() {
            window_attributes = window_attributes.with_transparent(false);
        }

        #[cfg(target_os = "macos")]
        if let Some(window_item) = WindowInner::from_pub(self.window()).window_item() {
            let transparent = Self::wants_transparent(window_item.as_pin_ref());
            window_attributes = window_attributes.with_transparent(transparent);
            self.transparent.set(transparent);
        }

        // Create the window at its preferred size: the renderer's surface is created together
        // with the window, and on Wayland resizing it afterwards only takes effect after the
        // next present, so the first frame would be rendered at the pre-show size.
        if !platform_dictates_window_size()
            && !self.has_explicit_size.get()
            && window_attributes.fullscreen.is_none()
            && let Some(preferred_size) = self.preferred_size()
        {
            window_attributes.surface_size = Some(preferred_size.into());
        }

        let winit_window =
            self.renderer.resume(active_event_loop, window_attributes, self.self_weak.clone())?;
        self.has_presentable_frame.set(false);

        #[cfg(target_os = "windows")]
        subclass_window_for_transparent_erase(&*winit_window, self.self_weak.clone());

        // Push the host shell's color scheme and accent color to the SlintContext.
        // With `xdg_desktop_settings` the backend-wide portal watcher (spawned in
        // `Backend::bind_context`) is responsible for that; we only echo the
        // current scheme to this fresh winit window so its CSDs render correctly.
        // Otherwise winit exposes the system Light/Dark setting directly on the
        // new window, and the OS-specific query yields the accent color.
        core::cfg_select! {
            xdg_desktop_settings => {
                let scheme = WindowInner::from_pub(self.window()).context().color_scheme(None);
                winit_window.set_theme(match scheme {
                    ColorScheme::Dark => Some(winit::window::Theme::Dark),
                    ColorScheme::Light => Some(winit::window::Theme::Light),
                    ColorScheme::Unknown => None,
                    _ => None,
                });
            }
            _ => {
                let initial_scheme = winit_window.theme().map_or(ColorScheme::Unknown, |theme| match theme {
                    winit::window::Theme::Dark => ColorScheme::Dark,
                    winit::window::Theme::Light => ColorScheme::Light,
                });
                self.set_color_scheme(initial_scheme);
                #[cfg(target_os = "macos")]
                self.setup_macos_color_observer();
                self.set_accent_color(Self::query_system_accent_color());
            }
        }

        let scale_factor =
            overriding_scale_factor.unwrap_or_else(|| winit_window.scale_factor() as f32);
        self.window()
            .dispatch_event_with_result(WindowEvent::ScaleFactorChanged { scale_factor })?;

        #[cfg(target_os = "ios")]
        let (content_view, keyboard_curve_self) =
            (crate::ios::content_view(&*winit_window), self.self_weak.clone());

        #[cfg(target_os = "ios")]
        crate::ios::attach_window_to_scene(&content_view);

        // winit doesn't surface iOS appearance, so query the view's trait
        // collection directly; the matching live observers are installed below as
        // part of the `HasWindow` variant so their lifetime is tied to the window.
        #[cfg(target_os = "ios")]
        {
            self.set_color_scheme(crate::ios::current_color_scheme(&content_view));
            self.set_platform_default_font_size(crate::ios::current_default_font_size(
                &content_view,
            ));
        }

        let frame_throttle = crate::frame_throttle::create_frame_throttle(
            self.self_weak.clone(),
            &*winit_window,
            self.shared_backend_data.is_wayland,
        );

        *self.winit_window_or_none.borrow_mut() = WinitWindowOrNone::HasWindow {
            window: winit_window.clone(),
            frame_throttle,
            #[cfg(enable_accesskit)]
            accesskit_adapter: crate::accesskit::AccessKitAdapter::new(
                self.self_weak.clone(),
                active_event_loop,
                &winit_window,
                self.shared_backend_data.event_loop_proxy.clone(),
            )
            .into(),
            #[cfg(muda)]
            muda_adapter: RefCell::new(None),
            #[cfg(muda)]
            context_menu_muda_adapter: None.into(),
            #[cfg(target_os = "ios")]
            keyboard_curve_sampler: super::ios::KeyboardCurveSampler::new(
                &content_view,
                move |rect| {
                    if let Some(this) = keyboard_curve_self.upgrade() {
                        use i_slint_core::api::{LogicalPosition, LogicalSize};

                        this.window().set_virtual_keyboard(
                            LogicalPosition::new(rect.origin.x as _, rect.origin.y as _),
                            LogicalSize::new(rect.size.width as _, rect.size.height as _),
                            i_slint_core::InternalToken,
                        );
                    }
                },
            ),
            #[cfg(target_os = "ios")]
            _color_scheme_observer: crate::ios::install_color_scheme_observer(
                &content_view,
                self.self_weak.clone(),
            ),
            #[cfg(target_os = "ios")]
            _font_size_observer: crate::ios::install_font_size_observer(
                &content_view,
                self.self_weak.clone(),
            ),
        };

        #[cfg(muda)]
        {
            let menubar = self.menubar();
            let new_muda_adapter = menubar.as_ref().map(|menubar| {
                crate::muda::MudaAdapter::setup(
                    menubar,
                    &*winit_window,
                    &self.shared_backend_data.event_loop_proxy,
                    &self.shared_backend_data.event_queue,
                    self.self_weak.clone(),
                )
            });
            match &*self.winit_window_or_none.borrow() {
                WinitWindowOrNone::HasWindow { muda_adapter, .. } => {
                    *muda_adapter.borrow_mut() = new_muda_adapter;
                }
                WinitWindowOrNone::None(_) => {
                    // During muda menubar creation the winit window was destroyed again? Well then...
                    // there's nothing to do for us :)
                }
            }
        }

        if show_after_creation {
            self.shown.set(WindowVisibility::Hidden);
            self.set_visibility(WindowVisibility::ShownFirstTime)?;
        }

        {
            // Workaround for winit bug #2990
            // Non-resizable windows can still contain a maximize button,
            // so we'd have to additionally remove the button.
            let mut buttons = winit_window.enabled_buttons();
            buttons.set(WindowButtons::MAXIMIZE, resizable);
            winit_window.set_enabled_buttons(buttons);
        }

        self.shared_backend_data
            .register_window(winit_window.id(), (self.self_weak.upgrade().unwrap()) as _);

        for waker in self.window_existence_wakers.take().into_iter() {
            waker.wake();
        }

        Ok(winit_window)
    }

    /// Sets the native window of the parent passed to `show_with_options` as the parent in
    /// `window_attributes`, creating it if the parent is shown but doesn't have one yet.
    /// Returns the parent's native window, which must stay alive until the window is created.
    fn apply_parent_window(
        &self,
        active_event_loop: &dyn ActiveEventLoop,
        window_attributes: &mut WindowAttributes,
    ) -> Result<Option<Arc<dyn winit::window::Window>>, PlatformError> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(parent) = self.parent_window.borrow().as_ref().and_then(Weak::upgrade) else {
            return Ok(None);
        };
        let parent_window = match parent.winit_window() {
            Some(window) => window,
            // A parent shown in the same event loop round has no native window yet.
            None if parent.visibility() != WindowVisibility::Hidden => {
                parent.ensure_window(active_event_loop)?
            }
            None => return Ok(None),
        };
        let Ok(parent_handle) = parent_window.window_handle().map(|handle| handle.as_raw()) else {
            return Ok(None);
        };
        // On X11, winit embeds a window with a parent into the parent.
        if matches!(parent_handle, RawWindowHandle::Xlib(..) | RawWindowHandle::Xcb(..)) {
            return Ok(None);
        }
        // On Windows, a parent is a child window: use an owner window instead.
        #[cfg(target_os = "windows")]
        if let RawWindowHandle::Win32(handle) = parent_handle {
            use winit::platform::windows::WindowAttributesWindows;
            let mut attributes = std::mem::take(window_attributes);
            let windows_attributes = attributes
                .platform
                .take()
                .and_then(|platform| platform.cast::<WindowAttributesWindows>().ok())
                .map_or_else(Default::default, |platform| *platform)
                .with_owner_window(handle.hwnd.get() as _);
            *window_attributes = attributes.with_platform_attributes(Box::new(windows_attributes));
            return Ok(Some(parent_window));
        }
        // Safety: the caller keeps `parent_window` alive until the window is created.
        let attributes = std::mem::take(window_attributes);
        *window_attributes = unsafe { attributes.with_parent_window(Some(parent_handle)) };
        Ok(Some(parent_window))
    }

    pub(crate) fn suspend(&self) -> Result<(), PlatformError> {
        let last_window_rc = match &*self.winit_window_or_none.borrow() {
            WinitWindowOrNone::HasWindow { window, .. } => window.clone(),
            WinitWindowOrNone::None(attributes) => {
                attributes.borrow_mut().visible = false;
                return Ok(());
            }
        };

        // Not borrowed here: a rendering notifier can set a property on teardown,
        // and the redraw that requests borrows `winit_window_or_none`.
        self.renderer().suspend()?;

        let mut attributes = self.initial_attributes.clone();
        attributes.surface_size = Some(physical_size_to_winit(self.size.get()).into());
        attributes.position = last_window_rc.outer_position().ok().map(|pos| pos.into());
        *self.winit_window_or_none.borrow_mut() = WinitWindowOrNone::None(attributes.into());
        // The new attributes don't have the window properties applied to the destroyed window,
        // so forget them: the next update_window_properties() applies them again.
        self.constraints.take();
        self.window_level.take();
        self.fullscreen.take();
        self.maximized.take();
        self.minimized.take();

        // Note: Don't register the window in inactive_windows for re-creation later, as creating the window
        // on wayland implies making it visible. Unfortunately, winit won't allow creating a window on wayland
        // that's not visible.
        self.shared_backend_data.watch_hidden_window(&last_window_rc);
        self.shared_backend_data.unregister_window(Some(last_window_rc.id()));

        // No event ends the touches that were down on a window that's gone.
        self.touch_finger_ids.take();

        Ok(())
    }

    pub(crate) fn window_attributes() -> Result<WindowAttributes, PlatformError> {
        let mut attrs = WindowAttributes::default().with_transparent(true).with_visible(false);

        // Only until the component's own title reaches the window
        attrs = attrs.with_title(i_slint_core::window::application_name().to_string());

        #[cfg(target_arch = "wasm32")]
        {
            use wasm_bindgen::JsCast;
            use winit::platform::web::WindowAttributesWeb;

            let mut web_attrs = WindowAttributesWeb::default();

            if let Some(html_canvas) = web_sys::window()
                .ok_or_else(|| "winit backend: Could not retrieve DOM window".to_string())?
                .document()
                .ok_or_else(|| "winit backend: Could not retrieve DOM document".to_string())?
                .get_element_by_id("canvas")
                .and_then(|canvas_elem| canvas_elem.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            {
                web_attrs = web_attrs.with_canvas(Some(html_canvas));
            }

            // Don't activate the window by default, as that will cause the page to scroll,
            // ignoring any existing anchors.
            attrs = attrs.with_platform_attributes(Box::new(web_attrs)).with_active(false);
        };

        Ok(attrs)
    }

    /// Draw the items of the specified `component` in the given window.
    pub fn draw(&self) -> Result<(), PlatformError> {
        if matches!(self.shown.get(), WindowVisibility::Hidden) {
            return Ok(()); // caller bug, doesn't make sense to call draw() when not shown
        }

        self.pending_redraw.set(false);

        // `Occluded(false)` requests the skipped frame.
        #[cfg(target_os = "ios")]
        if crate::ios::is_in_background() {
            return Ok(());
        }

        #[cfg(target_os = "windows")]
        self.mark_windows_update_region_dirty();

        if let Some(winit_window) = self.winit_window_or_none.borrow().as_window() {
            // on macOS we sometimes don't get a resize event after calling
            // request_surface_size(), it returning None (promising a resize event), and then delivering RedrawRequested. To work around this,
            // catch up here to ensure the renderer can resize the surface correctly.
            // Note: On displays with a scale factor != 1, we get a scale factor change
            // event and a resize event, so all is good.
            if self.pending_resize_event_after_show.take() {
                self.resize_event(winit_window.surface_size())?;
            }
        }

        let renderer = self.renderer();
        let outcome = renderer.render(self.window());
        // A timeout or an error ends the wait as well, so that the window can't stay invisible.
        #[cfg(target_os = "macos")]
        if !matches!(outcome, Ok(DrawOutcome::Occluded | DrawOutcome::Skipped)) {
            self.reveal_on_first_frame.take();
        }
        if matches!(outcome?, DrawOutcome::Success) {
            self.has_presentable_frame.set(true);
        } else {
            // Frame was skipped (e.g. surface occluded). pending_redraw was already
            // cleared above, so re-arm it so we try again.
            self.request_redraw();
        }

        Ok(())
    }

    pub fn winit_window(&self) -> Option<Arc<dyn winit::window::Window>> {
        self.winit_window_or_none.borrow().as_window()
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn with_keyboard_curve_sampler<R>(
        &self,
        f: impl FnOnce(&super::ios::KeyboardCurveSampler) -> R,
    ) -> Option<R> {
        let winit_window_or_none = self.winit_window_or_none.borrow();
        if let WinitWindowOrNone::HasWindow { keyboard_curve_sampler, .. } = &*winit_window_or_none
        {
            Some(f(keyboard_curve_sampler))
        } else {
            None
        }
    }

    #[cfg(muda)]
    fn menubar(&self) -> Option<vtable::VRc<MenuVTable>> {
        self.menubar_weak.borrow().as_ref().and_then(vtable::VWeak::upgrade)
    }

    #[cfg(muda)]
    pub fn rebuild_menubar(&self) {
        let WinitWindowOrNone::HasWindow {
            window: winit_window,
            muda_adapter: maybe_muda_adapter,
            ..
        } = &*self.winit_window_or_none.borrow()
        else {
            return;
        };
        let mut maybe_muda_adapter = maybe_muda_adapter.borrow_mut();
        let Some(muda_adapter) = maybe_muda_adapter.as_mut() else { return };
        let menubar = self.menubar();
        muda_adapter.rebuild_menu(&**winit_window, menubar.as_ref(), MudaType::Menubar);
    }

    #[cfg(muda)]
    pub fn muda_event(&self, generation: u64, entry_id: usize, muda_type: MudaType) {
        let Ok(maybe_muda_adapter) = std::cell::Ref::filter_map(
            self.winit_window_or_none.borrow(),
            |winit_window_or_none| match (winit_window_or_none, muda_type) {
                (WinitWindowOrNone::HasWindow { muda_adapter, .. }, MudaType::Menubar) => {
                    Some(muda_adapter)
                }
                (
                    WinitWindowOrNone::HasWindow { context_menu_muda_adapter, .. },
                    MudaType::Context,
                ) => Some(context_menu_muda_adapter),
                (WinitWindowOrNone::None(..), _) => None,
            },
        ) else {
            return;
        };
        let maybe_muda_adapter = maybe_muda_adapter.borrow();
        let Some(muda_adapter) = maybe_muda_adapter.as_ref() else { return };
        match muda_type {
            MudaType::Menubar => {
                let Some(menu) = self.menubar() else { return };
                muda_adapter.invoke(&menu, generation, entry_id);
            }
            MudaType::Context => {
                let menu = self.context_menu.borrow();
                let Some(menu) = menu.as_ref() else { return };
                muda_adapter.invoke(menu, generation, entry_id);
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn input_method_focused(&self) -> bool {
        match self.virtual_keyboard_helper.try_borrow() {
            Ok(vkh) => vkh.as_ref().map_or(false, |h| h.has_focus()),
            // the only location in which the virtual_keyboard_helper is mutably borrowed is from
            // show_virtual_keyboard, which means we have the focus
            Err(_) => true,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn input_method_focused(&self) -> bool {
        false
    }

    // Requests for the window to be resized. Returns true if the window was resized immediately,
    // or if it will be resized later (false).
    fn resize_window(&self, size: winit::dpi::Size) -> Result<bool, PlatformError> {
        if platform_dictates_window_size() {
            // The platform's size wins: re-announce it so the window item snaps back to it.
            self.resize_event(physical_size_to_winit(self.size.get()))?;
            return Ok(true);
        }
        match &*self.winit_window_or_none.borrow() {
            WinitWindowOrNone::HasWindow { window, .. } => {
                self.physical_size_before_scale_factor.set(None);
                let size = size_for_winit(size);
                if let Some(size) = window.request_surface_size(size) {
                    // On wayland we might not get a WindowEvent::Resized, so resize the EGL surface right away.
                    self.resize_event(size)?;
                    Ok(true)
                } else {
                    self.pending_requested_size.set(size.into());
                    // None means that we'll get a `WindowEvent::Resized` later
                    Ok(false)
                }
            }
            WinitWindowOrNone::None(attributes) => {
                attributes.borrow_mut().surface_size = Some(size);
                // Other platforms know the scale factor at creation. Applying the size again on a
                // later change would undo winit keeping the logical size (#15092).
                if let winit::dpi::Size::Physical(physical) = size
                    && self.shared_backend_data.is_wayland
                {
                    self.physical_size_before_scale_factor.set(Some(physical));
                }
                // The scale factor is not known yet: the resize event after creation corrects
                // the window item.
                let scale_factor = self.window().scale_factor() as _;
                self.resize_event(size.to_physical(scale_factor))?;
                Ok(true)
            }
        }
    }

    pub fn resize_event(&self, size: winit::dpi::PhysicalSize<u32>) -> Result<(), PlatformError> {
        self.pending_resize_event_after_show.set(false);
        if self.physical_size_before_scale_factor.get().is_some_and(|requested| requested != size) {
            self.physical_size_before_scale_factor.set(None);
        }
        // When a window is minimized on Windows, we get a move event to an off-screen position
        // and a resize even with a zero size. Don't forward that, especially not to the renderer,
        // which might panic when trying to create a zero-sized surface.
        if size.width > 0 && size.height > 0 {
            let physical_size = physical_size_to_slint(&size);
            self.size.set(physical_size);
            self.pending_requested_size.set(None);
            let scale_factor = WindowInner::from_pub(self.window()).scale_factor();

            let size = physical_size.to_logical(scale_factor);
            self.window().dispatch_event_with_result(WindowEvent::Resized { size })?;

            WindowInner::from_pub(self.window())
                .set_window_item_safe_area(self.safe_area_inset().to_logical(scale_factor));

            // Workaround fox winit not sync'ing CSS size of the canvas (the size shown on the browser)
            // with the width/height attribute (the size of the viewport/GL surface)
            // If they're not in sync, the UI would be shown as scaled
            #[cfg(target_arch = "wasm32")]
            if let Some(winit_window) = self.winit_window_or_none.borrow().as_window() {
                if let Some(html_canvas) = winit_window.canvas() {
                    html_canvas.set_width(physical_size.width);
                    html_canvas.set_height(physical_size.height);
                }
            }
        }
        Ok(())
    }

    pub fn set_accent_color(&self, color: Color) {
        WindowInner::from_pub(self.window()).context().set_accent_color(color);
    }

    fn query_system_accent_color() -> Color {
        core::cfg_select! {
            target_os = "windows" => {
                use windows::Win32::Graphics::{
                    Dwm::DwmGetColorizationColor,
                    Gdi::{GetSysColor, COLOR_HIGHLIGHT},
                };

                let mut argb = 0u32;
                let mut _opaque_blend = windows::core::BOOL::default();
                if unsafe { DwmGetColorizationColor(&mut argb, &mut _opaque_blend) }.is_ok() {
                    let a = ((argb >> 24) & 0xFF) as u8;
                    let r = ((argb >> 16) & 0xFF) as u8;
                    let g = ((argb >> 8) & 0xFF) as u8;
                    let b = (argb & 0xFF) as u8;
                    return Color::from_argb_u8(a, r, g, b);
                }

                let colorref = unsafe { GetSysColor(COLOR_HIGHLIGHT) };
                let r = (colorref & 0xFF) as u8;
                let g = ((colorref >> 8) & 0xFF) as u8;
                let b = ((colorref >> 16) & 0xFF) as u8;
                Color::from_argb_u8(255, r, g, b)
            }
            target_os = "macos" => {
                use objc2::ClassType;
                use objc2_app_kit::{NSColor, NSColorType};
                // controlAccentColor is only available on macOS 10.14 and later.
                // Probe for it so that older systems fall back to the default palette
                // instead of aborting with an unrecognized-selector exception.
                if !NSColor::class().metaclass().responds_to(objc2::sel!(controlAccentColor)) {
                    return Color::default();
                }
                let color = NSColor::controlAccentColor();
                color.colorUsingType(NSColorType::ComponentBased).map(|c| {
                    let r = c.redComponent() as f32;
                    let g = c.greenComponent() as f32;
                    let b = c.blueComponent() as f32;
                    let a = c.alphaComponent() as f32;
                    Color::from_argb_f32(a, r, g, b)
                }).unwrap_or_default()
            }
            target_arch = "wasm32" => {
                query_wasm_accent_color()
            }
            _ => {
                // Linux: set by XDG settings watcher; other platforms: not available
                Color::default()
            }
        }
    }

    /// Re-query the system accent color. Called on theme changes.
    pub fn update_accent_color(&self) {
        let color = Self::query_system_accent_color();
        if color != Color::default() {
            self.set_accent_color(color);
        }
    }

    pub fn set_color_scheme(&self, scheme: ColorScheme) {
        WindowInner::from_pub(self.window()).context().set_color_scheme(scheme);

        // Update the menubar theme
        #[cfg(all(target_os = "windows", muda))]
        if let WinitWindowOrNone::HasWindow {
            window: winit_window,
            muda_adapter: maybe_muda_adapter,
            ..
        } = &*self.winit_window_or_none.borrow()
        {
            if let Some(muda_adapter) = maybe_muda_adapter.borrow().as_ref() {
                muda_adapter.set_menubar_theme(&**winit_window, scheme);
            };
        }

        // Inform winit about the selected color theme, so that the window decoration is drawn correctly.
        #[cfg(xdg_desktop_settings)]
        if let Some(winit_window) = self.winit_window() {
            winit_window.set_theme(match scheme {
                ColorScheme::Unknown => None,
                ColorScheme::Dark => Some(winit::window::Theme::Dark),
                ColorScheme::Light => Some(winit::window::Theme::Light),
                _ => None,
            });
        }
    }

    #[cfg(target_os = "ios")]
    pub fn set_platform_default_font_size(&self, size: i_slint_core::lengths::LogicalLength) {
        WindowInner::from_pub(self.window()).context().set_platform_default_font_size(Some(size));
    }

    /// Windows invalidates what a window shows when its scale factor changes, which the buffer
    /// age a software surface reports doesn't account for. winit hands over the redraw before it
    /// validates the region, so it can still be read here.
    #[cfg(target_os = "windows")]
    fn mark_windows_update_region_dirty(&self) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::Graphics::Gdi::GetUpdateRect;

        let Some(winit_window) = self.winit_window_or_none.borrow().as_window() else { return };
        let Ok(window_handle) = winit_window.window_handle() else { return };
        let RawWindowHandle::Win32(win32_handle) = window_handle.as_raw() else { return };
        let hwnd = HWND(win32_handle.hwnd.get() as *mut core::ffi::c_void);

        let mut update_rect = RECT::default();
        if !unsafe { GetUpdateRect(hwnd, Some(&mut update_rect), false) }.as_bool() {
            return;
        }

        let physical_rect = euclid::Box2D::<i32, PhysicalPx>::new(
            euclid::point2(update_rect.left, update_rect.top),
            euclid::point2(update_rect.right, update_rect.bottom),
        )
        .to_rect()
        .cast::<Coord>();
        let logical_rect: LogicalRect =
            physical_rect / ScaleFactor::new(self.window().scale_factor());
        self.renderer().as_core_renderer().mark_dirty_region(logical_rect.into());
    }

    pub fn window_state_event(&self) {
        let Some(winit_window) = self.winit_window_or_none.borrow().as_window() else { return };
        if winit_window.window_type() != WindowType::Window {
            return;
        }

        if let Some(minimized) = winit_window.is_minimized() {
            self.minimized.set(minimized);
            if minimized != self.window().is_minimized() {
                self.window().set_minimized(minimized);
            }
        }

        // The method winit::Window::is_maximized returns false when the window
        // is minimized, even if it was previously maximized. We have to ensure
        // that we only update the internal maximized state when the window is
        // not minimized. Otherwise, the window would be restored in a
        // non-maximized state even if it was maximized before being minimized.
        //
        // On macOS, winit's `is_maximized` temporarily makes a window titled and resizable.
        // AppKit then moves the window below the menu bar and emits another resize
        // (rust-windowing/winit#4071).
        // The user can't zoom a window that lacks either, so the last requested state is accurate.
        #[cfg(target_os = "macos")]
        let maximized = if crate::macos::ns_view(winit_window.as_ref())
            .and_then(|view| view.window())
            .is_some_and(|ns_window| {
                use objc2_app_kit::NSWindowStyleMask;
                ns_window
                    .styleMask()
                    .contains(NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable)
            }) {
            winit_window.is_maximized()
        } else {
            self.maximized.get()
        };
        #[cfg(not(target_os = "macos"))]
        let maximized = winit_window.is_maximized();
        if !self.window().is_minimized() {
            self.maximized.set(maximized);
            if maximized != self.window().is_maximized() {
                self.window().set_maximized(maximized);
            }
        }

        // NOTE: Fullscreen overrides maximized so if both are true then the
        // window will remain in fullscreen. Fullscreen must be false to switch
        // to maximized.
        let fullscreen = winit_window.fullscreen().is_some();
        if fullscreen != self.window().is_fullscreen() {
            self.window().set_fullscreen(fullscreen);
        }
    }

    #[cfg(enable_accesskit)]
    pub(crate) fn accesskit_adapter(
        &self,
    ) -> Option<std::cell::Ref<'_, RefCell<crate::accesskit::AccessKitAdapter>>> {
        std::cell::Ref::filter_map(
            self.winit_window_or_none.try_borrow().ok()?,
            |wor: &WinitWindowOrNone| match wor {
                WinitWindowOrNone::HasWindow { accesskit_adapter, .. } => Some(accesskit_adapter),
                WinitWindowOrNone::None(..) => None,
            },
        )
        .ok()
    }

    #[cfg(enable_accesskit)]
    pub(crate) fn with_access_kit_adapter_from_weak_window_adapter(
        self_weak: Weak<Self>,
        callback: impl FnOnce(&RefCell<crate::accesskit::AccessKitAdapter>),
    ) {
        let Some(self_) = self_weak.upgrade() else { return };
        let winit_window_or_none = self_.winit_window_or_none.borrow();
        match &*winit_window_or_none {
            WinitWindowOrNone::HasWindow { accesskit_adapter, .. } => callback(accesskit_adapter),
            WinitWindowOrNone::None(..) => {}
        }
    }

    /// Register an observer for macOS system color changes so that
    /// the accent color updates live when the user changes it in System Settings.
    #[cfg(target_os = "macos")]
    fn setup_macos_color_observer(&self) {
        let self_weak = self.self_weak.clone();
        let block =
            block2::RcBlock::new(move |_: core::ptr::NonNull<objc2_foundation::NSNotification>| {
                if let Some(adapter) = self_weak.upgrade() {
                    adapter.update_accent_color();
                }
            });
        let observer = unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(objc2_app_kit::NSSystemColorsDidChangeNotification),
                    None,
                    None,
                    &block,
                )
        };
        let _ = self.macos_color_observer.set(observer);
    }

    pub fn activation_changed(&self, is_active: bool) -> Result<(), PlatformError> {
        let have_focus = is_active || self.input_method_focused();
        let slint_window = self.window();
        let runtime_window = WindowInner::from_pub(slint_window);
        // We don't render popups as separate windows yet, so treat
        // focus to be the same as being active.
        if have_focus != runtime_window.active() {
            slint_window.dispatch_event_with_result(
                corelib::platform::WindowEvent::WindowActiveChanged(have_focus),
            )?;
        }

        #[cfg(all(muda, target_os = "macos"))]
        {
            if let WinitWindowOrNone::HasWindow { muda_adapter, .. } =
                &*self.winit_window_or_none.borrow()
            {
                if muda_adapter.borrow().is_none()
                    && self.muda_enable_default_menu_bar
                    && self.menubar().is_none()
                {
                    *muda_adapter.borrow_mut() =
                        Some(crate::muda::MudaAdapter::setup_default_menu_bar()?);
                }

                if let Some(muda_adapter) = muda_adapter.borrow().as_ref() {
                    muda_adapter.window_activation_changed(is_active);
                }
            }
        }

        Ok(())
    }

    pub(crate) fn dispatch_internal_event(
        &self,
        event: impl Into<corelib::platform::InternalEvent>,
    ) {
        self.window().dispatch_event(WindowEvent::internal(event));
    }

    /// Returns the window this popup was opened from, or `None` if this isn't a popup.
    fn popup_parent(&self) -> Option<Rc<Self>> {
        let window = WindowInner::from_pub(self.window());
        if !window.is_popup() {
            return None;
        }
        let parent = window.parent_window_adapter()?;
        let parent = parent
            .internal(corelib::InternalToken)
            .and_then(|wa| (wa as &dyn core::any::Any).downcast_ref::<Self>())?;
        parent.self_weak.upgrade()
    }

    #[cfg(muda)]
    fn release_buttons_consumed_by_native_menu(&self) {
        if self.pressed_buttons.replace(0) == 0 {
            return;
        }
        self.pointer_grab_target.take();
        let self_weak = self.self_weak.clone();
        i_slint_core::timers::Timer::single_shot(Default::default(), move || {
            if let Some(this) = self_weak.upgrade() {
                this.dispatch_internal_event(BackendMouseEvent::Exit);
            }
        });
    }

    /// Yields this window and its parent windows, each with `position` in its own logical
    /// coordinates. Stops at a popup whose position the platform doesn't report.
    fn ancestors(&self, position: LogicalPoint) -> impl Iterator<Item = (Rc<Self>, LogicalPoint)> {
        let mut first = self.self_weak.upgrade().map(|this| (this, position));
        let mut previous: Option<(Rc<Self>, LogicalPoint)> = None;
        // Unlike `std::iter::successors`, this steps to the parent only when asked for it,
        // because `outer_position()` can be a round trip to the X server.
        std::iter::from_fn(move || {
            let current = match previous.take() {
                None => first.take()?,
                Some((window, position)) => {
                    let parent = window.popup_parent()?;
                    // winit reports a popup's outer position relative to its parent's content area.
                    let origin = window.winit_window()?.outer_position().ok()?.cast();
                    let origin = physical_position_to_slint(origin, window.window().scale_factor());
                    (parent, position + origin.to_vector())
                }
            };
            previous = Some(current.clone());
            Some(current)
        })
    }

    /// Returns whether this window is `other` or one of its parents.
    pub(crate) fn is_ancestor_of(&self, other: &Rc<Self>) -> bool {
        std::iter::successors(Some(other.clone()), |window| window.popup_parent())
            .any(|window| core::ptr::eq(&*window, self))
    }

    /// Returns the window that should receive a mouse event at `position`, and the position
    /// in that window: the window that received the press while a button is held,
    /// otherwise the innermost window under the pointer.
    /// While a popup grabs the pointer, the platform delivers the events over the parent windows
    /// to the popup.
    fn pointer_target(&self, position: LogicalPoint) -> (Rc<Self>, LogicalPoint) {
        let grab = self.pointer_grab_target.borrow().upgrade();
        if let Some(grab) = grab
            && let Some(target) =
                self.ancestors(position).find(|(window, _)| Rc::ptr_eq(window, &grab))
        {
            return target;
        }
        let mut target = None;
        for (window, position) in self.ancestors(position) {
            let size = window.size.get().to_logical(window.window().scale_factor());
            if LogicalRect::from_size(logical_size_from_api(size)).contains(position) {
                return (window, position);
            }
            target = Some((window, position));
        }
        target.expect("adapter is alive while handling its events")
    }

    /// Handles a winit window event for this window: applies the window event filter, feeds
    /// accesskit, updates the cursor and dispatches the corresponding Slint event.
    /// The event loop is needed to create the custom cursor.
    pub(crate) fn dispatch_winit_window_event(
        &self,
        event_loop: &dyn ActiveEventLoop,
        winit_window: &dyn winit::window::Window,
        event: &WinitWindowEvent,
    ) -> Result<(), PlatformError> {
        if let Some(mut window_event_filter) = self.window_event_filter.take() {
            let event_result = window_event_filter(self.window(), event);
            self.window_event_filter.set(Some(window_event_filter));

            match event_result {
                EventResult::PreventDefault => return Ok(()),
                EventResult::Propagate => (),
            }
        }

        // A hook that ran before may have hidden the window, and then the event is about a
        // window this adapter let go of.
        if self.winit_window().is_none() {
            return Ok(());
        }

        #[cfg(enable_accesskit)]
        self.accesskit_adapter()
            .expect("internal error: accesskit adapter must exist when window exists")
            .borrow_mut()
            .process_event(winit_window, event);

        let runtime_window = WindowInner::from_pub(self.window());
        self.maybe_set_custom_cursor(event_loop, winit_window);
        if !matches!(event, WinitWindowEvent::PointerMoved { .. }) {
            self.shared_backend_data.flush_pending_mouse_move();
        }

        #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
        match event {
            WinitWindowEvent::RedrawRequested => self.draw()?,
            WinitWindowEvent::SurfaceResized(size) => {
                let resized = self.resize_event(*size);

                // Entering fullscreen, maximizing or minimizing the window will
                // trigger a resize event. We need to update the internal window
                // state to match the actual window state. We simulate a "window
                // state event" since there is not an official event for it yet.
                // See: https://github.com/rust-windowing/winit/issues/2334
                self.window_state_event();

                // Some platforms (e.g., Windows) may not emit an Occluded event when minimized,
                // so manually mark the window as occluded if its size is zero.
                #[cfg(target_os = "windows")]
                {
                    if size.width == 0 || size.height == 0 {
                        self.renderer.occluded(true);
                    }
                }

                resized?;
            }
            WinitWindowEvent::CloseRequested => {
                self.window()
                    .dispatch_event_with_result(corelib::platform::WindowEvent::CloseRequested)?;
            }
            WinitWindowEvent::Destroyed => {
                WindowInner::from_pub(self.window()).close_as_popup();
            }
            WinitWindowEvent::Focused(have_focus) => {
                // Work around https://github.com/rust-windowing/winit/issues/4371
                let have_focus =
                    if cfg!(target_os = "macos") { winit_window.has_focus() } else { *have_focus };
                self.activation_changed(have_focus)?;
                #[cfg(target_os = "windows")]
                if have_focus {
                    WindowInner::from_pub(self.window())
                        .context()
                        .set_motion_preference(crate::windows_settings::motion_preference());
                }
            }

            WinitWindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                let key_code = event.logical_key.clone();
                // For now: Match Qt's behavior of mapping command to control and control to meta (LWin/RWin).
                let swap_cmd_ctrl = i_slint_core::is_apple_platform();

                let key_code = if swap_cmd_ctrl {
                    #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
                    match key_code {
                        winit::keyboard::Key::Named(winit::keyboard::NamedKey::Control) => {
                            winit::keyboard::Key::Named(winit::keyboard::NamedKey::Meta)
                        }
                        winit::keyboard::Key::Named(winit::keyboard::NamedKey::Meta) => {
                            winit::keyboard::Key::Named(winit::keyboard::NamedKey::Control)
                        }
                        code => code,
                    }
                } else {
                    key_code
                };

                fn to_slint_key(event: &winit::event::KeyEvent, key_code: &Key) -> SharedString {
                    macro_rules! winit_key_to_char {
                        ($($char:literal # $name:ident # $($shifted:ident)? $(=> $($_muda:ident)? # $($_qt:ident)|* # $($winit:ident $(($pos:ident))?)|* # $($_xkb:ident)|* )? ;)*) => {
                            #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
                            match key_code {
                                $( $( $(
                                            winit::keyboard::Key::Named(winit::keyboard::NamedKey::$winit)
                                            $(if event.location == winit::keyboard::KeyLocation::$pos)?
                                            => $char.into(),
                                )* )? )*
                                    winit::keyboard::Key::Character(str) => str.as_str().into(),
                                _ => {
                                    if let Some(text) = &event.text {
                                        text.as_str().into()
                                    } else {
                                        "".into()
                                    }
                                }
                            }
                        }
                    }
                    i_slint_common::for_each_keys!(winit_key_to_char)
                }
                #[allow(unused_mut)]
                let mut text = to_slint_key(event, &key_code);

                #[cfg(target_os = "windows")]
                let text_without_modifiers = {
                    // On Windows, if Ctrl+Alt is pressed with a key that does not use
                    // AltGr for remapping, we need to fall back to the
                    // key_without_modifiers.
                    //
                    // See: https://github.com/rust-windowing/winit/issues/2945
                    //
                    // The text_without_modifiers also let's us disambiguate between a Ctrl+Alt
                    // combination used to imply AltGr or not.
                    // The latter case should be treated as a shortcut, the former should not.
                    let text_without_modifiers = to_slint_key(event, &event.key_without_modifiers);
                    // Skip the fallback for dead keys so the accent composes instead of being inserted.
                    if text.is_empty()
                        && !text_without_modifiers.is_empty()
                        && !matches!(event.logical_key, winit::keyboard::Key::Dead(_))
                    {
                        text = text_without_modifiers.clone();
                    }
                    text_without_modifiers
                };

                if text.is_empty() {
                    // Failed to translate the key event
                    return Ok(());
                }

                if *is_synthetic {
                    // Synthetic event are sent when the focus is acquired, for all the keys currently pressed.
                    // Don't forward these keys other than modifiers to the app
                    use winit::keyboard::{Key::Named, NamedKey as N};
                    if !matches!(
                        key_code,
                        Named(N::Control | N::Shift | N::Meta | N::Alt | N::AltGraph),
                    ) {
                        return Ok(());
                    }
                }

                let event_type = match event.state {
                    winit::event::ElementState::Pressed => KeyEventType::KeyPressed,
                    winit::event::ElementState::Released => KeyEventType::KeyReleased,
                };
                let mut key_event = KeyEvent::default();
                key_event.text = text;
                key_event.repeat = event.repeat;

                let event = InternalKeyEvent {
                    key_event,
                    event_type,
                    #[cfg(target_os = "windows")]
                    text_without_modifiers,
                    ..Default::default()
                };

                self.dispatch_internal_event(event);
            }
            WinitWindowEvent::ModifiersChanged(modifiers) => {
                // A modifier's release can arrive as a key that doesn't map to the modifier,
                // such as Shift's `Caps_Lock` level with xkb's `shift:both_capslock_cancel` (#14429).
                let state = modifiers.state();
                let mut held = corelib::items::KeyboardModifiers::default();
                held.alt = state.alt_key();
                held.shift = state.shift_key();
                (held.control, held.meta) = if i_slint_core::is_apple_platform() {
                    (state.meta_key(), state.control_key())
                } else {
                    (state.control_key(), state.meta_key())
                };
                WindowInner::from_pub(self.window()).release_modifiers_not_held(held);
            }
            WinitWindowEvent::Ime(winit::event::Ime::Preedit(string, preedit_selection)) => {
                self.ime_composing.set(!string.is_empty());
                let event = InternalKeyEvent {
                    event_type: KeyEventType::UpdateComposition,
                    preedit_text: string.into(),
                    preedit_selection: preedit_selection.map(|e| e.0 as i32..e.1 as i32),
                    ..Default::default()
                };
                self.dispatch_internal_event(event);
            }
            WinitWindowEvent::Ime(winit::event::Ime::Commit(string)) => {
                self.ime_composing.set(false);
                let mut key_event = KeyEvent::default();
                key_event.text = string.into();
                let event = InternalKeyEvent {
                    event_type: KeyEventType::CommitComposition,
                    key_event,
                    ..Default::default()
                };
                self.dispatch_internal_event(event);
            }
            WinitWindowEvent::PointerMoved { device_id, position, source, primary, .. } => {
                let logical = physical_position_to_slint(*position, runtime_window.scale_factor());

                if *primary {
                    self.cursor_pos.set(logical);
                    self.current_resize_direction.set(handle_cursor_move_for_resize(
                        winit_window,
                        *position,
                        self.current_resize_direction.get(),
                        runtime_window
                            .window_item()
                            .map_or(Default::default(), |w| w.as_pin_ref().resize_border_width()),
                    ));
                }

                if let winit::event::PointerSource::Touch { finger_id, .. } = source {
                    self.dispatch_touch_event((*device_id, *finger_id), logical, TouchPhase::Moved);
                } else {
                    let (target, position) = self.pointer_target(logical);
                    // winit sends this event at a very high frequency, so coalesce the moves.
                    self.shared_backend_data.buffer_mouse_move(&target, position);
                    if self.pressed_buttons.get() != 0 {
                        // A held-button move may cross a DragArea's threshold and start a
                        // native drag. That must happen while the platform's pointer grab is
                        // still active, so flush it right away instead of leaving it buffered
                        // (a deferred start gets cancelled).
                        self.shared_backend_data.flush_pending_mouse_move();
                    }
                }
            }
            WinitWindowEvent::PointerLeft { device_id, kind, primary, .. } => {
                if let winit::event::PointerKind::Touch(finger_id) = kind {
                    self.dispatch_touch_event(
                        (*device_id, *finger_id),
                        self.cursor_pos.get(),
                        TouchPhase::Cancelled,
                    );
                } else if *primary
                    && (cfg!(target_arch = "wasm32") || self.pressed_buttons.get() == 0)
                {
                    // On the html canvas, we don't get the mouse move or release event when outside the canvas. So we have no choice but canceling the event
                    self.pressed_buttons.set(0);
                    self.pointer_grab_target.take();
                    self.dispatch_internal_event(BackendMouseEvent::Exit);
                }
            }
            WinitWindowEvent::MouseWheel { delta, phase, .. } => {
                let (delta_x, delta_y) = match delta {
                    winit::event::MouseScrollDelta::LineDelta(lx, ly) => (lx * 60., ly * 60.),
                    winit::event::MouseScrollDelta::PixelDelta(d) => {
                        let d = d.to_logical(runtime_window.scale_factor() as f64);
                        (d.x, d.y)
                    }
                    _ => return Ok(()),
                };
                let phase = winit_touch_phase(*phase);
                self.dispatch_internal_event(BackendMouseEvent::Wheel {
                    position: self.cursor_pos.get(),
                    delta_x,
                    delta_y,
                    phase,
                });
            }
            WinitWindowEvent::PointerButton { device_id, state, position, button, .. } => {
                use winit::event::{ButtonSource as S, MouseButton as B};

                let logical = physical_position_to_slint(*position, runtime_window.scale_factor());

                let button = match button {
                    S::Mouse(B::Left) => PointerEventButton::Left,
                    S::Mouse(B::Right) => PointerEventButton::Right,
                    S::Mouse(B::Middle) => PointerEventButton::Middle,
                    S::Mouse(B::Back) => PointerEventButton::Back,
                    S::Mouse(B::Forward) => PointerEventButton::Forward,
                    S::Mouse(_) => PointerEventButton::Other,
                    S::Touch { finger_id, .. } => {
                        let phase = match state {
                            winit::event::ElementState::Pressed => TouchPhase::Started,
                            winit::event::ElementState::Released => TouchPhase::Ended,
                        };
                        self.dispatch_touch_event((*device_id, *finger_id), logical, phase);
                        return Ok(());
                    }
                    S::TabletTool { .. } => PointerEventButton::Other,
                    S::Unknown(_) => PointerEventButton::Other,
                    _ => PointerEventButton::Other,
                };

                // For the events that carry no position of their own.
                self.cursor_pos.set(logical);
                let button_bit = 1 << button as u8;

                let pressed = state.is_pressed();
                if pressed
                    && button == PointerEventButton::Left
                    && self.current_resize_direction.get().is_some()
                {
                    handle_resize(winit_window, self.current_resize_direction.get());
                    return Ok(());
                }

                let previously_held = self.pressed_buttons.get();
                let held = if pressed {
                    previously_held | button_bit
                } else {
                    previously_held & !button_bit
                };
                self.pressed_buttons.set(held);
                let (target, position) = self.pointer_target(logical);
                if held == 0 {
                    self.pointer_grab_target.take();
                } else if previously_held == 0 {
                    self.pointer_grab_target.replace(Rc::downgrade(&target));
                }
                let ev = if pressed {
                    BackendMouseEvent::Pressed {
                        position,
                        button,
                        click_count: 0,
                        touch_finger_id: 0,
                    }
                } else {
                    BackendMouseEvent::Released {
                        position,
                        button,
                        click_count: 0,
                        touch_finger_id: 0,
                    }
                };
                target.dispatch_internal_event(ev);
            }
            WinitWindowEvent::ScaleFactorChanged { scale_factor, surface_size_writer } => {
                if std::env::var("SLINT_SCALE_FACTOR").is_err() {
                    self.window().dispatch_event_with_result(
                        corelib::platform::WindowEvent::ScaleFactorChanged {
                            scale_factor: *scale_factor as f32,
                        },
                    )?;
                    if let Some(physical) = self.physical_size_before_scale_factor.take() {
                        surface_size_writer.clone().request_surface_size(physical).ok();
                    }
                    // TODO: otherwise send a resize event or try to keep the logical size the same.
                }
            }
            WinitWindowEvent::ThemeChanged(theme) => {
                self.set_color_scheme(match theme {
                    winit::window::Theme::Dark => ColorScheme::Dark,
                    winit::window::Theme::Light => ColorScheme::Light,
                });
                self.update_accent_color();
            }
            WinitWindowEvent::Occluded(occluded) => {
                self.renderer.occluded(*occluded);

                // wgpu hands out no drawable while the window isn't visible, see
                // `macos::RevealOnFirstFrame`. Draw now instead of at the next display link tick.
                #[cfg(target_os = "macos")]
                if !*occluded && self.pending_redraw.get() {
                    self.draw()?;
                }

                // UIKit still reports the app as in the background at this point, so `draw()` would skip.
                #[cfg(target_os = "ios")]
                if !*occluded {
                    self.request_redraw();
                }

                // Same hack as in the Resized arm above, so that we handle Minimized changes
                self.window_state_event();
            }
            // Note: winit's PinchGesture does not carry a position; we use the last
            // known cursor position as the best available approximation. On macOS
            // trackpads, CursorMoved events typically precede gesture events.
            WinitWindowEvent::PinchGesture { delta, phase, .. } => {
                self.dispatch_internal_event(BackendMouseEvent::PinchGesture {
                    position: self.cursor_pos.get(),
                    delta: *delta as f32,
                    phase: winit_touch_phase(*phase),
                });
            }
            WinitWindowEvent::RotationGesture { delta, phase, .. } => {
                // macOS/winit: positive = counterclockwise. Negate to match
                // Slint convention (positive = clockwise).
                self.dispatch_internal_event(BackendMouseEvent::RotationGesture {
                    position: self.cursor_pos.get(),
                    delta: -delta,
                    phase: winit_touch_phase(*phase),
                });
            }
            // A native drag we started has finished. The core knows which drag is in flight, so
            // we only report the negotiated action (`None` for a cancel).
            WinitWindowEvent::OutgoingDragDropped { action, .. } => {
                runtime_window.report_drag_finished(drag_and_drop::dnd_action_to_slint(*action));
            }
            WinitWindowEvent::OutgoingDragCanceled { .. } => {
                runtime_window.report_drag_finished(corelib::items::DragAction::None);
            }
            // An incoming native drag (maybe from another app) entered or moved over the window.
            // Fetch the data lazily, dispatch it to the DropAreas, and report which actions are
            // valid so the OS shows the right cursor.
            WinitWindowEvent::DragEntered { id, position } => {
                // Fetch the payload. We can only tell whether a DropArea accepts it, and report
                // the valid actions to the OS, once it arrives (in `DataTransferReceived` below).
                for hint in [
                    winit::data_transfer::TypeHint::Plaintext,
                    winit::data_transfer::TypeHint::Image { extension_hint: None },
                    winit::data_transfer::TypeHint::UriList,
                ] {
                    let _ = event_loop.fetch_data_transfer(*id, &hint);
                }
                if let Some(position) = position {
                    self.cursor_pos
                        .set(physical_position_to_slint(*position, runtime_window.scale_factor()));
                }
            }
            WinitWindowEvent::DragPosition { id, position, proposed_action } => {
                self.cursor_pos
                    .set(physical_position_to_slint(*position, runtime_window.scale_factor()));
                // Only evaluate once the payload has arrived, so `can-drop` sees the data.
                if self.has_incoming_data(*id) {
                    let proposed = drag_and_drop::proposed_action_or_copy(*proposed_action);
                    self.dispatch_and_report_incoming(event_loop, runtime_window, *id, proposed);
                }
            }
            WinitWindowEvent::DragDropped { id, proposed_action } => {
                let proposed = drag_and_drop::proposed_action_or_copy(*proposed_action);
                self.dispatch_incoming_drag(runtime_window, *id, proposed, true);
                self.shared_backend_data.incoming_transfers.borrow_mut().remove(id);
            }
            WinitWindowEvent::DragLeft { id } => {
                runtime_window.process_drag_event(corelib::input::BackendDragEvent::Leave);
                self.shared_backend_data.incoming_transfers.borrow_mut().remove(id);
            }
            WinitWindowEvent::DataTransferReceived { id, value, .. } => {
                // Every type fetched in `DragEntered` arrives in its own event and
                // accumulates on the same transfer, so a drag offering several
                // representations delivers them all. Dispatch on the value's type rather
                // than probing each `try_as_*` accessor: those don't all check the type,
                // e.g. on X11 `try_as_string` on a URI list returns the raw `file://` lines.
                // The entry is only created once something decoded, so that a transfer
                // carrying nothing stays absent.
                #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
                let received = {
                    let mut transfers = self.shared_backend_data.incoming_transfers.borrow_mut();
                    match value.type_().hint() {
                        Some(winit::data_transfer::TypeHint::Plaintext) => {
                            value.try_as_string().ok().map(|text| {
                                transfers.entry(*id).or_default().set_plain_text(text.into())
                            })
                        }
                        Some(winit::data_transfer::TypeHint::Image { extension_hint }) => value
                            .try_as_bytes()
                            .ok()
                            .and_then(|bytes| {
                                drag_and_drop::decode_dropped_image(&bytes, extension_hint)
                            })
                            .map(|image| transfers.entry(*id).or_default().set_image(image)),
                        Some(winit::data_transfer::TypeHint::UriList) => value
                            .try_as_uris()
                            .ok()
                            .and_then(|uris| drag_and_drop::dropped_file_paths(&uris))
                            .map(|paths| transfers.entry(*id).or_default().set_file_paths(paths)),
                        _ => None,
                    }
                    .is_some()
                };
                if received {
                    // The payload is now available: evaluate the DropAreas at the current
                    // position and report the valid actions to the OS.
                    self.dispatch_and_report_incoming(
                        event_loop,
                        runtime_window,
                        *id,
                        corelib::items::DragAction::Copy,
                    );
                }
            }
            _ => {}
        }

        Ok(())
    }

    /// Maps a winit touch to the small i32 finger id used by the core library, claiming a slot
    /// when the touch starts and releasing it when it ends, then dispatches the touch event.
    fn dispatch_touch_event(
        &self,
        touch: crate::touch_finger_id::TouchId,
        position: LogicalPoint,
        phase: TouchPhase,
    ) {
        let id = match phase {
            TouchPhase::Started | TouchPhase::Moved => {
                Some(self.touch_finger_ids.borrow_mut().id_for(touch))
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.touch_finger_ids.borrow_mut().take(touch)
            }
        };
        if let Some(id) = id {
            self.dispatch_internal_event(corelib::platform::InternalEvent::Touch {
                id,
                position,
                phase,
                event_time: None,
                history: Default::default(),
            });
        }
    }

    /// Dispatch an incoming native drag as a `DragMove` (or `Drop`) to the item tree, using
    /// the data accumulated for `id`, and return the action a `DropArea` negotiated.
    fn dispatch_incoming_drag(
        &self,
        runtime_window: &WindowInner,
        id: winit::data_transfer::DataTransferId,
        proposed: corelib::items::DragAction,
        is_drop: bool,
    ) -> corelib::items::DragAction {
        let data = self
            .shared_backend_data
            .incoming_transfers
            .borrow()
            .get(&id)
            .cloned()
            .unwrap_or_default();
        let mut drop_event = corelib::items::DropEvent::default();
        drop_event.data = data;
        let cursor_pos = self.cursor_pos.get();
        drop_event.position = corelib::api::LogicalPosition::new(cursor_pos.x, cursor_pos.y);
        drop_event.proposed_action = proposed;
        // The OS already negotiated the source's allowed actions, so let any DropArea choice
        // through.
        let allowed = corelib::items::AllowedDragActions { copy: true, move_: true, link: true };
        let event = if is_drop {
            corelib::input::BackendDragEvent::Drop { event: drop_event, allowed }
        } else {
            corelib::input::BackendDragEvent::Move { event: drop_event, allowed }
        };
        runtime_window.process_drag_event(event).unwrap_or(corelib::items::DragAction::None)
    }

    /// Dispatch a `DragMove` for an incoming drag and report the resulting valid actions to the
    /// OS. Called once the payload has arrived, so `can-drop` sees the real data.
    fn dispatch_and_report_incoming(
        &self,
        event_loop: &dyn ActiveEventLoop,
        runtime_window: &WindowInner,
        id: winit::data_transfer::DataTransferId,
        proposed: corelib::items::DragAction,
    ) {
        let action = self.dispatch_incoming_drag(runtime_window, id, proposed, false);
        let _ = event_loop
            .set_valid_dnd_actions(id, drag_and_drop::slint_action_to_dnd(action).as_slice());
    }

    /// Whether the payload of the incoming drag `id` has arrived (via `DataTransferReceived`).
    fn has_incoming_data(&self, id: winit::data_transfer::DataTransferId) -> bool {
        self.shared_backend_data.incoming_transfers.borrow().contains_key(&id)
    }

    /// Sets the cursor to a custom source, if there is a new one.
    fn maybe_set_custom_cursor(
        &self,
        event_loop: &dyn ActiveEventLoop,
        winit_window: &dyn winit::window::Window,
    ) {
        if let Some(source) = self.custom_cursor_source.take()
            && let Ok(cursor) = event_loop.create_custom_cursor(source)
        {
            winit_window.set_cursor(cursor.into());
        }
    }

    fn set_visibility(&self, visibility: WindowVisibility) -> Result<(), PlatformError> {
        if visibility == self.shown.get() {
            return Ok(());
        }

        self.shown.set(visibility);
        self.pending_resize_event_after_show.set(!matches!(visibility, WindowVisibility::Hidden));
        self.pending_redraw.set(false);
        if matches!(visibility, WindowVisibility::ShownFirstTime | WindowVisibility::Shown) {
            let recreating_window = matches!(visibility, WindowVisibility::Shown);

            let Some(winit_window) = self.winit_window() else {
                // Can't really show it on the screen, safe it in the attributes and try again later
                // by registering it for activation when we can.
                self.winit_window_or_none.borrow().set_visible(true);
                self.shared_backend_data
                    .register_inactive_window((self.self_weak.upgrade().unwrap()) as _);
                return Ok(());
            };

            let runtime_window = WindowInner::from_pub(self.window());

            let scale_factor = runtime_window.scale_factor() as f64;

            #[allow(unused_mut)]
            let mut preferred_size = self.preferred_size().unwrap_or_default();

            #[cfg(target_arch = "wasm32")]
            if let Some(html_canvas) = winit_window.canvas() {
                // Try to maintain the existing size of the canvas element, if any
                if !is_preferred_sized_canvas(&html_canvas)
                    && !canvas_has_explicit_size_set(&html_canvas)
                {
                    let existing_canvas_size = winit::dpi::LogicalSize::new(
                        html_canvas.client_width() as f32,
                        html_canvas.client_height() as f32,
                    );
                    preferred_size.width = existing_canvas_size.width;

                    preferred_size.height = existing_canvas_size.height;
                }
            }

            if !platform_dictates_window_size()
                && winit_window.fullscreen().is_none()
                && !self.has_explicit_size.get()
                && preferred_size.width > 0 as Coord
                && preferred_size.height > 0 as Coord
                // Don't set the preferred size as the user may have resized the window
                && !recreating_window
            {
                // use the Slint's window Scale factor to take in account the override
                let size = preferred_size.to_physical::<u32>(scale_factor);
                self.resize_window(size.into())?;
            };

            // Pre-render the first frame before mapping the window to avoid a flash of
            // uninitialized VRAM on X11 (no background_pixmap). Skipped on Wayland, where
            // rendering before the initial configure makes the compositor mis-size the window.
            #[cfg(not(target_os = "macos"))]
            if !self.has_presentable_frame.get() && !self.shared_backend_data.is_wayland {
                let _ = self.draw();
            }
            // Apple's software OpenGL renderer can write past the backing store of a window
            // that isn't on screen yet, so macOS hides the window until its first frame instead.
            #[cfg(target_os = "macos")]
            if !self.has_presentable_frame.get() && self.reveal_on_first_frame.borrow().is_none() {
                *self.reveal_on_first_frame.borrow_mut() =
                    crate::macos::RevealOnFirstFrame::new(&*winit_window);
            }

            winit_window.set_visible(true);

            // X11 window managers ignore a `_NET_WM_STATE` change for an unmapped window,
            // which is where winit applies the level the window was created with.
            if self.window_level.get() != winit::window::WindowLevel::Normal {
                winit_window.set_window_level(self.window_level.get());
            }

            // X11 and Windows discard what is drawn into a window that isn't mapped,
            // which the buffer age a software surface reports doesn't account for.
            self.renderer().as_core_renderer().mark_dirty_region(
                LogicalRect::from_size(logical_size_from_api(
                    self.size.get().to_logical(scale_factor as f32),
                ))
                .into(),
            );

            // Refresh the SlintContext color-scheme now that the window is mapped: on some platforms
            // `winit_window.theme()` only reports a real value once the window is shown.
            if let Some(theme) = winit_window.theme() {
                self.set_color_scheme(match theme {
                    winit::window::Theme::Dark => ColorScheme::Dark,
                    winit::window::Theme::Light => ColorScheme::Light,
                });
            }

            // In wasm a request_redraw() issued before show() results in a draw() even when the window
            // isn't visible, as opposed to regular windowing systems. The compensate for the lost draw,
            // explicitly render the first frame on show().
            #[cfg(target_arch = "wasm32")]
            if self.pending_redraw.get() {
                self.draw()?;
            };

            // winit doesn't guarantee a RedrawRequested for a window shown after the event loop
            // started: on iOS the only initial one is delivered during `resumed`, and on Wayland
            // none comes when the initial configure matches the requested size and scale.
            if !self.has_presentable_frame.get() {
                self.request_redraw();
            }

            Ok(())
        } else {
            // Release the context menu; it holds the menu item tree that keeps this adapter alive.
            #[cfg(muda)]
            self.context_menu.take();

            // The parent is fixed when the window is created, so a window shown again without
            // a parent has to be created again.
            let had_parent_window = self.parent_window.take().is_some();
            // Wayland doesn't support hiding a window, only destroying it entirely.
            if had_parent_window
                || self.winit_window_or_none.borrow().as_window().is_some_and(|winit_window| {
                    use raw_window_handle::HasWindowHandle;
                    winit_window.window_handle().is_ok_and(|h| {
                        matches!(h.as_raw(), raw_window_handle::RawWindowHandle::Wayland(..))
                    }) || std::env::var_os("SLINT_DESTROY_WINDOW_ON_HIDE").is_some()
                })
            {
                self.suspend()?;
                // Note: Don't register the window in inactive_windows for re-creation later, as creating the window
                // on wayland implies making it visible. Unfortunately, winit won't allow creating a window on wayland
                // that's not visible.
            } else {
                self.winit_window_or_none.borrow().set_visible(false);
            }

            /* FIXME:
            if let Some(existing_blinker) = self.cursor_blinker.borrow().upgrade() {
                existing_blinker.stop();
            }*/

            // After the window is ordered out, so that the reveal can't show it.
            #[cfg(target_os = "macos")]
            {
                self.reveal_on_first_frame.take();
                self.has_presentable_frame.set(false);
            }

            Ok(())
        }
    }

    pub(crate) fn visibility(&self) -> WindowVisibility {
        self.shown.get()
    }

    pub(crate) fn pending_redraw(&self) -> bool {
        self.pending_redraw.get()
    }

    #[cfg(target_vendor = "apple")]
    pub(crate) fn has_active_touches(&self) -> bool {
        self.touch_finger_ids.borrow().has_active_touches()
    }

    /// Asks the windowing system and updates `Window::is_minimized()` to match,
    /// because winit's X11 backend emits no event when the window manager minimizes a window.
    pub(crate) fn is_minimized_on_screen(&self) -> bool {
        let minimized =
            self.winit_window().is_some_and(|window| window.is_minimized() == Some(true));
        if minimized != self.window().is_minimized() {
            self.window_state_event();
        }
        minimized
    }

    pub(crate) fn cancel_pending_redraw(&self) {
        self.pending_redraw.set(false);
    }

    pub async fn async_winit_window(
        self_weak: Weak<Self>,
    ) -> Result<Arc<dyn winit::window::Window>, PlatformError> {
        std::future::poll_fn(move |context| {
            let Some(self_) = self_weak.upgrade() else {
                return std::task::Poll::Ready(Err(
                    "Unable to obtain winit window from destroyed window".to_string().into(),
                ));
            };
            match self_.winit_window() {
                Some(window) => std::task::Poll::Ready(Ok(window)),
                None => {
                    let waker = context.waker();
                    if !self_.window_existence_wakers.borrow().iter().any(|w| w.will_wake(waker)) {
                        self_.window_existence_wakers.borrow_mut().push(waker.clone());
                    }
                    std::task::Poll::Pending
                }
            }
        })
        .await
    }
}

impl WindowAdapter for WinitWindowAdapter {
    fn window(&self) -> &corelib::api::Window {
        &self.window
    }

    fn renderer(&self) -> &dyn i_slint_core::renderer::Renderer {
        self.renderer().as_core_renderer()
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        self.set_visibility(if visible {
            WindowVisibility::Shown
        } else {
            WindowVisibility::Hidden
        })
    }

    fn position(&self) -> Option<corelib::api::PhysicalPosition> {
        match &*self.winit_window_or_none.borrow() {
            WinitWindowOrNone::HasWindow { window, .. } => match window.outer_position() {
                Ok(outer_position) => {
                    Some(corelib::api::PhysicalPosition::new(outer_position.x, outer_position.y))
                }
                Err(_) => None,
            },
            WinitWindowOrNone::None(attributes) => {
                attributes.borrow().position.map(|pos| {
                    match pos {
                        winit::dpi::Position::Physical(phys_pos) => {
                            corelib::api::PhysicalPosition::new(phys_pos.x, phys_pos.y)
                        }
                        winit::dpi::Position::Logical(logical_pos) => {
                            // Best effort: Use the last known scale factor
                            corelib::api::LogicalPosition::new(
                                logical_pos.x as _,
                                logical_pos.y as _,
                            )
                            .to_physical(self.window().scale_factor())
                        }
                    }
                })
            }
        }
    }

    fn set_position(&self, position: corelib::api::WindowPosition) {
        let winit_pos = position_to_winit(&position);
        match &*self.winit_window_or_none.borrow() {
            WinitWindowOrNone::HasWindow { window, .. } => {
                window.set_outer_position(position_for_winit(winit_pos))
            }
            WinitWindowOrNone::None(attributes) => {
                attributes.borrow_mut().position = Some(winit_pos);
            }
        }
    }

    fn set_size(&self, size: corelib::api::WindowSize) {
        self.has_explicit_size.set(true);
        // TODO: don't ignore error, propagate to caller
        self.resize_window(window_size_to_winit(&size)).ok();
    }

    fn size(&self) -> corelib::api::PhysicalSize {
        self.size.get()
    }

    fn request_redraw(&self) {
        if !self.pending_redraw.replace(true)
            && self.shown.get() != WindowVisibility::Hidden
            && let WinitWindowOrNone::HasWindow { window, frame_throttle, .. } =
                &*self.winit_window_or_none.borrow()
        {
            frame_throttle.request_throttled_redraw(&**window);
        }
    }

    #[allow(clippy::unnecessary_cast)] // Coord is used!
    fn update_window_properties(&self, properties: corelib::window::WindowProperties<'_>) {
        let Some(window_item) = WindowInner::from_pub(&self.window).window_item() else {
            return;
        };
        let window_item = window_item.as_pin_ref();

        let winit_window_or_none = self.winit_window_or_none.borrow();

        // Use our scale factor instead of winit's logical size to take a scale factor override into account.
        let sf = self.window().scale_factor();

        // Update the icon only if it changes, to avoid flashing.
        let icon_image = window_item.icon();
        if !is_same_icon(&self.window_icon.borrow(), &icon_image) {
            *self.window_icon.borrow_mut() = icon_image.clone();
            winit_window_or_none.set_window_icon(icon_to_winit(
                icon_image,
                i_slint_core::lengths::LogicalSize::new(64., 64.) * ScaleFactor::new(sf),
            ));
        }
        winit_window_or_none.set_title(&properties.title());
        winit_window_or_none.set_decorations(!window_item.no_frame());

        // Follow a background brush that changes while the window is up. The renderer has to
        // come along: its surface keeps or discards the scene's alpha to match the window.
        #[cfg(target_os = "macos")]
        if let WinitWindowOrNone::HasWindow { window, .. } = &*winit_window_or_none {
            let transparent = Self::wants_transparent(window_item);
            if self.transparent.replace(transparent) != transparent {
                window.set_transparent(transparent);
                if let Err(err) = self.renderer.set_transparent(transparent) {
                    i_slint_core::debug_log!("Error adjusting the surface transparency: {err}");
                }
            }
        }

        let new_window_level = if window_item.always_on_top() {
            winit::window::WindowLevel::AlwaysOnTop
        } else {
            winit::window::WindowLevel::Normal
        };
        // Only change the window level if it changes, to avoid https://github.com/slint-ui/slint/issues/3280
        // (Ubuntu 20.04's window manager always bringing the window to the front on x11)
        if self.window_level.replace(new_window_level) != new_window_level {
            winit_window_or_none.set_window_level(new_window_level);
        }

        let mut width = window_item.width().get() as f32;
        let mut height = window_item.height().get() as f32;
        let mut must_resize = false;
        let existing_size = self.size.get().to_logical(sf);

        if width <= 0. || height <= 0. {
            must_resize = true;
            if width <= 0. {
                width = existing_size.width;
            }
            if height <= 0. {
                height = existing_size.height;
            }
        }

        // Adjust the size of the window to the value of the width and height property (if these property are changed from .slint).
        // But not if there is a pending resize in flight as that resize will reset these properties back
        if ((existing_size.width - width).abs() > 1. || (existing_size.height - height).abs() > 1.)
            && self.pending_requested_size.get().is_none()
            // Nor while the item still holds a physical size set before the window existed as
            // its logical size: the scale factor to convert it is not known yet.
            && self.physical_size_before_scale_factor.get().is_none_or(|requested| {
                requested.width as f32 != width || requested.height as f32 != height
            })
        {
            // If we're in fullscreen state, don't try to resize the window but maintain the surface
            // size we've been assigned to from the windowing system. Weston/Wayland don't like it
            // when we create a surface that's bigger than the screen due to constraints (#532).
            if winit_window_or_none.fullscreen().is_none() {
                // TODO: don't ignore error, propagate to caller
                let immediately_resized = self
                    .resize_window(winit::dpi::LogicalSize::new(width, height).into())
                    .unwrap_or_default();
                if immediately_resized {
                    // The resize event was already dispatched
                    must_resize = false;
                }
            }
        }

        if must_resize {
            self.window()
                .dispatch_event_with_result(WindowEvent::Resized {
                    size: i_slint_core::api::LogicalSize::new(width, height),
                })
                .unwrap();
        }

        let m = properties.is_fullscreen();
        if m != self.fullscreen.get() {
            if m {
                if winit_window_or_none.fullscreen().is_none() {
                    winit_window_or_none
                        .set_fullscreen(Some(winit::monitor::Fullscreen::Borderless(None)));
                }
            } else {
                winit_window_or_none.set_fullscreen(None);
            }
            self.fullscreen.set(m);
        }

        let m = properties.is_maximized();
        if m != self.maximized.get() {
            self.maximized.set(m);
            winit_window_or_none.set_maximized(m);
        }

        let m = properties.is_minimized();
        if m != self.minimized.get() {
            self.minimized.set(m);
            winit_window_or_none.set_minimized(m);
        }

        // If we're in fullscreen, don't try to resize the window but
        // maintain the surface size we've been assigned to from the
        // windowing system. Weston/Wayland don't like it when we create a
        // surface that's bigger than the screen due to constraints (#532).
        if winit_window_or_none.fullscreen().is_some() {
            return;
        }

        let new_constraints = properties.layout_constraints();
        if new_constraints == self.constraints.get() {
            return;
        }

        self.constraints.set(new_constraints);

        let resizable = window_is_resizable(new_constraints.min, new_constraints.max);
        // we must call set_resizable before setting the min and max size otherwise setting the min and max size don't work on X11
        winit_window_or_none.set_resizable(resizable);
        // Important: Filter out (temporary?) zero width/heights, to avoid attempting to create a zero surface. For example, with wayland
        // the client-side rendering ends up passing a zero width/height to the renderer.
        let winit_min_inner =
            new_constraints.min.map(logical_size_to_winit).map(filter_out_zero_width_or_height);
        winit_window_or_none.set_min_surface_size(winit_min_inner.map(Into::into));
        let winit_max_inner =
            new_constraints.max.map(logical_size_to_winit).map(filter_out_zero_width_or_height);
        winit_window_or_none.set_max_surface_size(winit_max_inner.map(Into::into));

        if !platform_dictates_window_size() {
            adjust_window_size_to_satisfy_constraints(self, winit_min_inner, winit_max_inner);
        }

        // Auto-resize to the preferred size if users (SlintPad) requests it
        #[cfg(target_arch = "wasm32")]
        if let Some(winit_window) = winit_window_or_none.as_window() {
            if let Some(canvas) = winit_window.canvas() {
                if is_preferred_sized_canvas(&canvas) {
                    let pref = new_constraints.preferred;
                    if pref.width > 0 as Coord || pref.height > 0 as Coord {
                        // TODO: don't ignore error, propagate to caller
                        self.resize_window(logical_size_to_winit(pref).into()).ok();
                    };
                }
            }
        }
    }

    fn internal(&self, _: corelib::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }

    fn set_position_anchor(&self, anchor: &i_slint_core::items::PopupAnchor) {
        use winit::dpi::{LogicalPosition, LogicalSize};

        let offset = LogicalPosition::new(anchor.x as i32, anchor.y as i32);
        let anchor_size =
            LogicalSize::new((anchor.width as i32).max(1), (anchor.height as i32).max(1));
        let winit_window_or_none = self.winit_window_or_none.borrow_mut();
        match *winit_window_or_none {
            WinitWindowOrNone::HasWindow { ref window, .. } => {
                if matches!(window.window_type(), WindowType::Popup) {
                    let mut positioner = window.positioner();
                    positioner.anchor = anchor_to_winit(anchor.location);
                    positioner.gravity = gravity_to_winit(anchor.gravity);
                    positioner.constraint_adjustment = constraint_adjustment_to_winit(
                        &anchor.constraint_adjustment_x,
                        &anchor.constraint_adjustment_y,
                    );
                    positioner.offset = offset.into();
                    // The anchor position is set when changing the x/y properties of the popup
                    positioner.anchor_rect = (positioner.anchor_rect.0, anchor_size.into());

                    window.set_positioner(positioner);
                }
            }
            WinitWindowOrNone::None(ref window_attributes) => {
                use winit::dpi::{LogicalPosition, Position};

                let anchor_position = window_attributes
                    .borrow()
                    .position
                    .unwrap_or_else(|| Position::new(LogicalPosition::new(0., 0.)));

                let wa = window_attributes.borrow().clone().with_positioner(WindowPositioner::new(
                    anchor_to_winit(anchor.location),
                    (anchor_position, anchor_size.into()),
                    offset.into(),
                    gravity_to_winit(anchor.gravity),
                    constraint_adjustment_to_winit(
                        &anchor.constraint_adjustment_x,
                        &anchor.constraint_adjustment_y,
                    ),
                ));
                *window_attributes.borrow_mut() = wa;
            }
        }
    }
}

impl WindowAdapterInternal for WinitWindowAdapter {
    fn show_with_options(
        &self,
        options: &corelib::api::WindowOptions,
    ) -> Result<(), PlatformError> {
        if let Some(parent) = options.parent() {
            let parent = parent
                .internal(corelib::InternalToken)
                .and_then(|internal| (internal as &dyn core::any::Any).downcast_ref::<Self>())
                .ok_or(PlatformError::Unsupported)?;
            // The parent is a window attribute, so an existing native window has to be created again.
            self.suspend()?;
            *self.parent_window.borrow_mut() = Some(parent.self_weak.clone());
            // Slint applied the window properties before this call, to the destroyed window.
            WindowInner::from_pub(self.window()).update_window_properties();
        }
        self.set_visibility(WindowVisibility::Shown)
    }

    fn start_window_move(&self) {
        if let Some(winit_window) = self.winit_window_or_none.borrow().as_window() {
            let _ = winit_window.drag_window();
        }
    }

    fn start_drag(&self, request: &DragRequest) -> bool {
        // winit's drag API lives on the `ActiveEventLoop`, only reachable inside the event
        // handler. Build the transfer now and stash it; the handler hands it to winit.
        let Some(winit_window) = self.winit_window() else {
            return false;
        };
        // Without a payload another application could receive, fall back to the in-window drag.
        let text = request.data().plain_text().ok().filter(|t| !t.is_empty()).map(String::from);
        let image = drag_and_drop::drag_image_payload(request);
        let uris = request.data().file_paths().ok().and_then(drag_and_drop::file_paths_to_uris);
        if text.is_none() && image.is_none() && uris.is_none() {
            return false;
        }
        let mut builder = winit::data_transfer::DataTransferSendBuilder::new(());
        if let Some(text) = text {
            builder.add_type(winit::data_transfer::TypeHint::Plaintext, move |_, _| {
                Some(text.clone())
            });
        }
        if let Some(image) = image {
            builder.add_type(
                winit::data_transfer::TypeHint::Image { extension_hint: Some("png") },
                move |_, _| drag_and_drop::encode_png(&image),
            );
        }
        if let Some(uris) = uris {
            builder
                .add_type(winit::data_transfer::TypeHint::UriList, move |_, _| Some(uris.clone()));
        }
        let data = builder.build();
        let allowed = request.allowed_actions();
        let mut actions = Vec::new();
        if allowed.move_ {
            actions.push(winit::event_loop::DndAction::Move);
        }
        if allowed.copy {
            actions.push(winit::event_loop::DndAction::Copy);
        }
        if allowed.link {
            actions.push(winit::event_loop::DndAction::Link);
        }
        let drag_image = request.drag_image();
        let image_size = drag_image.size();
        let icon = icon_to_winit(
            drag_image.clone(),
            euclid::Size2D::new(image_size.width as Coord, image_size.height as Coord),
        )
        .map(|icon| winit::event_loop::DragIcon {
            icon,
            // Slint's `drag-image-offset` is the point of the image under the cursor; winit's
            // offset is the image's top-left relative to the cursor.
            offset_x: -request.drag_image_offset().x,
            offset_y: -request.drag_image_offset().y,
        });
        *self.shared_backend_data.pending_drag.borrow_mut() =
            Some(PendingNativeDrag { window_id: winit_window.id(), data, actions, icon });
        true
    }

    fn set_mouse_cursor(&self, cursor: MouseCursorInner) -> MouseCursorHandling {
        use winit::cursor::CursorIcon;
        let winit_cursor = match &cursor {
            MouseCursorInner::BuiltIn(cursor) => Some(match cursor {
                BuiltInMouseCursor::Default => CursorIcon::Default,
                BuiltInMouseCursor::None => CursorIcon::Default,
                BuiltInMouseCursor::Help => CursorIcon::Help,
                BuiltInMouseCursor::Pointer => CursorIcon::Pointer,
                BuiltInMouseCursor::Progress => CursorIcon::Progress,
                BuiltInMouseCursor::Wait => CursorIcon::Wait,
                BuiltInMouseCursor::Crosshair => CursorIcon::Crosshair,
                BuiltInMouseCursor::Text => CursorIcon::Text,
                BuiltInMouseCursor::Alias => CursorIcon::Alias,
                BuiltInMouseCursor::Copy => CursorIcon::Copy,
                BuiltInMouseCursor::Move => CursorIcon::Move,
                BuiltInMouseCursor::NoDrop => CursorIcon::NoDrop,
                BuiltInMouseCursor::NotAllowed => CursorIcon::NotAllowed,
                BuiltInMouseCursor::Grab => CursorIcon::Grab,
                BuiltInMouseCursor::Grabbing => CursorIcon::Grabbing,
                BuiltInMouseCursor::ColResize => CursorIcon::ColResize,
                BuiltInMouseCursor::RowResize => CursorIcon::RowResize,
                BuiltInMouseCursor::NResize => CursorIcon::NResize,
                BuiltInMouseCursor::EResize => CursorIcon::EResize,
                BuiltInMouseCursor::SResize => CursorIcon::SResize,
                BuiltInMouseCursor::WResize => CursorIcon::WResize,
                BuiltInMouseCursor::NeResize => CursorIcon::NeResize,
                BuiltInMouseCursor::NwResize => CursorIcon::NwResize,
                BuiltInMouseCursor::SeResize => CursorIcon::SeResize,
                BuiltInMouseCursor::SwResize => CursorIcon::SwResize,
                BuiltInMouseCursor::EwResize => CursorIcon::EwResize,
                BuiltInMouseCursor::NsResize => CursorIcon::NsResize,
                BuiltInMouseCursor::NeswResize => CursorIcon::NeswResize,
                BuiltInMouseCursor::NwseResize => CursorIcon::NwseResize,
                _ => CursorIcon::Default,
            }),
            MouseCursorInner::CustomMouseCursor { image, hotspot_x, hotspot_y } => {
                // Render scalable sources (SVG) at the display resolution so the cursor stays crisp.
                let scale = self.window().scale_factor();
                let source_size = image.size();
                let target_size = IntSize::new(
                    (source_size.width as f32 * scale) as u32,
                    (source_size.height as f32 * scale) as u32,
                );
                if let Some(rgba8) =
                    i_slint_core::graphics::image_to_rgba8_with_target_size(image, target_size)
                {
                    let (width, height) = (rgba8.width(), rgba8.height());
                    // winit rejects a hotspot that lies outside the image, so clamp it inside.
                    let source = CustomCursorSource::from_rgba(
                        rgba8.as_bytes().to_vec(),
                        width as u16,
                        height as u16,
                        scaled_hotspot(*hotspot_x, source_size.width, width) as u16,
                        scaled_hotspot(*hotspot_y, source_size.height, height) as u16,
                    );

                    // Custom cursors have to be set during the event loop
                    self.custom_cursor_source.set(source.ok());
                }
                None
            }
            _ => None,
        };
        if let Some(winit_window) = self.winit_window_or_none.borrow().as_window() {
            winit_window
                .set_cursor_visible(cursor != MouseCursorInner::BuiltIn(BuiltInMouseCursor::None));

            if let Some(cursor) = winit_cursor {
                winit_window.set_cursor(cursor.into());
            }
        }
        MouseCursorHandling::Platform
    }

    fn input_method_request(&self, request: corelib::window::InputMethodRequest) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(winit_window) = self.winit_window_or_none.borrow().as_window() {
            let ime_data = |props: &corelib::window::InputMethodProperties| {
                winit::window::ImeRequestData::default()
                    .with_hint_and_purpose(
                        winit::window::ImeHint::NONE,
                        match props.input_type {
                            corelib::items::InputType::Password => {
                                winit::window::ImePurpose::Password
                            }
                            corelib::items::InputType::Text
                            | corelib::items::InputType::Number
                            | corelib::items::InputType::Decimal
                            | corelib::items::InputType::Search
                            | _ => winit::window::ImePurpose::Normal,
                        },
                    )
                    .with_cursor_area(
                        position_for_winit(
                            winit::dpi::LogicalPosition::new(
                                props.cursor_rect_origin.x,
                                props.cursor_rect_origin.y,
                            )
                            .into(),
                        ),
                        size_for_winit(logical_size_to_winit(props.cursor_rect_size).into()),
                    )
            };
            match &request {
                corelib::window::InputMethodRequest::Enable(props) => {
                    if self.ime_composing.take() {
                        // winit has no other way to end a composition.
                        let _ = winit_window.request_ime_update(winit::window::ImeRequest::Disable);
                    }
                    let enable = winit::window::ImeEnableRequest::new(
                        winit::window::ImeCapabilities::new()
                            .with_hint_and_purpose()
                            .with_cursor_area(),
                        ime_data(props),
                    )
                    .expect("capabilities must match ImeRequestData fields");
                    if let Err(winit::window::ImeRequestError::AlreadyEnabled) =
                        winit_window.request_ime_update(winit::window::ImeRequest::Enable(enable))
                    {
                        let _ = winit_window
                            .request_ime_update(winit::window::ImeRequest::Update(ime_data(props)));
                    }
                }
                corelib::window::InputMethodRequest::Disable => {
                    self.ime_composing.set(false);
                    let _ = winit_window.request_ime_update(winit::window::ImeRequest::Disable);
                }
                corelib::window::InputMethodRequest::Update(props) => {
                    let _ = winit_window
                        .request_ime_update(winit::window::ImeRequest::Update(ime_data(props)));
                }
                _ => {}
            }
        }

        #[cfg(target_arch = "wasm32")]
        match request {
            corelib::window::InputMethodRequest::Enable(..) => {
                let mut vkh = self.virtual_keyboard_helper.borrow_mut();
                let Some(canvas) = self
                    .winit_window()
                    .and_then(|winit_window| winit_window.canvas().map(|c| (*c).clone()))
                else {
                    return;
                };
                let h = vkh.get_or_insert_with(|| {
                    super::wasm_input_helper::WasmInputHelper::new(self.self_weak.clone(), canvas)
                });
                h.show();
            }
            corelib::window::InputMethodRequest::Disable => {
                if let Some(h) = &*self.virtual_keyboard_helper.borrow() {
                    h.hide()
                }
            }
            _ => {}
        };
    }

    #[cfg(muda)]
    fn supports_native_menu_bar(&self) -> bool {
        !crate::muda::is_disabled()
    }

    #[cfg(all(muda, target_os = "macos"))]
    fn supports_application_menu_roles(&self) -> bool {
        !crate::muda::is_disabled()
    }

    #[cfg(muda)]
    fn setup_menubar(&self, menubar: vtable::VRc<MenuVTable>) {
        self.menubar_weak.replace(Some(vtable::VRc::downgrade(&menubar)));

        if let WinitWindowOrNone::HasWindow { muda_adapter, .. } =
            &*self.winit_window_or_none.borrow()
        {
            // On Windows, we must destroy the muda menu before re-creating a new one
            drop(muda_adapter.borrow_mut().take());
            let winit_window = self.winit_window().unwrap();
            muda_adapter.replace(Some(crate::muda::MudaAdapter::setup(
                &menubar,
                &*winit_window,
                &self.shared_backend_data.event_loop_proxy,
                &self.shared_backend_data.event_queue,
                self.self_weak.clone(),
            )));
        }
    }

    fn create_child_window_adapter(
        &self,
        window_kind: WindowKind,
    ) -> Option<Rc<dyn WindowAdapter>> {
        if !self.support_native_popup.get() {
            return None;
        }

        if let Some(winit_window) = self.winit_window_or_none.borrow().as_window() {
            use crate::winit::window::WindowType;
            use raw_window_handle::HasWindowHandle;

            let mut window_attributes = WindowAttributes::default()
                .with_title("child window")
                .with_decorations(false)
                .with_transparent(true)
                .with_visible(true)
                .with_active(window_kind != WindowKind::ToolTip)
                .with_window_type(WindowType::Popup);

            if let Ok(parent) = winit_window.window_handle() {
                window_attributes =
                    unsafe { window_attributes.with_parent_window(Some(parent.as_raw())) };

                if let Ok(adapter) = crate::create_renderer(&self.shared_backend_data).map_or_else(
                    |e| {
                        crate::try_create_window_with_fallback_renderer(
                            &self.shared_backend_data.clone(),
                            window_attributes.clone(),
                            #[cfg(all(muda, target_os = "macos"))]
                            self.muda_enable_default_menu_bar,
                        )
                        .ok_or_else(|| {
                            format!("Winit backend failed to find a suitable renderer: {e}")
                        })
                    },
                    |renderer| {
                        Ok(WinitWindowAdapter::new(
                            self.shared_backend_data.clone(),
                            renderer,
                            window_attributes.clone(),
                            #[cfg(all(muda, target_os = "macos"))]
                            self.muda_enable_default_menu_bar,
                        ))
                    },
                ) {
                    adapter.support_native_popup.set(self.support_native_popup.get());
                    // Add to inactive_windows so that it gets shown in the next event loop round
                    self.shared_backend_data
                        .inactive_windows
                        .borrow_mut()
                        .push(Rc::downgrade(&adapter));

                    return Some(adapter as _);
                }
            }
        }
        None
    }

    #[cfg(muda)]
    fn show_native_popup_menu(
        &self,
        context_menu_item: vtable::VRc<MenuVTable>,
        position: LogicalPosition,
    ) -> bool {
        if crate::muda::is_disabled() {
            return false;
        }

        // Set before showing: on Windows the activation event can arrive before this returns.
        self.context_menu.replace(Some(context_menu_item));

        if let WinitWindowOrNone::HasWindow { context_menu_muda_adapter, .. } =
            &*self.winit_window_or_none.borrow()
        {
            // On Windows, we must destroy the muda menu before re-creating a new one
            drop(context_menu_muda_adapter.borrow_mut().take());
            let winit_window = self.winit_window().unwrap();
            if let Some(new_adapter) = crate::muda::MudaAdapter::show_context_menu(
                self.context_menu.borrow().as_ref().unwrap(),
                &*winit_window,
                position,
                &self.shared_backend_data.event_loop_proxy,
                &self.shared_backend_data.event_queue,
            ) {
                context_menu_muda_adapter.replace(Some(new_adapter));
                self.release_buttons_consumed_by_native_menu();
                return true;
            }
        }

        // No native menu shown; release it so it doesn't keep the adapter alive.
        self.context_menu.take();
        false
    }

    #[cfg(enable_accesskit)]
    fn handle_focus_change(&self, _old: Option<ItemRc>, _new: Option<ItemRc>) {
        let Some(accesskit_adapter_cell) = self.accesskit_adapter() else { return };
        if let Ok(mut a) = accesskit_adapter_cell.try_borrow_mut() {
            a.handle_focus_item_change();
        }
    }

    #[cfg(enable_accesskit)]
    fn register_item_tree(&self, _: ItemTreeRefPin) {
        let Some(accesskit_adapter_cell) = self.accesskit_adapter() else { return };
        // If the accesskit_adapter is already borrowed, this means the new items were created when the tree was built and there is no need to re-visit them
        if let Ok(mut a) = accesskit_adapter_cell.try_borrow_mut() {
            a.reload_tree();
        };
    }

    #[cfg(enable_accesskit)]
    fn unregister_item_tree(
        &self,
        component: ItemTreeRef,
        _: &mut dyn Iterator<Item = core::pin::Pin<ItemRef<'_>>>,
    ) {
        let Some(accesskit_adapter_cell) = self.accesskit_adapter() else { return };
        if let Ok(mut a) = accesskit_adapter_cell.try_borrow_mut() {
            a.unregister_item_tree(component);
        };
    }

    #[cfg(feature = "raw-window-handle-06")]
    fn window_handle_06_rc(
        &self,
    ) -> Result<Arc<dyn raw_window_handle::HasWindowHandle>, raw_window_handle::HandleError> {
        self.winit_window_or_none
            .borrow()
            .as_window()
            .map_or(Err(raw_window_handle::HandleError::Unavailable), |window| Ok(Arc::new(window)))
    }

    #[cfg(feature = "raw-window-handle-06")]
    fn display_handle_06_rc(
        &self,
    ) -> Result<Arc<dyn raw_window_handle::HasDisplayHandle>, raw_window_handle::HandleError> {
        self.winit_window_or_none
            .borrow()
            .as_window()
            .map_or(Err(raw_window_handle::HandleError::Unavailable), |window| Ok(Arc::new(window)))
    }

    fn bring_to_front(&self) -> Result<(), PlatformError> {
        if let Some(winit_window) = self.winit_window_or_none.borrow().as_window() {
            winit_window.set_minimized(false);
            winit_window.focus_window();
        }
        Ok(())
    }

    #[cfg(target_os = "ios")]
    fn safe_area_inset(&self) -> i_slint_core::lengths::PhysicalEdges {
        self.winit_window_or_none
            .borrow()
            .as_window()
            .map(|window| {
                let insets = window.safe_area();
                i_slint_core::lengths::PhysicalEdges::new(
                    insets.top as i32,
                    insets.bottom as i32,
                    insets.left as i32,
                    insets.right as i32,
                )
            })
            .unwrap_or_default()
    }
}

impl Drop for WinitWindowAdapter {
    fn drop(&mut self) {
        self.shared_backend_data.unregister_window(
            self.winit_window_or_none.borrow().as_window().map(|winit_window| winit_window.id()),
        );

        #[cfg(target_os = "macos")]
        if let Some(observer) = self.macos_color_observer.get() {
            unsafe {
                objc2_foundation::NSNotificationCenter::defaultCenter()
                    .removeObserver((*observer).as_ref());
            }
        }
    }
}

// Winit doesn't automatically resize the window to satisfy constraints. Qt does it though, and so do we here.
fn adjust_window_size_to_satisfy_constraints(
    adapter: &WinitWindowAdapter,
    min_size: Option<winit::dpi::LogicalSize<f64>>,
    max_size: Option<winit::dpi::LogicalSize<f64>>,
) {
    let sf = adapter.window().scale_factor() as f64;
    let current_size = adapter
        .pending_requested_size
        .get()
        .unwrap_or_else(|| {
            let existing_adapter_size = adapter.size.get();
            physical_size_to_winit(existing_adapter_size).into()
        })
        .to_logical::<f64>(sf);

    let mut window_size = current_size;
    if let Some(max_size) = max_size {
        let max_size = max_size.cast();
        window_size.width = window_size.width.min(max_size.width);
        window_size.height = window_size.height.min(max_size.height);
    }

    // After the max clamp, so that a minimum above a fractional maximum wins
    // (staying below the minimum would cut off content, e.g. for a min == max
    // window). Raise a dimension whenever the physical rounding would land
    // below the minimum, not only when its logical value is below it (see
    // `round_up_logical`).
    if let Some(min_size) = min_size {
        let min_size = min_size.cast::<f64>();
        if (window_size.width * sf).round() < min_size.width * sf {
            window_size.width = round_up_logical(min_size.width, sf);
        }
        if (window_size.height * sf).round() < min_size.height * sf {
            window_size.height = round_up_logical(min_size.height, sf);
        }
    }

    if window_size != current_size {
        // TODO: don't ignore error, propagate to caller
        adapter.resize_window(window_size.into()).ok();
    }
}

#[cfg(target_arch = "wasm32")]
fn query_wasm_accent_color() -> Color {
    (|| {
        use wasm_bindgen::JsCast;
        let window = web_sys::window()?;
        let document = window.document()?;
        let element = document.create_element("span").ok()?;
        let html_element: &web_sys::HtmlElement = element.dyn_ref()?;
        html_element.style().set_property("color", "AccentColor").ok()?;
        // If the browser doesn't support AccentColor, the property won't be set
        if html_element.style().get_property_value("color").ok()?.is_empty() {
            return None;
        }
        html_element.style().set_property("display", "none").ok()?;
        document.body()?.append_child(&element).ok()?;
        let color_str =
            window.get_computed_style(&element).ok()??.get_property_value("color").ok()?;
        element.remove();
        // Parse "rgb(r, g, b)" computed color string
        let inner = color_str.strip_prefix("rgb(")?.strip_suffix(')')?;
        let mut parts = inner.split(',').map(|p| p.trim().parse::<u8>().ok());
        Some(Color::from_argb_u8(255, parts.next()??, parts.next()??, parts.next()??))
    })()
    .unwrap_or_default()
}

#[cfg(target_family = "wasm")]
fn is_preferred_sized_canvas(canvas: &web_sys::HtmlCanvasElement) -> bool {
    canvas
        .dataset()
        .get("slintAutoResizeToPreferred")
        .and_then(|val_str| val_str.parse::<bool>().ok())
        .unwrap_or_default()
}

#[cfg(target_family = "wasm")]
fn canvas_has_explicit_size_set(canvas: &web_sys::HtmlCanvasElement) -> bool {
    let style = canvas.style();
    if !style.get_property_value("width").unwrap_or_default().is_empty()
        || !style.get_property_value("height").unwrap_or_default().is_empty()
    {
        return true;
    }

    let Some(window) = web_sys::window() else {
        return false;
    };
    let Some(computed_style) = window.get_computed_style(&canvas).ok().flatten() else {
        return false;
    };

    computed_style.get_property_value("width").ok().as_deref() != Some("auto")
        || computed_style.get_property_value("height").ok().as_deref() != Some("auto")
}

fn anchor_to_winit(value: PopupAnchorLocation) -> winit::window::WindowAnchor {
    match value {
        PopupAnchorLocation::Center => winit::window::WindowAnchor::Center,
        PopupAnchorLocation::Top => winit::window::WindowAnchor::Top,
        PopupAnchorLocation::Bottom => winit::window::WindowAnchor::Bottom,
        PopupAnchorLocation::Left => winit::window::WindowAnchor::Left,
        PopupAnchorLocation::Right => winit::window::WindowAnchor::Right,
        PopupAnchorLocation::TopLeft => winit::window::WindowAnchor::TopLeft,
        PopupAnchorLocation::BottomLeft => winit::window::WindowAnchor::BottomLeft,
        PopupAnchorLocation::TopRight => winit::window::WindowAnchor::TopRight,
        PopupAnchorLocation::BottomRight => winit::window::WindowAnchor::BottomRight,
        _ => {
            debug_assert!(false, "Not implemented: {value:?}");
            winit::window::WindowAnchor::Center
        }
    }
}

fn gravity_to_winit(value: PopupGravity) -> winit::window::WindowGravity {
    match value {
        PopupGravity::Center => winit::window::WindowGravity::Center,
        PopupGravity::Top => winit::window::WindowGravity::Top,
        PopupGravity::Bottom => winit::window::WindowGravity::Bottom,
        PopupGravity::Left => winit::window::WindowGravity::Left,
        PopupGravity::Right => winit::window::WindowGravity::Right,
        PopupGravity::TopLeft => winit::window::WindowGravity::TopLeft,
        PopupGravity::BottomLeft => winit::window::WindowGravity::BottomLeft,
        PopupGravity::TopRight => winit::window::WindowGravity::TopRight,
        PopupGravity::BottomRight => winit::window::WindowGravity::BottomRight,
        _ => {
            debug_assert!(false, "Not implemented: {value:?}");
            winit::window::WindowGravity::Center
        }
    }
}

fn constraint_adjustment_to_winit(
    x: &PopupConstraintAdjustment,
    y: &PopupConstraintAdjustment,
) -> winit::window::WindowConstraintAdjustment {
    let mut c = winit::window::WindowConstraintAdjustment::empty();

    c.set(winit::window::WindowConstraintAdjustment::FLIP_X, x.flip);
    c.set(winit::window::WindowConstraintAdjustment::FLIP_Y, y.flip);
    c.set(winit::window::WindowConstraintAdjustment::SLIDE_X, x.slide);
    c.set(winit::window::WindowConstraintAdjustment::SLIDE_Y, y.slide);
    c.set(winit::window::WindowConstraintAdjustment::RESIZE_X, x.resize);
    c.set(winit::window::WindowConstraintAdjustment::RESIZE_Y, y.resize);

    c
}
