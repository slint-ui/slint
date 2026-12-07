// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Validates the WGSL fragment shader of each `ShaderEffect` and feeds its uniforms from the
//! element's properties.
//!
//! The `fragment-shader` binding becomes the shader's source as a string literal.
//! `uniform-data` gets a binding that packs the properties into the layout of the shader's
//! uniform struct, as WGSL lays it out in the `uniform` address space.
//! `texture-bindings` and `sampler-bindings` get the binding numbers of the textures and samplers.
//!
//! A binding such as `photo: @element-image(my-image);` of an `image` property names the element
//! that the texture `photo` samples.
//! This pass replaces the binding with a call to `ShaderEffectSetSource` in the element's `init`.
//!
//! A texture named after another `image` property holds that image: `image-data` gets a binding
//! that lists the images, and `image-bindings` their binding numbers.
//!
//! [`remove_shader_values`] then removes the bindings of `shader` properties, whose values are only
//! known to this pass.

use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::{BuildDiagnostics, SourceLocation, Spanned};
use crate::element_type::{ElementType, PropertyLookupMode};
use crate::expression_tree::{Expression, NamedReference};
use crate::expression_types::{MinMaxOp, Unit};
use crate::langtype::Type;
use crate::object_tree::{Component, Element, ElementRc};
use crate::typeloader::TypeLoader;
use smol_str::{SmolStr, ToSmolStr, format_smolstr};
use std::rc::Rc;

mod effect_function;

const EXTEND_SIDES: [&str; 4] = ["extend-left", "extend-top", "extend-right", "extend-bottom"];

pub fn lower_shader_effects(
    component: &Rc<Component>,
    type_loader: &TypeLoader,
    diag: &mut BuildDiagnostics,
) {
    crate::object_tree::recurse_elem_including_sub_components_no_borrow(
        component,
        &(),
        &mut |elem, _| {
            check_inherited_shader_bindings(elem, diag);
            if elem.borrow().builtin_type().is_some_and(|b| b.name == "ShaderEffect") {
                lower_shader_effect(elem, type_loader, diag);
            }
        },
    );
}

/// Removes the bindings of `shader` properties, and reports the `@shader-url` and `@element-image`
/// expressions that [`lower_shader_effects`] didn't consume.
///
/// Call after [`lower_shader_effects`] ran for every component, since a shader can come from a
/// property of another component, such as a global.
pub fn remove_shader_values(component: &Rc<Component>, diag: &mut BuildDiagnostics) {
    crate::object_tree::recurse_elem_including_sub_components_no_borrow(
        component,
        &(),
        &mut |elem, _| {
            let is_effect = elem.borrow().builtin_type().is_some_and(|b| b.name == "ShaderEffect");
            let shader_properties = elem
                .borrow()
                .real_bindings()
                .map(|(name, _)| name)
                .filter(|name| !(is_effect && name.as_str() == "fragment-shader"))
                .filter(|name| {
                    elem.borrow()
                        .lookup_property(name, PropertyLookupMode::ComponentLocal)
                        .property_type
                        == Type::Shader
                })
                .cloned()
                .collect::<Vec<_>>();
            for name in shader_properties {
                elem.borrow_mut().take_binding(&name);
            }
        },
    );
    crate::object_tree::visit_all_expressions(component, |expr, ty| {
        // A value of the wrong type already got an error.
        if expr.ty() != ty() {
            return;
        }
        expr.visit_recursive(&mut |expr| match expr {
            Expression::ShaderReference { source_location, .. } => diag.push_error(
                "A 'shader' can only be the value of 'fragment-shader' or of a 'shader' property".into(),
                source_location,
            ),
            Expression::ElementImage { source_location, .. } => diag.push_error(
                "'@element-image' can only be the value of an 'image' property of a 'ShaderEffect' for now".into(),
                source_location,
            ),
            _ => {}
        });
    });
}

/// Reports bindings of `shader` properties that `elem` inherits instead of declaring.
/// The shader of a component is lowered once, before its uses are inlined, so it can't depend on
/// a binding that only an instance sets.
fn check_inherited_shader_bindings(elem: &ElementRc, diag: &mut BuildDiagnostics) {
    let elem = elem.borrow();
    if !matches!(elem.base_type, ElementType::Component(_)) {
        return;
    }
    for (name, binding) in elem.real_bindings() {
        let is_inherited_shader = !elem.property_declarations.contains_key(name)
            && name.as_str() != "fragment-shader"
            && elem.lookup_property(name, PropertyLookupMode::ComponentLocal).property_type
                == Type::Shader;
        if is_inherited_shader {
            diag.push_error(
                format!(
                    "The 'shader' property '{name}' can only be set in the component that declares it. Set 'fragment-shader' directly instead"
                ),
                &*binding.borrow(),
            );
        }
    }
}

fn lower_shader_effect(elem: &ElementRc, type_loader: &TypeLoader, diag: &mut BuildDiagnostics) {
    for property in
        ["uniform-data", "texture-bindings", "sampler-bindings", "image-data", "image-bindings"]
    {
        if let Some(binding) = elem.borrow_mut().take_binding(property) {
            diag.push_error(
                format!("'{property}' can't be set; it's filled from the shader"),
                &binding,
            );
        }
    }

    if matches!(elem.borrow().base_type, ElementType::Builtin(_)) {
        for side in EXTEND_SIDES {
            if !elem.borrow().is_binding_set(side, true) {
                let extend = Expression::PropertyReference(NamedReference::new(
                    elem,
                    SmolStr::new_static("extend"),
                ));
                elem.borrow_mut().set_binding(side.into(), extend.into());
            }
        }
    }

    let (interface, own_shader) = match lower_fragment_shader(elem, type_loader, diag) {
        ShaderInterface::NoShader => (inherited_interface(elem, type_loader), false),
        interface => (interface, true),
    };
    if let ShaderInterface::Valid(interface) = &interface
        && interface.textures.iter().any(|t| t.name == "content")
        && !elem.borrow().property_declarations.contains_key("content")
        && !elem.borrow().children.is_empty()
    {
        bind_content(elem, type_loader);
    }
    if let ShaderInterface::Valid(interface) = &interface
        && own_shader
    {
        bind_images(elem, interface, diag);
    }
    lower_texture_sources(elem, &interface, diag);
}

/// Passes the image of each texture that's named after an `image` property in `image-data`, and
/// the textures' binding numbers in `image-bindings`.
fn bind_images(elem: &ElementRc, interface: &analyze::Interface, diag: &mut BuildDiagnostics) {
    let mut images = Vec::new();
    let mut bindings = Vec::new();
    for texture in &interface.textures {
        let name = texture.name.replace('_', "-");
        let lookup = elem.borrow().lookup_property(&name, PropertyLookupMode::ComponentLocal);
        let binds_element = || {
            elem.borrow().binding(&name).is_some_and(|b| {
                matches!(b.expression.ignore_debug_hooks(), Expression::ElementImage { .. })
            })
        };
        if !lookup.is_valid() || binds_element() {
            continue;
        }
        match &lookup.property_type {
            Type::Image => {}
            ty => {
                let message = format!(
                    "The shader reads '{}' as a texture, but the property '{name}' has type '{ty}'. Make it an 'image' property",
                    texture.name
                );
                match elem
                    .borrow()
                    .property_declarations
                    .get(name.as_str())
                    .and_then(|d| d.node.clone())
                {
                    Some(node) => diag.push_error(message, &node),
                    None => diag.push_error(message, &*elem.borrow()),
                }
                continue;
            }
        }
        images.push(Expression::PropertyReference(NamedReference::new(
            elem,
            lookup.resolved_name.to_smolstr(),
        )));
        bindings.push(Expression::NumberLiteral(texture.binding.into(), Unit::None));
    }
    if images.is_empty() {
        return;
    }
    let mut elem = elem.borrow_mut();
    elem.set_binding("image-data".into(), Expression::PackedImages(images).into());
    elem.set_binding("image-bindings".into(), Expression::PackedFloats(bindings).into());
}

/// Moves the children of `elem` into an element that fills it, and binds the texture `content`
/// to that element.
fn bind_content(elem: &ElementRc, type_loader: &TypeLoader) {
    let empty = || type_loader.global_type_registry.borrow().empty_type();
    let (content, children) = {
        let mut elem = elem.borrow_mut();
        let children = Element::make_rc(Element {
            id: format_smolstr!("{}-children", elem.id),
            base_type: empty(),
            children: std::mem::take(&mut elem.children),
            enclosing_component: elem.enclosing_component.clone(),
            ..Element::default()
        });
        let content = Element::make_rc(Element {
            id: format_smolstr!("{}-content", elem.id),
            base_type: empty(),
            children: vec![children.clone()],
            enclosing_component: elem.enclosing_component.clone(),
            ..Element::default()
        });
        elem.children.push(content.clone());
        (content, children)
    };

    let property = |name: &'static str| {
        Box::new(Expression::PropertyReference(NamedReference::new(
            elem,
            SmolStr::new_static(name),
        )))
    };
    let margin = |side: &'static str| {
        Box::new(Expression::MinMax {
            ty: Type::LogicalLength,
            op: MinMaxOp::Max,
            lhs: property(side),
            rhs: Box::new(Expression::NumberLiteral(0., Unit::Px)),
        })
    };
    let plus = |lhs: Box<Expression>, rhs: Box<Expression>| {
        Box::new(Expression::BinaryExpression { lhs, rhs, op: '+', source_location: None })
    };
    let negative = |sub: Box<Expression>| Expression::UnaryOp { sub, op: '-' };
    let set = |element: &ElementRc, name: &str, expression: Expression| {
        element.borrow_mut().set_binding(name.into(), expression.into());
    };
    set(&content, "x", negative(margin("extend-left")));
    set(&content, "y", negative(margin("extend-top")));
    set(
        &content,
        "width",
        *plus(plus(property("width"), margin("extend-left")), margin("extend-right")),
    );
    set(
        &content,
        "height",
        *plus(plus(property("height"), margin("extend-top")), margin("extend-bottom")),
    );
    set(&children, "x", *margin("extend-left"));
    set(&children, "y", *margin("extend-top"));
    set(&children, "width", *property("width"));
    set(&children, "height", *property("height"));
    let source_location = elem.borrow().to_source_location();
    elem.borrow_mut().set_binding(
        SmolStr::new_static("content"),
        Expression::ElementImage {
            element: Box::new(Expression::ElementReference(Rc::downgrade(&content))),
            source_location,
        }
        .into(),
    );
}

enum ShaderInterface {
    NoShader,
    Invalid,
    Valid(analyze::Interface),
}

/// The source of the shader in a `fragment-shader` binding, or an error with where to report it.
/// `None` when the binding doesn't lead to a `@shader-url` or a string literal.
fn shader_source(
    expression: &Expression,
    type_loader: &TypeLoader,
) -> Option<
    Result<
        (Rc<str>, Option<crate::diagnostics::SourceFile>, Option<SourceLocation>),
        (String, SourceLocation),
    >,
> {
    Some(match &constant_shader(expression)? {
        Expression::ShaderReference { path, source_location } => {
            match type_loader.shader_sources.get(path) {
                Some(Ok(source)) => Ok((
                    source.clone(),
                    Some(std::sync::Arc::new(crate::diagnostics::SourceFileInner::new(
                        path.clone(),
                        source.to_string(),
                    ))),
                    Some(source_location.clone()),
                )),
                Some(Err(error)) => Err((error.clone(), source_location.clone())),
                None => Err((format!("Cannot find shader file '{path}'"), source_location.clone())),
            }
        }
        Expression::StringLiteral(source) => Ok((source.as_str().into(), None, None)),
        _ => return None,
    })
}

/// The `@shader-url` or string literal that `expression` stands for, following references to
/// properties to their bindings.
fn constant_shader(expression: &Expression) -> Option<Expression> {
    let mut expression = expression.ignore_debug_hooks().clone();
    // Bounds the walk in case of a binding loop, which `binding_analysis` reports later.
    for _ in 0..64 {
        expression = match expression {
            Expression::ShaderReference { .. } | Expression::StringLiteral(_) => {
                return Some(expression);
            }
            Expression::Cast { from, to: Type::Shader } => from.ignore_debug_hooks().clone(),
            Expression::PropertyReference(reference) => bound_value(&reference)?,
            _ => return None,
        };
    }
    None
}

/// The expression bound to `reference`, on its element or the component that the element is
/// based on.
fn bound_value(reference: &NamedReference) -> Option<Expression> {
    let mut element = reference.element();
    loop {
        if let Some(binding) = element.borrow().binding(reference.name()) {
            return binding
                .two_way_bindings
                .is_empty()
                .then(|| binding.expression.ignore_debug_hooks().clone());
        }
        let ElementType::Component(component) = element.borrow().base_type.clone() else {
            return None;
        };
        element = component.root_element.clone();
    }
}

/// The interface of the shader that the element inherits from the component it's based on.
fn inherited_interface(elem: &ElementRc, type_loader: &TypeLoader) -> ShaderInterface {
    let mut base = elem.borrow().base_type.clone();
    while let ElementType::Component(component) = base {
        let root = component.root_element.borrow();
        if let Some(binding) = root.binding("fragment-shader") {
            return match shader_source(&binding.expression, type_loader) {
                Some(Ok((source, ..))) => {
                    match analyze_shader(&source, &component.root_element).1 {
                        Ok(interface) => ShaderInterface::Valid(interface),
                        Err(_) => ShaderInterface::Invalid,
                    }
                }
                _ => ShaderInterface::Invalid,
            };
        }
        base = root.base_type.clone();
    }
    ShaderInterface::NoShader
}

/// Whether the `image` property `name` of `elem` is bound to `@element-image`, or is unbound in a
/// component, whose instances can bind it.
fn may_bind_element(elem: &ElementRc, name: &str) -> bool {
    match bound_value(&NamedReference::new(elem, SmolStr::new(name))) {
        Some(expression) => matches!(expression, Expression::ElementImage { .. }),
        None => elem
            .borrow()
            .enclosing_component
            .upgrade()
            .is_some_and(|component| Rc::ptr_eq(&component.root_element, elem)),
    }
}

/// The interface of `source` as the shader of `elem`, and the offset of `source` in the shader
/// that runs.
///
/// A source without a `@fragment` entry point defines `fn effect`, and gets the code around it
/// that [`effect_function`] generates.
fn analyze_shader(
    source: &str,
    elem: &ElementRc,
) -> (usize, Result<analyze::Interface, Vec<analyze::Error>>) {
    let strip_prefix = |mut interface: analyze::Interface| {
        let strip = |name: &mut String| {
            if let Some(stripped) = name.strip_prefix(effect_function::TEXTURE_PREFIX) {
                *name = stripped.into();
            }
        };
        interface.textures.iter_mut().for_each(|t| strip(&mut t.name));
        interface.uniforms.iter_mut().for_each(|u| strip(&mut u.name));
        interface
    };
    if effect_function::has_fragment_entry_point(source) {
        return (0, analyze::analyze(source).map(strip_prefix));
    }

    let calls = effect_function::texture_calls(source);
    let textures = effect_function::texture_names(&calls);
    let mut globals = Vec::new();
    let mut errors = Vec::new();
    for call in calls.iter().filter(|c| c.function == "sample_element") {
        let property_name = call.texture.replace('_', "-");
        if declares_property(elem, &property_name)
            && elem
                .borrow()
                .lookup_property(&property_name, PropertyLookupMode::ComponentLocal)
                .property_type
                == Type::Image
            && !may_bind_element(elem, &property_name)
        {
            errors.push(analyze::Error {
                message: format!(
                    "'sample_element' can't read the image '{0}', which has no position. Use 'sample_texture({0}, uv)' with 'uv' from 0 to 1",
                    call.texture
                ),
                span: Some(call.range.clone()),
            });
        }
    }
    for (name, range) in effect_function::free_identifiers(source) {
        let property_name = name.replace('_', "-");
        if textures.iter().any(|t| t == name) || !declares_property(elem, &property_name) {
            continue;
        }
        let ty = elem
            .borrow()
            .lookup_property(&property_name, PropertyLookupMode::ComponentLocal)
            .property_type;
        match wgsl_type(&ty) {
            Some(wgsl_type) => {
                globals.push(effect_function::Global { name: name.into(), wgsl_type })
            }
            None if ty == Type::Image => errors.push(analyze::Error {
                message: format!(
                    "The image '{name}' can only be read with 'sample_texture', 'sample_texture_at_level', or 'load'"
                ),
                span: Some(range),
            }),
            None => errors.push(analyze::Error {
                message: format!(
                    "The property '{property_name}' of type '{ty}' can't be read in the shader. Use a number, 'bool', 'length', 'duration', 'angle', 'color', or 'Point' property"
                ),
                span: Some(range),
            }),
        }
    }
    let preamble = effect_function::preamble(&globals, &textures);
    let offset = preamble.len();
    if !errors.is_empty() {
        for error in &mut errors {
            error.span = error.span.take().map(|s| s.start + offset..s.end + offset);
        }
        return (offset, Err(errors));
    }

    let mut shader = preamble + source + "\n";
    match analyze::effect_arguments(&shader, offset..offset + source.len()) {
        Some(Ok(arguments)) => shader += &effect_function::entry_point(&globals, &arguments),
        Some(Err(errors)) => return (offset, Err(errors)),
        // Analyzing the shader reports the syntax error.
        None => {}
    }
    (offset, analyze::analyze(&shader).map(strip_prefix))
}

/// Whether `elem`, or the component it's based on, declares the property `name`, or it's the
/// width or height.
fn declares_property(elem: &ElementRc, name: &str) -> bool {
    if matches!(name, "width" | "height") {
        return true;
    }
    let mut elem = elem.clone();
    loop {
        if elem.borrow().property_declarations.contains_key(name) {
            return true;
        }
        let base = elem.borrow().base_type.clone();
        let ElementType::Component(component) = base else { return false };
        elem = component.root_element.clone();
    }
}

/// The WGSL type that a property of type `ty` has in a shader with `fn effect`.
fn wgsl_type(ty: &Type) -> Option<&'static str> {
    let is_number = |ty: &Type| {
        matches!(ty, Type::Float32 | Type::Int32 | Type::Percent | Type::Bool)
            || ty.default_unit().is_some()
    };
    match ty {
        Type::Bool => Some("bool"),
        Type::Color => Some("vec4<f32>"),
        Type::Struct(s) if ["x", "y"].iter().all(|f| s.fields.get(*f).is_some_and(is_number)) => {
            Some("vec2<f32>")
        }
        ty if is_number(ty) => Some("f32"),
        _ => None,
    }
}

/// Checks the element's own `fragment-shader`, and binds the properties that pass its uniforms
/// and its bindings to the renderer.
fn lower_fragment_shader(
    elem: &ElementRc,
    type_loader: &TypeLoader,
    diag: &mut BuildDiagnostics,
) -> ShaderInterface {
    let Some(binding) = elem.borrow_mut().take_binding("fragment-shader") else {
        return ShaderInterface::NoShader;
    };
    let binding_location = binding.to_source_location();
    let mut shader = match shader_source(&binding.expression, type_loader) {
        Some(Ok((source, file, location))) => Shader {
            source,
            offset: 0,
            file,
            fallback_location: location.unwrap_or_else(|| binding_location.clone()),
        },
        Some(Err((error, location))) => {
            diag.push_error(error, &location);
            return ShaderInterface::Invalid;
        }
        None => {
            if !matches!(binding.expression.ignore_debug_hooks(), Expression::Invalid) {
                diag.push_error(
                    "The shader must be known at compile time. Use '@shader-url(\"...\")', a string literal, or a 'shader' property with one of them".into(),
                    &binding,
                );
            }
            return ShaderInterface::Invalid;
        }
    };

    let (offset, interface) = analyze_shader(&shader.source, elem);
    shader.offset = offset;
    let interface = match interface {
        Ok(interface) => interface,
        Err(errors) => {
            for error in errors {
                shader.report(error, diag);
            }
            let mut new_binding = binding;
            new_binding.expression = Expression::StringLiteral(shader.source.as_ref().into());
            elem.borrow_mut().set_binding("fragment-shader".into(), new_binding);
            return ShaderInterface::Invalid;
        }
    };

    let mut new_binding = binding;
    new_binding.expression = Expression::StringLiteral(interface.source.as_str().into());
    elem.borrow_mut().set_binding("fragment-shader".into(), new_binding);

    let packed = |values: Vec<u32>| {
        let mut binding: crate::expression_tree::BindingExpression = Expression::PackedFloats(
            values.into_iter().map(|v| Expression::NumberLiteral(v as f64, Unit::None)).collect(),
        )
        .into();
        binding.span = Some(binding_location.clone());
        binding
    };
    elem.borrow_mut().set_binding(
        "texture-bindings".into(),
        packed(interface.textures.iter().map(|t| t.binding).collect()),
    );
    elem.borrow_mut().set_binding("sampler-bindings".into(), packed(interface.samplers.clone()));

    let slot_count = (interface.uniform_size.div_ceil(16) * 4) as usize;
    let mut slots = vec![Expression::NumberLiteral(0., Unit::None); slot_count];
    let mut ok = true;
    for member in &interface.uniforms {
        if interface.rect_offset_of(&member.name).is_some() {
            continue;
        }
        let property_name = member.name.replace('_', "-");
        let lookup =
            elem.borrow().lookup_property(&property_name, PropertyLookupMode::ComponentLocal);
        if !lookup.is_valid() || !lookup.property_type.is_property_type() {
            shader.report(
                analyze::Error {
                    message: format!(
                        "The uniform '{}' needs a property '{property_name}' on the 'ShaderEffect'. Declare it with 'in property <{}> {property_name};'",
                        member.name,
                        match member.components {
                            1 => "float",
                            2 => "Point",
                            _ => "color",
                        }
                    ),
                    span: member.span.clone(),
                },
                diag,
            );
            ok = false;
            continue;
        }
        let value = Expression::PropertyReference(NamedReference::new(
            elem,
            lookup.resolved_name.to_smolstr(),
        ));
        match components(value, &lookup.property_type, member.components) {
            Some(values) => {
                let first = (member.offset / 4) as usize;
                for (slot, value) in slots[first..].iter_mut().zip(values) {
                    *slot = value;
                }
            }
            None => {
                shader.report(
                    analyze::Error {
                        message: format!(
                            "The property '{property_name}' of type '{}' can't be passed as '{}'. {}",
                            lookup.property_type,
                            analyze::wgsl_type_name(member.components),
                            match member.components {
                                1 => "Use a number, 'bool', 'length', 'duration', or 'angle' property",
                                2 => "Use a struct property with numeric 'x' and 'y' fields",
                                _ => "Use a 'color' property",
                            }
                        ),
                        span: member.span.clone(),
                    },
                    diag,
                );
                ok = false;
            }
        }
    }
    if ok {
        let mut binding: crate::expression_tree::BindingExpression =
            Expression::PackedFloats(slots).into();
        binding.span = Some(binding_location);
        elem.borrow_mut().set_binding("uniform-data".into(), binding);
    }
    ShaderInterface::Valid(interface)
}

/// Replaces the bindings of `image` properties to elements, such as
/// `photo: @element-image(my-image);`, with init code that registers the elements with the item.
fn lower_texture_sources(
    elem: &ElementRc,
    interface: &ShaderInterface,
    diag: &mut BuildDiagnostics,
) {
    let sources = elem
        .borrow()
        .real_bindings()
        .filter(|(_, b)| {
            matches!(b.borrow().expression.ignore_debug_hooks(), Expression::ElementImage { .. })
        })
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    if sources.is_empty() {
        return;
    }
    let mut calls = Vec::new();
    for name in sources {
        let Some(binding) = elem.borrow_mut().take_binding(&name) else { continue };
        let interface = match interface {
            ShaderInterface::Valid(interface) => interface,
            ShaderInterface::Invalid => continue,
            ShaderInterface::NoShader => {
                diag.push_error(
                    format!(
                        "There's no shader with a texture '{}'. Set the 'fragment-shader' to a shader that declares it",
                        name.replace('-', "_")
                    ),
                    &binding,
                );
                continue;
            }
        };
        let Some(texture) = interface.textures.iter().find(|t| t.name.replace('_', "-") == name)
        else {
            diag.push_error(
                format!(
                    "The shader has no texture '{wgsl}'. Declare it with '@group(0) @binding(N) var {wgsl}: texture_2d<f32>;'",
                    wgsl = name.replace('-', "_")
                ),
                &binding,
            );
            continue;
        };
        let Expression::ElementImage { element: source, .. } =
            binding.expression.ignore_debug_hooks().clone()
        else {
            continue;
        };
        let int = |value: i64| Expression::Cast {
            from: Box::new(Expression::NumberLiteral(value as f64, Unit::None)),
            to: Type::Int32,
        };
        calls.push(Expression::FunctionCall {
            function: BuiltinFunction::ShaderEffectSetSource.into(),
            arguments: vec![
                Expression::ElementReference(Rc::downgrade(elem)),
                int(texture.binding.into()),
                int(interface
                    .rect_offset_of(&format!("{}_rect", texture.name))
                    .map_or(-1, |o| o as i64)),
                *source,
            ],
            source_location: Some(binding.to_source_location()),
        });
    }
    if calls.is_empty() {
        return;
    }
    let mut elem = elem.borrow_mut();
    if let Some(mut init) = elem.binding_mut("init") {
        calls.push(std::mem::take(&mut init.expression));
        init.expression = Expression::CodeBlock(calls);
    } else {
        elem.set_binding("init".into(), Expression::CodeBlock(calls).into());
    }
}

/// The shader's source and where to report its errors.
struct Shader {
    source: Rc<str>,
    /// The offset of `source` in the analyzed shader, after the code that Slint generates for
    /// `fn effect`.
    offset: usize,
    /// The `.wgsl` file, for a shader from `@shader-url`.
    file: Option<crate::diagnostics::SourceFile>,
    /// Where to report errors that have no span in the file, or the shader is inline.
    fallback_location: SourceLocation,
}

impl Shader {
    fn report(&self, mut error: analyze::Error, diag: &mut BuildDiagnostics) {
        if let Some(span) = error.span.take() {
            error.span = span
                .start
                .checked_sub(self.offset)
                .zip(span.end.checked_sub(self.offset))
                .filter(|(_, end)| *end <= self.source.len())
                .map(|(start, end)| start..end);
            if error.span.is_none() {
                error.message.push_str(" (in the code that Slint generates around 'fn effect')");
            }
        }
        match (&self.file, error.span) {
            (Some(file), Some(span)) => diag.push_error_with_span(
                error.message,
                SourceLocation {
                    source_file: Some(file.clone()),
                    span: crate::diagnostics::Span::new(span.start, span.len()),
                },
            ),
            (None, Some(span)) => {
                let (line, column) = line_column(&self.source, span.start);
                diag.push_error(
                    format!("{} (at line {line}, column {column} of the shader)", error.message),
                    &self.fallback_location,
                )
            }
            (_, None) => diag.push_error(error.message, &self.fallback_location),
        }
    }
}

fn line_column(source: &str, offset: usize) -> (usize, usize) {
    let before = &source[..offset.min(source.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    (line, column)
}

/// The `count` floats that `value`, of type `ty`, passes to the shader, or `None` when the type
/// doesn't fit.
fn components(value: Expression, ty: &Type, count: u32) -> Option<Vec<Expression>> {
    match (count, ty) {
        (1, _) => Some(vec![to_float(value, ty)?]),
        (3 | 4, Type::Color) => {
            let rgba = Expression::FunctionCall {
                function: BuiltinFunction::ColorRgbaStruct.into(),
                arguments: vec![value],
                source_location: None,
            };
            let channel = |name: &'static str| Expression::BinaryExpression {
                lhs: Box::new(Expression::Cast {
                    from: Box::new(Expression::StructFieldAccess {
                        base: Box::new(rgba.clone()),
                        name: SmolStr::new_static(name),
                    }),
                    to: Type::Float32,
                }),
                rhs: Box::new(Expression::NumberLiteral(255., Unit::None)),
                op: '/',
                source_location: None,
            };
            let channels = ["red", "green", "blue", "alpha"];
            Some(channels[..count as usize].iter().map(|c| channel(c)).collect())
        }
        (2, Type::Struct(s)) => {
            let field = |name: &'static str| {
                let field_ty = s.fields.get(name)?;
                to_float(
                    Expression::StructFieldAccess {
                        base: Box::new(value.clone()),
                        name: SmolStr::new_static(name),
                    },
                    field_ty,
                )
            };
            Some(vec![field("x")?, field("y")?])
        }
        _ => None,
    }
}

/// `value` of type `ty` as a float: lengths in pixels, durations in milliseconds, angles in
/// degrees, and a `bool` as 0 or 1.
fn to_float(value: Expression, ty: &Type) -> Option<Expression> {
    Some(match ty {
        Type::Float32 => value,
        Type::Int32 => Expression::Cast { from: Box::new(value), to: Type::Float32 },
        Type::Percent => Expression::BinaryExpression {
            lhs: Box::new(value),
            rhs: Box::new(Expression::NumberLiteral(0.01, Unit::None)),
            op: '*',
            source_location: None,
        },
        Type::Bool => Expression::Condition {
            condition: Box::new(value),
            true_expr: Box::new(Expression::NumberLiteral(1., Unit::None)),
            false_expr: Box::new(Expression::NumberLiteral(0., Unit::None)),
            source_location: None,
        },
        _ => Expression::BinaryExpression {
            lhs: Box::new(value),
            rhs: Box::new(Expression::NumberLiteral(1., ty.default_unit()?)),
            op: '/',
            source_location: None,
        },
    })
}

#[cfg(feature = "shader-effects")]
mod analyze {
    //! Checks that a WGSL module is a fragment shader for `ShaderEffect`, and finds its uniforms.

    use naga_31 as naga;
    use naga_31::{
        AddressSpace, Binding, ImageClass, ImageDimension, Module, ScalarKind, ShaderStage,
        TypeInner,
    };
    use std::ops::Range;

    pub struct Error {
        pub message: String,
        /// The byte range in the shader.
        pub span: Option<Range<usize>>,
    }

    pub struct Uniform {
        /// The member's name in the uniform struct.
        pub name: String,
        /// The byte offset in the uniform buffer.
        pub offset: u32,
        /// 1 for `f32`, 2 to 4 for `vec2<f32>` to `vec4<f32>`.
        pub components: u32,
        pub span: Option<Range<usize>>,
    }

    pub struct Texture {
        pub name: String,
        pub binding: u32,
    }

    pub struct Interface {
        pub uniforms: Vec<Uniform>,
        /// The size of the uniform struct, in bytes.
        pub uniform_size: u32,
        pub textures: Vec<Texture>,
        /// The binding numbers of the samplers.
        pub samplers: Vec<u32>,
        /// The shader to run: the source, with the uniform struct's size rounded up to a
        /// multiple of 16 bytes, which WebGL requires.
        pub source: String,
    }

    impl Interface {
        /// The index of the first float of the uniform `name` in the uniform buffer, when it's
        /// the `vec4<f32>` rectangle of a texture, such as `photo_rect` for `photo`.
        pub fn rect_offset_of(&self, name: &str) -> Option<usize> {
            let texture = name.strip_suffix("_rect")?;
            self.textures.iter().find(|t| t.name == texture)?;
            let uniform = self.uniforms.iter().find(|u| u.name == name && u.components == 4)?;
            Some((uniform.offset / 4) as usize)
        }
    }

    pub fn wgsl_type_name(components: u32) -> &'static str {
        match components {
            1 => "f32",
            2 => "vec2<f32>",
            3 => "vec3<f32>",
            _ => "vec4<f32>",
        }
    }

    fn span(span: naga::Span) -> Option<Range<usize>> {
        span.to_range()
    }

    /// The span of `word`, as a whole word, within `range` of `source`.
    fn find_word(source: &str, range: Option<Range<usize>>, word: &str) -> Option<Range<usize>> {
        let range = range?;
        let text = source.get(range.clone())?;
        let is_ident = |c: char| c.is_alphanumeric() || c == '_';
        text.match_indices(word)
            .find(|(i, _)| {
                !text[..*i].ends_with(is_ident) && !text[i + word.len()..].starts_with(is_ident)
            })
            .map(|(i, _)| range.start + i..range.start + i + word.len())
    }

    fn error_chain(error: &dyn std::error::Error) -> String {
        let mut message = error.to_string();
        let mut source = error.source();
        while let Some(error) = source {
            message.push_str(": ");
            message.push_str(&error.to_string());
            source = error.source();
        }
        message
    }

    pub fn analyze(source: &str) -> Result<Interface, Vec<Error>> {
        let module = naga::front::wgsl::parse_str(source).map_err(|error| {
            let mut labels = error.labels();
            let (label_span, label) = labels.next().map_or((None, ""), |(s, l)| (span(s), l));
            let message = if label.is_empty() || error.message().contains(label) {
                error.message().to_string()
            } else {
                format!("{}: {label}", error.message())
            };
            vec![Error { message, span: label_span }]
        })?;

        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .map_err(|error| {
            let span = error.spans().next().and_then(|(s, _)| span(*s));
            vec![Error { message: error_chain(error.as_inner()), span }]
        })?;

        let mut errors = Vec::new();
        check_entry_point(source, &module, &mut errors);
        let uniforms = check_globals(source, &module, &mut errors);
        if errors.is_empty() { Ok(uniforms) } else { Err(errors) }
    }

    /// The parameter names of `fn effect` in `source`, whose own code is the range `user`.
    /// `None` when `source` doesn't parse.
    pub fn effect_arguments(
        source: &str,
        user: Range<usize>,
    ) -> Option<Result<Vec<String>, Vec<Error>>> {
        let module = naga::front::wgsl::parse_str(source).ok()?;
        let Some((handle, function)) =
            module.functions.iter().find(|(_, f)| f.name.as_deref() == Some("effect"))
        else {
            return Some(Err(vec![Error {
                message: "The shader needs a function 'fn effect(uv: vec2<f32>, pos: vec2<f32>) -> vec4<f32>', or a '@fragment' entry point".into(),
                span: None,
            }]));
        };
        let function_span = span(module.functions.get_span(handle))
            .filter(|s| s.start >= user.start && s.end <= user.end);
        let mut errors = Vec::new();
        let mut names = Vec::new();
        for argument in &function.arguments {
            let name = argument.name.clone().unwrap_or_default();
            if !super::effect_function::ARGUMENTS.contains(&name.as_str())
                || !is_f32_vector(&module, argument.ty, 2)
            {
                errors.push(Error {
                    message: format!(
                        "The parameter '{name}' of 'effect' isn't provided. Use 'uv: vec2<f32>' or 'pos: vec2<f32>'"
                    ),
                    span: find_word(source, function_span.clone(), &name).or(function_span.clone()),
                });
            }
            names.push(name);
        }
        if !function.result.as_ref().is_some_and(|result| is_f32_vector(&module, result.ty, 4)) {
            errors.push(Error {
                message: "'effect' must return 'vec4<f32>'".into(),
                span: find_word(source, function_span.clone(), "effect").or(function_span),
            });
        }
        Some(if errors.is_empty() { Ok(names) } else { Err(errors) })
    }

    fn is_f32_vector(module: &Module, ty: naga::Handle<naga::Type>, size: u32) -> bool {
        match module.types[ty].inner {
            TypeInner::Vector { size: s, scalar } => {
                s as u32 == size && scalar == naga::Scalar::F32
            }
            _ => false,
        }
    }

    fn check_entry_point(source: &str, module: &Module, errors: &mut Vec<Error>) {
        for entry_point in module.entry_points.iter().filter(|ep| ep.stage != ShaderStage::Fragment)
        {
            let stage = match entry_point.stage {
                ShaderStage::Vertex => "'@vertex' ",
                ShaderStage::Compute => "'@compute' ",
                _ => "",
            };
            errors.push(Error {
                message: format!(
                    "Remove the {stage}entry point '{}'. A 'ShaderEffect' only runs a '@fragment' entry point",
                    entry_point.name
                ),
                span: find_word(source, Some(0..source.len()), &entry_point.name),
            });
        }
        let fragment_entry_points = module
            .entry_points
            .iter()
            .filter(|ep| ep.stage == ShaderStage::Fragment)
            .collect::<Vec<_>>();
        let [entry_point] = fragment_entry_points.as_slice() else {
            errors.push(Error {
                message: "The shader must have exactly one '@fragment' entry point".into(),
                span: None,
            });
            return;
        };
        let function_span = find_word(source, Some(0..source.len()), &entry_point.name);

        let mut check_input = |binding: &Option<Binding>, ty, name: &Option<String>| {
            match binding {
            Some(Binding::BuiltIn(naga::BuiltIn::Position { .. })) => {}
            Some(Binding::Location { location: 0 | 1, .. }) if is_f32_vector(module, ty, 2) => {}
            _ => errors.push(Error {
                message: format!(
                    "The input '{}' of the fragment shader isn't provided. Use '@location(0) uv: vec2<f32>', '@location(1) position: vec2<f32>', or '@builtin(position)'",
                    name.as_deref().unwrap_or_default()
                ),
                span: name
                    .as_ref()
                    .and_then(|name| find_word(source, function_span.clone().map(|s| s.start..source.len()), name))
                    .or(function_span.clone()),
            }),
        }
        };
        for argument in &entry_point.function.arguments {
            match (&argument.binding, &module.types[argument.ty].inner) {
                (None, TypeInner::Struct { members, .. }) => {
                    for member in members {
                        check_input(&member.binding, member.ty, &member.name);
                    }
                }
                _ => check_input(&argument.binding, argument.ty, &argument.name),
            }
        }

        let returns_color = entry_point.function.result.as_ref().is_some_and(|result| {
            matches!(result.binding, Some(Binding::Location { location: 0, .. }))
                && is_f32_vector(module, result.ty, 4)
        });
        if !returns_color {
            errors.push(Error {
                message: "The fragment shader must return '@location(0) vec4<f32>'".into(),
                span: function_span,
            });
        }
    }

    /// `source` with the uniform struct at `struct_span` declared again, so that its size
    /// becomes `size` rounded up to a multiple of 16.
    ///
    /// Each member gets an `@size` that keeps its offset, and the last one grows to the new size.
    /// The declaration keeps its number of lines, so later lines keep their numbers.
    fn pad_struct(
        source: &str,
        struct_span: Option<Range<usize>>,
        name: &str,
        uniforms: &[Uniform],
        size: u32,
    ) -> Option<String> {
        let padded_size = size.div_ceil(16) * 16;
        if padded_size == size {
            return None;
        }
        let struct_span = struct_span?;
        let declaration = source.get(struct_span.clone())?;
        let ends = uniforms.iter().skip(1).map(|u| u.offset).chain([padded_size]);
        let members: String = uniforms
            .iter()
            .zip(ends)
            .map(|(u, end)| {
                format!(" @size({}) {}: {},", end - u.offset, u.name, wgsl_type_name(u.components))
            })
            .collect();
        let line_breaks = "\n".repeat(declaration.matches('\n').count());
        Some(format!(
            "{}struct {name} {{{members}{line_breaks} }}{}",
            &source[..struct_span.start],
            &source[struct_span.end..]
        ))
    }

    fn check_globals(source: &str, module: &Module, errors: &mut Vec<Error>) -> Interface {
        let mut interface = Interface {
            uniforms: Vec::new(),
            uniform_size: 0,
            textures: Vec::new(),
            samplers: Vec::new(),
            source: source.into(),
        };
        for (handle, global) in module.global_variables.iter() {
            let Some(binding) = &global.binding else { continue };
            let global_span = span(module.global_variables.get_span(handle));
            let inner = &module.types[global.ty].inner;
            let is_texture = matches!(
                inner,
                TypeInner::Image {
                    dim: ImageDimension::D2,
                    arrayed: false,
                    class: ImageClass::Sampled { kind: ScalarKind::Float, multi: false },
                }
            );
            match (binding.group, binding.binding, global.space, inner) {
                (0, 0, AddressSpace::Uniform, TypeInner::Struct { .. }) => {}
                (0, 1.., AddressSpace::Handle, _) if is_texture => {
                    interface.textures.push(Texture {
                        name: global.name.clone().unwrap_or_default(),
                        binding: binding.binding,
                    });
                    continue;
                }
                (0, 1.., AddressSpace::Handle, TypeInner::Sampler { comparison: false }) => {
                    interface.samplers.push(binding.binding);
                    continue;
                }
                _ => {
                    errors.push(Error {
                        message: "Unsupported binding. Use '@group(0) @binding(0) var<uniform>' for a struct of uniforms, and other bindings of group 0 for a 'texture_2d<f32>' or a 'sampler'".into(),
                        span: global_span,
                    });
                    continue;
                }
            }
            let TypeInner::Struct { members, span: size } = inner else { continue };
            interface.uniform_size = *size;
            let struct_span = span(module.types.get_span(global.ty));
            let mut supported = true;
            for member in members {
                let name = member.name.clone().unwrap_or_default();
                let member_span =
                    find_word(source, struct_span.clone(), &name).or(struct_span.clone());
                let components = match module.types[member.ty].inner {
                    TypeInner::Scalar(naga::Scalar::F32) => 1,
                    TypeInner::Vector { size, scalar: naga::Scalar::F32 } => size as u32,
                    _ => {
                        errors.push(Error {
                            message: format!(
                                "The uniform '{name}' has an unsupported type. Use 'f32', 'vec2<f32>', 'vec3<f32>', or 'vec4<f32>'"
                            ),
                            span: member_span,
                        });
                        supported = false;
                        continue;
                    }
                };
                interface.uniforms.push(Uniform {
                    name,
                    offset: member.offset,
                    components,
                    span: member_span,
                });
            }
            let struct_name = module.types[global.ty].name.as_deref().unwrap_or_default();
            if supported
                && let Some(padded) =
                    pad_struct(source, struct_span, struct_name, &interface.uniforms, *size)
            {
                interface.source = padded;
            }
        }
        interface
    }
}

#[cfg(not(feature = "shader-effects"))]
mod analyze {
    pub struct Error {
        pub message: String,
        pub span: Option<std::ops::Range<usize>>,
    }

    pub struct Uniform {
        pub name: String,
        pub offset: u32,
        pub components: u32,
        pub span: Option<std::ops::Range<usize>>,
    }

    pub struct Texture {
        pub name: String,
        pub binding: u32,
    }

    pub struct Interface {
        pub uniforms: Vec<Uniform>,
        pub uniform_size: u32,
        pub textures: Vec<Texture>,
        pub samplers: Vec<u32>,
        pub source: String,
    }

    impl Interface {
        pub fn rect_offset_of(&self, _name: &str) -> Option<usize> {
            unreachable!()
        }
    }

    pub fn wgsl_type_name(_components: u32) -> &'static str {
        unreachable!()
    }

    pub fn effect_arguments(
        _source: &str,
        _user: std::ops::Range<usize>,
    ) -> Option<Result<Vec<String>, Vec<Error>>> {
        None
    }

    pub fn analyze(_source: &str) -> Result<Interface, Vec<Error>> {
        Err(vec![Error {
            message: "This Slint compiler was built without the 'shader-effects' feature, so it can't compile shaders".into(),
            span: None,
        }])
    }
}

#[cfg(all(test, feature = "shader-effects"))]
#[test]
fn uniform_layout() {
    let mut compiler_config =
        crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.experimental_features = crate::ExperimentalFeatures::all();
    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        r#"
export component Foo inherits ShaderEffect {
    in property <float> first;
    in property <color> tint;
    in property <{x: length, y: length}> center;
    in property <bool> flag;
    fragment-shader: "struct U { first: f32, tint: vec4<f32>, center: vec2<f32>, flag: f32 } @group(0) @binding(0) var<uniform> u: U; @fragment fn main() -> @location(0) vec4<f32> { return u.tint * u.first * u.flag * u.center.x; }";
}
"#
        .into(),
        Some(crate::source_path::SourcePath::new("HELLO")),
        None,
        &mut test_diags,
    );
    let (doc, diag, _) =
        crate::poll_ready(crate::compile_syntax_node(doc_node, test_diags, compiler_config));
    assert!(!diag.has_errors(), "slint compile error {:#?}", diag.to_string_vec());

    let mut effect = None;
    crate::object_tree::recurse_elem(
        &doc.inner_components.last().unwrap().root_element,
        &(),
        &mut |elem, _| {
            if elem.borrow().builtin_type().is_some_and(|b| b.name == "ShaderEffect") {
                effect = Some(elem.clone());
            }
        },
    );
    let binding = effect.unwrap().borrow().binding("uniform-data").unwrap().clone();
    let mut expression = &binding.expression;
    if let Expression::CodeBlock(statements) = expression {
        expression = statements.last().unwrap();
    }
    let Expression::PackedFloats(slots) = expression else {
        panic!("unexpected uniform-data: {:?}", binding.expression)
    };
    // WGSL aligns `vec4` to 16 bytes and `vec2` to 8, and rounds the struct size up to 16.
    let is_padding: Vec<bool> =
        slots.iter().map(|s| matches!(s, Expression::NumberLiteral(v, _) if *v == 0.)).collect();
    assert_eq!(
        is_padding,
        [false, true, true, true, false, false, false, false, false, false, false, true]
    );
}

#[cfg(all(test, feature = "shader-effects"))]
#[test]
fn uniform_padding() {
    let offsets = |interface: &analyze::Interface| {
        interface.uniforms.iter().map(|u| (u.name.clone(), u.offset)).collect::<Vec<_>>()
    };
    let check = |shader: &str, size: u32| {
        let interface = analyze::analyze(shader).ok().unwrap();
        assert_eq!(interface.uniform_size, size);
        let padded = analyze::analyze(&interface.source).ok().unwrap();
        assert_eq!(padded.uniform_size, size.div_ceil(16) * 16, "{}", interface.source);
        assert_eq!(offsets(&padded), offsets(&interface), "{}", interface.source);
        assert_eq!(padded.source, interface.source);
        // The lines after the struct keep their numbers.
        let main_line = |source: &str| source.lines().position(|l| l.contains("@fragment"));
        assert_eq!(main_line(&interface.source), main_line(shader), "{}", interface.source);
        interface.source
    };

    check(
        "struct U { a: f32, b: f32 }\n@group(0) @binding(0) var<uniform> u: U;\n@fragment fn main() -> @location(0) vec4<f32> { return vec4(u.a, u.b, 0.0, 1.0); }",
        8,
    );

    // A comment after the last member, and an explicit alignment.
    check(
        "struct U {\n    a: f32,\n    @align(8) b: vec2<f32>, // the center\n    c: f32 // a comment\n}\n@group(0) @binding(0) var<uniform> u: U;\n@fragment fn main() -> @location(0) vec4<f32> { return vec4(u.a, u.b, u.c); }",
        24,
    );

    // A trailing comma, and a struct that needs no padding.
    let shader = "struct U { a: vec3<f32>, }\n@group(0) @binding(0) var<uniform> u: U;\n@fragment fn main() -> @location(0) vec4<f32> { return vec4(u.a, 1.0); }";
    assert_eq!(check(shader, 16), shader);
}
