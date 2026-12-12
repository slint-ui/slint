// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore unindented

use super::Context;
use crate::util;

use i_slint_compiler::parser::{NodeOrToken, SyntaxKind, SyntaxNode, TextRange, syntax_nodes};
use lsp_types::{CodeActionKind, CodeActionOrCommand, Range, TextEdit};

pub(super) fn add(ctx: &Context, result: &mut Vec<CodeActionOrCommand>) {
    if !ctx.snippets {
        return;
    }
    let source = ctx.token.source_file.source();
    let selection = ctx.selection.and_then(|selection| trim_selection(source?, selection));
    if let Some(elements) =
        selection.and_then(|selection| selected_sibling_sub_elements(ctx, source?, selection))
    {
        add_wrap_elements(ctx, &elements, result);
        return;
    }
    if ctx.token.kind() != SyntaxKind::Identifier || ctx.node.kind() != SyntaxKind::QualifiedName {
        return;
    }
    let Some(element) = ctx.node.parent().filter(|n| n.kind() == SyntaxKind::Element) else {
        return;
    };
    if std::iter::successors(element.parent(), |n| n.parent())
        .find_map(syntax_nodes::Component::new)
        .is_some_and(|c| super::is_global(&c))
    {
        return;
    }
    let range = util::text_range_to_lsp_range(
        &ctx.token.source_file,
        element.text_range(),
        ctx.document_cache.format,
    );
    if ctx.selection.is_none()
        || selection.is_some_and(|selection| element.text_range().contains_range(selection))
    {
        add_wrap(ctx, &element, range, result);
    }
    add_remove(ctx, &element, range, result);
    add_repeat_and_conditional(ctx, &element, range, result);
}

fn trim_selection(source: &str, selection: TextRange) -> Option<TextRange> {
    let start = usize::from(selection.start());
    let selected = source.get(start..usize::from(selection.end()))?;
    let trimmed = selected.trim_start();
    let start = start + (selected.len() - trimmed.len());
    let trimmed = trimmed.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    Some(TextRange::new(
        u32::try_from(start).ok()?.into(),
        u32::try_from(start + trimmed.len()).ok()?.into(),
    ))
}

/// Match a trimmed selection of consecutive sibling sub-elements exactly.
fn selected_sibling_sub_elements(
    ctx: &Context,
    source: &str,
    selection: TextRange,
) -> Option<Vec<SyntaxNode>> {
    let parent = ctx.token.parent_ancestors().find(|node| {
        node.kind() == SyntaxKind::Element && node.text_range().contains_range(selection)
    })?;
    if std::iter::successors(parent.parent(), |node| node.parent())
        .find_map(syntax_nodes::Component::new)
        .is_some_and(|component| super::is_global(&component))
    {
        return None;
    }

    let elements: Vec<_> = parent
        .children()
        .filter(|node| {
            node.kind() == SyntaxKind::SubElement && selection.contains_range(node.text_range())
        })
        .collect();
    if elements.len() < 2
        || elements.first()?.text_range().start() != selection.start()
        || elements.last()?.text_range().end() != selection.end()
    {
        return None;
    }
    for pair in elements.windows(2) {
        let start = usize::from(pair[0].text_range().end());
        let end = usize::from(pair[1].text_range().start());
        if !source.get(start..end)?.trim().is_empty() {
            return None;
        }
    }
    Some(elements)
}

fn add_wrap_elements(
    ctx: &Context,
    elements: &[SyntaxNode],
    result: &mut Vec<CodeActionOrCommand>,
) {
    let Some(source) = ctx.token.source_file.source() else {
        return;
    };
    let Some(last) = elements.last() else {
        return;
    };
    let span = TextRange::new(elements[0].text_range().start(), last.text_range().end());
    let Ok(start) = usize::try_from(u32::from(span.start())) else {
        return;
    };
    let Ok(end) = usize::try_from(u32::from(span.end())) else {
        return;
    };
    let Some(body) = source.get(start..end) else {
        return;
    };
    let range =
        util::text_range_to_lsp_range(&ctx.token.source_file, span, ctx.document_cache.format);
    let element_indent = ctx
        .document_cache
        .element_at_position(&ctx.uri, &range.start)
        .as_ref()
        .and_then(util::find_element_indent);
    let edits = vec![TextEdit::new(range, wrap_snippet(element_indent, body))];
    ctx.push_edit(result, "Wrap in element", Some(CodeActionKind::REFACTOR), edits);
}

fn wrap_snippet(element_indent: Option<String>, body: &str) -> String {
    let indented_lines = body
        .lines()
        .map(|line| if line.is_empty() { line.to_string() } else { format!("    {line}") })
        .collect::<Vec<_>>();
    format!(
        "${{0:element}} {{\n{}{}\n}}",
        element_indent.unwrap_or_default(),
        indented_lines.join("\n")
    )
}

fn add_wrap(
    ctx: &Context,
    element: &SyntaxNode,
    range: Range,
    result: &mut Vec<CodeActionOrCommand>,
) {
    let element_indent = ctx
        .document_cache
        .element_at_position(&ctx.uri, &range.start)
        .as_ref()
        .and_then(util::find_element_indent);
    let edits =
        vec![TextEdit::new(range, wrap_snippet(element_indent, &element.text().to_string()))];
    ctx.push_edit(result, "Wrap in element", Some(CodeActionKind::REFACTOR), edits);
}

fn add_remove(
    ctx: &Context,
    element: &SyntaxNode,
    range: Range,
    result: &mut Vec<CodeActionOrCommand>,
) {
    fn is_sub_element(kind: SyntaxKind) -> bool {
        matches!(
            kind,
            SyntaxKind::SubElement | SyntaxKind::RepeatedElement | SyntaxKind::ConditionalElement
        )
    }
    fn is_sub_element_without_id(node: &NodeOrToken) -> bool {
        node.kind() == SyntaxKind::SubElement
            && node.as_node().and_then(|n| n.first_child_or_token()).map(|n| n.kind())
                == Some(SyntaxKind::Element)
    }
    let sub_elements = element
        .children_with_tokens()
        .skip_while(|n| !is_sub_element(n.kind()))
        .filter(|n| match n {
            NodeOrToken::Node(_) => is_sub_element(n.kind()),
            NodeOrToken::Token(t) => {
                t.kind() == SyntaxKind::Whitespace
                    && t.next_sibling_or_token().is_some_and(|n| is_sub_element(n.kind()))
            }
        })
        .collect::<Vec<_>>();

    let can_remove = if element.parent().is_some_and(|n| n.kind() == SyntaxKind::Component) {
        matches!(sub_elements.as_slice(), [sub_element] if is_sub_element_without_id(sub_element))
    } else {
        sub_elements.iter().any(|n| n.kind() == SyntaxKind::SubElement)
    };
    if !can_remove {
        return;
    }
    let unindented_lines = sub_elements
        .iter()
        .map(|n| match n {
            NodeOrToken::Node(n) => n
                .text()
                .to_string()
                .lines()
                .map(|line| line.strip_prefix("    ").unwrap_or(line).to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            NodeOrToken::Token(t) => t.text().strip_suffix("    ").unwrap_or(t.text()).to_string(),
        })
        .collect::<Vec<String>>();
    let edits = vec![TextEdit::new(range, unindented_lines.concat())];
    ctx.push_edit(result, "Remove element", Some(CodeActionKind::REFACTOR), edits);
}

fn add_repeat_and_conditional(
    ctx: &Context,
    element: &SyntaxNode,
    range: Range,
    result: &mut Vec<CodeActionOrCommand>,
) {
    let is_child_of_element = element
        .parent()
        .filter(|n| n.kind() == SyntaxKind::SubElement)
        .and_then(|n| n.parent())
        .is_some_and(|n| n.kind() == SyntaxKind::Element);
    if !is_child_of_element {
        return;
    }
    let insertion = Range::new(range.start, range.start);
    let edits = vec![TextEdit::new(insertion, "for ${1:name}[index] in ${0:model} : ".to_string())];
    ctx.push_edit(result, "Repeat element", Some(CodeActionKind::REFACTOR), edits);

    let edits = vec![TextEdit::new(insertion, "if ${0:condition} : ".to_string())];
    ctx.push_edit(result, "Make conditional", Some(CodeActionKind::REFACTOR), edits);
}

#[cfg(test)]
mod tests {
    use crate::language::code_actions::test::CodeActionRequest;

    const SUB_ELEMENT: &str = r#"export component Test {
    Rectangle {
        Text {
            text: "Hello";
        }
    }
}
"#;

    const CONDITIONAL_ELEMENT: &str = r#"export component Test {
    if true: Rectangle {
        background: red;

        Text { text: "A"; }

        Text {
            text: "B";
        }
    }
}
"#;

    #[test]
    fn test_code_action_element_needs_snippet_support() {
        for column in 0..=4 {
            CodeActionRequest::at_offset(SUB_ELEMENT, SUB_ELEMENT.find("Text").unwrap() + column)
                .load()
                .assert_empty();
        }
        CodeActionRequest::at_offset(
            CONDITIONAL_ELEMENT,
            CONDITIONAL_ELEMENT.find("Rectangle").unwrap(),
        )
        .load()
        .assert_empty();
    }

    #[test]
    fn test_code_action_sub_element() {
        for column in 0..=4 {
            let actions = CodeActionRequest::at_offset(
                SUB_ELEMENT,
                SUB_ELEMENT.find("Text").unwrap() + column,
            )
            .snippets()
            .load();
            assert_eq!(
                actions.titles(),
                ["Wrap in element", "Repeat element", "Make conditional"],
                "column {column}"
            );
            actions
                .assert(
                    "Wrap in element",
                    Some(lsp_types::CodeActionKind::REFACTOR),
                    r#"export component Test {
    Rectangle {
        ${0:element} {
            Text {
                text: "Hello";
            }
}
    }
}
"#,
                )
                .compiles_with(&[("element", "Rectangle")]);
            actions
                .assert(
                    "Repeat element",
                    Some(lsp_types::CodeActionKind::REFACTOR),
                    r#"export component Test {
    Rectangle {
        for ${1:name}[index] in ${0:model} : Text {
            text: "Hello";
        }
    }
}
"#,
                )
                .compiles_with(&[("name", "item"), ("model", "3")]);
            actions
                .assert(
                    "Make conditional",
                    Some(lsp_types::CodeActionKind::REFACTOR),
                    r#"export component Test {
    Rectangle {
        if ${0:condition} : Text {
            text: "Hello";
        }
    }
}
"#,
                )
                .compiles_with(&[("condition", "true")]);
        }
    }

    #[test]
    fn test_code_action_remove_element_of_conditional() {
        let actions = CodeActionRequest::at_offset(
            CONDITIONAL_ELEMENT,
            CONDITIONAL_ELEMENT.find("Rectangle").unwrap(),
        )
        .snippets()
        .load();
        assert_eq!(actions.titles(), ["Wrap in element", "Remove element"]);
        actions
            .assert(
                "Wrap in element",
                Some(lsp_types::CodeActionKind::REFACTOR),
                r#"export component Test {
    if true: ${0:element} {
        Rectangle {
            background: red;

            Text { text: "A"; }

            Text {
                text: "B";
            }
        }
}
}
"#,
            )
            .compiles_with(&[("element", "Rectangle")]);
        actions
            .assert(
                "Remove element",
                Some(lsp_types::CodeActionKind::REFACTOR),
                r#"export component Test {
    if true: Text { text: "A"; }

    Text {
        text: "B";
    }
}
"#,
            )
            .compiles();
    }

    #[test]
    fn test_code_action_remove_component_root() {
        CodeActionRequest::at("export component Test inherits 🔺Rectangle {\n    Text { }\n}\n")
            .snippets()
            .load()
            .assert(
                "Remove element",
                Some(lsp_types::CodeActionKind::REFACTOR),
                "export component Test inherits Text { }\n",
            )
            .compiles();
    }

    #[test]
    fn test_code_action_no_remove_component_root_with_repeated_or_conditional_child() {
        for child in ["for item in 3 : Text { }", "if true : Text { }"] {
            let actions = CodeActionRequest::at(&format!(
                "export component Test inherits 🔺Rectangle {{\n    {child}\n}}\n"
            ))
            .snippets()
            .load();
            assert!(!actions.titles().contains(&"Remove element"), "{child}");
        }
    }

    #[test]
    fn test_code_action_no_element_actions_in_global() {
        for source in [
            "global Foo {\n    🔺Text { }\n}\n",
            "global Foo 🔺Bar {\n    Text { }\n}\n",
            "global Foo 🔺Bar {\n    a := Text { }\n}\n",
        ] {
            CodeActionRequest::at(source).snippets().load().assert_empty();
        }
    }

    #[test]
    fn test_code_action_wrap_selected_element() {
        let source = "export component Test {\n    Image {}\n}\n";
        let start = source.find("Image").unwrap();
        let end = start + "Image {}".len();
        for (start, end) in [(start, start + "Image".len()), (start, end), (start, end + 1)] {
            CodeActionRequest::at_offset(source, start)
                .selection_end(end)
                .snippets()
                .load()
                .assert(
                    "Wrap in element",
                    Some(lsp_types::CodeActionKind::REFACTOR),
                    "export component Test {\n    ${0:element} {\n        Image {}\n}\n}\n",
                )
                .compiles_with(&[("element", "Rectangle")]);
        }
    }

    #[test]
    fn test_code_action_wrap_selected_siblings() {
        let source = "export component Test {\n    Image {}\n    Image {}\n}\n";
        let start = source.find("Image").unwrap();
        let end = source.rfind("Image").unwrap() + "Image {}".len();
        for (start, end) in [(start, end), (start - 4, end + 1)] {
            let actions =
                CodeActionRequest::at_offset(source, start).selection_end(end).snippets().load();
            assert_eq!(actions.titles(), ["Wrap in element"]);
            actions
                .assert(
                    "Wrap in element",
                    Some(lsp_types::CodeActionKind::REFACTOR),
                    "export component Test {\n    ${0:element} {\n        Image {}\n        Image {}\n}\n}\n",
                )
                .compiles_with(&[("element", "Rectangle")]);
        }
    }

    #[test]
    fn test_code_action_no_wrap_for_inexact_selection() {
        for (before, selected, after) in [
            ("", "export component Test { Image {} Image {} }", ""),
            ("export component Test { ", "Image {} Image {} width: 100px;", " }"),
            ("export component Test { ", "Image {} width: 100px; Image {}", " }"),
            ("export component Test { ", "Image {} for item in 3 : Image {} Image {}", " }"),
            ("export component Test { ", "Image {} if true : Image {} Image {}", " }"),
            ("export component Test { ", "Image {} // Keep this comment\nImage {}", " }"),
            ("export component Test { ", "Image {} Image {} Image {", "} }"),
            ("export component Test { Rectangle { ", "Image {} } Rectangle { Image {}", " } }"),
        ] {
            let source = format!("{before}{selected}{after}");
            let actions = CodeActionRequest::at_offset(&source, before.len())
                .selection_end(before.len() + selected.len())
                .snippets()
                .load();
            assert!(!actions.titles().contains(&"Wrap in element"), "{selected}");
        }
    }

    #[test]
    fn test_code_action_remove_element_with_id() {
        CodeActionRequest::at(
            "export component Test {\n    input := 🔺Rectangle {\n        Text { }\n    }\n}\n",
        )
        .snippets()
        .load()
        .assert(
            "Remove element",
            Some(lsp_types::CodeActionKind::REFACTOR),
            "export component Test {\n    input := Text { }\n}\n",
        )
        .compiles();
    }
}
