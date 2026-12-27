// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore Brai Cyrl Deva Grek Hans Hant Hebr Jpan Kore latn ttcf

use super::*;
use alloc::vec;

type Tables = Vec<(&'static [u8; 4], Vec<u8>)>;

/// Each writing system of [`TABLE`] with its codepoint sets.
fn decoded_table() -> Vec<(WritingSystem, Vec<Vec<RangeInclusive<u32>>>)> {
    let mut table = TableReader(&TABLE);
    let mut writing_systems = Vec::new();
    while let Some((writing_system, set_count)) = table.writing_system() {
        let sets = (0..set_count).map(|_| table.set().collect()).collect();
        writing_systems.push((writing_system, sets));
    }
    writing_systems
}

/// The codepoints of the first set that the table lists for `writing_system`.
fn codepoints(writing_system: &WritingSystem) -> Vec<u32> {
    let (_, sets) = decoded_table().into_iter().find(|(ws, _)| ws == writing_system).unwrap();
    sets[0].iter().flat_map(|range| range.clone()).collect()
}

fn cmap(codepoints: &[u32]) -> Vec<u8> {
    let mut subtable = Vec::new();
    subtable.extend(12u16.to_be_bytes());
    subtable.extend(0u16.to_be_bytes());
    subtable.extend((16 + 12 * codepoints.len() as u32).to_be_bytes());
    subtable.extend(0u32.to_be_bytes());
    subtable.extend((codepoints.len() as u32).to_be_bytes());
    for &c in codepoints {
        subtable.extend(c.to_be_bytes());
        subtable.extend(c.to_be_bytes());
        subtable.extend(1u32.to_be_bytes());
    }
    let mut table = Vec::new();
    table.extend(0u16.to_be_bytes());
    table.extend(1u16.to_be_bytes());
    table.extend(3u16.to_be_bytes());
    table.extend(10u16.to_be_bytes());
    table.extend(12u32.to_be_bytes());
    table.extend(subtable);
    table
}

fn os2(code_page_range_1: u32) -> Vec<u8> {
    let mut table = vec![0; 86];
    table[0..2].copy_from_slice(&1u16.to_be_bytes());
    table[78..82].copy_from_slice(&code_page_range_1.to_be_bytes());
    table
}

/// A `GSUB` table with an empty script table for each of `scripts`, and no features or lookups.
fn gsub(scripts: &[&[u8; 4]]) -> Vec<u8> {
    let script_list_len = 2 + 6 * scripts.len() + 4 * scripts.len();
    let mut table = Vec::new();
    table.extend(1u16.to_be_bytes());
    table.extend(0u16.to_be_bytes());
    table.extend(10u16.to_be_bytes());
    table.extend((10 + script_list_len as u16).to_be_bytes());
    table.extend((12 + script_list_len as u16).to_be_bytes());
    table.extend((scripts.len() as u16).to_be_bytes());
    for (i, tag) in scripts.iter().enumerate() {
        table.extend(*tag);
        table.extend((2 + 6 * scripts.len() as u16 + 4 * i as u16).to_be_bytes());
    }
    table.extend(vec![0; 4 * scripts.len()]);
    table.extend(0u16.to_be_bytes());
    table.extend(0u16.to_be_bytes());
    table
}

/// A font file, or a font collection if `fonts` has more than one font.
fn font_file(fonts: &[Tables]) -> Vec<u8> {
    let header_len = if fonts.len() > 1 { 12 + 4 * fonts.len() } else { 0 };
    let directories_len: usize = fonts.iter().map(|tables| 12 + 16 * tables.len()).sum();
    let mut out = Vec::new();
    if fonts.len() > 1 {
        out.extend(b"ttcf");
        out.extend(0x0001_0000u32.to_be_bytes());
        out.extend((fonts.len() as u32).to_be_bytes());
        let mut offset = header_len;
        for tables in fonts {
            out.extend((offset as u32).to_be_bytes());
            offset += 12 + 16 * tables.len();
        }
    }
    let mut data = Vec::new();
    for tables in fonts {
        let mut tables = tables.clone();
        tables.sort_by_key(|(tag, _)| **tag);
        out.extend(0x0001_0000u32.to_be_bytes());
        out.extend((tables.len() as u16).to_be_bytes());
        out.extend([0; 6]);
        for (tag, table) in tables {
            out.extend(tag);
            out.extend(0u32.to_be_bytes());
            out.extend(((header_len + directories_len + data.len()) as u32).to_be_bytes());
            out.extend((table.len() as u32).to_be_bytes());
            data.extend(table);
            data.resize(data.len().next_multiple_of(4), 0);
        }
    }
    out.extend(data);
    out
}

#[test]
fn table_holds_the_generated_codepoint_sets() {
    // The table that `encode` builds at compile time decodes to the sets in the generated source.
    let generated: Vec<_> = writing_systems::WRITING_SYSTEMS
        .iter()
        .map(|(writing_system, sets)| {
            let sets = sets
                .iter()
                .map(|text| {
                    let mut ranges = Vec::new();
                    let mut pos = 0;
                    while let Some((start, end, next)) = next_range(text.as_bytes(), pos) {
                        ranges.push(start..=end);
                        pos = next;
                    }
                    ranges
                })
                .collect();
            (*writing_system, sets)
        })
        .collect();
    assert_eq!(decoded_table(), generated);
}

#[test]
fn inter_supports_its_european_scripts() {
    // Inter covers Latin, Greek, and Cyrillic, and maps a few Bopomofo tone marks that don't make
    // it a Bopomofo font.
    let font = include_bytes!("../sharedfontique/Inter-VariableFont.ttf");
    assert_eq!(format(&font_file_writing_systems(font)), "Cyrl Grek Latn");
}

#[test]
fn incomplete_orthography_is_not_supported() {
    // A font missing one character of each Latin orthography doesn't support Latin.
    let mut latin = codepoints(b"Latn");
    let font = font_file(&[vec![(b"cmap", cmap(&latin))]]);
    assert!(font_file_writing_systems(&font)[0].contains(b"Latn"));

    latin.retain(|&c| c != 'Z' as u32);
    let font = font_file(&[vec![(b"cmap", cmap(&latin))]]);
    assert!(!font_file_writing_systems(&font)[0].contains(b"Latn"));
}

#[test]
fn single_cjk_code_page_excludes_the_other_cjk_writing_systems() {
    // A font mapping the samples of all four CJK writing systems supports all of them,
    // unless it declares exactly one CJK code page in its OS/2 table.
    let mut all_cjk: Vec<u32> = CJK.iter().flat_map(codepoints).collect();
    all_cjk.sort();
    let cjk_of = |code_pages: u32| {
        let font = font_file(&[vec![(b"cmap", cmap(&all_cjk)), (b"OS/2", os2(code_pages))]]);
        let mut fonts = font_file_writing_systems(&font);
        fonts[0].retain(|ws| CJK.contains(ws));
        format(&fonts)
    };
    assert_eq!(cjk_of(0), "Hans Hant Jpan Kore");
    assert_eq!(cjk_of(1 << 17), "Jpan");
    assert_eq!(cjk_of(1 << 18), "Hans");
    assert_eq!(cjk_of(1 << 19), "Kore");
    assert_eq!(cjk_of(1 << 20), "Hant");
    assert_eq!(cjk_of((1 << 17) | (1 << 20)), "Hans Hant Jpan Kore");
}

#[test]
fn complex_script_needs_shaping_rules() {
    // Devanagari glyphs without Devanagari shaping rules don't count as Devanagari support.
    let devanagari = cmap(&codepoints(b"Deva"));
    let without_rules =
        font_file(&[vec![(b"cmap", devanagari.clone()), (b"GSUB", gsub(&[b"latn"]))]]);
    assert!(!font_file_writing_systems(&without_rules)[0].contains(b"Deva"));

    let with_rules = font_file(&[vec![(b"cmap", devanagari), (b"GSUB", gsub(&[b"dev2"]))]]);
    assert!(font_file_writing_systems(&with_rules)[0].contains(b"Deva"));
}

#[test]
fn script_without_orthography_uses_samples() {
    // Scripts that no fontconfig orthography covers, such as Braille, are detected from samples.
    let font = font_file(&[vec![(b"cmap", cmap(&codepoints(b"Brai")))]]);
    assert_eq!(format(&font_file_writing_systems(&font)), "Brai");
}

#[test]
fn collection_reports_each_font() {
    // The writing systems of a font collection are listed per font, by face index.
    let hebrew = vec![(b"cmap", cmap(&codepoints(b"Hebr")))];
    let thai = vec![(b"cmap", cmap(&codepoints(b"Thai")))];
    let fonts = font_file_writing_systems(&font_file(&[hebrew, thai]));
    assert_eq!(format(&fonts), "Hebr;Thai");
    assert_eq!(parse(&format(&fonts)), fonts);
}

#[test]
fn invalid_font_has_no_writing_systems() {
    assert!(font_file_writing_systems(b"not a font").is_empty());
    assert!(parse(&format(&[])).is_empty());
}

#[test]
fn locale_selects_cjk_writing_system() {
    for (locale, expected) in [
        ("ja_JP.UTF-8", Some(b"Jpan")),
        ("ko-KR", Some(b"Kore")),
        ("zh-CN", Some(b"Hans")),
        ("zh_TW", Some(b"Hant")),
        ("zh-Hant", Some(b"Hant")),
        ("zh-HK", Some(b"Hant")),
        ("zh-Hans-HK", Some(b"Hans")),
        ("de-DE", None),
        ("", None),
    ] {
        assert_eq!(cjk_writing_system_for_locale(locale).as_ref(), expected, "{locale}");
    }
}
