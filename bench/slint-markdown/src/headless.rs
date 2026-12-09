//! Headless harness: run the bench app on a minimal software platform (no
//! windowing system) and render the window to PNG, plus scripted interaction
//! driving through the real Slint input path (WindowEvent dispatch) and the
//! widget's own key hook. Used by src/bin/screenshot.rs and src/bin/drive.rs.

use slint::WindowSize;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

/// True when running on the headless software platform (drive/screenshot
/// harnesses): native file dialogs are replaced by a printed notice.
pub static HEADLESS: AtomicBool = AtomicBool::new(false);

pub fn set_headless() {
    HEADLESS.store(true, Ordering::Relaxed);
}

pub fn is_headless() -> bool {
    HEADLESS.load(Ordering::Relaxed)
}

#[derive(Clone)]
pub struct SharedWindow(pub Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>);

struct HeadlessPlatform(SharedWindow);

thread_local! {
    /// In-memory clipboard for the headless platform (the default Platform
    /// clipboard impls are no-ops), so drive scripts can verify copy/paste.
    pub static CLIPBOARD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        *self.0.0.borrow_mut() = Some(w.clone());
        Ok(w)
    }
    fn set_clipboard_text(&self, text: &str, _clipboard: slint::platform::Clipboard) {
        CLIPBOARD.with(|c| *c.borrow_mut() = Some(text.to_string()));
    }
    fn clipboard_text(&self, _clipboard: slint::platform::Clipboard) -> Option<String> {
        CLIPBOARD.with(|c| c.borrow().clone())
    }
}

/// Install the headless platform. Call once at startup, before creating components.
pub fn install() -> SharedWindow {
    set_headless();
    let shared = SharedWindow(Rc::new(RefCell::new(None)));
    slint::platform::set_platform(Box::new(HeadlessPlatform(shared.clone()))).unwrap();
    shared
}

/// Pump pending property changes / timers / animations once.
pub fn pump() {
    slint::platform::update_timers_and_animations();
}

/// Force a draw (runs layout) without writing a file — needed after set_size
/// in the headless backend, where layout only happens during rendering.
pub fn redraw(shared: &SharedWindow) {
    if let Some(win) = shared.0.borrow().clone() {
        win.request_redraw();
        let size = win.size();
        let w = size.width.max(1) as usize;
        let h = size.height.max(1) as usize;
        let mut buf = vec![PremultipliedRgbaColor { red: 0, green: 0, blue: 0, alpha: 0 }; w * h];
        win.draw_if_needed(|renderer| {
            renderer.render(&mut buf, w);
        });
    }
    pump();
}

/// Render the app window to a PNG file at its CURRENT size (no resize).
pub fn render_png_current(shared: &SharedWindow, app: &crate::AppWindow, path: &str) {
    pump();
    render_png_inner(shared, app, path);
}

/// Render the app window to a PNG file.
pub fn render_png(shared: &SharedWindow, app: &crate::AppWindow, path: &str, width: u32, height: u32) {
    app.window().set_size(WindowSize::Logical(slint::LogicalSize::new(width as f32, height as f32)));
    app.show().unwrap();
    pump();
    render_png_inner(shared, app, path);
}

fn render_png_inner(shared: &SharedWindow, _app: &crate::AppWindow, path: &str) {
    let win = shared.0.borrow().clone().expect("window created");
    win.request_redraw();
    let size = win.size();
    let w = size.width.max(1) as usize;
    let h = size.height.max(1) as usize;
    let mut buf = vec![PremultipliedRgbaColor { red: 0, green: 0, blue: 0, alpha: 0 }; w * h];
    win.draw_if_needed(|renderer| {
        renderer.render(&mut buf, w);
    });
    pump();
    win.draw_if_needed(|renderer| {
        renderer.render(&mut buf, w);
    });
    // unpremultiply into RGBA8
    let mut data = Vec::with_capacity(w * h * 4);
    for p in &buf {
        let a = p.alpha;
        let (r, g, b) = if a == 0 {
            (0, 0, 0)
        } else {
            (
                (p.red as u16 * 255 / a as u16) as u8,
                (p.green as u16 * 255 / a as u16) as u8,
                (p.blue as u16 * 255 / a as u16) as u8,
            )
        };
        data.extend_from_slice(&[r, g, b, a]);
    }
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(file, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().unwrap();
    writer.write_image_data(&data).unwrap();
    println!("wrote {path} ({w}x{h})");
}
