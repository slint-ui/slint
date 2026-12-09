//! Scratch tool: probe a PNG for the active-band color and dark caret pixels.
//! Usage: pixprobe <png>

use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: pixprobe <png>");
    let file = std::fs::File::open(Path::new(path)).unwrap();
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(1 << 26)];
    let info = reader.next_frame(&mut buf).unwrap();
    let (w, h) = (info.width as usize, info.height as usize);
    let bytes = &buf[..info.buffer_size()];
    let ch = info.color_type.samples();
    let px = |x: usize, y: usize| -> (u8, u8, u8) {
        let i = (y * w + x) * ch;
        (bytes[i], bytes[i + 1], bytes[i + 2])
    };
    // band color #f4f7ff = (244,247,255); find rows with many such pixels
    println!("size {}x{}", w, h);
    let mut y = 0;
    while y < h {
        let mut count = 0;
        for x in 0..w {
            let (r, g, b) = px(x, y);
            if r >= 240 && r <= 250 && g >= 243 && g <= 251 && b >= 253 {
                count += 1;
            }
        }
        if count > w / 3 {
            let mut y2 = y;
            while y2 + 1 < h {
                let mut c2 = 0;
                for x in 0..w {
                    let (r, g, b) = px(x, y2 + 1);
                    if r >= 240 && r <= 250 && g >= 243 && g <= 251 && b >= 253 {
                        c2 += 1;
                    }
                }
                if c2 > w / 3 {
                    y2 += 1;
                } else {
                    break;
                }
            }
            println!("band rows y={}..={}", y, y2);
            y = y2 + 1;
        } else {
            y += 1;
        }
    }
    // row dump: print color runs along a given row
    if args.get(2).map(|s| s == "row").unwrap_or(false) {
        let y: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(35);
        let mut last = (255u8, 255u8, 255u8);
        let mut start = 0;
        for x in 0..=w {
            let c = if x < w { px(x, y) } else { (255, 255, 255) };
            if c != last {
                if x > start {
                    println!("row {y}: x={start}..{} rgb={last:?}", x - 1);
                }
                last = c;
                start = x;
            }
        }
        return;
    }
    // vscan <y0> <y1>: for each x, count dark pixels in rows y0..=y1; print
    // columns with >=70% coverage (caret bar) and the rightmost dark pixel
    // (painted text edge)
    if args.get(2).map(|s| s == "vscan").unwrap_or(false) {
        let y0: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
        let y1: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
        let rows = (y1 - y0 + 1).max(1);
        let mut bars: Vec<usize> = Vec::new();
        let mut rightmost = 0usize;
        for x in 0..w {
            let mut dark = 0;
            for y in y0..=y1.min(h - 1) {
                let (r, g, b) = px(x, y);
                if r < 120 && g < 120 && b < 120 {
                    dark += 1;
                }
            }
            if dark * 10 >= rows * 7 {
                bars.push(x);
            }
            if dark > 0 && x > rightmost {
                rightmost = x;
            }
        }
        // group consecutive bar columns
        let mut groups: Vec<(usize, usize)> = Vec::new();
        for x in bars {
            if let Some(g) = groups.last_mut() {
                if x == g.1 + 1 {
                    g.1 = x;
                } else {
                    groups.push((x, x));
                }
            } else {
                groups.push((x, x));
            }
        }
        println!("vscan rows {y0}..={y1}: bar groups {:?} rightmost-dark={rightmost}", groups);
        return;
    }
    // column dump: print color at x=500 for every row where it changes
    if args.get(2).map(|s| s == "col").unwrap_or(false) {
        let x: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(500);
        let mut last = (255u8, 255u8, 255u8);
        for y in 0..h {
            let c = px(x, y);
            if c != last {
                println!("y={y} rgb={c:?}");
                last = c;
            }
        }
        return;
    }
    // coarse ascii art: 8x8 blocks -> char
    {
        let cw = 8usize;
        let chh = 8usize;
        println!("--- ascii {}x{} (cell {}x{}) ---", w / cw, h / chh, cw, chh);
        for cy in 0..h / chh {
            let mut row = String::new();
            for cx in 0..w / cw {
                let mut dark = 0;
                let mut band = 0;
                let mut total = 0;
                for yy in 0..chh {
                    for xx in 0..cw {
                        let (r, g, b) = px(cx * cw + xx, cy * chh + yy);
                        total += 1;
                        if r < 120 && g < 120 && b < 120 {
                            dark += 1;
                        }
                        if r >= 235 && r <= 252 && g >= 240 && b >= 250 {
                            band += 1;
                        }
                    }
                }
                row.push(if dark > 4 {
                    '#'
                } else if dark > 0 {
                    '.'
                } else if band > total / 2 {
                    ':'
                } else {
                    ' '
                });
            }
            println!("{row}");
        }
    }
    // text rows: rows with many dark pixels
    {
        let mut y = 0;
        while y < h {
            let mut count = 0;
            for x in 0..w {
                let (r, g, b) = px(x, y);
                if r < 120 && g < 120 && b < 120 {
                    count += 1;
                }
            }
            if count > 3 {
                let mut y2 = y;
                while y2 + 1 < h {
                    let mut c2 = 0;
                    for x in 0..w {
                        let (r, g, b) = px(x, y2 + 1);
                        if r < 120 && g < 120 && b < 120 {
                            c2 += 1;
                        }
                    }
                    if c2 > 3 {
                        y2 += 1;
                    } else {
                        break;
                    }
                }
                println!("textrow y={}..={}", y, y2);
                y = y2 + 1;
            } else {
                y += 1;
            }
        }
    }
    // caret: dark vertical bar (r,g,b all < 90) taller than 10px
    for x in 0..w {
        let mut run = 0;
        let mut start = 0;
        for y in 0..h {
            let (r, g, b) = px(x, y);
            if r < 90 && g < 90 && b < 90 {
                if run == 0 {
                    start = y;
                }
                run += 1;
            } else {
                if run >= 12 {
                    println!("darkbar x={} y={}..{} h={}", x, start, y - 1, run);
                }
                run = 0;
            }
        }
        if run >= 12 {
            println!("darkbar x={} y={}..{} h={}", x, start, h - 1, run);
        }
    }
}
