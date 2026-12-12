// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use crate::llr::Expression;
#[cfg(feature = "bundle-translations")]
use crate::source_path::SourcePath;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
#[cfg(feature = "bundle-translations")]
use rspolib::TranslatedEntry;
use smol_str::SmolStr;
#[cfg(feature = "bundle-translations")]
use smol_str::ToSmolStr;
#[cfg(feature = "bundle-translations")]
use std::collections::HashMap;
#[cfg(feature = "bundle-translations")]
use std::collections::hash_map::Entry;
#[cfg(feature = "bundle-translations")]
use std::path::Path;
#[cfg(feature = "bundle-translations")]
use std::rc::Rc;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Translations {
    /// The strings and the plural forms of every language, one after the other.
    pub text: String,
    /// The range in `text` of each string without plural forms,
    /// for each language and then each string.
    /// The LLR refers to a string by its index.
    /// An empty range stands for a string without translation.
    pub strings: Vec<Range<u32>>,
    /// The range in `text` of each plural form.
    pub forms: Vec<Range<u32>>,
    /// The range in `forms` of the plural forms of each string with plural forms,
    /// for each language and then each string.
    /// The LLR refers to a string by its index.
    /// An empty range stands for a string without translation.
    pub plurals: Vec<Range<u32>>,

    /// Expression is a function that maps its first and only argument (an integer)
    /// to the plural form index (an integer)
    /// It can only do basic mathematical operations.
    /// The expression cannot reference properties or variable.
    /// Only builtin math functions, and its first argument
    pub plural_rules: Vec<Option<Expression>>,

    /// The "names" of the languages and the decimal separator
    pub languages: Vec<(SmolStr, char)>,
}

impl Translations {
    /// The number of strings without plural forms.
    pub fn string_count(&self) -> usize {
        self.strings.len() / self.languages.len()
    }

    /// The number of strings with plural forms.
    pub fn plural_count(&self) -> usize {
        self.plurals.len() / self.languages.len()
    }

    /// The string without plural forms at `index` in `language`,
    /// or `None` if it has no translation in that language.
    /// The first language, the source, always has the string.
    pub fn string(&self, language: usize, index: usize) -> Option<&str> {
        let range = &self.strings[language * self.string_count() + index];
        (language == 0 || !range.is_empty()).then(|| &self.text[indices(range)])
    }

    /// The plural forms of the string at `index` in `language`,
    /// or `None` if it has no translation in that language.
    pub fn plural_forms(
        &self,
        language: usize,
        index: usize,
    ) -> Option<impl Iterator<Item = &str> + Clone> {
        let range = &self.plurals[language * self.plural_count() + index];
        (!range.is_empty())
            .then(|| self.forms[indices(range)].iter().map(|form| &self.text[indices(form)]))
    }
}

fn indices(range: &Range<u32>) -> Range<usize> {
    range.start as usize..range.end as usize
}

#[cfg(feature = "bundle-translations")]
#[derive(Clone)]
pub struct TranslationsBuilder {
    /// Each string without plural forms, in every language.
    strings: Vec<Vec<Option<SmolStr>>>,
    /// The plural forms of each string with plural forms, in every language.
    plurals: Vec<Vec<Option<Vec<SmolStr>>>>,
    plural_rules: Vec<Option<Expression>>,
    languages: Vec<(SmolStr, char)>,
    /// Maps (msgid, msgid_plural, msgctx) to the index in the result
    /// (the index is in strings or plurals depending if there is a plural)
    map: HashMap<(SmolStr, SmolStr, SmolStr), usize>,

    /// The catalog containing the translations
    catalogs: Rc<Vec<rspolib::POFile>>,
}

#[cfg(feature = "bundle-translations")]
impl TranslationsBuilder {
    pub fn load_translations(
        path: &Path,
        domain: &str,
        all_loaded_files: &mut std::collections::BTreeSet<SourcePath>,
    ) -> std::io::Result<Self> {
        let mut languages = vec![("".into(), i_slint_common::DEFAULT_DECIMAL_SEPARATOR)];
        let mut catalogs = Vec::new();
        let mut plural_rules =
            vec![Some(plural_rule_parser::parse_rule_expression("n!=1").unwrap())];
        // Sort the entries so the bundled language order doesn't depend on the
        // filesystem's directory order.
        // Otherwise the same sources produce different string tables on
        // different machines, which breaks reproducible builds.
        let mut entries = std::fs::read_dir(path)
            .map_err(|e| std::io::Error::other(format!("Error reading directory {path:?}: {e}")))?
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|l| l.file_name());
        for l in entries {
            let path = l.path().join("LC_MESSAGES").join(format!("{domain}.po"));
            if path.exists() {
                all_loaded_files.insert(SourcePath::File(path.clone()));
                let catalog = rspolib::pofile(path.as_path()).map_err(|e| {
                    std::io::Error::other(format!("Error parsing {}: {e}", path.display()))
                })?;
                let language_name = l.file_name().to_string_lossy().to_smolstr();
                languages.push((
                    language_name.clone(),
                    i_slint_common::decimal_separator_for_locale(language_name.as_str()),
                ));

                let expr = if let Some(header) = catalog.metadata.get("Plural-Forms") {
                    let plural_expr = header.split(';').find_map(|sub_entry| {
                        let (key, expression) = sub_entry.split_once('=')?;
                        (key.trim() == "plural").then_some(expression)
                    });
                    plural_expr.ok_or_else(|| {
                        std::io::Error::other(format!(
                            "Error parsing plural rules in {}",
                            path.display()
                        ))
                    })?
                } else {
                    "n != 1"
                };
                plural_rules.push(Some(plural_rule_parser::parse_rule_expression(expr).map_err(
                    |_| {
                        std::io::Error::other(format!(
                            "Error parsing plural rules in {}",
                            path.display()
                        ))
                    },
                )?));

                catalogs.push(catalog);
            }
        }
        if catalogs.is_empty() {
            return Err(std::io::Error::other(format!(
                "No translations found. We look for files in '{}/<lang>/LC_MESSAGES/{domain}.po",
                path.display()
            )));
        }
        Ok(Self {
            strings: Vec::new(),
            plurals: Vec::new(),
            plural_rules,
            languages,
            map: HashMap::new(),
            catalogs: Rc::new(catalogs),
        })
    }

    pub fn lower_translate_call(&mut self, args: Vec<Expression>) -> Expression {
        let [original, contextid, _domain, format_args, n, plural] = args
            .try_into()
            .expect("The resolving pass should have ensured that the arguments are correct");
        let original = get_string(original).expect("original must be a string");
        let contextid = get_string(contextid).expect("contextid must be a string");
        let plural = get_string(plural).expect("plural must be a string");

        let is_plural =
            !plural.is_empty() || !matches!(n, Expression::NumberLiteral(f) if f == 1.0);

        match self.map.entry((original.clone(), plural.clone(), contextid.clone())) {
            Entry::Occupied(entry) => Expression::TranslationReference {
                format_args: format_args.into(),
                string_index: *entry.get(),
                plural: is_plural.then(|| n.into()),
            },
            Entry::Vacant(entry) => {
                let messages = self
                    .catalogs
                    .iter()
                    .map(|catalog| find_translated(catalog, &original, &contextid));
                let idx = if is_plural {
                    let messages = std::iter::once(Some(vec![original.clone(), plural.clone()]))
                        .chain(messages.map(|opt_entry| {
                            opt_entry.and_then(|entry| {
                                if entry.msgstr_plural.is_empty() {
                                    None
                                } else {
                                    Some(
                                        entry
                                            .msgstr_plural
                                            .iter()
                                            .map(|s| s.to_smolstr())
                                            .collect(),
                                    )
                                }
                            })
                        }))
                        .collect();
                    self.plurals.push(messages);
                    self.plurals.len() - 1
                } else {
                    let messages = std::iter::once(Some(original.clone()))
                        .chain(messages.map(|opt_entry| {
                            opt_entry.and_then(|entry| entry.msgstr.map(|s| s.to_smolstr()))
                        }))
                        .collect::<Vec<_>>();
                    self.strings.push(messages);
                    self.strings.len() - 1
                };
                Expression::TranslationReference {
                    format_args: format_args.into(),
                    string_index: *entry.insert(idx),
                    plural: is_plural.then(|| n.into()),
                }
            }
        }
    }

    /// Reports an error for each `@tr()` that lacks a translation in one of the loaded languages.
    pub fn report_missing_translations(
        &self,
        doc: &crate::object_tree::Document,
        diag: &mut crate::diagnostics::BuildDiagnostics,
    ) {
        use crate::builtin_functions::BuiltinFunction;
        use crate::expression_tree::{Callable, Expression as TreeExpression};
        let mut seen = std::collections::HashSet::new();
        doc.visit_all_used_components(|component| {
            crate::object_tree::visit_all_expressions(component, |expr, _| {
                expr.visit_recursive(&mut |expr| {
                    let TreeExpression::FunctionCall {
                        function: Callable::Builtin(BuiltinFunction::Translate),
                        arguments,
                        source_location: Some(location),
                    } = expr
                    else {
                        return;
                    };
                    let [
                        TreeExpression::StringLiteral(original),
                        TreeExpression::StringLiteral(context),
                        _,
                        _,
                        _,
                        TreeExpression::StringLiteral(plural),
                    ] = arguments.as_slice()
                    else {
                        return;
                    };
                    let Some(file) = location.source_file.as_ref().map(|f| f.path()) else {
                        return;
                    };
                    if file.is_builtin() || !seen.insert((file.to_owned(), location.span.offset)) {
                        return;
                    }
                    let missing = self
                        .catalogs
                        .iter()
                        .zip(self.languages.iter().skip(1))
                        .filter(|(catalog, _)| match find_translated(catalog, original, context) {
                            Some(entry) if plural.is_empty() => entry.msgstr.is_none(),
                            Some(entry) => entry.msgstr_plural.is_empty(),
                            None => true,
                        })
                        .map(|(_, (language, _))| format!("'{language}'"))
                        .collect::<Vec<_>>();
                    if !missing.is_empty() {
                        let context = if context.is_empty() {
                            String::new()
                        } else {
                            format!(" in context '{context}'")
                        };
                        diag.push_error(
                            format!(
                                "No translation of '{original}'{context} for {}. Add it to the translation files",
                                missing.join(", ")
                            ),
                            location,
                        );
                    }
                })
            });
        });
    }

    /// The translations, with equal strings sharing one range of the text.
    pub fn result(self) -> Translations {
        let to_u32 = |index: usize| u32::try_from(index).unwrap();
        let mut text = String::new();
        let mut text_ranges = HashMap::<SmolStr, Range<u32>>::new();
        let mut text_range = |s: &SmolStr| {
            text_ranges
                .entry(s.clone())
                .or_insert_with(|| {
                    let start = to_u32(text.len());
                    text.push_str(s);
                    start..to_u32(text.len())
                })
                .clone()
        };
        let languages = 0..self.languages.len();
        let strings = languages
            .clone()
            .flat_map(|language| self.strings.iter().map(move |s| s.get(language)))
            .map(|s| s.and_then(Option::as_ref).map_or(0..0, &mut text_range))
            .collect();
        let mut forms = Vec::new();
        let plurals = languages
            .flat_map(|language| self.plurals.iter().map(move |p| p.get(language)))
            .map(|p| match p.and_then(Option::as_ref) {
                Some(p) => {
                    let start = to_u32(forms.len());
                    forms.extend(p.iter().map(&mut text_range));
                    start..to_u32(forms.len())
                }
                None => 0..0,
            })
            .collect();
        Translations {
            text,
            strings,
            forms,
            plurals,
            plural_rules: self.plural_rules,
            languages: self.languages,
        }
    }

    /// Add all characters in any po file to `characters_seen` if they are not yet there
    pub fn collect_characters_seen(&self, characters_seen: &mut impl Extend<char>) {
        characters_seen.extend(
            self.catalogs
                .iter()
                .flat_map(|catalog| {
                    catalog.entries.iter().flat_map(|entry| {
                        entry
                            .msgstr
                            .iter()
                            .map(|s| s.as_str())
                            .chain(entry.msgstr_plural.iter().map(|s| s.as_str()))
                    })
                })
                .flat_map(|str| str.chars()),
        );
    }
}

#[cfg(feature = "bundle-translations")]
fn find_translated(
    catalog: &rspolib::POFile,
    msgid: &str,
    msgctxt: &str,
) -> Option<rspolib::POEntry> {
    catalog.find_by_msgid_msgctxt(msgid, msgctxt).filter(|entry| entry.translated())
}

#[cfg(feature = "bundle-translations")]
fn get_string(plural: Expression) -> Option<SmolStr> {
    match plural {
        Expression::StringLiteral(s) => Some(s),
        _ => None,
    }
}

#[cfg(feature = "bundle-translations")]
mod plural_rule_parser {
    use super::Expression;
    pub struct ParseError<'a>(&'static str, &'a [u8]);
    impl std::fmt::Debug for ParseError<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "ParseError({}, rest={:?})", self.0, std::str::from_utf8(self.1).unwrap())
        }
    }
    pub fn parse_rule_expression(string: &str) -> Result<Expression, ParseError<'_>> {
        let ascii = string.as_bytes();
        let s = parse_expression(ascii)?;
        if !s.rest.is_empty() {
            return Err(ParseError("extra character in string", s.rest));
        }
        match s.ty {
            Ty::Number => Ok(s.expr),
            Ty::Boolean => Ok(Expression::Condition {
                condition: s.expr.into(),
                true_expr: Expression::NumberLiteral(1.).into(),
                false_expr: Expression::NumberLiteral(0.).into(),
            }),
        }
    }

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum Ty {
        Number,
        Boolean,
    }

    struct ParsingState<'a> {
        expr: Expression,
        rest: &'a [u8],
        ty: Ty,
    }

    impl ParsingState<'_> {
        fn skip_whitespace(self) -> Self {
            let rest = self.rest.trim_ascii_start();
            Self { rest, ..self }
        }
    }

    /// `<condition> ('?' <expr> : <expr> )?`
    fn parse_expression(string: &[u8]) -> Result<ParsingState<'_>, ParseError<'_>> {
        let string = string.trim_ascii_start();
        let state = parse_condition(string)?.skip_whitespace();
        if state.ty != Ty::Boolean {
            return Ok(state);
        }
        if let Some(rest) = state.rest.strip_prefix(b"?") {
            let s1 = parse_expression(rest)?.skip_whitespace();
            let rest = s1.rest.strip_prefix(b":").ok_or(ParseError("expected ':'", s1.rest))?;
            let s2 = parse_expression(rest)?;
            if s1.ty != s2.ty {
                return Err(ParseError("incompatible types in ternary operator", s2.rest));
            }
            Ok(ParsingState {
                expr: Expression::Condition {
                    condition: state.expr.into(),
                    true_expr: s1.expr.into(),
                    false_expr: s2.expr.into(),
                },
                rest: s2.rest.trim_ascii_start(),
                ty: s2.ty,
            })
        } else {
            Ok(state)
        }
    }

    /// `<and_expr> ("||" <condition>)?`
    fn parse_condition(string: &[u8]) -> Result<ParsingState<'_>, ParseError<'_>> {
        let string = string.trim_ascii_start();
        let state = parse_and_expr(string)?.skip_whitespace();
        if state.rest.is_empty() {
            return Ok(state);
        }
        if let Some(rest) = state.rest.strip_prefix(b"||") {
            let state2 = parse_condition(rest)?;
            if state.ty != Ty::Boolean || state2.ty != Ty::Boolean {
                return Err(ParseError("incompatible types in || operator", state2.rest));
            }
            Ok(ParsingState {
                expr: Expression::BinaryExpression {
                    lhs: state.expr.into(),
                    rhs: state2.expr.into(),
                    op: '|',
                },
                ty: Ty::Boolean,
                rest: state2.rest.trim_ascii_start(),
            })
        } else {
            Ok(state)
        }
    }

    /// `<cmp_expr> ("&&" <and_expr>)?`
    fn parse_and_expr(string: &[u8]) -> Result<ParsingState<'_>, ParseError<'_>> {
        let string = string.trim_ascii_start();
        let state = parse_cmp_expr(string)?.skip_whitespace();
        if state.rest.is_empty() {
            return Ok(state);
        }
        if let Some(rest) = state.rest.strip_prefix(b"&&") {
            let state2 = parse_and_expr(rest)?;
            if state.ty != Ty::Boolean || state2.ty != Ty::Boolean {
                return Err(ParseError("incompatible types in || operator", state2.rest));
            }
            Ok(ParsingState {
                expr: Expression::BinaryExpression {
                    lhs: state.expr.into(),
                    rhs: state2.expr.into(),
                    op: '&',
                },
                ty: Ty::Boolean,
                rest: state2.rest.trim_ascii_start(),
            })
        } else {
            Ok(state)
        }
    }

    /// `<value> ('=='|'!='|'<'|'>'|'<='|'>=' <cmp_expr>)?`
    fn parse_cmp_expr(string: &[u8]) -> Result<ParsingState<'_>, ParseError<'_>> {
        let string = string.trim_ascii_start();
        let mut state = parse_value(string)?;
        state.rest = state.rest.trim_ascii_start();
        if state.rest.is_empty() {
            return Ok(state);
        }
        for (token, op) in [
            (b"==" as &[u8], '='),
            (b"!=", '!'),
            (b"<=", '≤'),
            (b">=", '≥'),
            (b"<", '<'),
            (b">", '>'),
        ] {
            if let Some(rest) = state.rest.strip_prefix(token) {
                let state2 = parse_cmp_expr(rest)?;
                if state.ty != Ty::Number || state2.ty != Ty::Number {
                    return Err(ParseError("incompatible types in comparison", state2.rest));
                }
                return Ok(ParsingState {
                    expr: Expression::BinaryExpression {
                        lhs: state.expr.into(),
                        rhs: state2.expr.into(),
                        op,
                    },
                    ty: Ty::Boolean,
                    rest: state2.rest.trim_ascii_start(),
                });
            }
        }
        Ok(state)
    }

    /// `<term> ('%' <term>)?`
    fn parse_value(string: &[u8]) -> Result<ParsingState<'_>, ParseError<'_>> {
        let string = string.trim_ascii_start();
        let mut state = parse_term(string)?;
        state.rest = state.rest.trim_ascii_start();
        if state.rest.is_empty() {
            return Ok(state);
        }
        if let Some(rest) = state.rest.strip_prefix(b"%") {
            let state2 = parse_term(rest)?;
            if state.ty != Ty::Number || state2.ty != Ty::Number {
                return Err(ParseError("incompatible types in % operator", state2.rest));
            }
            Ok(ParsingState {
                expr: Expression::BuiltinFunctionCall {
                    source_location: None,
                    function: crate::builtin_functions::BuiltinFunction::Mod,
                    arguments: vec![state.expr, state2.expr],
                },
                ty: Ty::Number,
                rest: state2.rest.trim_ascii_start(),
            })
        } else {
            Ok(state)
        }
    }

    fn parse_term(string: &[u8]) -> Result<ParsingState<'_>, ParseError<'_>> {
        let string = string.trim_ascii_start();
        let state = match string.first().ok_or(ParseError("unexpected end of string", string))? {
            b'n' => ParsingState {
                expr: Expression::FunctionParameterReference { index: 0 },
                rest: &string[1..],
                ty: Ty::Number,
            },
            b'(' => {
                let mut s = parse_expression(&string[1..])?;
                s.rest = s.rest.strip_prefix(b")").ok_or(ParseError("expected ')'", s.rest))?;
                s
            }
            x if x.is_ascii_digit() => {
                let (n, rest) = parse_number(string)?;
                ParsingState { expr: Expression::NumberLiteral(n as _), rest, ty: Ty::Number }
            }
            _ => return Err(ParseError("unexpected token", string)),
        };
        Ok(state)
    }
    fn parse_number(string: &[u8]) -> Result<(i32, &[u8]), ParseError<'_>> {
        let end = string.iter().position(|&c| !c.is_ascii_digit()).unwrap_or(string.len());
        let n = std::str::from_utf8(&string[..end])
            .expect("string is valid utf-8")
            .parse()
            .map_err(|_| ParseError("can't parse number", string))?;
        Ok((n, &string[end..]))
    }
    #[test]
    fn test_parse_rule_expression() {
        #[track_caller]
        fn p(string: &str) -> String {
            let ctx = crate::llr::EvaluationContext {
                compilation_unit: &crate::llr::CompilationUnit {
                    public_components: Default::default(),
                    sub_components: Default::default(),
                    used_sub_components: Default::default(),
                    globals: Default::default(),
                    has_debug_info: false,
                    translations: None,
                    popup_menu: None,
                    type_exports: Default::default(),
                    embedded_file_resources: Default::default(),
                },
                current_scope: crate::llr::EvaluationScope::Global(0.into()),
                generator_state: (),
                argument_types: &[crate::langtype::Type::Int32],
            };
            crate::llr::pretty_print::DisplayExpression(
                &parse_rule_expression(string).expect("parse error"),
                &ctx,
            )
            .to_string()
        }

        // en
        assert_eq!(p("n != 1"), "((arg_0 ! 1.0) ? 1.0 : 0.0)");
        // fr
        assert_eq!(p("n > 1"), "((arg_0 > 1.0) ? 1.0 : 0.0)");
        // ar
        assert_eq!(
            p("(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5)"),
            "((arg_0 = 0.0) ? 0.0 : ((arg_0 = 1.0) ? 1.0 : ((arg_0 = 2.0) ? 2.0 : (((Mod(arg_0, 100.0) ≥ 3.0) & (Mod(arg_0, 100.0) ≤ 10.0)) ? 3.0 : ((Mod(arg_0, 100.0) ≥ 11.0) ? 4.0 : 5.0)))))"
        );
        // ga
        assert_eq!(
            p("n==1 ? 0 : n==2 ? 1 : (n>2 && n<7) ? 2 :(n>6 && n<11) ? 3 : 4"),
            "((arg_0 = 1.0) ? 0.0 : ((arg_0 = 2.0) ? 1.0 : (((arg_0 > 2.0) & (arg_0 < 7.0)) ? 2.0 : (((arg_0 > 6.0) & (arg_0 < 11.0)) ? 3.0 : 4.0))))"
        );
        // ja
        assert_eq!(p("0"), "0.0");
        // pl
        assert_eq!(
            p("(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2)"),
            "((arg_0 = 1.0) ? 0.0 : (((Mod(arg_0, 10.0) ≥ 2.0) & ((Mod(arg_0, 10.0) ≤ 4.0) & ((Mod(arg_0, 100.0) < 10.0) | (Mod(arg_0, 100.0) ≥ 20.0)))) ? 1.0 : 2.0))",
        );

        // ru
        assert_eq!(
            p("(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2)"),
            "(((Mod(arg_0, 10.0) = 1.0) & (Mod(arg_0, 100.0) ! 11.0)) ? 0.0 : (((Mod(arg_0, 10.0) ≥ 2.0) & ((Mod(arg_0, 10.0) ≤ 4.0) & ((Mod(arg_0, 100.0) < 10.0) | (Mod(arg_0, 100.0) ≥ 20.0)))) ? 1.0 : 2.0))",
        );
    }
}

#[cfg(feature = "bundle-translations")]
#[test]
fn missing_translations_are_reported() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/translations");
    let mut config = crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    config.bundled_translations_path = Some(directory.clone());
    config.translation_domain = Some("bundle".into());
    config.missing_translations_are_errors = true;
    let mut diag = crate::diagnostics::BuildDiagnostics::default();
    let mut source = std::fs::read_to_string(directory.join("bundle.slint")).unwrap();
    // The context menu of the LineEdit has untranslated strings, but in a builtin file.
    source.push_str("import { LineEdit } from \"std-widgets.slint\";\n");
    source.push_str("export component UsesLineEdit { LineEdit {} }\n");
    let path = SourcePath::File(directory.join("bundle.slint"));
    let node = crate::parser::parse(source, Some(path), config.edition, &mut diag);
    let (_, diag, _) = crate::poll_ready(crate::compile_syntax_node(node, diag, config));
    let missing = diag
        .iter()
        .map(|d| d.message())
        .filter(|message| message.starts_with("No translation"))
        .collect::<Vec<_>>();
    assert_eq!(
        missing,
        [
            "No translation of 'Untranslated string' in context 'TestCase' for 'fr', 'up'. Add it to the translation files",
            "No translation of 'Translated to empty' in context 'TestCase' for 'fr', 'up'. Add it to the translation files",
        ]
    );
}
