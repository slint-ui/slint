// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! This pass extends the init code with font registration

use crate::EmbedResourcesKind;
use crate::embedded_resources::EmbeddedResourcesIdx;
use crate::source_path::SourcePath;
use crate::{
    builtin_functions::BuiltinFunction, expression_tree::Expression, expression_types::Unit,
    object_tree::*,
};
use i_slint_common::font_coverage;
use std::collections::{BTreeSet, HashMap};

pub fn collect_custom_fonts<'a>(
    doc: &Document,
    font_files: impl Iterator<Item = &'a SourcePath>,
    embed_resources: EmbedResourcesKind,
    register_writing_systems: bool,
    all_loaded_files: &mut BTreeSet<SourcePath>,
) {
    let all_fonts: BTreeSet<_> = font_files.collect();

    let embed_fonts = embed_resources == EmbedResourcesKind::EmbedAllResources;
    let registration_function = if embed_fonts {
        BuiltinFunction::RegisterCustomFontByMemory
    } else {
        BuiltinFunction::RegisterCustomFontByPath
    };

    let mut path_to_id = HashMap::<SourcePath, EmbeddedResourcesIdx>::new();
    let mut prepare_font_registration_argument: Box<dyn FnMut(&SourcePath) -> Expression> =
        if embed_fonts {
            Box::new(|font_path| {
                let resource_id = *path_to_id.entry(font_path.clone()).or_insert_with(|| {
                    doc.embedded_file_resources.borrow_mut().push_and_get_key(
                        crate::embedded_resources::EmbeddedResources {
                            path: Some(font_path.clone()),
                            kind: crate::embedded_resources::EmbeddedResourcesKind::FileData,
                        },
                    )
                });
                Expression::NumberLiteral(resource_id.0 as _, Unit::None)
            })
        } else {
            Box::new(|font_path| Expression::StringLiteral(font_path.to_string().into()))
        };

    // Generated code that loads the font files at run time depends on their writing systems.
    if register_writing_systems && !embed_fonts {
        all_loaded_files.extend(all_fonts.iter().map(|path| (*path).clone()));
    }
    let writing_systems: HashMap<&SourcePath, Expression> = all_fonts
        .iter()
        .map(|path| {
            let writing_systems = if register_writing_systems && let Ok(data) = path.read() {
                font_coverage::format(&font_coverage::font_file_writing_systems(&data))
            } else {
                String::new()
            };
            (*path, Expression::StringLiteral(writing_systems.into()))
        })
        .collect();

    for c in doc.exported_roots() {
        c.init_code.borrow_mut().font_registration_code.extend(all_fonts.iter().map(|font_path| {
            Expression::FunctionCall {
                function: registration_function.clone().into(),
                arguments: vec![
                    prepare_font_registration_argument(font_path),
                    writing_systems[font_path].clone(),
                ],
                source_location: None,
            }
        }));
    }
}
