// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore mkfifo
//! Loads the images of untrusted Markdown from a trusted directory.

use crate::graphics::Image;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

pub(super) struct ImageLoader {
    /// The real path of the base directory, or `None` when nothing can be loaded from it.
    base_dir: Option<PathBuf>,
    /// By real path, so that a repeated image is read and kept once.
    loaded: BTreeMap<PathBuf, Option<Image>>,
}

impl ImageLoader {
    pub(super) fn new(base_dir: &Path) -> Self {
        let base_dir = base_dir.canonicalize().ok().filter(|dir| dir.is_dir());
        Self { base_dir, loaded: Default::default() }
    }

    pub(super) fn load(&mut self, src: &str) -> Option<Image> {
        if i_slint_common::styled_text::url_scheme(src).is_some() {
            return None;
        }
        // Refuse what the text alone rules out before the file system sees it:
        // Windows contacts the server of a network path when it resolves it.
        let names = names_below(src)?;
        let base_dir = self.base_dir.as_ref()?;
        let mut path = base_dir.clone();
        path.extend(names);
        let path = path.canonicalize().ok()?;
        if !path.starts_with(base_dir) {
            return None;
        }
        self.loaded.entry(path).or_insert_with_key(|path| load_file(path)).clone()
    }
}

fn load_file(path: &Path) -> Option<Image> {
    // Opening a named pipe blocks.
    if !path.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return None;
    }
    crate::graphics::load_raster_file(path, || {
        let mut file = std::fs::File::open(path).ok()?;
        // What was opened, in case the path was replaced after the check.
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data).ok()?;
        Some(data)
    })
}

/// The names that lead from a directory to `src`, with each `..` applied to the text.
/// `None` if `src` leaves the directory that way.
fn names_below(src: &str) -> Option<Vec<&OsStr>> {
    let mut names = Vec::new();
    for component in Path::new(src).components() {
        match component {
            // On Windows, a name such as `C:x` after the first replaces the path it's pushed on.
            Component::Normal(name)
                if matches!(Path::new(name).components().next(), Some(Component::Normal(_))) =>
            {
                names.push(name)
            }
            Component::CurDir => {}
            Component::ParentDir => {
                names.pop()?;
            }
            _ => return None,
        }
    }
    Some(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::styled_text::{StyledText, get_raw_text};
    use std::string::{String, ToString};

    /// A temporary directory with `base/`, the base directory, and `outside.png` next to it.
    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let fixture = Self { dir: tempfile::tempdir().unwrap() };
            std::fs::create_dir(fixture.base()).unwrap();
            write_png(&fixture.dir.path().join("outside.png"), 9);
            fixture
        }

        fn base(&self) -> PathBuf {
            self.dir.path().join("base")
        }

        fn write(&self, name: &str, data: &[u8]) {
            let path = self.base().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        }

        /// The width of the image that `src` loads.
        fn width(&self, src: &str) -> Option<u32> {
            width_from(&self.base(), src)
        }
    }

    fn png(width: u32) -> Vec<u8> {
        let mut data = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(width, 1).write_to(&mut data, image::ImageFormat::Png).unwrap();
        data.into_inner()
    }

    fn write_png(path: &Path, width: u32) {
        std::fs::write(path, png(width)).unwrap();
    }

    fn images_of(text: &StyledText) -> Vec<Option<Image>> {
        text.paragraphs.iter().flat_map(|p| &p.images).map(|i| i.image.clone()).collect()
    }

    fn width_from(base_dir: &Path, src: &str) -> Option<u32> {
        let markdown = std::format!("![alt](<{}>)", src.replace('\\', r"\\"));
        let text = StyledText::from_markdown_with_images(&markdown, base_dir).unwrap();
        assert_eq!(get_raw_text(&text), "alt", "{src}");
        let images = images_of(&text);
        assert_eq!(images.len(), 1, "{src}");
        images[0].as_ref().map(|image| image.size().width)
    }

    /// Relative sources load, as written by the Markdown parser.
    #[test]
    fn loads_files_inside_the_base_dir() {
        let fixture = Fixture::new();
        fixture.write("a.png", &png(2));
        fixture.write("sub/b c.png", &png(3));
        fixture.write("@lib/d.png", &png(4));
        fixture.write("e%20f.png", &png(5));
        for (src, width) in [
            ("a.png", 2),
            ("./a.png", 2),
            ("sub/b c.png", 3),
            ("sub/../a.png", 2),
            ("missing/../a.png", 2),
            ("@lib/d.png", 4),
            // No percent-decoding.
            ("e%20f.png", 5),
        ] {
            assert_eq!(fixture.width(src), Some(width), "{src}");
        }
    }

    /// Every other source shows its alt text, even one that names a readable file.
    #[test]
    fn refuses_sources_that_are_not_a_file_inside_the_base_dir() {
        let fixture = Fixture::new();
        fixture.write("a.png", &png(2));
        fixture.write("sub/b.png", &png(3));
        let inside = fixture.base().join("a.png");
        let outside = fixture.dir.path().join("outside.png");
        for src in [
            "",
            ".",
            "sub",
            "missing.png",
            "../outside.png",
            "sub/../../outside.png",
            // These come back in, but leave on the way.
            "../base/a.png",
            "sub/../../base/a.png",
            "%2e%2e/outside.png",
            inside.to_str().unwrap(),
            outside.to_str().unwrap(),
            "file:a.png",
            "data:image/png;base64,iVBORw0KGgo=",
            r"..\outside.png",
            r"C:\outside.png",
            "C:outside.png",
            "./C:outside.png",
            r"\outside.png",
            r"\\server\share\a.png",
            r"\\?\C:\outside.png",
            "//server/share/a.png",
        ] {
            assert_eq!(fixture.width(src), None, "{src}");
        }
    }

    /// A name that looks like a URL needs `./` to be a path.
    #[cfg(unix)]
    #[test]
    fn refuses_url_schemes() {
        let fixture = Fixture::new();
        fixture.write("my:file.png", &png(2));
        assert_eq!(fixture.width("my:file.png"), None);
        assert_eq!(fixture.width("./my:file.png"), Some(2));
    }

    /// The real path of a link decides whether it is inside the base directory.
    #[cfg(unix)]
    #[test]
    fn follows_symlinks_only_inside_the_base_dir() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        fixture.write("a.png", &png(2));
        let base = fixture.base();
        symlink(base.join("a.png"), base.join("in.png")).unwrap();
        symlink(fixture.dir.path().join("outside.png"), base.join("out.png")).unwrap();
        symlink(fixture.dir.path(), base.join("up")).unwrap();
        symlink(&base, fixture.dir.path().join("link_to_base")).unwrap();
        assert_eq!(fixture.width("in.png"), Some(2));
        assert_eq!(fixture.width("out.png"), None);
        assert_eq!(fixture.width("up/outside.png"), None);
        assert_eq!(width_from(&fixture.dir.path().join("link_to_base"), "a.png"), Some(2));
    }

    /// A base directory that is missing, a file or empty loads nothing.
    #[test]
    fn loads_nothing_without_a_base_dir() {
        let fixture = Fixture::new();
        fixture.write("a.png", &png(2));
        assert_eq!(width_from(&fixture.base().join("missing"), "a.png"), None);
        // A file as the base directory would otherwise be what `.` names.
        assert_eq!(width_from(&fixture.base().join("a.png"), "."), None);
        assert!(ImageLoader::new(Path::new("")).base_dir.is_none());
    }

    /// The text of a source alone decides whether it can stay below the base directory.
    #[test]
    fn names_below_applies_parent_directories_to_the_text() {
        let names = |src| {
            names_below(src).map(|names| {
                names.into_iter().map(|name| name.to_str().unwrap()).collect::<Vec<_>>()
            })
        };
        assert_eq!(names("a.png"), Some(std::vec!["a.png"]));
        assert_eq!(names("./a/b.png"), Some(std::vec!["a", "b.png"]));
        assert_eq!(names("a/../b.png"), Some(std::vec!["b.png"]));
        assert_eq!(names("a/.."), Some(std::vec![]));
        for src in ["..", "a/../..", "../base/a.png", "a/../../a.png", "/a.png"] {
            assert_eq!(names(src), None, "{src}");
        }
        #[cfg(windows)]
        {
            assert_eq!(names(r"a\..\b.png"), Some(std::vec!["b.png"]));
            for src in [
                r"..\a.png",
                r"C:\a.png",
                "C:a.png",
                "./C:a.png",
                "a/C:b.png",
                r"\a.png",
                r"\\server\share\a.png",
                r"\\?\C:\a.png",
                "//server/share/a.png",
            ] {
                assert_eq!(names(src), None, "{src}");
            }
        }
    }

    /// Runs `load` in a thread, so that a load that blocks on a pipe fails the test.
    #[cfg(unix)]
    fn assert_does_not_block(load: impl FnOnce() + Send + 'static) {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            load();
            sender.send(()).unwrap();
        });
        receiver.recv_timeout(std::time::Duration::from_secs(10)).expect("the load blocked");
    }

    #[cfg(unix)]
    fn make_pipe(path: &Path) {
        assert!(std::process::Command::new("mkfifo").arg(path).status().unwrap().success());
    }

    /// A named pipe in the base directory fails without blocking.
    #[cfg(unix)]
    #[test]
    fn does_not_open_a_named_pipe() {
        let fixture = Fixture::new();
        make_pipe(&fixture.base().join("pipe.png"));
        assert_does_not_block(move || assert_eq!(fixture.width("pipe.png"), None));
    }

    fn svg(href: &str) -> String {
        std::format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{href}" width="4" height="4"/></svg>"#
        )
    }

    /// An SVG can name any file, so none is loaded, whatever its name says.
    #[test]
    fn refuses_svg() {
        let fixture = Fixture::new();
        let plain = svg("x.png");
        // A gzip stream of an empty SVG.
        let compressed = gzip(svg("").as_bytes());
        #[cfg(feature = "svg")]
        assert!(Image::load_from_svg_data(&compressed).is_ok());
        let with_comment = std::format!("\n<!-- a comment -->{plain}");
        let with_declaration = std::format!(r#"<?xml version="1.0"?>{plain}"#);
        for (name, data) in [
            ("a.svg", plain.as_bytes()),
            ("b.svgz", &compressed),
            ("c.SVG", plain.as_bytes()),
            ("d.png", plain.as_bytes()),
            ("e.png", with_declaration.as_bytes()),
            ("f.png", &compressed),
            ("g", plain.as_bytes()),
            ("h.dat", with_comment.as_bytes()),
            ("k.tga", plain.as_bytes()),
            ("l.tga", &compressed),
            // A PNG with an SVG name is refused too, as `Image::load_from_path` refuses it.
            ("i.svg", &png(2)),
            ("j.svgz", &png(2)),
        ] {
            fixture.write(name, data);
            assert_eq!(fixture.width(name), None, "{name}");
        }
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        !crc
    }

    /// `data` in a gzip stream, without compression.
    fn gzip(data: &[u8]) -> Vec<u8> {
        let length = u16::try_from(data.len()).unwrap();
        let mut stream = std::vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 1];
        stream.extend(length.to_le_bytes());
        stream.extend((!length).to_le_bytes());
        stream.extend(data);
        stream.extend(crc32(data).to_le_bytes());
        stream.extend(u32::from(length).to_le_bytes());
        stream
    }

    /// Loading leaves a file outside the base directory alone when an SVG names it.
    #[cfg(unix)]
    #[test]
    fn opens_nothing_that_an_svg_names() {
        let fixture = Fixture::new();
        let pipe = fixture.dir.path().join("pipe");
        make_pipe(&pipe);
        let plain = svg(pipe.to_str().unwrap());
        #[cfg(feature = "svg")]
        assert!(Image::load_from_svg_data(&gzip(svg("").as_bytes())).is_ok());
        let compressed = gzip(plain.as_bytes());
        let files = [
            ("a.svg", plain.as_bytes()),
            ("b.svgz", &compressed),
            ("c.png", plain.as_bytes()),
            ("d.dat", plain.as_bytes()),
            ("e.tga", plain.as_bytes()),
            ("f", plain.as_bytes()),
            ("g.png", &compressed),
            ("h.tga", &compressed),
        ];
        for (name, data) in files {
            fixture.write(name, data);
        }
        let names = files.map(|(name, _)| name);
        assert_does_not_block(move || {
            for name in names {
                assert_eq!(fixture.width(name), None, "{name}");
            }
        });
    }

    /// A file that isn't an image, or whose pixels are broken, shows its alt text.
    #[test]
    fn refuses_files_that_cannot_be_decoded() {
        let fixture = Fixture::new();
        fixture.write("text.png", b"not an image");
        fixture.write("empty.png", b"");
        // The header is intact, the pixel data is not.
        let data = png(2);
        fixture.write("broken.png", &data[..data.len() - 20]);
        assert!(Image::load_from_path(&fixture.base().join("broken.png")).is_ok());
        for src in ["text.png", "empty.png", "broken.png"] {
            assert_eq!(fixture.width(src), None, "{src}");
        }
    }

    /// Puts another size in the header of a PNG.
    fn declare_size(mut data: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
        data[16..20].copy_from_slice(&width.to_be_bytes());
        data[20..24].copy_from_slice(&height.to_be_bytes());
        let crc = crc32(&data[12..29]);
        data[29..33].copy_from_slice(&crc.to_be_bytes());
        data
    }

    /// A header can't make the loader allocate for the size it declares.
    #[test]
    fn refuses_a_small_file_that_declares_a_huge_image() {
        let fixture = Fixture::new();
        fixture.write("huge.png", &declare_size(png(1), 100_000, 100_000));
        let image = Image::load_from_path(&fixture.base().join("huge.png")).unwrap();
        assert_eq!(image.size().width, 100_000);
        assert_eq!(fixture.width("huge.png"), None);
    }

    /// The decoder's limit counts one byte per pixel of a gray image, drawing needs four.
    #[cfg(feature = "image-default-formats")]
    #[test]
    fn refuses_an_image_that_is_too_large_to_draw() {
        let fixture = Fixture::new();
        for (name, width, height) in [("small.pgm", 2, 1), ("large.pgm", 16384, 8193)] {
            let header = std::format!("P5 {width} {height} 255\n");
            fixture.write(name, header.as_bytes());
            let file = std::fs::File::options().write(true).open(fixture.base().join(name));
            // A sparse file of black pixels.
            file.unwrap().set_len(header.len() as u64 + width * height).unwrap();
        }
        assert_eq!(fixture.width("small.pgm"), Some(2));
        assert_eq!(fixture.width("large.pgm"), None);
    }

    /// TGA has no signature, so its name alone tells the format.
    #[cfg(feature = "image-default-formats")]
    #[test]
    fn loads_tga_by_its_name() {
        let fixture = Fixture::new();
        let mut data = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(3, 1).write_to(&mut data, image::ImageFormat::Tga).unwrap();
        fixture.write("a.tga", &data.into_inner());
        assert_eq!(fixture.width("a.tga"), Some(3));
    }

    /// An image of a format that can animate loads, as a still one does.
    #[cfg(feature = "image-default-formats")]
    #[test]
    fn loads_formats_that_can_animate() {
        let fixture = Fixture::new();
        let mut data = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(3, 1).write_to(&mut data, image::ImageFormat::Gif).unwrap();
        fixture.write("a.gif", &data.into_inner());
        assert_eq!(fixture.width("a.gif"), Some(3));
    }

    /// The image keeps what was checked, so drawing doesn't read a file that was replaced.
    #[test]
    fn a_loaded_image_does_not_read_the_file_again() {
        let fixture = Fixture::new();
        fixture.write("a.png", &png(2));
        let text = StyledText::from_markdown_with_images("![](a.png)", &fixture.base()).unwrap();
        let image = images_of(&text).remove(0).unwrap();
        fixture.write("a.png", svg("x.png").as_bytes());
        assert_eq!(image.to_rgba8().unwrap().width(), 2);
    }

    /// Another spelling of a loaded file takes the same image, without a new read.
    #[test]
    fn reads_a_repeated_image_once() {
        let fixture = Fixture::new();
        fixture.write("a.png", &png(2));
        let mut loader = ImageLoader::new(&fixture.base());
        assert!(loader.load("a.png").is_some());
        fixture.write("a.png", "not an image".to_string().as_bytes());
        assert!(loader.load("./a.png").is_some());
    }
}
