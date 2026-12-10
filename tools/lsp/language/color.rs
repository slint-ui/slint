// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use crate::{editor_preview, util};
use i_slint_compiler::parser::{SyntaxKind, SyntaxToken, syntax_nodes};
use lsp_types::{Color, ColorInformation, ColorPresentation};

pub fn color_presentations(
    document_cache: &editor_preview::DocumentCache,
    params: lsp_types::ColorPresentationParams,
) -> Vec<ColorPresentation> {
    let requested_color = params.color;
    let rgb_function = (|| {
        let (doc, offset) = document_cache
            .get_document_and_offset(&params.text_document.uri, &params.range.start)?;
        let token = doc.node.as_ref()?.token_at_offset(offset).right_biased()?;
        let call = rgb_function_call(&token)?;
        (util::node_to_lsp_range(&call, document_cache.format) == params.range)
            .then_some(token.text() == "rgba")
    })();

    let color_literal = if let Some(was_rgba) = rgb_function {
        let channel = |value: f32| (value * 255.).round() as u8;
        let red = channel(requested_color.red);
        let green = channel(requested_color.green);
        let blue = channel(requested_color.blue);
        let alpha = requested_color.alpha;
        if was_rgba || alpha < 1. {
            format!("rgba({red}, {green}, {blue}, {alpha})")
        } else {
            format!("rgb({red}, {green}, {blue})")
        }
    } else if requested_color.alpha < 1. {
        format!(
            "#{:0>2x}{:0>2x}{:0>2x}{:0>2x}",
            (requested_color.red * 255.) as u8,
            (requested_color.green * 255.) as u8,
            (requested_color.blue * 255.) as u8,
            (requested_color.alpha * 255.) as u8
        )
    } else {
        format!(
            "#{:0>2x}{:0>2x}{:0>2x}",
            (requested_color.red * 255.) as u8,
            (requested_color.green * 255.) as u8,
            (requested_color.blue * 255.) as u8,
        )
    };

    vec![ColorPresentation { label: color_literal, ..Default::default() }]
}

fn rgb_function_call(token: &SyntaxToken) -> Option<syntax_nodes::FunctionCallExpression> {
    if token.kind() != SyntaxKind::Identifier || !matches!(token.text(), "rgb" | "rgba") {
        return None;
    }
    let call = token.parent_ancestors().find_map(syntax_nodes::FunctionCallExpression::new)?;
    let callee = call.Expression().next()?;
    (callee.text_range().contains_range(token.text_range())
        && callee.text().to_string().trim() == token.text())
    .then_some(call)
}

/// A constant `rgb` / `rgba` call, using the same channel rules as the compiler.
///
/// `rgb()` and `rgba()` are macros, so they never become `ColorLiteral` tokens.
/// Non-constant arguments are skipped: there is no single swatch to report.
fn literal_rgb_color(call: &syntax_nodes::FunctionCallExpression) -> Option<(u8, u8, u8, u8)> {
    let mut args = call.Expression().skip(1);
    let red = rgb_channel(&args.next()?)?;
    let green = rgb_channel(&args.next()?)?;
    let blue = rgb_channel(&args.next()?)?;
    let alpha = match args.next() {
        Some(expr) => rgb_alpha(&expr)?,
        None => 255,
    };
    if args.next().is_some() {
        return None;
    }
    Some((red, green, blue, alpha))
}

/// One number literal, and whether it was written as a percent.
fn plain_number(expr: &syntax_nodes::Expression) -> Option<(f64, bool)> {
    let mut literal = None;
    for child in expr.children_with_tokens() {
        match child.kind() {
            SyntaxKind::Whitespace | SyntaxKind::Comment => {}
            SyntaxKind::NumberLiteral if literal.is_none() => {
                literal = child.into_token().map(|token| token.text().to_string());
            }
            _ => return None,
        }
    }
    let (value, unit) = i_slint_compiler::literals::parse_number_literal(literal?.into()).ok()?;
    match unit {
        i_slint_compiler::expression_types::WrittenUnit::None => Some((value, false)),
        i_slint_compiler::expression_types::WrittenUnit::Percent => Some((value, true)),
        _ => None,
    }
}

fn rgb_channel(expr: &syntax_nodes::Expression) -> Option<u8> {
    let (value, percent) = plain_number(expr)?;
    let scaled = if percent { value * 0.01 * 255. } else { value };
    if !scaled.is_finite() {
        return None;
    }
    Some((scaled as i32).clamp(0, 255) as u8)
}

fn rgb_alpha(expr: &syntax_nodes::Expression) -> Option<u8> {
    let (value, percent) = plain_number(expr)?;
    let alpha = if percent { value * 0.01 } else { value };
    if !alpha.is_finite() {
        return None;
    }
    // `as u8` saturates, matching `(255. * a) as u8` in the rgb builtin.
    Some((255. * alpha) as u8)
}

fn push_color(result: &mut Vec<ColorInformation>, range: lsp_types::Range, col: u32) {
    let shift = |s: u32| -> f32 { ((col >> s) & 0xff) as f32 / 255. };
    result.push(ColorInformation {
        range,
        color: Color { alpha: shift(24), red: shift(16), green: shift(8), blue: shift(0) },
    });
}

pub fn get_document_color(
    document_cache: &mut editor_preview::DocumentCache,
    text_document: &lsp_types::TextDocumentIdentifier,
) -> Option<Vec<ColorInformation>> {
    let mut result = Vec::new();
    let doc = document_cache.get_document(&text_document.uri)?;
    let root_node = doc.node.as_ref()?;
    let mut token = root_node.first_token()?;
    loop {
        if token.kind() == SyntaxKind::ColorLiteral {
            (|| -> Option<()> {
                let range = util::token_to_lsp_range(&token, document_cache.format);
                let col = i_slint_common::color_parsing::parse_color_literal(token.text())?;
                push_color(&mut result, range, col);
                Some(())
            })();
        } else if let Some(call) = rgb_function_call(&token)
            && let Some((red, green, blue, alpha)) = literal_rgb_color(&call)
        {
            let col = ((alpha as u32) << 24)
                | ((red as u32) << 16)
                | ((green as u32) << 8)
                | (blue as u32);
            push_color(&mut result, util::node_to_lsp_range(&call, document_cache.format), col);
        }
        token = match token.next_token() {
            Some(token) => token,
            None => break Some(result),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::language::test::loaded_document_cache;

    #[test]
    fn test_text_document_color_no_color_set() {
        let (mut dc, uri, _) = loaded_document_cache(
            r#"
            component Main inherits Rectangle { }
            "#
            .into(),
        );

        let result = get_document_color(&mut dc, &lsp_types::TextDocumentIdentifier { uri })
            .expect("Color Vec was returned");
        assert!(result.is_empty());
    }

    #[test]
    fn test_text_document_color_rgba_color() {
        let (mut dc, uri, _) = loaded_document_cache(
            r#"
            component Main inherits Rectangle {
                background: #1200FF80;
            }
            "#
            .into(),
        );

        let result = get_document_color(&mut dc, &lsp_types::TextDocumentIdentifier { uri })
            .expect("Color Vec was returned");

        assert_eq!(result.len(), 1);

        let start = &result[0].range.start;
        assert_eq!(start.line, 2);
        assert_eq!(start.character, 28); // TODO: Why is this not 30?

        let end = &result[0].range.end;
        assert_eq!(end.line, 2);
        assert_eq!(end.character, 37); // TODO: Why is this not 39?

        let color = &result[0].color;
        assert_eq!(f64::trunc(color.red as f64 * 255.0), 18.0);
        assert_eq!(f64::trunc(color.green as f64 * 255.0), 0.0);
        assert_eq!(f64::trunc(color.blue as f64 * 255.0), 255.0);
        assert_eq!(f64::trunc(color.alpha as f64 * 255.0), 128.0);
    }

    #[test]
    fn test_text_document_color_rgb_function() {
        let (mut dc, uri, _) = loaded_document_cache(
            r#"
            component Main inherits Rectangle {
                background: #ff0000;
                background: rgb(219, 226, 249);
                background: rgba(0, 128, 255, 0.5);
                background: rgb(100%, 0%, 0%);
                background: rgb(1 + 2, 0, 0);
            }
            "#
            .into(),
        );

        let result =
            get_document_color(&mut dc, &lsp_types::TextDocumentIdentifier { uri: uri.clone() })
                .expect("Color Vec was returned");

        assert_eq!(result.len(), 4);
        let channel = |c: f32| f64::trunc(c as f64 * 255.0);
        let expect = [
            (2u32, 28u32, 35u32, 255.0, 0.0, 0.0, 255.0),
            (3, 28, 46, 219.0, 226.0, 249.0, 255.0),
            (4, 28, 50, 0.0, 128.0, 255.0, 127.0),
            (5, 28, 45, 255.0, 0.0, 0.0, 255.0),
        ];
        for (info, (line, start, end, red, green, blue, alpha)) in result.iter().zip(expect) {
            assert_eq!(info.range.start.line, line);
            assert_eq!(info.range.start.character, start);
            assert_eq!(info.range.end.line, line);
            assert_eq!(info.range.end.character, end);
            assert_eq!(channel(info.color.red), red);
            assert_eq!(channel(info.color.green), green);
            assert_eq!(channel(info.color.blue), blue);
            assert_eq!(channel(info.color.alpha), alpha);
        }

        for (index, alpha, expected) in [
            (0, 1., "#ff0000"),
            (1, 1., "rgb(255, 0, 0)"),
            (1, 0.5, "rgba(255, 0, 0, 0.5)"),
            (2, 1., "rgba(255, 0, 0, 1)"),
        ] {
            let presentations = color_presentations(
                &dc,
                lsp_types::ColorPresentationParams {
                    text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() },
                    color: Color { red: 1., green: 0., blue: 0., alpha },
                    range: result[index].range,
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                },
            );
            assert_eq!(presentations[0].label, expected);
        }
    }
}
