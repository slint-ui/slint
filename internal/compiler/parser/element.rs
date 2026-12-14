// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! The parser functions for elements and things inside them

use super::document::parse_qualified_name;
use super::expressions::{parse_expression, parse_object_notation};
use super::prelude::*;
use super::statements::parse_statement;
use super::r#type::parse_type;

#[cfg_attr(test, parser_test)]
/// ```test,Element
/// Item { }
/// Item { property: value; SubElement { } }
/// Item { if true: Rectangle {} }
/// Item { match foo { 1: Rectangle {} } }
/// ```
pub fn parse_element(p: &mut impl Parser) -> bool {
    let mut p = p.start_node(SyntaxKind::Element);
    if !parse_qualified_name(&mut *p) {
        return if p.test(SyntaxKind::LBrace) {
            // recover
            parse_element_content(&mut *p);
            p.expect(SyntaxKind::RBrace)
        } else {
            false
        };
    }

    if !p.expect(SyntaxKind::LBrace) {
        return false;
    }

    parse_element_content(&mut *p);

    p.expect(SyntaxKind::RBrace)
}

#[cfg_attr(test, parser_test)]
/// ```test
/// property1: value; property2: value;
/// sub := Sub { }
/// for xx in model: Sub {}
/// if condition : Sub {}
/// clicked => {}
/// callback foobar;
/// property<int> width;
/// animate someProp { }
/// animate * { }
/// @children
/// @deprecated("") property alias <=> two.way;
/// @shadowable @deprecated("") in-out property <int> yyy <=> two.way;
/// @deprecated("Use 'foobar' instead") callback old_callback <=> foobar;
/// @shadowable public function foo() {}
/// double_binding <=> element.property;
/// public pure function foo() {}
/// changed foo => {}
/// match (foo) { 1: Elem { } }
/// match bar.property { 1: Elem { } }
/// slot header;
/// slot <HeaderInterface> header;
/// slot header << Text {}
/// header {}
/// header << HeaderComponent {}
/// header << parentHeader;
/// ```
pub fn parse_element_content(p: &mut impl Parser) {
    let mut had_parse_error = false;
    loop {
        match p.nth(0).kind() {
            SyntaxKind::RBrace => return,
            SyntaxKind::Eof => return,
            SyntaxKind::Identifier => match p.nth(1).kind() {
                SyntaxKind::Identifier
                    if p.peek().as_str() == "default" && p.nth(1).as_str() == "slot" =>
                {
                    parse_slot_declaration(&mut *p);
                }
                SyntaxKind::Identifier | SyntaxKind::Semicolon | SyntaxKind::LAngle
                    if p.peek().as_str() == "slot" =>
                {
                    parse_slot_declaration(&mut *p)
                }
                SyntaxKind::Equal if is_sub_element_after_operator(&mut *p, false) => {
                    had_parse_error |= !parse_sub_element(&mut *p);
                }
                SyntaxKind::Colon | SyntaxKind::Equal => parse_property_binding(&mut *p),
                SyntaxKind::ColonEqual if !is_sub_element_after_operator(&mut *p, true) => {
                    parse_property_binding(&mut *p)
                }
                SyntaxKind::Dot => {
                    let mut p = p.start_node(SyntaxKind::DottedBinding);
                    parse_qualified_name(&mut *p);
                    if p.peek().kind() == SyntaxKind::LBrace {
                        parse_object_notation(&mut *p);
                        p.expect(SyntaxKind::Semicolon);
                    } else {
                        p.expect(SyntaxKind::Colon);
                        parse_binding_expression(&mut *p);
                    }
                }
                SyntaxKind::DoubleLess => {
                    had_parse_error |= !parse_slot_assignment_or_forwarding(&mut *p)
                }
                SyntaxKind::ColonEqual | SyntaxKind::LBrace => {
                    had_parse_error |= !parse_sub_element(&mut *p);
                }
                SyntaxKind::FatArrow | SyntaxKind::LParent
                    if !["if", "match"].contains(&p.peek().as_str()) =>
                {
                    parse_callback_connection(&mut *p)
                }
                SyntaxKind::DoubleArrow => parse_two_way_binding(&mut *p),
                SyntaxKind::Identifier if p.peek().as_str() == "for" => {
                    parse_repeated_element(&mut *p);
                }
                SyntaxKind::Identifier
                    if p.peek().as_str() == "callback"
                        || (p.peek().as_str() == "pure" && p.nth(1).as_str() == "callback") =>
                {
                    parse_callback_declaration(&mut *p, None);
                }
                SyntaxKind::Identifier
                    if p.peek().as_str() == "function"
                        || (matches!(p.peek().as_str(), "public" | "pure" | "protected")
                            && p.nth(1).as_str() == "function")
                        || (matches!(p.nth(1).as_str(), "public" | "pure" | "protected")
                            && p.nth(2).as_str() == "function") =>
                {
                    parse_function(&mut *p, None);
                }
                SyntaxKind::Identifier | SyntaxKind::Star if p.peek().as_str() == "animate" => {
                    parse_property_animation(&mut *p);
                }
                SyntaxKind::Identifier if p.peek().as_str() == "changed" => {
                    parse_changed_callback(&mut *p);
                }
                SyntaxKind::LAngle | SyntaxKind::Identifier if p.peek().as_str() == "property" => {
                    parse_property_declaration(&mut *p, None);
                }
                SyntaxKind::Identifier
                    if p.nth(1).as_str() == "property"
                        && matches!(
                            p.peek().as_str(),
                            "in" | "out" | "in_out" | "in-out" | "private"
                        ) =>
                {
                    parse_property_declaration(&mut *p, None);
                }
                _ if p.peek().as_str() == "if" => {
                    parse_if_element(&mut *p);
                }
                _ if p.peek().as_str() == "match" => {
                    let mut i = 1;
                    loop {
                        match p.nth(i).kind() {
                            SyntaxKind::FatArrow => {
                                parse_callback_connection(&mut *p);
                                break;
                            }
                            SyntaxKind::LBrace => {
                                parse_match_element(&mut *p);
                                break;
                            }
                            SyntaxKind::Eof => {
                                if !had_parse_error {
                                    p.error("Error: Expected '{'");
                                    had_parse_error = true;
                                }
                                p.consume();
                                break;
                            }
                            _ => i += 1,
                        }
                    }
                }
                SyntaxKind::LBracket if p.peek().as_str() == "states" => {
                    parse_states(&mut *p);
                }
                SyntaxKind::LBracket if p.peek().as_str() == "transitions" => {
                    parse_transitions(&mut *p);
                }
                SyntaxKind::Identifier if p.peek().as_str() == "implement" => {
                    parse_implement_statement(&mut *p);
                }
                _ => {
                    if p.peek().as_str() == "changed" {
                        // Try to recover some errors
                        parse_changed_callback(&mut *p);
                    } else {
                        p.consume();
                        if !had_parse_error {
                            p.error("Parse error");
                            had_parse_error = true;
                        }
                    }
                }
            },
            SyntaxKind::At => {
                if matches!(p.nth(1).as_str(), "deprecated" | "shadowable" | "testable") {
                    let checkpoint = p.checkpoint();
                    let attribute = parse_member_attributes(&mut *p);
                    // skip the visibility/purity keywords to reach the member keyword
                    let mut i = 0;
                    while matches!(
                        p.nth(i).as_str(),
                        "in" | "out"
                            | "in-out"
                            | "in_out"
                            | "private"
                            | "public"
                            | "protected"
                            | "pure"
                    ) {
                        i += 1;
                    }
                    match p.nth(i).as_str() {
                        "callback" => parse_callback_declaration(&mut *p, Some(checkpoint)),
                        "function" => parse_function(&mut *p, Some(checkpoint)),
                        "property" => parse_property_declaration(&mut *p, Some(checkpoint)),
                        _ => {
                            (0..i).for_each(|_| p.consume());
                            if let Some(attribute) = attribute {
                                p.error(format!(
                                    "@{attribute} can only be applied to a member declaration"
                                ));
                            }
                        }
                    }
                    continue;
                }
                let checkpoint = p.checkpoint();
                p.consume();
                if p.peek().as_str() == "children" {
                    let mut p =
                        p.start_node_at(checkpoint.clone(), SyntaxKind::ChildrenPlaceholder);
                    p.consume()
                } else {
                    p.test(SyntaxKind::Identifier);
                    p.error("Parse error: Expected @children")
                }
            }
            _ => {
                if !had_parse_error {
                    p.error("Parse error");
                    had_parse_error = true;
                }
                p.consume();
            }
        }
    }
}

// With `incomplete`, an element as typed in an editor also counts, so that completion works.
fn is_sub_element_after_operator(p: &mut impl Parser, incomplete: bool) -> bool {
    let mut i = 2;
    if incomplete
        && matches!(p.nth(i).kind(), SyntaxKind::LBrace | SyntaxKind::RBrace | SyntaxKind::Eof)
    {
        return true;
    }
    while p.nth(i).kind() == SyntaxKind::Identifier && p.nth(i + 1).kind() == SyntaxKind::Dot {
        i += 2;
    }
    p.nth(i).kind() == SyntaxKind::Identifier
        && match p.nth(i + 1).kind() {
            SyntaxKind::LBrace => true,
            SyntaxKind::Identifier | SyntaxKind::RBrace | SyntaxKind::Eof => incomplete,
            _ => false,
        }
}

#[cfg_attr(test, parser_test)]
/// ```test,SubElement
/// Bar {}
/// foo := Bar {}
/// Bar { x : y ; }
/// ```
/// Must consume at least one token
fn parse_sub_element(p: &mut impl Parser) -> bool {
    let mut p = p.start_node(SyntaxKind::SubElement);
    if matches!(p.nth(1).kind(), SyntaxKind::ColonEqual | SyntaxKind::Equal) {
        p.expect(SyntaxKind::Identifier);
        if p.peek().kind() == SyntaxKind::Equal {
            p.error("Parse error: unexpected '='. Use ':=' instead of '=' to name an element");
            p.consume();
        } else {
            p.expect(SyntaxKind::ColonEqual);
        }
    }
    parse_element(&mut *p)
}

#[cfg_attr(test, parser_test)]
/// ```test,SlotDeclaration
/// slot header;
/// slot <ContentInterface> content;
/// slot <*> wildcard;
/// default slot <[Entry]> entries;
/// slot <[Entry]> components;
/// slot <[*]> children;
/// slot header << Text { text: "Default"; }
/// slot header << label := Text {}
/// slot <[*]> items << [Rectangle {} Text {}]
/// ```
fn parse_slot_declaration(p: &mut impl Parser) {
    {
        let mut p = p.start_node(SyntaxKind::SlotDeclaration);
        if p.peek().as_str() == "default" {
            p.consume();
        }
        debug_assert_eq!(p.peek().as_str(), "slot");
        p.expect(SyntaxKind::Identifier); // "slot"
        if p.test(SyntaxKind::LAngle) {
            let collection = p.test(SyntaxKind::LBracket);
            if !p.test(SyntaxKind::Star) {
                parse_qualified_name(&mut *p);
            }
            if collection {
                p.expect(SyntaxKind::RBracket);
            }
            p.expect(SyntaxKind::RAngle);
        }
        let name = p.peek().as_str().to_owned();
        {
            let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
            p.expect(SyntaxKind::Identifier);
        }
        if !p.test(SyntaxKind::DoubleLess) {
            p.expect(SyntaxKind::Semicolon);
            return;
        }
        match p.peek().as_str() {
            _ if p.peek().kind() == SyntaxKind::LBracket => {
                parse_slot_element_list(&mut *p);
            }
            _ if p.peek().kind() == SyntaxKind::LBrace => {
                if p.nth(1).kind() == SyntaxKind::RBrace {
                    p.error(format!("Use 'slot {name};' for a slot without default content"));
                }
                parse_sub_element_or_empty(&mut *p, "slot");
            }
            keyword @ ("if" | "for")
                if !matches!(p.nth(1).kind(), SyntaxKind::LBrace | SyntaxKind::ColonEqual) =>
            {
                p.error(format!(
                    "Wrap the '{keyword}' in an element to use it as slot default content"
                ));
                p.until(SyntaxKind::Colon);
                parse_sub_element(&mut *p);
            }
            _ => {
                parse_sub_element(&mut *p);
            }
        }
    }
    report_stray_semicolon(p);
}

#[cfg_attr(test, parser_test)]
/// ```test,SlotAssignment
/// header << HeaderComponent {}
/// header << { }
/// entries << []
/// entries << [Rectangle {} Text {}]
/// ```
fn parse_slot_assignment(p: &mut impl Parser) -> bool {
    let mut p = p.start_node(SyntaxKind::SlotAssignment);
    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    p.expect(SyntaxKind::DoubleLess);
    if p.peek().kind() == SyntaxKind::LBracket {
        return parse_slot_element_list(&mut *p);
    }
    if !parse_sub_element_or_empty(&mut *p, "slot") {
        p.error("Expected element after '<<'");
        return false;
    }
    true
}

fn parse_slot_element_list(p: &mut impl Parser) -> bool {
    let mut p = p.start_node(SyntaxKind::SlotElementList);
    p.expect(SyntaxKind::LBracket);
    while p.peek().kind() == SyntaxKind::Identifier {
        if !parse_sub_element(&mut *p) {
            return false;
        }
    }
    p.expect(SyntaxKind::RBracket)
}

#[cfg_attr(test, parser_test)]
/// ```test,SlotForwarding
/// hostHeader << header;
/// hostHeader << header + 1;
/// ```
fn parse_slot_forwarding(p: &mut impl Parser) -> bool {
    let mut p = p.start_node(SyntaxKind::SlotForwarding);
    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    p.expect(SyntaxKind::DoubleLess);
    if !parse_expression(&mut *p) {
        return false;
    }
    p.expect(SyntaxKind::Semicolon)
}

fn parse_slot_assignment_or_forwarding(p: &mut impl Parser) -> bool {
    debug_assert_eq!(p.nth(1).kind(), SyntaxKind::DoubleLess);
    let rhs_first = p.nth(2).kind();
    let rhs_second = p.nth(3).kind();

    let is_slot_assignment = matches!(rhs_first, SyntaxKind::LBrace | SyntaxKind::LBracket)
        || (rhs_first == SyntaxKind::Identifier
            && matches!(rhs_second, SyntaxKind::LBrace | SyntaxKind::ColonEqual));

    if !is_slot_assignment {
        return parse_slot_forwarding(p);
    }
    if !parse_slot_assignment(&mut *p) {
        return false;
    }
    report_stray_semicolon(p);
    true
}

#[cfg_attr(test, parser_test)]
/// ```test,RepeatedElement
/// for xx in mm: Elem { }
/// for [idx] in mm: Elem { }
/// for xx [idx] in foo.bar: Elem { }
/// for _ in (xxx()): blah := Elem { Elem{} }
/// ```
/// Must consume at least one token
fn parse_repeated_element(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().as_str(), "for");
    let mut p = p.start_node(SyntaxKind::RepeatedElement);
    p.expect(SyntaxKind::Identifier); // "for"
    if p.nth(0).kind() == SyntaxKind::Identifier {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    if p.nth(0).kind() == SyntaxKind::LBracket {
        let mut p = p.start_node(SyntaxKind::RepeatedIndex);
        p.expect(SyntaxKind::LBracket);
        p.expect(SyntaxKind::Identifier);
        p.expect(SyntaxKind::RBracket);
    }
    if p.peek().as_str() != "in" {
        p.error("Invalid 'for' syntax: there should be a 'in' token");
        drop(p.start_node(SyntaxKind::Expression));
        drop(p.start_node(SyntaxKind::SubElement).start_node(SyntaxKind::Element));
        return;
    }
    p.consume(); // "in"
    parse_expression(&mut *p);
    p.expect(SyntaxKind::Colon);
    parse_sub_element(&mut *p);
}

#[cfg_attr(test, parser_test)]
/// ```test,ConditionalElement
/// if (condition) : Elem { }
/// if (foo ? bar : xx) : Elem { foo:bar; Elem {}}
/// if (true) : foo := Elem {}
/// if true && true : Elem {}
/// ```
/// Must consume at least one token
fn parse_if_element(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().as_str(), "if");
    let mut p = p.start_node(SyntaxKind::ConditionalElement);
    p.expect(SyntaxKind::Identifier); // "if"
    parse_expression(&mut *p);
    if !p.expect(SyntaxKind::Colon) {
        drop(p.start_node(SyntaxKind::SubElement).start_node(SyntaxKind::Element));
        return;
    }
    parse_sub_element(&mut *p);
}

#[cfg_attr(test, parser_test)]
/// ```test,MatchElement
/// match (foo) { one_case: Elem { } }
/// match foo { one_case: Elem { } another_case: Elem { } }
/// match (foo) { one_case: Elem { } another_case: Elem { } *: Elem { } }
/// match 1 { 1: Elem { } *: Elem { } }
/// match -1 { -1: Elem { } *: Elem { } }
/// ```
fn parse_match_element(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().as_str(), "match");
    let mut p = p.start_node(SyntaxKind::MatchElement);
    p.expect(SyntaxKind::Identifier); // "match"
    parse_expression(&mut *p);
    if !p.test(SyntaxKind::LBrace) {
        p.error("Expected '{' to start cases");
    }
    while ![SyntaxKind::RBrace, SyntaxKind::Star, SyntaxKind::Eof].contains(&p.peek().kind()) {
        parse_match_case(&mut *p);
    }
    if p.peek().kind() == SyntaxKind::Star {
        parse_wildcard_case(&mut *p);
        let mut reported = false;
        while p.peek().kind() == SyntaxKind::Star
            || (![SyntaxKind::RBrace, SyntaxKind::Eof].contains(&p.peek().kind())
                && p.nth(1).kind() == SyntaxKind::Colon)
        {
            if !reported {
                p.error("Cases after the '*' case are never hit");
                reported = true;
            }
            if p.peek().kind() == SyntaxKind::Star {
                parse_wildcard_case(&mut *p);
            } else {
                parse_match_case(&mut *p);
            }
        }
    }
    p.expect(SyntaxKind::RBrace);
}

#[cfg_attr(test, parser_test)]
/// ```test,MatchCase
/// foo: Elem { }
/// (foo): Elem { }
/// foo: { }
/// ```
fn parse_match_case(p: &mut impl Parser) {
    let mut p = p.start_node(SyntaxKind::MatchCase);
    parse_expression(&mut *p);
    parse_case_inner(&mut *p, "match case");
}

#[cfg_attr(test, parser_test)]
/// ```test,WildcardMatchCase
/// *: Elem { }
/// ```
fn parse_wildcard_case(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().kind(), SyntaxKind::Star);
    let mut p = p.start_node(SyntaxKind::WildcardMatchCase);
    p.expect(SyntaxKind::Star);
    parse_case_inner(&mut *p, "'*'");
}

fn parse_case_inner(p: &mut impl Parser, after: &str) {
    if !p.test(SyntaxKind::Colon) {
        p.error(format!("Expected ':' after {after}"));
        if p.peek().kind() != SyntaxKind::Identifier {
            p.consume();
        }
    }
    parse_sub_element_or_empty(p, "case");
}

fn parse_sub_element_or_empty(p: &mut impl Parser, what: &str) -> bool {
    if p.peek().kind() != SyntaxKind::LBrace {
        return parse_sub_element(p);
    }
    p.expect(SyntaxKind::LBrace);
    if p.peek().kind() == SyntaxKind::Identifier {
        p.error(format!("Remove '{{ }}' around {what} element"));
        parse_sub_element(&mut *p);
    }
    p.expect(SyntaxKind::RBrace);
    true
}

fn report_stray_semicolon(p: &mut impl Parser) {
    if p.peek().kind() == SyntaxKind::Semicolon {
        p.error("Remove the ';' after the slot content");
        p.consume();
    }
}

#[cfg_attr(test, parser_test)]
/// ```test,Binding
/// foo: bar;
/// foo: {}
/// foo: {};
/// ```
fn parse_property_binding(p: &mut impl Parser) {
    let mut p = p.start_node(SyntaxKind::Binding);
    p.consume();
    match p.peek().kind() {
        SyntaxKind::ColonEqual => {
            p.error(
                "Parse error: expected an element after ':='. Use ':' instead of ':=' to set a binding",
            );
            p.consume();
        }
        SyntaxKind::Equal => {
            p.error("Parse error: unexpected '='. Use ':' instead of '=' to set a binding");
            p.consume();
        }
        _ => {
            p.expect(SyntaxKind::Colon);
        }
    }
    parse_binding_expression(&mut *p);
}

#[cfg_attr(test, parser_test)]
/// ```test,BindingExpression
/// {  }
/// expression ;
/// {expression }
/// {object: 42};
/// {..base};
/// {};
/// ```
fn parse_binding_expression(p: &mut impl Parser) -> bool {
    let mut p = p.start_node(SyntaxKind::BindingExpression);
    let empty_literal =
        p.nth(1).kind() == SyntaxKind::RBrace && p.nth(2).kind() == SyntaxKind::Semicolon;
    if p.nth(0).kind() == SyntaxKind::LBrace && !empty_literal && !starts_struct_literal(&mut *p) {
        parse_code_block(&mut *p);
        p.test(SyntaxKind::Semicolon);
        true
    } else if parse_expression(&mut *p) {
        p.expect(SyntaxKind::Semicolon)
    } else {
        p.test(SyntaxKind::Semicolon);
        false
    }
}

fn starts_struct_literal(p: &mut impl Parser) -> bool {
    if p.nth(1).kind() == SyntaxKind::DotDot {
        return true;
    }
    let mut next = 2;
    while p.nth(next).kind() == SyntaxKind::Dot && p.nth(next + 1).kind() == SyntaxKind::Identifier
    {
        next += 2;
    }
    p.nth(next).kind() == SyntaxKind::Colon
}

#[cfg_attr(test, parser_test)]
/// ```test,CodeBlock
/// {  }
/// { expression }
/// { expression ; expression }
/// { expression ; expression ; }
/// { ;;;; }
/// ```
pub fn parse_code_block(p: &mut impl Parser) {
    let mut p = p.start_node(SyntaxKind::CodeBlock);
    p.expect(SyntaxKind::LBrace); // Or assert?

    while p.nth(0).kind() != SyntaxKind::RBrace {
        if !parse_statement(&mut *p) {
            break;
        }
    }
    p.expect(SyntaxKind::RBrace);
}

#[cfg_attr(test, parser_test)]
/// ```test,CallbackConnection
/// clicked => {}
/// clicked => bar ;
/// clicked => { foo; } ;
/// clicked() => { foo; }
/// mouse_move(x, y) => {}
/// mouse_move(x, y, ) => { bar; goo; }
/// ```
fn parse_callback_connection(p: &mut impl Parser) {
    let mut p = p.start_node(SyntaxKind::CallbackConnection);
    p.consume(); // the identifier
    if p.test(SyntaxKind::LParent) {
        while p.peek().kind() != SyntaxKind::RParent {
            {
                let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
                p.expect(SyntaxKind::Identifier);
            }
            if !p.test(SyntaxKind::Comma) {
                break;
            }
        }
        p.expect(SyntaxKind::RParent);
    }
    p.expect(SyntaxKind::FatArrow);
    if p.nth(0).kind() == SyntaxKind::LBrace && !starts_struct_literal(&mut *p) {
        parse_code_block(&mut *p);
        p.test(SyntaxKind::Semicolon);
    } else if parse_expression(&mut *p) {
        p.expect(SyntaxKind::Semicolon);
    } else {
        p.test(SyntaxKind::Semicolon);
    }
}

#[cfg_attr(test, parser_test)]
/// ```test,TwoWayBinding
/// foo <=> bar;
/// foo <=> bar.xxx;
/// ```
fn parse_two_way_binding(p: &mut impl Parser) {
    let mut p = p.start_node(SyntaxKind::TwoWayBinding);
    p.consume(); // the identifier
    p.expect(SyntaxKind::DoubleArrow);
    parse_expression(&mut *p);
    p.expect(SyntaxKind::Semicolon);
}

#[cfg_attr(test, parser_test)]
/// ```test,ImplementStatement
/// implement Foo <=> self;
/// implement Foo <=> root;
/// implement Foo <=> parent;
/// implement Foo <=> inner;
/// implement Qualified.Foo <=> self;
/// ```
fn parse_implement_statement(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().as_str(), "implement");
    let mut p = p.start_node(SyntaxKind::ImplementStatement);
    p.expect(SyntaxKind::Identifier); // "implement"
    parse_qualified_name(&mut *p);
    p.expect(SyntaxKind::DoubleArrow);
    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    p.expect(SyntaxKind::Semicolon);
}

#[cfg_attr(test, parser_test)]
/// ```test,CallbackDeclaration
/// callback foobar;
/// callback my_callback();
/// callback foo(int, string);
/// callback foo(foo: int, string, xx: { a: string });
/// pure callback one_arg({ a: string, b: string});
/// callback end_coma(a, b, c,);
/// callback with_return(a, b) -> int;
/// callback with_return2({a: string}) -> { a: string };
/// callback foobar <=> elem.foobar;
/// ```
/// Must consume at least one token
fn parse_callback_declaration<P: Parser>(p: &mut P, checkpoint: Option<P::Checkpoint>) {
    let checkpoint = checkpoint.unwrap_or_else(|| p.checkpoint());
    let mut p = p.start_node_at(checkpoint, SyntaxKind::CallbackDeclaration);
    if p.peek().as_str() == "pure" {
        p.consume();
    }
    debug_assert_eq!(p.peek().as_str(), "callback");
    p.expect(SyntaxKind::Identifier); // "callback"
    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    if p.test(SyntaxKind::LParent) {
        while p.peek().kind() != SyntaxKind::RParent {
            {
                let mut p = p.start_node(SyntaxKind::CallbackDeclarationParameter);
                if p.peek().kind() == SyntaxKind::Identifier && p.nth(1).kind() == SyntaxKind::Colon
                {
                    {
                        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
                        p.expect(SyntaxKind::Identifier);
                    }
                    p.expect(SyntaxKind::Colon);
                }
                parse_type(&mut *p);
            }
            if !p.test(SyntaxKind::Comma) {
                break;
            }
        }
        p.expect(SyntaxKind::RParent);
        if p.test(SyntaxKind::Arrow) {
            let mut p = p.start_node(SyntaxKind::ReturnType);
            parse_type(&mut *p);
        }

        if p.peek().kind() == SyntaxKind::DoubleArrow {
            p.error("When declaring a callback alias, one must omit parentheses. e.g. 'callback foo <=> other.bar;'");
        }
    } else if p.test(SyntaxKind::Arrow) {
        // Force callback with return value to also have parentheses, we could remove this
        // restriction in the future
        p.error("Callback with return value must be declared with parentheses e.g. 'callback foo() -> int;'");
        parse_type(&mut *p);
    }

    if p.peek().kind() == SyntaxKind::DoubleArrow {
        let mut p = p.start_node(SyntaxKind::TwoWayBinding);
        p.expect(SyntaxKind::DoubleArrow);
        parse_expression(&mut *p);
    }

    p.expect(SyntaxKind::Semicolon);
}

#[cfg_attr(test, parser_test)]
/// ```test
/// @deprecated("")
/// @deprecated("Some message")
/// @shadowable
/// @testable
/// ```
fn parse_member_attributes(p: &mut impl Parser) -> Option<&'static str> {
    let mut seen: Vec<&'static str> = Vec::new();
    while p.nth(0).kind() == SyntaxKind::At
        && matches!(p.nth(1).as_str(), "deprecated" | "shadowable" | "testable")
    {
        let is_deprecated = p.nth(1).as_str() == "deprecated";
        let (name, kind) = match p.nth(1).as_str() {
            "deprecated" => ("deprecated", SyntaxKind::PropertyDeprecation),
            "shadowable" => ("shadowable", SyntaxKind::ShadowableAttribute),
            _ => ("testable", SyntaxKind::TestableAttribute),
        };
        let duplicated = seen.contains(&name);
        seen.push(name);
        let mut p = p.start_node(kind);
        p.consume(); // "@"
        p.consume(); // the attribute name
        if duplicated {
            p.error(format!("Duplicated @{name} attribute"));
        }
        if is_deprecated {
            if !p.test(SyntaxKind::LParent) {
                p.error("@deprecated requires a message in parentheses. Use '@deprecated(\"\")' to deprecate without advising on a replacement");
            } else {
                let peek = p.peek();
                if peek.kind() != SyntaxKind::StringLiteral
                    || !peek.as_str().starts_with('"')
                    || !peek.as_str().ends_with('"')
                {
                    p.error("@deprecated message must be a plain string literal, without any '\\{}' expressions");
                    p.until(SyntaxKind::RParent);
                } else {
                    p.expect(SyntaxKind::StringLiteral);
                    p.expect(SyntaxKind::RParent);
                }
            }
        }
    }
    seen.first().copied()
}

#[cfg_attr(test, parser_test)]
/// ```test,PropertyDeclaration
/// in property <int> xxx;
/// property<int> foobar;
/// property<string> text: "Something";
/// property<string> text <=> two.way;
/// property alias <=> two.way;
/// ```
fn parse_property_declaration<P: Parser>(p: &mut P, checkpoint: Option<P::Checkpoint>) {
    let checkpoint = checkpoint.unwrap_or_else(|| p.checkpoint());
    while matches!(p.peek().as_str(), "in" | "out" | "in-out" | "in_out" | "private") {
        p.consume();
    }
    if p.peek().as_str() != "property" {
        p.error("Expected 'property' keyword");
        return;
    }
    let mut p = p.start_node_at(checkpoint, SyntaxKind::PropertyDeclaration);
    p.consume(); // property

    if p.test(SyntaxKind::LAngle) {
        parse_type(&mut *p);
        p.expect(SyntaxKind::RAngle);
    } else if p.nth(0).kind() == SyntaxKind::Identifier
        && p.nth(1).kind() != SyntaxKind::DoubleArrow
    {
        p.error("Missing type. The syntax to declare a property is `property <type> name;`. Only two way bindings can omit the type");
    }

    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }

    match p.nth(0).kind() {
        SyntaxKind::Colon => {
            p.consume();
            parse_binding_expression(&mut *p);
        }
        SyntaxKind::DoubleArrow => {
            let mut p = p.start_node(SyntaxKind::TwoWayBinding);
            p.consume();
            parse_expression(&mut *p);
            p.expect(SyntaxKind::Semicolon);
        }
        _ => {
            p.expect(SyntaxKind::Semicolon);
        }
    }
}

#[cfg_attr(test, parser_test)]
/// ```test,PropertyAnimation
/// animate x { duration: 1000; }
/// animate x, foo.y {  }
/// animate * {  }
/// ```
fn parse_property_animation(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().as_str(), "animate");
    let mut p = p.start_node(SyntaxKind::PropertyAnimation);
    p.expect(SyntaxKind::Identifier); // animate
    if p.nth(0).kind() == SyntaxKind::Star {
        p.consume();
    } else {
        parse_qualified_name(&mut *p);
        while p.nth(0).kind() == SyntaxKind::Comma {
            p.consume();
            parse_qualified_name(&mut *p);
        }
    };
    p.expect(SyntaxKind::LBrace);

    loop {
        match p.nth(0).kind() {
            SyntaxKind::RBrace => {
                p.consume();
                return;
            }
            SyntaxKind::Eof => return,
            SyntaxKind::Identifier => match p.nth(1).kind() {
                SyntaxKind::Colon | SyntaxKind::Equal => parse_property_binding(&mut *p),
                SyntaxKind::ColonEqual if !is_sub_element_after_operator(&mut *p, true) => {
                    parse_property_binding(&mut *p)
                }
                _ => {
                    p.consume();
                    p.error("Only bindings are allowed in animations");
                }
            },
            _ => {
                p.consume();
                p.error("Only bindings are allowed in animations");
            }
        }
    }
}

#[cfg_attr(test, parser_test)]
/// ```test,PropertyChangedCallback
/// changed the-property => { x = y; }
/// changed foo => debug(13);
/// changed xyz => { foo() };
/// ```
fn parse_changed_callback(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().as_str(), "changed");
    let mut p = p.start_node(SyntaxKind::PropertyChangedCallback);
    p.expect(SyntaxKind::Identifier); // changed
    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    p.expect(SyntaxKind::FatArrow);

    if p.nth(0).kind() == SyntaxKind::LBrace && !starts_struct_literal(&mut *p) {
        parse_code_block(&mut *p);
        p.test(SyntaxKind::Semicolon);
    } else if parse_expression(&mut *p) {
        p.expect(SyntaxKind::Semicolon);
    } else {
        p.test(SyntaxKind::Semicolon);
    }
}

#[cfg_attr(test, parser_test)]
/// ```test,States
/// states []
/// states [ foo when bar : { x:y; } another_state : { x:z; }]
/// ```
fn parse_states(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().as_str(), "states");
    let mut p = p.start_node(SyntaxKind::States);
    p.expect(SyntaxKind::Identifier); // "states"
    p.expect(SyntaxKind::LBracket);
    while parse_state(&mut *p) {}
    p.expect(SyntaxKind::RBracket);
}

#[cfg_attr(test, parser_test)]
/// ```test,State
/// foo : { x: 1px + 2px; aaa.y: {1px + 2px} }
/// foo when bar == 1:  { color: blue; foo.color: red;   }
/// a when b:  { color: blue; in { animate color { duration: 120s; } }   }
/// a when b:  { out { animate foo.bar { } } foo.bar: 42;  }
/// ```
fn parse_state(p: &mut impl Parser) -> bool {
    if p.nth(0).kind() != SyntaxKind::Identifier {
        return false;
    }
    let mut p = p.start_node(SyntaxKind::State);
    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    if p.peek().as_str() == "when" {
        p.consume();
        parse_expression(&mut *p);
    }
    p.expect(SyntaxKind::Colon);
    if !p.expect(SyntaxKind::LBrace) {
        return false;
    }

    loop {
        match p.nth(0).kind() {
            SyntaxKind::RBrace => {
                p.consume();
                return true;
            }
            SyntaxKind::Eof => return false,
            _ => {
                if p.nth(1).kind() == SyntaxKind::LBrace
                    && matches!(p.peek().as_str(), "in" | "out" | "in-out" | "in_out")
                {
                    let mut p = p.start_node(SyntaxKind::Transition);
                    p.consume(); // "in", "out" or "in-out"
                    p.expect(SyntaxKind::LBrace);
                    if !parse_transition_inner(&mut *p) {
                        return false;
                    }
                    continue;
                };
                let checkpoint = p.checkpoint();
                if !parse_qualified_name(&mut *p)
                    || !p.expect(SyntaxKind::Colon)
                    || !parse_binding_expression(&mut *p)
                {
                    p.test(SyntaxKind::RBrace);
                    return false;
                }
                let _ = p.start_node_at(checkpoint, SyntaxKind::StatePropertyChange);
            }
        }
    }
}

#[cfg_attr(test, parser_test)]
/// ```test,Transitions
/// transitions []
/// transitions [in checked: {animate x { duration: 88ms; }} out checked: {animate x { duration: 88ms; }} in-out checked: {animate x { duration: 88ms; }}]
/// ```
fn parse_transitions(p: &mut impl Parser) {
    debug_assert_eq!(p.peek().as_str(), "transitions");
    let mut p = p.start_node(SyntaxKind::Transitions);
    p.expect(SyntaxKind::Identifier); // "transitions"
    p.expect(SyntaxKind::LBracket);
    while p.nth(0).kind() != SyntaxKind::RBracket && parse_transition(&mut *p) {}
    p.expect(SyntaxKind::RBracket);
}

#[cfg_attr(test, parser_test)]
/// ```test,Transition
/// in pressed : {}
/// in pressed: { animate x { duration: 88ms; } }
/// out pressed: { animate x { duration: 88ms; } }
/// in-out pressed: { animate x { duration: 88ms; } }
/// ```
fn parse_transition(p: &mut impl Parser) -> bool {
    if !matches!(p.peek().as_str(), "in" | "out" | "in-out" | "in_out") {
        p.error("Expected 'in', 'out', or 'in-out' to declare a transition");
        return false;
    }
    let mut p = p.start_node(SyntaxKind::Transition);
    p.consume(); // "in", "out" or "in-out"
    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    p.expect(SyntaxKind::Colon);
    if !p.expect(SyntaxKind::LBrace) {
        return false;
    }
    parse_transition_inner(&mut *p)
}

#[cfg_attr(test, parser_test)]
/// ```test
/// }
/// animate x { duration: 88ms; }  animate foo.bar { } }
/// ```
fn parse_transition_inner(p: &mut impl Parser) -> bool {
    loop {
        match p.nth(0).kind() {
            SyntaxKind::RBrace => {
                p.consume();
                return true;
            }
            SyntaxKind::Eof => return false,
            SyntaxKind::Identifier if p.peek().as_str() == "animate" => {
                parse_property_animation(&mut *p);
            }
            _ => {
                p.consume();
                p.error("Expected 'animate'");
            }
        }
    }
}

#[cfg_attr(test, parser_test)]
/// ```test,Function
/// function foo() {}
/// function bar(xx : int) { yy = xx; }
/// function bar(xx : int,) -> int { return 42; }
/// public function aa(x: int, b: {a: int}, c: int) {}
/// protected pure function fff() {}
/// function foo();
/// function foo() -> int;
/// ```
fn parse_function<P: Parser>(p: &mut P, checkpoint: Option<P::Checkpoint>) {
    let checkpoint = checkpoint.unwrap_or_else(|| p.checkpoint());
    let mut p = p.start_node_at(checkpoint, SyntaxKind::Function);
    if matches!(p.peek().as_str(), "public" | "protected") {
        p.consume();
        if p.peek().as_str() == "pure" {
            p.consume()
        }
    } else if p.peek().as_str() == "pure" {
        p.consume();
        if matches!(p.peek().as_str(), "public" | "protected") {
            p.consume()
        }
    }
    if p.peek().as_str() != "function" {
        p.error("Unexpected identifier");
        p.consume();
        while p.peek().kind == SyntaxKind::Identifier && p.peek().as_str() != "function" {
            p.consume();
        }
    }
    debug_assert_eq!(p.peek().as_str(), "function");
    p.expect(SyntaxKind::Identifier); // "function"
    {
        let mut p = p.start_node(SyntaxKind::DeclaredIdentifier);
        p.expect(SyntaxKind::Identifier);
    }
    if p.expect(SyntaxKind::LParent) {
        while p.peek().kind() != SyntaxKind::RParent {
            let mut p_arg = p.start_node(SyntaxKind::ArgumentDeclaration);
            {
                let mut p = p_arg.start_node(SyntaxKind::DeclaredIdentifier);
                p.expect(SyntaxKind::Identifier);
            }
            p_arg.expect(SyntaxKind::Colon);
            parse_type(&mut *p_arg);
            drop(p_arg);
            if !p.test(SyntaxKind::Comma) {
                break;
            }
        }
        p.expect(SyntaxKind::RParent);
        if p.test(SyntaxKind::Arrow) {
            let mut p = p.start_node(SyntaxKind::ReturnType);
            parse_type(&mut *p);
        }
    }

    if p.peek().kind() == SyntaxKind::LBrace {
        parse_code_block(&mut *p);
    } else if !p.test(SyntaxKind::Semicolon) {
        p.error("Expected function body or semicolon");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_default_wrapped_in_if_or_for_recovers() {
        for source in ["slot x << if true: Text {}", "slot x << for i in 2: Text {}"] {
            let mut diag = Default::default();
            let mut p = DefaultParser::new(source, &mut diag);
            parse_slot_declaration(&mut p);
            assert!(p.diags.has_errors(), "{source}");
            assert_eq!(p.cursor, p.tokens.len(), "{source}");
            syntax_nodes::SlotDeclaration::verify(SyntaxNode {
                node: rowan::SyntaxNode::new_root(p.builder.finish()),
                source_file: Default::default(),
            });
        }
    }
}
