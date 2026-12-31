// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Code generator for the Slint SC (safety-critical) runtime.

use crate::CompilerConfiguration;
use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::{ByteFormat, SourceLocation, Spanned};
use crate::element_type::PropertyLookupMode;
use crate::embedded_resources::{EmbeddedResources, EmbeddedResourcesIdx, EmbeddedResourcesKind};
use crate::expression_tree::{BindingExpression, Callable, ConditionLocation, Expression};
use crate::expression_types::{ImageReference, Unit};
use crate::generator::accessor_names::{AccessorKind, rust_accessor_ident};
use crate::langtype::{EnumerationValue, StructName, Type};
use crate::namedreference::NamedReference;
use crate::native_class::PropertyVisibility;
use crate::object_tree::{Document, Element, ElementRc, GeometryProps, PropertyDeclaration};
use itertools::Either;
use proc_macro2::{Delimiter, Group, Ident, Spacing, Span, TokenStream, TokenTree};
use quote::{format_ident, quote, quote_spanned};
use smol_str::SmolStr;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use typed_index_collections::TiSlice;

/// State threaded through expression compilation: the component whose code is
/// generated, the document-wide image table, and the coverage points.
struct Ctx<'a> {
    /// The root element of the component.
    root: &'a ElementRc,
    images: &'a ImageTable<'a>,
    coverage: &'a Coverage,
}

/// The coverage points of the generated code: elements, bindings, handlers,
/// callback calls, and the outcomes of decisions.
///
/// The generator stamps the tokens it emits for a point with a span naming
/// the point, and the printer that writes the code out records where they
/// land, in a map next to the code. The map declares every point, so one the
/// generated code never reaches is a point without a range. LLVM's coverage
/// of the generated code, and the map, then give the coverage of the source;
/// the code itself carries nothing.
#[derive(Default)]
struct Coverage {
    points: RefCell<Points>,
}

/// The record of each point, `<kind> <name> <span> <path>` (see `print`),
/// with the span naming it, by the id the span names; and the id of each
/// record, as the same point is made again at every place its code is
/// generated.
#[derive(Default)]
struct Points {
    records: Vec<(String, Span)>,
    ids: HashMap<String, usize>,
}

impl Coverage {
    /// The points of every element and source binding of the exported
    /// components, declared before the code is generated: a binding the code
    /// never evaluates is then a point that is never reached.
    fn new(doc: &Document) -> Self {
        let coverage = Self::default();
        for component in doc.exported_roots() {
            crate::object_tree::recurse_elem(&component.root_element, &(), &mut |elem, _| {
                let elem = elem.borrow();
                coverage.element_point(&elem);
                for (name, binding) in elem.real_bindings() {
                    coverage.binding_point(&elem, name, &binding.borrow());
                }
            });
        }
        coverage
    }

    /// The point of an element, named by the type it is written with.
    fn element_point(&self, elem: &Element) -> Option<Span> {
        self.point("element", &element_type(elem), elem)
    }

    /// The point of the binding of the element's property, a `handler` for a
    /// callback and a `binding` otherwise, named as the source writes the
    /// property. A binding a compiler pass made has no span or a priority of
    /// zero, and a default the compiler supplies the maximum priority: neither
    /// is a point.
    fn binding_point(
        &self,
        elem: &Element,
        name: &SmolStr,
        binding: &BindingExpression,
    ) -> Option<Span> {
        if binding.priority <= 0 || binding.priority == i32::MAX {
            return None;
        }
        let kind = match elem.lookup_property(name, PropertyLookupMode::InternalName).property_type
        {
            Type::Callback(_) => "handler",
            _ => "binding",
        };
        self.point(kind, &source_name(elem, name), binding)
    }

    /// The span naming the point of the given kind and name at `location`, or
    /// `None` when the location is unknown (an element or binding a compiler
    /// pass synthesized). The same point makes the same span again.
    fn point(&self, kind: &str, name: &str, location: &dyn Spanned) -> Option<Span> {
        let source_file = location.source_file()?;
        let span = location.span();
        if !span.is_valid() {
            return None;
        }
        let (start_line, start_column) = char_position(source_file, span.offset);
        let (end_line, end_column) = char_position(source_file, span.offset + span.length);
        let path = match source_file.path().as_native_path() {
            Some(path) => {
                std::path::absolute(path).unwrap_or_else(|_| path.to_owned()).display().to_string()
            }
            None => source_file.path().to_string(),
        };
        let record =
            format!("{kind} {name} {start_line}:{start_column}-{end_line}:{end_column} {path}");
        let mut points = self.points.borrow_mut();
        if let Some(&id) = points.ids.get(&record) {
            return Some(points.records[id].1);
        }
        let id = points.records.len();
        let span = point_span(id);
        points.ids.insert(record.clone(), id);
        points.records.push((record, span));
        Some(span)
    }

    /// Print the code as one line, and the map of its points, which the
    /// `slint-sc-coverage` tool reads: `slint-sc-source-map 1`, then a
    /// `point <id> <kind> <name> <span> <path>` line per point and a
    /// `range <start>-<end> <id>` line per stamped group. A point's kind is
    /// `element`, `binding`, `handler`, `call` or `branch`, its name the
    /// element's type, the property or callback, or a decision's operator
    /// and outcome (`? true`); its span is in the `.slint` source, the
    /// element's the type name it is written with and a decision's its
    /// operator's. A range is in the code, positions as `line:column`, the
    /// column in characters like LLVM's, the end exclusive.
    fn print(&self, tokens: TokenStream) -> (String, String) {
        let mut printer =
            Printer { code: String::new(), column: 1, spaced: false, ranges: Vec::new() };
        printer.tokens(tokens);
        let mut map = String::from("slint-sc-source-map 1\n");
        for (id, (record, _)) in self.points.borrow().records.iter().enumerate() {
            map.push_str(&format!("point {id} {record}\n"));
        }
        for (start, end, id) in printer.ranges {
            map.push_str(&format!("range 1:{start}-1:{end} {id}\n"));
        }
        (printer.code, map)
    }
}

/// The line and column of an offset, both 1-based, the column in characters
/// like the columns of the ranges.
fn char_position(source_file: &crate::diagnostics::SourceFile, offset: usize) -> (usize, usize) {
    let (line, byte_column) = source_file.line_column(offset, ByteFormat::Utf8);
    let column = match source_file.source() {
        Some(source) => source[offset + 1 - byte_column..offset].chars().count() + 1,
        None => byte_column,
    };
    (line, column)
}

/// The type name an element is written with, `Lamp` for `Lamp { ... }` and
/// for `Led as Lamp`.
fn element_type(elem: &Element) -> String {
    let written = elem.debug.first().and_then(|d| d.node.QualifiedName());
    match written {
        Some(name) => name.text().to_string().trim().to_string(),
        None => elem.base_type.to_string(),
    }
}

/// The name of a property as the source writes it: `move_declarations` hoists
/// a declaration onto the root element under a name of its own making.
fn source_name(elem: &Element, name: &SmolStr) -> SmolStr {
    let moved_from = elem.property_declarations.get(name).and_then(|d| d.moved_from.clone());
    moved_from.unwrap_or_else(|| name.clone())
}

/// A span naming point `id`: the span of a token parsed from the text
/// `p<id>`, which `source_text` gives back. Fallback spans can be made in no
/// other way, and the printer is the only reader.
fn point_span(id: usize) -> Span {
    let tokens: TokenStream = format!("p{id}").parse().expect("an identifier");
    tokens.into_iter().next().expect("one token").span()
}

/// The point a span names, if any.
fn point_id(span: Span) -> Option<usize> {
    span.source_text()?.strip_prefix('p')?.parse().ok()
}

/// The tokens as the range of the point, when they are one. See `stamped`.
fn stamped_at(point: Option<Span>, tokens: TokenStream) -> TokenStream {
    match point {
        Some(span) => stamped(span, tokens),
        None => tokens,
    }
}

/// The tokens as a point's range: a group without delimiters, which prints
/// as the tokens alone, stamped with the point's span.
fn stamped(span: Span, tokens: TokenStream) -> TokenStream {
    let mut group = Group::new(Delimiter::None, tokens);
    group.set_span(span);
    TokenTree::Group(group).into()
}

/// Writes a token stream out as one line, a space between tokens except
/// after a punctuation that joins the next one, and records the range of
/// every group whose span names a point.
struct Printer {
    code: String,
    /// 1-based column of the next character, before any space.
    column: usize,
    /// Whether a space goes before the next token.
    spaced: bool,
    /// The start, exclusive end, and point of each range.
    ranges: Vec<(usize, usize, usize)>,
}

impl Printer {
    fn tokens(&mut self, tokens: TokenStream) {
        for tree in tokens {
            match tree {
                TokenTree::Group(group) => {
                    let (delimiter, span) = (group.delimiter(), group.span());
                    let (open, close) = match delimiter {
                        Delimiter::Parenthesis => ("(", ")"),
                        Delimiter::Brace => ("{", "}"),
                        Delimiter::Bracket => ("[", "]"),
                        Delimiter::None => ("", ""),
                    };
                    let stream = group.stream();
                    let start = if open.is_empty() { self.next_start() } else { self.push(open) };
                    self.tokens(stream);
                    if !close.is_empty() {
                        self.push(close);
                    }
                    // A range holds code: an empty group without delimiters
                    // is none.
                    if let Some(id) = point_id(span)
                        && self.column > start
                    {
                        self.ranges.push((start, self.column, id));
                    }
                }
                TokenTree::Punct(punct) => {
                    self.push(&punct.to_string());
                    self.spaced = punct.spacing() != Spacing::Joint;
                }
                other => {
                    self.push(&other.to_string());
                }
            }
        }
    }

    /// The column the next token starts at.
    fn next_start(&self) -> usize {
        self.column + usize::from(self.spaced)
    }

    /// Append a token and return the column it starts at.
    fn push(&mut self, text: &str) -> usize {
        if self.spaced {
            self.code.push(' ');
            self.column += 1;
        }
        let start = self.column;
        self.code.push_str(text);
        self.column += text.chars().count();
        self.spaced = true;
        start
    }
}

/// The document's image resources. An image referenced by a compiled
/// expression is emitted once as a `static`, shared by every reference.
struct ImageTable<'a> {
    resources: &'a TiSlice<EmbeddedResourcesIdx, EmbeddedResources>,
    /// The static's identifier and definition, by resource index, for the
    /// images referenced so far.
    emitted: RefCell<BTreeMap<usize, (Ident, TokenStream)>>,
}

impl ImageTable<'_> {
    /// The expression reading a compile-time decoded image, emitting the
    /// backing `static` on first use. The static holds the whole
    /// `slint_sc::Image` value, so the expression is just its name.
    fn image_expression(&self, resource_id: EmbeddedResourcesIdx) -> TokenStream {
        let mut emitted = self.emitted.borrow_mut();
        let idx = usize::from(resource_id);
        let (ident, _) = emitted.entry(idx).or_insert_with(|| {
            let EmbeddedResourcesKind::StaticPixels(image) = &self.resources[resource_id].kind
            else {
                unreachable!("the embedding pass only produces static pixels for Slint SC")
            };
            let ident = format_ident!("SLINT_SC_IMAGE_{idx}");
            let width = image.width() as usize;
            // The pixels are emitted packed into a single byte-string
            // literal, alpha first like the runtime's ARGB layout: one token
            // however large the image, where an array of per-pixel
            // constructor calls would multiply the source size and its
            // compile time.
            let bytes: Vec<u8> = image
                .pixels()
                .flat_map(|pixel| {
                    let [red, green, blue, alpha] = pixel.0;
                    [alpha, red, green, blue]
                })
                .collect();
            let data = proc_macro2::Literal::byte_string(&bytes);
            let definition = quote! {
                static #ident: slint_sc::Image =
                    slint_sc::Image::StaticArgb { argb: #data, width: #width };
            };
            (ident, definition)
        });
        let ident = ident.clone();
        quote!(#ident)
    }

    /// The definitions of the emitted statics, in resource order.
    fn statics(&self) -> TokenStream {
        self.emitted.borrow().values().map(|(_, definition)| definition.clone()).collect()
    }
}

/// What the generator produces for a document.
pub struct Generated {
    /// The Rust code, one line.
    pub code: String,
    /// The map of the code's coverage points, for the `slint-sc-coverage`
    /// tool, which reads it from next to the code under the extension
    /// `.slintcov`. See `Coverage`.
    pub coverage_map: String,
}

/// Public entry point called from `generator::generate`.
pub fn generate(
    doc: &Document,
    _compiler_config: &CompilerConfiguration,
) -> std::io::Result<Generated> {
    let coverage = Coverage::new(doc);
    let mut output = TokenStream::new();

    // Fail to compile against a slint-sc runtime of a different version.
    let version_check = format_ident!(
        "VersionCheck_{}_{}_{}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
    );
    output.extend(quote! {
        const _THE_SAME_VERSION_MUST_BE_USED_FOR_THE_COMPILER_AND_THE_RUNTIME:
            slint_sc::#version_check = slint_sc::#version_check;
    });

    // The user-declared structs and enums, sorted so a struct's field types are
    // defined before the struct that uses them.
    for ty in doc.used_types.borrow().structs_and_enums.iter() {
        output.extend(generate_type_definition(ty));
    }

    let embedded_resources = doc.embedded_file_resources.borrow();
    let images = ImageTable { resources: &embedded_resources, emitted: Default::default() };

    for (export_name, export) in doc.exports.iter() {
        let Either::Left(component) = export else { continue };
        if component.is_global() {
            continue;
        }
        let root = &component.root_element;
        let ctx = Ctx { root, images: &images, coverage: &coverage };
        let render_tree = emit_render(&ctx);
        let properties = declared_properties(&ctx);
        let name = format_ident!("{}", export_name.name.as_str());
        let callbacks_trait = format_ident!("{}Callbacks", export_name.name.as_str());
        let trait_methods = declared_callbacks(root)
            .into_iter()
            .map(|method| quote!(fn #method(&mut self, component: &mut #name);));
        let mut touch_areas = Vec::new();
        let hit_test_tree = emit_hit_test(&ctx, &mut touch_areas);
        let clicked_arms = touch_areas
            .iter()
            .enumerate()
            .map(|(index, clicked)| quote!(Some(#index) => { #clicked }));
        let fields = properties.iter().filter_map(|p| {
            let (field, ty) = (p.field.as_ref()?, &p.ty);
            // A settable bound property is stored in an `Option`, `None`
            // until set; anything else is stored directly.
            Some(match p.kind {
                PropertyKind::Binding(_) => quote!(#field: Option<#ty>,),
                PropertyKind::Stored(_) => quote!(#field: #ty,),
            })
        });
        let init = properties.iter().filter_map(|p| {
            let field = p.field.as_ref()?;
            Some(match &p.kind {
                PropertyKind::Stored(init) => quote!(#field: #init,),
                PropertyKind::Binding(_) => quote!(#field: None,),
            })
        });
        let struct_decl = quote!(pub struct #name {
            window_size: slint_sc::Size,
            /// The `TouchArea` the last press hit, until the release that pairs with it.
            touch_grab: Option<usize>,
            #(#fields)*
        });
        let new_body = quote!(Self { window_size: size, touch_grab: None, #(#init)* });
        let accessors = properties.iter().map(|p| {
            let ty = &p.ty;
            let getter = p.getter.as_ref().map(|getter| {
                // A non-`Copy` field (a struct) is cloned on read.
                let read =
                    |field| if p.copy { quote!(self.#field) } else { quote!(self.#field.clone()) };
                let body = match &p.kind {
                    PropertyKind::Stored(_) => read(p.field.as_ref().unwrap()),
                    // A settable bound property falls back to the binding until
                    // set; a non-settable one always evaluates it.
                    PropertyKind::Binding(default) if p.setter.is_some() => {
                        let read = read(p.field.as_ref().unwrap());
                        // A block body: LLVM records no coverage for a closure
                        // whose body is a bare literal.
                        quote!(#read.unwrap_or_else(|| { #default }))
                    }
                    PropertyKind::Binding(default) => quote!(#default),
                };
                quote!(pub fn #getter(&self) -> #ty { #body })
            });
            let setter = p.setter.as_ref().map(|setter| {
                let field = p.field.as_ref().expect("a setter belongs to a field");
                let assign = match p.kind {
                    PropertyKind::Binding(_) => quote!(self.#field = Some(value);),
                    PropertyKind::Stored(_) => quote!(self.#field = value;),
                };
                quote!(pub fn #setter(&mut self, value: #ty) { #assign })
            });
            quote!(#getter #setter)
        });
        output.extend(quote! {
            /// The callbacks the component declares, which the application implements.
            pub trait #callbacks_trait {
                #(#trait_methods)*
            }

            #struct_decl
            impl #name {
                pub fn new(size: slint_sc::Size) -> Self {
                    #new_body
                }

                #(#accessors)*

                /// Render the window into a frame buffer of packed RGB triplets,
                /// whose length must be `width * height * 3` for the size the
                /// window was created with.
                pub fn render_rgb8(&self, frame_buffer: &mut [u8]) -> Result<(), slint_sc::RenderError> {
                    let window_size = self.window_size;
                    let expected_len = usize::try_from(window_size.width)
                        .ok()
                        .zip(usize::try_from(window_size.height).ok())
                        .and_then(|(w, h)| w.checked_mul(h))
                        .and_then(|pixels| pixels.checked_mul(3));
                    if expected_len != Some(frame_buffer.len()) {
                        return Err(slint_sc::RenderError::InvalidFrameBufferSize);
                    }
                    #render_tree
                    Ok(())
                }

                /// Deliver a touch event to the component, invoking the callbacks
                /// it triggers on `callbacks`.
                #[allow(unused_variables)]
                pub fn dispatch_touch_event(&mut self, event: slint_sc::TouchEvent, callbacks: &mut impl #callbacks_trait) {
                    match event {
                        slint_sc::TouchEvent::Pressed { position, .. } => {
                            self.touch_grab = self.touch_hit_test(position);
                        }
                        slint_sc::TouchEvent::Released { position, .. } => {
                            // A click is a press and a release on the same
                            // TouchArea; a release elsewhere only ends the press.
                            let grabbed = self.touch_grab.take();
                            if grabbed.is_some() && grabbed == self.touch_hit_test(position) {
                                match grabbed {
                                    #(#clicked_arms)*
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }

                /// The index of the topmost `TouchArea` whose geometry contains
                /// `position`, in the order the elements paint.
                #[allow(unused_variables, unused_mut)]
                fn touch_hit_test(&self, position: slint_sc::Point) -> Option<usize> {
                    let mut hit = None;
                    #hit_test_tree
                    hit
                }
            }
        });
    }

    output.extend(images.statics());
    let (code, coverage_map) = coverage.print(output);
    Ok(Generated { code, coverage_map })
}

struct DeclaredProperty {
    /// The value type `T`: `i32` for a length, `slint_sc::Color` for a color.
    ty: TokenStream,
    /// Whether `T` is `Copy`, so a stored field is read without cloning.
    copy: bool,
    /// The struct field `property_foo`.
    /// A non-settable bound property has none: nothing can set it, so the getter
    /// always evaluates the binding.
    field: Option<Ident>,
    kind: PropertyKind,
    /// `get_foo`, unless the property is private.
    getter: Option<Ident>,
    /// `set_foo`, for an `in` or `in-out` property.
    setter: Option<Ident>,
}

/// How a declared property is stored and read.
///
/// The binding, if any, lives in the getter (which has `self`), never in the
/// field's initial value, so `new()` never needs to evaluate it.
enum PropertyKind {
    /// No binding: a `T` field the getter reads and the setter writes, its
    /// initial value the type default. The token is that default.
    Stored(TokenStream),
    /// A binding. A settable property holds it in an `Option<T>` field, `None`
    /// until set, so the getter falls back to the binding and the property
    /// tracks it until set; a non-settable one evaluates the binding on read.
    /// The token is the compiled binding.
    Binding(TokenStream),
}

/// Whether a property with this visibility is settable (`in`/`in-out`).
fn is_settable(visibility: &PropertyVisibility) -> bool {
    matches!(visibility, PropertyVisibility::Input | PropertyVisibility::InOut)
}

/// The properties the component declares on its root element.
fn declared_properties(ctx: &Ctx) -> Vec<DeclaredProperty> {
    let root_borrowed = ctx.root.borrow();
    root_borrowed
        .property_declarations
        .iter()
        .filter(|(_, decl)| is_own_declaration(decl))
        .filter(|(_, decl)| !matches!(decl.property_type, Type::Callback(..)))
        .filter_map(|(name, decl)| {
            let ty = rust_type(&decl.property_type);
            let settable = is_settable(&decl.visibility);
            let has_getter = matches!(
                decl.visibility,
                PropertyVisibility::Input | PropertyVisibility::Output | PropertyVisibility::InOut
            );
            let kind = match root_borrowed.binding_cell_including_synthetic(name) {
                // A private bound property has no accessor and no field: its
                // readers inline the binding.
                Some(_) if !has_getter => return None,
                Some(b) => {
                    PropertyKind::Binding(compile_binding(&root_borrowed, name, &b.borrow(), ctx))
                }
                None => PropertyKind::Stored(default_value(&decl.property_type)),
            };
            // A non-settable binding is never stored, so it needs no field.
            let has_field = settable || matches!(kind, PropertyKind::Stored(_));
            Some(DeclaredProperty {
                field: has_field.then(|| property_field(name)),
                getter: has_getter.then(|| rust_accessor_ident(name, AccessorKind::Getter)),
                setter: settable.then(|| rust_accessor_ident(name, AccessorKind::Setter)),
                copy: is_copy(&decl.property_type),
                ty,
                kind,
            })
        })
        .collect()
}

/// The trait method name of each callback the component declares on its root
/// element, in the alphabetical order the declarations are kept in.
fn declared_callbacks(root: &ElementRc) -> Vec<Ident> {
    root.borrow()
        .property_declarations
        .iter()
        .filter(|(_, decl)| {
            is_own_declaration(decl) && matches!(decl.property_type, Type::Callback(..))
        })
        .map(|(name, _)| rust_accessor_ident(name, AccessorKind::Handler))
        .collect()
}

/// The struct field a property of this name is stored in.
fn property_field(name: &str) -> Ident {
    format_ident!("property_{}", name.replace('-', "_"))
}

/// Whether the declaration is one the component makes on its root element,
/// which is what the generated struct and trait are made of.
///
/// The root element carries more by the time the code is generated:
/// `move_declarations` hoists the declarations of every other element onto it,
/// under a name of its own making.
fn is_own_declaration(decl: &PropertyDeclaration) -> bool {
    decl.node.is_some() && decl.moved_from.is_none()
}

/// Whether `root`, the root element of the component being generated, declares
/// `name` itself.
fn is_declared_on_root(root: &ElementRc, name: &str) -> bool {
    root.borrow().property_declarations.get(name).is_some_and(is_own_declaration)
}

/// The Rust type holding a value of the given Slint type.
fn rust_type(ty: &Type) -> TokenStream {
    match ty {
        Type::Int32 | Type::LogicalLength => quote!(i32),
        Type::Bool => quote!(bool),
        Type::Color => quote!(slint_sc::Color),
        Type::Image => quote!(slint_sc::Image),
        // A user-declared struct or enum maps to the generated type of the same name.
        Type::Struct(s) => {
            let StructName::User { name, .. } = &s.name else { unreachable!() };
            let name = format_ident!("{}", name.as_str());
            quote!(#name)
        }
        Type::Enumeration(en) => {
            let name = format_ident!("{}", en.name.as_str());
            quote!(#name)
        }
        // brush is not a declarable property type, and every other type was
        // rejected by the compiler
        _ => unreachable!(),
    }
}

/// The Rust value a property of the given type defaults to.
fn default_value(ty: &Type) -> TokenStream {
    match ty {
        Type::Int32 | Type::LogicalLength => quote!(0i32),
        Type::Bool => quote!(false),
        Type::Color => quote!(slint_sc::Color::default()),
        Type::Image => quote!(slint_sc::Image::None),
        Type::Struct(_) | Type::Enumeration(_) => {
            let ty = rust_type(ty);
            quote!(#ty::default())
        }
        _ => unreachable!(),
    }
}

/// Whether a value of the type is `Copy`, so a stored field can be read without
/// cloning. Only structs are not `Copy`.
fn is_copy(ty: &Type) -> bool {
    !matches!(ty, Type::Struct(_))
}

/// Emit the Rust definition of a user-declared struct or enum.
fn generate_type_definition(ty: &Type) -> TokenStream {
    match ty {
        Type::Struct(s) => {
            let StructName::User { name, field_order, .. } = &s.name else { unreachable!() };
            let name = format_ident!("{}", name.as_str());
            let fields = field_order.iter().map(|f| {
                let field = format_ident!("{}", f.replace('-', "_"));
                let ty = rust_type(&s.fields[f]);
                quote!(pub #field: #ty,)
            });
            quote! {
                #[derive(Default, Clone, PartialEq, Debug)]
                pub struct #name { #(#fields)* }
            }
        }
        Type::Enumeration(en) => {
            let name = format_ident!("{}", en.name.as_str());
            let variants = (0..en.values.len()).map(|value| {
                let variant = format_ident!(
                    "{}",
                    EnumerationValue { value, enumeration: en.clone() }.to_pascal_case()
                );
                if value == en.default_value {
                    quote!(#[default] #variant,)
                } else {
                    quote!(#variant,)
                }
            });
            quote! {
                #[derive(Default, Clone, Copy, PartialEq, Debug)]
                pub enum #name { #(#variants)* }
            }
        }
        // `structs_and_enums` holds only user structs and enums.
        _ => unreachable!(),
    }
}

/// Compile an expression of the Slint SC subset into Rust code. Lengths
/// become `i32` expressions and colors `slint_sc::Color` values. Besides the
/// literals of the subset, this handles the expressions that compiler passes
/// generate, like the centering arithmetic of default_geometry.
fn compile_expression(expr: &Expression, ctx: &Ctx) -> TokenStream {
    match expr {
        Expression::NumberLiteral(value, Unit::Px | Unit::None) => {
            let value = *value as i32;
            quote!(#value)
        }
        Expression::BoolLiteral(value) => quote!(#value),
        Expression::Cast { from, to: Type::Color | Type::Brush } => match from.as_ref() {
            Expression::NumberLiteral(value, _) => {
                let argb = *value as u32;
                quote!(slint_sc::Color::from_argb_encoded(#argb))
            }
            from => compile_expression(from, ctx),
        },
        // `int`, `float`, and `length` are all `i32` at runtime, so a cast
        // between them lowers to the operand itself.
        Expression::Cast { from, to: Type::Int32 | Type::Float32 | Type::LogicalLength } => {
            compile_expression(from, ctx)
        }
        Expression::PropertyReference(nr) => {
            // An unbound property has its type's default value.
            compile_property_reference(nr, ctx).unwrap_or_else(|| default_value(&nr.ty()))
        }
        Expression::ImageReference { resource_ref, .. } => match resource_ref.as_ref() {
            ImageReference::None => quote!(slint_sc::Image::None),
            ImageReference::EmbeddedTexture { resource_id } => {
                ctx.images.image_expression(*resource_id)
            }
            // Path, Url, and data-URI references were embedded into static
            // pixels, or rejected, by the compiler
            _ => unreachable!(),
        },
        Expression::EnumerationValue(ev) => {
            let enum_name = format_ident!("{}", ev.enumeration.name.as_str());
            let variant = format_ident!("{}", ev.to_pascal_case());
            quote!(#enum_name::#variant)
        }
        // A struct literal builds a value of a user struct; conversion has
        // already filled every field, so each field is emitted in order.
        Expression::Struct { ty, values } => {
            let StructName::User { name, field_order, .. } = &ty.name else { unreachable!() };
            let name = format_ident!("{}", name.as_str());
            let fields = field_order.iter().map(|f| {
                let field = format_ident!("{}", f.replace('-', "_"));
                let value = match values.get(f) {
                    Some(v) => compile_expression(v, ctx),
                    None => default_value(&ty.fields[f]),
                };
                quote!(#field: #value,)
            });
            quote!(#name { #(#fields)* })
        }
        // Field access reads a field out of a struct value.
        Expression::StructFieldAccess { base, name } => match base.as_ref() {
            // The dimensions of an image value, `some-image.width`: a field of
            // the ImageSize builtin call the lookup wraps around the image.
            // The dimensions are `usize` at runtime and `i32` in the language;
            // a dimension beyond `i32` saturates.
            Expression::FunctionCall {
                function: Callable::Builtin(BuiltinFunction::ImageSize),
                arguments,
                ..
            } => {
                let image = compile_expression(&arguments[0], ctx);
                let accessor = format_ident!("{}", name.as_str());
                quote!(i32::try_from((#image).#accessor()).unwrap_or(i32::MAX))
            }
            base => {
                let base = compile_expression(base, ctx);
                let field = format_ident!("{}", name.replace('-', "_"));
                quote!((#base).#field)
            }
        },
        Expression::BinaryExpression { lhs, rhs, op, source_location } => {
            let lhs = compile_expression(lhs, ctx);
            let rhs = compile_expression(rhs, ctx);
            // Arithmetic saturates at the `i32` bounds. `/` only comes from
            // compiler-synthesized geometry, whose divisor is a non-zero constant
            // (`saturating_div` still panics on a zero divisor).
            match op {
                '+' => quote!((#lhs).saturating_add(#rhs)),
                '-' => quote!((#lhs).saturating_sub(#rhs)),
                '*' => quote!((#lhs).saturating_mul(#rhs)),
                '/' => quote!((#lhs).saturating_div(#rhs)),
                // `&&` is `'&'` and `||` is `'|'`: decisions, whose right
                // operand runs or not depending on the left one, spelled out
                // as an `if` so that each outcome is a block of its own.
                '&' => {
                    compile_decision(lhs, rhs, quote!(false), outcomes(source_location, "&&", ctx))
                }
                '|' => {
                    compile_decision(lhs, quote!(true), rhs, outcomes(source_location, "||", ctx))
                }
                // Comparison produces a `bool`. `==` is `'='` and `!=` is `'!'`;
                // `<=` is `'≤'` and `>=` is `'≥'`.
                '=' => quote!((#lhs) == (#rhs)),
                '!' => quote!((#lhs) != (#rhs)),
                '<' => quote!((#lhs) < (#rhs)),
                '>' => quote!((#lhs) > (#rhs)),
                '≤' => quote!((#lhs) <= (#rhs)),
                '≥' => quote!((#lhs) >= (#rhs)),
                _ => unreachable!(),
            }
        }
        Expression::UnaryOp { sub, op } => {
            let sub = compile_expression(sub, ctx);
            match op {
                // Negation saturates so that negating `i32::MIN` is defined.
                '-' => quote!((#sub).saturating_neg()),
                '+' => sub,
                '!' => quote!(!(#sub)),
                _ => unreachable!(),
            }
        }
        Expression::Condition { condition, true_expr, false_expr, source_location } => {
            let condition = compile_expression(condition, ctx);
            let true_expr = compile_expression(true_expr, ctx);
            let false_expr = compile_expression(false_expr, ctx);
            let (evaluated, arms) = conditional(source_location, ctx);
            compile_decision(stamped_at(evaluated, condition), true_expr, false_expr, arms)
        }
        // A property read that appears more than once is hoisted into a local
        // variable, so a code block evaluates it once and reads it back.
        Expression::CodeBlock(statements) => {
            let statements = statements.iter().map(|s| compile_expression(s, ctx));
            quote!({ #(#statements)* })
        }
        Expression::StoreLocalVariable { name, value } => {
            let name = format_ident!("{}", name.replace('-', "_"));
            let value = compile_expression(value, ctx);
            quote!(let #name = #value;)
        }
        Expression::ReadLocalVariable { name, .. } => {
            let name = format_ident!("{}", name.replace('-', "_"));
            quote!(#name)
        }
        // The only call of the subset is a callback invocation from a handler.
        Expression::FunctionCall { function: Callable::Callback(nr), source_location, .. } => {
            let call = compile_callback_call(nr, ctx);
            let name = source_name(&nr.element().borrow(), nr.name());
            stamped_at(ctx.coverage.point("call", &name, source_location), call)
        }
        // Everything else was rejected by the compiler
        _ => unreachable!(),
    }
}

/// Compile the binding of the element's property as its coverage point's
/// block, when the binding was written in the source.
fn compile_binding(
    elem: &Element,
    name: &SmolStr,
    binding: &BindingExpression,
    ctx: &Ctx,
) -> TokenStream {
    let expression = compile_expression(&binding.expression, ctx);
    stamped_at(ctx.coverage.binding_point(elem, name, binding), expression)
}

/// The coverage points of a conditional: the point of its condition, and the
/// spans naming the points of its two arms. See `ConditionLocation` for what
/// the source writes at each location.
fn conditional(location: &Option<ConditionLocation>, ctx: &Ctx) -> (Option<Span>, (Span, Span)) {
    let nowhere = (Span::call_site(), Span::call_site());
    let named = |kind, name: &str, at: &SourceLocation| {
        ctx.coverage.point(kind, name, at).unwrap_or_else(Span::call_site)
    };
    match location {
        None => (None, nowhere),
        Some(ConditionLocation::Question(operator)) => (None, outcomes(operator, "?", ctx)),
        Some(ConditionLocation::StateChange(property)) => {
            let Some(property_name) = point_name(property) else { return (None, nowhere) };
            (None, (named("binding", &property_name, property), Span::call_site()))
        }
        Some(ConditionLocation::StateSelection { name, when }) => {
            let Some(state) = point_name(name) else { return (None, nowhere) };
            let evaluated = ctx.coverage.point("condition", &state, when);
            (evaluated, (named("state", &state, name), Span::call_site()))
        }
    }
}

/// The spans naming the two outcomes of a decision, by its operator's
/// location; spans naming nothing for a decision a compiler pass synthesized.
fn outcomes(operator: &dyn Spanned, op: &str, ctx: &Ctx) -> (Span, Span) {
    let point = |arm| {
        ctx.coverage
            .point("branch", &format!("{op} {arm}"), operator)
            .unwrap_or_else(Span::call_site)
    };
    (point("true"), point("false"))
}

/// The text a location spans, without the whitespace within it, so that a
/// property written as `dot . height` is one word, as a point's name has to be.
fn point_name(location: &SourceLocation) -> Option<String> {
    let span = location.span();
    let source = location.source_file()?.source()?;
    let text = source.get(span.offset..span.offset + span.length)?;
    Some(text.split_whitespace().collect())
}

/// Compile a decision as an `if`, its arms the blocks of the two outcomes.
fn compile_decision(
    condition: TokenStream,
    when_true: TokenStream,
    when_false: TokenStream,
    (when_true_span, when_false_span): (Span, Span),
) -> TokenStream {
    let t = quote_spanned!(when_true_span => { #when_true });
    let f = quote_spanned!(when_false_span => { #when_false });
    quote!(if #condition #t else #f)
}

/// Compile the invocation of a callback: a call of the trait method when the
/// exported component declares it, and the handler's own code when something
/// else does. A callback with neither does nothing.
///
/// The handler is inlined at each invocation rather than called through a
/// function, which stays finite because `binding_analysis` rejects a cycle of
/// handlers as a binding loop.
fn compile_callback_call(nr: &NamedReference, ctx: &Ctx) -> TokenStream {
    let element = nr.element();
    if Rc::ptr_eq(&element, ctx.root) && is_declared_on_root(ctx.root, nr.name()) {
        let method = rust_accessor_ident(nr.name(), AccessorKind::Handler);
        return quote!(callbacks.#method(self););
    }
    match element.borrow().binding_cell_including_synthetic(nr.name()) {
        Some(handler) => {
            let handler = compile_binding(&element.borrow(), nr.name(), &handler.borrow(), ctx);
            quote!(#handler;)
        }
        // An empty block, so that the call is code of its own that LLVM
        // counts, rather than nothing.
        None => quote!({}),
    }
}

/// The compiled value of one of the element's geometry properties.
fn geometry_prop(
    elem: &ElementRc,
    ctx: &Ctx,
    prop: fn(&GeometryProps) -> &NamedReference,
) -> Option<TokenStream> {
    let props = elem.borrow().geometry_props.clone();
    compile_property_reference(prop(props.as_ref()?), ctx)
}

/// The compiled offset of an element from its parent.
fn element_position(elem: &ElementRc, ctx: &Ctx) -> (TokenStream, TokenStream) {
    let resolve = |prop| geometry_prop(elem, ctx, prop).unwrap_or_else(|| quote!(0i32));
    (resolve(|g: &GeometryProps| &g.x), resolve(|g: &GeometryProps| &g.y))
}

/// The compiled size of an element. The default_geometry pass leaves a size
/// binding on every element, and the root's size resolves to the window size.
fn element_size(elem: &ElementRc, ctx: &Ctx) -> (TokenStream, TokenStream) {
    let resolve = |prop| geometry_prop(elem, ctx, prop).expect("element without a size");
    (resolve(|g: &GeometryProps| &g.width), resolve(|g: &GeometryProps| &g.height))
}

/// The variables holding an element's window position, one pair per depth;
/// see `sls.gen.no-shadow`.
struct Offset {
    x: Ident,
    y: Ident,
}

impl Offset {
    fn at_depth(depth: usize) -> Self {
        Self { x: format_ident!("offset_x_{depth}"), y: format_ident!("offset_y_{depth}") }
    }
}

/// Walk `elem` and its descendants, emitting for each a block that declares
/// the element's [`Offset`], whatever `body` makes of the element, and then
/// the children's blocks — so that later and deeper elements come after
/// earlier and shallower ones. A subtree `body` makes nothing of emits
/// nothing, and compiles nothing either, so that its bindings make no coverage
/// points.
///
/// Rendering and hit testing are the same walk, which is what makes a
/// `TouchArea` sit exactly where it paints.
fn emit_tree(
    elem: &ElementRc,
    ctx: &Ctx,
    depth: usize,
    body: &mut dyn FnMut(&ElementRc, &Offset) -> Option<TokenStream>,
) -> TokenStream {
    let offset = Offset::at_depth(depth);
    let statements = body(elem, &offset);
    let children: Vec<TokenStream> =
        elem.borrow().children.iter().map(|child| emit_tree(child, ctx, depth + 1, body)).collect();
    if statements.is_none() && children.iter().all(|c| c.is_empty()) {
        return TokenStream::new();
    }
    let (x, y) = element_position(elem, ctx);
    let (x, y) = match depth.checked_sub(1).map(Offset::at_depth) {
        Some(Offset { x: parent_x, y: parent_y }) => {
            (quote!(#parent_x.saturating_add(#x)), quote!(#parent_y.saturating_add(#y)))
        }
        None => (x, y),
    };
    let Offset { x: offset_x, y: offset_y } = &offset;
    // An element that paints nothing and has no children holds only its
    // coverage point, which leaves the offsets unused. LLVM gives a method
    // argument no code region, but the tuple one region holding the coverage
    // points of `x` and `y`.
    quote! {
        {
            #[allow(unused_variables)]
            let (#offset_x, #offset_y) = (#x, #y);
            #statements
            #(#children)*
        }
    }
}

fn is_image_item(elem: &ElementRc) -> bool {
    elem.borrow().builtin_type().is_some_and(|b| b.name == "Image")
}

/// The render code: every element paints its background, if it has one, where
/// it sits, and before its children, so that later and deeper elements paint
/// on top. An image item paints its source image after the background, one
/// image pixel per frame-buffer pixel: the element is always the size of the
/// image, so there is nothing to scale or clip to.
fn emit_render(ctx: &Ctx) -> TokenStream {
    emit_tree(ctx.root, ctx, 0, &mut |elem, Offset { x: offset_x, y: offset_y }| {
        let reached = ctx.coverage.element_point(&elem.borrow());
        let background = SmolStr::new_static("background");
        let mut color = elem
            .borrow()
            .binding_cell_including_synthetic(&background)
            .map(|b| compile_binding(&elem.borrow(), &background, &b.borrow(), ctx));
        if Rc::ptr_eq(elem, ctx.root) {
            // The window background defaults to black, so that the whole frame
            // buffer is always painted
            color = Some(
                color.unwrap_or_else(|| quote!(slint_sc::Color::from_argb_encoded(0xff000000u32))),
            );
        }
        let fill = color.map(|color| {
            let (w, h) = element_size(elem, ctx);
            quote!(
                slint_sc::private_unstable_api::renderer::fill_rect(frame_buffer, window_size,
                    [#offset_x, #offset_y], [#w, #h], #color);
            )
        });
        let source = is_image_item(elem)
            .then(|| {
                let source = SmolStr::new_static("source");
                elem.borrow()
                    .binding_cell_including_synthetic(&source)
                    .map(|b| compile_binding(&elem.borrow(), &source, &b.borrow(), ctx))
            })
            .flatten();
        let draw_image = source.map(|source| {
            quote!(
                slint_sc::private_unstable_api::renderer::draw_image(frame_buffer, window_size,
                    [#offset_x, #offset_y], #source);
            )
        });
        let body = match reached {
            Some(span) => quote_spanned!(span => { #fill #draw_image }),
            None => quote!(#fill #draw_image),
        };
        (!body.is_empty()).then_some(body)
    })
}

/// The hit-test code, collecting the compiled `clicked` handler of each
/// `TouchArea` into `areas` in the order the tests run. A later test overwrites
/// what an earlier one stored in `hit`, so the area that paints on top is the
/// one that ends up hit.
fn emit_hit_test(ctx: &Ctx, areas: &mut Vec<TokenStream>) -> TokenStream {
    emit_tree(ctx.root, ctx, 0, &mut |elem, Offset { x: offset_x, y: offset_y }| {
        is_touch_area(elem).then(|| {
            let index = areas.len();
            areas.push(
                elem.borrow()
                    .binding_cell_including_synthetic("clicked")
                    .map(|handler| {
                        let clicked = SmolStr::new_static("clicked");
                        compile_binding(&elem.borrow(), &clicked, &handler.borrow(), ctx)
                    })
                    .unwrap_or_default(),
            );
            let (w, h) = element_size(elem, ctx);
            quote!(
                if (#offset_x..#offset_x.saturating_add(#w)).contains(&position.x)
                    && (#offset_y..#offset_y.saturating_add(#h)).contains(&position.y)
                {
                    hit = Some(#index);
                }
            )
        })
    })
}

fn is_touch_area(elem: &ElementRc) -> bool {
    elem.borrow().builtin_type().is_some_and(|b| b.name == "TouchArea")
}

/// Compile a reference to a property.
fn compile_property_reference(nr: &NamedReference, ctx: &Ctx) -> Option<TokenStream> {
    let element = nr.element();
    let is_root = Rc::ptr_eq(&element, ctx.root);
    if is_root && is_declared_on_root(ctx.root, nr.name()) {
        let root_borrowed = ctx.root.borrow();
        if let Some(decl) = root_borrowed.property_declarations.get(nr.name()) {
            let binding = root_borrowed.binding_cell_including_synthetic(nr.name());
            return Some(match binding {
                None => {
                    let field = property_field(nr.name());
                    if is_copy(&decl.property_type) {
                        quote!(self.#field)
                    } else {
                        quote!(self.#field.clone())
                    }
                }
                Some(_) if is_settable(&decl.visibility) => {
                    let getter = rust_accessor_ident(nr.name(), AccessorKind::Getter);
                    quote!(self.#getter())
                }
                Some(b) => compile_binding(&root_borrowed, nr.name(), &b.borrow(), ctx),
            });
        }
    }
    match element.borrow().binding_cell_including_synthetic(nr.name()) {
        Some(b) => Some(compile_binding(&element.borrow(), nr.name(), &b.borrow(), ctx)),
        None if is_root => match nr.name().as_str() {
            "width" => Some(quote!(i32::try_from(self.window_size.width).unwrap_or(i32::MAX))),
            "height" => Some(quote!(i32::try_from(self.window_size.height).unwrap_or(i32::MAX))),
            _ => None,
        },
        None => None,
    }
}
