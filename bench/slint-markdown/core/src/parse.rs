//! Parsing: pulldown-cmark (CommonMark + GFM) `into_offset_iter()` →
//! [`ParsedDoc`]. Every event carries its source byte range; we use those to
//! build blocks with exact source ranges and inline spans whose marker ranges
//! are recovered as "construct range minus union of child ranges".

use crate::model::*;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// Parser options: GFM (tables, strikethrough, task lists, autolinks) plus
/// footnotes and math (math degrades to labeled source at render).
/// Smart punctuation stays OFF so source round-trips byte-exactly.
pub fn parser_options() -> Options {
    let mut o = Options::empty();
    o.insert(Options::ENABLE_GFM);
    o.insert(Options::ENABLE_TABLES);
    o.insert(Options::ENABLE_STRIKETHROUGH);
    o.insert(Options::ENABLE_TASKLISTS);
    o.insert(Options::ENABLE_FOOTNOTES);
    o.insert(Options::ENABLE_MATH);
    o
}

pub fn parse(src: &str) -> ParsedDoc {
    let mut p = ParserState::new(src);
    for (ev, range) in Parser::new_ext(src, parser_options()).into_offset_iter() {
        p.event(ev, range);
    }
    p.finish()
}

/// What kind of raw-HTML tag a source range is.
enum HtmlTag {
    Open(String),
    Close(String),
}

/// CSS named colors (the basic 16 + common extended names) -> rgb.
fn named_color(name: &str) -> Option<(u8, u8, u8)> {
    let n = name.trim().to_ascii_lowercase();
    Some(match n.as_str() {
        "black" => (0, 0, 0),
        "white" => (255, 255, 255),
        "red" => (255, 0, 0),
        "green" => (0, 128, 0),
        "lime" => (0, 255, 0),
        "blue" => (0, 0, 255),
        "yellow" => (255, 255, 0),
        "cyan" | "aqua" => (0, 255, 255),
        "magenta" | "fuchsia" => (255, 0, 255),
        "gray" | "grey" => (128, 128, 128),
        "silver" => (192, 192, 192),
        "maroon" => (128, 0, 0),
        "olive" => (128, 128, 0),
        "navy" => (0, 0, 128),
        "purple" => (128, 0, 128),
        "teal" => (0, 128, 128),
        "orange" => (255, 165, 0),
        "pink" => (255, 192, 203),
        "brown" => (165, 42, 42),
        "gold" => (255, 215, 0),
        "violet" => (238, 130, 238),
        "indigo" => (75, 0, 130),
        "coral" => (255, 127, 80),
        "salmon" => (250, 128, 114),
        "khaki" => (240, 230, 140),
        "turquoise" => (64, 224, 208),
        "skyblue" => (135, 206, 235),
        "crimson" => (220, 20, 60),
        "orchid" => (218, 112, 214),
        "plum" => (221, 160, 221),
        "tan" => (210, 180, 140),
        "beige" => (245, 245, 220),
        "ivory" => (255, 255, 240),
        "lavender" => (230, 230, 250),
        "mintcream" => (245, 255, 250),
        "honeydew" => (240, 255, 240),
        "azure" => (240, 255, 255),
        "snow" => (255, 250, 250),
        "linen" => (250, 240, 230),
        "seashell" => (255, 245, 238),
        "wheat" => (245, 222, 179),
        "chocolate" => (210, 105, 30),
        "firebrick" => (178, 34, 34),
        "tomato" => (255, 99, 71),
        "steelblue" => (70, 130, 180),
        "royalblue" => (65, 105, 225),
        "dodgerblue" => (30, 144, 255),
        "deepskyblue" => (0, 191, 255),
        "forestgreen" => (34, 139, 34),
        "seagreen" => (46, 139, 87),
        "darkgreen" => (0, 100, 0),
        "darkblue" => (0, 0, 139),
        "darkred" => (139, 0, 0),
        "darkgray" | "darkgrey" => (169, 169, 169),
        "lightgray" | "lightgrey" => (211, 211, 211),
        "darkorange" => (255, 140, 0),
        "goldenrod" => (218, 165, 32),
        "hotpink" => (255, 105, 180),
        "deeppink" => (255, 20, 147),
        "mediumvioletred" => (199, 21, 133),
        "palegreen" => (152, 251, 152),
        "lightblue" => (173, 216, 230),
        "lightgreen" => (144, 238, 144),
        "lightyellow" => (255, 255, 224),
        "lightcoral" => (240, 128, 128),
        "lightsalmon" => (255, 160, 122),
        "mediumseagreen" => (60, 179, 113),
        "springgreen" => (0, 255, 127),
        "lawngreen" => (124, 252, 0),
        "chartreuse" => (127, 255, 0),
        "greenyellow" => (173, 255, 47),
        "yellowgreen" => (154, 205, 50),
        "olivedrab" => (107, 142, 35),
        "darkolivegreen" => (85, 107, 47),
        "mediumaquamarine" => (102, 205, 170),
        "aquamarine" => (127, 255, 212),
        "cadetblue" => (95, 158, 160),
        "cornflowerblue" => (100, 149, 237),
        "mediumblue" => (0, 0, 205),
        "midnightblue" => (25, 25, 112),
        "slateblue" => (106, 90, 205),
        "slategray" | "slategrey" => (112, 128, 144),
        "darkslategray" | "darkslategrey" => (47, 79, 79),
        "dimgray" | "dimgrey" => (105, 105, 105),
        "whitesmoke" => (245, 245, 245),
        "gainsboro" => (220, 220, 220),
        "aliceblue" => (240, 248, 255),
        "antiquewhite" => (250, 235, 215),
        "bisque" => (255, 228, 196),
        "blanchedalmond" => (255, 235, 205),
        "blueviolet" => (138, 43, 226),
        "burlywood" => (222, 184, 135),
        "darkcyan" => (0, 139, 139),
        "darkgoldenrod" => (184, 134, 11),
        "darkkhaki" => (189, 183, 107),
        "darkmagenta" => (139, 0, 139),
        "darkorchid" => (153, 50, 204),
        "darksalmon" => (233, 150, 122),
        "darkseagreen" => (143, 188, 143),
        "darkslateblue" => (72, 61, 139),
        "darkturquoise" => (0, 206, 209),
        "darkviolet" => (148, 0, 211),
        "floralwhite" => (255, 250, 240),
        "ghostwhite" => (248, 248, 255),
        "lavenderblush" => (255, 240, 245),
        "lemonchiffon" => (255, 250, 205),
        "lightcyan" => (224, 255, 255),
        "lightgoldenrodyellow" => (250, 250, 210),
        "lightpink" => (255, 182, 193),
        "lightseashell" => (255, 245, 238) ,
        "lightskyblue" => (135, 206, 250),
        "lightslategray" | "lightslategrey" => (119, 136, 153),
        "lightsteelblue" => (176, 196, 222),
        "limegreen" => (50, 205, 50),
        "mediumpurple" => (147, 112, 219),
        "mediumslateblue" => (123, 104, 238),
        "mediumspringgreen" => (0, 250, 154),
        "mediumturquoise" => (72, 209, 204),
        "mistyrose" => (255, 228, 225),
        "moccasin" => (255, 228, 181),
        "navajowhite" => (255, 222, 173),
        "oldlace" => (253, 245, 230),
        "orangered" => (255, 69, 0),
        "papayawhip" => (255, 239, 213),
        "peachpuff" => (255, 218, 185),
        "peru" => (205, 133, 63),
        "powderblue" => (176, 224, 230),
        "rosybrown" => (188, 143, 143),
        "saddlebrown" => (139, 69, 19),
        "sandybrown" => (244, 164, 96),
        "thistle" => (216, 191, 216),
        "transparent" => return None,
        _ => return None,
    })
}

/// Extract a text color from a tag's `style="...color:..."` attribute.
/// Supports #rgb/#rrggbb, rgb(r,g,b) and the CSS named colors.
fn html_style_color(tag: &str) -> Option<(u8, u8, u8)> {
    let t = tag.to_ascii_lowercase();
    let s = t.split("style").nth(1)?;
    let s = s.split('=').nth(1)?;
    let s = s.trim_start_matches(['"', '\'']);
    for decl in s.split(';') {
        let mut kv = decl.splitn(2, ':');
        let k = kv.next()?.trim();
        let v = kv.next()?.trim();
        if k == "color" {
            // the value runs to the closing quote of the style attribute
            let v = v.split(['"', '\'']).next().unwrap_or("").trim();
            if let Some(c) = named_color(v) {
                return Some(c);
            }
            if let Some(h) = v.strip_prefix('#') {
                let h = h.trim_end_matches(|c: char| !c.is_ascii_hexdigit());
                let (r, g, b) = match h.len() {
                    3 => (
                        u8::from_str_radix(&h[0..1].repeat(2), 16).ok()?,
                        u8::from_str_radix(&h[1..2].repeat(2), 16).ok()?,
                        u8::from_str_radix(&h[2..3].repeat(2), 16).ok()?,
                    ),
                    6 => (
                        u8::from_str_radix(&h[0..2], 16).ok()?,
                        u8::from_str_radix(&h[2..4], 16).ok()?,
                        u8::from_str_radix(&h[4..6], 16).ok()?,
                    ),
                    _ => return None,
                };
                return Some((r, g, b));
            }
            if let Some(inner) = v.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')')) {
                let parts: Vec<u8> = inner
                    .split(',')
                    .map(|p| p.trim().parse().ok())
                    .collect::<Option<Vec<u8>>>()?;
                if parts.len() == 3 {
                    return Some((parts[0], parts[1], parts[2]));
                }
            }
            return None;
        }
    }
    None
}

/// Parse `<b>`, `</b>`, `<br/>`, `<!-- … -->` etc. Returns None when the text
/// is not a tag at all.
fn parse_html_tag(tag: &str) -> Option<HtmlTag> {
    let t = tag.trim();
    if !t.starts_with('<') || !t.ends_with('>') || t.len() < 3 {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    if inner.starts_with('!') || inner.starts_with('?') {
        return None; // comment / processing instruction: conceal, no styling
    }
    if let Some(rest) = inner.strip_prefix('/') {
        let name: String = rest
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if name.is_empty() {
            return None;
        }
        return Some(HtmlTag::Close(name.to_ascii_lowercase()));
    }
    let name: String = inner
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    if name.is_empty() {
        return None;
    }
    Some(HtmlTag::Open(name.to_ascii_lowercase()))
}

/// Merge child ranges and subtract from `outer` to get the marker ranges
/// (prefix + suffix delimiters) of a construct.
/// For reference-style links/images (`[text][label]`, `[text][]`, `[text]`),
/// pulldown's tag range covers only the text bracket; extend it over the
/// following `[label]` / `[]` (if any) so the whole construct is concealed.
fn extend_ref_bracket(src: &str, range: Range<usize>) -> Range<usize> {
    let b = src.as_bytes();
    let mut end = range.end;
    if b.get(end) == Some(&b'[') {
        // find the matching close (no nesting inside a ref label)
        let mut i = end + 1;
        while i < b.len() && b[i] != b']' && b[i] != b'\n' {
            i += 1;
        }
        if i < b.len() && b[i] == b']' {
            end = i + 1;
        }
    }
    range.start..end
}

fn markers_of(outer: &Range<usize>, children: &[Range<usize>]) -> Vec<ByteRange> {
    let mut ch: Vec<Range<usize>> = children.to_vec();
    ch.retain(|r| r.start >= outer.start && r.end <= outer.end && r.start < r.end);
    ch.sort_by_key(|r| r.start);
    let mut out = Vec::new();
    let mut cur = outer.start;
    for c in ch {
        let s = c.start.max(cur);
        let e = c.end;
        if s > cur {
            out.push(cur..s);
        }
        if e > cur {
            cur = e;
        }
    }
    if cur < outer.end {
        out.push(cur..outer.end);
    }
    out
}

#[allow(dead_code)]
enum OpenTag {
    Strong(Range<usize>, Vec<Range<usize>>),
    Emphasis(Range<usize>, Vec<Range<usize>>),
    Strikethrough(Range<usize>, Vec<Range<usize>>),
    Link(Range<usize>, Vec<Range<usize>>, ByteRange),
    Image(Range<usize>, Vec<Range<usize>>, ByteRange),
    Paragraph(Range<usize>),
    Heading(Range<usize>, u8),
    CodeBlock(Range<usize>, bool, String),
    HtmlBlock(Range<usize>),
    Table(Range<usize>, Vec<ColumnAlign>, Option<ByteRange>, Vec<ByteRange>, ByteRange),
    TableHead(Range<usize>),
    TableRow(Range<usize>),
    List(Option<u32>),
    Item(Range<usize>),
    BlockQuote,
    FootnoteDefinition(Range<usize>, String),
    Other,
}

struct ParserState<'a> {
    src: &'a str,
    blocks: Vec<Block>,
    stack: Vec<OpenTag>,
    /// Current inline collection target (block index) — inline events go here.
    inline_target: Option<usize>,
    /// Style stack for inlines: (style delta, construct range, children)
    style_stack: Vec<(Style, Range<usize>, Vec<Range<usize>>)>,
    /// Open whitelisted inline-HTML tags: (tag name, style_stack index)
    html_tag_stack: Vec<(String, usize)>,
    /// Resolved link/image destination URLs by construct start (pulldown
    /// resolves reference-style links; we keep its answer for the view).
    link_urls: std::collections::HashMap<usize, String>,
    /// Open item block index (to absorb leaf blocks inside items).
    open_item: Option<usize>,
    /// Open footnote-definition block index (continuation paragraphs of a
    /// multi-paragraph def absorb into the def's block instead of becoming
    /// duplicate FootnoteDef blocks).
    open_def: Option<usize>,
    containers: Vec<Container>,
}

impl<'a> ParserState<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            blocks: Vec::new(),
            stack: Vec::new(),
            inline_target: None,
            style_stack: Vec::new(),
            html_tag_stack: Vec::new(),
            link_urls: std::collections::HashMap::new(),
            open_item: None,
            open_def: None,
            containers: Vec::new(),
        }
    }

    /// Close any still-open inline-HTML tags at a block boundary (unclosed
    /// `<b>` must not leak its style into the next block): emit a concealed
    /// marker for each and drop the style entries.
    fn close_open_html(&mut self) {
        while let Some((_, idx)) = self.html_tag_stack.pop() {
            while self.style_stack.len() > idx {
                let (_, construct, _) = self.style_stack.pop().unwrap();
                self.push_marker(construct.clone(), construct, MarkerKind::Html);
            }
        }
    }

    fn cur_style(&self) -> Style {
        let mut s = Style::default();
        for (st, _, _) in &self.style_stack {
            s.bold |= st.bold;
            s.italic |= st.italic;
            s.strike |= st.strike;
            s.code |= st.code;
            if st.link.is_some() {
                s.link = st.link.clone();
            }
            if st.image.is_some() {
                s.image = st.image.clone();
            }
            if st.footnote.is_some() {
                s.footnote = st.footnote.clone();
            }
            s.math |= st.math;
            s.underline |= st.underline;
            if st.color.is_some() {
                s.color = st.color;
            }
        }
        // GFM: a checked task item's text renders struck through
        if let Some(bi) = self.inline_target {
            if let Some(b) = self.blocks.get(bi) {
                if let BlockKind::ListItem { kind: ListKind::Task { checked: true }, .. } = &b.kind {
                    s.strike = true;
                }
            }
        }
        s
    }

    fn add_child_range(&mut self, r: Range<usize>) {
        for (_, _, ch) in &mut self.style_stack {
            ch.push(r.clone());
        }
    }

    fn push_inline_span(&mut self, range: Range<usize>, style: Style) {
        if let Some(bi) = self.inline_target {
            if let Some(b) = self.blocks.get_mut(bi) {
                if range.start < range.end {
                    b.inlines.push(InlineSpan { range, style });
                }
            }
        }
    }

    fn push_marker(&mut self, range: ByteRange, construct: ByteRange, kind: MarkerKind) {
        if let Some(bi) = self.inline_target {
            if let Some(b) = self.blocks.get_mut(bi) {
                b.markers.push(MarkerRange { range, construct, kind });
            }
        }
    }

    /// Start a new leaf block (or absorb into an open item).
    fn start_block(&mut self, range: Range<usize>, kind: BlockKind) -> usize {
        // Absorb only text-leaf content directly inside a list item into the
        // item block. Structural sub-blocks (code fence, table, html, heading)
        // get their own block (with the list in `containers`, so they indent
        // under the item) — absorbing them would overwrite the item's kind.
        if let Some(bi) = self.open_item {
            if matches!(kind, BlockKind::Paragraph | BlockKind::FootnoteDef { .. }) {
                // pulldown wraps item content in Paragraph events only for
                // LOOSE lists (blank lines between items) — mark the item so
                // it renders with paragraph spacing
                if matches!(kind, BlockKind::Paragraph) {
                    if let Some(b) = self.blocks.get_mut(bi) {
                        if let BlockKind::ListItem { loose, .. } = &mut b.kind {
                            *loose = true;
                        }
                    }
                }
                return bi;
            }
        }
        let containers = self.containers.clone();
        let bi = self.blocks.len();
        self.blocks.push(Block {
            range: range.clone(),
            kind,
            containers,
            lines: Vec::new(),
            inlines: Vec::new(),
            markers: Vec::new(),
        });
        bi
    }

    fn event(&mut self, ev: Event, range: Range<usize>) {
        match ev {
            Event::Start(tag) => {
                // parents see this range as part of their content
                self.add_child_range(range.clone());
                match tag {
                    Tag::Paragraph => {
                        // a paragraph directly inside a footnote definition is
                        // the definition's content: mark the block and set up
                        // the `[^label]:` conceal markers + superscript label
                        let fn_def = self
                            .stack
                            .iter()
                            .rev()
                            .find_map(|t| match t {
                                OpenTag::FootnoteDefinition(r, l) => Some((r.clone(), l.clone())),
                                _ => None,
                            });
                        let kind = match &fn_def {
                            Some((_, label)) => BlockKind::FootnoteDef { label: label.clone() },
                            None => BlockKind::Paragraph,
                        };
                        // continuation paragraph of a multi-paragraph footnote
                        // definition: absorb into the def's block (no duplicate
                        // FootnoteDef block with the same label)
                        if fn_def.is_some() && self.open_def.is_some() {
                            let bi = self.open_def.unwrap();
                            if let Some(b) = self.blocks.get_mut(bi) {
                                b.range.end = b.range.end.max(range.end);
                            }
                            self.inline_target = Some(bi);
                            return;
                        }
                        let bi = self.start_block(range.clone(), kind);
                        if fn_def.is_some() {
                            self.open_def = Some(bi);
                        }
                        self.inline_target = Some(bi);
                        if let Some((dr, label)) = &fn_def {
                            let label_start = dr.start + 2; // after "[^"
                            let label_end = label_start + label.len();
                            let bytes = self.src.as_bytes();
                            // conceal "[^" and "]:" + following spaces; the label
                            // itself stays visible and renders superscript
                            self.push_marker(dr.start..label_start, dr.clone(), MarkerKind::Footnote);
                            // conceal "]:" only — the following space stays
                            // visible so the rendered line reads "1 text…"
                            let _ = bytes;
                            if label_end + 2 <= dr.end {
                                self.push_marker(label_end..label_end + 2, dr.clone(), MarkerKind::Footnote);
                            }
                            self.push_inline_span(
                                label_start..label_end,
                                Style { footnote: Some(dr.clone()), ..Default::default() },
                            );
                        }
                        self.stack.push(OpenTag::Paragraph(range));
                    }
                    Tag::Heading { level, .. } => {
                        let lv = match level {
                            HeadingLevel::H1 => 1,
                            HeadingLevel::H2 => 2,
                            HeadingLevel::H3 => 3,
                            HeadingLevel::H4 => 4,
                            HeadingLevel::H5 => 5,
                            HeadingLevel::H6 => 6,
                        };
                        let bi = self.start_block(range.clone(), BlockKind::Heading { level: lv });
                        self.inline_target = Some(bi);
                        self.stack.push(OpenTag::Heading(range, lv));
                    }
                    Tag::BlockQuote(_) => {
                        self.containers.push(Container::Quote);
                        self.stack.push(OpenTag::BlockQuote);
                    }
                    Tag::List(start) => {
                        self.containers.push(Container::List);
                        self.stack.push(OpenTag::List(start.map(|v| v as u32)));
                    }
                    Tag::Item => {
                        // The item becomes its own editable block.
                        let containers = {
                            let mut c = self.containers.clone();
                            if matches!(c.last(), Some(Container::List)) {
                                c.pop();
                            }
                            c
                        };
                        // marker scanned later from the first line
                        let bi = self.blocks.len();
                        self.blocks.push(Block {
                            range: range.clone(),
                            kind: BlockKind::ListItem {
                                kind: ListKind::Bullet,
                                marker: range.start..range.start,
                                index: 0,
                                loose: false,
                            },
                            containers,
                            lines: Vec::new(),
                            inlines: Vec::new(),
                            markers: Vec::new(),
                        });
                        self.open_item = Some(bi);
                        self.inline_target = Some(bi);
                        self.stack.push(OpenTag::Item(range));
                    }
                    Tag::CodeBlock(kind) => {
                        let (fenced, lang) = match kind {
                            CodeBlockKind::Fenced(l) => (true, l.to_string()),
                            CodeBlockKind::Indented => (false, String::new()),
                        };
                        let bi = self.start_block(
                            range.clone(),
                            BlockKind::CodeBlock {
                                fenced,
                                lang,
                                open_fence: range.start..range.start,
                                close_fence: None,
                                content: range.clone(),
                            },
                        );
                        self.inline_target = Some(bi);
                        self.stack.push(OpenTag::CodeBlock(range, fenced, String::new()));
                    }
                    Tag::HtmlBlock => {
                        let bi = self.start_block(range.clone(), BlockKind::Html);
                        // route the per-line Event::Html markers onto this block
                        // so the raw tags are always concealed (single-surface rule)
                        self.inline_target = Some(bi);
                        self.stack.push(OpenTag::HtmlBlock(range));
                    }
                    Tag::Table(alignments) => {
                        let al: Vec<ColumnAlign> = alignments
                            .iter()
                            .map(|a| match a {
                                pulldown_cmark::Alignment::None => ColumnAlign::None,
                                pulldown_cmark::Alignment::Left => ColumnAlign::Left,
                                pulldown_cmark::Alignment::Center => ColumnAlign::Center,
                                pulldown_cmark::Alignment::Right => ColumnAlign::Right,
                            })
                            .collect();
                        let bi = self.start_block(
                            range.clone(),
                            BlockKind::Table {
                                alignments: al,
                                delimiter: range.start..range.start,
                                header: range.start..range.start,
                                rows: Vec::new(),
                            },
                        );
                        self.inline_target = Some(bi);
                        self.stack.push(OpenTag::Table(
                            range.clone(),
                            Vec::new(),
                            None,
                            Vec::new(),
                            range.start..range.start,
                        ));
                    }
                    Tag::TableHead => {
                        self.stack.push(OpenTag::TableHead(range.clone()));
                        if let Some(OpenTag::Table(_, _, header, _, _)) = self.stack.iter_mut().rev().find(|t| matches!(t, OpenTag::Table(..))) {
                            *header = Some(range.clone());
                        }
                    }
                    Tag::TableRow => {
                        if let Some(OpenTag::Table(_, _, _, rows, _)) = self.stack.iter_mut().rev().find(|t| matches!(t, OpenTag::Table(..))) {
                            rows.push(range.clone());
                        }
                        self.stack.push(OpenTag::TableRow(range));
                    }
                    Tag::TableCell => {
                        self.stack.push(OpenTag::Other);
                    }
                    Tag::Emphasis => {
                        self.add_child_range(range.clone());
                        self.style_stack.push((
                            Style { italic: true, ..Default::default() },
                            range.clone(),
                            Vec::new(),
                        ));
                        self.stack.push(OpenTag::Emphasis(range, Vec::new()));
                    }
                    Tag::Strong => {
                        self.add_child_range(range.clone());
                        self.style_stack.push((
                            Style { bold: true, ..Default::default() },
                            range.clone(),
                            Vec::new(),
                        ));
                        self.stack.push(OpenTag::Strong(range, Vec::new()));
                    }
                    Tag::Strikethrough => {
                        self.add_child_range(range.clone());
                        self.style_stack.push((
                            Style { strike: true, ..Default::default() },
                            range.clone(),
                            Vec::new(),
                        ));
                        self.stack.push(OpenTag::Strikethrough(range, Vec::new()));
                    }
                    Tag::Link { dest_url, .. } => {
                        // reference-style links: pulldown's range covers only
                        // the text bracket `[text]`; extend the construct over
                        // the trailing `[label]` / `[]` so it is concealed too
                        let range = extend_ref_bracket(&self.src, range);
                        if !dest_url.is_empty() {
                            self.link_urls.insert(range.start, dest_url.to_string());
                        }
                        self.add_child_range(range.clone());
                        self.style_stack.push((
                            Style { link: Some(range.clone()), ..Default::default() },
                            range.clone(),
                            Vec::new(),
                        ));
                        self.stack.push(OpenTag::Link(range.clone(), Vec::new(), range));
                    }
                    Tag::Image { dest_url, .. } => {
                        let range = extend_ref_bracket(&self.src, range);
                        if !dest_url.is_empty() {
                            self.link_urls.insert(range.start, dest_url.to_string());
                        }
                        self.add_child_range(range.clone());
                        self.style_stack.push((
                            Style { image: Some(range.clone()), ..Default::default() },
                            range.clone(),
                            Vec::new(),
                        ));
                        self.stack.push(OpenTag::Image(range.clone(), Vec::new(), range));
                    }
                    Tag::FootnoteDefinition(label) => {
                        self.stack.push(OpenTag::FootnoteDefinition(range.clone(), label.to_string()));
                    }
                    _ => {
                        self.stack.push(OpenTag::Other);
                    }
                }
            }
            Event::End(tag_end) => {
                match tag_end {
                    TagEnd::Paragraph => {
                        self.close_open_html();
                        self.inline_target = None;
                        self.stack.pop();
                    }
                    TagEnd::Heading(_) => {
                        self.close_open_html();
                        self.inline_target = None;
                        self.stack.pop();
                    }
                    TagEnd::BlockQuote(_) => {
                        self.containers.pop();
                        self.stack.pop();
                    }
                    TagEnd::List(_) => {
                        self.containers.pop();
                        self.stack.pop();
                    }
                    TagEnd::Item => {
                        self.close_open_html();
                        self.open_item = None;
                        self.inline_target = None;
                        self.stack.pop();
                    }
                    TagEnd::CodeBlock => {
                        // fill in fence ranges from the block's lines
                        if let Some(OpenTag::CodeBlock(range, fenced, _)) =
                            self.stack.iter().find(|t| matches!(t, OpenTag::CodeBlock(..)))
                        {
                            let (range, fenced) = (range.clone(), *fenced);
                            if let Some(bi) = self.inline_target {
                                if let Some(b) = self.blocks.get_mut(bi) {
                                    let lines = split_lines(self.src, range.clone());
                                    if fenced && !lines.is_empty() {
                                        // a closing fence exists only if the last line actually scans as one
                                        let last = lines.last().unwrap().clone();
                                        let last_end = last.end
                                            - if self.src.as_bytes().get(last.end - 1) == Some(&b'\n') { 1 } else { 0 };
                                        let is_close = lines.len() > 1
                                            && matches!(
                                                scan_line_prefix(&self.src, last.start, last_end).tokens.last(),
                                                Some(crate::model::PrefixToken::Fence { .. })
                                            );
                                        b.kind = BlockKind::CodeBlock {
                                            fenced: true,
                                            lang: {
                                                let first = self.src[lines[0].clone()].trim_end_matches('\n');
                                                first.trim_start_matches('`').trim_start_matches('~').trim().to_string()
                                            },
                                            open_fence: lines[0].clone(),
                                            content: if lines.len() > 1 {
                                                lines[0].end..if is_close { last.start } else { range.end }
                                            } else {
                                                range.start..range.end
                                            },
                                            close_fence: if is_close { Some(last) } else { None },
                                        };
                                    }
                                }
                            }
                        }
                        self.inline_target = None;
                        self.stack.pop();
                    }
                    TagEnd::HtmlBlock => {
                        self.inline_target = None;
                        self.stack.pop();
                    }
                    TagEnd::Table => {
                        if let Some(OpenTag::Table(range, _, header, rows, _)) =
                            self.stack.iter_mut().rev().find(|t| matches!(t, OpenTag::Table(..)))
                        {
                            let header = header.clone().unwrap_or(range.start..range.start);
                            // pulldown row ranges can span several source
                            // lines when a lazy paragraph continuation is
                            // absorbed into the last row; a table row is one
                            // line — clamp each row at its first newline
                            let rows: Vec<ByteRange> = rows
                                .iter()
                                .map(|r| {
                                    let b = self.src.as_bytes();
                                    let mut e = r.start;
                                    while e < r.end && !matches!(b.get(e), Some(b'\n') | Some(b'\r')) {
                                        e += 1;
                                    }
                                    if e < r.end {
                                        e += 1; // keep the newline
                                    }
                                    r.start..e.min(r.end)
                                })
                                .collect();
                            let range = range.clone();
                            if let Some(bi) = self.inline_target {
                                if let Some(b) = self.blocks.get_mut(bi) {
                                    let al = match &b.kind {
                                        BlockKind::Table { alignments, .. } => alignments.clone(),
                                        _ => Vec::new(),
                                    };
                                    // delimiter = the line between header and first row
                                    let delimiter = if let Some(first_row) = rows.first() {
                                        header.end..first_row.start
                                    } else {
                                        header.end..range.end
                                    };
                                    b.kind = BlockKind::Table {
                                        alignments: al,
                                        delimiter,
                                        header,
                                        rows,
                                    };
                                }
                            }
                        }
                        self.inline_target = None;
                        self.stack.pop();
                    }
                    TagEnd::TableHead | TagEnd::TableRow | TagEnd::TableCell => {
                        self.stack.pop();
                    }
                    TagEnd::Emphasis => {
                        self.pop_style(MarkerKind::Emphasis);
                        self.stack.pop();
                    }
                    TagEnd::Strong => {
                        self.pop_style(MarkerKind::Strong);
                        self.stack.pop();
                    }
                    TagEnd::Strikethrough => {
                        self.pop_style(MarkerKind::Strikethrough);
                        self.stack.pop();
                    }
                    TagEnd::Link => {
                        self.pop_style(MarkerKind::Link);
                        self.stack.pop();
                    }
                    TagEnd::Image => {
                        self.pop_style(MarkerKind::Image);
                        self.stack.pop();
                    }
                    TagEnd::FootnoteDefinition => {
                        self.open_def = None;
                        self.inline_target = None;
                        self.stack.pop();
                    }
                    _ => {
                        self.stack.pop();
                    }
                }
            }
            Event::Text(_) => {
                self.add_child_range(range.clone());
                let style = self.cur_style();
                self.push_inline_span(range.clone(), style);
                // backslash escape: pulldown's Text range covers only the
                // escaped char, so conceal the backslash byte before it
                // (`\*` renders as `*`, not `\*`)
                let b = self.src.as_bytes();
                if range.start > 0 && b[range.start - 1] == b'\\' {
                    let esc = range.start - 1..range.start;
                    let c = self.src[range.start..range.end].chars().next();
                    if c.map(|c| c.is_ascii_punctuation()).unwrap_or(false) {
                        // register the backslash as a child of any enclosing
                        // construct, or markers_of() would treat it as part of
                        // the enclosing construct's marker (and unwrapping that
                        // construct would delete the backslash — e.g. un-bolding
                        // `**X\|Y**` in a table cell dropped the `\`)
                        self.add_child_range(esc.clone());
                        let construct = esc.clone();
                        self.push_marker(esc, construct, MarkerKind::Code);
                    }
                }
            }
            Event::Code(_) => {
                self.add_child_range(range.clone());
                // content = range minus leading/trailing backtick runs
                let s = self.src.as_bytes();
                let mut lead = 0;
                while range.start + lead < range.end && s[range.start + lead] == b'`' {
                    lead += 1;
                }
                let mut trail = 0;
                while range.end - trail > range.start + lead && s[range.end - 1 - trail] == b'`' {
                    trail += 1;
                }
                let construct = range.clone();
                if lead > 0 {
                    self.push_marker(range.start..range.start + lead, construct.clone(), MarkerKind::Code);
                }
                if trail > 0 {
                    self.push_marker(range.end - trail..range.end, construct.clone(), MarkerKind::Code);
                }
                let mut style = self.cur_style();
                style.code = true;
                self.push_inline_span(range.start + lead..range.end - trail, style);
            }
            Event::InlineMath(_) | Event::DisplayMath(_) => {
                self.add_child_range(range.clone());
                let s = self.src.as_bytes();
                let mut lead = 0;
                while range.start + lead < range.end && s[range.start + lead] == b'$' {
                    lead += 1;
                }
                let mut trail = 0;
                while range.end - trail > range.start + lead && s[range.end - 1 - trail] == b'$' {
                    trail += 1;
                }
                let construct = range.clone();
                if lead > 0 {
                    self.push_marker(range.start..range.start + lead, construct.clone(), MarkerKind::Code);
                }
                if trail > 0 {
                    self.push_marker(range.end - trail..range.end, construct.clone(), MarkerKind::Code);
                }
                let mut style = self.cur_style();
                style.math = true;
                self.push_inline_span(range.start + lead..range.end - trail, style);
            }
            Event::Html(_) => {
                // Block-level raw HTML is dropped by the sanitizing renderer:
                // record it as an always-concealed marker so it takes no space.
                self.add_child_range(range.clone());
                self.push_marker(range.clone(), range.clone(), MarkerKind::Html);
            }
            Event::InlineHtml(_) => {
                // Inline raw HTML: whitelisted formatting tags style their
                // content (web-editor parity), every tag itself is concealed.
                self.add_child_range(range.clone());
                let tag = &self.src[range.start..range.end];
                match parse_html_tag(tag) {
                    Some(HtmlTag::Open(name)) => {
                        let mut delta = Style::default();
                        let styled = match name.as_str() {
                            "b" | "strong" => {
                                delta.bold = true;
                                true
                            }
                            "i" | "em" => {
                                delta.italic = true;
                                true
                            }
                            "del" | "s" | "strike" => {
                                delta.strike = true;
                                true
                            }
                            "code" => {
                                delta.code = true;
                                true
                            }
                            "u" => {
                                delta.underline = true;
                                true
                            }
                            "span" => {
                                // <span style="color:...">: apply the color
                                if let Some(c) = html_style_color(tag) {
                                    delta.color = Some(c);
                                    true
                                } else {
                                    false
                                }
                            }
                            _ => false,
                        };
                        if styled {
                            self.style_stack.push((delta, range.clone(), Vec::new()));
                            self.html_tag_stack.push((name, self.style_stack.len() - 1));
                        }
                        self.push_marker(range.clone(), range.clone(), MarkerKind::Html);
                    }
                    Some(HtmlTag::Close(name)) => {
                        // pop only on a well-formed match at the top of the
                        // stack; mismatched tags degrade to plain concealment
                        if let Some((n, idx)) = self.html_tag_stack.last() {
                            if *n == name && *idx == self.style_stack.len() - 1 {
                                let (_, construct, _) = self.style_stack.pop().unwrap();
                                self.html_tag_stack.pop();
                                self.push_marker(construct.clone(), construct, MarkerKind::Html);
                            }
                        }
                        self.push_marker(range.clone(), range.clone(), MarkerKind::Html);
                    }
                    _ => {
                        self.push_marker(range.clone(), range.clone(), MarkerKind::Html);
                    }
                }
            }
            Event::HardBreak => {
                self.add_child_range(range.clone());
                // conceal everything except the trailing newline
                let nl = if self.src.as_bytes().get(range.end.wrapping_sub(1)) == Some(&b'\n') {
                    1
                } else {
                    0
                };
                if range.end - nl > range.start {
                    self.push_marker(
                        range.start..range.end - nl,
                        range.clone(),
                        MarkerKind::HardBreak,
                    );
                }
                self.push_inline_span(range.end - nl..range.end, self.cur_style());
            }
            Event::SoftBreak => {
                self.add_child_range(range.clone());
                self.push_inline_span(range.clone(), self.cur_style());
            }
            Event::Rule => {
                self.start_block(range.clone(), BlockKind::Rule { marker: range.clone() });
            }
            Event::TaskListMarker(checked) => {
                // record on the open item block: extend its marker
                if let Some(bi) = self.open_item {
                    if let Some(b) = self.blocks.get_mut(bi) {
                        if let BlockKind::ListItem { kind, marker, .. } = &mut b.kind {
                            *kind = ListKind::Task { checked };
                            marker.end = range.end + 1; // include following space
                        }
                    }
                }
            }
            Event::FootnoteReference(_) => {
                self.add_child_range(range.clone());
                let mut style = self.cur_style();
                style.footnote = Some(range.clone());
                self.push_inline_span(range.clone(), style);
                // conceal "[^" and "]"; the label between them stays visible
                // (and renders superscript via the footnote style)
                if range.end - range.start >= 3 {
                    let label_start = range.start + 2;
                    let label_end = range.end - 1;
                    self.push_marker(range.start..label_start, range.clone(), MarkerKind::Footnote);
                    self.push_marker(label_end..range.end, range.clone(), MarkerKind::Footnote);
                }
            }
        }
    }

    fn pop_style(&mut self, kind: MarkerKind) {
        if let Some((_, construct, children)) = self.style_stack.pop() {
            for m in markers_of(&construct, &children) {
                self.push_marker(m, construct.clone(), kind);
            }
        }
    }

    fn finish(mut self) -> ParsedDoc {
        // Post-process blocks: expand to line boundaries, compute lines,
        // scan list item markers, fill gaps with Blank blocks.
        self.close_open_html();
        let src = self.src;
        let len = src.len();
        let mut blocks: Vec<Block> = Vec::new();
        let mut cursor = 0usize;

        // indent-aware list numbering stack: (indent width, next index), plus
        // the base indent of the current contiguous list run
        let mut list_stack: Vec<(usize, u32)> = Vec::new();
        let mut list_base: usize = 0;
        let mut raw = std::mem::take(&mut self.blocks);
        raw.sort_by_key(|b| b.range.start);
        // drop zero-length or duplicate-range artifacts
        raw.retain(|b| b.range.start < b.range.end || matches!(b.kind, BlockKind::Blank));

        for mut b in raw {
            // expand to line boundaries
            let start = line_start_of(src, b.range.start);
            let end = if b.range.end == 0 {
                0
            } else {
                line_end_of(src, b.range.end.saturating_sub(1)).max(b.range.end.min(len))
            };
            // whether this block fully owns its source range (no overlap with
            // the previous block) — quote-depth splitting is only safe then
            let owns_range = start >= cursor;
            if start < cursor {
                // overlap with the previous block — happens when a list item
                // (whose raw range spans the whole item) contains a structural
                // sub-block (fence/table/heading) that is now its own block:
                // trim the previous block to end at this block's line start
                if b.range.start < cursor {
                    if let Some(prev) = blocks.last_mut() {
                        if prev.range.end > start {
                            prev.range.end = start;
                            prev.lines = split_lines(src, prev.range.clone());
                            cursor = start;
                        }
                    }
                }
            }
            // fill gap with blank-line blocks
            while cursor < start {
                let le = line_end_of(src, cursor);
                let mut blank = Block {
                    range: cursor..le,
                    kind: BlockKind::Blank,
                    containers: Vec::new(),
                    lines: Vec::new(),
                    inlines: Vec::new(),
                    markers: Vec::new(),
                };
                // derive containers from the blank line's own prefix (e.g. "> " inside a quote)
                let le_nl = if le > cursor && src.as_bytes()[le - 1] == b'\n' { le - 1 } else { le };
                let prefix = scan_line_prefix(src, cursor, le_nl);
                for t in &prefix.tokens {
                    match t {
                        PrefixToken::Quote(_) => blank.containers.push(Container::Quote),
                        PrefixToken::ListMarker { .. } => blank.containers.push(Container::List),
                        _ => {}
                    }
                }
                blank.lines = split_lines(src, blank.range.clone());
                // a link reference definition line (`[label]: url`) is consumed
                // by pulldown and lands here as a gap: conceal the whole line.
                // Test AFTER any quote/list prefix so `> [q]: url` is concealed
                // too, and also conceal a title-only continuation line.
                let content_start = prefix.range.end;
                let mut next_cursor = le;
                if line_is_link_def(src, content_start, le_nl) {
                    blank.markers.push(MarkerRange {
                        range: cursor..le_nl,
                        construct: cursor..le_nl,
                        kind: MarkerKind::LinkDef,
                    });
                    // CommonMark: the optional title may sit on the next line
                    let nle = line_end_of(src, le);
                    let nle_nl = if nle > le && src.as_bytes()[nle - 1] == b'\n' { nle - 1 } else { nle };
                    if line_is_link_def_title(src, le, nle_nl) {
                        blocks.push(Block {
                            range: le..nle,
                            kind: BlockKind::Blank,
                            containers: blank.containers.clone(),
                            lines: split_lines(src, le..nle),
                            inlines: Vec::new(),
                            markers: vec![MarkerRange {
                                range: le..nle_nl,
                                construct: le..nle_nl,
                                kind: MarkerKind::LinkDef,
                            }],
                        });
                        next_cursor = nle;
                    }
                }
                blocks.push(blank);
                cursor = next_cursor;
            }
            b.range = start..end.max(start);
            b.lines = split_lines(src, b.range.clone());
            // scan list-item marker from the first line
            if matches!(b.kind, BlockKind::ListItem { .. }) {
                if let Some(first) = b.lines.first().cloned() {
                    let fe = if first.end > first.start && src.as_bytes()[first.end - 1] == b'\n' {
                        first.end - 1
                    } else {
                        first.end
                    };
                    let prefix = scan_line_prefix(src, first.start, fe);
                    // indent of this item's first line
                    let indent: usize = prefix
                        .tokens
                        .iter()
                        .take_while(|t| matches!(t, PrefixToken::Indent(_)))
                        .map(|t| t.range().len())
                        .sum();
                    // reset the numbering stack when the previous block is not
                    // part of the same contiguous list run
                    let in_run = blocks.last().map(|p| matches!(p.kind, BlockKind::ListItem { .. })).unwrap_or(false);
                    if !in_run {
                        list_stack.clear();
                        list_base = indent;
                    }
                    if let Some((mrange, kind, task)) = prefix.list_marker() {
                        let mut mrange = mrange.clone();
                        if let Some(tr) = task {
                            mrange.end = tr.end.max(mrange.end);
                        }
                        // per-level index: same indent continues the sequence,
                        // deeper indent starts a new level at the written start
                        // number (base level) or 1 (nested levels)
                        while list_stack.last().map(|(ind, _)| *ind > indent).unwrap_or(false) {
                            list_stack.pop();
                        }
                        let index = if list_stack.last().map(|(ind, _)| *ind == indent).unwrap_or(false) {
                            let e = list_stack.last_mut().unwrap();
                            let n = e.1;
                            e.1 += 1;
                            n
                        } else {
                            let start_n = match &kind {
                                ListKind::Ordered { start, .. } if indent == list_base => *start,
                                _ => 1,
                            };
                            list_stack.push((indent, start_n + 1));
                            start_n
                        };
                        let loose = matches!(b.kind, BlockKind::ListItem { loose: true, .. });
                        b.kind = BlockKind::ListItem { kind: kind.clone(), marker: mrange, index, loose };
                    }
                }
            }
            // heading level from prefix if needed
            if let BlockKind::Heading { level } = b.kind {
                let _ = level;
            }
            // footnote def continuation paragraphs (absorbed into the def
            // block): conceal their leading indent so it doesn't paint as
            // visible spaces (only the first line carries the `[^label]:`)
            if matches!(b.kind, BlockKind::FootnoteDef { .. }) {
                for (li, l) in b.lines.iter().enumerate() {
                    if li == 0 {
                        continue;
                    }
                    let le = if l.end > l.start && src.as_bytes()[l.end - 1] == b'\n' { l.end - 1 } else { l.end };
                    let prefix = scan_line_prefix(src, l.start, le);
                    for t in &prefix.tokens {
                        if let PrefixToken::Indent(r) = t {
                            b.markers.push(MarkerRange {
                                range: r.clone(),
                                construct: b.range.clone(),
                                kind: MarkerKind::Footnote,
                            });
                        }
                    }
                }
            }
            // A block inside quote containers can span lines of DIFFERENT
            // quote depth (pulldown lazily continues the paragraph across a
            // depth drop: "> > > c\n> d" is one block with 3 quote
            // containers). Split at every line whose own `>` count differs
            // from the block's depth (but not at lazy lines with zero `>`,
            // which legitimately stay at the enclosing depth) so each part
            // renders at its own nesting level.
            let qd = b.containers.iter().filter(|c| matches!(c, Container::Quote)).count();
            if owns_range && qd > 0 && b.lines.len() > 1 && b.range.start < b.range.end && matches!(b.kind, BlockKind::Paragraph | BlockKind::Heading { .. } | BlockKind::ListItem { .. }) {
                let mut split_at: Vec<usize> = Vec::new(); // line indices that start a new part
                for (li, l) in b.lines.iter().enumerate().skip(1) {
                    let le = if l.end > l.start && src.as_bytes()[l.end - 1] == b'\n' { l.end - 1 } else { l.end };
                    let prefix = scan_line_prefix(src, l.start, le);
                    let q = prefix.tokens.iter().filter(|t| matches!(t, PrefixToken::Quote(_))).count();
                    if q > 0 && q != qd {
                        split_at.push(li);
                    }
                }
                if !split_at.is_empty() {
                    let quote_depth_of = |l: &Range<usize>| -> usize {
                        let le = if l.end > l.start && src.as_bytes()[l.end - 1] == b'\n' { l.end - 1 } else { l.end };
                        scan_line_prefix(src, l.start, le).tokens.iter().filter(|t| matches!(t, PrefixToken::Quote(_))).count()
                    };
                    let mut parts: Vec<Block> = Vec::new();
                    let mut li0 = 0usize;
                    for &li1 in split_at.iter().chain(std::iter::once(&b.lines.len())) {
                        let mut p = Block {
                            range: b.lines[li0].start..b.lines[li1 - 1].end.max(b.lines[li0].start),
                            kind: b.kind.clone(),
                            containers: b.containers.clone(),
                            lines: b.lines[li0..li1].to_vec(),
                            inlines: Vec::new(),
                            markers: Vec::new(),
                        };
                        if li0 > 0 {
                            // the part's own quote depth comes from its first line
                            let q = quote_depth_of(&p.lines[0]);
                            p.containers.retain(|c| !matches!(c, Container::Quote));
                            for _ in 0..q {
                                p.containers.push(Container::Quote);
                            }
                            // a ListItem kind cloned from the original block
                            // carries the ORIGINAL first line's marker, which
                            // may lie before this part's range (underflow in
                            // layout hashing) — rescan from the part's first
                            // line, or degrade to a plain paragraph
                            if matches!(p.kind, BlockKind::ListItem { .. }) {
                                let fl = p.lines[0].clone();
                                let fle = if fl.end > fl.start && src.as_bytes()[fl.end - 1] == b'\n' { fl.end - 1 } else { fl.end };
                                let prefix = scan_line_prefix(src, fl.start, fle);
                                match prefix.list_marker() {
                                    Some((mrange, kind, task)) => {
                                        let mut mrange = mrange.clone();
                                        if let Some(t) = task {
                                            mrange.end = mrange.end.max(t.end);
                                        }
                                        p.kind = BlockKind::ListItem { kind: kind.clone(), marker: mrange, index: 1, loose: false };
                                    }
                                    None => p.kind = BlockKind::Paragraph,
                                }
                            }
                        }
                        parts.push(p);
                        li0 = li1;
                    }
                    // partition inline spans/markers into their part by range
                    for sp in &b.inlines {
                        for p in parts.iter_mut() {
                            if sp.range.start >= p.range.start && sp.range.end <= p.range.end {
                                p.inlines.push(sp.clone());
                                break;
                            }
                        }
                    }
                    for m in &b.markers {
                        for p in parts.iter_mut() {
                            if m.range.start >= p.range.start && m.range.end <= p.range.end {
                                p.markers.push(m.clone());
                                break;
                            }
                        }
                    }
                    for p in parts {
                        cursor = p.range.end.max(cursor);
                        blocks.push(p);
                    }
                    continue;
                }
            }
            cursor = b.range.end.max(cursor);
            blocks.push(b);
        }
        // trailing gap
        while cursor < len {
            let le = line_end_of(src, cursor);
            let mut blank = Block {
                range: cursor..le.max(cursor + 1).min(len),
                kind: BlockKind::Blank,
                containers: Vec::new(),
                lines: Vec::new(),
                inlines: Vec::new(),
                markers: Vec::new(),
            };
            blank.lines = split_lines(src, blank.range.clone());
            let tle_nl = {
                let e = blank.range.end;
                if e > blank.range.start && src.as_bytes()[e - 1] == b'\n' { e - 1 } else { e }
            };
            if line_is_link_def(src, blank.range.start, tle_nl) {
                blank.markers.push(MarkerRange {
                    range: blank.range.start..tle_nl,
                    construct: blank.range.start..tle_nl,
                    kind: MarkerKind::LinkDef,
                });
            }
            blocks.push(blank);
            cursor = le.max(cursor + 1).min(len);
        }
        if blocks.is_empty() {
            blocks.push(Block {
                range: 0..len,
                kind: BlockKind::Blank,
                containers: Vec::new(),
                lines: split_lines(src, 0..len),
                inlines: Vec::new(),
                markers: Vec::new(),
            });
        }
        // NOTE: consecutive Blank blocks are deliberately NOT merged.
        // Semantically Markdown collapses a run of blank lines into one
        // paragraph gap, but in a WYSIWYG editor each Enter on an empty line
        // must visibly create another empty line (Word/Typora behavior), so
        // every blank source line stays its own block with its own gap.
        // footnote definitions render in a section at the END of the
        // document (Typora/web-editor behavior), not at their source position
        if blocks.iter().any(|b| matches!(b.kind, BlockKind::FootnoteDef { .. })) {
            let mut main: Vec<Block> = Vec::with_capacity(blocks.len());
            let mut defs: Vec<Block> = Vec::new();
            for b in blocks {
                if matches!(b.kind, BlockKind::FootnoteDef { .. }) {
                    defs.push(b);
                } else {
                    main.push(b);
                }
            }
            main.extend(defs);
            blocks = main;
        }
        // GFM-style bare-URL autolinks: http(s)://... and www.... spans in
        // text blocks are styled as links and clickable, but the source is
        // unchanged (the construct IS the URL text — nothing concealed, and
        // link edit/remove ops no-op on it because it isn't `[t](u)` form)
        for b in blocks.iter_mut() {
            if !matches!(
                b.kind,
                BlockKind::Paragraph | BlockKind::Heading { .. } | BlockKind::ListItem { .. } | BlockKind::FootnoteDef { .. }
            ) {
                continue;
            }
            let occupied: Vec<std::ops::Range<usize>> = b
                .inlines
                .iter()
                .filter(|sp| {
                    sp.style.link.is_some()
                        || sp.style.image.is_some()
                        || sp.style.code
                        || sp.style.footnote.is_some()
                        || sp.style.math
                })
                .map(|sp| sp.range.clone())
                .chain(b.markers.iter().map(|m| m.construct.clone()))
                .collect();
            let mut found = autolink_urls(src, b.range.clone());
            found.extend(autolink_emails(src, b.range.clone()));
            for url_range in found {
                // skip anything inside an existing link/image/code/html construct
                if occupied.iter().any(|o| o.start < url_range.end && url_range.start < o.end) {
                    continue;
                }
                let raw = src[url_range.clone()].to_string();
                let url = if raw.contains('@') {
                    format!("mailto:{raw}")
                } else if raw.starts_with("www.") {
                    format!("https://{raw}")
                } else {
                    raw
                };
                b.inlines.push(InlineSpan {
                    range: url_range.clone(),
                    style: Style { link: Some(url_range.clone()), ..Default::default() },
                });
                b.markers.push(MarkerRange {
                    range: url_range.start..url_range.start,
                    construct: url_range.clone(),
                    kind: MarkerKind::Link,
                });
                self.link_urls.insert(url_range.start, url);
            }
        }
        let link_urls = std::mem::take(&mut self.link_urls);
        let link_hash = {
            use std::hash::{Hash, Hasher};
            let mut acc: u64 = 0x9E37_79B9_7F4A_7C15;
            for (k, v) in &link_urls {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                k.hash(&mut h);
                v.hash(&mut h);
                acc = acc.wrapping_add(h.finish());
            }
            acc
        };
        let mut block_link_hash = vec![0u64; blocks.len()];
        for (k, v) in &link_urls {
            use std::hash::{Hash, Hasher};
            let i = blocks.partition_point(|b| b.range.start <= *k).saturating_sub(1);
            let mut h = std::collections::hash_map::DefaultHasher::new();
            // hash the construct offset RELATIVE to its block: an edit elsewhere
            // shifts absolute offsets without changing any block's rendering
            (k - blocks[i].range.start).hash(&mut h);
            v.hash(&mut h);
            block_link_hash[i] = block_link_hash[i].wrapping_add(h.finish());
        }
        ParsedDoc {
            blocks,
            link_urls,
            link_hash,
            block_link_hash,
        }
    }
}

/// Find bare email ranges (GFM autolink extension: `local@domain.tld`)
/// within `range`. The local part and domain must not be preceded/followed
/// by word characters, and the domain must have a dot with an alpha TLD.
fn autolink_emails(src: &str, range: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut a = range.start;
    while a < range.end {
        if b[a] != b'@' {
            a += 1;
            continue;
        }
        // local part: scan back over [A-Za-z0-9._%+-]
        let mut ls = a;
        while ls > range.start {
            let c = b[ls - 1];
            if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'%' | b'+' | b'-') {
                ls -= 1;
            } else {
                break;
            }
        }
        if ls == a || ls > range.start && b[ls - 1] == b'@' {
            a += 1;
            continue;
        }
        // domain: scan forward over [A-Za-z0-9.-]
        let mut de = a + 1;
        while de < range.end {
            let c = b[de];
            if c.is_ascii_alphanumeric() || c == b'.' || c == b'-' {
                de += 1;
            } else {
                break;
            }
        }
        let domain = &src[a + 1..de];
        // trim trailing dots/hyphens; require a dot + alpha TLD of 2+
        let dom = domain.trim_end_matches(['.', '-']);
        let tld_ok = match dom.rfind('.') {
            Some(i) => {
                let tld = &dom[i + 1..];
                tld.len() >= 2 && tld.bytes().all(|c| c.is_ascii_alphabetic())
            }
            None => false,
        };
        let new_end = a + 1 + dom.len();
        if ls < a && tld_ok && new_end > a + 1 {
            out.push(ls..new_end);
            a = new_end;
        } else {
            a += 1;
        }
    }
    out
}

/// Find bare-URL ranges (GFM autolink extension style) within `range`:
/// `http://`, `https://`, `www.` followed by a non-space run; trailing
/// punctuation and unbalanced `)` are trimmed.
fn autolink_urls(src: &str, range: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = range.start;
    while i < range.end {
        let tail = &src[i..range.end];
        let hit = ["http://", "https://", "www."]
            .iter()
            .filter_map(|p| tail.find(p).map(|o| i + o))
            .min();
        let Some(s) = hit else { break };
        // not preceded by a word char or a construct opener
        if s > range.start {
            let p = b[s - 1];
            if p.is_ascii_alphanumeric() || matches!(p, b'[' | b'(' | b'{' | b'"' | b'\'' | b'<' | b'=' | b'/') {
                i = s + 1;
                continue;
            }
        }
        let mut e = s;
        while e < range.end {
            let c = b[e];
            if c.is_ascii_whitespace() || matches!(c, b'<' | b'>' | b'"' | b'\'') {
                break;
            }
            e += 1;
        }
        while e > s && matches!(b[e - 1], b'.' | b',' | b';' | b':' | b'!' | b'?') {
            e -= 1;
        }
        let mut bal = 0i32;
        for &c in &b[s..e] {
            if c == b'(' {
                bal += 1;
            } else if c == b')' {
                bal -= 1;
            }
        }
        while e > s && b[e - 1] == b')' && bal < 0 {
            e -= 1;
            bal += 1;
        }
        if e > s + 4 {
            out.push(s..e);
            i = e;
        } else {
            i = s + 1;
        }
    }
    out
}

fn line_start_of(src: &str, off: usize) -> usize {
    let b = src.as_bytes();
    let mut i = off.min(b.len());
    while i > 0 && !crate::model::is_nl(b[i - 1]) {
        i -= 1;
    }
    i
}

fn line_end_of(src: &str, off: usize) -> usize {
    let b = src.as_bytes();
    let mut i = off.min(b.len());
    while i < b.len() && !crate::model::is_nl(b[i]) {
        i += 1;
    }
    if i < b.len() {
        i + crate::model::nl_unit_len(b, i) // include the newline unit
    } else {
        i
    }
}

/// Split `range` into per-line ranges, each including its trailing newline
/// unit (`\n`, `\r\n` or a lone `\r` — pulldown-cmark treats all three as
/// line endings, and block ranges must split the same way).
pub fn split_lines(src: &str, range: Range<usize>) -> Vec<ByteRange> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut start = range.start.min(src.len());
    let end = range.end.min(src.len());
    while start < end {
        let mut i = start;
        while i < end && !crate::model::is_nl(b[i]) {
            i += 1;
        }
        if i < end {
            i += crate::model::nl_unit_len(b, i);
        }
        out.push(start..i);
        start = i;
    }
    if out.is_empty() && range.start == range.end && range.start <= src.len() {
        out.push(range.start..range.start);
    }
    out
}
