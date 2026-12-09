//! drive — scripted interaction driver for the bench app, headless.
//!
//! Runs a line-based script against the real UI handlers and renders
//! screenshots at `shot` commands:
//!
//!   shot <path>                 render PNG now
//!   type <text>                 type text through the real key-event path
//!   key <name> [shift] [ctrl]   press a key (backspace, return, tab, left,
//!                               right, up, down, home, end, escape, ...)
//!   click <block> <x> <y>       mouse click inside a block (block-relative)
//!   action <name>               toolbar action (bold, italic, h1, bullet, ...)
//!   source                      print the markdown source
//!   expect <substr>             assert source contains substr (else exit 1)
//!   setcaret <byte>             set caret
//!   sleep <ms>                  pump timers
//!
//! usage: drive [--script file] [--shot-dir dir]
//!    default script drives a demo session; --script reads commands from file.

use slint::platform::{Key, WindowEvent};
use slint::SharedString;
use slint::Model;
use slint::ComponentHandle;
use slint_markdown_bench::app_wiring;
use slint_markdown_bench::headless;
use std::cell::RefCell;
use std::rc::Rc;

fn key_char(name: &str) -> Option<Key> {
    Some(match name {
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "return" | "enter" => Key::Return,
        "tab" => Key::Tab,
        "left" => Key::LeftArrow,
        "right" => Key::RightArrow,
        "up" => Key::UpArrow,
        "down" => Key::DownArrow,
        "home" => Key::Home,
        "end" => Key::End,
        "escape" => Key::Escape,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "f11" => Key::F11,
        "space" => Key::Space,
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => {
                    return Some(match c.to_ascii_uppercase() {
                        'A' => Key::A, 'B' => Key::B, 'C' => Key::C, 'D' => Key::D, 'E' => Key::E,
                        'F' => Key::F, 'G' => Key::G, 'H' => Key::H, 'I' => Key::I, 'J' => Key::J,
                        'K' => Key::K, 'L' => Key::L, 'M' => Key::M, 'N' => Key::N, 'O' => Key::O,
                        'P' => Key::P, 'Q' => Key::Q, 'R' => Key::R, 'S' => Key::S, 'T' => Key::T,
                        'U' => Key::U, 'V' => Key::V, 'W' => Key::W, 'X' => Key::X, 'Y' => Key::Y,
                        'Z' => Key::Z, _ => return None,
                    })
                }
                (Some('0'), None) => Key::Digit0,
                (Some('1'), None) => Key::Digit1,
                (Some('2'), None) => Key::Digit2,
                (Some('3'), None) => Key::Digit3,
                (Some('4'), None) => Key::Digit4,
                (Some('5'), None) => Key::Digit5,
                (Some('6'), None) => Key::Digit6,
                (Some('7'), None) => Key::Digit7,
                (Some('8'), None) => Key::Digit8,
                (Some('9'), None) => Key::Digit9,
                _ => return None,
            }
        }
    })
}

fn main() {
    // never spawn a browser from the headless driver
    std::env::set_var("SLINT_MD_NO_BROWSER", "1");
    let args: Vec<String> = std::env::args().collect();
    let script_file = args.iter().position(|a| a == "--script").and_then(|i| args.get(i + 1)).cloned();
    let shot_dir = args
        .iter()
        .position(|a| a == "--shot-dir")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "shots".to_string());

    let script = match &script_file {
        Some(f) => std::fs::read_to_string(f).unwrap(),
        None => default_script(),
    };

    let shared = headless::install();
    let app = slint_markdown_bench::AppWindow::new().unwrap();
    app.window().set_size(slint::WindowSize::Logical(slint::LogicalSize::new(920.0, 660.0)));
    app.show().unwrap();
    headless::pump();
    let controller: Rc<RefCell<slint_markdown_bench::editor_view::Controller>> = app_wiring::wire(&app, std::rc::Rc::new(std::cell::RefCell::new(None)));
    headless::pump();
    app.invoke_editor_focus();
    headless::pump();

    let mut shot_n = 0;
    for line in script.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        let cmd = parts[0];
        match cmd {
            "shot" => {
                let path = parts.get(1).map(|s| s.to_string()).unwrap_or_else(|| format!("{shot_dir}/drive{shot_n:03}.png"));
                shot_n += 1;
                headless::render_png(&shared, &app, &path, 920, 660);
            }
            "shotraw" => {
                // render at the CURRENT window size (after a `resize`)
                let path = parts.get(1).map(|s| s.to_string()).unwrap_or_else(|| format!("{shot_dir}/raw{shot_n:03}.png"));
                shot_n += 1;
                headless::render_png_current(&shared, &app, &path);
            }
            "type" => {
                // Route each char through the widget's key hook — the same
                // handler the overlay's key-pressed callback uses (the real
                // platform dispatch loses the first key to window activation
                // in the headless backend; `type-real` exercises that path).
                let text = parts[1..].join(" ");
                for c in text.chars() {
                    app.invoke_editor_press_key(slint::SharedString::from(c.to_string()), slint::SharedString::new(), false, false, false);
                    headless::pump();
                }
            }
            "type-real" => {
                let text = parts[1..].join(" ");
                app.invoke_editor_focus();
                headless::pump();
                for c in text.chars() {
                    app.window().dispatch_event(WindowEvent::KeyPressed { text: slint::SharedString::from(c.to_string()) });
                    headless::pump();
                }
            }
            "key" => {
                // accept `key a ctrl shift`, `key shift end`, and combos `key ctrl+shift+a`
                let mut name = "return";
                let mut shift = false;
                let mut ctrl = false;
                let mut alt = false;
                for tok in &parts[1..] {
                    for seg in tok.split('+') {
                        match seg {
                            "shift" => shift = true,
                            "ctrl" | "control" => ctrl = true,
                            "alt" => alt = true,
                            other => name = other,
                        }
                    }
                }
                // route through the widget's key hook (builds a KeyEvent with
                // modifiers and calls the same handler the overlay uses)
                let text: SharedString = key_char(name).map(|k| SharedString::from(k)).unwrap_or_default();
                app.invoke_editor_press_key(text, slint::SharedString::from(name), shift, ctrl, alt);
                headless::pump();
            }
            "click" => {
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let x: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(10.0);
                let y: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(5.0);
                // find block geometry from the projection
                let blocks = app.get_blocks();
                let mut bx = 0.0f32;
                let mut by = 0.0f32;
                let mut found = false;
                for b in blocks.iter() {
                    let b = b;
                    if b.index == block {
                        bx = b.x as f32;
                        by = b.y as f32;
                        found = true;
                        break;
                    }
                }
                if found {
                    let scroll = app.get_viewport_y() as f32;
                    let pos = slint::LogicalPosition::new(bx + x, by + y + 34.0 - scroll);
                    app.window().dispatch_event(WindowEvent::PointerPressed {
                        position: pos,
                        button: slint::platform::PointerEventButton::Left,
                    });
                    app.window().dispatch_event(WindowEvent::PointerReleased {
                        position: pos,
                        button: slint::platform::PointerEventButton::Left,
                    });
                    headless::pump();
                } else {
                    eprintln!("click: block {block} not found");
                }
            }
            "action" => {
                let name = parts.get(1).copied().unwrap_or("");
                let (save, export) = {
                    let mut c = controller.borrow_mut();
                    c.action(name, &app);
                    (c.take_save_requested(), c.take_export_requested())
                };
                headless::pump();
                // mirror the wiring: deferred callbacks fire after the borrow drops
                if save {
                    app.invoke_editor_save_requested();
                    headless::pump();
                }
                if export {
                    app.invoke_editor_export_html_requested();
                    headless::pump();
                }
            }
            "colresize" => {
                // colresize <needle> <dx>: full press/drag/release on the column
                // boundary right of the needle's cell, dragged by dx px
                let needle = parts.get(1).map(|s| s.to_string()).unwrap_or_default();
                let dx: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let src = controller.borrow().ed.source().to_string();
                let off = src.find(&needle).unwrap_or(0);
                let pt = {
                    let mut c = controller.borrow_mut();
                    c.debug_table_boundary_right(off)
                };
                if let Some((bx, by)) = pt {
                    controller.borrow_mut().press_at(bx, by, &app);
                    headless::pump();
                    controller.borrow_mut().drag(-1, bx + dx, by, &app);
                    headless::pump();
                    controller.borrow_mut().release_at(bx + dx, by, &app);
                    headless::pump();
                    println!("colresize {needle:?} dx={dx}: boundary at ({bx:.1},{by:.1})");
                } else {
                    println!("colresize {needle:?}: no table boundary found");
                }
            }
            "pagew" => {
                // pagew <0-3>: set the page width preset and print geometry
                let m: u8 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(3);
                let mut c = controller.borrow_mut();
                c.set_page_mode(m);
                c.reproject(&app);
                headless::pump();
                println!(
                    "pagew {m}: page-mode={} page-x={:.1} content-width={:.1}",
                    app.get_editor_page_mode(),
                    app.get_editor_page_x() as f32,
                    c.content_width
                );
            }
            "linkpopup" => {
                let lp = app.get_editor_link_popup();
                println!("link-popup visible={} x={:.1} y={:.1} url={:?}", lp.visible, lp.x as f32, lp.y as f32, lp.url.to_string());
            }
            "linkset" => {
                let url = parts[1..].join(" ");
                controller.borrow_mut().link_popup_applied(&url, &app);
                headless::pump();
            }
            "linkrm" => {
                controller.borrow_mut().link_popup_removed(&app);
                headless::pump();
            }
            "linkalt" => {
                let alt = parts[1..].join(" ");
                controller.borrow_mut().link_popup_alt_applied(&alt, &app);
                headless::pump();
            }
            "linkesc" => {
                controller.borrow_mut().link_popup_dismissed(&app);
                headless::pump();
            }
            "findcase" | "findword" => {
                // findcase|findword <0|1>: toggle a find option and recompute
                let on = parts.get(1).map(|s| *s == "1" || *s == "on").unwrap_or(true);
                {
                    let mut c = controller.borrow_mut();
                    if cmd == "findcase" { c.find_match_case = on; } else { c.find_whole_word = on; }
                    app.set_editor_find_case(c.find_match_case);
                    app.set_editor_find_word(c.find_whole_word);
                    c.reproject(&app);
                }
                headless::pump();
                let c = controller.borrow();
                println!("{cmd} {on}: matches={} count={:?}", c.find_matches.len(), app.get_editor_find_count().to_string());
            }
            "find" => {
                // find <query...>: open the bar and set the query
                let q = parts[1..].join(" ");
                {
                    let mut c = controller.borrow_mut();
                    c.find_open_bar(&app);
                    c.find_set_query(&q, &app);
                }
                headless::pump();
                let c = controller.borrow();
                println!("find {:?}: matches={} idx={} count={:?}", q, c.find_matches.len(), c.find_idx, app.get_editor_find_count().to_string());
            }
            "goto" => {
                // goto <line>: Ctrl+G mode — open goto bar, set the line, jump
                let q = parts.get(1).map(|s| s.to_string()).unwrap_or_default();
                {
                    let mut c = controller.borrow_mut();
                    c.find_open_goto(&app);
                    c.find_set_query(&q, &app);
                    c.find_step(false, &app);
                }
                headless::pump();
                let c = controller.borrow();
                println!("goto {q}: sel={:?} count={:?}", c.ed.sel, app.get_editor_find_count().to_string());
            }
            "findnext" => {
                controller.borrow_mut().find_step(false, &app);
                headless::pump();
                let c = controller.borrow();
                println!("findnext: idx={} count={:?} sel={:?}", c.find_idx, app.get_editor_find_count().to_string(), c.ed.sel);
            }
            "findprev" => {
                controller.borrow_mut().find_step(true, &app);
                headless::pump();
                let c = controller.borrow();
                println!("findprev: idx={} count={:?} sel={:?}", c.find_idx, app.get_editor_find_count().to_string(), c.ed.sel);
            }
            "replace" => {
                let t = parts[1..].join(" ");
                controller.borrow_mut().find_replace(&t, &app);
                headless::pump();
                let c = controller.borrow();
                println!("replace {:?}: matches={} idx={}", t, c.find_matches.len(), c.find_idx);
            }
            "replaceall" => {
                let t = parts[1..].join(" ");
                controller.borrow_mut().find_replace_all(&t, &app);
                headless::pump();
                let c = controller.borrow();
                println!("replaceall {:?}: remaining matches={}", t, c.find_matches.len());
            }
            "findclose" => {
                controller.borrow_mut().find_close(&app);
                headless::pump();
                println!("find closed, visible={}", app.get_editor_find_visible());
            }
            "findinfo" => {
                let c = controller.borrow();
                println!(
                    "findinfo: open={} query={:?} matches={} idx={} count={:?} visible={} match-rects={}",
                    c.find_open, c.find_query, c.find_matches.len(), c.find_idx,
                    app.get_editor_find_count().to_string(), app.get_editor_find_visible(),
                    app.get_editor_match_rects().iter().count()
                );
            }
            "drag" => {
                eprintln!("[drive-drag] start");
                // drag <block> <x1> <y1> <x2> <y2>: press, move, release (content coords)
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let x1: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let y1: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let x2: f32 = parts.get(4).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let y2: f32 = parts.get(5).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let blocks = app.get_blocks();
                let mut bx = 0.0f32;
                let mut by = 0.0f32;
                for b in blocks.iter() {
                    if b.index == block {
                        bx = b.x as f32;
                        by = b.y as f32;
                        break;
                    }
                }
                let scroll = app.get_viewport_y() as f32;
                let p1 = slint::LogicalPosition::new(bx + x1, by + y1 + 34.0 - scroll);
                let p2 = slint::LogicalPosition::new(bx + x2, by + y2 + 34.0 - scroll);
                app.window().dispatch_event(WindowEvent::PointerMoved { position: p1 });
                headless::pump();
                app.window().dispatch_event(WindowEvent::PointerPressed { position: p1, button: slint::platform::PointerEventButton::Left });
                headless::pump();
                app.window().dispatch_event(WindowEvent::PointerMoved { position: p2 });
                headless::pump();
                app.window().dispatch_event(WindowEvent::PointerMoved { position: p2 });
                headless::pump();
                app.window().dispatch_event(WindowEvent::PointerReleased { position: p2, button: slint::platform::PointerEventButton::Left });
                headless::pump();
                let c = controller.borrow();
                println!("after drag: sel anchor={} head={}", c.ed.sel.anchor, c.ed.sel.head);
            }
            "dblclick" => {
                // dblclick <block> <x> <y>: two press/release cycles at one point
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let x: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(10.0);
                let y: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(5.0);
                let blocks = app.get_blocks();
                let mut bx = 0.0f32;
                let mut by = 0.0f32;
                for b in blocks.iter() {
                    if b.index == block {
                        bx = b.x as f32;
                        by = b.y as f32;
                        break;
                    }
                }
                let scroll = app.get_viewport_y() as f32;
                let p = slint::LogicalPosition::new(bx + x, by + y + 34.0 - scroll);
                for _ in 0..2 {
                    app.window().dispatch_event(WindowEvent::PointerPressed { position: p, button: slint::platform::PointerEventButton::Left });
                    headless::pump();
                    app.window().dispatch_event(WindowEvent::PointerReleased { position: p, button: slint::platform::PointerEventButton::Left });
                    headless::pump();
                }
                let c = controller.borrow();
                println!("after dblclick: sel anchor={} head={} text={:?}", c.ed.sel.anchor, c.ed.sel.head, &c.ed.source()[c.ed.sel.start()..c.ed.sel.end()]);
            }
            "press" => {
                // press <block> <x> <y>: route a press through the same callback as pointer-down
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let x: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let y: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let mut bx = 0.0f32;
                let mut by = 0.0f32;
                for b in app.get_blocks().iter() {
                    if b.index == block {
                        bx = b.x as f32;
                        by = b.y as f32;
                        break;
                    }
                }
                controller.borrow_mut().press_at(bx + x, by + y, &app);
                headless::pump();
                let c = controller.borrow();
                println!("press: sel anchor={} head={}", c.ed.sel.anchor, c.ed.sel.head);
            }
            "dropfile" => {
                // dropfile <block> <x> <y> <path...>: simulate dropping a file
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let x: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let y: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let path = parts[4..].join(" ");
                let blocks = app.get_blocks();
                let mut bx = 0.0f32;
                let mut by = 0.0f32;
                for b in blocks.iter() {
                    if b.index == block {
                        bx = b.x as f32;
                        by = b.y as f32;
                        break;
                    }
                }
                let mut dt = slint::DataTransfer::default();
                dt.set_file_paths(std::iter::once(std::path::PathBuf::from(&path)));
                let open = {
                    let mut c = controller.borrow_mut();
                    c.drop_at(bx + x, by + y, &dt, &app);
                    c.take_open_requested()
                };
                headless::pump();
                if let Some(p) = open {
                    app.invoke_editor_open_requested(slint::SharedString::from(p.to_string_lossy().as_ref()));
                    headless::pump();
                }
                println!("dropfile {path:?}");
            }
            "droptext" => {
                // droptext <block> <x> <y> <text...>: simulate dropping text
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let x: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let y: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let text = parts[4..].join(" ");
                let blocks = app.get_blocks();
                let mut bx = 0.0f32;
                let mut by = 0.0f32;
                for b in blocks.iter() {
                    if b.index == block {
                        bx = b.x as f32;
                        by = b.y as f32;
                        break;
                    }
                }
                let mut dt = slint::DataTransfer::default();
                dt.set_plain_text(slint::SharedString::from(text.as_str()));
                controller.borrow_mut().drop_at(bx + x, by + y, &dt, &app);
                headless::pump();
                println!("droptext {text:?}");
            }
            "ctrlpress" => {
                // ctrlpress <block> <x> <y>: Ctrl+Click (opens a link if hit)
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let x: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let y: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let blocks = app.get_blocks();
                let mut bx = 0.0f32;
                let mut by = 0.0f32;
                for b in blocks.iter() {
                    if b.index == block {
                        bx = b.x as f32;
                        by = b.y as f32;
                        break;
                    }
                }
                // ctrlpress <block> <x> <y> [shift]: press with ctrl, and
                // optionally shift (shift+click extends the selection)
                let shift = parts.get(4).map(|s| *s == "shift").unwrap_or(false);
                controller.borrow_mut().press_at_mods(bx + x, by + y, true, shift, &app);
                headless::pump();
                let c = controller.borrow();
                println!("ctrlpress: sel anchor={} head={}", c.ed.sel.anchor, c.ed.sel.head);
            }
            "shiftpress" => {
                // shiftpress <substr...>: shift+click at the glyph of the first
                // occurrence (extends the selection from the anchor)
                let needle = parts[1..].join(" ");
                let at = controller.borrow().ed.source().find(&needle).unwrap_or(0);
                let saved = controller.borrow().ed.sel;
                {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = slint_markdown_core::doc::Selection::caret(at);
                    c.reproject(&app);
                }
                headless::pump();
                let caret = app.get_caret();
                let (cx, cy) = (caret.x as f32 + 2.0, caret.y as f32 + caret.height as f32 / 2.0);
                println!("shiftpress coords ({cx},{cy}) from caret {:?}", caret);
                {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = saved;
                    c.reproject(&app);
                }
                headless::pump();
                controller.borrow_mut().press_at_mods(cx, cy, false, true, &app);
                headless::pump();
                let c = controller.borrow();
                println!("shiftpress {needle:?} -> sel {:?}", c.ed.sel);
            }
            "move" => {
                // move <block> <cx> <cy>: drag to CONTENT-absolute coords
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let cx: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let cy: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                controller.borrow_mut().drag(block, cx, cy, &app);
                headless::pump();
                let c = controller.borrow();
                println!("move: sel anchor={} head={}", c.ed.sel.anchor, c.ed.sel.head);
            }
            "selectrange" => {
                // selectrange <anchor> <head>: set an explicit selection
                let a: usize = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let h: usize = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
                let mut c = controller.borrow_mut();
                c.ed.sel = slint_markdown_core::doc::Selection::range(a, h);
                c.reproject(&app);
                headless::pump();
                println!("selectrange: sel {:?}", c.ed.sel);
            }
            "dblclickat" => {
                // dblclickat <substr...>: double-click at the glyph of the first
                // occurrence (like pressat, but two clicks) and print the selection
                let needle = parts[1..].join(" ");
                let at = controller.borrow().ed.source().find(&needle).unwrap_or(0);
                {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = slint_markdown_core::doc::Selection::caret(at);
                    c.reproject(&app);
                }
                headless::pump();
                let caret = app.get_caret();
                let (cx, cy) = (caret.x as f32 + 2.0, caret.y as f32 + caret.height as f32 / 2.0);
                controller.borrow_mut().double_click_at(cx, cy, &app);
                headless::pump();
                let c = controller.borrow();
                println!(
                    "dblclickat {needle:?}: sel {}..{} text={:?}",
                    c.ed.sel.start(),
                    c.ed.sel.end(),
                    &c.ed.source()[c.ed.sel.start()..c.ed.sel.end()]
                );
            }
            "dragto" => {
                // dragto <from...> <to...>: press at glyph of `from`, drag to glyph
                // of `to`, release — prints the resulting selection
                let mut it = parts[1..].iter();
                let from = it.next().cloned().unwrap_or_default().to_string();
                let to = it.cloned().collect::<Vec<&str>>().join(" ");
                let src = controller.borrow().ed.source().to_string();
                let a = src.find(&from).unwrap_or(0);
                let b = src.find(&to).unwrap_or(0);
                let point = |off: usize| -> (f32, f32) {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = slint_markdown_core::doc::Selection::caret(off);
                    c.reproject(&app);
                    headless::pump();
                    let caret = app.get_caret();
                    (caret.x as f32 + 2.0, caret.y as f32 + caret.height as f32 / 2.0)
                };
                let (x1, y1) = point(a);
                let (x2, y2) = point(b);
                {
                    let mut c = controller.borrow_mut();
                    c.press_at(x1, y1, &app);
                }
                headless::pump();
                controller.borrow_mut().drag(-1, x2, y2, &app);
                headless::pump();
                controller.borrow_mut().release_at(x2, y2, &app);
                headless::pump();
                let c = controller.borrow();
                println!(
                    "dragto {from:?} -> {to:?}: sel {}..{} text={:?}",
                    c.ed.sel.start(),
                    c.ed.sel.end(),
                    &c.ed.source()[c.ed.sel.start()..c.ed.sel.end()]
                );
            }
            "pressat" => {
                // pressat <substr...>: press at the glyph of the first occurrence
                // (the current selection is preserved across the caret lookup)
                let needle = parts[1..].join(" ");
                let at = controller.borrow().ed.source().find(&needle).unwrap_or(0);
                let saved = controller.borrow().ed.sel;
                {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = slint_markdown_core::doc::Selection::caret(at);
                    c.reproject(&app);
                }
                headless::pump();
                let caret = app.get_caret();
                let (cx, cy) = (caret.x as f32 + 2.0, caret.y as f32 + caret.height as f32 / 2.0);
                {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = saved;
                    c.reproject(&app);
                }
                headless::pump();
                controller.borrow_mut().press_at(cx, cy, &app);
                headless::pump();
                let c = controller.borrow();
                println!("pressat {needle:?} -> sel {:?}", c.ed.sel);
            }
            "moveat" => {
                // moveat <substr...>: drag to the glyph of the first occurrence
                let needle = parts[1..].join(" ");
                let at = controller.borrow().ed.source().find(&needle).unwrap_or(0);
                let saved = controller.borrow().ed.sel;
                {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = slint_markdown_core::doc::Selection::caret(at);
                    c.reproject(&app);
                }
                headless::pump();
                let caret = app.get_caret();
                let (cx, cy) = (caret.x as f32 + 2.0, caret.y as f32 + caret.height as f32 / 2.0);
                {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = saved;
                    c.reproject(&app);
                }
                headless::pump();
                controller.borrow_mut().drag(-1, cx, cy, &app);
                headless::pump();
                let c = controller.borrow();
                println!("moveat {needle:?} -> sel {:?}", c.ed.sel);
            }
            "release" => {
                // release <cx> <cy>: pointer release at CONTENT-absolute coords
                let cx: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let cy: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                controller.borrow_mut().release_at(cx, cy, &app);
                headless::pump();
                let c = controller.borrow();
                println!("release: sel {:?}", c.ed.sel);
            }
            "ctx" => {
                // ctx <cx> <cy>: right-click at CONTENT-absolute coords
                let cx: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let cy: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                controller.borrow_mut().ctx_open_at(cx, cy, &app);
                headless::pump();
                println!("ctx ({cx},{cy}): visible={} items={}", app.get_editor_ctx_visible(), app.get_editor_ctx_items().iter().count());
            }
            "ctxinfo" => {
                println!("ctx visible={} at ({},{})", app.get_editor_ctx_visible(), app.get_editor_ctx_x() as f32, app.get_editor_ctx_y() as f32);
                for it in app.get_editor_ctx_items().iter() {
                    println!("  {:?} action={:?} enabled={} sep={}", it.text, it.action, it.enabled, it.separator);
                }
            }
            "ctxact" => {
                let name = parts.get(1).copied().unwrap_or("");
                controller.borrow_mut().ctx_action(name, &app);
                headless::pump();
                println!("ctxact {name}: visible={}", app.get_editor_ctx_visible());
            }
            "ctxdismiss" => {
                controller.borrow_mut().ctx_dismiss(&app);
                headless::pump();
                println!("ctxdismiss: visible={}", app.get_editor_ctx_visible());
            }
            "hitprobe" => {
                // hitprobe <cx> <cy>: print block_at_point + hit_at internals
                let cx: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let cy: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let mut c = controller.borrow_mut();
                let bap = c.debug_block_at_point(cx, cy);
                let hit = c.debug_hit_at(cx, cy);
                println!("hitprobe ({cx},{cy}) -> block_at_point {:?} hit_at {:?}", bap, hit);
                println!("hitdetail: {}", c.debug_hit_detail(cx, cy));
            }
            "hover" => {
                // hover <cx> <cy>: pointer hover at CONTENT-absolute coords
                let cx: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let cy: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                controller.borrow_mut().hover_at(cx, cy, &app);
                headless::pump();
                println!("hover ({cx},{cy}): interactive={}", app.get_editor_hover_interactive());
            }
            "hoverat" => {
                // hoverat <substr...>: caret at the first occurrence, then
                // hover at the caret glyph (content-absolute)
                let needle = parts[1..].join(" ");
                let at = controller.borrow().ed.source().find(&needle).unwrap_or(0);
                {
                    let mut c = controller.borrow_mut();
                    c.ed.sel = slint_markdown_core::doc::Selection::caret(at);
                    c.reproject(&app);
                }
                headless::pump();
                let caret = app.get_caret();
                let (cx, cy) = (caret.x as f32 + 2.0, caret.y as f32 + caret.height as f32 / 2.0);
                controller.borrow_mut().hover_at(cx, cy, &app);
                headless::pump();
                println!("hoverat {needle:?} -> ({cx},{cy}) interactive={}", app.get_editor_hover_interactive());
            }
            "hoverbox" => {
                // hoverbox [substr...]: hover the task checkbox on the caret's
                // line (or on the line containing substr)
                let needle = parts[1..].join(" ");
                if !needle.is_empty() {
                    let at = controller.borrow().ed.source().find(&needle).unwrap_or(0);
                    let mut c = controller.borrow_mut();
                    c.ed.sel = slint_markdown_core::doc::Selection::caret(at);
                    c.reproject(&app);
                }
                headless::pump();
                let pt = controller.borrow_mut().checkbox_point();
                match pt {
                    Some((cx, cy)) => {
                        controller.borrow_mut().hover_at(cx, cy, &app);
                        headless::pump();
                        println!("hoverbox -> ({cx},{cy}) interactive={}", app.get_editor_hover_interactive());
                    }
                    None => println!("hoverbox: no task checkbox on the caret's line"),
                }
            }
            "expecthover" => {
                let want = parts.get(1).map(|s| *s == "on" || *s == "1" || *s == "true").unwrap_or(true);
                let got = app.get_editor_hover_interactive();
                if got != want {
                    eprintln!("EXPECT FAILED: hover-interactive = {got}, wanted {want}");
                    std::process::exit(1);
                }
                println!("expecthover ok: interactive={got}");
            }
            "chrometip" => {
                // chrometip <text|-> : set/clear the chrome (toolbar) tooltip (test hook)
                let t = parts.get(1).map(|s| s.to_string()).unwrap_or_default();
                if t == "-" { app.set_editor_chrome_tip(slint::SharedString::new()); }
                else { app.set_editor_chrome_tip(slint::SharedString::from(t)); }
                headless::pump();
            }
            "expectchrometip" => {
                let want = parts[1..].join(" ");
                headless::pump();
                let got = app.get_editor_chrome_tip().to_string();
                if got.contains(&want) {
                    println!("expectchrometip ok: {got:?}");
                } else {
                    eprintln!("EXPECTCHROMETIP FAILED: chrome-tip = {got:?}, wanted to contain {want:?}");
                    std::process::exit(2);
                }
            }
            "expecttip" => {
                // expecttip <substr...>: the hover tooltip must contain substr
                let want = parts[1..].join(" ");
                let got = app.get_editor_hover_tip().to_string();
                if !got.contains(&want) {
                    eprintln!("EXPECT FAILED: hover-tip = {got:?}, wanted to contain {want:?}");
                    std::process::exit(1);
                }
                println!("expecttip ok: {got:?}");
            }
            "dblclick2" => {
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let x: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(10.0);
                let y: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(5.0);
                let mut bx = 0.0f32;
                let mut by = 0.0f32;
                for b in app.get_blocks().iter() {
                    if b.index == block {
                        bx = b.x as f32;
                        by = b.y as f32;
                        break;
                    }
                }
                controller.borrow_mut().double_click_at(bx + x, by + y, &app);
                headless::pump();
                let c = controller.borrow();
                println!("dblclick2: sel anchor={} head={} text={:?}", c.ed.sel.anchor, c.ed.sel.head, &c.ed.source()[c.ed.sel.start()..c.ed.sel.end()]);
            }
            "dark" => {
                // dark [on|off]: switch the editor theme preset
                let on = parts.get(1).map(|s| *s == "on" || *s == "1" || *s == "true").unwrap_or(true);
                app.set_dark(on);
                headless::pump();
                headless::pump();
            }
            "togglecheck" => {
                // togglecheck: flip the task checkbox on the caret's line
                controller.borrow_mut().ed.toggle_task_check();
                headless::pump();
            }
            "wheel" => {
                let dy: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let ctrl = parts.get(2).map(|s| *s == "ctrl").unwrap_or(false);
                let mut c = controller.borrow_mut();
                if ctrl {
                    let f = if dy > 0.0 { 1.15 } else { 1.0 / 1.15 };
                    c.zoom(f, &app);
                    println!("wheel {dy} ctrl: font-size={:.2}", c.font.size);
                } else {
                    c.scroll(dy, &app);
                    println!("wheel {dy}: viewport-y={}", app.get_viewport_y());
                }
                headless::pump();
            }
            "sbdrag" => {
                // sbdrag <dy> <track-h> <thumb-h>: scrollbar thumb drag
                let dy: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let th: f32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(600.0);
                let hh: f32 = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(100.0);
                controller.borrow_mut().scroll_thumb_dragged(dy, th, hh, &app);
                headless::pump();
                println!("sbdrag {dy}: viewport-y={}", app.get_viewport_y());
            }
            "sbpage" => {
                let up = parts.get(1).map(|s| *s == "up").unwrap_or(false);
                controller.borrow_mut().scroll_page(up, &app);
                headless::pump();
                println!("sbpage {}: viewport-y={}", if up { "up" } else { "down" }, app.get_viewport_y());
            }
            "nexpect" => {
                let needle = parts[1..].join(" ");
                let src = controller.borrow().ed.source();
                if src.contains(&needle) {
                    eprintln!("NEXPECT FAILED: source unexpectedly contains {needle:?}\nsource:\n{src}");
                    std::process::exit(1);
                } else {
                    println!("nexpect ok: {needle:?}");
                }
            }
            "decoclick" => {
                // decoclick <block> <payload> — click an overlaid control (table buttons)
                let block: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let payload = parts.get(2).copied().unwrap_or("");
                controller.borrow_mut().deco_click(block, payload, &app);
                headless::pump();
            }
            "clip" => {
                let t = slint_markdown_bench::headless::CLIPBOARD.with(|c| c.borrow().clone());
                println!("clipboard: {:?}", t);
            }
            "clipset" => {
                // clipset <text...>: set the headless clipboard
                let t = parts[1..].join(" ");
                println!("clipset: {:?}", t);
                slint_markdown_bench::headless::CLIPBOARD.with(|c| *c.borrow_mut() = Some(t));
            }
            "clipfile" => {
                // clipfile <path>: load the headless clipboard from a file
                // (lets paste tests use multi-line text with real newlines)
                let path = parts[1..].join(" ");
                match std::fs::read_to_string(&path) {
                    Ok(t) => {
                        println!("clipfile {path:?}: {} bytes", t.len());
                        slint_markdown_bench::headless::CLIPBOARD.with(|c| *c.borrow_mut() = Some(t));
                    }
                    Err(e) => println!("clipfile {path:?}: ERROR {e}"),
                }
            }
            "source" => {
                let c = controller.borrow();
                println!("--- source (sel {:?}) ---\n{}\n--------------", c.ed.sel, c.ed.source());
            }
            "resize" => {
                let w: u32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(920);
                let h: u32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(660);
                app.window().set_size(slint::WindowSize::Logical(slint::LogicalSize::new(w as f32, h as f32)));
                // real backends dispatch Resized on window resize; emulate it
                app.window().dispatch_event(WindowEvent::Resized { size: slint::LogicalSize::new(w as f32, h as f32) });
                headless::redraw(&shared);
                headless::pump();
                headless::redraw(&shared);
                println!("resized to {w}x{h}, win={:?} controller width={}", app.window().size(), controller.borrow().content_width);
            }
            "dirty" => {
                println!("dirty={} title={:?}", app.get_dirty(), app.get_app_title().to_string());
            }
            "themeconf" => {
                // themeconf <path>: apply a theme.conf-style file and print the
                // resulting theme's caret color + dark flag for verification
                let path = parts.get(1).map(|s| s.to_string()).unwrap_or_else(|| "theme.conf".to_string());
                app_wiring::apply_theme_conf_file(&app, &controller, &path);
                headless::pump();
                let th = app.get_editor_theme();
                let c = th.caret.color();
                println!(
                    "themeconf {path:?}: dark={} caret=#{:02x}{:02x}{:02x} page=#{:02x}{:02x}{:02x} font-size={}",
                    app.get_dark(), c.red(), c.green(), c.blue(),
                    th.page_bg.color().red(), th.page_bg.color().green(), th.page_bg.color().blue(),
                    app.get_editor_font_size(),
                );
            }
            "selrects" => {
                for r in app.get_selection_rects().iter() {
                    println!("selrect x={:.1} y={:.1} w={:.1} h={:.1}", r.x, r.y, r.width, r.height);
                }
            }
            "sel" => {
                let c = controller.borrow();
                println!("sel {}..{} {:?}", c.ed.sel.start(), c.ed.sel.end(), &c.ed.source()[c.ed.sel.start()..c.ed.sel.end()]);
            }
            "spell" => {
                let c = controller.borrow();
                let src = c.ed.source();
                for r in &c.spell_ranges {
                    println!("spell {}..{} {:?}", r.start, r.end, &src[r.start..r.end]);
                }
            }
            "spellfake" => {
                // test hook: inject misspelled ranges (the system checker is
                // unavailable on stripped Windows installs) to exercise the
                // squiggle paint + ctx-menu path
                let mut c = controller.borrow_mut();
                c.spell_ranges = parts[1..]
                    .chunks(2)
                    .filter_map(|p| {
                        let a: usize = p[0].parse().ok()?;
                        let b: usize = p[1].parse().ok()?;
                        Some(a..b)
                    })
                    .collect();
                drop(c);
                let app2 = app.clone_strong();
                controller.borrow_mut().reproject(&app2);
                headless::pump();
                let c = controller.borrow();
                let src = c.ed.source();
                for r in &c.spell_ranges {
                    println!("spell {}..{} {:?}", r.start, r.end, &src[r.start..r.end]);
                }
            }
            "spellignored" => {
                let c = controller.borrow();
                println!("ignored {:?}", c.spell_ignored);
            }
            "spellignoreword" => {
                // test hook: same effect as the ctx-menu "Add to dictionary"
                let mut c = controller.borrow_mut();
                let w = parts[1..].join(" ");
                if !w.is_empty() && !c.spell_ignored.contains(&w) {
                    c.spell_ignored.push(w.clone());
                }
                let src = c.ed.source();
                c.spell_ranges.retain(|r| src.get(r.clone()).map_or(true, |t| t != w));
                drop(c);
                let app2 = app.clone_strong();
                controller.borrow_mut().reproject(&app2);
                headless::pump();
                let c = controller.borrow();
                println!("ignored {:?}", c.spell_ignored);
            }
            "spellsuggest" => {
                let word = parts[1..].join(" ");
                #[cfg(windows)]
                {
                    println!("debug: {}", slint_markdown_bench::spell::debug_info());
                    let r = slint_markdown_bench::spell::check(&format!("this is {word} here"));
                    println!("check({word:?}) -> {:?}", r);
                    for s in slint_markdown_bench::spell::suggest(&word) {
                        println!("suggest {s:?}");
                    }
                }
                #[cfg(not(windows))]
                println!("spellcheck unavailable on this OS");
            }
            "info" => {
                let win = app.window();
                println!(
                    "win size={:?} scale={} logical={:?}",
                    win.size(),
                    win.scale_factor(),
                    win.size().to_logical(win.scale_factor())
                );
                println!("controller width={} viewport-y={} content-height={}", controller.borrow().content_width, app.get_viewport_y() as f32, app.get_content_height() as f32);
            }
            "blocks" => {
                for b in app.get_blocks().iter() {
                    println!(
                        "block {} kind={} y={:.1} h={:.1} x={:.1} w={:.1} active={} runs={} decos={} src={}..{}",
                        b.index, b.kind, b.y as f32, b.height as f32, b.x as f32, b.width as f32, b.active,
                        b.runs.iter().count(), b.decos.iter().count(), b.source_start, b.source_end
                    );
                    for r in b.runs.iter() {
                        let c = r.color.color();
                        println!("    run {:?} at ({:.1},{:.1}) {:.1}x{:.1} bold={} italic={} strike={} rgb=({},{},{}) mono={}", r.text, r.x as f32, r.y as f32, r.width as f32, r.height as f32, r.font_weight, r.font_italic, r.strike, c.red(), c.green(), c.blue(), r.mono);
                    }
                    for im in b.images.iter() {
                        println!("    image at ({:.1},{:.1}) {:.1}x{:.1} src={}x{} selected={}", im.x as f32, im.y as f32, im.width as f32, im.height as f32, im.source.size().width, im.source.size().height, im.selected);
                    }
                }
                println!("caret {:?}", app.get_caret());
            }
            "expect" => {
                let needle = parts[1..].join(" ");
                let src = controller.borrow().ed.source();
                if !src.contains(&needle) {
                    eprintln!("EXPECT FAILED: source does not contain {needle:?}\nsource:\n{src}");
                    std::process::exit(1);
                } else {
                    println!("expect ok: {needle:?}");
                }
            }
            "loaddoc" => {
                let path = parts.get(1).expect("loaddoc <path>");
                let content = std::fs::read_to_string(path).unwrap();
                let mut c = controller.borrow_mut();
                c.ed = slint_markdown_core::Editor::new(&content);
                c.mark_clean();
                c.reproject(&app);
                headless::pump();
                println!("loaded {} bytes from {path}", content.len());
            }
            "setcaret" => {
                let at: usize = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                let mut c = controller.borrow_mut();
                c.ed.sel = slint_markdown_core::doc::Selection::caret(at);
                c.reproject(&app);
                headless::pump();
            }
            "caretat" => {
                // caretat <substr...>: caret at the start of the first occurrence
                let needle = parts[1..].join(" ");
                let mut c = controller.borrow_mut();
                let src = c.ed.source();
                let at = src.find(&needle).unwrap_or(0);
                c.ed.sel = slint_markdown_core::doc::Selection::caret(at);
                c.reproject(&app);
                headless::pump();
                println!("caretat {:?} -> {}", needle, at);
            }
            "sleep" => {
                let ms: u64 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(50);
                std::thread::sleep(std::time::Duration::from_millis(ms));
                headless::pump();
            }
            other => eprintln!("unknown command: {other}"),
        }
    }
    println!("drive done");
}

fn default_script() -> String {
    r#"
# demo session: type, format, list, screenshot at each stage
shot shots/drive000-initial.png
type Hello WYSIWYG world
key ctrl+a
key ctrl+b
shot shots/drive001-bold-all.png
key ctrl+z
key end
key return
type - first item
key return
type second item
shot shots/drive002-list.png
key return
type typed more
key backspace
key backspace
key backspace
key backspace
key backspace
shot shots/drive003-after-backspaces.png
source
expect - first item
expect second item
"#
    .to_string()
}
