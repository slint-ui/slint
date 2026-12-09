//! Round-trip: clipboard bitmap -> PNG data: URI -> core image loader.
//! Mirrors the arboard encode in src/app_wiring.rs (Ctrl+V image paste).

#[test]
fn png_data_uri_roundtrip() {
    let (w, h) = (3u32, 2u32);
    let mut rgba = Vec::new();
    for _ in 0..w * h {
        rgba.extend_from_slice(&[200u8, 30, 40, 255]);
    }
    let mut out: Vec<u8> = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wtr = enc.write_header().unwrap();
        wtr.write_image_data(&rgba).unwrap();
    }
    let uri = format!("data:image/png;base64,{}", slint_markdown_core::image::base64_encode(&out));
    assert!(slint_markdown_core::image::url_loadable(&uri));
    let bytes = slint_markdown_core::image::image_bytes(&uri).unwrap();
    assert_eq!(slint_markdown_core::image::sniff_image_size(&bytes), Some((w, h)));
}
