// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! This module contains the code for the lexer.
//!
//! It is kind of shared with parser.rs, which implements the lex_next_token based on the macro_rules
//! that declares token

use crate::parser::SyntaxKind;

#[derive(Default)]
pub struct LexState {
    /// The top of the stack is the level of embedded braces `{`.
    /// So we must still lex so many '}' before re-entering into a string mode and pop the stack.
    template_string_stack: Vec<u32>,
}

/// This trait is used by the `crate::parser::lex_next_token` function and is implemented
/// for rule passed to the macro which can be either a string literal, or a function
pub trait LexingRule {
    /// Return the size of the match for this rule, or 0 if there is no match
    fn lex(&self, text: &str, state: &mut LexState) -> usize;
}

impl LexingRule for &str {
    #[inline]
    fn lex(&self, text: &str, _: &mut LexState) -> usize {
        if text.starts_with(*self) { self.len() } else { 0 }
    }
}

impl<F: Fn(&str, &mut LexState) -> usize> LexingRule for F {
    #[inline]
    fn lex(&self, text: &str, state: &mut LexState) -> usize {
        (self)(text, state)
    }
}

pub fn lex_whitespace(text: &str, _: &mut LexState) -> usize {
    let mut len = 0;
    let chars = text.chars();
    for c in chars {
        if !c.is_whitespace() && !['\u{0002}', '\u{0003}'].contains(&c) {
            break;
        }
        len += c.len_utf8();
    }
    len
}

pub fn lex_comment(text: &str, _: &mut LexState) -> usize {
    // FIXME: could report proper error if not properly terminated
    if text.starts_with("//") {
        return text.find(&['\n', '\r'] as &[_]).unwrap_or(text.len());
    }
    if text.starts_with("/*") {
        let mut nested = 0;
        let mut offset = 2;
        let bytes = text.as_bytes();
        while offset < bytes.len() {
            if let Some(star) = bytes[offset..].iter().position(|c| *c == b'*') {
                let star = star + offset;
                if star > offset && bytes[star - 1] == b'/' {
                    nested += 1;
                    offset = star + 1;
                } else if star < bytes.len() - 1 && bytes[star + 1] == b'/' {
                    if nested == 0 {
                        return star + 2;
                    }
                    nested -= 1;
                    offset = star + 2;
                } else {
                    offset = star + 1;
                }
            } else {
                // Unterminated
                return 0;
            }
        }
        // Unterminated
        return 0;
    }

    0
}

pub fn lex_string(text: &str, state: &mut LexState) -> usize {
    if let Some(brace_level) = state.template_string_stack.last_mut() {
        if text.starts_with('{') {
            *brace_level += 1;
            return 0;
        } else if text.starts_with('}') {
            if *brace_level > 0 {
                *brace_level -= 1;
                return 0;
            } else {
                state.template_string_stack.pop();
            }
        } else if !text.starts_with('"') {
            return 0;
        }
    } else if !text.starts_with('"') {
        return 0;
    }
    let text_len = text.len();
    let mut end = 1; // skip the '"'
    loop {
        let stop = match text[end..].find(&['"', '\\'][..]) {
            Some(stop) => end + stop,
            // FIXME: report an error for unterminated string
            None => return 0,
        };
        match text.as_bytes()[stop] {
            b'"' => {
                return stop + 1;
            }
            b'\\' => {
                if text_len <= stop + 1 {
                    // FIXME: report an error for unterminated string
                    return 0;
                }
                if text.as_bytes()[stop + 1] == b'{' {
                    state.template_string_stack.push(0);
                    return stop + 2;
                }
                end = stop + 1 + text[stop + 1..].chars().next().map_or(0, |c| c.len_utf8())
            }
            _ => unreachable!(),
        }
    }
}

pub fn lex_number(text: &str, _: &mut LexState) -> usize {
    let mut len = 0;
    let mut chars = text.chars();
    let mut had_period = false;
    while let Some(c) = chars.next() {
        if !c.is_ascii_digit() {
            if !had_period && c == '.' && len > 0 {
                had_period = true;
            } else {
                if len > 0 {
                    if c == '%' {
                        return len + 1;
                    }
                    if c.is_ascii_alphabetic() {
                        len += c.len_utf8();
                        // The unit
                        for c in chars {
                            if !c.is_ascii_alphabetic() {
                                return len;
                            }
                            len += c.len_utf8();
                        }
                    }
                }
                break;
            }
        }
        len += c.len_utf8();
    }
    len
}

pub fn lex_color(text: &str, _: &mut LexState) -> usize {
    if !text.starts_with('#') {
        return 0;
    }
    let mut len = 1;
    let chars = text[1..].chars();
    for c in chars {
        if !c.is_ascii_alphanumeric() {
            break;
        }
        len += c.len_utf8();
    }
    len
}

pub fn lex_identifier(text: &str, _: &mut LexState) -> usize {
    // Identifiers follow the Unicode identifier properties (UAX #31): the first
    // character has XID_Start (or is `_`), each following one has XID_Continue
    // (or is the Slint-specific kebab-case `-`). That is the character set the
    // generated Rust and C++ can represent, so any character accepted here is a
    // valid identifier there; a character outside it (e.g. `½`) is not consumed
    // and surfaces as an error token.
    let xid_start = icu_properties::CodePointSetData::new::<icu_properties::props::XidStart>();
    let xid_continue =
        icu_properties::CodePointSetData::new::<icu_properties::props::XidContinue>();
    let mut len = 0;
    for c in text.chars() {
        let valid = if c.is_ascii() {
            c.is_ascii_alphabetic() || c == '_' || (len != 0 && (c == '-' || c.is_ascii_digit()))
        } else if len == 0 {
            xid_start.contains(c)
        } else {
            xid_continue.contains(c)
        };
        if !valid {
            break;
        }
        len += c.len_utf8();
    }
    len
}

#[allow(clippy::needless_update)] // Token may have extra fields depending on selected features
pub fn lex(mut source: &str) -> Vec<crate::parser::Token> {
    let mut result = Vec::new();
    let mut offset = 0;
    let mut state = LexState::default();
    if source.starts_with("\u{FEFF}") {
        // Skip BOM
        result.push(crate::parser::Token {
            kind: SyntaxKind::Whitespace,
            text: source[..3].into(),
            offset: 0,
            ..Default::default()
        });
        source = &source[3..];
        offset += 3;
    }
    while !source.is_empty() {
        let (len, kind) = crate::parser::lex_next_token(source, &mut state).unwrap_or_else(|| {
            // Recover from errors by returning "Error" tokens for all individual characters
            // that the lexer could not handle.
            //
            // Note: Make sure to actually consume a whole character (may be more than 1 byte with
            // UTF-8 multi-byte characters)
            (source.ceil_char_boundary(1), SyntaxKind::Error)
        });
        result.push(crate::parser::Token {
            kind,
            text: source[..len].into(),
            offset,
            ..Default::default()
        });
        offset += len;
        source = &source[len..];
    }
    result
}

#[test]
fn basic_lexer_test() {
    fn compare(source: &str, expected: &[(SyntaxKind, &str)]) {
        let actual = lex(source);
        let actual =
            actual.iter().map(|token| (token.kind, token.text.as_str())).collect::<Vec<_>>();
        assert_eq!(actual.as_slice(), expected);
    }

    compare(
        r#"45  /*hi/*_*/ho*/ "string""#,
        &[
            (SyntaxKind::NumberLiteral, "45"),
            (SyntaxKind::Whitespace, "  "),
            (SyntaxKind::Comment, "/*hi/*_*/ho*/"),
            (SyntaxKind::Whitespace, " "),
            (SyntaxKind::StringLiteral, r#""string""#),
        ],
    );

    compare(
        r#"12px+5.2+=0.7%"#,
        &[
            (SyntaxKind::NumberLiteral, "12px"),
            (SyntaxKind::Plus, "+"),
            (SyntaxKind::NumberLiteral, "5.2"),
            (SyntaxKind::PlusEqual, "+="),
            (SyntaxKind::NumberLiteral, "0.7%"),
        ],
    );
    compare(
        r#"aa_a.b1,c"#,
        &[
            (SyntaxKind::Identifier, "aa_a"),
            (SyntaxKind::Dot, "."),
            (SyntaxKind::Identifier, "b1"),
            (SyntaxKind::Comma, ","),
            (SyntaxKind::Identifier, "c"),
        ],
    );
    compare(
        r#"/*/**/*//**/*"#,
        &[
            (SyntaxKind::Comment, "/*/**/*/"),
            (SyntaxKind::Comment, "/**/"),
            (SyntaxKind::Star, "*"),
        ],
    );
    compare(
        "a//x\nb//y\r\nc//z",
        &[
            (SyntaxKind::Identifier, "a"),
            (SyntaxKind::Comment, "//x"),
            (SyntaxKind::Whitespace, "\n"),
            (SyntaxKind::Identifier, "b"),
            (SyntaxKind::Comment, "//y"),
            (SyntaxKind::Whitespace, "\r\n"),
            (SyntaxKind::Identifier, "c"),
            (SyntaxKind::Comment, "//z"),
        ],
    );
    compare(r#""x""#, &[(SyntaxKind::StringLiteral, r#""x""#)]);
    compare(
        r#"a"\"\\"x"#,
        &[
            (SyntaxKind::Identifier, "a"),
            (SyntaxKind::StringLiteral, r#""\"\\""#),
            (SyntaxKind::Identifier, "x"),
        ],
    );
    compare(
        r#""a\{b{c}d"e\{f}g"h}i"j"#,
        &[
            (SyntaxKind::StringLiteral, r#""a\{"#),
            (SyntaxKind::Identifier, "b"),
            (SyntaxKind::LBrace, "{"),
            (SyntaxKind::Identifier, "c"),
            (SyntaxKind::RBrace, "}"),
            (SyntaxKind::Identifier, "d"),
            (SyntaxKind::StringLiteral, r#""e\{"#),
            (SyntaxKind::Identifier, "f"),
            (SyntaxKind::StringLiteral, r#"}g""#),
            (SyntaxKind::Identifier, "h"),
            (SyntaxKind::StringLiteral, r#"}i""#),
            (SyntaxKind::Identifier, "j"),
        ],
    );

    // Fuzzer tests:
    compare(r#"/**"#, &[(SyntaxKind::Div, "/"), (SyntaxKind::Star, "*"), (SyntaxKind::Star, "*")]);
    compare(r#""\"#, &[(SyntaxKind::Error, "\""), (SyntaxKind::Error, "\\")]);
    compare(
        r#""\ޱ"#,
        &[(SyntaxKind::Error, "\""), (SyntaxKind::Error, "\\"), (SyntaxKind::Identifier, "ޱ")],
    );
}

/// The identifier and number token rules of the Slint SC language
/// specification (docs/.../language/lexical-structure.mdx).
#[test]
fn identifier_and_number_tokens() {
    let kinds = |source: &str| lex(source).iter().map(|t| t.kind).collect::<Vec<_>>();
    let single = |source: &str| {
        let k = kinds(source);
        assert_eq!(k.len(), 1, "{source:?} lexed into {k:?}, expected a single token");
        k[0]
    };

    // An identifier is drawn from Unicode identifier characters, `_`, and a
    // non-leading `-`; non-ASCII letters are allowed.
    // cSpell:ignore Über
    //#sls.lex.identifier.classes
    for id in ["foo", "_foo", "foo-bar", "snake_case", "x1", "café", "Über", "λ", "名前"] {
        assert_eq!(single(id), SyntaxKind::Identifier, "{id:?}");
    }

    // A number is one or more decimal digits, an optional fractional part, and
    // an optional unit or `%` suffix.
    //#sls.lex.number
    for n in ["45", "1.5", "100%", "10px", "1.5deg"] {
        assert_eq!(single(n), SyntaxKind::NumberLiteral, "{n:?}");
    }

    // The token kinds are tried in a fixed order, so a run that begins with a
    // decimal digit is a number even though a digit also starts an identifier.
    //#sls.lex.tokens
    //#sls.lex.identifier.no-leading-digit
    assert_eq!(single("1abc"), SyntaxKind::NumberLiteral);
    assert_eq!(single("42"), SyntaxKind::NumberLiteral);

    // A leading `-` is a separate token, not part of the identifier.
    //#sls.lex.identifier.no-leading-hyphen
    assert_eq!(kinds("-foo"), [SyntaxKind::Minus, SyntaxKind::Identifier]);

    // A character that is alphanumeric but lacks the Unicode identifier
    // properties (here `½`) is not part of an identifier; it does not start
    // one, and ends one it appears in, surfacing as an error token.
    //#sls.lex.identifier.classes
    assert_eq!(kinds("x½"), [SyntaxKind::Identifier, SyntaxKind::Error]);
    assert_eq!(kinds("½x"), [SyntaxKind::Error, SyntaxKind::Identifier]);
}

/// ASCII characters are classified without the Unicode tables,
/// and must get the same answer that the tables give.
#[test]
fn ascii_identifiers_match_unicode_tables() {
    let xid_start = icu_properties::CodePointSetData::new::<icu_properties::props::XidStart>();
    let xid_continue =
        icu_properties::CodePointSetData::new::<icu_properties::props::XidContinue>();
    let mut state = LexState::default();
    for c in '\0'..='\x7f' {
        let expected = if c == '_' || xid_start.contains(c) { 1 } else { 0 };
        assert_eq!(lex_identifier(&c.to_string(), &mut state), expected, "{c:?} at start");
        let expected = if c == '-' || xid_continue.contains(c) { 2 } else { 1 };
        assert_eq!(lex_identifier(&format!("x{c}"), &mut state), expected, "{c:?} after x");
    }
}

/// Given the source of a rust file, find the occurrence of each `slint!(...)`macro.
/// Return an iterator with the range of the location of the macro in the original source
pub fn locate_slint_macro(rust_source: &str) -> impl Iterator<Item = core::ops::Range<usize>> + '_ {
    let mut begin = 0;
    std::iter::from_fn(move || {
        let (open, close) = loop {
            let m = rust_source[begin..].find("slint")?;
            // heuristics to find if we are not in a comment or a string literal. Not perfect, but should work in most cases
            if let Some(x) = rust_source[begin..(begin + m)].rfind(['\\', '\n', '/', '\"'])
                && rust_source.as_bytes()[begin + x] != b'\n'
            {
                begin += m + 5;
                begin += rust_source[begin..].find(['\n']).unwrap_or(0);
                continue;
            }
            begin += m + 5;
            while rust_source[begin..].starts_with(' ') {
                begin += 1;
            }
            if !rust_source[begin..].starts_with('!') {
                continue;
            }
            begin += 1;
            while rust_source[begin..].starts_with(' ') {
                begin += 1;
            }
            let Some(open) = rust_source.as_bytes().get(begin) else { continue };
            match open {
                b'{' => break (SyntaxKind::LBrace, SyntaxKind::RBrace),
                b'[' => break (SyntaxKind::LBracket, SyntaxKind::RBracket),
                b'(' => break (SyntaxKind::LParent, SyntaxKind::RParent),
                _ => continue,
            }
        };

        begin += 1;

        // Now find the matching closing delimiter
        // Technically, we should be lexing rust, not slint
        let mut state = LexState::default();
        let start = begin;
        let mut end = begin;
        let mut level = 0;
        while !rust_source[end..].is_empty() {
            let len = match crate::parser::lex_next_token(&rust_source[end..], &mut state) {
                Some((len, x)) if x == open => {
                    level += 1;
                    len
                }
                Some((_, x)) if x == close && level == 0 => {
                    break;
                }
                Some((len, x)) if x == close => {
                    level -= 1;
                    len
                }
                Some((len, _)) => len,
                None => {
                    // Lex error
                    break;
                }
            };
            if len == 0 {
                break; // Shouldn't happen
            }
            end += len;
        }
        begin = end;
        Some(start..end)
    })
}

#[test]
fn test_locate_rust_macro() {
    #[track_caller]
    fn do_test(source: &str, captures: &[&str]) {
        let result = locate_slint_macro(source).map(|r| &source[r]).collect::<Vec<_>>();
        assert_eq!(&result, captures);
    }

    do_test("\nslint{!{}}", &[]);
    do_test(
        "//slint!(123)\nslint!(456)\nslint ![789]\n/*slint!{abc}*/\nslint! {def}",
        &["456", "789", "def"],
    );
    do_test("slint!(slint!(abc))slint!()", &["slint!(abc)", ""]);
}

/// Given a Rust source file contents, return a string containing the contents of the first `slint!` macro
///
/// All the other bytes which are not newlines are replaced by space. This allow offsets in the resulting
/// string to preserve line and column number.
///
/// The last byte before the Slint area will be \u{2} (ASCII Start-of-Text), the first byte after
/// the slint code will be \u{3} (ASCII End-of-Text), so that programs can find the area of slint code
/// within the program.
///
/// Note that the slint compiler considers Start-of-Text and End-of-Text as whitespace and will treat them
/// accordingly.
///
/// The `#[...]` attributes that the macro reads at the start of its body are replaced by spaces too.
pub fn extract_rust_macro(rust_source: String) -> Option<String> {
    let core::ops::Range { start, end } = locate_slint_macro(&rust_source).next()?;
    let mut bytes = rust_source.into_bytes();
    for c in &mut bytes[..start] {
        if *c != b'\n' {
            *c = b' '
        }
    }

    blank_out_leading_attributes(&mut bytes[start..end]);

    if start > 0 {
        bytes[start - 1] = 2;
    }
    if end < bytes.len() {
        bytes[end] = 3;

        for c in &mut bytes[end + 1..] {
            if *c != b'\n' {
                *c = b' '
            }
        }
    }
    Some(String::from_utf8(bytes).expect("We just added spaces"))
}

/// Replaces the `#[...]` attributes at the start of a `slint!` body, which only the macro reads,
/// with spaces.
fn blank_out_leading_attributes(body: &mut [u8]) {
    for (_, attribute) in leading_attributes(body) {
        for c in &mut body[attribute] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    }
}

/// The value of the `#[edition = ...]` attribute of the first `slint!` macro in `rust_source`,
/// such as `"1.20"` with its quotes, and its byte range in `rust_source`.
pub fn extract_rust_macro_edition(rust_source: &str) -> Option<(&str, core::ops::Range<usize>)> {
    let macro_range = locate_slint_macro(rust_source).next()?;
    let body = &rust_source[macro_range.clone()];
    let (name, attribute) = leading_attributes(body.as_bytes())
        .into_iter()
        .find(|(name, _)| &body[name.clone()] == "edition")?;
    let equal = skip_whitespace_and_comments(body.as_bytes(), name.end);
    let value_start = skip_whitespace_and_comments(body.as_bytes(), equal + 1);
    let value = body[value_start..attribute.end - 1].trim_end();
    let start = macro_range.start + value_start;
    Some((value, start..start + value.len()))
}

fn skip_whitespace_and_comments(body: &[u8], mut index: usize) -> usize {
    loop {
        let rest = &body[index.min(body.len())..];
        if rest.first().is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        } else if rest.starts_with(b"//") {
            while index < body.len() && body[index] != b'\n' {
                index += 1;
            }
        } else if rest.starts_with(b"/*") {
            index += 2;
            while index < body.len() && !body[index..].starts_with(b"*/") {
                index += 1;
            }
            index = (index + 2).min(body.len());
        } else {
            return index;
        }
    }
}

/// The name and the whole of each `#[...]` attribute at the start of a `slint!` body that the
/// macro reads.
fn leading_attributes(body: &[u8]) -> Vec<(core::ops::Range<usize>, core::ops::Range<usize>)> {
    let mut attributes = Vec::new();
    let mut index = 0;
    loop {
        index = skip_whitespace_and_comments(body, index);
        if body.get(index) != Some(&b'#') {
            return attributes;
        }
        let attribute_start = index;
        index = skip_whitespace_and_comments(body, index + 1);
        if body.get(index) != Some(&b'[') {
            return attributes;
        }
        // The macro stops at an attribute it doesn't know, and so does this scan.
        let name_start = skip_whitespace_and_comments(body, index + 1);
        let name_end = name_start
            + body[name_start..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                .count();
        let name = &body[name_start..name_end];
        if ![&b"include_path"[..], b"library_path", b"style", b"edition"].contains(&name) {
            return attributes;
        }
        if name == b"edition"
            && body.get(skip_whitespace_and_comments(body, name_end)) != Some(&b'=')
        {
            return attributes;
        }
        let mut depth = 0;
        let mut in_string = false;
        while index < body.len() {
            match body[index] {
                b'\\' if in_string => index += 1,
                b'"' => in_string = !in_string,
                b'[' if !in_string => depth += 1,
                b']' if !in_string => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        // Best effort: an attribute the scan can't close, such as one whose raw string ends in a
        // backslash, is left to the parser.
        if depth != 0 {
            return attributes;
        }
        index += 1;
        attributes.push((name_start..name_end, attribute_start..index));
    }
}

#[test]
fn test_extract_rust_macro() {
    assert_eq!(extract_rust_macro("\nslint{!{}}".into()), None);
    assert_eq!(
        extract_rust_macro(
            "abc\n€\nslint !  {x \" \\\" }🦀\" { () {}\n {} }xx =}-  ;}\n xxx \n yyy {}\n".into(),
        ),
        Some(
            "   \n   \n         \u{2}x \" \\\" }🦀\" { () {}\n {} }xx =\u{3}     \n     \n       \n".into(),
        )
    );

    assert_eq!(
        extract_rust_macro("xx\nabcd::slint!{abc{}efg".into()),
        Some("  \n            \u{2}abc{}efg".into())
    );
    assert_eq!(
        extract_rust_macro("slint!\nnot.\nslint!{\nunterminated\nxxx".into()),
        Some("      \n    \n      \u{2}\nunterminated\nxxx".into())
    );
    assert_eq!(extract_rust_macro("foo\n/* slint! { hello }\n".into()), None);
    assert_eq!(extract_rust_macro("foo\n/* slint::slint! { hello }\n".into()), None);
    assert_eq!(
        extract_rust_macro("foo\n// slint! { hello }\nslint!{world}\na".into()),
        Some("   \n                   \n      \u{2}world\u{3}\n ".into())
    );
    assert_eq!(extract_rust_macro("foo\n\" slint! { hello }\"\n".into()), None);
    assert_eq!(
        extract_rust_macro(
            "abc\n€\nslint !  (x /* \\\" )🦀*/ { () {}\n {} }xx =)-  ;}\n xxx \n yyy {}\n".into(),
        ),
        Some(
            "   \n   \n         \u{2}x /* \\\" )🦀*/ { () {}\n {} }xx =\u{3}     \n     \n       \n".into(),
        )
    );
    assert_eq!(
        extract_rust_macro("abc slint![x slint!() [{[]}] s] abc".into()),
        Some("          \u{0002}x slint!() [{[]}] s\u{0003}    ".into()),
    );
    assert_eq!(
        extract_rust_macro(
            "slint!{ #[edition = \"1.20\"]\n # [style = \"a]\\\"\"] export X {} #[y] }".into()
        ),
        Some("      \u{2}                    \n                    export X {} #[y] \u{3}".into()),
    );
    assert_eq!(
        extract_rust_macro("slint!{ // c\n#[style = \"a\"] /* c */ #[ edition=\"1\"] X }".into()),
        Some("      \u{2} // c\n               /* c */                 X \u{3}".into()),
    );
    // cspell:ignore edtion
    assert_eq!(
        extract_rust_macro("slint!{ #[edtion = \"1.19\"] #[style = \"a\"] X }".into()),
        Some("      \u{2} #[edtion = \"1.19\"] #[style = \"a\"] X \u{3}".into()),
    );
    assert_eq!(
        extract_rust_macro_edition("x slint!{ #[style = \"a\"]\n #[ edition = \"1.18\" ] X }"),
        Some(("\"1.18\"", 39..45))
    );
    assert_eq!(extract_rust_macro_edition("slint!{ #[style = \"a\"] X }"), None);
    assert_eq!(extract_rust_macro_edition("slint!{ X #[edition = \"1.18\"] }"), None);
    assert_eq!(
        extract_rust_macro_edition("slint!{ #[edition /* x */ = /* y */ \"1.18\" ] X }"),
        Some(("\"1.18\"", 36..42))
    );
    assert_eq!(extract_rust_macro_edition("slint!{ #[edition] X }"), None);
    assert_eq!(extract_rust_macro_edition("slint!{ #[edition(\"1.18\")] X }"), None);
    let mut unclosed = *br#" #[style = r"a\"] X "#;
    blank_out_leading_attributes(&mut unclosed);
    assert_eq!(&unclosed, br#" #[style = r"a\"] X "#);
}
