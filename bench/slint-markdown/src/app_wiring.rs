//! Wiring between the AppWindow (Slint) and the Controller (core): the same
//! wiring is used by the interactive app and the headless harnesses.

use crate::editor_view::Controller;
use crate::AppWindow;
use slint::private_unstable_api::re_exports::EventResult;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

pub fn wire(
    app: &AppWindow,
    save_path: Rc<RefCell<Option<std::path::PathBuf>>>,
) -> Rc<RefCell<Controller>> {
    let app: AppWindow = app.clone_strong();
    let scale = app.window().scale_factor();
    let mut width = app.window().size().width as f32 / scale - 2.0;
    if width < 200.0 {
        // window not laid out yet (e.g. wired before show): the
        // content-width-changed callback corrects this on first layout
        width = 918.0;
    }
    // Lay out with the same font collection Slint itself renders with, so
    // parley metrics and painted glyphs agree (no caret drift on long lines).
    let collection = i_slint_common::sharedfontique::create_collection(true);
    let font_context = parley::FontContext {
        collection: collection.inner,
        source_cache: collection.source_cache,
    };
    let controller = Rc::new(RefCell::new(Controller::with_engine(
        &app.get_document().to_string(),
        width,
        slint_markdown_core::layout::LayoutEngine::with_font_context(font_context),
    )));

    controller.borrow_mut().reproject(&app);

    // ------------------------------------------------------------------
    // Host-provided clipboard for the widget (PR note: this is the bench's
    // ONLY use of the private platform API for clipboard; upstream Slint
    // would expose this publicly — see docs/plan.md §9). The headless
    // platform implements the same Platform methods in-memory.
    // ------------------------------------------------------------------
    {
        let app2 = app.clone_strong();
        app.on_editor_clipboard_write(move |text| {
            use slint::private_unstable_api::re_exports::WindowInner;
            WindowInner::from_pub(app2.window())
                .context()
                .platform()
                .set_clipboard_text(&text.to_string(), slint::platform::Clipboard::DefaultClipboard);
        });
    }
    {
        let app2 = app.clone_strong();
        app.on_editor_clipboard_read(move || -> slint::SharedString {
            use slint::private_unstable_api::re_exports::WindowInner;
            let t = WindowInner::from_pub(app2.window())
                .context()
                .platform()
                .clipboard_text(slint::platform::Clipboard::DefaultClipboard);
            slint::SharedString::from(t.unwrap_or_default().as_str())
        });
    }
    {
        // Ctrl+V with a bitmap on the clipboard embeds it as a PNG data: URI
        // (web-editor behavior). Slint's clipboard API is text-only, so read
        // the image via arboard; empty string when there is no image (and in
        // the headless harness, where this is not wired).
        let app2 = app.clone_strong();
        app.on_editor_clipboard_read_image(move || -> slint::SharedString {
            let Ok(mut clip) = arboard::Clipboard::new() else {
                return slint::SharedString::new();
            };
            let Ok(img) = clip.get_image() else {
                return slint::SharedString::new();
            };
            let (w, h) = (img.width as u32, img.height as u32);
            if w == 0 || h == 0 {
                return slint::SharedString::new();
            }
            let mut out: Vec<u8> = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut out, w, h);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                let Ok(mut wtr) = enc.write_header() else {
                    return slint::SharedString::new();
                };
                if wtr.write_image_data(&img.bytes).is_err() {
                    return slint::SharedString::new();
                }
            }
            let uri = format!(
                "data:image/png;base64,{}",
                slint_markdown_core::image::base64_encode(&out)
            );
            let _ = app2;
            slint::SharedString::from(uri)
        });
    }

    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_content_pressed(move |x, y, ctrl, shift| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.press_at_mods(x as f32, y as f32, ctrl, shift, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_content_dragged(move |x, y| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.drag(-1, x as f32, y as f32, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_content_context(move |x, y| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.ctx_open_at(x as f32, y as f32, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_ctx_action(move |name| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.ctx_action(&name.to_string(), &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_ctx_dismissed(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.ctx_dismiss(&app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_content_released(move |x, y| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.release_at(x as f32, y as f32, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_content_hover(move |x, y| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.hover_at(x as f32, y as f32, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_content_dropped(move |x, y, data| {
            let mut open = None;
            if let Ok(mut c) = c.try_borrow_mut() {
                c.drop_at(x as f32, y as f32, &data, &app2);
                open = c.take_open_requested();
            }
            if let Some(p) = open {
                // invoke AFTER the borrow is dropped (the handler sets the
                // document, which re-enters the controller via document-synced)
                app2.invoke_editor_open_requested(slint::SharedString::from(p.to_string_lossy().as_ref()));
            }
            slint::private_unstable_api::re_exports::DragAction::Copy
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_content_double_clicked(move |x, y| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.double_click_at(x as f32, y as f32, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_deco_clicked(move |index, payload| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.deco_click(index, &payload.to_string(), &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_overlay_edited(move |text| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.handle_edited(&text.to_string(), &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_overlay_key_pressed(move |ev| {
            let (mut save, mut open_dlg, mut save_as) = (false, false, false);
            let r = match c.try_borrow_mut() {
                Ok(mut c) => {
                    let r = c.handle_key(&ev, &app2);
                    save = c.take_save_requested();
                    open_dlg = c.take_open_dialog_requested();
                    save_as = c.take_save_as_requested();
                    r
                }
                Err(_) => EventResult::Reject,
            };
            if save {
                // invoke AFTER the borrow is dropped: the save handler borrows
                // the controller to read the source
                app2.invoke_editor_save_requested();
            }
            if open_dlg {
                app2.invoke_editor_open_dialog_requested();
            }
            if save_as {
                app2.invoke_editor_save_as_requested();
            }
            r
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_link_popup_applied(move |url| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.link_popup_applied(&url.to_string(), &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_link_popup_alt_applied(move |alt| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.link_popup_alt_applied(&alt.to_string(), &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_link_popup_removed(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.link_popup_removed(&app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_link_popup_dismissed(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.link_popup_dismissed(&app2);
            }
        });
    }

    // NOTE: overlay-cursor-changed is intentionally NOT wired to the model.
    // Every caret/selection change is driven through handle_key / clicks /
    // handle_edited, which reproject and re-sync the overlay explicitly; the
    // overlay's own cursor-position notifications are echoes of that sync (and
    // arrive as transient anchor/cursor pairs), so applying them would corrupt
    // the selection.

    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        let save_path_n = save_path.clone();
        app.on_editor_action(move |name| {
            // Interactive app only: the img toolbar button / Ctrl+Shift+I opens
            // a native file picker first; picking a file inserts the image
            // construct at the caret, cancelling falls back to the URL popup.
            // (The headless drive harness keeps the plain popup behavior.)
            let name_s = name.to_string();
            if name_s == "image" && !crate::headless::is_headless() {
                let picked = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "ico"])
                    .add_filter("All files", &["*"])
                    .pick_file();
                if let Some(p) = picked {
                    if let Ok(mut cc) = c.try_borrow_mut() {
                        let url = p.to_string_lossy().replace('\\', "/");
                        let alt = p
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "image".to_string());
                        cc.ed.insert_image(&alt, &url);
                        cc.reproject(&app2);
                    }
                    return;
                }
            }
            let (mut save, mut export, mut open_dlg, mut save_as, mut new_doc) = (false, false, false, false, false);
            if let Ok(mut c) = c.try_borrow_mut() {
                c.action(&name_s, &app2);
                save = c.take_save_requested();
                export = c.take_export_requested();
                open_dlg = c.take_open_dialog_requested();
                save_as = c.take_save_as_requested();
                new_doc = c.take_new_requested();
            }
            if new_doc {
                // Ctrl+N: back to the untitled bench document
                *save_path_n.borrow_mut() = None;
                app2.set_app_title(slint::SharedString::from("Slint Markdown — native WYSIWYG bench"));
                println!("[new] fresh document");
            }
            if save {
                // invoke AFTER the borrow is dropped: the handler may borrow
                // the controller again (e.g. to read the source for saving)
                app2.invoke_editor_save_requested();
            }
            if export {
                app2.invoke_editor_export_html_requested();
            }
            if open_dlg {
                app2.invoke_editor_open_dialog_requested();
            }
            if save_as {
                app2.invoke_editor_save_as_requested();
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_content_width_changed(move |w| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.set_width(w);
                c.reproject(&app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_theme_changed(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.reproject(&app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_scrolled(move |dy, ctrl| {
            if let Ok(mut c) = c.try_borrow_mut() {
                if ctrl {
                    // Ctrl+wheel = zoom (web-editor convention)
                    let f = if dy > 0.0 { 1.15 } else { 1.0 / 1.15 };
                    c.zoom(f, &app2);
                } else {
                    c.scroll(dy as f32, &app2);
                }
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_scroll_thumb_dragged(move |dy, th, hh| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.scroll_thumb_dragged(dy as f32, th as f32, hh as f32, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_scroll_page(move |up| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.scroll_page(up, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_window_resized(move |w| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.set_width(w as f32 - 2.0);
                c.reproject(&app2);
            }
        });
    }
    {
        let c = controller.clone();
        let save_path = save_path.clone();
        let app3 = app.clone_strong();
        app.on_editor_save_requested(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                do_save(&app3, &mut c, &save_path);
            }
        });
    }
    {
        let app2 = app.clone_strong();
        let save_path_o = save_path.clone();
        app.on_editor_open_requested(move |path| {
            let p = std::path::PathBuf::from(path.to_string());
            match std::fs::read_to_string(&p) {
                Ok(content) => {
                    *save_path_o.borrow_mut() = Some(p.clone());
                    app2.set_document(slint::SharedString::from(content.as_str()));
                    app2.set_app_title(slint::SharedString::from(format!("{} — Slint Markdown", p.display()).as_str()));
                    println!("[open] {} bytes from {}", content.len(), p.display());
                }
                Err(e) => eprintln!("[open] {}: {e}", p.display()),
            }
        });
    }
    {
        // Ctrl+O: native open dialog (interactive app); headless harness prints
        let app2 = app.clone_strong();
        let save_path_d = save_path.clone();
        app.on_editor_open_dialog_requested(move || {
            if crate::headless::is_headless() {
                println!("[open-dialog] headless: no native dialog");
                return;
            }
            let picked = rfd::FileDialog::new()
                .add_filter("Markdown", &["md", "markdown", "txt"])
                .add_filter("All files", &["*"])
                .pick_file();
            if let Some(p) = picked {
                match std::fs::read_to_string(&p) {
                    Ok(content) => {
                        *save_path_d.borrow_mut() = Some(p.clone());
                        app2.set_document(slint::SharedString::from(content.as_str()));
                        app2.set_app_title(slint::SharedString::from(format!("{} — Slint Markdown", p.display()).as_str()));
                        println!("[open] {} bytes from {}", content.len(), p.display());
                    }
                    Err(e) => eprintln!("[open] {}: {e}", p.display()),
                }
            }
        });
    }
    {
        // Ctrl+Shift+S: native save-as dialog
        let c = controller.clone();
        let app2 = app.clone_strong();
        let save_path_s = save_path.clone();
        app.on_editor_save_as_requested(move || {
            if crate::headless::is_headless() {
                println!("[save-as] headless: no native dialog");
                return;
            }
            let target = rfd::FileDialog::new()
                .add_filter("Markdown", &["md", "markdown"])
                .set_file_name("document.md")
                .save_file();
            if let Some(p) = target {
                if let Ok(c) = c.try_borrow() {
                    let doc = c.ed.source();
                    match std::fs::write(&p, &doc) {
                        Ok(()) => {
                            *save_path_s.borrow_mut() = Some(p.clone());
                            app2.set_app_title(slint::SharedString::from(format!("{} — Slint Markdown", p.display()).as_str()));
                            println!("[save] {} bytes -> {}", doc.len(), p.display());
                        }
                        Err(e) => eprintln!("[save] failed to write {}: {e}", p.display()),
                    }
                }
            }
        });
    }
    {
        let c = controller.clone();
        let app3 = app.clone_strong();
        let save_path2 = save_path.clone();
        app.on_editor_export_html_requested(move || {
            if let Ok(c) = c.try_borrow() {
                let dark = app3.get_dark();
                let src = c.ed.source();
                let html = slint_markdown_core::html::render_html_ext(&src, dark);
                let target = save_path2
                    .borrow()
                    .clone()
                    .map(|p| p.with_extension("html"))
                    .unwrap_or_else(|| std::path::PathBuf::from("document.html"));
                match std::fs::write(&target, &html) {
                    Ok(()) => println!("[export-html] {} bytes -> {}", html.len(), target.display()),
                    Err(e) => eprintln!("[export-html] failed to write {}: {e}", target.display()),
                }
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_find_changed(move |t| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.find_set_query(&t.to_string(), &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_find_next(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.find_step(false, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_find_prev(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.find_step(true, &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_find_replace(move |t| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.find_replace(&t.to_string(), &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_find_replace_all(move |t| {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.find_replace_all(&t.to_string(), &app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_find_close(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.find_close(&app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_editor_find_options_changed(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                c.find_match_case = app2.get_editor_find_case();
                c.find_whole_word = app2.get_editor_find_word();
                c.reproject(&app2);
            }
        });
    }
    {
        let c = controller.clone();
        let app2 = app.clone_strong();
        app.on_document_synced(move || {
            if let Ok(mut c) = c.try_borrow_mut() {
                let doc = app2.get_document().to_string();
                if doc != c.ed.source() {
                    c.ed = slint_markdown_core::Editor::new(&doc);
                    c.mark_clean();
                    c.reproject(&app2);
                }
            }
        });
    }
    {
        // window title shows the file + a dirty bullet while there are unsaved
        // changes (desktop-editor convention)
        let app2 = app.clone_strong();
        let save_path_t = save_path.clone();
        app.on_editor_dirty_changed(move || {
            let dirty = app2.get_dirty();
            let path = save_path_t.borrow().clone();
            let title = match &path {
                Some(p) => format!("{}{} — Slint Markdown", if dirty { "● " } else { "" }, p.display()),
                None => {
                    if dirty {
                        "● Slint Markdown — native WYSIWYG bench".to_string()
                    } else {
                        "Slint Markdown — native WYSIWYG bench".to_string()
                    }
                }
            };
            app2.set_app_title(slint::SharedString::from(title.as_str()));
        });
    }

    {
        // desktop convention: closing with unsaved changes asks Save /
        // Discard / Cancel (native dialog; headless just closes)
        let app2 = app.clone_strong();
        let save_path2 = save_path.clone();
        let controller2 = controller.clone();
        app.window().on_close_requested(move || {
            if crate::headless::is_headless() {
                return slint::CloseRequestResponse::HideWindow;
            }
            save_bench_conf(&app2, &controller2);
            let dirty = match controller2.borrow() {
                c => c.is_dirty(),
            };
            // (save_bench_conf runs only in the interactive app; headless
            //  harness returns above without touching bench.conf)
            if !dirty {
                return slint::CloseRequestResponse::HideWindow;
            }
            let ans = rfd::MessageDialog::new()
                .set_title("Unsaved changes")
                .set_description("Save changes before closing?")
                .set_buttons(rfd::MessageButtons::YesNoCancel)
                .show();
            match ans {
                rfd::MessageDialogResult::Yes => {
                    if let Ok(mut c) = controller2.try_borrow_mut() {
                        do_save(&app2, &mut c, &save_path2);
                    }
                    slint::CloseRequestResponse::HideWindow
                }
                rfd::MessageDialogResult::No => slint::CloseRequestResponse::HideWindow,
                _ => slint::CloseRequestResponse::KeepWindowShown,
            }
        });
    }

    controller
}

/// Parse a color from a theme.conf value: `#rgb`, `#rrggbb`, `#rrggbbaa`,
/// or a small set of names.
fn parse_color(v: &str) -> Option<slint::Color> {
    let names: &[(&str, u8, u8, u8)] = &[
        ("white", 255, 255, 255), ("black", 0, 0, 0), ("transparent", 0, 0, 0),
        ("red", 220, 38, 38), ("green", 22, 163, 74), ("blue", 37, 99, 235),
        ("gray", 107, 114, 128), ("grey", 107, 114, 128), ("yellow", 234, 179, 8),
        ("orange", 249, 115, 22), ("purple", 147, 51, 234), ("pink", 236, 72, 153),
    ];
    if let Some(&(_, r, g, b)) = names.iter().find(|(n, _, _, _)| *n == v.to_ascii_lowercase()) {
        if v.to_ascii_lowercase() == "transparent" {
            return Some(slint::Color::from_argb_u8(0, 0, 0, 0));
        }
        return Some(slint::Color::from_rgb_u8(r, g, b));
    }
    let h = v.strip_prefix('#')?;
    let byte = |i: usize| -> Option<u8> { u8::from_str_radix(h.get(i..i + 2)?, 16).ok() };
    match h.len() {
        3 => {
            let r = u8::from_str_radix(&h[0..1].repeat(2), 16).ok()?;
            let g = u8::from_str_radix(&h[1..2].repeat(2), 16).ok()?;
            let b = u8::from_str_radix(&h[2..3].repeat(2), 16).ok()?;
            Some(slint::Color::from_rgb_u8(r, g, b))
        }
        6 => Some(slint::Color::from_rgb_u8(byte(0)?, byte(2)?, byte(4)?)),
        8 => Some(slint::Color::from_argb_u8(byte(6)?, byte(0)?, byte(2)?, byte(4)?)),
        _ => None,
    }
}

/// Optional host configuration: if a `theme.conf` file exists in the working
/// directory, apply it. One `key = value` per line, `#` comments. Keys are the
/// MdTheme field names (page-bg, text, link, caret, ...) for colors, plus
/// `dark = true|false`, `font-size = <px>`, `font-family = ...`,
/// `mono-font-family = ...`. The widget itself only exposes these as public
/// properties — this loader is bench-side host code, exactly how an upstream
/// integrator would configure the widget.
fn apply_theme_conf(app: &AppWindow, controller: &Rc<RefCell<Controller>>) {
    apply_theme_conf_file(app, controller, "theme.conf");
}

/// Testable core of `apply_theme_conf`: read `path` (missing file = no-op).
pub fn apply_theme_conf_file(app: &AppWindow, controller: &Rc<RefCell<Controller>>, path: &str) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let mut dark: Option<bool> = None;
    let mut font_size: Option<f32> = None;
    let mut font_family: Option<String> = None;
    let mut mono_family: Option<String> = None;
    let mut colors: Vec<(&'static str, slint::Color)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "dark" => dark = v.parse().ok(),
            "font-size" => font_size = v.trim_end_matches("px").trim().parse().ok(),
            "font-family" => font_family = Some(v.to_string()),
            "mono-font-family" => mono_family = Some(v.to_string()),
            _ => {
                if let Some(c) = parse_color(v) {
                    // validate the key is a real theme field
                    const FIELDS: &[&str] = &[
                        "page-bg", "canvas-bg", "text", "heading", "muted", "link", "image",
                        "code-text", "code-bg", "quote-bar", "fence-bg", "fence-lang", "grid",
                        "rule", "bullet", "checkbox", "checkbox-check", "selection", "caret",
                        "callout-note", "callout-tip", "callout-important", "callout-warning", "callout-caution",
                        "active-band", "match-bg", "match-current", "toolbar-bg",
                        "toolbar-border", "toolbar-hover", "toolbar-active", "toolbar-text",
                        "tooltip-bg", "tooltip-text",
                    ];
                    if let Some(&f) = FIELDS.iter().find(|f| **f == k) {
                        colors.push((f, c));
                    } else {
                        eprintln!("[theme.conf] unknown key {k:?}");
                    }
                } else {
                    eprintln!("[theme.conf] bad color for {k:?}: {v:?}");
                }
            }
        }
    }
    if dark.is_none() && font_size.is_none() && font_family.is_none() && mono_family.is_none() && colors.is_empty() {
        return;
    }
    if let Some(d) = dark {
        app.set_dark(d);
    }
    if !colors.is_empty() {
        let mut th = app.get_editor_theme();
        for (k, c) in &colors {
            let b = slint::Brush::from(*c);
            match *k {
                "page-bg" => th.page_bg = b,
                "canvas-bg" => th.canvas_bg = b,
                "text" => th.text = b,
                "heading" => th.heading = b,
                "muted" => th.muted = b,
                "link" => th.link = b,
                "image" => th.image = b,
                "code-text" => th.code_text = b,
                "code-bg" => th.code_bg = b,
                "quote-bar" => th.quote_bar = b,
                "fence-bg" => th.fence_bg = b,
                "fence-lang" => th.fence_lang = b,
                "grid" => th.grid = b,
                "rule" => th.rule = b,
                "bullet" => th.bullet = b,
                "checkbox" => th.checkbox = b,
                "checkbox-check" => th.checkbox_check = b,
                "selection" => th.selection = b,
                "caret" => th.caret = b,
                "active-band" => th.active_band = b,
                "match-bg" => th.match_bg = b,
                "match-current" => th.match_current = b,
                "toolbar-bg" => th.toolbar_bg = b,
                "toolbar-border" => th.toolbar_border = b,
                "toolbar-hover" => th.toolbar_hover = b,
                "toolbar-active" => th.toolbar_active = b,
                "toolbar-text" => th.toolbar_text = b,
                "tooltip-bg" => th.tooltip_bg = b,
                "tooltip-text" => th.tooltip_text = b,
                "callout-note" => th.callout_note = b,
                "callout-tip" => th.callout_tip = b,
                "callout-important" => th.callout_important = b,
                "callout-warning" => th.callout_warning = b,
                "callout-caution" => th.callout_caution = b,
                _ => {}
            }
        }
        app.set_editor_theme(th);
    }
    {
        let mut c = controller.borrow_mut();
        if let Some(px) = font_size {
            c.font.size = px.clamp(9.0, 34.0);
            c.font.line_height = c.font.size * 1.35;
        }
        if let Some(f) = &font_family {
            c.font.family = f.clone();
            app.set_editor_font_family(slint::SharedString::from(f.as_str()));
            app.set_editor_active_font_family(slint::SharedString::from(f.as_str()));
        }
        if let Some(f) = &mono_family {
            app.set_editor_mono_font_family(slint::SharedString::from(f.as_str()));
        }
        c.reproject(app);
    }
    println!("[theme.conf] applied ({} color overrides)", colors.len());
}

/// Write the current document to `save_path` (or document.md), mark clean,
/// refresh. Shared by Ctrl+S and the close-with-unsaved-changes prompt.
fn do_save(app: &AppWindow, c: &mut crate::editor_view::Controller, save_path: &Rc<RefCell<Option<std::path::PathBuf>>>) {
    let doc = c.ed.source();
    let target = save_path
        .borrow()
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from("document.md"));
    let n = doc.len();
    match std::fs::write(&target, &doc) {
        Ok(()) => {
            c.mark_clean();
            c.reproject(app);
            println!("[save] {} bytes -> {}", n, target.display());
        }
        Err(e) => eprintln!("[save] failed to write {}: {e}", target.display()),
    }
}

/// Parse the `spell-ignore` bench.conf value (comma-separated user-dictionary
/// words; commas can't appear inside a word by construction).
fn parse_spell_ignore(text: &str) -> Vec<String> {
    text.split(',')
        .map(|w| w.trim())
        .filter(|w| !w.is_empty() && w.chars().count() <= 64)
        .map(|w| w.to_string())
        .collect()
}

/// Format the user dictionary as the `spell-ignore` bench.conf value.
fn format_spell_ignore(words: &[String]) -> String {
    words.join(",")
}

/// Optional UI-state persistence: `bench.conf` (key = value, like theme.conf)
/// stores dark / page-mode / font-size (zoom) / spell-ignore (user dictionary)
/// so the bench restores its look across launches.
fn load_bench_conf(app: &AppWindow, controller: &Rc<RefCell<Controller>>) {
    let Ok(text) = std::fs::read_to_string("bench.conf") else {
        return;
    };
    let mut dark: Option<bool> = None;
    let mut page_mode: Option<u8> = None;
    let mut font_size: Option<f32> = None;
    let mut spell_ignore: Option<Vec<String>> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "dark" => dark = v.trim().parse().ok(),
            "page-mode" => page_mode = v.trim().parse().ok(),
            "font-size" => font_size = v.trim().trim_end_matches("px").trim().parse().ok(),
            "spell-ignore" => spell_ignore = Some(parse_spell_ignore(v)),
            _ => {}
        }
    }
    let mut c = controller.borrow_mut();
    if let Some(d) = dark {
        app.set_dark(d);
    }
    if let Some(m) = page_mode {
        c.set_page_mode(m);
    }
    if let Some(px) = font_size {
        c.font.size = px.clamp(9.0, 34.0);
        c.font.line_height = c.font.size * 1.35;
    }
    if let Some(ws) = spell_ignore {
        c.spell_ignored = ws;
    }
    c.reproject(app);
    println!("[bench.conf] restored UI state");
}

/// Persist the current UI state (theme preset, page width, zoom, user
/// dictionary) to `bench.conf`. Called on window close.
fn save_bench_conf(app: &AppWindow, controller: &Rc<RefCell<Controller>>) {
    let c = controller.borrow();
    let text = format!(
        "# Slint-markdown bench UI state (auto-saved on close)\ndark = {}\npage-mode = {}\nfont-size = {:.1}\nspell-ignore = {}\n",
        app.get_dark(),
        c.page_mode,
        c.font.size,
        format_spell_ignore(&c.spell_ignored)
    );
    if let Err(e) = std::fs::write("bench.conf", text) {
        eprintln!("[bench.conf] failed to save: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spell_ignore_conf_roundtrip() {
        let words = vec!["wordd".to_string(), "anothe".to_string(), "don't".to_string()];
        let line = format_spell_ignore(&words);
        assert_eq!(line, "wordd,anothe,don't");
        assert_eq!(parse_spell_ignore(&line), words);
    }

    #[test]
    fn spell_ignore_conf_skips_junk() {
        assert_eq!(parse_spell_ignore(""), Vec::<String>::new());
        assert_eq!(parse_spell_ignore(" , ,"), Vec::<String>::new());
        let long = "x".repeat(100);
        assert_eq!(parse_spell_ignore(&format!("ok,{long}")), vec!["ok".to_string()]);
    }
}

pub fn run() -> Result<(), slint::PlatformError> {
    // optional CLI arg: a Markdown file to open; Ctrl+S writes back to it
    let file = std::env::args().nth(1);
    let app = AppWindow::new()?;
    // size + show BEFORE wiring so the controller's initial content width is
    // the real window width (otherwise layouts clamp to the 40px minimum)
    app.window().set_size(slint::WindowSize::Logical(slint::LogicalSize::new(920.0, 660.0)));
    let save_path = Rc::new(RefCell::new(file.clone().map(std::path::PathBuf::from)));
    if let Some(p) = &file {
        match std::fs::read_to_string(p) {
            Ok(content) => {
                app.set_document(slint::SharedString::from(content.as_str()));
                app.set_app_title(slint::SharedString::from(format!("{p} — Slint Markdown").as_str()));
            }
            Err(e) => eprintln!("[open] {}: {e} — starting with the demo document", p),
        }
    }
    app.show()?;
    let _controller = wire(&app, save_path.clone());
    apply_theme_conf(&app, &_controller);
    load_bench_conf(&app, &_controller);
    app.run()
}
