//! Rust glue between `slint-markdown-core` (the Editor + LayoutEngine) and the
//! `MarkdownEditor` Slint widget: projects core state into the widget's
//! `blocks`/`caret`/`selection-rects` models and routes input events back into
//! core ops. The widget itself never mutates the document (docs/plan.md §3:
//! "the view never mutates the document directly").

use slint_markdown_core::doc::Selection;
use slint_markdown_core::layout::{
    block_spacing, heading_size, paint_runs_styled, selection_rects, FontSpec, LayoutEngine,
};
use slint_markdown_core::model::*;
use slint_markdown_core::parse::parse;
use slint_markdown_core::Editor;

use slint::private_unstable_api::re_exports::{Coord, EventResult, KeyEvent};

use slint::platform::Key;
use slint::ComponentHandle;
use slint::{Brush, Color, Model, ModelRc, SharedString, VecModel};

use crate::{AppWindow, MdBlockView, MdBtn, MdCaret, MdDeco, MdImage, MdLinkPopup, MdMenuItem, MdRun, MdSelRect};

pub const PAD_LEFT: f32 = 12.0;
pub const PAD_RIGHT: f32 = 12.0;
pub const PAD_TOP: f32 = 8.0;
pub const INDENT_PX: f32 = 26.0;

/// Owned per-block paint data (extracted from the layout cache).
struct BlockPaint {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    kind: String,
    active: bool,
    runs: Vec<MdRun>,
    decos: Vec<MdDeco>,
    btns: Vec<MdBtn>,
    images: Vec<MdImage>,
    source_start: usize,
    source_end: usize,
}

/// Paint palette mirrored from the widget's `MdTheme` (re-read on every
/// reproject, so theme switches repaint immediately).
#[derive(Clone)]
struct Palette {
    text: Brush,
    heading: Brush,
    link: Brush,
    image: Brush,
    code: Brush,
    code_bg: Brush,
    fence_bg: Brush,
    fence_lang: Brush,
    quote_bar: Brush,
    grid: Brush,
    rule: Brush,
    bullet: Brush,
    checkbox: Brush,
    checkbox_check: Brush,
    callout: [Brush; 5],
}

impl Palette {
    fn callout_accent(&self, k: slint_markdown_core::model::CalloutKind) -> Brush {
        use slint_markdown_core::model::CalloutKind::*;
        self.callout[match k {
            Note => 0,
            Tip => 1,
            Important => 2,
            Warning => 3,
            Caution => 4,
        }]
        .clone()
    }
}

impl Palette {
    fn light() -> Self {
        Palette {
            text: col(26, 26, 26),
            heading: col(17, 17, 17),
            link: col(20, 80, 200),
            image: col(130, 80, 223),
            code: col(176, 42, 90),
            code_bg: col(240, 240, 243),
            fence_bg: col(246, 246, 248),
            fence_lang: col(130, 130, 140),
            quote_bar: col(200, 200, 200),
            grid: col(216, 216, 216),
            rule: col(180, 180, 180),
            bullet: col(60, 60, 60),
            checkbox: col(60, 60, 60),
            checkbox_check: col(255, 255, 255),
            callout: [col(9, 105, 218), col(26, 127, 55), col(130, 80, 223), col(154, 103, 0), col(207, 34, 46)],
        }
    }
    fn from_ui(ui: &AppWindow) -> Self {
        let t = ui.get_editor_theme();
        Palette {
            text: t.text,
            heading: t.heading,
            link: t.link,
            image: t.image,
            code: t.code_text,
            code_bg: t.code_bg,
            fence_bg: t.fence_bg,
            fence_lang: t.fence_lang,
            quote_bar: t.quote_bar,
            grid: t.grid,
            rule: t.rule,
            bullet: t.bullet,
            checkbox: t.checkbox,
            checkbox_check: t.checkbox_check,
            callout: [t.callout_note, t.callout_tip, t.callout_important, t.callout_warning, t.callout_caution],
        }
    }
}

pub struct Controller {
    pub ed: Editor,
    pub eng: LayoutEngine,
    pub font: FontSpec,
    pub content_width: f32,
    pal: Palette,
    /// guard against feedback loops when syncing the overlay TextInput
    syncing: bool,
    /// last known overlay text (to diff on `edited`)
    last_overlay_text: String,
    /// set by action("save"); the wiring invokes the callback after dropping
    /// its RefCell borrow (re-entrant invoke would be dropped)
    pending_save: std::cell::Cell<bool>,
    /// set by action("export-html"); same deferred-callback pattern as save
    pending_export: std::cell::Cell<bool>,
    /// set when a dropped .md file should be OPENED as the document (deferred
    /// like save/export: the wiring invokes open-requested after the borrow)
    pending_open: std::cell::RefCell<Option<std::path::PathBuf>>,
    /// set by Ctrl+O: the interactive app shows a native open dialog
    pending_open_dialog: std::cell::Cell<bool>,
    /// set by Ctrl+Shift+S: the interactive app shows a native save-as dialog
    pending_save_as: std::cell::Cell<bool>,
    /// set by action("new") / Ctrl+N: the wiring resets title + save path
    /// after the borrow drops
    pending_new: std::cell::Cell<bool>,
    /// last viewport width reported by the widget (the page column may be
    /// narrower — see `page_mode`)
    view_width: f32,
    /// page width preset: 0 = S (640), 1 = M (768), 2 = L (960), 3 = full width
    pub page_mode: u8,
    /// last pointer press (time, content x, y, click count) for manual
    /// double/triple-click detection
    last_press: Option<(std::time::Instant, f32, f32, u32)>,
    /// whether the pointer is currently over an interactive element (link,
    /// footnote ref, task checkbox, image) — drives the hand cursor
    hover_interactive: bool,
    /// drag-to-move state: Some((source range of the selection, press offset))
    /// while the pointer is down inside a selection; `dragged` records that
    /// the pointer actually moved (so release performs the move instead of
    /// collapsing the caret)
    drag_src: Option<(std::ops::Range<usize>, usize)>,
    dragged: bool,
    /// true when `drag_src` was armed by a fresh image click (the selection
    /// is new, so a no-move release keeps it instead of collapsing the caret)
    drag_fresh: bool,
    /// table column-resize drag: Some((block index, boundary col index,
    /// press x, boundary content-x)) while the pointer is down on a column
    /// border; the new width is applied once on release (one undo step)
    col_resize: Option<(usize, usize, f32, f32)>,
    /// image corner-resize drag: Some((construct start, box w, box h, press x,
    /// press y)) while the pointer is down on an image's bottom-right handle
    /// image-resize drag in progress: (construct range, box w, box h, press x, press y)
    img_resize: Option<(std::ops::Range<usize>, f32, f32, f32, f32)>,
    /// live preview size while an image resize drag is in progress
    img_resize_preview: Option<(usize, u32, u32)>,
    /// right-click context menu open
    ctx_visible: bool,
    /// current hover tooltip text ("" = none)
    hover_tip: String,
    /// link construct the user dismissed the popup for (hidden until the
    /// caret leaves and re-enters a link)
    link_dismissed: Option<std::ops::Range<usize>>,
    /// overlay text mapping for the active block: in display mode the overlay
    /// holds the display text, so offsets map through these tables
    /// (block-content-relative); in raw mode (tables, code blocks) identity
    overlay_is_disp: bool,
    overlay_bstart: usize,
    overlay_src_to_disp: Vec<usize>,
    overlay_disp_to_src: Vec<usize>,
    /// find & replace bar state
    pub find_open: bool,
    pub find_query: String,
    pub find_matches: Vec<std::ops::Range<usize>>,
    pub find_idx: usize,
    /// misspelled source ranges from the system spellchecker (recomputed when
    /// the doc version changes); painted as squiggle decos
    pub spell_ranges: Vec<std::ops::Range<usize>>,
    spell_version: u64,
    /// user-ignored words ("Add to dictionary" in the ctx menu); persisted to
    /// bench.conf across launches by app_wiring
    pub spell_ignored: Vec<String>,
    /// pending ctx-menu spell replacements: (source range, replacement text)
    spell_menu: Vec<(std::ops::Range<usize>, String)>,
    /// Ctrl+G mode: the find bar is a "go to line" input (query = line number)
    pub find_goto: bool,
    /// find options: match case / whole word
    pub find_match_case: bool,
    pub find_whole_word: bool,
    /// source text as of the last save/open — used to derive the dirty flag
    clean_src: String,
}

impl Controller {
    pub fn take_save_requested(&self) -> bool {
        self.pending_save.replace(false)
    }
    pub fn take_export_requested(&self) -> bool {
        self.pending_export.replace(false)
    }
    pub fn take_open_requested(&self) -> Option<std::path::PathBuf> {
        self.pending_open.borrow_mut().take()
    }
    pub fn take_open_dialog_requested(&self) -> bool {
        self.pending_open_dialog.replace(false)
    }
    pub fn take_save_as_requested(&self) -> bool {
        self.pending_save_as.replace(false)
    }
    pub fn take_new_requested(&self) -> bool {
        self.pending_new.replace(false)
    }
    /// Page width preset text-column widths in px (index 3 = full viewport).
    pub const PAGE_WIDTHS: [f32; 4] = [640.0, 768.0, 960.0, f32::MAX];
    /// The content width for the current page mode and viewport width:
    /// full mode uses the whole viewport; preset modes cap the text column
    /// (plus side padding) and center it via `page_x()`.
    fn effective_width(&self, view: f32) -> f32 {
        if self.page_mode == 3 {
            view
        } else {
            (Self::PAGE_WIDTHS[self.page_mode as usize] + PAD_LEFT + PAD_RIGHT).min(view)
        }
    }
    /// Left origin of the centered page column (0 in full-width mode).
    pub fn page_x(&self) -> f32 {
        if self.page_mode == 3 {
            0.0
        } else {
            ((self.view_width - self.content_width) / 2.0).max(0.0)
        }
    }
    pub fn set_page_mode(&mut self, mode: u8) {
        self.page_mode = mode.min(3);
        let w = self.effective_width(self.view_width);
        if (self.content_width - w).abs() > 1.0 {
            self.content_width = w;
            self.eng.invalidate();
        }
    }
}

fn col(r: u8, g: u8, b: u8) -> Brush {
    Brush::from(Color::from_rgb_u8(r, g, b))
}

/// Platform clipboard access via the window's adapter (public API surface:
/// `Window::window_adapter` + `WindowInner::from_pub` + `SlintContext::platform`).
// Clipboard access goes through the widget's host-provided callbacks
// (clipboard-write / clipboard-read), so this file — the widget-side logic —
// uses NO private Slint API. The bench app implements the callbacks with the
// platform clipboard in src/app_wiring.rs; a PR into upstream Slint would
// back them with a new public clipboard API instead.
fn clipboard_set(ui: &AppWindow, text: &str) {
    ui.invoke_editor_clipboard_write(slint::SharedString::from(text));
}

fn clipboard_get(ui: &AppWindow) -> Option<String> {
    let t = ui.invoke_editor_clipboard_read();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// Encode a dragged `slint::Image` as a PNG data: URI (offline-safe embedding).
fn image_to_data_uri(img: &slint::Image) -> Option<String> {
    let rgb = img.to_rgb8()?;
    let (w, h) = (rgb.width(), rgb.height());
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(rgb.as_bytes()).ok()?;
    }
    Some(format!("data:image/png;base64,{}", slint_markdown_core::image::base64_encode(&out)))
}

/// Open a URL in the system browser (Ctrl+Click on a link). Windows: go
/// through `cmd /C start` with the URL quoted as the second argument.
fn open_url(url: &str) {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return;
    }
    if std::env::var_os("SLINT_MD_NO_BROWSER").is_some() {
        println!("[open-url] {url}");
        return;
    }
    let url = url.to_string();
    std::thread::spawn(move || {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &url])
            .spawn();
    });
}

fn len(v: f32) -> Coord {
    v as Coord
}

/// Gutter reserved for the list bullet/number/checkbox left of list text.
pub const LIST_GUTTER: f32 = 16.0;

/// X origin of a block's content given its containers/kind.
fn block_x_for(b: &Block) -> f32 {
    let gutter = if matches!(b.kind, BlockKind::ListItem { .. }) { LIST_GUTTER } else { 0.0 };
    PAD_LEFT + b.containers.len() as f32 * INDENT_PX + gutter
}

/// Layout width for a block given the content width (pads + indent removed).
fn block_layout_w(content_width: f32, b: &Block) -> f32 {
    (content_width - block_x_for(b) - PAD_RIGHT).max(40.0)
}

impl Controller {
    pub fn new(src: &str, width: f32) -> Self {
        Self::with_engine(src, width, LayoutEngine::new())
    }

    /// Build with an explicit layout engine — the bench passes one whose
    /// font context is Slint's own font collection, so our caret/hit
    /// metrics match the glyphs Slint actually paints.
    pub fn with_engine(src: &str, width: f32, eng: LayoutEngine) -> Self {
        Self {
            ed: Editor::new(src),
            eng,
            font: FontSpec::sans(14.0),
            content_width: width,
            syncing: false,
            last_overlay_text: String::new(),
            pending_save: std::cell::Cell::new(false),
            pending_export: std::cell::Cell::new(false),
            pending_open: std::cell::RefCell::new(None),
            pending_open_dialog: std::cell::Cell::new(false),
            pending_save_as: std::cell::Cell::new(false),
            pending_new: std::cell::Cell::new(false),
            view_width: width,
            page_mode: 3,
            last_press: None,
            hover_interactive: false,
            drag_src: None,
            dragged: false,
            drag_fresh: false,
            col_resize: None,
            img_resize: None,
            img_resize_preview: None,
            ctx_visible: false,
            hover_tip: String::new(),
            pal: Palette::light(),
            link_dismissed: None,
            overlay_is_disp: false,
            overlay_bstart: 0,
            overlay_src_to_disp: Vec::new(),
            overlay_disp_to_src: Vec::new(),
            find_open: false,
            find_query: String::new(),
            find_matches: Vec::new(),
            find_idx: 0,
            spell_ranges: Vec::new(),
            spell_version: u64::MAX,
            spell_ignored: Vec::new(),
            spell_menu: Vec::new(),
            find_goto: false,
            find_match_case: false,
            find_whole_word: false,
            clean_src: src.to_string(),
        }
    }

    /// Mark the current source as saved/opened (clears the dirty flag).
    pub fn mark_clean(&mut self) {
        self.clean_src = self.ed.source();
    }

    /// True when the source differs from the last saved/opened state.
    pub fn is_dirty(&self) -> bool {
        self.ed.source() != self.clean_src
    }

    pub fn set_width(&mut self, w: f32) {
        self.view_width = w;
        let w = self.effective_width(w);
        if (self.content_width - w).abs() > 1.0 {
            self.content_width = w;
            self.eng.invalidate(); // width is in the cache key; drop stale entries
        }
    }

    // ------------------------------------------------------------------
    // Projection: core -> widget properties
    // ------------------------------------------------------------------

    pub fn reproject(&mut self, ui: &AppWindow) {
        let pal = Palette::from_ui(ui);
        self.pal = pal.clone();
        let src = self.ed.source();
        // defensive: a host-set selection offset could land mid-char (CJK) —
        // clamp to char boundaries so no slice below can panic
        let fix = |mut o: usize| {
            o = o.min(src.len());
            while o > 0 && !src.is_char_boundary(o) {
                o -= 1;
            }
            o
        };
        self.ed.sel.anchor = fix(self.ed.sel.anchor);
        self.ed.sel.head = fix(self.ed.sel.head);
        let parsed = self.ed.ctx.parsed.clone();
        let caret = self.ed.sel.head;
        let sel = self.ed.sel;
        let font = self.font.clone();
        let width = self.content_width;
        let active_bi = parsed.block_index_for_offset(caret);

        // system spellcheck: recompute misspelled ranges only when the
        // document changed since the last paint (one COM call, capped size)
        if self.ed.doc.version != self.spell_version {
            self.spell_version = self.ed.doc.version;
            #[cfg(windows)]
            {
                let mut skip: Vec<std::ops::Range<usize>> = Vec::new();
                for b in &parsed.blocks {
                    skip.extend(slint_markdown_core::model::all_conceal_ranges(b, &src));
                    for m in &b.markers {
                        use slint_markdown_core::model::MarkerKind;
                        match m.kind {
                            // code spans/blocks and images are not prose; for
                            // other markers only the delimiter bytes are
                            // concealed — the visible text (e.g. link text)
                            // is still checked
                            MarkerKind::Code | MarkerKind::Html | MarkerKind::Image => {
                                skip.push(m.construct.clone())
                            }
                            _ => skip.push(m.range.clone()),
                        }
                    }
                }
                let mut ranges = crate::spell::spellcheck_source(&src, &skip);
                if !self.spell_ignored.is_empty() {
                    ranges.retain(|r| {
                        !self
                            .spell_ignored
                            .iter()
                            .any(|w| src.get(r.clone()).map_or(false, |t| t == w.as_str()))
                    });
                }
                self.spell_ranges = ranges;
            }
        }

        // Viewport culling: on large documents only paint blocks near the
        // visible window (layouts stay memoized in the engine, so heights of
        // offscreen blocks are cheap); small documents paint everything.
        let cull = parsed.blocks.len() > 400;
        let vp_y0 = ui.get_viewport_y() as f32;
        let vp_h0 = self.viewport_height(ui);
        let vis_lo = vp_y0 - vp_h0;
        let vis_hi = vp_y0 + vp_h0 * 2.0;

        // Per-block layout width depends on indent, so lay out per block.
        let mut paints: Vec<BlockPaint> = Vec::with_capacity(parsed.blocks.len());
        let mut cur_callout: Option<slint_markdown_core::model::CalloutKind> = None;
        let mut table_metrics: Vec<Option<TableMetrics>> = Vec::with_capacity(parsed.blocks.len());
        let mut y = PAD_TOP;
        let page_x = self.page_x();
        ui.set_editor_page_mode(self.page_mode as i32);
        ui.set_editor_page_x(len(page_x));
        ui.set_editor_page_width(len(self.content_width));
        for (i, block) in parsed.blocks.iter().enumerate() {
            // a callout continues while following blocks stay inside a quote
            if !block.containers.iter().any(|c| matches!(c, slint_markdown_core::model::Container::Quote)) {
                cur_callout = None;
            }
            if let Some((ck, _)) = slint_markdown_core::model::detect_callout(&src, block) {
                cur_callout = Some(ck);
            }
            let block_x = page_x + block_x_for(block);
            let layout_w = block_layout_w(width, block);
            let (top, bottom) = block_spacing(block, &font);
            let block_y = y + top;
            // tables: measure the grid + pre-layout each cell (inline-styled,
            // markers concealed) so the grid paint, caret and hit-test all agree
            // cheap memoized height first (cache hit for unchanged blocks)
            let h0 = self.eng.with_block(&src, &parsed, i, layout_w, &font, Some(caret), |bl| bl.height);
            let in_sel = sel.end() > block.range.start && sel.start() < block.range.end;
            let visible = !cull || i == active_bi || in_sel || (block_y + h0 > vis_lo && block_y < vis_hi);
            let tmet = if matches!(block.kind, BlockKind::Table { .. }) && visible {
                slint_markdown_core::table::parse_table(&src, block)
                    .map(|g| measure_table(&mut self.eng, &src, block, &g, &font, layout_w))
            } else {
                None
            };
            table_metrics.push(tmet);
            let paint = if visible {
                // callout band extends over the following blocks while they
                // remain inside the same quote container
                let band_h = if tag_here(&src, block) {
                    let mut h = h0;
                    let (mut btop, mut bbot) = block_spacing(block, &font);
                    h += btop + bbot;
                    let mut j = i + 1;
                    while j < parsed.blocks.len()
                        && parsed.blocks[j].containers.iter().any(|c| matches!(c, slint_markdown_core::model::Container::Quote))
                    {
                        let jw = block_layout_w(width, &parsed.blocks[j]);
                        let jh = self.eng.with_block(&src, &parsed, j, jw, &font, Some(caret), |bl| bl.height);
                        let (jt, jb) = block_spacing(&parsed.blocks[j], &font);
                        h += jh + jt + jb;
                        let _ = (&mut btop, &mut bbot);
                        j += 1;
                    }
                    Some(h)
                } else {
                    None
                };
                let spell_ranges = &self.spell_ranges;
                self.eng.with_block(&src, &parsed, i, layout_w, &font, Some(caret), |bl| {
                    // giant blocks (taller than ~10 viewports): paint only
                    // the visible line window, not the whole block
                    let win = if h0 > vp_h0 * 10.0 { Some((vis_lo - block_y, vis_hi - block_y)) } else { None };
                    let mut paint = paint_block(&src, block, bl, block_x, block_y, layout_w, active_bi == i, &font, &pal, &sel, table_metrics[i].as_ref(), self.img_resize_preview, band_h, cur_callout, win);
                    // wavy underlines for misspellings intersecting this block
                    for r in spell_ranges.iter() {
                        let a = r.start.max(block.range.start);
                        let b = r.end.min(block.range.end);
                        if a >= b {
                            continue;
                        }
                        for (rx, ry, rw, rh) in selection_rects(bl, block, a, b) {
                            let w = rw.max(2.0);
                            // zigzag path in local coords, 2px teeth
                            let mut cmds = String::with_capacity((w as usize / 2 + 2) * 12);
                            cmds.push_str("M 0.0 2.0");
                            let mut x = 2.0f32;
                            let mut up = true;
                            while x < w {
                                cmds.push_str(&format!(" L {:.1} {:.1}", x, if up { 0.0 } else { 2.0 }));
                                up = !up;
                                x += 2.0;
                            }
                            cmds.push_str(&format!(" L {:.1} 2.0", w));
                            paint.decos.push(MdDeco {
                                kind: SharedString::from("squiggle"),
                                x: len(block_x + rx),
                                y: len(block_y + ry + rh - 2.0),
                                width: len(w),
                                height: len(3.0),
                                text: SharedString::from(cmds),
                                color: slint::Brush::from(slint::Color::from_rgb_u8(220, 40, 40)),
                                bg: Brush::default(),
                                font_size: len(font.size),
                                font_weight: 400,
                                mono: false,
                            });
                        }
                    }
                    paint
                })
            } else {
                // offscreen: geometry only, no runs/decos/images
                BlockPaint {
                    x: block_x,
                    y: block_y,
                    w: layout_w,
                    h: h0,
                    kind: format!("{:?}", block.kind).split('(').next().unwrap_or("").to_string(),
                    active: false,
                    runs: Vec::new(),
                    decos: Vec::new(),
                    btns: Vec::new(),
                    images: Vec::new(),
                    source_start: block.range.start,
                    source_end: block.range.end,
                }
            };
            let mut paint = paint;
            paint.h = h0;
            // a rule above the footnotes section (first FootnoteDef block
            // that doesn't directly follow another one)
            if matches!(block.kind, BlockKind::FootnoteDef { .. })
                && (i == 0 || !matches!(parsed.blocks[i - 1].kind, BlockKind::FootnoteDef { .. }))
            {
                paint.decos.push(MdDeco {
                    kind: SharedString::from("line"),
                    x: len(block_x),
                    y: len(block_y - 8.0),
                    width: len(layout_w),
                    height: len(1.0),
                    text: SharedString::new(),
                    color: pal.rule.clone(),
                    bg: Brush::default(),
                    font_size: len(font.size),
                    font_weight: 400,
                    mono: false,
                });
            }
            paints.push(paint);
            y = block_y + h0 + bottom;
        }
        let content_height = y + PAD_TOP;

        // caret + selection (layouts are cached in the engine)
        let sel = self.ed.sel;
        let mut sel_rects: Vec<MdSelRect> = Vec::new();
        let caret_out;
        {
            let ab = active_bi;
            let block = &parsed.blocks[ab];
            let layout_w = block_layout_w(width, block);
            let bl_caret = self.eng.with_block(&src, &parsed, ab, layout_w, &font, Some(caret), |bl| {
                let p = &paints[ab];
                // tables are painted as a grid: place the caret in grid coordinates
                if let BlockKind::Table { .. } = &block.kind {
                    if let Some(grid) = slint_markdown_core::table::parse_table(&src, block) {
                        let pad = font.size * 0.55 * 2.0;
                        if let Some(tm) = table_metrics.get(ab).and_then(|t| t.as_ref()) {
                            if let Some((tx, ty, th)) = table_x_at(block, bl, &grid, &tm.col_w, &tm.col_x, pad, Some(&tm.cells), caret, block.range.start) {
                                return (p.x + tx, p.y + ty, 1.5, th);
                            }
                        }
                    }
                }
                let (cx, cy, cw, ch) = bl.caret_rect(caret, block.range.start);
                (p.x + cx, p.y + cy, cw.max(1.5), ch)
            });
            caret_out = MdCaret {
                x: len(bl_caret.0),
                y: len(bl_caret.1),
                width: len(bl_caret.2),
                height: len(bl_caret.3),
                visible: true,
            };
            // selection rects: recompute with correct per-block widths
            for (i, b) in parsed.blocks.iter().enumerate() {
                if sel.end() > b.range.start && sel.start() < b.range.end {
                    let layout_w = block_layout_w(width, b);
                    // tables: selection rects in grid coordinates
                    if let BlockKind::Table { .. } = &b.kind {
                        if let Some(grid) = slint_markdown_core::table::parse_table(&src, b) {
                            if let Some(tm) = table_metrics.get(i).and_then(|t| t.as_ref()) {
                            let col_w = &tm.col_w;
                            let col_x = &tm.col_x;
                            let total_w = tm.total_w;
                            let pad = font.size * 0.55 * 2.0;
                            self.eng.with_block(&src, &parsed, i, layout_w, &font, Some(caret), |bl| {
                                let mut ri = 0usize;
                                for l in &b.lines {
                                    if l.start == grid.delimiter.start {
                                        continue;
                                    }
                                    let row_idx = ri;
                                    ri += 1;
                                    let ly = table_row_y_of(bl, b, row_idx);
                                    let lh = table_row_h_of(bl, row_idx);
                                    let covers = sel.start() <= l.start && sel.end() >= l.end;
                                    if covers || (sel.end() > l.start && sel.start() < l.end) {
                                        let x0 = if sel.start() <= l.start {
                                            0.0
                                        } else {
                                            table_x_at(b, bl, &grid, col_w, col_x, pad, Some(&tm.cells), sel.start(), b.range.start)
                                                .map(|t| t.0)
                                                .unwrap_or(0.0)
                                        };
                                        let x1 = if sel.end() >= l.end {
                                            total_w
                                        } else {
                                            table_x_at(b, bl, &grid, col_w, col_x, pad, Some(&tm.cells), sel.end(), b.range.start)
                                                .map(|t| t.0)
                                                .unwrap_or(total_w)
                                        };
                                        sel_rects.push(MdSelRect {
                                            x: len(paints[i].x + x0),
                                            y: len(paints[i].y + ly),
                                            width: len((x1 - x0).max(2.0)),
                                            height: len(lh),
                                        });
                                    }
                                    ri += 1;
                                }
                                let _ = ri;
                            });
                            continue;
                            }
                        }
                    }
                    self.eng.with_block(&src, &parsed, i, layout_w, &font, Some(caret), |bl| {
                        for (x, yy, w, h) in selection_rects(bl, b, sel.anchor, sel.head) {
                            sel_rects.push(MdSelRect {
                                x: len(paints[i].x + x),
                                y: len(paints[i].y + yy),
                                width: len(w),
                                height: len(h),
                            });
                        }
                    });
                }
            }
        }

        // find & replace: recompute matches and their highlight rects
        let mut match_rects: Vec<MdSelRect> = Vec::new();
        if self.find_open && !self.find_query.is_empty() && !self.find_goto {
            self.find_matches = self.ed.find_ranges_opts(&self.find_query, self.find_match_case, self.find_whole_word);
            if !self.find_matches.is_empty() && self.find_idx >= self.find_matches.len() {
                self.find_idx = self.find_matches.len() - 1;
            }
            for m in self.find_matches.iter() {
                let bi = parsed.block_index_for_offset(m.start);
                let b = &parsed.blocks[bi];
                let layout_w = block_layout_w(width, b);
                self.eng.with_block(&src, &parsed, bi, layout_w, &font, Some(caret), |bl| {
                    for (x, yy, w, h) in selection_rects(bl, b, m.start, m.end) {
                        match_rects.push(MdSelRect {
                            x: len(paints[bi].x + x),
                            y: len(paints[bi].y + yy),
                            width: len(w),
                            height: len(h),
                        });
                    }
                });
            }
        }

        // build the model (culled to the visible window on large documents;
        // `index` stays the PARSED block index so hit-testing and the drive
        // harness agree)
        let views: Vec<MdBlockView> = paints
            .iter()
            .enumerate()
            .filter(|(i, p)| !cull || *i == active_bi || (p.y + p.h > vis_lo && p.y < vis_hi))
            .map(|(i, p)| MdBlockView {
                index: i as i32,
                x: len(p.x),
                y: len(p.y),
                width: len(p.w),
                height: len(p.h),
                kind: SharedString::from(p.kind.as_str()),
                active: p.active,
                runs: ModelRc::new(VecModel::from(p.runs.clone())),
                decos: ModelRc::new(VecModel::from(p.decos.clone())),
                btns: ModelRc::new(VecModel::from(p.btns.clone())),
                images: ModelRc::new(VecModel::from(p.images.clone())),
                source_start: p.source_start as i32,
                source_end: p.source_end as i32,
            })
            .collect();
        let views = views;

        // active block overlay. For text blocks the overlay holds the
        // DISPLAY text (concealed markers removed) so that clipboard copy
        // yields plain text and the overlay's own caret/IME geometry matches
        // the painted runs; tables and code blocks keep the raw text (their
        // line structure is significant and editing is offset-based).
        let ab = active_bi.min(parsed.blocks.len() - 1);
        let block = &parsed.blocks[ab];
        let overlay_is_disp = !matches!(
            block.kind,
            BlockKind::Table { .. } | BlockKind::CodeBlock { .. }
        );
        let bstart = block.range.start;
        let layout_w0 = block_layout_w(width, block);
        let mut atext = src[block.range.clone()].to_string();
        if atext.ends_with('\n') {
            atext.pop();
        }
        if overlay_is_disp {
            let (disp, s2d, d2s) = self.eng.with_block(&src, &parsed, ab, layout_w0, &font, Some(caret), |bl| {
                // disp_to_src is block-relative in the shared layout cache —
                // rebase to global with this block's start
                (bl.display_text.clone(), bl.src_to_disp.clone(), bl.disp_to_src.iter().map(|d| bstart + d).collect::<Vec<_>>())
            });
            atext = disp;
            self.overlay_src_to_disp = s2d;
            self.overlay_disp_to_src = d2s;
        } else {
            let n = atext.len() + 1;
            self.overlay_src_to_disp = (0..n).collect();
            self.overlay_disp_to_src = (0..n).map(|i| bstart + i).collect();
        }
        self.overlay_is_disp = overlay_is_disp;
        self.overlay_bstart = bstart;
        let p = &paints[ab];

        // the overlay must lay out with the active block's own font so its
        // reported caret point matches the painted runs
        let (af_size, af_family, af_weight): (f32, &str, i32) = match &block.kind {
            BlockKind::Heading { level } => (
                heading_size(*level, font.size),
                font.family.as_str(),
                if *level <= 2 { 700 } else { 400 },
            ),
            BlockKind::CodeBlock { .. } => (font.size * 0.92, "monospace", 400),
            _ => (font.size, font.family.as_str(), 400),
        };

        self.syncing = true;
        ui.set_editor_font_size(len(self.font.size));
        ui.set_blocks(ModelRc::new(VecModel::from(views)));
        ui.set_caret(caret_out.clone());
        ui.set_selection_rects(ModelRc::new(VecModel::from(sel_rects)));
        ui.set_content_height(len(content_height));
        ui.set_active_block(ab as i32);
        ui.set_active_x(len(p.x));
        ui.set_active_y(len(p.y));
        ui.set_active_width(len(p.w));
        ui.set_active_height(len(p.h.max(18.0)));
        ui.set_active_text(SharedString::from(atext.as_str()));
        ui.set_editor_active_font_size(len(af_size));
        ui.set_editor_active_font_family(SharedString::from(af_family));
        ui.set_editor_active_font_weight(af_weight);
        // link/image editor popup: shown when the caret sits inside a
        // link or image construct
        let link = self.ed.link_at_caret();
        let popup = match &link {
            Some((kind, construct, text, url)) if self.link_dismissed.as_ref() != Some(construct) => {
                let layout_w = block_layout_w(width, block);
                let rect = self.eng.with_block(&src, &parsed, ab, layout_w, &font, Some(caret), |bl| {
                    bl.caret_rect(construct.start, block.range.start)
                });
                let is_image = *kind == slint_markdown_core::model::MarkerKind::Image;
                MdLinkPopup {
                    visible: true,
                    x: len(p.x + rect.0),
                    y: len(p.y + rect.1 + rect.3 + 4.0),
                    width: len(280.0),
                    url: SharedString::from(url.as_str()),
                    alt: SharedString::from(&src[text.clone()]),
                    is_image,
                }
            }
            _ => MdLinkPopup { visible: false, x: len(0.0), y: len(0.0), width: len(280.0), url: SharedString::new(), alt: SharedString::new(), is_image: false },
        };
        ui.set_editor_link_popup(popup);
        let bstart = block.range.start;
        // overlay offsets: display-text offsets for text blocks, raw content
        // offsets for tables/code blocks
        let to_overlay = |off: usize| -> i32 {
            if self.overlay_is_disp {
                let rel = off.saturating_sub(bstart).min(self.overlay_src_to_disp.len().saturating_sub(1));
                self.overlay_src_to_disp.get(rel).copied().unwrap_or(0) as i32
            } else {
                off.saturating_sub(bstart) as i32
            }
        };
        ui.invoke_editor_set_overlay_selection(to_overlay(sel.anchor), to_overlay(sel.head));
        ui.set_document(SharedString::from(src.as_str()));
        ui.set_cursor_position(sel.head as i32);
        ui.set_anchor_position(sel.anchor as i32);
        // status: Ln/Col
        let line = src[..caret.min(src.len())].matches('\n').count() + 1;
        let col = {
            let ls = src[..caret.min(src.len())].rfind('\n').map(|i| i + 1).unwrap_or(0);
            caret - ls + 1
        };
        let kind_name = match &block.kind {
            BlockKind::Heading { level } => format!("H{level}"),
            BlockKind::ListItem { .. } => "list".into(),
            BlockKind::CodeBlock { .. } => "code".into(),
            BlockKind::Table { .. } => "table".into(),
            BlockKind::Rule { .. } => "rule".into(),
            BlockKind::Html => "html".into(),
            BlockKind::Blank => "blank".into(),
            BlockKind::Paragraph => "paragraph".into(),
            BlockKind::FootnoteDef { .. } => "footnote".into(),
        };
        let words = src.split_whitespace().count();
        let sel_len = sel.end().saturating_sub(sel.start());
        let sel_txt = if sel_len > 0 {
            format!(" · {sel_len} selected")
        } else {
            String::new()
        };
        ui.set_status(SharedString::from(format!("Ln {line}, Col {col} · {kind_name}{sel_txt} · {words} words")));
        ui.set_dirty(src != self.clean_src);
        ui.set_editor_doc_empty(src.trim().is_empty());
        // find bar state
        ui.set_editor_find_visible(self.find_open);
        ui.set_editor_find_query(SharedString::from(self.find_query.as_str()));
        ui.set_editor_find_case(self.find_match_case);
        ui.set_editor_find_word(self.find_whole_word);
        let count = if !self.find_open || self.find_query.is_empty() {
            String::new()
        } else if self.find_goto {
            let total = src.matches('\n').count() + 1;
            // clamp the displayed request to the real line count (the caret
            // itself clamps on Enter)
            let shown = self
                .find_query
                .trim()
                .parse::<usize>()
                .map(|n| n.min(total))
                .unwrap_or(0);
            format!("Ln {shown}/{total}")
        } else if self.find_matches.is_empty() {
            "0/0".to_string()
        } else {
            format!("{}/{}", self.find_idx + 1, self.find_matches.len())
        };
        ui.set_editor_find_count(SharedString::from(count.as_str()));
        ui.set_editor_match_rects(ModelRc::new(VecModel::from(match_rects)));
        self.last_overlay_text = atext;
        self.syncing = false;

        // ensure caret visible
        self.ensure_caret_visible(ui, caret_out.y as f32, caret_out.height as f32);
    }

    fn ensure_caret_visible(&self, ui: &AppWindow, caret_y: f32, caret_h: f32) {
        let vp_y = ui.get_viewport_y() as f32;
        let flick_h = self.viewport_height(ui);
        let max_scroll = (ui.get_content_height() as f32 - flick_h).max(0.0);
        let mut new_vp = vp_y;
        if caret_y < vp_y {
            new_vp = caret_y - 8.0;
        } else if caret_y + caret_h > vp_y + flick_h {
            new_vp = caret_y + caret_h - flick_h + 8.0;
        }
        if (new_vp - vp_y).abs() > 0.5 {
            ui.set_viewport_y(len(new_vp.clamp(0.0, max_scroll)));
        }
    }

    // ------------------------------------------------------------------
    // Input routing: widget events -> core ops
    // ------------------------------------------------------------------

    pub fn handle_key(&mut self, ev: &KeyEvent, ui: &AppWindow) -> EventResult {
        // In Slint 1.19 a KeyEvent carries the key as `text` (special keys are
        // private-use-area chars); compare via Key -> char.
        let key_char: Option<char> = ev.text.chars().next();
        let is = |k: Key| key_char == Some(char::from(k));
        // On real backends (winit) the logical key text is shifted ("X", "*",
        // "&", "(" …), while char::from(Key::X) is the unshifted char — so
        // compare letters case-insensitively and accept the shifted symbols
        // for the digit shortcuts.
        let is_ci = |k: Key| {
            key_char.map(|c| c.to_ascii_lowercase()) == Some(char::from(k).to_ascii_lowercase())
        };
        let ctrl = ev.modifiers.control;
        let shift = ev.modifiers.shift;
        let alt = ev.modifiers.alt;
        let is_shift_digit = |k: Key, shifted: char| {
            let want = char::from(k);
            key_char == Some(want) || (shift && key_char == Some(shifted))
        };
        let text = ev.text.to_string();
        // table context: Alt+arrows add/remove rows/cols while the caret is in a table
        let in_table = slint_markdown_core::ops::in_table(&self.ed.ctx, self.ed.sel.head).is_some();

        // Ctrl/Cmd shortcuts
        if ctrl && !alt {
            if is_ci(Key::F) || (shift && is_ci(Key::H)) {
                self.find_open_bar(ui);
                return EventResult::Accept;
            }
            if is_ci(Key::G) {
                self.find_open_goto(ui);
                return EventResult::Accept;
            }
            // zoom: Ctrl+= / Ctrl++ in, Ctrl+- out, Ctrl+Shift+0 reset
            if text == "=" || text == "+" {
                self.zoom(1.15, ui);
                return EventResult::Accept;
            }
            if text == "-" || text == "_" {
                self.zoom(1.0 / 1.15, ui);
                return EventResult::Accept;
            }
            if shift && is(Key::Digit0) {
                self.zoom_reset(ui);
                return EventResult::Accept;
            }
            // line editing (before the named actions: Ctrl+Shift+K is delete
            // line, not link)
            if shift && is(Key::UpArrow) {
                self.ed.move_line(true);
                self.reproject(ui);
                ui.invoke_editor_focus();
                return EventResult::Accept;
            }
            if shift && is(Key::DownArrow) {
                self.ed.move_line(false);
                self.reproject(ui);
                ui.invoke_editor_focus();
                return EventResult::Accept;
            }
            if shift && is_ci(Key::D) {
                self.ed.duplicate_line();
                self.reproject(ui);
                ui.invoke_editor_focus();
                return EventResult::Accept;
            }
            if shift && is_ci(Key::K) {
                self.ed.delete_line();
                self.reproject(ui);
                ui.invoke_editor_focus();
                return EventResult::Accept;
            }
            if is_ci(Key::O) {
                // Ctrl+O: native open dialog (registered by the interactive
                // app; headless harnesses just print)
                self.pending_open_dialog.set(true);
                self.reproject(ui);
                return EventResult::Accept;
            }
            if shift && is_ci(Key::S) {
                self.pending_save_as.set(true);
                self.reproject(ui);
                return EventResult::Accept;
            }
            let name = if is_ci(Key::B) {
                Some("bold")
            } else if shift && is_ci(Key::I) {
                Some("image")
            } else if is_ci(Key::I) {
                Some("italic")
            } else if is_ci(Key::Z) {
                if shift { Some("redo") } else { Some("undo") }
            } else if is_ci(Key::Y) {
                Some("redo")
            } else if is_ci(Key::A) {
                Some("select-all")
            } else if !shift && is_ci(Key::K) {
                Some("link")
            } else if !shift && is_ci(Key::S) {
                Some("save")
            } else if is_ci(Key::N) {
                Some("new")
            } else if is(Key::Digit0) || (shift && key_char == Some(')')) {
                Some("para")
            } else if is(Key::Digit1) || (shift && key_char == Some('!')) {
                Some("h1")
            } else if is(Key::Digit2) || (shift && key_char == Some('@')) {
                Some("h2")
            } else if is(Key::Digit3) || (shift && key_char == Some('#')) {
                Some("h3")
            } else if is(Key::Digit4) || (shift && key_char == Some('$')) {
                Some("h4")
            } else if is(Key::Digit5) || (shift && key_char == Some('%')) {
                Some("h5")
            } else if is(Key::Digit6) || (shift && key_char == Some('^')) {
                Some("h6")
            } else if shift && is_ci(Key::X) {
                Some("strike")
            } else if shift && is_shift_digit(Key::Digit7, '&') {
                Some("ordered")
            } else if shift && is_shift_digit(Key::Digit8, '*') {
                Some("bullet")
            } else if shift && is_shift_digit(Key::Digit9, '(') {
                Some("task")
            } else if shift && is_ci(Key::Q) {
                Some("quote")
            } else if text == "`" {
                Some("code")
            } else if is(Key::Home) {
                self.ed.move_doc_start(shift);
                self.reproject(ui);
                return EventResult::Accept;
            } else if is(Key::End) {
                self.ed.move_doc_end(shift);
                self.reproject(ui);
                return EventResult::Accept;
            } else {
                None
            };
            if let Some(name) = name {
                self.action(name, ui);
                return EventResult::Accept;
            }
            // clipboard: copy/cut place the raw MARKDOWN SOURCE of the
            // selection on the clipboard (not the concealed display text), so
            // pasting into another Markdown editor keeps the formatting;
            // paste inserts the clipboard text as source, so pasted Markdown
            // renders immediately
            if is_ci(Key::C) {
                let sel = self.ed.sel;
                if sel.start() != sel.end() {
                    let s = self.ed.source();
                    clipboard_set(ui, &s[sel.start()..sel.end()]);
                }
                return EventResult::Accept;
            }
            if is_ci(Key::X) {
                let sel = self.ed.sel;
                if sel.start() != sel.end() {
                    let s = self.ed.source();
                    clipboard_set(ui, &s[sel.start()..sel.end()]);
                    self.ed
                        .apply(Some(slint_markdown_core::undo::keys::DELETE_BACKWARD), |d, s2, _ctx| {
                            slint_markdown_core::ops::delete_selection(d, s2, _ctx);
                        });
                    self.reproject(ui);
                }
                return EventResult::Accept;
            }
            if is_ci(Key::V) {
                // an image on the clipboard pastes as an embedded PNG data URI
                // (Ctrl+Shift+V plain-text paste keeps the text path)
                if !shift {
                    let img_uri = ui.invoke_editor_clipboard_read_image();
                    if !img_uri.is_empty() {
                        self.ed.insert_image("image", &img_uri.to_string());
                        self.reproject(ui);
                        ui.invoke_editor_focus();
                        return EventResult::Accept;
                    }
                }
                if let Some(t) = clipboard_get(ui) {
                    if !t.is_empty() {
                        // Ctrl+Shift+V: paste as plain text — escape Markdown
                        // metacharacters so the text renders literally
                        // (inside a code block the text is already literal)
                        let text = if shift {
                            let bi = self
                                .ed
                                .ctx
                                .parsed
                                .block_index_for_offset(self.ed.sel.head);
                            let in_code = matches!(
                                self.ed.ctx.parsed.blocks[bi].kind,
                                BlockKind::CodeBlock { .. }
                            );
                            if in_code {
                                t
                            } else {
                                slint_markdown_core::ops::plain_text_to_source(&t)
                            }
                        } else {
                            t
                        };
                        // web-editor parity: pasting a URL over a selection
                        // turns the selection into a link (unless already in
                        // a link/code construct)
                        if !shift && self.paste_url_over_selection(&text) {
                            self.reproject(ui);
                            ui.invoke_editor_focus();
                            return EventResult::Accept;
                        }
                        self.ed.insert_text(&text);
                        self.reproject(ui);
                    }
                }
                return EventResult::Accept;
            }
            // word-wise movement (Ctrl+Left/Right) lives here because this
            // block otherwise swallows all remaining ctrl combos
            if is(Key::LeftArrow) {
                self.ed.move_word_left(shift);
                self.reproject(ui);
                ui.invoke_editor_focus();
                return EventResult::Accept;
            }
            if is(Key::RightArrow) {
                self.ed.move_word_right(shift);
                self.reproject(ui);
                ui.invoke_editor_focus();
                return EventResult::Accept;
            }
            // word-delete: select to the word boundary, then delete the range
            if is(Key::Backspace) {
                // with an active selection, Ctrl+Backspace deletes the whole
                // selection (standard); only an empty caret word-deletes
                if self.ed.sel.is_empty() {
                    self.ed.move_word_left(true);
                }
                self.ed.backspace();
                self.reproject(ui);
                ui.invoke_editor_focus();
                return EventResult::Accept;
            }
            if is(Key::Delete) {
                if self.ed.sel.is_empty() {
                    self.ed.move_word_right(true);
                }
                self.ed.delete_forward();
                self.reproject(ui);
                ui.invoke_editor_focus();
                return EventResult::Accept;
            }
            return EventResult::Accept; // swallow other ctrl combos
        }

        if is(Key::Backspace) {
            self.ed.backspace();
        } else if is(Key::Delete) {
            self.ed.delete_forward();
        } else if is(Key::Return) {
            if shift {
                self.ed.hard_break();
            } else {
                self.ed.newline();
            }
        } else if is(Key::Tab) {
            // in a code block, Tab inserts two spaces at the caret (and
            // Shift+Tab outdents the line) like web editors
            let bi = self.ed.ctx.parsed.block_index_for_offset(self.ed.sel.head);
            if matches!(self.ed.ctx.parsed.blocks[bi].kind, slint_markdown_core::model::BlockKind::CodeBlock { .. }) {
                if shift {
                    self.ed.indent(true);
                } else {
                    self.ed.insert_text("  ");
                }
            } else if slint_markdown_core::ops::in_table(&self.ed.ctx, self.ed.sel.head).is_some() {
                if !shift && slint_markdown_core::ops::in_last_cell(&self.ed.ctx, self.ed.sel.head) {
                    self.ed.table_add_row(); // Tab in the last cell appends a row
                } else {
                    self.ed.table_tab(shift);
                }
            } else {
                self.ed.indent(shift);
            }
        } else if is(Key::LeftArrow) {
            if alt {
                if in_table { self.ed.table_remove_column(); }
            } else if ctrl {
                self.ed.move_word_left(shift);
            } else {
                self.ed.move_left(shift);
            }
        } else if is(Key::RightArrow) {
            if alt {
                if in_table { self.ed.table_add_column(); }
            } else if ctrl {
                self.ed.move_word_right(shift);
            } else {
                self.ed.move_right(shift);
            }
        } else if is(Key::UpArrow) {
            if alt {
                if in_table {
                    self.ed.table_remove_row();
                } else {
                    // Alt+Up outside tables: move the line up (web-editor parity)
                    self.ed.move_line(true);
                }
            } else {
                self.vertical(true, shift);
            }
        } else if is(Key::DownArrow) {
            if alt {
                if in_table {
                    self.ed.table_add_row();
                } else {
                    self.ed.move_line(false);
                }
            } else {
                self.vertical(false, shift);
            }
        } else if is(Key::Home) {
            let src = self.ed.source();
            let parsed = self.ed.ctx.parsed.clone();
            let font = self.font.clone();
            let width = self.content_width;
            let caret = self.ed.sel.head;
            let mut sel = self.ed.sel;
            let wf = |b: &Block| block_layout_w(width, b);
            self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
                slint_markdown_core::layout::move_visual_line_start(&layouts, &parsed.blocks, &src, &mut sel, shift);
            });
            self.ed.sel = sel;
        } else if is(Key::End) {
            let src = self.ed.source();
            let parsed = self.ed.ctx.parsed.clone();
            let font = self.font.clone();
            let width = self.content_width;
            let caret = self.ed.sel.head;
            let mut sel = self.ed.sel;
            let wf = |b: &Block| block_layout_w(width, b);
            self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
                slint_markdown_core::layout::move_visual_line_end(&layouts, &parsed.blocks, &mut sel, shift);
            });
            self.ed.sel = sel;
        } else if is(Key::PageUp) {
            self.page(true, shift, ui);
        } else if is(Key::PageDown) {
            self.page(false, shift, ui);
        } else if is(Key::F11) {
            // focus mode: hide the toolbar/status chrome (F11), like web
            // editors' distraction-free mode
            let f = !ui.get_editor_focus_mode();
            ui.set_editor_focus_mode(f);
            self.reproject(ui);
            return EventResult::Accept;
        } else if is(Key::Escape) {
            if self.ctx_visible {
                self.ctx_dismiss(ui);
                return EventResult::Accept;
            }
            if self.find_open {
                self.find_close(ui);
                return EventResult::Accept;
            }
            // Esc dismisses the link/image popup when it is open
            if let Some((_, construct, _, _)) = self.ed.link_at_caret() {
                self.link_dismissed = Some(construct);
                self.reproject(ui);
                return EventResult::Accept;
            }
            // no plain-text mode exists; Esc just collapses the selection
            self.ed.sel = Selection::caret(self.ed.sel.head);
        } else if !text.is_empty() && !ctrl && !alt {
            // a bare Shift keypress (or Shift+Space) must not insert anything:
            // whitespace-only text with only Shift held is a modifier artifact —
            // swallow it (Accept), otherwise the overlay TextInput would insert it
            if shift && text.chars().all(|c| c.is_whitespace()) {
                return EventResult::Accept;
            }
            // single characters go through type_char for auto-pairing
            let mut chars = text.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                self.ed.type_char(c);
            } else {
                self.ed.insert_text(&text);
            }
        } else {
            return EventResult::Reject;
        }
        self.reproject(ui);
        ui.invoke_editor_focus();
        EventResult::Accept
    }

    /// PageUp/PageDown: move the caret by one viewport worth of lines.
    fn page(&mut self, up: bool, shift: bool, ui: &AppWindow) {
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let width = self.content_width;
        let caret = self.ed.sel.head;
        let mut sel = self.ed.sel;
        let lines = (self.viewport_height(ui) / font.line_height).max(1.0) as usize;
        let wf = |b: &Block| block_layout_w(width, b);
        self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
            for _ in 0..lines {
                slint_markdown_core::layout::move_vertical(&layouts, &parsed.blocks, &src, &mut sel, up, shift);
            }
        });
        self.ed.sel = sel;
    }

    fn viewport_height(&self, ui: &AppWindow) -> f32 {
        // window height minus toolbar (34px) and the find bar when open
        // (34px) — in focus mode (F11) both are hidden and the content
        // viewport is the full window, so nothing is subtracted
        let focus = ui.get_editor_focus_mode();
        let mut h = ui.window().size().height as f32 / ui.window().scale_factor();
        if !focus {
            h -= 34.0;
            if ui.get_editor_find_visible() {
                h -= 34.0;
            }
        }
        h
    }

    fn vertical(&mut self, up: bool, shift: bool) {
        // Inside a table, up/down move by grid row (and by visual line within
        // a wrapped cell), keeping the caret's column — the block-level
        // layout has one display line per row, so the generic mapping would
        // land in the wrong cell.
        if let Some(sel) = self.table_vertical(up, shift) {
            self.ed.sel = sel;
            return;
        }
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let width = self.content_width;
        let caret = self.ed.sel.head;
        let mut sel = self.ed.sel;
        let wf = |b: &Block| block_layout_w(width, b);
            self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
            slint_markdown_core::layout::move_vertical(&layouts, &parsed.blocks, &src, &mut sel, up, shift);
        });
        self.ed.sel = sel;
    }

    /// Up/down inside a table block: move within the caret's cell across its
    /// wrapped visual lines first, then to the same column of the row above/
    /// below at the same in-cell x. Returns None when the caret is not in a
    /// table or the move leaves the table (the generic move handles that).
    fn table_vertical(&mut self, up: bool, shift: bool) -> Option<Selection> {
        let src = self.ed.source();
        let font = self.font.clone();
        let caret = self.ed.sel.head;
        let (_, block) = self.ed.ctx.block_at(caret);
        if !matches!(block.kind, BlockKind::Table { .. }) {
            return None;
        }
        let grid = slint_markdown_core::table::parse_table(&src, &block)?;
        let layout_w = block_layout_w(self.content_width, &block);
        let tm = measure_table(&mut self.eng, &src, &block, &grid, &font, layout_w);
        // locate the caret's cell (content range containment)
        let mut cur = None;
        for (ri, row) in grid.rows.iter().enumerate() {
            for (ci, cell) in row.iter().enumerate() {
                if caret >= cell.content.start && caret <= cell.content.end {
                    cur = Some((ri, ci));
                }
            }
        }
        let (ri, ci) = cur?;
        let cd = tm.cells.get(ri)?.get(ci)?;
        let cbl = &cd.layout;
        let disp = cbl.to_disp(caret, cd.content.start);
        let line_idx = cbl.line_index_of_disp(disp);
        let nlines = cbl.line_count().max(1);
        let cur_cursor = parley::Cursor::from_byte_index(&cbl.layout, disp, parley::Affinity::Downstream);
        let bb = cur_cursor.geometry(&cbl.layout, cbl.width);
        let x = bb.x0 as f32;
        // target: within-cell line, else same column of the neighbouring row
        let target = if up && line_idx > 0 {
            Some((ri, ci, line_idx - 1))
        } else if !up && line_idx + 1 < nlines {
            Some((ri, ci, line_idx + 1))
        } else if up && ri > 0 {
            Some((ri - 1, ci, usize::MAX)) // MAX = last visual line of target cell
        } else if !up && ri + 1 < grid.rows.len() {
            Some((ri + 1, ci, 0))
        } else {
            None
        };
        let (tri, tci, twant) = target?;
        let trow = tm.cells.get(tri)?;
        let tci = tci.min(trow.len().saturating_sub(1));
        let tcd = trow.get(tci)?;
        let tbl = &tcd.layout;
        let tline = if twant == usize::MAX {
            tbl.line_count().saturating_sub(1)
        } else {
            twant.min(tbl.line_count().saturating_sub(1))
        };
        let tlm = tbl.layout.get(tline).map(|l| l.metrics().clone())?;
        let y = (tlm.block_min_coord + tlm.block_max_coord) / 2.0;
        let hit = parley::Cursor::from_point(&tbl.layout, x.min(tbl.width), y);
        let off = tbl.to_src(hit.index(), tcd.content.start);
        let rel = off.saturating_sub(tcd.content.start);
        let new_off = tcd.content.start + tbl.snap_src_visible(rel, true);
        let mut sel = self.ed.sel;
        sel.head = new_off;
        if !shift {
            sel.anchor = new_off;
        }
        Some(sel)
    }

    /// The overlay TextInput changed its own text (IME commit, paste, cut,
    /// drag-drop): diff against the expected block text and apply the minimal
    /// edit to the core document.
    pub fn handle_edited(&mut self, new_text: &str, ui: &AppWindow) {
        if self.syncing {
            return;
        }
        let old = self.last_overlay_text.clone();
        if new_text == old {
            return;
        }
        // common prefix/suffix diff
        let ob = old.as_bytes();
        let nb = new_text.as_bytes();
        let mut p = 0;
        while p < ob.len() && p < nb.len() && ob[p] == nb[p] {
            p += 1;
        }
        let mut s = 0;
        while s < ob.len() - p && s < nb.len() - p && ob[ob.len() - 1 - s] == nb[nb.len() - 1 - s] {
            s += 1;
        }
        let old_mid = &old[p..old.len() - s];
        let new_mid = &new_text[p..new_text.len() - s];
        // inside a table row, escape unescaped pipes in inserted text so the
        // cell doesn't split (keyboard input already goes through
        // ops::insert_text; this covers the overlay's own edits: IME, paste)
        let new_mid_owned: String;
        let new_mid: &str = {
            let (_, blk) = self.ed.ctx.block_at(self.ed.sel.head);
            if matches!(blk.kind, slint_markdown_core::model::BlockKind::Table { .. }) && new_mid.contains('|') {
                new_mid_owned = slint_markdown_core::ops::escape_unescaped_pipes(new_mid);
                &new_mid_owned
            } else {
                new_mid
            }
        };
        // apply to core at the active block; in display mode the diff offsets
        // are display-text offsets and map through the overlay tables
        let bstart = self.overlay_bstart;
        let (at, old_end) = if self.overlay_is_disp {
            let d2s = &self.overlay_disp_to_src;
            let map = |d: usize| d2s.get(d.min(d2s.len().saturating_sub(1))).copied().unwrap_or(bstart);
            (map(p), map(p + old_mid.len()))
        } else {
            (bstart + p, bstart + p + old_mid.len())
        };
        self.ed.apply(Some(slint_markdown_core::undo::keys::INSERT), |d, sel, _ctx| {
            if old_end > at {
                d.delete(at..old_end);
                sel.collapse(at);
            }
            if !new_mid.is_empty() {
                d.insert(at, new_mid);
                sel.collapse(at + new_mid.len());
            }
        });
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    /// The overlay's byte-offset selection changed (e.g. after IME): sync core.
    pub fn handle_overlay_cursor(&mut self, ui: &AppWindow) {
        if self.syncing {
            return;
        }
        let c = ui.get_overlay_cursor() as usize;
        let a = ui.get_overlay_anchor() as usize;
        let bstart = self.overlay_bstart;
        let from_overlay = |o: usize| -> usize {
            if self.overlay_is_disp {
                self.overlay_disp_to_src
                    .get(o.min(self.overlay_disp_to_src.len().saturating_sub(1)))
                    .copied()
                    .unwrap_or(bstart)
            } else {
                bstart + o
            }
        };
        let head = from_overlay(c);
        let anchor = from_overlay(a);
        if head != self.ed.sel.head || anchor != self.ed.sel.anchor {
            self.ed.sel = Selection::range(anchor, head);
            self.reproject(ui);
        }
    }

    /// Find the block at content-absolute (cx, cy) and return (block index,
    /// block-local x, block-local y), clamping to the document at the edges.
    /// Test hooks for the drive harness.
    pub fn debug_block_at_point(&mut self, cx: f32, cy: f32) -> Option<(usize, f32, f32)> {
        self.block_at_point(cx, cy)
    }

    pub fn debug_hit_at(&mut self, cx: f32, cy: f32) -> Option<usize> {
        self.hit_at(cx, cy)
    }

    pub fn debug_hit_detail(&mut self, cx: f32, cy: f32) -> String {
        let Some((bi, x, y)) = self.block_at_point(cx, cy) else {
            return "no block".to_string();
        };
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let block = parsed.blocks[bi].clone();
        let layout_w = block_layout_w(self.content_width, &block);
        let s = format!("bi={bi} local=({x},{y}) layout_w={layout_w} bstart={} display=", block.range.start);
        let detail = self.eng.with_block(&src, &parsed, bi, layout_w, &font, Some(self.ed.sel.head), |bl| {
            format!("{:?} hit={} caret31={:?}", bl.display_text, bl.hit(x, y, block.range.start), bl.caret_rect(31, block.range.start))
        });
        s + &detail
    }

    fn block_at_point(&mut self, cx: f32, cy: f32) -> Option<(usize, f32, f32)> {
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let width = self.content_width;
        let caret = self.ed.sel.head;
        let wf = |b: &Block| block_layout_w(width, b);
        let page_x = self.page_x();
        self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
            let mut acc = PAD_TOP;
            for (i, block) in parsed.blocks.iter().enumerate() {
                let (top, bottom) = block_spacing(block, &font);
                let by = acc + top;
                let h = layouts.get(i).map(|l| l.height).unwrap_or(0.0);
                let bx = page_x + block_x_for(block);
                if cy >= by && cy <= by + h {
                    return Some((i, cx - bx, cy - by));
                }
                if cy < by {
                    return Some((i, cx - bx, 0.0));
                }
                acc = by + h + bottom;
            }
            // below the last block: clamp into it at the click-x (VS Code /
            // web-editor behavior for clicks in the empty area below content)
            parsed.blocks.last().map(|block| {
                let i = parsed.blocks.len() - 1;
                let h = layouts.get(i).map(|l| l.height).unwrap_or(0.0);
                (i, cx - page_x - block_x_for(block), h.max(0.0))
            })
        })
    }

    /// Hit-test content-absolute (cx, cy) to a source offset (table-aware).
    fn hit_at(&mut self, cx: f32, cy: f32) -> Option<usize> {
        let (bi, x, y) = self.block_at_point(cx, cy)?;
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let block = parsed.blocks[bi].clone();
        let layout_w = block_layout_w(self.content_width, &block);
        // for tables, pre-measure the grid + cell layouts (owned) so the
        // closure can hit-test without borrowing the engine again
        let tmet = if matches!(block.kind, BlockKind::Table { .. }) {
            slint_markdown_core::table::parse_table(&src, &block)
                .map(|g| measure_table(&mut self.eng, &src, &block, &g, &font, layout_w))
        } else {
            None
        };
        Some(self.eng.with_block(&src, &parsed, bi, layout_w, &font, Some(self.ed.sel.head), |bl| {
            if matches!(block.kind, BlockKind::Table { .. }) {
                if let Some(grid) = slint_markdown_core::table::parse_table(&src, &block) {
                    let pad = font.size * 0.55 * 2.0;
                    if let Some(tm) = tmet.as_ref() {
                        if let Some(h) = table_hit(&block, bl, &grid, &tm.col_w, &tm.col_x, pad, Some(&tm.cells), x, y, block.range.start) {
                            return h;
                        }
                    }
                }
            }
            bl.hit(x, y, block.range.start)
        }))
    }

    /// Pointer press at content-absolute (cx, cy): place the caret (or toggle
    /// a task checkbox when the gutter box is hit). A second press within a
    /// short time and distance of the previous one is treated as a
    /// double-click and selects the word — detected here so it works on every
    /// backend, not just ones that report click counts.
    pub fn press_at(&mut self, cx: f32, cy: f32, ui: &AppWindow) {
        self.press_at_mods(cx, cy, false, false, ui);
    }

    /// If content-absolute (cx, cy) is within a few px of an internal column
    /// boundary of the table block under it, return (block index, boundary
    /// column index, boundary content-x). Boundary ci is the line between
    /// column ci-1 and ci.
    fn table_border_at(&mut self, cx: f32, cy: f32) -> Option<(usize, usize, f32)> {
        let (bi, _x, y) = self.block_at_point(cx, cy)?;
        let block = self.ed.ctx.parsed.blocks[bi].clone();
        if !matches!(block.kind, BlockKind::Table { .. }) {
            return None;
        }
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let width = self.content_width;
        let caret = self.ed.sel.head;
        let wf = |b: &Block| block_layout_w(width, b);
        let block_x = self.page_x() + block_x_for(&block);
        let tmet = slint_markdown_core::table::parse_table(&src, &block)
            .map(|g| measure_table(&mut self.eng, &src, &block, &g, &font, block_layout_w(width, &block)));
        self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
            let h = layouts.get(bi).map(|l| l.height).unwrap_or(0.0);
            if y < -2.0 || y > h + 2.0 {
                return None;
            }
            let grid = slint_markdown_core::table::parse_table(&src, &block)?;
            let col_x = &tmet.as_ref()?.col_x;
            let ncols = grid.ncols();
            let mut best: Option<(usize, f32)> = None;
            for ci in 1..ncols {
                let bx = block_x + col_x[ci];
                let d = (cx - bx).abs();
                if d <= 5.0 && best.map(|(_, bd)| d < bd).unwrap_or(true) {
                    best = Some((ci, d));
                }
            }
            best.map(|(ci, _)| (bi, ci, block_x + col_x[ci]))
        })
    }

    /// If content-absolute (cx, cy) is over a task-list checkbox in the
    /// gutter, return the source offset of the marker (to place the caret).
    fn task_checkbox_hit(&mut self, cx: f32, cy: f32) -> Option<usize> {
        let (bi, x, y) = self.block_at_point(cx, cy)?;
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let block = parsed.blocks[bi].clone();
        if !matches!(block.kind, BlockKind::ListItem { .. }) {
            return None;
        }
        let layout_w = block_layout_w(self.content_width, &block);
        self.eng.with_block(&src, &parsed, bi, layout_w, &font, Some(self.ed.sel.head), |bl| {
            for l in &block.lines {
                let le = if l.end > l.start && matches!(src.as_bytes().get(l.end - 1), Some(b'\n') | Some(b'\r')) { l.end - 1 } else { l.end };
                let prefix = scan_line_prefix(&src, l.start, le);
                if let Some((mrange, ListKind::Task { .. }, _)) = prefix.list_marker() {
                    let (mx, my, _, mh) = bl.caret_rect(mrange.start, block.range.start);
                    let box_w = font.size * 0.9;
                    let bx = mx - box_w - 3.0;
                    let by = my + (mh - box_w) / 2.0;
                    if x >= bx - 4.0 && x <= mx + 2.0 && y >= by - 3.0 && y <= by + box_w + 3.0 {
                        return Some(mrange.start);
                    }
                }
            }
            None
        })
    }

    /// Content-absolute center of the task checkbox on the caret's line
    /// (None when the caret's block is not a task list item).
    pub fn checkbox_point(&mut self) -> Option<(f32, f32)> {
        let caret = self.ed.sel.head;
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let bi = parsed
            .blocks
            .iter()
            .position(|b| caret >= b.range.start && caret <= b.range.end)?;
        let block = parsed.blocks[bi].clone();
        if !matches!(block.kind, BlockKind::ListItem { .. }) {
            return None;
        }
        let layout_w = block_layout_w(self.content_width, &block);
        let width = self.content_width;
        let wf = |b: &Block| block_layout_w(width, b);
        // content-absolute origin of the block (walk the same stacking as
        // block_at_point)
        let page_x = self.page_x();
        let (bx, by) = self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
            let mut acc = PAD_TOP;
            for (i, b) in parsed.blocks.iter().enumerate() {
                let (top, bottom) = block_spacing(b, &font);
                let btop = acc + top;
                if i == bi {
                    return (page_x + block_x_for(b), btop);
                }
                let h = layouts.get(i).map(|l| l.height).unwrap_or(0.0);
                acc = btop + h + bottom;
            }
            (page_x + block_x_for(&parsed.blocks[bi]), acc)
        });
        self.eng.with_block(&src, &parsed, bi, layout_w, &font, Some(caret), |bl| {
            for l in &block.lines {
                let le = if l.end > l.start && matches!(src.as_bytes().get(l.end - 1), Some(b'\n') | Some(b'\r')) { l.end - 1 } else { l.end };
                let prefix = scan_line_prefix(&src, l.start, le);
                if let Some((mrange, ListKind::Task { .. }, _)) = prefix.list_marker() {
                    let (mx, my, _, mh) = bl.caret_rect(mrange.start, block.range.start);
                    let box_w = font.size * 0.9;
                    return Some((bx + mx - 3.0 - box_w / 2.0, by + my + mh / 2.0));
                }
            }
            None
        })
    }

    /// Pointer hover at content-absolute (cx, cy): switch to the hand cursor
    /// while over an interactive element (link, footnote reference, task
    /// checkbox, image).
    pub fn hover_at(&mut self, cx: f32, cy: f32, ui: &AppWindow) {
        let interactive = self.interactive_at(cx, cy);
        if interactive != self.hover_interactive {
            self.hover_interactive = interactive;
            ui.set_editor_hover_interactive(interactive);
        }
        // hover tooltip (web-editor style): URL for links/images, hint for
        // footnote refs and task checkboxes
        let tip = self.hover_tip_at(cx, cy);
        let changed = tip != self.hover_tip;
        self.hover_tip = tip;
        if changed {
            ui.set_editor_hover_tip(slint::SharedString::from(self.hover_tip.as_str()));
            ui.set_editor_hover_tip_x(len(cx));
            ui.set_editor_hover_tip_y(len(cy));
        }
    }

    fn hover_tip_at(&mut self, cx: f32, cy: f32) -> String {
        if self.task_checkbox_hit(cx, cy).is_some() {
            return "Toggle task".to_string();
        }
        let Some(off) = self.hit_at(cx, cy) else { return String::new() };
        if let Some((kind, _, _, url)) = self.ed.link_at_offset(off) {
            if !url.is_empty() {
                return match kind {
                    slint_markdown_core::model::MarkerKind::Image => format!("Image: {url}  (Ctrl+Click to open)"),
                    _ => format!("{url}  (Ctrl+Click to open)"),
                };
            }
            return "Edit link".to_string();
        }
        if self.ed.footnote_def_target(off).is_some() {
            return match self.ed.footnote_def_text(off) {
                Some(t) if !t.is_empty() => format!("Jump to footnote — {t}"),
                _ => "Jump to footnote".to_string(),
            };
        }
        String::new()
    }

    /// If content-absolute (cx, cy) is over a rendered image box, return the
    /// source range of the whole `![alt](url)` construct (clicking an image
    /// selects it, web-editor style; Delete then removes it).
    fn image_construct_at(&mut self, cx: f32, cy: f32) -> Option<std::ops::Range<usize>> {
        let (bi, x, y) = self.block_at_point(cx, cy)?;
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let block = parsed.blocks[bi].clone();
        let layout_w = block_layout_w(self.content_width, &block);
        let direct = self.eng.with_block(&src, &parsed, bi, layout_w, &font, Some(self.ed.sel.head), |bl| {
            for im in &bl.image_boxes {
                if x >= im.x && x <= im.x + im.w && y >= im.y && y <= im.y + im.h {
                    let src_off = block.range.start + bl.disp_to_src.get(im.disp).copied().unwrap_or(0);
                    return block
                        .markers
                        .iter()
                        .find(|m| {
                            let is_img = m.kind == slint_markdown_core::model::MarkerKind::Image
                                || (m.kind == slint_markdown_core::model::MarkerKind::Html
                                    && slint_markdown_core::image::parse_img_tag(&src[m.range.clone()]).is_some());
                            is_img && m.construct.start <= src_off && src_off <= m.construct.end
                        })
                        .map(|m| m.construct.clone());
                }
            }
            None
        });
        direct.or_else(|| self.table_image_at(bi, x, y, false).map(|(cr, _, _)| cr))
    }

    /// Image box inside a table cell at block-local (x, y): the cell grid is
    /// measured exactly like the paint pass, so cell images are clickable and
    /// resizable like paragraph images. Returns (construct range, box w, box h).
    /// `handle_only` shrinks the hit area to the bottom-right resize corner.
    fn table_image_at(&mut self, bi: usize, x: f32, y: f32, handle_only: bool) -> Option<(std::ops::Range<usize>, f32, f32)> {
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let block = parsed.blocks[bi].clone();
        if !matches!(block.kind, slint_markdown_core::model::BlockKind::Table { .. }) {
            return None;
        }
        let grid = slint_markdown_core::table::parse_table(&src, &block)?;
        let layout_w = block_layout_w(self.content_width, &block);
        let tm = measure_table(&mut self.eng, &src, &block, &grid, &font, layout_w);
        let char_w = font.size * 0.55;
        let pad = char_w * 2.0;
        let bl = self
            .eng
            .with_block(&src, &parsed, bi, layout_w, &font, Some(self.ed.sel.head), |bl| bl.clone());
        for (ri, row) in grid.rows.iter().enumerate() {
            let ly = table_row_y_of(&bl, &block, ri);
            let Some(row_cells) = tm.cells.get(ri) else { continue };
            for (ci, cell) in row.iter().enumerate() {
                let Some(cd) = row_cells.get(ci) else { continue };
                let _ = cell;
                let cw = tm.col_w.get(ci).copied().unwrap_or(80.0) - pad;
                let off = match grid.alignments.get(ci) {
                    Some(ColumnAlign::Right) => (cw - cd.disp_w).max(0.0),
                    Some(ColumnAlign::Center) => ((cw - cd.disp_w) / 2.0).max(0.0),
                    _ => 0.0,
                };
                let ox = tm.col_x.get(ci).copied().unwrap_or(0.0) + pad / 2.0 + off;
                for im in &cd.layout.image_boxes {
                    let bx = ox + im.x;
                    let by = ly + im.y;
                    let in_box = if handle_only {
                        x >= bx + im.w - 11.0 && x <= bx + im.w + 5.0 && y >= by + im.h - 11.0 && y <= by + im.h + 5.0
                    } else {
                        x >= bx && x <= bx + im.w && y >= by && y <= by + im.h
                    };
                    if !in_box {
                        continue;
                    }
                    let src_off = cd.content.start + cd.layout.disp_to_src.get(im.disp).copied().unwrap_or(0);
                    let cr = block
                        .markers
                        .iter()
                        .find(|m| {
                            let is_img = m.kind == slint_markdown_core::model::MarkerKind::Image
                                || (m.kind == slint_markdown_core::model::MarkerKind::Html
                                    && slint_markdown_core::image::parse_img_tag(&src[m.range.clone()]).is_some());
                            is_img && m.construct.start <= src_off && src_off <= m.construct.end
                        })
                        .map(|m| m.construct.clone())?;
                    return Some((cr, im.w, im.h));
                }
            }
        }
        None
    }

    /// The bottom-right resize handle of the image box at (cx, cy):
    /// Some((construct range, box w, box h)). Handles both `![..](..)`
    /// constructs and `<img>` tags.
    fn image_handle_at(&mut self, cx: f32, cy: f32) -> Option<(std::ops::Range<usize>, f32, f32)> {
        let (bi, x, y) = self.block_at_point(cx, cy)?;
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let block = parsed.blocks[bi].clone();
        let layout_w = block_layout_w(self.content_width, &block);
        let direct = self.eng.with_block(&src, &parsed, bi, layout_w, &font, Some(self.ed.sel.head), |bl| {
            for im in &bl.image_boxes {
                let in_handle = x >= im.x + im.w - 11.0
                    && x <= im.x + im.w + 5.0
                    && y >= im.y + im.h - 11.0
                    && y <= im.y + im.h + 5.0;
                if !in_handle {
                    continue;
                }
                let src_off = block.range.start + bl.disp_to_src.get(im.disp).copied().unwrap_or(0);
                let cr = block
                    .markers
                    .iter()
                    .find(|m| {
                        let is_img = m.kind == slint_markdown_core::model::MarkerKind::Image
                            || (m.kind == slint_markdown_core::model::MarkerKind::Html
                                && slint_markdown_core::image::parse_img_tag(&src[m.range.clone()]).is_some());
                        is_img && m.construct.start <= src_off && src_off <= m.construct.end
                    })
                    .map(|m| m.construct.clone());
                // the handle only engages when this image is already selected
                // (a click on an unselected image selects it instead)
                if let Some(cr) = cr {
                    if self.ed.sel.start() == cr.start && self.ed.sel.end() == cr.end {
                        return Some((cr, im.w, im.h));
                    }
                }
            }
            None
        });
        direct.or_else(|| {
            let (cr, w, h) = self.table_image_at(bi, x, y, true)?;
            if self.ed.sel.start() == cr.start && self.ed.sel.end() == cr.end {
                Some((cr, w, h))
            } else {
                None
            }
        })
    }

    fn interactive_at(&mut self, cx: f32, cy: f32) -> bool {
        if self.task_checkbox_hit(cx, cy).is_some() {
            return true;
        }
        if self.image_construct_at(cx, cy).is_some() {
            return true;
        }
        let Some((bi, x, y)) = self.block_at_point(cx, cy) else {
            return false;
        };
        // rendered image box?
        {
            let src = self.ed.source();
            let parsed = self.ed.ctx.parsed.clone();
            let font = self.font.clone();
            let block = parsed.blocks[bi].clone();
            let layout_w = block_layout_w(self.content_width, &block);
            let over_image = self.eng.with_block(&src, &parsed, bi, layout_w, &font, Some(self.ed.sel.head), |bl| {
                bl.image_boxes.iter().any(|im| {
                    x >= im.x && x <= im.x + im.w && y >= im.y && y <= im.y + im.h
                })
            });
            if over_image {
                return true;
            }
        }
        let Some(off) = self.hit_at(cx, cy) else { return false };
        self.ed.link_at_offset(off).is_some() || self.ed.footnote_def_target(off).is_some()
    }

    pub fn press_at_mods(&mut self, cx: f32, cy: f32, ctrl: bool, shift: bool, ui: &AppWindow) {
        self.ctx_dismiss(ui);
        let now = std::time::Instant::now();
        let click_count = match self.last_press {
            Some((t, px, py, n))
                if now.duration_since(t).as_millis() < 500
                    && (px - cx).abs() < 6.0
                    && (py - cy).abs() < 6.0 =>
            {
                n + 1
            }
            _ => 1,
        };
        self.last_press = Some((now, cx, cy, click_count));

        // task checkbox in the gutter? (plain click only — Shift+click there
        // extends the selection like anywhere else, never toggles the box)
        if !shift && !ctrl && click_count == 1 {
            if let Some(off) = self.task_checkbox_hit(cx, cy) {
                self.ed.sel = Selection::caret(off);
                self.ed.toggle_task_check();
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // grabbing an image's bottom-right handle starts a resize drag
        // (applied once on release, one undo step)
        if !shift && !ctrl && click_count == 1 {
            if let Some((cr, bw, bh)) = self.image_handle_at(cx, cy) {
                self.ed.sel = Selection::range(cr.start, cr.end);
                self.img_resize = Some((cr, bw, bh, cx, cy));
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // clicking a rendered image selects the whole image construct
        // (web-editor behavior: Delete/Backspace then removes it)
        if !shift && !ctrl && click_count == 1 {
            if let Some(cr) = self.image_construct_at(cx, cy) {
                self.ed.sel = Selection::range(cr.start, cr.end);
                // arm drag-to-move of the image construct, like text selections
                self.drag_src = Some((cr.start..cr.end, cr.start));
                self.dragged = false;
                self.drag_fresh = true;
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // pressing on a table's internal column border starts a column-resize
        // drag (applied once on release, one undo step)
        if !shift && !ctrl && click_count == 1 {
            if let Some((bi, ci, bx)) = self.table_border_at(cx, cy) {
                self.col_resize = Some((bi, ci, cx, bx));
                let off = self.hit_at(cx, cy).unwrap_or_else(|| self.ed.source().len());
                self.ed.sel = Selection::caret(off);
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // clicking empty space below/after the content places the caret at
        // the end of the document (not projected onto the last line)
        let doc_end = self.ed.source().len();
        let below = {
            let src = self.ed.source();
            let parsed = self.ed.ctx.parsed.clone();
            let font = self.font.clone();
            let wf = |b: &Block| block_layout_w(self.content_width, b);
            self.eng.with_all(&src, &parsed, &font, Some(self.ed.sel.head), &wf, |layouts| {
                let mut acc = PAD_TOP;
                for (i, block) in parsed.blocks.iter().enumerate() {
                    let (top, bottom) = block_spacing(block, &font);
                    let h = layouts.get(i).map(|l| l.height).unwrap_or(0.0);
                    acc += top + h + bottom;
                }
                cy > acc
            })
        };
        let off = if below { doc_end } else { self.hit_at(cx, cy).unwrap_or(doc_end) };
        // Shift+Click extends the selection from the anchor (web-editor
        // behavior); it never triggers word-select, footnote jumps or
        // drag-to-move
        if shift {
            self.ed.sel.head = off;
            self.reproject(ui);
            ui.invoke_editor_focus();
            return;
        }
        // press inside an existing selection: candidate for drag-to-move.
        // Keep the selection on press — if the pointer then moves, drag()
        // shows the drop caret and release_at() performs the move; if it is
        // released without moving, the caret collapses to the press point.
        if !ctrl && click_count == 1 && self.ed.sel.start() != self.ed.sel.end() {
            let (s, e) = (self.ed.sel.start(), self.ed.sel.end());
            if off > s && off < e {
                self.drag_src = Some((s..e, off));
                self.dragged = false;
                self.drag_fresh = false;
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // Ctrl+Click on a link opens it in the system browser (web-editor
        // behavior); on a footnote ref, plain click already jumps below
        if ctrl {
            if let Some((_, _, _, url)) = self.ed.link_at_offset(off) {
                if !url.is_empty() {
                    open_url(&url);
                    self.reproject(ui);
                    return;
                }
            }
        }
        // click on a footnote reference jumps to its definition (section at
        // the end of the document)
        let off = self.ed.footnote_def_target(off).unwrap_or(off);
        self.ed.sel = Selection::caret(off);
        if click_count >= 4 {
            self.ed.select_block(); // quadruple-click: select the paragraph/block
        } else if click_count >= 3 {
            self.select_visual_line_at(off);
        } else if click_count == 2 {
            self.ed.select_word();
        }
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    /// Drop at content-absolute (cx, cy): image files become `![name](path)`
    /// constructs, dragged image data becomes a data: URI image, and plain
    /// text (e.g. a URL dragged from a browser) is inserted — URLs as links.
    pub fn drop_at(&mut self, cx: f32, cy: f32, data: &slint::DataTransfer, ui: &AppWindow) {
        let hit = self.hit_at(cx, cy).unwrap_or_else(|| self.ed.source().len());
        // dropping onto an active selection REPLACES it (web-editor behavior),
        // as ONE undo step (delete + insert in a single transaction)
        let mut off = hit;
        let mut replaced: Option<String> = None;
        let mut replaced_range: Option<(usize, usize)> = None;
        if self.ed.sel.start() != self.ed.sel.end() && hit >= self.ed.sel.start() && hit <= self.ed.sel.end() {
            let s = self.ed.source();
            replaced_range = Some((self.ed.sel.start(), self.ed.sel.end()));
            replaced = Some(s[self.ed.sel.start()..self.ed.sel.end()].to_string());
            off = self.ed.sel.start();
        }
        // never drop into the middle of a concealed construct (image/link
        // markup): dropping onto one appends after it, like web editors
        if let Some((_, cr, _, _)) = self.ed.link_at_offset(off) {
            if off > cr.start && off < cr.end {
                off = cr.end;
            }
        }
        // 1) dropped files: a single .md/.markdown file OPENS as the document
        //    (web-editor drop-to-open); images become image constructs; .txt
        //    gets its contents inserted at the drop point
        if let Ok(paths) = data.file_paths() {
            let paths: Vec<std::path::PathBuf> = paths.map(|p| p.to_path_buf()).collect();
            if paths.len() == 1 {
                let ext = paths[0].extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                if matches!(ext.as_str(), "md" | "markdown") && std::fs::read_to_string(&paths[0]).is_ok() {
                    self.pending_open.borrow_mut().replace(paths[0].clone());
                    return;
                }
            }
            let mut any = false;
            for p in paths {
                let s = p.to_string_lossy().to_string();
                if slint_markdown_core::image::is_image_path(&s) {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "image".to_string());
                    // forward slashes: Windows paths work and avoid escape issues
                    let url = s.replace('\\', "/");
                    self.ed.drop_replace_image(replaced_range, off, &name, &url);
                    replaced_range = None; // only the first payload replaces
                    off = self.ed.sel.head;
                    any = true;
                } else {
                    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                    if matches!(ext.as_str(), "md" | "markdown" | "txt") {
                        if let Ok(content) = std::fs::read_to_string(&p) {
                            self.ed.drop_replace(replaced_range, off, &content);
                            replaced_range = None;
                            off = self.ed.sel.head;
                            any = true;
                        }
                    }
                }
            }
            if any {
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // 2) dragged image data (e.g. from a browser or paint app): embed as PNG data URI
        if let Ok(img) = data.image() {
            if let Some(uri) = image_to_data_uri(&img) {
                self.ed.drop_replace_image(replaced_range, off, "image", &uri);
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // 3) plain text: a URL becomes a link, anything else is inserted raw
        if let Ok(t) = data.plain_text() {
            let t = t.to_string();
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                if trimmed.starts_with("http://") || trimmed.starts_with("https://") || trimmed.starts_with("www.") {
                    let u = if trimmed.starts_with("www.") { format!("https://{trimmed}") } else { trimmed.to_string() };
                    // an image URL dropped from a browser becomes an image
                    // construct, not a link (web-editor behavior)
                    if slint_markdown_core::image::is_image_path(&u) {
                        let name = u
                            .rsplit('/')
                            .next()
                            .filter(|s| !s.is_empty())
                            .unwrap_or("image")
                            .to_string();
                        self.ed.drop_replace_image(replaced_range, off, &name, &u);
                    } else if let Some(sel_text) = replaced {
                        // dropping a URL onto a selection wraps the selected
                        // text as the link text (same as pasting a URL over
                        // a selection)
                        let lt = sel_text.trim();
                        if !lt.is_empty() && !lt.contains('\n') {
                            self.ed.drop_replace(replaced_range, off, &format!("[{lt}]({u})"));
                        } else {
                            self.ed.drop_replace(replaced_range, off, &format!("[{trimmed}]({u})"));
                        }
                    } else {
                        self.ed.drop_replace(replaced_range, off, &format!("[{trimmed}]({u})"));
                    }
                } else {
                    self.ed.drop_replace(replaced_range, off, &t);
                }
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // 2) dragged image data (e.g. from a browser or paint app): embed as PNG data URI
        if let Ok(img) = data.image() {
            if let Some(uri) = image_to_data_uri(&img) {
                self.ed.sel = Selection::caret(off);
                self.ed.insert_image("image", &uri);
                self.reproject(ui);
                ui.invoke_editor_focus();
                return;
            }
        }
        // 3) plain text: a URL becomes a link, anything else is inserted raw
        if let Ok(t) = data.plain_text() {
            let t = t.to_string();
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                self.ed.sel = Selection::caret(off);
                if trimmed.starts_with("http://") || trimmed.starts_with("https://") || trimmed.starts_with("www.") {
                    let u = if trimmed.starts_with("www.") { format!("https://{trimmed}") } else { trimmed.to_string() };
                    // an image URL dropped from a browser becomes an image
                    // construct, not a link (web-editor behavior)
                    if slint_markdown_core::image::is_image_path(&u) {
                        let name = u
                            .rsplit('/')
                            .next()
                            .filter(|s| !s.is_empty())
                            .unwrap_or("image")
                            .to_string();
                        self.ed.sel = Selection::caret(off);
                        self.ed.insert_image(&name, &u);
                    } else if let Some(sel_text) = replaced {
                        // dropping a URL onto a selection wraps the selected
                        // text as the link text (same as pasting a URL over
                        // a selection)
                        let lt = sel_text.trim();
                        if !lt.is_empty() && !lt.contains('\n') {
                            self.ed.sel = Selection::caret(off);
                            self.ed.insert_text(&format!("[{lt}]({u})"));
                        } else {
                            self.ed.sel = Selection::caret(off);
                            self.ed.insert_text(&format!("[{trimmed}]({u})"));
                        }
                    } else {
                        self.ed.sel = Selection::caret(off);
                        self.ed.insert_text(&format!("[{trimmed}]({u})"));
                    }
                } else {
                    self.ed.insert_text(&t);
                }
                self.reproject(ui);
                ui.invoke_editor_focus();
            }
        }
    }

    /// Web-editor parity: if `text` is a bare URL and there is an active
    /// selection, turn the selection into a link instead of inserting the
    /// URL (pasting a URL over exactly a link's text retargets that link).
    /// Returns true when the paste was handled this way.
    pub fn paste_url_over_selection(&mut self, text: &str) -> bool {
        let trimmed = text.trim();
        let is_url = trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
            || trimmed.starts_with("www.");
        if !is_url || self.ed.sel.start() == self.ed.sel.end() {
            return false;
        }
        let url = if trimmed.starts_with("www.") {
            format!("https://{trimmed}")
        } else {
            trimmed.to_string()
        };
        let s = self.ed.sel.start();
        let e = self.ed.sel.end();
        let retarget = self.ed.link_at_offset(s).and_then(|(_, construct, text, _)| {
            if text.start == s && text.end == e {
                Some(construct)
            } else {
                None
            }
        });
        match retarget {
            Some(construct) => self.ed.set_link_url(&construct, &url),
            None => self.ed.toggle_link(&url),
        }
        true
    }

    /// Triple-click: select the clicked VISUAL line (a soft-wrapped paragraph
    /// is several visual lines — select only the clicked one), snapping to
    /// visible edges so concealed markers are excluded.
    fn select_visual_line_at(&mut self, off: usize) {
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        let font = self.font.clone();
        let width = self.content_width;
        let caret = self.ed.sel.head;
        let wf = |b: &Block| block_layout_w(width, b);
        let mut sel = self.ed.sel;
        self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
            let blocks: Vec<Block> = parsed.blocks.clone();
            slint_markdown_core::layout::select_visual_line(&layouts, &blocks, &src, off, &mut sel);
        });
        self.ed.sel = sel;
    }

    /// Double-click at content-absolute (cx, cy): place caret, select word.
    /// The TouchArea's `double-clicked` fires on every EVEN click; the press
    /// handler already ran word/line/block selection for click counts 2/3/4,
    /// so only the genuine double-click (count == 2) selects the word here —
    /// otherwise the word selection would clobber the quadruple-click block
    /// selection.
    pub fn double_click_at(&mut self, cx: f32, cy: f32, ui: &AppWindow) {
        let count = self.last_press.map(|(_, _, _, n)| n).unwrap_or(0);
        if count >= 3 {
            // 4th+ click of a multi-click sequence: the press handler already
            // did line/block selection — don't clobber it with word select
            self.reproject(ui);
            ui.invoke_editor_focus();
            return;
        }
        if let Some(off) = self.hit_at(cx, cy) {
            self.ed.sel = Selection::caret(off);
        }
        self.ed.select_word();
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    /// Test hook: content-absolute point of the column boundary immediately
    /// RIGHT of the cell containing `off` (for the col-resize drive test).
    pub fn debug_table_boundary_right(&mut self, off: usize) -> Option<(f32, f32)> {
        let src = self.ed.source();
        let bi = slint_markdown_core::ops::in_table(&self.ed.ctx, off)?;
        let block = self.ed.ctx.parsed.blocks[bi].clone();
        let grid = slint_markdown_core::table::parse_table(&src, &block)?;
        let (_r, c) = slint_markdown_core::table::cell_at(&grid, off).unwrap_or((0, 0));
        let ci = c + 1;
        if ci >= grid.ncols() {
            return None;
        }
        let font = self.font.clone();
        let tm = measure_table(&mut self.eng, &src, &block, &grid, &font, block_layout_w(self.content_width, &block));
        let col_x = &tm.col_x;
        let block_x = self.page_x() + block_x_for(&block);
        // y: middle of the caret's line
        self.ed.sel = Selection::caret(off);
        let layout_w = block_layout_w(self.content_width, &block);
        let y = self.eng.with_block(&src, &self.ed.ctx.parsed, bi, layout_w, &font, Some(off), |bl| {
            let (cx, cy, _cw, ch) = bl.caret_rect(off, block.range.start);
            let _ = cx;
            cy + ch / 2.0
        });
        // block y offset: walk the stacking like block_at_point
        let parsed = self.ed.ctx.parsed.clone();
        let caret = self.ed.sel.head;
        let width = self.content_width;
        let wf = |b: &Block| block_layout_w(width, b);
        let by = self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
            let mut acc = PAD_TOP;
            for (i, b) in parsed.blocks.iter().enumerate() {
                let (top, bottom) = block_spacing(b, &font);
                let btop = acc + top;
                if i == bi {
                    return btop;
                }
                let h = layouts.get(i).map(|l| l.height).unwrap_or(0.0);
                acc = btop + h + bottom;
            }
            0.0
        });
        Some((block_x + col_x[ci], by + y))
    }

    /// Click on an overlaid control (table row/column buttons).
    pub fn deco_click(&mut self, block_index: i32, payload: &str, ui: &AppWindow) {
        let src = self.ed.source();
        let parsed = self.ed.ctx.parsed.clone();
        // the buttons only exist on the ACTIVE table, so if the passed index no
        // longer points at a table (edits shift block indices), fall back to
        // the caret's block
        let mut bi = block_index as usize;
        if bi >= parsed.blocks.len() || !matches!(parsed.blocks[bi].kind, BlockKind::Table { .. }) {
            // edits shift block indices: fall back to the caret's block if it
            // is a table, else the table block nearest the clicked index
            let cb = parsed.block_index_for_offset(self.ed.sel.head);
            if matches!(parsed.blocks.get(cb).map(|b| &b.kind), Some(BlockKind::Table { .. })) {
                bi = cb;
            } else if let Some(orig) = parsed.blocks.get(block_index as usize) {
                let orig_start = orig.range.start;
                if let Some(t) = parsed
                    .blocks
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| matches!(b.kind, BlockKind::Table { .. }))
                    .min_by_key(|(_, b)| (b.range.start as i64 - orig_start as i64).abs())
                    .map(|(i, _)| i)
                {
                    bi = t;
                }
            }
        }
        if bi >= parsed.blocks.len() {
            return;
        }
        let block = parsed.blocks[bi].clone();
        if !matches!(block.kind, BlockKind::Table { .. }) {
            return;
        }
        let Some(grid) = slint_markdown_core::table::parse_table(&src, &block) else { return };
        if let Some((op, arg)) = payload.split_once(':') {
            if let Ok(v) = arg.parse::<usize>() {
                match op {
                    "row-del" => {
                        if let Some(cell) = grid.rows.get(v).and_then(|r| r.first()) {
                            self.ed.sel = Selection::caret(cell.content.start);
                            self.ed.table_remove_row();
                        }
                    }
                    "col-del" => {
                        if let Some(cell) = grid.rows.first().and_then(|r| r.get(v)) {
                            self.ed.sel = Selection::caret(cell.content.start);
                            self.ed.table_remove_column();
                        }
                    }
                    _ => return,
                }
            }
        } else {
            match payload {
                "row-add" => self.ed.table_add_row(),
                "col-add" => self.ed.table_add_column(),
                _ => return,
            }
        }
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    /// Drag selection: x,y are CONTENT-absolute (the widget adds the block
    /// origin), so the drag can cross block boundaries — we hit-test against
    /// whichever block contains y (clamped to the document at the extremes).
    pub fn drag(&mut self, _block_index: i32, x: f32, y: f32, ui: &AppWindow) {
        // auto-scroll while the pointer hovers near the viewport edge (the
        // widget re-fires content-dragged on a timer while pressed, so this
        // keeps scrolling even when the mouse is stationary)
        let vp_y = ui.get_viewport_y() as f32;
        let vh = self.viewport_height(ui);
        let max_scroll = (ui.get_content_height() as f32 - vh).max(0.0);
        let edge = 36.0f32;
        let mut y = y;
        if max_scroll > 0.0 && y > vp_y + vh - edge {
            let step = (((y - (vp_y + vh - edge)) / edge).clamp(0.0, 1.0) * 28.0 + 8.0).min(max_scroll - vp_y).max(0.0);
            let new_vp = vp_y + step;
            ui.set_viewport_y(len(new_vp));
            y = new_vp + vh - edge;
            self.reproject(ui);
        } else if y < vp_y + edge && vp_y > 0.0 {
            let step = (((vp_y + edge - y) / edge).clamp(0.0, 1.0) * 28.0 + 8.0).min(vp_y);
            let new_vp = vp_y - step;
            ui.set_viewport_y(len(new_vp));
            y = new_vp + edge;
            self.reproject(ui);
        }
        let doc_end = self.ed.source().len();
        // image-resize drag: preview the new size (aspect kept), apply on release
        if let Some((cr, bw, bh, pcx, pcy)) = self.img_resize.clone() {
            // both axes track the pointer independently (clamped to the same
            // maxima the layout uses), so the corner drag grows AND shrinks
            let max_w = self.content_width.max(10.0);
            let max_h = self.font.size * 1.35 * 40.0;
            let nw = (bw + (x - pcx)).clamp(24.0, max_w);
            let nh = (bh + (y - pcy)).clamp(18.0, max_h);
            self.img_resize_preview = Some((cr.start, nw.round() as u32, nh.round() as u32));
            self.reproject(ui);
            return;
        }
        // column-resize drag: track the boundary position, apply on release
        if self.col_resize.is_some() {
            return;
        }
        let off = self.hit_at(x, y).unwrap_or(doc_end);
        // dragging a selection: show the drop caret at the target; the actual
        // move happens once on release (release_at)
        if let Some((src_range, _)) = self.drag_src.clone() {
            if off < src_range.start || off > src_range.end {
                self.dragged = true;
                self.ed.sel = Selection::caret(off);
                self.reproject(ui);
            }
            return;
        }
        self.ed.sel.head = off;
        self.reproject(ui);
    }

    /// Pointer release at content-absolute (cx, cy): if a drag-to-move was in
    /// progress, move the source selection to the release point (one undo
    /// step); if the pointer never moved, collapse the caret to the press
    /// point (plain click inside a selection).
    pub fn release_at(&mut self, cx: f32, cy: f32, ui: &AppWindow) {
        // image-resize drag finished: rewrite the construct with the new size,
        // using the exact construct range captured at press time (never a
        // rescan — URLs may contain ')' and reference-style images have none)
        if let Some((cr, _bw, _bh, pcx, pcy)) = self.img_resize.take() {
            let preview = self.img_resize_preview.take();
            if let Some((_, w, h)) = preview {
                if (cx - pcx).abs() > 2.0 || (cy - pcy).abs() > 2.0 {
                    self.ed.set_image_size(cr, w, h);
                }
            }
            self.reproject(ui);
            ui.invoke_editor_focus();
            return;
        }
        // column-resize drag finished: apply the new width of the column left
        // of the grabbed boundary (as padding spaces in every cell of it)
        if let Some((bi, ci, press_cx, bx)) = self.col_resize.take() {
            let new_bx = bx + (cx - press_cx);
            let src = self.ed.source();
            let parsed = self.ed.ctx.parsed.clone();
            let font = self.font.clone();
            let width = self.content_width;
            let caret = self.ed.sel.head;
            let wf = |b: &Block| block_layout_w(width, b);
            let block = parsed.blocks[bi].clone();
            let block_x = self.page_x() + block_x_for(&block);
            let grid = slint_markdown_core::table::parse_table(&src, &block);
            let tm = grid.as_ref().map(|g| measure_table(&mut self.eng, &src, &block, g, &font, block_layout_w(width, &block)));
            let chars = self.eng.with_all(&src, &parsed, &font, Some(caret), &wf, |layouts| {
                let _ = layouts;
                if slint_markdown_core::table::parse_table(&src, &block).is_none() {
                    return None;
                }
                let col_x = &tm.as_ref()?.col_x;
                let pad = font.size * 0.55 * 2.0;
                let char_w = font.size * 0.55;
                let w = (new_bx - (block_x + col_x[ci - 1]) - pad).max(char_w * 3.0 + pad);
                Some((((w - pad) / char_w) as usize).max(3))
            });
            if let Some(chars) = chars {
                // the op targets the caret's column: place the caret in the
                // column LEFT of the grabbed boundary (ci-1) directly — a
                // re-hit-test at the release point can land in the wrong
                // column when the drag overshoots the next boundary
                if let Some(grid) = slint_markdown_core::table::parse_table(&src, &block) {
                    if let Some(cell) = grid.rows.get(0).and_then(|row| row.get(ci.saturating_sub(1))) {
                        self.ed.sel = Selection::caret(cell.content.start);
                    }
                }
                self.ed.table_set_col_width(chars);
            }
            self.reproject(ui);
            ui.invoke_editor_focus();
            return;
        }
        if let Some((src_range, press_off)) = self.drag_src.take() {
            if self.dragged {
                let to = self.ed.sel.head.min(self.ed.source().len());
                if to < src_range.start || to > src_range.end {
                    self.ed.move_range(src_range.clone(), to);
                } else {
                    // dropped back onto itself: restore the selection
                    self.ed.sel = Selection::range(src_range.start, src_range.end);
                }
            } else if !self.drag_fresh {
                // plain click inside an existing selection: collapse the caret
                self.ed.sel = Selection::caret(press_off);
            }
            // (drag_fresh: a fresh image click keeps its selection)
            self.dragged = false;
            self.drag_fresh = false;
            self.reproject(ui);
            ui.invoke_editor_focus();
        }
    }

    /// Double-click: place the caret, then select the word under it.
    pub fn double_click(&mut self, block_index: i32, x: f32, y: f32, ui: &AppWindow) {
        // legacy block-relative entry point (test hook): convert to content coords
        let blocks = ui.get_blocks();
        for b in blocks.iter() {
            if b.index == block_index {
                let cx = b.x as f32 + x;
                let cy = b.y as f32 + y;
                self.double_click_at(cx, cy, ui);
                return;
            }
        }
    }

    /// Scrollbar thumb drag: dy is the thumb's pixel movement within a track of
    /// `track_h` px with a thumb of `thumb_h` px — map linearly to scroll range.
    pub fn scroll_thumb_dragged(&mut self, dy: f32, track_h: f32, thumb_h: f32, ui: &AppWindow) {
        let vp_h = self.viewport_height(ui);
        let max_scroll = (ui.get_content_height() as f32 - vp_h).max(0.0);
        let denom = (track_h - thumb_h).max(1.0);
        let cur = ui.get_viewport_y() as f32;
        let new = (cur + dy * max_scroll / denom).clamp(0.0, max_scroll);
        ui.set_viewport_y(len(new));
        self.reproject(ui);
        ui.set_viewport_y(len(new)); // thumb drag is a pure scroll, not caret-clamped
    }

    /// Click on the scrollbar track: page up/down.
    pub fn scroll_page(&mut self, up: bool, ui: &AppWindow) {
        let vp_h = self.viewport_height(ui);
        let max_scroll = (ui.get_content_height() as f32 - vp_h).max(0.0);
        let cur = ui.get_viewport_y() as f32;
        let new = if up {
            (cur - vp_h * 0.9).max(0.0)
        } else {
            (cur + vp_h * 0.9).min(max_scroll)
        };
        ui.set_viewport_y(len(new));
        self.reproject(ui);
        ui.set_viewport_y(len(new)); // track click is a pure scroll too
    }

    /// Zoom the editor font (Ctrl +/- , Ctrl+Shift+0 resets, toolbar A-/A+/A0).
    pub fn zoom(&mut self, factor: f32, ui: &AppWindow) {
        let size = (self.font.size * factor).clamp(9.0, 34.0);
        if (size - self.font.size).abs() < 0.01 {
            return;
        }
        self.font.size = size;
        self.eng.invalidate();
        self.reproject(ui);
    }

    pub fn zoom_reset(&mut self, ui: &AppWindow) {
        self.font.size = 14.0;
        self.eng.invalidate();
        self.reproject(ui);
    }

    /// Mouse wheel over the viewport: scroll `viewport-y` (clamped).
    pub fn scroll(&mut self, delta_y: f32, ui: &AppWindow) {
        self.ctx_dismiss(ui);
        // winit reports wheel deltas in logical pixels with POSITIVE delta_y
        // for wheel-up (scroll towards the document start), so viewport-y
        // moves opposite to the wheel: wheel up -> see earlier content
        let max_scroll = (ui.get_content_height() as f32 - self.viewport_height(ui)).max(0.0);
        let vp = (ui.get_viewport_y() as f32 - delta_y).clamp(0.0, max_scroll);
        ui.set_viewport_y(len(vp));
        self.reproject(ui); // re-cull the visible block window
        ui.set_viewport_y(len(vp)); // a pure scroll must not be caret-clamped back
    }

    pub fn link_popup_applied(&mut self, url: &str, ui: &AppWindow) {
        if let Some((_, construct, _, _)) = self.ed.link_at_caret() {
            self.ed.set_link_url(&construct, url);
        }
        self.link_dismissed = None;
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    pub fn link_popup_alt_applied(&mut self, alt: &str, ui: &AppWindow) {
        if let Some((kind, construct, _, _)) = self.ed.link_at_caret() {
            if kind == slint_markdown_core::model::MarkerKind::Image {
                self.ed.set_construct_alt(&construct, alt);
            }
        }
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    pub fn link_popup_removed(&mut self, ui: &AppWindow) {
        if let Some((_, construct, _, _)) = self.ed.link_at_caret() {
            self.ed.remove_link(&construct);
        }
        self.link_dismissed = None;
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    pub fn link_popup_dismissed(&mut self, ui: &AppWindow) {
        if let Some((_, construct, _, _)) = self.ed.link_at_caret() {
            self.link_dismissed = Some(construct);
        }
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    // ------------------------------------------------------------------
    // Right-click context menu
    // ------------------------------------------------------------------

    /// Right-click at content-absolute (cx, cy): open the context menu. Like
    /// web editors, a right-click outside the current selection moves the
    /// caret there; a right-click inside a selection keeps it (so Cut/Copy
    /// act on the selection).
    pub fn ctx_open_at(&mut self, cx: f32, cy: f32, ui: &AppWindow) {
        let src = self.ed.source();
        let off = self.hit_at(cx, cy).unwrap_or_else(|| self.ed.source().len());
        let sel = self.ed.sel;
        if sel.start() == sel.end() || off < sel.start() || off > sel.end() {
            self.ed.sel = Selection::caret(off);
        }
        let has_sel = self.ed.sel.start() != self.ed.sel.end();
        let in_link = self.ed.link_at_caret().is_some();
        let in_table = slint_markdown_core::ops::in_table(&self.ed.ctx, self.ed.sel.head).is_some();
        let item = |text: &str, action: &str, enabled: bool| MdMenuItem {
            text: slint::SharedString::from(text),
            action: slint::SharedString::from(action),
            enabled,
            separator: false,
        };
        let sep = || MdMenuItem {
            text: slint::SharedString::new(),
            action: slint::SharedString::new(),
            enabled: false,
            separator: true,
        };
        let mut items = vec![
            item("Cut", "cut", has_sel),
            item("Copy", "copy", has_sel),
            item("Paste", "paste", true),
            sep(),
            item("Bold", "bold", true),
            item("Italic", "italic", true),
            item("Strikethrough", "strike", true),
            item("Inline code", "code", true),
            item("Link…", "link", true),
            sep(),
        ];
        // spellcheck: right-click on a misspelled word offers replacements
        #[cfg(windows)]
        {
            let off = self.ed.sel.head;
            if let Some(r) = self.spell_ranges.iter().find(|r| r.start <= off && off <= r.end).cloned() {
                let word = src.get(r.clone()).unwrap_or("").to_string();
                if !word.is_empty() && !self.spell_ignored.iter().any(|w| *w == word) {
                    let sugg = crate::spell::suggest(&word);
                    self.spell_menu = sugg.iter().map(|s| (r.clone(), s.clone())).collect();
                    let mut head: Vec<MdMenuItem> = self
                        .spell_menu
                        .iter()
                        .enumerate()
                        .map(|(i, (_, s))| {
                            item(&format!("Replace with \u{201c}{s}\u{201d}"), &format!("spellrep:{i}"), true)
                        })
                        .collect();
                    if !head.is_empty() {
                        head.push(item("Add to dictionary", "spellignore", true));
                        head.push(sep());
                        items.splice(0..0, head);
                    }
                }
            }
        }
        if in_link {
            let is_img = self
                .ed
                .link_at_caret()
                .map(|(k, _, _, _)| k == slint_markdown_core::model::MarkerKind::Image)
                .unwrap_or(false);
            items.push(item(if is_img { "Remove image" } else { "Remove link" }, "rmlink", true));
            items.push(sep());
        }
        items.push(item("Select all", "select-all", true));
        items.push(sep());
        items.push(item("Move line up", "move-up", true));
        items.push(item("Move line down", "move-down", true));
        items.push(item("Duplicate line", "dup-line", true));
        items.push(item("Delete line", "del-line", true));
        if in_table {
            items.push(sep());
            items.push(item("Add row below", "row-add", true));
            items.push(item("Remove row", "row-del", true));
            items.push(item("Add column right", "col-add", true));
            items.push(item("Remove column", "col-del", true));
            items.push(sep());
            items.push(item("Align column left", "align-left", true));
            items.push(item("Align column center", "align-center", true));
            items.push(item("Align column right", "align-right", true));
            items.push(item("Align column default", "align-none", true));
            items.push(item("Delete table", "deltable", true));
        }
        items.push(sep());
        items.push(item("Copy as HTML", "copy-html", true));
        items.push(item("Export HTML…", "export-html", true));
        items.push(sep());
        items.push(item("Page: small", "page-s", true));
        items.push(item("Page: medium", "page-m", true));
        items.push(item("Page: large", "page-l", true));
        items.push(item("Page: full width", "page-full", true));
        self.ctx_visible = true;
        ui.set_editor_ctx_items(slint::ModelRc::new(slint::VecModel::from(items)));
        ui.set_editor_ctx_x(len(cx));
        ui.set_editor_ctx_y(len(cy));
        ui.set_editor_ctx_visible(true);
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    /// A context-menu item was clicked: run its action and close the menu.
    pub fn ctx_action(&mut self, name: &str, ui: &AppWindow) {
        self.ctx_visible = false;
        ui.set_editor_ctx_visible(false);
        match name {
            "rmlink" => {
                self.link_popup_removed(ui);
                return;
            }
            "spellignore" => {
                // add the misspelled word under the caret to the user
                // dictionary (persisted via bench.conf, like web editors)
                let off = self.ed.sel.head;
                if let Some(r) = self.spell_ranges.iter().find(|r| r.start <= off && off <= r.end).cloned() {
                    let src = self.ed.source();
                    if let Some(w) = src.get(r.clone()).map(|t| t.to_string()) {
                        if !w.contains(',') && w.chars().count() <= 64 && !self.spell_ignored.contains(&w) {
                            self.spell_ignored.push(w);
                            // keep the dictionary bounded
                            if self.spell_ignored.len() > 500 {
                                self.spell_ignored.remove(0);
                            }
                        }
                        self.spell_ranges.retain(|x| *x != r);
                    }
                }
                self.reproject(ui);
            }
            other => {
                if let Some(idx) = other.strip_prefix("spellrep:").and_then(|s| s.parse::<usize>().ok()) {
                    if let Some((r, text)) = self.spell_menu.get(idx).cloned() {
                        self.ed.sel = Selection::range(r.start, r.end);
                        let t = text.clone();
                        self.ed.insert_text(&t);
                        self.reproject(ui);
                    }
                } else {
                    self.action(other, ui);
                }
            }
        }
        ui.invoke_editor_focus();
    }

    pub fn ctx_dismiss(&mut self, ui: &AppWindow) {
        if self.ctx_visible {
            self.ctx_visible = false;
            ui.set_editor_ctx_visible(false);
        }
    }

    // ------------------------------------------------------------------
    // Find & replace bar
    // ------------------------------------------------------------------

    pub fn find_open_bar(&mut self, ui: &AppWindow) {
        self.find_goto = false;
        self.find_open = true;
        // pre-fill the query with the current selection (single line only)
        let sel = self.ed.sel;
        if sel.start() != sel.end() {
            let s = self.ed.source();
            let t = &s[sel.start()..sel.end()];
            if !t.contains('\n') && t.chars().count() <= 200 {
                self.find_query = t.to_string();
                self.find_idx = 0;
            }
        }
        self.reproject(ui);
        // jump to the match nearest the caret
        if !self.find_matches.is_empty() {
            let caret = self.ed.sel.head;
            let mut best = 0usize;
            for (i, m) in self.find_matches.iter().enumerate() {
                if m.end <= caret {
                    best = i;
                } else {
                    best = i;
                    break;
                }
            }
            self.find_idx = best;
            let m = self.find_matches[best].clone();
            self.ed.sel = Selection::range(m.start, m.end);
            self.reproject(ui);
        }
        ui.invoke_editor_focus_find();
    }

    /// Ctrl+G: the find bar becomes a "go to line" input.
    pub fn find_open_goto(&mut self, ui: &AppWindow) {
        self.find_goto = true;
        self.find_open = true;
        self.find_query.clear();
        self.find_matches.clear();
        self.find_idx = 0;
        self.reproject(ui);
        ui.invoke_editor_focus_find();
    }

    pub fn find_set_query(&mut self, q: &str, ui: &AppWindow) {
        if self.find_query == q {
            return;
        }
        self.find_query = q.to_string();
        self.find_idx = 0;
        self.reproject(ui);
        if !self.find_matches.is_empty() && !self.find_goto {
            let caret = self.ed.sel.head;
            let mut best = 0usize;
            for (i, m) in self.find_matches.iter().enumerate() {
                if m.end <= caret {
                    best = i;
                } else {
                    best = i;
                    break;
                }
            }
            self.find_idx = best;
            let m = self.find_matches[best].clone();
            self.ed.sel = Selection::range(m.start, m.end);
            self.reproject(ui);
        }
    }

    /// Step to the next/previous match (wrapping) and select it.
    pub fn find_step(&mut self, prev: bool, ui: &AppWindow) {
        if !self.find_open {
            return;
        }
        // go-to-line mode (Ctrl+G): Enter jumps to the queried line
        if self.find_goto {
            if let Ok(n) = self.find_query.trim().parse::<usize>() {
                if n >= 1 {
                    let src = self.ed.source();
                    let total = src.matches('\n').count() + 1;
                    let n = n.min(total);
                    let off = src
                        .split('\n')
                        .take(n - 1)
                        .map(|l| l.len() + 1)
                        .sum::<usize>();
                    self.ed.sel = Selection::caret(off.min(src.len()));
                    self.reproject(ui);
                    ui.invoke_editor_focus();
                }
            }
            return;
        }
        if self.find_matches.is_empty() {
            return;
        }
        let n = self.find_matches.len();
        if prev {
            self.find_idx = (self.find_idx + n - 1) % n;
        } else {
            self.find_idx = (self.find_idx + 1) % n;
        }
        let m = self.find_matches[self.find_idx].clone();
        self.ed.sel = Selection::range(m.start, m.end);
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    /// Replace the current match with `text`, then advance to the next.
    pub fn find_replace(&mut self, text: &str, ui: &AppWindow) {
        if !self.find_open || self.find_query.is_empty() || self.find_matches.is_empty() {
            return;
        }
        let m = self.find_matches[self.find_idx.min(self.find_matches.len() - 1)].clone();
        self.ed.replace_range(&m, text);
        self.reproject(ui); // recomputes matches after the edit
        if !self.find_matches.is_empty() {
            if self.find_idx >= self.find_matches.len() {
                self.find_idx = self.find_matches.len() - 1;
            }
            let m2 = self.find_matches[self.find_idx].clone();
            self.ed.sel = Selection::range(m2.start, m2.end);
        }
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    /// Replace every match of the query with `text`.
    pub fn find_replace_all(&mut self, text: &str, ui: &AppWindow) {
        if !self.find_open || self.find_query.is_empty() {
            return;
        }
        let q = self.find_query.clone();
        self.ed.replace_all(&q, text);
        self.find_matches.clear();
        self.find_idx = 0;
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    pub fn find_close(&mut self, ui: &AppWindow) {
        self.find_open = false;
        self.find_goto = false;
        self.find_matches.clear();
        self.find_idx = 0;
        self.reproject(ui);
        ui.invoke_editor_focus();
    }

    pub fn action(&mut self, name: &str, ui: &AppWindow) {
        match name {
            "cut" | "copy" => {
                // same semantics as Ctrl+X / Ctrl+C: the raw Markdown source
                // of the selection goes on the clipboard
                let sel = self.ed.sel;
                if sel.start() != sel.end() {
                    let s = self.ed.source();
                    clipboard_set(ui, &s[sel.start()..sel.end()]);
                    if name == "cut" {
                        self.ed
                            .apply(Some(slint_markdown_core::undo::keys::DELETE_BACKWARD), |d, s2, _ctx| {
                                slint_markdown_core::ops::delete_selection(d, s2, _ctx);
                            });
                        self.reproject(ui);
                    }
                }
            }
            "paste" => {
                if let Some(t) = clipboard_get(ui) {
                    if !t.is_empty() {
                        if !self.paste_url_over_selection(&t) {
                            self.ed.insert_text(&t);
                        }
                        self.reproject(ui);
                    }
                }
            }
            "bold" => self.ed.toggle_strong(),
            "italic" => self.ed.toggle_emphasis(),
            "strike" => self.ed.toggle_strikethrough(),
            "code" => self.ed.toggle_inline_code(),
            "link" => {
                // with a selection, wrap with an empty URL so the link popup
                // opens immediately for entering the target
                if self.ed.sel.start() != self.ed.sel.end() {
                    self.ed.toggle_link("");
                } else {
                    self.ed.toggle_link("https://");
                }
            }
            "image" => self.ed.toggle_image(),
            "h1" => self.ed.set_heading(1),
            "h2" => self.ed.set_heading(2),
            "h3" => self.ed.set_heading(3),
            "h4" => self.ed.set_heading(4),
            "h5" => self.ed.set_heading(5),
            "h6" => self.ed.set_heading(6),
            "para" => self.ed.set_heading(0),
            "cycleh" => self.ed.cycle_heading(),
            "bullet" => self.ed.toggle_bullet_list(),
            "ordered" => self.ed.toggle_ordered_list(),
            "task" => self.ed.toggle_task_list(),
            "quote" => self.ed.toggle_quote(),
            "rule" => self.ed.insert_rule(),
            "fence" => self.ed.insert_code_fence(""),
            "table" => self.ed.insert_table(2, 3),
            "undo" => {
                self.ed.undo();
            }
            "redo" => {
                self.ed.redo();
            }
            "save" => {
                // cannot invoke the save callback here: action() runs while
                // the wiring holds the RefCell borrow, so the handler's
                // try_borrow would fail — defer to after the borrow drops
                self.pending_save.set(true);
            }
            "new" => {
                // Ctrl+N: fresh empty document (placeholder shows), undo
                // history cleared, dirty flag cleared; the wiring resets the
                // window title + save path via pending_new
                self.ed = slint_markdown_core::Editor::new("");
                self.ed.sel = slint_markdown_core::doc::Selection::caret(0);
                self.mark_clean();
                self.pending_new.set(true);
                self.reproject(ui);
            }
            "export-html" => {
                // same deferred-callback pattern as save
                self.pending_export.set(true);
            }
            "copy-html" => {
                // export the whole document as standalone HTML to the
                // clipboard (theme-matched), like "copy as HTML" in web editors
                let src = self.ed.source();
                let html = slint_markdown_core::html::render_html_ext(&src, ui.get_dark());
                clipboard_set(ui, &html);
            }
            "page-s" => self.set_page_mode(0),
            "page-m" => self.set_page_mode(1),
            "page-l" => self.set_page_mode(2),
            "page-full" => self.set_page_mode(3),
            "move-up" => self.ed.move_line(true),
            "move-down" => self.ed.move_line(false),
            "dup-line" => self.ed.duplicate_line(),
            "del-line" => self.ed.delete_line(),
            "deltable" => self.ed.table_remove(),
            "row-add" => self.ed.table_add_row(),
            "row-del" => self.ed.table_remove_row(),
            "col-add" => self.ed.table_add_column(),
            "col-del" => self.ed.table_remove_column(),
            "align-left" => self.ed.table_set_align(slint_markdown_core::model::ColumnAlign::Left),
            "align-center" => self.ed.table_set_align(slint_markdown_core::model::ColumnAlign::Center),
            "align-right" => self.ed.table_set_align(slint_markdown_core::model::ColumnAlign::Right),
            "align-none" => self.ed.table_set_align(slint_markdown_core::model::ColumnAlign::None),
            "select-all" => self.ed.select_all(),
            "zoom-in" => self.zoom(1.15, ui),
            "zoom-out" => self.zoom(1.0 / 1.15, ui),
            "zoom-reset" => self.zoom_reset(ui),
            _ => {}
        }
        self.reproject(ui);
        ui.invoke_editor_focus();
    }
}

// ---------------------------------------------------------------------------
// Block painting
// ---------------------------------------------------------------------------

/// Column geometry for the grid rendering of a table: (col widths, col x
/// offsets, total width), in block-local coordinates.
fn grid_columns(grid: &slint_markdown_core::table::TableGrid, font: &FontSpec, max_w: f32) -> (Vec<f32>, Vec<f32>, f32) {
    let char_w = font.size * 0.55;
    let pad = char_w * 2.0;
    let ncols = grid.ncols();
    let mut col_w = vec![0f32; ncols];
    for row in &grid.rows {
        for (ci, cell) in row.iter().enumerate() {
            col_w[ci] = col_w[ci].max(cell.display_text().chars().count() as f32 * char_w + pad);
        }
    }
    clamp_columns(col_w, char_w, pad, max_w)
}

/// Clamp natural column widths to the available width: scale columns down
/// proportionally (min one narrow column), so a wide table never overflows
/// the page column.
fn clamp_columns(mut col_w: Vec<f32>, char_w: f32, pad: f32, max_w: f32) -> (Vec<f32>, Vec<f32>, f32) {
    let ncols = col_w.len();
    let total: f32 = col_w.iter().sum();
    if total > max_w && total > 0.0 {
        let min_w = 3.0 * char_w + pad;
        let avail = max_w - min_w * (ncols.saturating_sub(1)) as f32;
        if avail > min_w {
            let scale = avail / (total - min_w * (ncols.saturating_sub(1)) as f32);
            for w in col_w.iter_mut() {
                *w = min_w + (*w - min_w) * scale;
            }
        } else {
            // extremely narrow: equal narrow columns
            let w = (max_w / ncols as f32).max(10.0);
            for x in col_w.iter_mut() {
                *x = w;
            }
        }
    }
    let mut col_x = vec![0f32; ncols];
    let mut acc = 0.0f32;
    for ci in 0..ncols {
        col_x[ci] = acc;
        acc += col_w[ci];
    }
    (col_w, col_x, acc)
}

/// Measured table geometry + per-cell layouts for one table block. Column
/// widths come from actually laying out each cell unbounded and measuring
/// the painted runs, so bold/mono/wide glyphs are accounted for exactly
/// (no mid-word wraps in narrow auto columns).
struct TableMetrics {
    col_w: Vec<f32>,
    col_x: Vec<f32>,
    total_w: f32,
    cells: Vec<Vec<CellLayout>>,
}

fn measure_table(
    eng: &mut LayoutEngine,
    src: &str,
    block: &Block,
    grid: &slint_markdown_core::table::TableGrid,
    font: &FontSpec,
    max_w: f32,
) -> TableMetrics {
    let char_w = font.size * 0.55;
    let pad = char_w * 2.0;
    let ncols = grid.ncols();
    let mut col_w = vec![0f32; ncols];
    for row in &grid.rows {
        for (ci, cell) in row.iter().enumerate() {
            let (w, img_w) = eng.with_cell(src, block, &cell.content, 100000.0, font, |cbl, cb| {
                let tw = paint_runs_styled(cbl, cb, None).iter().map(|r| r.x + r.w).fold(0.0, f32::max);
                let iw = cbl.image_boxes.iter().map(|im| im.w).fold(0.0, f32::max);
                (tw, iw)
            });
            // padding spaces added by a column-resize count toward the
            // column width: each raw space beyond the canonical one-space
            // margin adds a char_w (trailing spaces are not laid out)
            let extra = (cell.raw.chars().count() as f32 - cell.text.chars().count() as f32 - 2.0).max(0.0);
            col_w[ci] = col_w[ci].max(w + pad + extra * char_w).max(img_w + pad);
        }
    }
    let (col_w, col_x, total_w) = clamp_columns(col_w, char_w, pad, max_w);
    let cells = layout_table_cells(eng, src, block, grid, &col_w, pad, font);
    TableMetrics { col_w, col_x, total_w, cells }
}

/// The block line that grid row `ri` renders on (row 0 = header = lines[0];
/// the delimiter occupies lines[1], so body row ri>=1 is lines[ri+1]).
fn table_row_line(block: &Block, ri: usize) -> Option<ByteRange> {
    let idx = if ri == 0 { 0 } else { ri + 1 };
    block.lines.get(idx).cloned()
}

/// Block-local y of grid row `ri`. Rows have variable heights when a cell
/// wraps (core stores them in `table_row_y`); fall back to the display
/// layout's line position otherwise.
fn table_row_y_of(bl: &slint_markdown_core::layout::BlockLayout, block: &Block, ri: usize) -> f32 {
    if let Some(ry) = bl.table_row_y.get(ri) {
        return *ry;
    }
    table_row_line(block, ri)
        .map(|l| bl.caret_rect(l.start, block.range.start).1)
        .unwrap_or(0.0)
}

/// Block-local height of grid row `ri` (distance to the next row's y).
fn table_row_h_of(bl: &slint_markdown_core::layout::BlockLayout, ri: usize) -> f32 {
    if !bl.table_row_y.is_empty() {
        let y = bl.table_row_y.get(ri).copied().unwrap_or(0.0);
        let next = bl.table_row_y.get(ri + 1).copied().unwrap_or(bl.height);
        return (next - y).max(bl.font.line_height);
    }
    bl.font.line_height
}

/// One table cell's own layout: inline styles applied, markers concealed.
/// Grid painting, caret and hit-testing all use these so they agree.
struct CellLayout {
    content: std::ops::Range<usize>,
    synth: Block,
    layout: slint_markdown_core::layout::BlockLayout,
    /// display width of the cell's content (for alignment offset)
    disp_w: f32,
}

fn layout_table_cells(
    eng: &mut slint_markdown_core::layout::LayoutEngine,
    src: &str,
    block: &Block,
    grid: &slint_markdown_core::table::TableGrid,
    col_w: &[f32],
    pad: f32,
    font: &FontSpec,
) -> Vec<Vec<CellLayout>> {
    grid.rows
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(ci, cell)| {
                    let cw = col_w.get(ci).copied().unwrap_or(80.0) - pad;
                    let synth = slint_markdown_core::layout::synth_cell_block(block, &cell.content);
                    let layout = eng.cell_layout(src, block, &cell.content, cw, font);
                    let disp_w = paint_runs_styled(&layout, &synth, None).iter().map(|r| r.x + r.w).fold(0.0, f32::max);
                    CellLayout { content: cell.content.clone(), synth, layout, disp_w }
                })
                .collect()
        })
        .collect()
}

fn cell_align_off(grid: &slint_markdown_core::table::TableGrid, ci: usize, disp_w: f32, cw: f32) -> f32 {
    match grid.alignments.get(ci) {
        Some(ColumnAlign::Right) => (cw - disp_w).max(0.0),
        Some(ColumnAlign::Center) => ((cw - disp_w) / 2.0).max(0.0),
        _ => 0.0,
    }
}

/// Block-local (x, y, h) of a source offset in grid coordinates — used for
/// the painted caret when the caret is inside a table.
fn table_x_at(
    block: &Block,
    bl: &slint_markdown_core::layout::BlockLayout,
    grid: &slint_markdown_core::table::TableGrid,
    col_w: &[f32],
    col_x: &[f32],
    pad: f32,
    cells: Option<&Vec<Vec<CellLayout>>>,
    off: usize,
    _bstart: usize,
) -> Option<(f32, f32, f32)> {
    let (ri, ci) = slint_markdown_core::table::cell_at(grid, off)?;
    let cx = *col_x.get(ci)?;
    let cw = *col_w.get(ci)?;
    let ly = table_row_y_of(bl, block, ri);
    let lh = table_row_h_of(bl, ri);
    let cd = cells?.get(ri)?.get(ci)?;
    let align_off = cell_align_off(grid, ci, cd.disp_w, cw - pad);
    // caret x/y within the cell come from the cell's OWN layout (markers
    // concealed), so they match the painted glyphs exactly — including the
    // second visual line when the cell content wraps
    let (ox, oy, _, _) = cd.layout.caret_rect(off, cd.content.start);
    Some((cx + pad / 2.0 + align_off + ox, ly + oy, lh))
}

/// Map a block-local grid-coordinate point (x, y) to a source offset.
fn table_hit(
    block: &Block,
    bl: &slint_markdown_core::layout::BlockLayout,
    grid: &slint_markdown_core::table::TableGrid,
    col_w: &[f32],
    col_x: &[f32],
    pad: f32,
    cells: Option<&Vec<Vec<CellLayout>>>,
    x: f32,
    y: f32,
    bstart: usize,
) -> Option<usize> {
    // find the grid row by y (variable row heights when cells wrap)
    let ri = if !bl.table_row_y.is_empty() {
        let mut found = None;
        for (i, ry) in bl.table_row_y.iter().enumerate() {
            let rh = bl.table_row_y.get(i + 1).copied().unwrap_or(bl.height) - ry;
            if y >= *ry && y < *ry + rh.max(bl.font.line_height) {
                found = Some(i);
                break;
            }
        }
        found?
    } else {
        let mut ri = 0usize;
        let mut found = None;
        for l in &block.lines {
            if l.start == grid.delimiter.start {
                continue;
            }
            let (_, ly, _, lh) = bl.caret_rect(l.start, bstart);
            if y >= ly && y <= ly + lh {
                found = Some(ri);
                break;
            }
            ri += 1;
        }
        found?
    };
    // find the column by x
    let ncols = col_x.len();
    let mut ci = ncols.saturating_sub(1);
    for c in 0..ncols {
        if x < col_x[c] + col_w[c] {
            ci = c;
            break;
        }
    }
    let cd = cells?.get(ri)?.get(ci)?;
    let align_off = cell_align_off(grid, ci, cd.disp_w, col_w[ci] - pad);
    let cell_disp_x = col_x[ci] + pad / 2.0 + align_off;
    let target = x - cell_disp_x;
    // hit-test within the cell's own layout, y relative to the row top
    let row_y = table_row_y_of(bl, block, ri);
    Some(cd.layout.hit(target.max(0.0), (y - row_y).max(0.0), cd.content.start))
}

fn tag_here(src: &str, block: &Block) -> bool {
    slint_markdown_core::model::detect_callout(src, block).is_some()
}

fn paint_block(
    src: &str,
    block: &Block,
    bl: &slint_markdown_core::layout::BlockLayout,
    block_x: f32,
    block_y: f32,
    layout_w: f32,
    active: bool,
    font: &FontSpec,
    pal: &Palette,
    sel: &slint_markdown_core::doc::Selection,
    tmet: Option<&TableMetrics>,
    img_preview: Option<(usize, u32, u32)>,
    callout_band_h: Option<f32>,
    callout_kind: Option<slint_markdown_core::model::CalloutKind>,
    // block-relative y window to paint (giant blocks: only the visible lines
    // become paint runs, instead of the whole 30k-line block)
    win: Option<(f32, f32)>,
) -> BlockPaint {
    let bstart = block.range.start;
    let mut runs: Vec<MdRun> = Vec::new();
    let mut images: Vec<MdImage> = Vec::new();
    for im in &bl.image_boxes {
        if let Some((y0, y1)) = win {
            if im.y + im.h < y0 || im.y > y1 {
                continue;
            }
        }
        if let Some(img) = slint_image_for(&im.url) {
            // the image's source construct: map the box's display offset back
            // to source and find the Image marker (or <img> tag) covering it
            let src_off = bstart + bl.disp_to_src.get(im.disp).copied().unwrap_or(0);
            let construct = block
                .markers
                .iter()
                .find(|m| {
                    let is_img = m.kind == slint_markdown_core::model::MarkerKind::Image
                        || (m.kind == slint_markdown_core::model::MarkerKind::Html
                            && slint_markdown_core::image::parse_img_tag(&src[m.range.clone()]).is_some());
                    is_img && m.construct.start <= src_off && src_off <= m.construct.end
                })
                .map(|m| m.construct.clone());
            let selected = construct
                .as_ref()
                .map(|c| sel.start() <= c.start && sel.end() >= c.end)
                .unwrap_or(false);
            // live preview size while a resize drag is in progress
            let (mut w, mut h) = (im.w, im.h);
            if let (Some((cs, pw, ph)), Some(c)) = (img_preview, construct.as_ref()) {
                if cs == c.start {
                    w = pw as f32;
                    h = ph as f32;
                }
            }
            images.push(MdImage {
                x: len(block_x + im.x),
                y: len(block_y + im.y),
                width: len(w),
                height: len(h),
                source: img,
                selected,
            });
        }
    }
    for r in paint_runs_styled(bl, block, win) {
        let st = &r.style;
        let color = if let Some((r, g, b)) = st.color {
            slint::Brush::from(slint::Color::from_rgb_u8(r, g, b))
        } else if st.link.is_some() || st.footnote.is_some() {
            pal.link.clone()
        } else if st.image.is_some() {
            pal.image.clone()
        } else if st.code || st.math {
            pal.code.clone()
        } else {
            if matches!(block.kind, BlockKind::Heading { .. }) { pal.heading.clone() } else { pal.text.clone() }
        };
        // footnote refs/labels are laid out by parley as a raised superscript
        // (0.62x size) — paint them the same way, or the full-size glyphs
        // overflow the run width and overlap the following text
        let (fs, fy) = if st.footnote.is_some() {
            (bl.font.size * 0.62, block_y + r.y - r.h * 0.22)
        } else if st.code || st.math {
            // parley lays code spans out at 0.92x — paint them the same
            (bl.font.size * 0.92, block_y + r.y)
        } else {
            (bl.font.size, block_y + r.y)
        };
        runs.push(MdRun {
            text: SharedString::from(r.text.as_str()),
            x: len(block_x + r.x),
            y: len(fy),
            width: len(r.w + 8.0), // pad so trailing glyphs are not clipped by the Text bounds
            height: len(r.h.max(1.0)),
            font_size: len(fs),
            font_weight: if st.bold { 700 } else { 400 },
            font_italic: st.italic,
            color,
            mono: r.mono,
            strike: st.strike,
            underline: st.link.is_some() || st.underline,
            src_start: bl.to_src(r.disp_range.start, bstart) as i32,
            src_end: bl.to_src(r.disp_range.end, bstart) as i32,
            clip_w: len(0.0),
        });
    }

    let mut decos: Vec<MdDeco> = Vec::new();
    let mut btns: Vec<MdBtn> = Vec::new();

    // block-level decorations
    match &block.kind {
        BlockKind::CodeBlock { lang, .. } => {
            // when the block is active, skip the fence bg so the active-band
            // highlight (painted underneath) stays visible, as on other blocks
            if !active {
                decos.push(MdDeco {
                    kind: SharedString::from("bg"),
                    x: len(block_x - 6.0),
                    y: len(block_y - 2.0),
                    width: len(layout_w + 12.0),
                    height: len(bl.height + 6.0),
                    text: SharedString::new(),
                    color: col(0, 0, 0),
                    bg: pal.fence_bg.clone(),
                    font_size: len(font.size),
                    font_weight: 400,
                    mono: false,
                });
            }
            // lang label only when the open fence is concealed (otherwise the
            // revealed ```lang line already shows it)
            let fence_concealed = matches!(&block.kind, BlockKind::CodeBlock { open_fence, .. } if bl.conceal.iter().any(|c| block.range.start + c.start <= open_fence.start && open_fence.end <= block.range.start + c.end));
            if !lang.is_empty() && fence_concealed {
                // cap the label so a long info string can't overflow across
                // the code content: truncate the text and clamp the box
                let lang_show: String = lang.chars().take(24).collect();
                let lw = lang_show.len() as f32 * 7.0;
                let lx = (block_x + layout_w - 8.0 - lw).max(block_x + 8.0);
                decos.push(MdDeco {
                    kind: SharedString::from("text"),
                    x: len(lx),
                    y: len(block_y - 1.0),
                    width: len(lw + 8.0),
                    height: len(font.line_height),
                    text: SharedString::from(lang_show.as_str()),
                    color: pal.fence_lang.clone(),
                    bg: Brush::default(),
                    font_size: len(font.size * 0.8),
                    font_weight: 400,
                    mono: true,
                });
            }
        }
        BlockKind::Rule { marker } => {
            // draw the rule line only when the "---" marker is concealed
            let concealed = bl.conceal.iter().any(|c| bstart + c.start <= marker.start && marker.end <= bstart + c.end);
            if concealed {
                let (_, y, _, h) = bl.caret_rect(marker.start, bstart);
                decos.push(MdDeco {
                    kind: SharedString::from("line"),
                    x: len(block_x),
                    y: len(block_y + y + h / 2.0),
                    width: len(layout_w),
                    height: len(1.0),
                    text: SharedString::new(),
                    color: pal.rule.clone(),
                    bg: Brush::default(),
                    font_size: len(font.size),
                    font_weight: 400,
                    mono: false,
                });
            }
        }
        BlockKind::Html => {
            // no WebView: the raw HTML is concealed, but paint a small muted
            // "html" chip so the block's presence is visible in the single
            // rendered surface (web editors render the HTML itself).
            // Exception: a block-level `<img>` renders as a real image box
            // (the layout emits it), so no chip there.
            let is_img = block.text(src).trim_start().to_ascii_lowercase().starts_with("<img");
            if !is_img {
            let (x, y, _, h) = bl.caret_rect(block.range.start, bstart);
            let label = "html";
            let chip_h = font.line_height * 0.85;
            let chip_w = label.len() as f32 * font.size * 0.5 + 10.0;
            let cy = block_y + y + (h - chip_h) / 2.0;
            decos.push(MdDeco {
                kind: SharedString::from("bg"),
                x: len(block_x + x),
                y: len(cy),
                width: len(chip_w),
                height: len(chip_h),
                text: SharedString::new(),
                color: pal.fence_lang.clone(),
                bg: pal.code_bg.clone(),
                font_size: len(font.size * 0.8),
                font_weight: 400,
                mono: false,
            });
            decos.push(MdDeco {
                kind: SharedString::from("text"),
                x: len(block_x + x + 5.0),
                y: len(cy),
                width: len(chip_w),
                height: len(chip_h),
                text: SharedString::from(label),
                color: pal.fence_lang.clone(),
                bg: Brush::default(),
                font_size: len(font.size * 0.8),
                font_weight: 400,
                mono: true,
            });
            }
        }
        BlockKind::ListItem { .. } => {
            // One bullet/number/checkbox per marked line in the left gutter
            // (nested items are lines inside the parent item block). When a
            // marker is visible (caret on that line), the run already shows
            // "- " / "1. " / "[ ]", so no deco is drawn for that line.
            for l in &block.lines {
                let le = if l.end > l.start && src.as_bytes().get(l.end - 1) == Some(&b'\n') {
                    l.end - 1
                } else {
                    l.end
                };
                let prefix = scan_line_prefix(src, l.start, le);
                let Some((mrange, kind, task)) = prefix.list_marker() else { continue };
                let concealed = bl.conceal.iter().any(|c| bstart + c.start <= mrange.start && mrange.end <= bstart + c.end);
                if !concealed {
                    continue;
                }
                let (mx, my, _, mh) = bl.caret_rect(mrange.start, bstart);
                let task_checked = task
                    .as_ref()
                    .map(|t| {
                        let s = &src[t.start..t.end];
                        s.starts_with("[x]") || s.starts_with("[X]")
                    })
                    .unwrap_or(false);
                let label = match &kind {
                    ListKind::Bullet => "•".to_string(),
                    ListKind::Ordered { .. } => {
                        // use the number written in the source marker
                        let digits: String = src[mrange.clone()].chars().take_while(|c| c.is_ascii_digit()).collect();
                        format!("{}.", digits)
                    }
                    ListKind::Task { .. } => {
                        let box_w = font.size * 0.9;
                        // checked: filled box + check mark; unchecked: hollow box
                        let (kind, bg) = if task_checked {
                            ("bar", pal.checkbox.clone())
                        } else {
                            ("box", pal.checkbox.clone())
                        };
                        decos.push(MdDeco {
                            kind: SharedString::from(kind),
                            x: len(block_x + mx - box_w - 3.0),
                            y: len(block_y + my + (mh - box_w) / 2.0),
                            width: len(box_w),
                            height: len(box_w),
                            text: SharedString::new(),
                            color: pal.checkbox.clone(),
                            bg, // "bar" decos paint with bg; "box" paints white with a border
                            font_size: len(font.size),
                            font_weight: 400,
                            mono: false,
                        });
                        if task_checked { "✓".to_string() } else { String::new() }
                    }
                };
                let w = label.chars().count() as f32 * font.size * 0.62;
                // the check mark sits on the filled box: paint it white
                let label_color = if matches!(kind, ListKind::Task { .. }) && task_checked {
                    pal.checkbox_check.clone()
                } else {
                    pal.bullet.clone()
                };
                if !label.is_empty() {
                    decos.push(MdDeco {
                        kind: SharedString::from("text"),
                        x: len(block_x + mx - w - 4.0),
                        y: len(block_y + my),
                        width: len(w + 6.0),
                        height: len(mh),
                        text: SharedString::from(label.as_str()),
                        color: label_color,
                        bg: Brush::default(),
                        font_size: len(font.size),
                        font_weight: 400,
                        mono: false,
                    });
                }
            }
        }
        BlockKind::Table { delimiter, .. } => {
            // The table is ALWAYS rendered as an aligned grid: pipes and the
            // delimiter row are always concealed, even with the caret inside
            // a cell (single-surface WYSIWYG — no raw pipes ever). When the
            // block is active, row/column controls are overlaid on the grid.
            if let Some(grid) = slint_markdown_core::table::parse_table(src, block) {
                let (col_w, col_x, total_w, cells): (Vec<f32>, Vec<f32>, f32, Option<&Vec<Vec<CellLayout>>>) = match tmet {
                    Some(tm) => (tm.col_w.clone(), tm.col_x.clone(), tm.total_w, Some(&tm.cells)),
                    None => {
                        let (a, b, c) = grid_columns(&grid, font, layout_w);
                        (a, b, c, None)
                    }
                };
                let char_w = font.size * 0.55;
                let pad = char_w * 2.0;
                let ncols = grid.ncols();

                runs.clear();
                let mut ri = 0usize;
                for l in &block.lines {
                    if l.start == delimiter.start {
                        continue; // delimiter row is concealed
                    }
                    let Some(row) = grid.rows.get(ri) else { break };
                    let is_header = ri == 0;
                    let row_cells = cells.and_then(|c| c.get(ri));
                    let row_idx = ri;
                    ri += 1;
                    let ly = table_row_y_of(bl, block, row_idx);
                    let lh = table_row_h_of(bl, row_idx);
                    for (ci, cell) in row.iter().enumerate() {
                        let cw = col_w[ci] - pad;
                        let cd = row_cells.and_then(|rc| rc.get(ci));
                        let (cruns, cell_disp_w): (Vec<slint_markdown_core::layout::RunGeom>, f32) = match cd {
                            Some(cd) => {
                                let rs = paint_runs_styled(&cd.layout, &cd.synth, None);
                                (rs, cd.disp_w)
                            }
                            None => (Vec::new(), 0.0),
                        };
                        let off = match grid.alignments.get(ci) {
                            Some(ColumnAlign::Right) => (cw - cell_disp_w).max(0.0),
                            Some(ColumnAlign::Center) => ((cw - cell_disp_w) / 2.0).max(0.0),
                            _ => 0.0,
                        };
                        let ox = block_x + col_x[ci] + pad / 2.0 + off;
                        // images inside a cell render as inline boxes at the cell
                        // origin (painted even when the cell has no text runs)
                        if let Some(cd) = cd {
                            for im in &cd.layout.image_boxes {
                                if let Some(img) = slint_image_for(&im.url) {
                                    let src_off = cd.content.start
                                        + cd.layout.disp_to_src.get(im.disp).copied().unwrap_or(0);
                                    let construct = block
                                        .markers
                                        .iter()
                                        .find(|m| {
                                            let is_img = m.kind == slint_markdown_core::model::MarkerKind::Image
                                                || (m.kind == slint_markdown_core::model::MarkerKind::Html
                                                    && slint_markdown_core::image::parse_img_tag(&src[m.range.clone()]).is_some());
                                            is_img && m.construct.start <= src_off && src_off <= m.construct.end
                                        })
                                        .map(|m| m.construct.clone());
                                    let mut w = im.w;
                                    let mut h = im.h;
                                    let mut selected = false;
                                    if let Some(c) = &construct {
                                        selected = sel.start() <= c.start && c.end <= sel.end();
                                        if let Some((cs, pw, ph)) = img_preview {
                                            if cs == c.start {
                                                w = pw as f32;
                                                h = ph as f32;
                                            }
                                        }
                                    }
                                    images.push(MdImage {
                                        x: len(ox + im.x),
                                        y: len(block_y + ly + im.y),
                                        width: len(w),
                                        height: len(h),
                                        source: img,
                                        selected,
                                    });
                                }
                            }
                        }
                        if cruns.is_empty() {
                            // empty cell: keep the caret placeable (zero-width run)
                            if cell.content.start >= cell.content.end {
                                runs.push(MdRun {
                                    text: SharedString::new(),
                                    x: len(ox),
                                    y: len(block_y + ly),
                                    width: len(1.0),
                                    height: len(lh),
                                    font_size: len(font.size),
                                    font_weight: if is_header { 700 } else { 400 },
                                    font_italic: false,
                                    color: pal.text.clone(),
                                    mono: false,
                                    strike: false,
                                    underline: false,
                                    src_start: cell.content.start as i32,
                                    src_end: cell.content.end as i32,
                                    clip_w: len(col_w[ci]),
                                });
                            }
                            continue;
                        }
                        for r in &cruns {
                            let st = &r.style;
                            let color = if let Some((r, g, b)) = st.color {
                                slint::Brush::from(slint::Color::from_rgb_u8(r, g, b))
                            } else if st.link.is_some() || st.footnote.is_some() {
                                pal.link.clone()
                            } else if st.image.is_some() {
                                pal.image.clone()
                            } else if st.code || st.math {
                                pal.code.clone()
                            } else {
                                pal.text.clone()
                            };
                            let (ss, se) = match cd {
                                Some(cd) => (
                                    cd.layout.to_src(r.disp_range.start, cd.content.start) as i32,
                                    cd.layout.to_src(r.disp_range.end, cd.content.start) as i32,
                                ),
                                None => (cell.content.start as i32, cell.content.end as i32),
                            };
                            let (fs, fy) = if st.footnote.is_some() {
                                (font.size * 0.62, block_y + ly + r.y - r.h * 0.22)
                            } else if st.code || st.math {
                                (font.size * 0.92, block_y + ly + r.y)
                            } else {
                                (font.size, block_y + ly + r.y)
                            };
                            runs.push(MdRun {
                                text: SharedString::from(r.text.as_str()),
                                x: len(ox + r.x),
                                y: len(fy),
                                width: len(r.w + 8.0),
                                height: len(r.h.max(1.0)),
                                font_size: len(fs),
                                font_weight: if st.bold || is_header { 700 } else { 400 },
                                font_italic: st.italic,
                                color,
                                mono: r.mono,
                                strike: st.strike,
                                underline: st.link.is_some() || st.underline,
                                src_start: ss,
                                src_end: se,
                                clip_w: len(col_w[ci]),
                            });
                        }
                        // code/math span bg inside this cell, measured in the
                        // cell's OWN layout so it lands on the right glyphs
                        if let Some(cd) = cd {
                            for sp in &cd.synth.inlines {
                                if sp.style.code || sp.style.math {
                                    let (x, y, _, h) = cd.layout.caret_rect(sp.range.start, cd.content.start);
                                    let (x2, _, _, _) = cd.layout.caret_rect(sp.range.end, cd.content.start);
                                    decos.push(MdDeco {
                                        kind: SharedString::from("bg"),
                                        x: len(ox + x - 2.0),
                                        y: len(block_y + ly + y),
                                        width: len((x2 - x) + 4.0),
                                        height: len(h),
                                        text: SharedString::new(),
                                        color: col(0, 0, 0),
                                        bg: pal.code_bg.clone(),
                                        font_size: len(font.size),
                                        font_weight: 400,
                                        mono: false,
                                    });
                                }
                            }
                        }
                    }
                }
                // vertical grid lines at column boundaries
                for ci in 0..=ncols {
                    let gx = if ci < ncols { col_x[ci] } else { total_w };
                    decos.push(MdDeco {
                        kind: SharedString::from("line"),
                        x: len(block_x + gx),
                        y: len(block_y),
                        width: len(1.0),
                        height: len(bl.height),
                        text: SharedString::new(),
                        color: pal.grid.clone(),
                        bg: Brush::default(),
                        font_size: len(font.size),
                        font_weight: 400,
                        mono: false,
                    });
                }
                // horizontal lines at the top of every row (top border + separators)
                {
                    let mut ri = 0usize;
                    for l in &block.lines {
                        if l.start == delimiter.start {
                            continue;
                        }
                        let ly = table_row_y_of(bl, block, ri);
                        ri += 1;
                        decos.push(MdDeco {
                        kind: SharedString::from("line"),
                        x: len(block_x),
                        y: len(block_y + ly),
                        width: len(total_w),
                        height: len(1.0),
                        text: SharedString::new(),
                        color: pal.grid.clone(),
                        bg: Brush::default(),
                        font_size: len(font.size),
                        font_weight: 400,
                        mono: false,
                    });
                    }
                }
                // overlaid row/column controls, only while the caret is in this table
                if active {
                    let bsz = 16.0f32;
                    let row_btn_x = block_x + total_w + 4.0;
                    // the header row (ri == 0) gets no × button — it cannot be
                    // removed; the whole table is deleted via the ctx menu
                    for ri in 1..grid.rows.len() {
                        let ly = table_row_y_of(bl, block, ri);
                        let lh = table_row_h_of(bl, ri);
                        btns.push(MdBtn {
                            x: len(row_btn_x),
                            y: len(block_y + ly + (lh - bsz) / 2.0),
                            width: len(bsz),
                            height: len(bsz),
                            label: SharedString::from("×"),
                            payload: SharedString::from(format!("row-del:{ri}")),
                        });
                    }
                    // column delete buttons along the top edge (or the bottom
                    // edge when there is no room above the block)
                    let col_btn_y = if block_y - bsz - 3.0 >= 2.0 {
                        block_y - bsz - 3.0
                    } else {
                        block_y + bl.height + 3.0
                    };
                    for ci in 0..ncols {
                        btns.push(MdBtn {
                            x: len(block_x + col_x[ci] + col_w[ci] / 2.0 - bsz / 2.0),
                            y: len(col_btn_y),
                            width: len(bsz),
                            height: len(bsz),
                            label: SharedString::from("×"),
                            payload: SharedString::from(format!("col-del:{ci}")),
                        });
                    }
                    // add row / add column at the bottom-right corner
                    let add_y = block_y + bl.height + 3.0;
                    btns.push(MdBtn {
                        x: len(row_btn_x),
                        y: len(add_y),
                        width: len(bsz),
                        height: len(bsz),
                        label: SharedString::from("+R"),
                        payload: SharedString::from("row-add"),
                    });
                    btns.push(MdBtn {
                        x: len(row_btn_x + bsz + 3.0),
                        y: len(add_y),
                        width: len(bsz),
                        height: len(bsz),
                        label: SharedString::from("+C"),
                        payload: SharedString::from("col-add"),
                    });
                }
            }
        }
        _ => {}
    }

    // GitHub-style callout: `> [!NOTE]` … — colored background band behind the
    // whole block, the quote bar recolored to the accent, and a bold label on
    // the (concealed) tag line
    // this block is a callout tag line? then paint band + label; body blocks
    // of the same callout only inherit the accent for their quote bar
    let tag = slint_markdown_core::model::detect_callout(src, block);
    let callout = tag.as_ref().map(|(k, _)| *k).or(callout_kind);
    let margin_x = block_x - block_x_for(block);
    if let (Some((ck, _tag)), Some(_)) = (&tag, callout) {
        let accent = pal.callout_accent(*ck);
        let band_x = margin_x + PAD_LEFT - 8.0;
        let band_w = (block_x + layout_w) - band_x;
        let band_h = callout_band_h.unwrap_or(bl.height) + 4.0;
        decos.push(MdDeco {
            kind: SharedString::from("bg"),
            x: len(band_x),
            y: len(block_y - 2.0),
            width: len(band_w),
            height: len(band_h),
            text: SharedString::new(),
            color: accent.clone(),
            bg: Brush::from(accent.color().with_alpha(0.10)),
            font_size: len(font.size),
            font_weight: 400,
            mono: false,
        });
        // label on the first (tag) line — only when the tag is alone on the
        // line, otherwise it would overlap the trailing text run
        let tag_alone = block.lines.first().map(|fl| {
            let le = if fl.end > fl.start && matches!(src.as_bytes().get(fl.end - 1), Some(b'\n') | Some(b'\r')) {
                fl.end - 1
            } else {
                fl.end
            };
            src[_tag.end..le].trim().is_empty()
        }).unwrap_or(false);
        if tag_alone {
            decos.push(MdDeco {
                kind: SharedString::from("text"),
                x: len(block_x),
                y: len(block_y),
                width: len(layout_w),
                height: len(bl.height),
                text: SharedString::from(ck.label()),
                color: accent.clone(),
                bg: Brush::default(),
                font_size: len(font.size * 1.05),
                font_weight: 700,
                mono: false,
            });
        }
    }

    // quote bars (one per container level); the left margin of the page
    // column (page_x + PAD_LEFT) keeps them aligned when the page is centered
    for qi in 0..block.containers.iter().filter(|c| **c == Container::Quote).count() {
        let bar_color = match callout {
            Some(ck) => pal.callout_accent(ck),
            None => pal.quote_bar.clone(),
        };
        decos.push(MdDeco {
            kind: SharedString::from("bar"),
            x: len(margin_x + PAD_LEFT + qi as f32 * INDENT_PX - 8.0),
            y: len(block_y),
            width: len(3.0),
            height: len(bl.height),
            text: SharedString::new(),
            color: bar_color.clone(),
            bg: bar_color,
            font_size: len(font.size),
            font_weight: 400,
            mono: false,
        });
    }

    // code-span backgrounds
    for r in &runs {
        if r.mono && !r.text.is_empty() {
            // detect code style via color? better: recompute — use src range check
        }
    }
    // code span bg from inline spans (tables paint these per-cell instead —
    // the block-level layout conceals the pipes, so its coords don't match
    // the grid cells)
    if !matches!(block.kind, BlockKind::Table { .. }) {
    for sp in &block.inlines {
        if sp.style.code || sp.style.math {
            let (x, y, _, h) = bl.caret_rect(sp.range.start, bstart);
            let (x2, _, _, _) = bl.caret_rect(sp.range.end, bstart);
            decos.push(MdDeco {
                kind: SharedString::from("bg"),
                x: len(block_x + x - 2.0),
                y: len(block_y + y),
                width: len((x2 - x) + 4.0),
                height: len(h),
                text: SharedString::new(),
                color: col(0, 0, 0),
                bg: pal.code_bg.clone(),
                font_size: len(font.size),
                font_weight: 400,
                mono: false,
            });
        }
    }
    }

    BlockPaint {
        x: block_x,
        y: block_y,
        w: layout_w,
        h: bl.height,
        kind: format!("{:?}", block.kind).split('(').next().unwrap_or("").to_string(),
        active,
        runs,
        decos,
        btns,
        images,
        source_start: block.range.start,
        source_end: block.range.end,
    }
}

/// Re-parse helper for the glue.
pub fn reparse(src: &str) -> ParsedDoc {
    parse(src)
}

/// Build a `slint::Image` eagerly from a markdown image URL (local file or
/// data: URI — the bench is offline, remote URLs render as alt text).
fn slint_image_for(url: &str) -> Option<slint::Image> {
    if let Some(rest) = url.strip_prefix("data:image/png;base64,") {
        let bytes = slint_markdown_core::image::image_bytes(url)?;
        let _ = rest;
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
        let info = reader.next_frame(&mut buf).ok()?;
        let rgba = match info.color_type {
            png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
            png::ColorType::Rgb => {
                let mut v = Vec::with_capacity(info.buffer_size() / 3 * 4);
                for px in buf[..info.buffer_size()].chunks(3) {
                    v.extend_from_slice(px);
                    v.push(255);
                }
                v
            }
            _ => return None,
        };
        let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(info.width, info.height);
        for (d, s) in buf.make_mut_slice().iter_mut().zip(rgba.chunks(4)) {
            *d = slint::Rgba8Pixel { r: s[0], g: s[1], b: s[2], a: s[3] };
        }
        return Some(slint::Image::from_rgba8_premultiplied(buf));
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    let path = if path.len() > 2 && path.starts_with('/') && path.as_bytes()[2] == b':' {
        &path[1..]
    } else {
        path
    };
    slint::Image::load_from_path(std::path::Path::new(path)).ok()
}
