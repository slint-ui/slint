// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Detects the writing systems a font supports, to use it as fallback font for them.
//!
//! The codepoint sets that fonts are tested against are in `font_coverage/writing_systems.rs`,
//! whose header explains where they come from.

// cSpell: ignore bng2 Cyrl dev2 gjr2 Grek gujr gur2 Gurmukhi Hang Hani Hans Hant Hira Jpan Kana khmr knd2 knda Kore mlm2 mlym mort morx mym2 mymr Nkoo Odia ory2 orya Sinhala syrc taml tel2 telu thaa Thaana tibt tml2

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::RangeInclusive;
use skrifa::MetadataProvider as _;
use skrifa::raw::{FileRef, FontRef, TableProvider as _, types::Tag};

/// An ISO 15924 script code.
/// The CJK writing systems use the codes `Jpan`, `Kore`, `Hans`, and `Hant`.
pub type WritingSystem = [u8; 4];

mod writing_systems;

/// [`writing_systems::WRITING_SYSTEMS`] in a compact encoding, so that the binary doesn't hold
/// the hex text.
/// Each writing system is its code, its number of codepoint sets, and the sets.
/// A set is its number of ranges, then two varints per range:
/// the distance from the previous range's end, and the length minus one.
static TABLE: [u8; TABLE_LEN] = encode::<TABLE_LEN>(writing_systems::WRITING_SYSTEMS).0;
const TABLE_LEN: usize = encode::<0>(writing_systems::WRITING_SYSTEMS).1;

/// The CJK writing systems, in the order of their code page bits 17 to 20 in the `OS/2` table.
const CJK: [WritingSystem; 4] = [*b"Jpan", *b"Hans", *b"Kore", *b"Hant"];

/// The scripts that render wrongly without shaping rules, with their OpenType script tags.
const SCRIPTS_NEEDING_SHAPING: &[(WritingSystem, &[&[u8; 4]])] = &[
    (*b"Beng", &[b"beng", b"bng2"]), // Bengali
    (*b"Deva", &[b"deva", b"dev2"]), // Devanagari
    (*b"Gujr", &[b"gujr", b"gjr2"]), // Gujarati
    (*b"Guru", &[b"guru", b"gur2"]), // Gurmukhi
    (*b"Khmr", &[b"khmr"]),          // Khmer
    (*b"Knda", &[b"knda", b"knd2"]), // Kannada
    (*b"Mlym", &[b"mlym", b"mlm2"]), // Malayalam
    (*b"Mymr", &[b"mymr", b"mym2"]), // Myanmar
    (*b"Nkoo", &[b"nko "]),          // N'Ko
    (*b"Orya", &[b"orya", b"ory2"]), // Odia
    (*b"Sinh", &[b"sinh"]),          // Sinhala
    (*b"Syrc", &[b"syrc"]),          // Syriac
    (*b"Taml", &[b"taml", b"tml2"]), // Tamil
    (*b"Telu", &[b"telu", b"tel2"]), // Telugu
    (*b"Thaa", &[b"thaa"]),          // Thaana
    (*b"Tibt", &[b"tibt"]),          // Tibetan
];

/// Returns the writing systems that `font` supports, sorted.
///
/// A font supports a writing system when it maps all codepoints of one of the writing system's
/// sets, and has shaping rules for it if the script needs them.
pub fn writing_systems(font: &FontRef<'_>) -> Vec<WritingSystem> {
    let charmap = font.charmap();
    let maps = |c| charmap.map(c).is_some();
    let mut supported = Vec::new();
    let mut table = TableReader(&TABLE);
    while let Some((writing_system, set_count)) = table.writing_system() {
        let mut maps_a_set = false;
        for _ in 0..set_count {
            // Reads every range, even after one fails, since the next set follows them.
            let mut maps_set = true;
            for mut range in table.set() {
                maps_set = maps_set && range.all(maps);
            }
            maps_a_set |= maps_set;
        }
        if maps_a_set && has_shaping_rules(font, &writing_system) {
            supported.push(writing_system);
        }
    }
    // Fontconfig's rule: a font that declares exactly one CJK code page doesn't support the
    // other CJK writing systems, even though their Han characters overlap.
    if let Some(exclusive) = exclusive_cjk_writing_system(font) {
        supported.retain(|ws| !CJK.contains(ws) || *ws == exclusive);
    }
    supported
}

/// Returns the writing systems of each font in the font file `data`, by face index.
pub fn font_file_writing_systems(data: &[u8]) -> Vec<Vec<WritingSystem>> {
    match FileRef::new(data) {
        Ok(FileRef::Font(font)) => alloc::vec![writing_systems(&font)],
        Ok(FileRef::Collection(collection)) => collection
            .iter()
            .map(|font| font.map(|font| writing_systems(&font)).unwrap_or_default())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Formats the result of [`font_file_writing_systems`] as text, such as `Cyrl Grek Latn`,
/// with a `;` between the fonts of a collection.
pub fn format(fonts: &[Vec<WritingSystem>]) -> String {
    let font_strings: Vec<String> = fonts
        .iter()
        .map(|writing_systems| {
            writing_systems
                .iter()
                .map(|ws| core::str::from_utf8(ws).expect("writing systems are ASCII"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    font_strings.join(";")
}

/// Parses the output of [`format()`].
pub fn parse(text: &str) -> Vec<Vec<WritingSystem>> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split(';')
        .map(|font| {
            font.split_ascii_whitespace().filter_map(|ws| ws.as_bytes().try_into().ok()).collect()
        })
        .collect()
}

/// Returns the Unicode scripts of the text that a font supporting `writing_system` renders.
pub fn scripts(writing_system: &WritingSystem) -> &[WritingSystem] {
    const JAPANESE: &[WritingSystem] = &[*b"Hani", *b"Hira", *b"Kana"];
    const KOREAN: &[WritingSystem] = &[*b"Hang", *b"Hani"];
    const CHINESE: &[WritingSystem] = &[*b"Hani"];
    match writing_system {
        b"Jpan" => JAPANESE,
        b"Kore" => KOREAN,
        b"Hans" | b"Hant" => CHINESE,
        _ => core::slice::from_ref(writing_system),
    }
}

/// Returns the CJK writing system of text in `locale`, such as `Jpan` for `ja_JP.UTF-8`.
pub fn cjk_writing_system_for_locale(locale: &str) -> Option<WritingSystem> {
    let locale = locale.split('.').next().unwrap_or_default().to_ascii_lowercase();
    let mut subtags = locale.split(['-', '_']);
    match subtags.next()? {
        "ja" => Some(*b"Jpan"),
        "ko" => Some(*b"Kore"),
        "zh" => {
            let subtags: Vec<_> = subtags.collect();
            let traditional = !subtags.contains(&"hans")
                && subtags.iter().any(|s| matches!(*s, "hant" | "tw" | "hk" | "mo"));
            Some(if traditional { *b"Hant" } else { *b"Hans" })
        }
        _ => None,
    }
}

/// Reads [`TABLE`] front to back.
struct TableReader<'a>(&'a [u8]);

impl TableReader<'_> {
    /// Returns the next writing system and its number of codepoint sets.
    fn writing_system(&mut self) -> Option<(WritingSystem, u8)> {
        let (&writing_system, rest) = self.0.split_first_chunk::<4>()?;
        let (&set_count, rest) = rest.split_first().expect("truncated font coverage table");
        self.0 = rest;
        Some((writing_system, set_count))
    }

    /// Returns the ranges of the next codepoint set.
    /// The following set starts after the last one.
    fn set(&mut self) -> impl Iterator<Item = RangeInclusive<u32>> + '_ {
        let range_count = self.varint();
        let mut previous_end = 0;
        (0..range_count).map(move |_| {
            let start = previous_end + self.varint();
            previous_end = start + self.varint();
            start..=previous_end
        })
    }

    fn varint(&mut self) -> u32 {
        let mut value = 0;
        let mut shift = 0;
        loop {
            let (&byte, rest) = self.0.split_first().expect("truncated font coverage table");
            self.0 = rest;
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return value;
            }
            shift += 7;
        }
    }
}

/// Encodes `writing_systems` as [`TABLE`] holds them.
/// Returns as many bytes as fit into `N`, and the length of the whole encoding.
const fn encode<const N: usize>(writing_systems: &[(WritingSystem, &[&str])]) -> ([u8; N], usize) {
    let mut out = Encoder { bytes: [0; N], len: 0 };
    let mut i = 0;
    while i < writing_systems.len() {
        let (code, sets) = writing_systems[i];
        let mut j = 0;
        while j < code.len() {
            out.byte(code[j]);
            j += 1;
        }
        assert!(sets.len() <= u8::MAX as usize, "too many codepoint sets");
        out.byte(sets.len() as u8);
        let mut j = 0;
        while j < sets.len() {
            let text = sets[j].as_bytes();
            let mut range_count = 0;
            let mut pos = 0;
            while let Some((_, _, next)) = next_range(text, pos) {
                range_count += 1;
                pos = next;
            }
            out.varint(range_count);
            let mut previous_end = 0;
            let mut pos = 0;
            while let Some((start, end, next)) = next_range(text, pos) {
                assert!(previous_end <= start && start <= end, "unsorted codepoint set");
                out.varint(start - previous_end);
                out.varint(end - start);
                previous_end = end;
                pos = next;
            }
            j += 1;
        }
        i += 1;
    }
    (out.bytes, out.len)
}

struct Encoder<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Encoder<N> {
    const fn byte(&mut self, byte: u8) {
        if self.len < N {
            self.bytes[self.len] = byte;
        }
        self.len += 1;
    }

    const fn varint(&mut self, mut value: u32) {
        while value >= 0x80 {
            self.byte(value as u8 | 0x80);
            value >>= 7;
        }
        self.byte(value as u8);
    }
}

/// Returns the next codepoint or range at or after `pos` in the hex text of a codepoint set,
/// such as `0041-005A 00C4`, and the position after it.
const fn next_range(text: &[u8], mut pos: usize) -> Option<(u32, u32, usize)> {
    while pos < text.len() && text[pos] == b' ' {
        pos += 1;
    }
    if pos == text.len() {
        return None;
    }
    let (start, mut pos) = hex(text, pos);
    let mut end = start;
    if pos < text.len() && text[pos] == b'-' {
        (end, pos) = hex(text, pos + 1);
    }
    Some((start, end, pos))
}

const fn hex(text: &[u8], mut pos: usize) -> (u32, usize) {
    let mut value = 0;
    while pos < text.len() && text[pos] != b' ' && text[pos] != b'-' {
        let digit = match text[pos] {
            b'0'..=b'9' => text[pos] - b'0',
            b'A'..=b'F' => text[pos] - b'A' + 10,
            _ => panic!("invalid hex digit in a codepoint set"),
        };
        value = value * 16 + digit as u32;
        pos += 1;
    }
    (value, pos)
}

fn exclusive_cjk_writing_system(font: &FontRef<'_>) -> Option<WritingSystem> {
    let os2 = font.os2().ok()?;
    if os2.version() < 1 || os2.version() == 0xffff {
        return None;
    }
    let code_pages = os2.ul_code_page_range_1()?;
    let mut declared = (17..=20).zip(CJK).filter(|(bit, _)| code_pages & (1 << bit) != 0);
    match (declared.next(), declared.next()) {
        (Some((_, writing_system)), None) => Some(writing_system),
        _ => None,
    }
}

fn has_shaping_rules(font: &FontRef<'_>, writing_system: &WritingSystem) -> bool {
    let Some((_, tags)) = SCRIPTS_NEEDING_SHAPING.iter().find(|(ws, _)| ws == writing_system)
    else {
        return true;
    };
    // Apple's AAT fonts shape with `morx` or `mort` instead of `GSUB`.
    if font.table_data(Tag::new(b"morx")).is_some() || font.table_data(Tag::new(b"mort")).is_some()
    {
        return true;
    }
    font.gsub().and_then(|gsub| gsub.script_list()).is_ok_and(|scripts| {
        scripts
            .script_records()
            .iter()
            .any(|record| tags.iter().any(|tag| Tag::new(tag) == record.script_tag()))
    })
}

#[cfg(test)]
mod tests;
