//! Image support for inline `![alt](url)` constructs: loadability check and
//! natural-size sniffing (PNG/GIF/BMP/JPEG/WebP headers) so the layout can
//! reserve the right amount of space. Local files and `data:` URIs only —
//! the bench is offline by design (docs/plan.md §8), so http(s) URLs fall
//! back to styled alt text.

/// True when Slint's `Image` element can load this URL without network.
pub fn url_loadable(url: &str) -> bool {
    if url.starts_with("data:image/") {
        return true;
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        return false; // offline bench: no remote fetches
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    // strip a possible leading '/' before a Windows drive letter (file:///C:/…)
    let path = if path.len() > 2 && path.starts_with('/') && path.as_bytes()[2] == b':' {
        &path[1..]
    } else {
        path
    };
    std::path::Path::new(path).is_file()
}

/// Split a pandoc-style size suffix (` =WxH`, ` =Wx`, ` =xH`) off a raw
/// link-destination part. Returns the bare URL and the explicit size
/// (0.0 for a missing side).
pub fn split_size_suffix(raw: &str) -> (&str, Option<(f32, f32)>) {
    let t = raw.trim_start();
    if let Some(p) = t.find(" =") {
        let (url, rest) = t.split_at(p);
        let spec = rest.trim_start().strip_prefix('=').unwrap_or("").trim();
        if !spec.is_empty() {
            let lower = spec.to_ascii_lowercase();
            if let Some(x) = lower.find('x') {
                let w = lower[..x].trim().parse::<f32>().ok().filter(|v| *v > 0.0);
                let h = lower[x + 1..].trim().parse::<f32>().ok().filter(|v| *v > 0.0);
                if w.is_some() || h.is_some() {
                    return (url.trim_end(), Some((w.unwrap_or(0.0), h.unwrap_or(0.0))));
                }
            }
        }
    }
    (t, None)
}

/// Box size for an image with an optional explicit size (from a `=WxH`
/// suffix or `<img width height>`), clamped to the layout maxima.
pub fn image_box_size_sized(url: &str, explicit: Option<(f32, f32)>, max_w: f32, max_h: f32) -> (f32, f32) {
    if let Some((ew, eh)) = explicit {
        if ew > 0.0 && eh > 0.0 {
            // explicit size: honored exactly — shrunk only when it exceeds
            // the layout bounds, never enlarged (the raised max_h in the
            // layout is what lets a resize drag grow past the old 6-line cap)
            let scale = (max_w / ew).min(max_h / eh).min(1.0);
            return (ew * scale, eh * scale);
        }
        let natural = image_bytes(url).and_then(|b| sniff_image_size(&b));
        if let Some((nw, nh)) = natural {
            if ew > 0.0 {
                let s = (max_w / ew).min(1.0);
                return (ew * s, nh as f32 * (ew / nw as f32) * s);
            }
            let s = (max_h / eh).min(1.0);
            return (nw as f32 * (eh / nh as f32) * s, eh * s);
        }
        if ew > 0.0 {
            return (max_w.min(ew), (max_h * 0.6).max(60.0));
        }
        return ((max_w * 0.4).max(80.0), max_h.min(eh));
    }
    image_box_size(url, max_w, max_h)
}

/// The `alt` attribute of an `<img ...>` tag, if present.
pub fn img_tag_alt(tag: &str) -> Option<String> {
    let t = tag.trim().trim_start_matches('<').trim_start();
    if !t.to_ascii_lowercase().starts_with("img") {
        return None;
    }
    let b = t.as_bytes();
    let mut i = 3;
    while i < b.len() {
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        let ns = i;
        while i < b.len() && b[i] != b'=' && !(b[i] as char).is_whitespace() && b[i] != b'>' {
            i += 1;
        }
        if i == ns {
            break;
        }
        let name = t[ns..i].to_ascii_lowercase();
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        if b.get(i) == Some(&b'=') {
            i += 1;
            while i < b.len() && (b[i] as char).is_whitespace() {
                i += 1;
            }
            let q = b.get(i).copied();
            let (val, next) = if q == Some(b'"') || q == Some(b'\'') {
                let qq = q.unwrap();
                let vs = i + 1;
                let mut ve = vs;
                while ve < b.len() && b[ve] != qq {
                    ve += 1;
                }
                (t[vs..ve].to_string(), ve + 1)
            } else {
                let vs = i;
                let mut ve = vs;
                while ve < b.len() && !(b[ve] as char).is_whitespace() && b[ve] != b'>' {
                    ve += 1;
                }
                (t[vs..ve].to_string(), ve)
            };
            if name == "alt" {
                return Some(val);
            }
            i = next;
        }
    }
    None
}

/// Parse an `<img ...>` tag: returns (src, width, height) when it has a src.
pub fn parse_img_tag(tag: &str) -> Option<(String, Option<f32>, Option<f32>)> {
    let t = tag.trim().trim_start_matches('<').trim_start();
    if !t.to_ascii_lowercase().starts_with("img") {
        return None;
    }
    let b = t.as_bytes();
    let mut i = 3; // past "img"
    let mut src: Option<String> = None;
    let mut w: Option<f32> = None;
    let mut h: Option<f32> = None;
    while i < b.len() {
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        let ns = i;
        while i < b.len() && b[i] != b'=' && !(b[i] as char).is_whitespace() && b[i] != b'>' {
            i += 1;
        }
        if i == ns {
            break;
        }
        let name = t[ns..i].to_ascii_lowercase();
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        if b.get(i) == Some(&b'=') {
            i += 1;
            while i < b.len() && (b[i] as char).is_whitespace() {
                i += 1;
            }
            let q = b.get(i).copied();
            let (val, next) = if q == Some(b'"') || q == Some(b'\'') {
                let qq = q.unwrap();
                let vs = i + 1;
                let mut ve = vs;
                while ve < b.len() && b[ve] != qq {
                    ve += 1;
                }
                (t[vs..ve].to_string(), ve + 1)
            } else {
                let vs = i;
                let mut ve = vs;
                while ve < b.len() && !(b[ve] as char).is_whitespace() && b[ve] != b'>' {
                    ve += 1;
                }
                (t[vs..ve].to_string(), ve)
            };
            match name.as_str() {
                "src" => src = Some(val),
                "width" => w = val.trim_end_matches("px").trim().parse::<f32>().ok(),
                "height" => h = val.trim_end_matches("px").trim().parse::<f32>().ok(),
                _ => {}
            }
            i = next;
        }
    }
    src.map(|s| (s, w, h))
}

/// First bytes of the image behind `url` (local file or data: URI), capped.
pub fn image_bytes(url: &str) -> Option<Vec<u8>> {
    if let Some(rest) = url.strip_prefix("data:") {
        let comma = rest.find(',')?;
        let (meta, payload) = rest.split_at(comma);
        if !meta.starts_with("image/") {
            return None;
        }
        let payload = &payload[1..];
        if meta.contains(";base64") {
            return Some(base64_decode(payload));
        }
        return Some(payload.as_bytes().to_vec()); // URL-encoded; close enough for sniffing
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    let path = if path.len() > 2 && path.starts_with('/') && path.as_bytes()[2] == b':' {
        &path[1..]
    } else {
        path
    };
    let mut f = std::fs::File::open(path).ok()?;
    use std::io::Read;
    let mut buf = Vec::with_capacity(64 * 1024);
    f.by_ref().take(256 * 1024).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Standard base64 encoding (used to embed dragged image data as a data: URI).
pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut nbits = 0;
    for &b in s.as_bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue, // '=', whitespace
        };
        acc = (acc << 6) | v as u32;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((acc >> nbits) as u8);
        }
    }
    out
}

/// Natural pixel size of an image from its header bytes, if recognized.
pub fn sniff_image_size(data: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte signature, then IHDR with width/height at offset 16.
    if data.len() >= 24 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        return Some((w, h));
    }
    // GIF: "GIF8", logical screen size at offset 6 (little-endian).
    if data.len() >= 10 && &data[..4] == b"GIF8" {
        let w = u16::from_le_bytes([data[6], data[7]]) as u32;
        let h = u16::from_le_bytes([data[8], data[9]]) as u32;
        return Some((w, h));
    }
    // BMP: "BM", width/height at offset 18 (little-endian, signed).
    if data.len() >= 26 && &data[..2] == b"BM" {
        let w = i32::from_le_bytes([data[18], data[19], data[20], data[21]]).unsigned_abs();
        let h = i32::from_le_bytes([data[22], data[23], data[24], data[25]]).unsigned_abs();
        return Some((w, h));
    }
    // WebP: RIFF....WEBP, then VP8 / VP8L / VP8X chunk.
    if data.len() >= 30 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        match &data[12..16] {
            b"VP8 " => {
                if data.len() >= 30 {
                    let w = u16::from_le_bytes([data[26], data[27]]) & 0x3fff;
                    let h = u16::from_le_bytes([data[28], data[29]]) & 0x3fff;
                    return Some((w as u32, h as u32));
                }
            }
            b"VP8L" => {
                if data.len() >= 25 {
                    let b0 = data[21] as u32;
                    let b1 = data[22] as u32;
                    let b2 = data[23] as u32;
                    let b3 = data[24] as u32;
                    let w = ((b1 & 0x3f) << 8 | b0) + 1;
                    let h = ((b3 & 0x0f) << 10 | (b2 & 0xff) << 2 | (b1 & 0xc0) >> 6) + 1;
                    return Some((w, h));
                }
            }
            b"VP8X" => {
                if data.len() >= 30 {
                    let w = (data[24] as u32 | (data[25] as u32) << 8 | (data[26] as u32) << 16) + 1;
                    let h = (data[27] as u32 | (data[28] as u32) << 8 | (data[29] as u32) << 16) + 1;
                    return Some((w, h));
                }
            }
            _ => {}
        }
        return None;
    }
    // JPEG: scan markers for SOF0..SOF15 (not DHT/DAC/RST).
    if data.len() >= 4 && data[0] == 0xff && data[1] == 0xd8 {
        let mut i = 2;
        while i + 9 < data.len() {
            if data[i] != 0xff {
                i += 1;
                continue;
            }
            let marker = data[i + 1];
            if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
                i += 2;
                continue;
            }
            let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
            if (0xc0..=0xcf).contains(&marker) && marker != 0xc4 && marker != 0xc8 && marker != 0xcc {
                let h = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
                let w = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
                return Some((w, h));
            }
            if len < 2 {
                break;
            }
            i += 2 + len;
        }
    }
    None
}

/// The layout box (width, height) for an image URL, scaled to fit
/// `max_w` × `max_h` preserving aspect. Unknown/unloadable → default box.
pub fn image_box_size(url: &str, max_w: f32, max_h: f32) -> (f32, f32) {
    let natural = image_bytes(url).and_then(|b| sniff_image_size(&b));
    match natural {
        Some((w, h)) if w > 0 && h > 0 => {
            let bw = w as f32;
            let bh = h as f32;
            let scale = (max_w / bw).min(max_h / bh).min(1.0);
            (bw * scale, bh * scale)
        }
        _ => ((max_w * 0.4).max(80.0), (max_h * 0.6).max(60.0)),
    }
}

/// True when the path has a raster/vector image extension (used to decide
/// whether a dropped file becomes an `![alt](path)` construct).
pub fn is_image_path(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico")
}
