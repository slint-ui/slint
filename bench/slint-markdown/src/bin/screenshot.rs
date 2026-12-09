//! screenshot — render the bench app headlessly to a PNG.
//!
//! usage: screenshot <out.png> [width] [height] [--source <markdown-file>]

use slint_markdown_bench::app_wiring;
use slint_markdown_bench::headless;
use slint::ComponentHandle;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| "shots/shot.png".to_string());
    let width: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(920);
    let height: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(660);
    let source_file = args.iter().position(|a| a == "--source").and_then(|i| args.get(i + 1)).cloned();

    let shared = headless::install();
    let app = slint_markdown_bench::AppWindow::new().unwrap();
    app.window().set_size(slint::WindowSize::Logical(slint::LogicalSize::new(width as f32, height as f32)));
    app.show().unwrap();
    headless::pump();
    if let Some(f) = &source_file {
        let text = std::fs::read_to_string(f).unwrap();
        app.set_document(slint::SharedString::from(text.as_str()));
    }
    let _controller = app_wiring::wire(&app, std::rc::Rc::new(std::cell::RefCell::new(None)));
    headless::pump();
    std::fs::create_dir_all(std::path::Path::new(&out).parent().unwrap_or(std::path::Path::new("."))).ok();
    headless::render_png(&shared, &app, &out, width, height);
}
