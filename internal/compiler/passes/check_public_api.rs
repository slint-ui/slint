// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore Slintcomponents
//! Pass that check that the public api is ok and mark the property as exposed

use std::rc::Rc;

use crate::diagnostics::{BuildDiagnostics, DiagnosticLevel};
use crate::element_type::ElementType;
use crate::native_class::PropertyVisibility;
use crate::object_tree::{Component, Document, ExportedName};
use crate::{CompilerConfiguration, ComponentSelection};
use itertools::Either;

pub fn check_public_api(
    doc: &mut Document,
    config: &CompilerConfiguration,
    diag: &mut BuildDiagnostics,
) {
    doc.exports.retain(|export| {
        let Either::Left(c) = &export.1 else { return true };
        let Some(base) = c.root_element.borrow().builtin_type() else { return true };
        if !crate::typeregister::is_inheritable_child_element(&base.name) {
            return true;
        }
        diag.push_warning(
            format!(
                "Exported component '{}' inherits '{}' and can only be used as a child element. No code will be generated for it",
                export.0.name, base.name
            ),
            &export.0.name_ident,
        );
        false
    });
    let last = doc.last_exported_component();

    if last.is_none()
        && !matches!(
            &config.components_to_generate,
            ComponentSelection::Named(_) | ComponentSelection::AllExported
        )
    {
        let last_imported = doc
            .node
            .as_ref()
            .and_then(|n| {
                let import_node = n.ImportSpecifier().last()?;
                let import = crate::typeloader::ImportedName::extract_imported_names(&import_node.ImportIdentifierList()?).last()?;
                let ElementType::Component(c) = doc.local_registry.lookup_element(&import.internal_name).ok()? else { return None };
                diag.push_warning(format!("No component is exported. The last imported component '{}' will be used. This is deprecated", import.internal_name), &import_node);
                let exported_name = ExportedName{ name: import.internal_name, name_ident: import_node.into() };
                Some((exported_name, Either::Left(c)))
            });
        doc.exports.add_reexports(last_imported, diag);
    }

    match &config.components_to_generate {
        ComponentSelection::ExportedWindows => doc.exports.retain(|export| {
            // Warn about exported non-window (and remove them from the export unless it's the last for compatibility)
            if let Either::Left(c) = &export.1
                && !c.is_global() && !super::windows::inherits_window(c) {
                    #[cfg(feature = "slint-sc")]
                    if diag.slint_sc {
                        diag.slint_sc_error(
                            "Exporting a component that doesn't inherit Window is",
                            &export.0.name_ident,
                        );
                        // The error aborts compilation, no need to prune the export
                        return true;
                    }
                    let is_last = last.as_ref().is_some_and(|last| !Rc::ptr_eq(last, c));

                    if cfg!(feature = "experimental-library-module") && config.library_name.is_some() {
                        // In library mode, we want to allow exporting for all Slintcomponents, as they might be used
                        // as base components for the users of the library.
                        return !is_last;
                    }

                    if is_last {
                        diag.push_warning(format!("Exported component '{}' doesn't inherit Window. No code will be generated for it", export.0.name), &export.0.name_ident);
                        return false;
                    } else {
                        diag.push_warning(format!("Exported component '{}' doesn't inherit Window. This is deprecated", export.0.name), &export.0.name_ident);
                    }
                }
            true
        }),
        ComponentSelection::AllExported => {}
        // Only keep the last component if there is one
        ComponentSelection::LastExported => doc.exports.retain(|export| {
            if let Either::Left(c) = &export.1 {
                c.is_global() || last.as_ref().is_none_or(|last| Rc::ptr_eq(last, c))
            } else {
                true
            }
        }),
        // Only keep the component with the given name, which may be one it is exported under
        ComponentSelection::Named(name) => {
            let selected = doc.exports.iter().find_map(|(export_name, item)| match item {
                Either::Left(c) if !c.is_global() && (c.id == *name || export_name.name == *name) => {
                    Some(c.clone())
                }
                _ => None,
            });
            doc.exports.retain(|export| {
                if let Either::Left(c) = &export.1 {
                    c.is_global() || selected.as_ref().is_some_and(|s| Rc::ptr_eq(s, c))
                } else {
                    true
                }
            });
            if doc.last_exported_component().is_none() {
                // We maybe requested to preview a non-exported component.
                if let Ok(ElementType::Component(c)) = doc.local_registry.lookup_element(name)
                    && let Some(name_ident) = c.node.as_ref().map(|n| n.DeclaredIdentifier().into()) {
                        doc.exports.add_reexports(
                            [(ExportedName{ name: name.into(), name_ident }, Either::Left(c))],
                            diag,
                        );
                    }
            }
        },
    }

    for c in doc.exported_roots() {
        check_public_api_component(&c, diag);
    }
    for (export_name, e) in &*doc.exports {
        if let Some(c) = e.as_ref().left()
            && c.is_global()
        {
            // This global will become part of the public API.
            c.exported_global_names.borrow_mut().push(export_name.clone());
            check_public_api_component(c, diag)
        }
    }
}

fn check_public_api_component(root_component: &Rc<Component>, diag: &mut BuildDiagnostics) {
    let mut root_elem = root_component.root_element.borrow_mut();
    let root_elem = &mut *root_elem;
    let mut pa = root_elem.property_analysis.borrow_mut();
    root_elem.property_declarations.iter_mut().filter(|(_, d)| !d.synthesized).for_each(|(n, d)| {
        if d.property_type.ok_for_public_api() {
            if d.visibility == PropertyVisibility::Private {
                root_component.private_properties.borrow_mut().push((d.declared_name(n).clone(), d.property_type.clone()));
            } else {
                d.expose_in_public_api = true;
                if d.visibility != PropertyVisibility::Output {
                    pa.entry(n.clone()).or_default().is_set = true;
                }
            }
        } else {
            diag.push_diagnostic(
                 format!("Properties of type {} are not supported yet for public API. The property will not be exposed", d.property_type),
                 &d.type_node(),
                 DiagnosticLevel::Warning
            );
        }
    });
}

#[test]
fn component_selected_by_either_of_its_names() {
    fn selected(name: &str) -> Option<smol_str::SmolStr> {
        let mut config = CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        config.style = Some("fluent".into());
        config.components_to_generate = ComponentSelection::Named(name.into());
        let mut diags = BuildDiagnostics::default();
        let doc_node = crate::parser::parse(
            "component Foo inherits Window { } export { Foo as Bob }".into(),
            Some(crate::source_path::SourcePath::new("test.slint")),
            None,
            &mut diags,
        );
        let (doc, diag, _) = crate::poll_ready(crate::compile_syntax_node(doc_node, diags, config));
        assert!(!diag.has_errors(), "{:#?}", diag.to_string_vec());
        doc.last_exported_component().map(|c| c.id.clone())
    }

    assert_eq!(selected("Foo").as_deref(), Some("Foo"));
    assert_eq!(selected("Bob").as_deref(), Some("Foo"));
}

#[test]
fn synthesized_properties_stay_out_of_public_api() {
    let mut config = CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    config.style = Some("fluent".into());
    config.experimental_features = crate::ExperimentalFeatures::all();
    let mut diags = BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        r#"
export component Foo {
    in-out property <bool> cond;
    property <int> hidden;
    match cond {
        true: Rectangle { }
        false: Rectangle { }
    }
}"#
        .into(),
        Some(crate::source_path::SourcePath::new("test.slint")),
        None,
        &mut diags,
    );
    let (doc, diag, _) = crate::poll_ready(crate::compile_syntax_node(doc_node, diags, config));
    assert!(!diag.has_errors(), "{:#?}", diag.to_string_vec());
    let component = doc.last_exported_component().unwrap();
    let private_names: Vec<_> =
        component.private_properties.borrow().iter().map(|(n, _)| n.clone()).collect();
    assert_eq!(private_names, ["hidden"]);
}
