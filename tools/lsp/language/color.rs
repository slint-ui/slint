// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use crate::{editor_preview, util};
use i_slint_compiler::expression_types::WrittenUnit;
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
        let call =
            token.parent_ancestors().filter_map(syntax_nodes::FunctionCallExpression::new).find(
                |call| util::node_to_lsp_range(call, document_cache.format) == params.range,
            )?;
        rgb_function_name(&call)
    })();

    let color_literal = if let Some(name) = rgb_function {
        let channel = |value: f32| (value * 255.).round() as u8;
        let red = channel(requested_color.red);
        let green = channel(requested_color.green);
        let blue = channel(requested_color.blue);
        let alpha = requested_color.alpha;
        let rgb = name.strip_suffix('a').unwrap_or(&name);
        if name.ends_with('a') || alpha < 1. {
            format!("{rgb}a({red}, {green}, {blue}, {alpha})")
        } else {
            format!("{rgb}({red}, {green}, {blue})")
        }
    } else {
        let Color { red, green, blue, alpha } = requested_color;
        let [r, g, b, a] = [red, green, blue, alpha].map(|value| (value * 255.) as u8);
        if alpha < 1. {
            format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
        } else {
            format!("#{r:02x}{g:02x}{b:02x}")
        }
    };

    vec![ColorPresentation { label: color_literal, ..Default::default() }]
}

fn rgb_function_call(token: &SyntaxToken) -> Option<syntax_nodes::FunctionCallExpression> {
    if token.kind() != SyntaxKind::Identifier || !matches!(token.text(), "rgb" | "rgba") {
        return None;
    }
    let call = token.parent_ancestors().find_map(syntax_nodes::FunctionCallExpression::new)?;
    let callee = call.Expression().next()?;
    (callee.text_range().contains_range(token.text_range()) && rgb_function_name(&call).is_some())
        .then_some(call)
}

/// The callee as written, such as `rgb` or `Colors.rgba`, if the call is to `rgb` or `rgba`.
fn rgb_function_name(call: &syntax_nodes::FunctionCallExpression) -> Option<String> {
    let name = call.Expression().next()?.text().to_string();
    let name = name.trim();
    matches!(name.strip_prefix("Colors.").unwrap_or(name), "rgb" | "rgba").then(|| name.into())
}

/// The ARGB bytes of a constant `rgb` / `rgba` call, using the same channel rules as the compiler.
///
/// `rgb()` and `rgba()` are macros, so they never become `ColorLiteral` tokens.
/// Non-constant arguments are skipped: there is no single swatch to report.
fn literal_rgb_color(call: &syntax_nodes::FunctionCallExpression) -> Option<[u8; 4]> {
    let mut args = call.Expression().skip(1);
    let red = number(&args.next()?, 255.)? as u8;
    let green = number(&args.next()?, 255.)? as u8;
    let blue = number(&args.next()?, 255.)? as u8;
    let alpha = match args.next() {
        Some(expr) => (255. * number(&expr, 1.)?) as u8,
        None => 255,
    };
    if args.next().is_some() {
        return None;
    }
    Some([alpha, red, green, blue])
}

/// The value of a lone, finite number literal, with a percent scaled to `percent_scale`.
fn number(expr: &syntax_nodes::Expression, percent_scale: f64) -> Option<f64> {
    let mut children = expr
        .children_with_tokens()
        .filter(|child| !matches!(child.kind(), SyntaxKind::Whitespace | SyntaxKind::Comment));
    let literal =
        children.next()?.into_token().filter(|t| t.kind() == SyntaxKind::NumberLiteral)?;
    if children.next().is_some() {
        return None;
    }
    let (value, unit) =
        i_slint_compiler::literals::parse_number_literal(literal.text().into()).ok()?;
    let value = match unit {
        WrittenUnit::None => value,
        WrittenUnit::Percent => value * 0.01 * percent_scale,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

pub fn get_document_color(
    document_cache: &mut editor_preview::DocumentCache,
    text_document: &lsp_types::TextDocumentIdentifier,
) -> Option<Vec<ColorInformation>> {
    let format = document_cache.format;
    let doc = document_cache.get_document(&text_document.uri)?;
    let first_token = doc.node.as_ref()?.first_token()?;
    let colors = std::iter::successors(Some(first_token), |token| token.next_token())
        .filter_map(|token| {
            let (range, argb) = if token.kind() == SyntaxKind::ColorLiteral {
                let argb =
                    i_slint_common::color_parsing::parse_color_literal(token.text())?.to_be_bytes();
                (util::token_to_lsp_range(&token, format), argb)
            } else {
                let call = rgb_function_call(&token)?;
                (util::node_to_lsp_range(&call, format), literal_rgb_color(&call)?)
            };
            let [alpha, red, green, blue] = argb.map(|c| c as f32 / 255.);
            Some(ColorInformation { range, color: Color { red, green, blue, alpha } })
        })
        .collect();
    Some(colors)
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
                background: Colors.rgb(0, 255, 0);
                background: Colors.rgba(0, 0, 255, 50%);
                background: rgb(1 + 2, 0, 0);
            }
            "#
            .into(),
        );

        let result =
            get_document_color(&mut dc, &lsp_types::TextDocumentIdentifier { uri: uri.clone() })
                .expect("Color Vec was returned");

        assert_eq!(result.len(), 6);
        let channel = |c: f32| f64::trunc(c as f64 * 255.0);
        let expect = [
            (2u32, 28u32, 35u32, 255.0, 0.0, 0.0, 255.0),
            (3, 28, 46, 219.0, 226.0, 249.0, 255.0),
            (4, 28, 50, 0.0, 128.0, 255.0, 127.0),
            (5, 28, 45, 255.0, 0.0, 0.0, 255.0),
            (6, 28, 49, 0.0, 255.0, 0.0, 255.0),
            (7, 28, 55, 0.0, 0.0, 255.0, 127.0),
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
            (4, 1., "Colors.rgb(255, 0, 0)"),
            (4, 0.5, "Colors.rgba(255, 0, 0, 0.5)"),
            (5, 1., "Colors.rgba(255, 0, 0, 1)"),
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
