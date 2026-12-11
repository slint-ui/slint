// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use anyhow::Context;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

// cSpell: ignore compat constexpr corelib cstdint deps sharedvector pathdata

trait WriteIsoCpp {
    /// Like `write_to_file`, but declares the tag of tagged unions as a plain member.
    /// cbindgen wraps it in an anonymous struct, which ISO C++ doesn't allow (mozilla/cbindgen#829).
    /// It also moves the `;` of each cfg-guarded field before its `#endif` (mozilla/cbindgen#1058).
    fn write_iso_cpp_to_file(self, path: &Path) -> anyhow::Result<()>;
}

impl WriteIsoCpp for cbindgen::Bindings {
    fn write_iso_cpp_to_file(self, path: &Path) -> anyhow::Result<()> {
        let mut generated = Vec::new();
        self.write(&mut generated);
        let generated = String::from_utf8(generated).context("cbindgen generated invalid UTF-8")?;
        let lines: Vec<&str> = generated.split_inclusive('\n').collect();
        let mut out = String::with_capacity(generated.len());
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            if line.trim() == "struct {"
                && lines.get(i + 1).is_some_and(|l| l.trim() == "Tag tag;")
                && lines.get(i + 2).is_some_and(|l| l.trim() == "};")
            {
                out.push_str(&line[..line.len() - line.trim_start().len()]);
                out.push_str("Tag tag;\n");
                i += 3;
                continue;
            }
            if line.trim() == ";" && out.ends_with("\n#endif\n") {
                out.truncate(out.len() - "\n#endif\n".len());
                out.push_str(";\n#endif\n");
            } else {
                out.push_str(line);
            }
            i += 1;
        }
        if std::fs::read(path).ok().as_deref() != Some(out.as_bytes()) {
            std::fs::write(path, out)
                .with_context(|| format!("Unable to write {}", path.display()))?;
        }
        Ok(())
    }
}

fn enums(path: &Path) -> anyhow::Result<()> {
    let mut enums_priv = BufWriter::new(
        std::fs::File::create(path.join("slint_enums_internal.h"))
            .context("Error creating slint_enums_internal.h file")?,
    );
    writeln!(enums_priv, "#pragma once")?;
    writeln!(enums_priv, "// This file is auto-generated from {}", file!())?;
    writeln!(enums_priv, "#include \"private/slint_enums.h\"")?;
    writeln!(enums_priv, "namespace slint::cbindgen_private {{")?;
    let mut enums_pub = BufWriter::new(
        std::fs::File::create(path.join("slint_enums.h"))
            .context("Error creating slint_enums.h file")?,
    );
    writeln!(enums_pub, "#pragma once")?;
    writeln!(enums_pub, "// This file is auto-generated from {}", file!())?;
    writeln!(enums_pub, "namespace slint {{")?;

    // In-memory section buffers composing the inside of `namespace slint { … }` in
    // slint_enums.h. We assemble them after the iteration so `namespace language { … }`
    // can come first, with the source-compat aliases referring back to it.
    let mut lang_section: Vec<u8> = Vec::new();
    let mut slint_compat: Vec<u8> = Vec::new();

    macro_rules! print_enums {
         ($( $(#[doc = $enum_doc:literal])* $(#[non_exhaustive])? $vis:vis enum $Name:ident { $( $(#[doc = $value_doc:literal])* $Value:ident,)* })*) => {
             $({
                let target: &mut dyn Write = match stringify!($vis) {
                    "pub" => {
                        // body lives in `slint::language`; alias into `cbindgen_private`,
                        // and (for enums that historically lived in `slint::`) also into `slint::`.
                        writeln!(enums_priv, "using slint::language::{};", stringify!($Name))?;
                        if matches!(stringify!($Name), "PointerEventButton" | "PointerEventKind") {
                            writeln!(slint_compat, "using slint::language::{};", stringify!($Name))?;
                        }
                        &mut lang_section
                    }
                    _ => &mut enums_priv as &mut dyn Write,
                };
                $(writeln!(target, "///{}", $enum_doc)?;)*
                writeln!(target, "enum class {} {{", stringify!($Name))?;
                $(
                    $(writeln!(target, "    ///{}", $value_doc)?;)*
                    writeln!(target, "    {},", stringify!($Value).trim_start_matches("r#"))?;
                )*
                writeln!(target, "}};")?;
             })*
         }
    }
    i_slint_common::for_each_enums!(print_enums);

    writeln!(enums_pub, "namespace language {{")?;
    enums_pub.write_all(&lang_section)?;
    writeln!(enums_pub, "}} // namespace language")?;
    enums_pub.write_all(&slint_compat)?;
    writeln!(enums_pub, "}}")?;
    writeln!(enums_priv, "}}")?;

    // Print the key codes constants
    // This is not an enum, but fits well in that file
    writeln!(
        enums_pub,
        r#"
/// This namespace contains constants for each special non-printable key.
///
/// Each constant can be converted to SharedString.
/// The constants are meant to be used with the slint::Window::dispatch_key_press_event() and
/// slint::Window::dispatch_key_release_event() functions.
///
/// Example:
/// ```
/// window.dispatch_key_press_event(slint::platform::key_codes::Tab);
/// ```
namespace slint::platform::key_codes {{
"#
    )?;
    macro_rules! print_key_codes {
        ($($char:literal # $name:ident # $($shifted:ident)? $(=> $($_muda:ident)? # $($_qt:ident)|* # $($_winit:ident $(($_pos:ident))?)|* # $($_xkb:ident)|*)? ;)*) => {
            $(
                writeln!(enums_pub, "/// A constant that represents the key code to be used in slint::Window::dispatch_key_press_event()")?;
                writeln!(enums_pub, r#"constexpr std::u8string_view {} = u8"\u{:04x}";"#, stringify!($name), $char as u32)?;
            )*
        };
    }
    i_slint_common::for_each_keys!(print_key_codes);
    writeln!(enums_pub, "}}")?;

    enums_priv.flush()?;
    enums_pub.flush()?;
    Ok(())
}

fn builtin_structs(path: &Path) -> anyhow::Result<()> {
    let mut structs_pub = BufWriter::new(
        std::fs::File::create(path.join("slint_builtin_structs.h"))
            .context("Error creating slint_builtin_structs.h file")?,
    );
    writeln!(structs_pub, "#pragma once")?;
    writeln!(structs_pub, "// This file is auto-generated from {}", file!())?;
    writeln!(structs_pub, "#include \"private/slint_enums.h\"")?;
    writeln!(structs_pub, "#include \"private/slint_point.h\"")?;
    writeln!(structs_pub, "#include \"private/slint_data_transfer.h\"")?;
    writeln!(structs_pub, "namespace slint::language {{")?;

    let mut structs_priv = BufWriter::new(
        std::fs::File::create(path.join("slint_builtin_structs_internal.h"))
            .context("Error creating slint_builtin_structs_internal.h file")?,
    );
    writeln!(structs_priv, "#pragma once")?;
    writeln!(structs_priv, "// This file is auto-generated from {}", file!())?;
    writeln!(structs_priv, "#include \"private/slint_builtin_structs.h\"")?;
    writeln!(structs_priv, "#include \"private/slint_enums_internal.h\"")?;
    writeln!(structs_priv, "#include \"private/slint_point.h\"")?;
    writeln!(structs_priv, "#include \"private/slint_image.h\"")?;
    writeln!(structs_priv, "#include \"private/slint_data_transfer.h\"")?;
    writeln!(structs_priv, "#include \"private/slint_keys.h\"")?;
    writeln!(structs_priv, "namespace slint::cbindgen_private {{")?;
    writeln!(structs_priv, "enum class KeyEventType : uint8_t;")?;

    macro_rules! print_structs {
        ($(
            $(#[doc = $struct_doc:literal])*
            $(#[non_exhaustive])?
            $(#[derive(Copy, Eq)])?
            $vis:vis struct $Name:ident {
                $( $(#[doc = $field_doc:literal])* $field:ident : $field_type:ty $(= $field_default:expr)?, )*
            }
        )*) => {
            $(
                let file: &mut dyn Write = if stringify!($vis) == "pub" {
                    writeln!(structs_priv, "using slint::language::{};", stringify!($Name))?;
                    &mut structs_pub
                } else {
                    &mut structs_priv
                };
                $(writeln!(file, "///{}", $struct_doc)?;)*
                writeln!(file, "struct {} {{", stringify!($Name))?;
                $(
                    $(writeln!(file, "    ///{}", $field_doc)?;)*
                    let field_type = rust_type_to_cpp(stringify!($field_type));
                    // The raw tokens of the default value stringify with spaces, such as
                    // `CapitalizationMode :: Sentences`; the header reads better without them.
                    let default_value: String = stringify!($($field_default)*)
                        .chars().filter(|c| !c.is_whitespace()).collect();
                    // Doxygen documents the attribute without its initializer, so document
                    // the default value in the comment too.
                    if !default_value.is_empty() {
                        let documented = default_value.trim_matches(|c| c == '(' || c == ')');
                        writeln!(file, "    /// Defaults to `{documented}`.")?;
                    }
                    writeln!(file, "    {} {}{{ {} }};", field_type, stringify!($field), default_value)?;
                )*
                writeln!(file, "    /// \\private")?;
                writeln!(file, "    {}", format!("friend bool operator==(const {name}&, const {name}&) = default;", name = stringify!($Name)))?;
                writeln!(file, "    /// \\private")?;
                writeln!(file, "    {}", format!("friend bool operator!=(const {name}&, const {name}&) = default;", name = stringify!($Name)))?;
                writeln!(file, "}};")?;
            )*
        };
    }
    i_slint_common::for_each_builtin_structs!(print_structs);
    writeln!(structs_priv, "}}")?;
    writeln!(structs_pub, "}}")?;
    // Backward-compatible alias: StandardListViewItem was previously exposed directly under slint::
    writeln!(structs_pub, "namespace slint {{ using slint::language::StandardListViewItem; }}")?;
    structs_priv.flush()?;
    structs_pub.flush()?;
    Ok(())
}

/// Generate the live-preview `into_slint_value`/`from_slint_value` for the builtin enums and
/// structs (which aren't in any document), each in its type's namespace so ADL finds it.
fn live_preview_enums(path: &Path) -> anyhow::Result<()> {
    let mut file = BufWriter::new(
        std::fs::File::create(path.join("slint_live_preview_enums.h"))
            .context("Error creating slint_live_preview_enums.h file")?,
    );
    writeln!(file, "#pragma once")?;
    writeln!(file, "// This file is auto-generated from {}", file!())?;

    // must match the enums' runtime `strum` kebab-case serialization
    fn to_kebab_case(value: &str) -> String {
        let mut result = String::with_capacity(value.len());
        for c in value.chars() {
            if c.is_ascii_uppercase() {
                if !result.is_empty() {
                    result.push('-');
                }
                result.push(c.to_ascii_lowercase());
            } else {
                result.push(c);
            }
        }
        result
    }

    // (namespace, type, interpreter name, [(variant, value)]); namespace mirrors enums() for ADL
    #[allow(clippy::type_complexity)]
    let mut enums: Vec<(&str, String, String, Vec<(String, String)>)> = Vec::new();
    macro_rules! collect_enums {
        ($( $(#[doc = $enum_doc:literal])* $(#[non_exhaustive])? $vis:vis enum $Name:ident { $( $(#[doc = $value_doc:literal])* $Value:ident,)* })*) => {
            $({
                let namespace = if stringify!($vis) == "pub" {
                    "slint::language"
                } else {
                    "slint::cbindgen_private"
                };
                enums.push((
                    namespace,
                    format!("slint::cbindgen_private::{}", stringify!($Name)),
                    stringify!($Name).replace('_', "-"),
                    vec![$({
                        let variant = stringify!($Value).trim_start_matches("r#");
                        (variant.to_string(), to_kebab_case(variant))
                    }),*],
                ));
            })*
        };
    }
    i_slint_common::for_each_enums!(collect_enums);

    for target_namespace in ["slint::language", "slint::cbindgen_private"] {
        writeln!(file, "namespace {target_namespace} {{")?;
        for (_, ty, enum_name, values) in enums.iter().filter(|e| e.0 == target_namespace) {
            writeln!(
                file,
                "inline slint::interpreter::Value into_slint_value([[maybe_unused]] const {ty} &self) {{"
            )?;
            writeln!(file, "    switch (self) {{")?;
            for (variant, value_str) in values {
                writeln!(
                    file,
                    "    case {ty}::{variant}: return slint::private_api::live_preview::LiveReloadingComponent::value_from_enum(\"{enum_name}\", \"{value_str}\");"
                )?;
            }
            writeln!(file, "    }}")?;
            writeln!(file, "    return {{}};")?;
            writeln!(file, "}}")?;
            writeln!(
                file,
                "inline {ty} from_slint_value(const slint::interpreter::Value &val, const {ty} *) {{"
            )?;
            writeln!(
                file,
                "    auto value_str = slint::private_api::live_preview::LiveReloadingComponent::get_enum_value(val);"
            )?;
            for (variant, value_str) in values {
                writeln!(file, "    if (value_str == \"{value_str}\") return {ty}::{variant};")?;
            }
            writeln!(file, "    return {{}};")?;
            writeln!(file, "}}")?;
        }
        writeln!(file, "}} // namespace {target_namespace}")?;
    }

    // The public builtin structs (in slint::language) converted field by field, in their namespace
    // so ADL finds them. StandardListViewItem is hand-written.
    let mut structs: Vec<(String, Vec<String>)> = Vec::new();
    macro_rules! collect_structs {
        ($( $(#[$attr:meta])* $vis:vis struct $Name:ident {
            $( $(#[$field_attr:meta])* $field:ident : $ty:ty $(= $field_default:expr)?,)*
        })*) => {
            $(
                if stringify!($vis) == "pub"
                    && !matches!(stringify!($Name), "StandardListViewItem")
                {
                    structs.push((
                        stringify!($Name).to_string(),
                        vec![$(stringify!($field).to_string()),*],
                    ));
                }
            )*
        };
    }
    i_slint_common::for_each_builtin_structs!(collect_structs);

    writeln!(file, "namespace slint::language {{")?;
    for (name, fields) in &structs {
        let ty = format!("slint::language::{name}");
        writeln!(file, "inline slint::interpreter::Value into_slint_value(const {ty} &self) {{")?;
        writeln!(file, "    using slint::private_api::live_preview::into_slint_value;")?;
        writeln!(file, "    slint::interpreter::Struct s;")?;
        for field in fields {
            writeln!(file, "    s.set_field(\"{field}\", into_slint_value(self.{field}));")?;
        }
        writeln!(file, "    return s;")?;
        writeln!(file, "}}")?;
        writeln!(
            file,
            "inline {ty} from_slint_value(const slint::interpreter::Value &val, const {ty} *) {{"
        )?;
        writeln!(file, "    auto s = val.to_struct().value();")?;
        writeln!(file, "    {ty} r;")?;
        for field in fields {
            writeln!(
                file,
                "    r.{field} = slint::private_api::live_preview::from_slint_value<std::decay_t<decltype(r.{field})>>(s.get_field(\"{field}\").value());"
            )?;
        }
        writeln!(file, "    return r;")?;
        writeln!(file, "}}")?;
    }
    writeln!(file, "}} // namespace slint::language")?;

    file.flush()?;
    Ok(())
}

/// Declares the C functions that `i_slint_core::builtin_functions` defines.
fn builtin_functions(path: &Path) -> anyhow::Result<()> {
    let mut out = BufWriter::new(
        std::fs::File::create(path.join("slint_builtin_functions_internal.h"))
            .context("Error creating slint_builtin_functions_internal.h file")?,
    );
    writeln!(out, "#pragma once")?;
    writeln!(out, "// This file is auto-generated from {}", file!())?;
    writeln!(out, "#include <cstdint>")?;
    writeln!(out, "#include \"private/slint_enums_internal.h\"")?;
    // The types of the functions, which `rust_type_to_cpp` doesn't change
    writeln!(
        out,
        "namespace slint {{ class Brush; class Color; class Keys; struct HsvaColor; struct OklchColor; \
         template<typename T> struct RgbaColor; struct SharedString; struct StyledText; \
         struct LogicalPosition; }} namespace slint::language {{ struct KeyboardModifiers; }}"
    )?;
    writeln!(
        out,
        "namespace slint::cbindgen_private {{ using slint::language::KeyboardModifiers; \
         struct FontMetrics; struct ItemRc; extern \"C\" {{"
    )?;
    macro_rules! print_builtin_functions {
        ($(
            $(#[$attr:meta])*
            $Name:ident $(($Payload:ident))? : $(#[$runtime_attr:meta])*
                $purity:ident fn $($name:ident)? ($($params:tt)*) -> $Ret:tt $(=> $RetType:tt)? $($body:block)?
        )*) => {
            $(print_builtin_functions!(@ $($name)? ($($params)*) -> $Ret $($body)?);)*
        };
        (@ ($($params:tt)*) -> $Ret:tt) => {};
        // The C function gets the thread's context
        (@ $name:ident ($(& context $(,)?)? $($param:ident: $ty:tt $(<$gen:ident>)? $(=> $as:tt)?),*) -> $Ret:tt $body:block) => {
            let params = vec![
                format!("{} *", rust_type_to_cpp(stringify!($Ret))),
                $(format!("const {} *", rust_type_to_cpp(stringify!($ty)))),*
            ];
            writeln!(out, "void slint_builtin_{}({});", stringify!($name), params.join(", "))?;
        };
    }
    i_slint_common::for_each_builtin_function!(print_builtin_functions);
    writeln!(out, "}} }}")?;
    Ok(())
}

/// The C++ type of a Rust type in `for_each_builtin_structs!` or `for_each_builtin_function!`
fn rust_type_to_cpp(rust_type: &str) -> &str {
    match rust_type {
        "i32" => "int32_t",
        "f32" | "Coord" => "float",
        "f64" => "double",
        "RgbaColorU8" => "RgbaColor<uint8_t>",
        // An `ItemArg<Item>` in Rust
        "ItemArg" => "ItemRc",
        "()" => "void",
        other => other,
    }
}

fn ensure_cargo_rerun_for_crate(
    crate_dir: &Path,
    dependencies: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    dependencies.push(crate_dir.to_path_buf());
    for entry in std::fs::read_dir(crate_dir)? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|e| e == "rs") {
            dependencies.push(entry.path());
        }
    }
    Ok(())
}

fn default_config() -> cbindgen::Config {
    let mut config = cbindgen::Config::default();
    config.macro_expansion.bitflags = true;
    config.pragma_once = true;
    config.include_version = true;
    config.namespaces = Some(vec!["slint".into(), "cbindgen_private".into()]);
    config.line_length = 100;
    config.tab_width = 4;
    // Note: we might need to switch to C if we need to generate bindings for language that needs C headers
    config.language = cbindgen::Language::Cxx;
    config.cpp_compat = true;
    config.documentation = true;
    config.export = cbindgen::ExportConfig {
        rename: [
            ("Callback".into(), "private_api::CallbackHelper".into()),
            ("ChangeTracker".into(), "private_api::ChangeTracker".into()),
            ("VoidArg".into(), "void".into()),
            ("FocusReasonArg".into(), "FocusReason".into()),
            ("StringArg".into(), "slint::SharedString".into()),
            ("KeyEventArg".into(), "KeyEvent".into()),
            ("PointerEventArg".into(), "PointerEvent".into()),
            ("DropEventArg".into(), "DropEvent".into()),
            ("DragActionArg".into(), "DragAction".into()),
            ("PointerScrollEventArg".into(), "PointerScrollEvent".into()),
            ("PointArg".into(), "slint::LogicalPosition".into()),
            ("FloatArg".into(), "float".into()),
            ("IntArg".into(), "int".into()),
            ("MenuEntryArg".into(), "MenuEntry".into()),
            // Note: these types are not the same, but they are only used in callback return types that are only used in C++ (set and called)
            // therefore it is ok to reinterpret_cast
            ("MenuEntryModel".into(), "std::shared_ptr<slint::Model<MenuEntry>>".into()),
            ("Coord".into(), "float".into()),
            ("Channel".into(), "uint8_t".into()),
            ("Instant".into(), "uint64_t".into()),
        ]
        .iter()
        .cloned()
        .collect(),
        ..Default::default()
    };
    #[rustfmt::skip]
    let defines: Vec<(String, String)> = vec![
        ("target_pointer_width = 64".into(), "SLINT_TARGET_64".into()),
        ("target_pointer_width = 32".into(), "SLINT_TARGET_32".into()),
        // The recorded raster commands need atomic pointers, which thumbv6m lacks.
        ("target_has_atomic = ptr".into(), "SLINT_TARGET_HAS_ATOMIC_PTR".into()),
        // Disable any wasm guarded code in C++, too - so that there are no gaps in enums.
        ("target_arch = wasm32".into(), "SLINT_TARGET_WASM".into()),
        ("target_os = android".into(), "__ANDROID__".into()),
        ("feature = image-pixel-format-rgb565".into(), "SLINT_FEATURE_IMAGE_PIXEL_FORMAT_RGB565".into()),
        ("feature = image-pixel-format-gray8".into(), "SLINT_FEATURE_IMAGE_PIXEL_FORMAT_GRAY8".into()),
        ("feature = owned-pre-rendered-resources".into(), "SLINT_DISABLED_CODE".into()),
        // Disable Rust WGPU specific API feature
        ("feature = unstable-wgpu-30".into(), "SLINT_DISABLED_CODE".into()),
        ("feature = unstable-wgpu-31".into(), "SLINT_DISABLED_CODE".into()),
    ];
    config.defines = defines.into_iter().collect();
    config.structure.associated_constants_in_body = true;
    config.constant.allow_constexpr = true;
    config.enumeration.deprecated_variant_with_note = Some("[[deprecated({})]]".into());
    config
}

fn gen_item_declarations(items: &[&str]) -> String {
    format!(
        r#"
namespace slint::private_api {{
#define SLINT_DECL_ITEM(ItemName) \
    extern const cbindgen_private::ItemVTable ItemName##VTable; \
    extern SLINT_DLL_IMPORT const cbindgen_private::ItemVTable* slint_get_##ItemName##VTable();

extern "C" {{
{}
}}

#undef SLINT_DECL_ITEM
}}
"#,
        items
            .iter()
            .map(|item_name| format!("SLINT_DECL_ITEM({item_name})"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

fn gen_corelib(
    root_dir: &Path,
    include_dir: &Path,
    dependencies: &mut Vec<PathBuf>,
    enabled_features: EnabledFeatures,
) -> anyhow::Result<()> {
    let mut config = default_config();

    let items = [
        "Empty",
        "Rectangle",
        "BasicBorderRectangle",
        "BorderRectangle",
        "DragArea",
        "DropArea",
        "WindowMoveArea",
        "ImageItem",
        "ClippedImage",
        "TouchArea",
        "TooltipArea",
        "FocusScope",
        "KeyBinding",
        "SwipeGestureHandler",
        "ScaleRotateGestureHandler",
        "Flickable",
        "SimpleText",
        "StyledTextItem",
        "ComplexText",
        "Path",
        "WindowItem",
        "TextInput",
        "Clip",
        "BoxShadow",
        "BackdropBlur",
        "Transform",
        "Opacity",
        "Layer",
        "ContextMenu",
        "MenuItem",
        "SystemTrayIcon",
    ];

    config.export.include = [
        "Clipboard",
        "ItemTreeVTable",
        "Slice",
        "WindowAdapterRcOpaque",
        "PropertyAnimation",
        "AnimationDirection",
        "EasingCurve",
        "TextHorizontalAlignment",
        "TextVerticalAlignment",
        "TextOverflow",
        "TextWrap",
        "ImageFit",
        "FillRule",
        "MouseCursorInner",
        "InputType",
        "CapitalizationMode",
        "StandardButtonKind",
        "DialogButtonRole",
        "FocusReason",
        "DragAction",
        "PointerEventKind",
        "PointerEventButton",
        "PointerEvent",
        "PointerScrollEvent",
        "Rect",
        "BitmapFont",
        "StaticStorage",
        "DataTransferOpaque",
        // Return type of the ItemTree vtable's flexbox_layout_item_info* methods.
        // cbindgen can't see those (not extern "C"), and it is no longer reachable
        // from an FFI function since the bulk cell data was split into
        // LayoutItemInfo + FlexItemProps, so emit it explicitly.
        "FlexboxLayoutItemInfo",
    ]
    .iter()
    .chain(items.iter())
    .map(|x| x.to_string())
    .collect();

    let mut private_exported_types: std::collections::HashSet<String> =
        config.export.include.iter().cloned().collect();

    // included in generated_public.h
    let public_exported_types = [
        "RenderingState",
        "SetRenderingNotifierError",
        "GraphicsAPI",
        "CloseRequestResponse",
        "StandardListViewItem",
        "Rgb8Pixel",
        "Rgba8Pixel",
    ];

    config.export.exclude = [
        "SharedString",
        "StyledText",
        "SharedVector",
        "ImageInner",
        "ImageCacheKey",
        "Image",
        "Color",
        "PathData",
        "PathElement",
        "Brush",
        "DataTransfer",
        "PathValueType",
        "slint_data_transfer_init_default",
        "slint_data_transfer_drop",
        "slint_data_transfer_clone",
        "slint_data_transfer_eq",
        "slint_data_transfer_set_plain_text",
        "slint_data_transfer_set_image",
        "slint_data_transfer_set_file_paths",
        "slint_data_transfer_has_plain_text",
        "slint_data_transfer_has_image",
        "slint_data_transfer_has_file_paths",
        "slint_data_transfer_is_empty",
        "slint_data_transfer_plain_text",
        "slint_data_transfer_image",
        "slint_data_transfer_file_paths",
        "slint_data_transfer_set_user_data",
        "slint_data_transfer_user_data",
        "slint_data_transfer_clear_user_data",
        "slint_new_path_elements",
        "slint_new_path_events",
        "Property",
        "Slice",
        "Timer",
        "PropertyHandleOpaque",
        "Callback",
        "slint_property_listener_scope_evaluate",
        "slint_property_listener_scope_is_dirty",
        "PropertyTracker",
        "PropertyTrackerOpaque",
        "CallbackOpaque",
        "ChangeTracker",
        "ChangeTrackerOpaque",
        "WindowAdapterRc",
        "VoidArg",
        "StringArg",
        "DropEventArg",
        "FocusReasonArg",
        "DragActionArg",
        "KeyEventArg",
        "PointerEventArg",
        "PointerScrollEventArg",
        "PointArg",
        "Point",
        "MenuEntryModel",
        "MenuEntryArg",
        "Coord",
        "Channel",
        "LogicalRect",
        "LogicalPoint",
        "LogicalPosition",
        "LogicalSize",
        "LogicalLength",
        "MouseEvent",
        "OnceBox",
    ]
    .iter()
    .chain(public_exported_types.iter())
    .map(|x| x.to_string())
    .collect();

    let mut crate_dir = root_dir.to_owned();
    crate_dir.extend(["internal", "core"].iter());

    ensure_cargo_rerun_for_crate(&crate_dir, dependencies)?;

    let mut string_config = config.clone();
    string_config.export.exclude = vec!["SharedString".into(), "StyledText".into()];
    string_config.export.body.insert(
        "Slice".to_owned(),
        "    const T &operator[](int i) const { return ptr[i]; }".to_owned(),
    );
    cbindgen::Builder::new()
        .with_config(string_config)
        .with_src(crate_dir.join("string.rs"))
        .with_src(crate_dir.join("styled_text.rs"))
        .with_src(crate_dir.join("slice.rs"))
        .with_src(crate_dir.join("debug_info.rs"))
        .with_after_include("namespace slint { struct SharedString; struct StyledText; }")
        .generate()
        .context("Unable to generate bindings for slint_string_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_string_internal.h"))?;

    cbindgen::Builder::new()
        .with_config(config.clone())
        .with_src(crate_dir.join("sharedvector.rs"))
        .with_after_include("namespace slint { template<typename T> struct SharedVector; }")
        .generate()
        .context("Unable to generate bindings for slint_sharedvector_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_sharedvector_internal.h"))?;

    let mut properties_config = config.clone();
    properties_config.export.exclude.clear();
    properties_config.structure.derive_eq = true;
    properties_config.structure.derive_neq = true;
    properties_config.export.include.push("StateInfo".into());
    private_exported_types.extend(properties_config.export.include.iter().cloned());
    cbindgen::Builder::new()
        .with_config(properties_config)
        .with_src(crate_dir.join("properties.rs"))
        .with_src(crate_dir.join("properties/ffi.rs"))
        .with_src(crate_dir.join("callbacks.rs"))
        .with_after_include("namespace slint { class Color; class Brush; }")
        .generate()
        .context("Unable to generate bindings for slint_properties_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_properties_internal.h"))?;

    // slint_timer_internal.h:
    let timer_config = {
        let mut tmp = config.clone();
        tmp.export.include = [
            "TimerMode",
            "slint_timer_start",
            "slint_timer_singleshot",
            "slint_timer_destroy",
            "slint_timer_stop",
            "slint_timer_restart",
            "slint_timer_running",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        tmp
    };
    config.export.exclude.extend(timer_config.export.include.iter().cloned());
    cbindgen::Builder::new()
        .with_config(timer_config)
        .with_src(crate_dir.join("timers.rs"))
        .generate()
        .context("Unable to generate bindings for slint_timer_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_timer_internal.h"))?;

    for (rust_types, internal_header, prelude) in [
        (
            vec![
                "ImageInner",
                "Image",
                "ImageCacheKey",
                "Size",
                "slint_image_size",
                "slint_image_path",
                "slint_image_load_from_path",
                "slint_image_load_from_embedded_data",
                "slint_image_load_from_data",
                "slint_image_from_embedded_textures",
                "slint_image_compare_equal",
                "slint_image_set_nine_slice_edges",
                "slint_image_to_rgb8",
                "slint_image_to_rgba8",
                "slint_image_to_rgba8_premultiplied",
                "SharedPixelBuffer",
                "SharedImageBuffer",
                "StaticTextures",
                "BorrowedOpenGLTextureOrigin",
                "PhysicalRegion",
                "PHYSICAL_REGION_MAX_SIZE",
            ],
            "slint_image_internal.h",
            "#include \"private/slint_color.h\"\nnamespace slint::cbindgen_private { struct ParsedSVG{}; struct HTMLImage{}; struct AnimatedImage{}; struct PhysicalPx; struct StaticStorage; using namespace vtable; namespace types{ struct NineSliceImage{}; using slint::Rgb565Pixel; using slint::Gray8Pixel; } }",
        ),
        (
            vec!["Color", "slint_color_brighter", "slint_color_darker",
            "slint_color_transparentize",
            "slint_color_with_alpha",
            "slint_color_from_hsva",
            "slint_color_from_oklch",
            "slint_color_from_string",],
            "slint_color_internal.h",
            "#include \"private/slint_string.h\"",
        ),
        (
            vec!["PathData", "PathElement", "slint_new_path_elements", "slint_new_path_events", "Point"],
            "slint_pathdata_internal.h",
            "#include \"private/slint_sharedvector.h\"\n#include \"private/slint_point.h\"",
        ),
        (
            vec!["Brush", "LinearGradient", "GradientStop", "RadialGradient", "ConicGradientBrush",
                  "GradientColorSpace", "slint_conic_gradient_normalize_stops",
                  "slint_conic_gradient_apply_rotation", "slint_brush_compare_equal",
                  "RADIAL_GRADIENT_DEFAULT_RADIUS", "RADIAL_GRADIENT_SHAPE_CIRCLE",
                  "RADIAL_GRADIENT_SHAPE_ELLIPSE", "LINEAR_GRADIENT_HEADER",
                  "RADIAL_GRADIENT_HEADER", "CONIC_GRADIENT_HEADER"],
            "slint_brush_internal.h",
            "",
        ),
        (
            vec![
                "DataTransferOpaque",
                "slint_data_transfer_init_default",
                "slint_data_transfer_drop",
                "slint_data_transfer_clone",
                "slint_data_transfer_eq",
                "slint_data_transfer_set_plain_text",
                "slint_data_transfer_set_image",
                "slint_data_transfer_set_file_paths",
                "slint_data_transfer_has_plain_text",
                "slint_data_transfer_has_image",
                "slint_data_transfer_has_file_paths",
                "slint_data_transfer_is_empty",
                "slint_data_transfer_plain_text",
                "slint_data_transfer_image",
                "slint_data_transfer_file_paths",
                "slint_data_transfer_set_user_data",
                "slint_data_transfer_user_data",
                "slint_data_transfer_clear_user_data",
            ],
            "slint_data_transfer_internal.h",
            "#include \"private/slint_sharedvector.h\"\n\
            #ifndef SLINT_FEATURE_FREESTANDING\n\
            #    include <filesystem>\n\
            #endif\n\
            namespace slint { struct DataTransfer; struct SharedString; }\n\
            namespace slint::cbindgen_private::types {\n\
            #ifndef SLINT_FEATURE_FREESTANDING\n\
            using PathValueType = std::filesystem::path::value_type;\n\
            // The Rust side uses u16 path units on Windows and u8 elsewhere.\n\
            #    ifdef _WIN32\n\
            static_assert(sizeof(PathValueType) == 2);\n\
            #    else\n\
            static_assert(sizeof(PathValueType) == 1);\n\
            #    endif\n\
            #else\n\
            using PathValueType = uint8_t;\n\
            #endif\n\
            }",
        ),
        (
            vec!["BackendMouseEvent", "TouchPhase"],
            "slint_events_internal.h",
            "#include \"private/slint_point.h\"
            #include \"private/slint_builtin_structs_internal.h\"
            namespace slint::cbindgen_private {
                struct Rect;
                using LogicalRect = Rect;
                using LogicalPoint = Point2D<float>;
                using LogicalLength = float;
            }",
        ),
        (
            vec!["Keys", "KeysInner", "slint_keys", "slint_keys_from_parts", "slint_keys_to_parts"],
            "slint_keys_internal.h",
            "#include \"private/slint_builtin_structs.h\"\n\
            namespace slint::cbindgen_private::types {\n\
                using KeyboardModifiers = ::slint::language::KeyboardModifiers;\n\
            }"
        ),

    ]
    .iter()
    {
        let mut special_config = config.clone();
        special_config.export.include = rust_types.iter().map(|s| s.to_string()).collect();
        special_config.export.exclude = [
            "slint_keys_debug_string",
            "slint_keys",
            "slint_keys_from_parts",
            "slint_keys_to_parts",
            "slint_visit_item_tree",
            "slint_windowrc_drop",
            "slint_windowrc_clone",
            "slint_windowrc_ensure_tree_instantiated",
            "slint_windowrc_show",
            "slint_windowrc_hide",
            "slint_windowrc_is_visible",
            "slint_windowrc_backend_name",
            "slint_windowrc_renderer_name",
            "slint_windowrc_get_scale_factor",
            "slint_windowrc_set_const_scale_factor",
            "slint_windowrc_get_text_input_focused",
            "slint_windowrc_set_text_input_focused",
            "slint_windowrc_get_text_input_type",
            "slint_windowrc_get_text_input_method_hints",
            "slint_windowrc_set_focus_item",
            "slint_windowrc_set_component",
            "slint_windowrc_show_popup",
            "slint_windowrc_close_popup",
            "slint_windowrc_create_child_window_adapter",
            "slint_windowrc_set_rendering_notifier",
            "slint_windowrc_request_redraw",
            "slint_windowrc_on_close_requested",
            "slint_windowrc_position",
            "slint_windowrc_set_logical_position",
            "slint_windowrc_set_physical_position",
            "slint_windowrc_size",
            "slint_windowrc_set_logical_size",
            "slint_windowrc_set_physical_size",
            "slint_windowrc_supports_native_menu_bar",
            "slint_windowrc_setup_native_menu_bar",
            "slint_windowrc_setup_menu_bar_shortcuts",
            "slint_windowrc_show_native_popup_menu",
            "slint_windowrc_resolved_default_font_size",
            "slint_windowrc_dispatch_pointer_event",
            "slint_windowrc_dispatch_key_event",
            "slint_windowrc_dispatch_event",
            "slint_windowrc_set_fullscreen",
            "slint_windowrc_set_minimized",
            "slint_windowrc_set_maximized",
            "slint_windowrc_is_fullscreen",
            "slint_windowrc_is_minimized",
            "slint_windowrc_is_maximized",
            "slint_windowrc_set_always_on_top",
            "slint_windowrc_is_always_on_top",
            "slint_windowrc_take_snapshot",
            "slint_windowrc_hwnd_win32",
            "slint_windowrc_hinstance_win32",
            "slint_windowrc_wlsurface_wayland",
            "slint_windowrc_wldisplay_wayland",
            "slint_windowrc_nsview_appkit",
            "GradientStop",
            "ConicGradientBrush",
            // Handwritten in private/slint_color.h
            "Rgb565Pixel",
            "Gray8Pixel",
            "GradientColorSpace",
            "slint_conic_gradient_normalize_stops",
            "slint_conic_gradient_apply_rotation",
            "slint_brush_compare_equal",
            "RADIAL_GRADIENT_DEFAULT_RADIUS",
            "RADIAL_GRADIENT_SHAPE_CIRCLE",
            "RADIAL_GRADIENT_SHAPE_ELLIPSE",
            "LINEAR_GRADIENT_HEADER",
            "RADIAL_GRADIENT_HEADER",
            "CONIC_GRADIENT_HEADER",
            "PHYSICAL_REGION_MAX_SIZE",
        ]
        .into_iter()
        .chain(config.export.exclude.iter().map(|s| s.as_str()))
        .filter(|exclusion| !rust_types.iter().any(|inclusion| inclusion == exclusion))
        .map(|s| s.to_string())
        .collect();

        config.export.exclude.extend(rust_types.iter().map(|s| s.to_string()));

        special_config.enumeration = cbindgen::EnumConfig {
            derive_tagged_enum_copy_assignment: true,
            derive_tagged_enum_copy_constructor: true,
            derive_tagged_enum_destructor: true,
            derive_helper_methods: true,
            private_default_tagged_enum_constructor: true,
            ..Default::default()
        };
        special_config.structure.derive_eq = true;
        special_config.structure.derive_neq = true;
        // Put the rust type in a deeper "types" namespace, so the use of same type in for example generated
        // Property<> fields uses the public `slint::Blah` type
        special_config.namespaces =
            Some(vec!["slint".into(), "cbindgen_private".into(), "types".into()]);

        private_exported_types.extend(special_config.export.include.iter().cloned());

        special_config.after_includes = (!prelude.is_empty()).then(|| prelude.to_string());

        cbindgen::Builder::new()
            .with_config(special_config)
            .with_src(crate_dir.join("graphics.rs"))
            .with_src(crate_dir.join("graphics/color.rs"))
            .with_src(crate_dir.join("graphics/path.rs"))
            .with_src(crate_dir.join("graphics/brush.rs"))
            .with_src(crate_dir.join("graphics/image.rs"))
            .with_src(crate_dir.join("graphics/image/cache.rs"))
            .with_src(crate_dir.join("../common/pre_rendered.rs"))
            .with_src(crate_dir.join("../common/gradient_color_space.rs"))
            .with_src(crate_dir.join("data_transfer/ffi.rs"))
            .with_src(crate_dir.join("animations.rs"))
            .with_src(crate_dir.join("input.rs"))
            .with_src(crate_dir.join("items/drag_n_drop.rs"))
            .with_src(crate_dir.join("item_rendering.rs"))
            .with_src(crate_dir.join("window.rs"))
            .with_src(crate_dir.join("../renderers/software/lib.rs"))
            .with_include("private/slint_enums_internal.h")
            .generate()
            .with_context(|| format!("Unable to generate bindings for {internal_header}"))?
            .write_iso_cpp_to_file(&include_dir.join(internal_header))?;
    }

    // Generate a header file with some public API (enums, etc.)
    let mut public_config = config.clone();
    public_config.namespaces = Some(vec!["slint".into()]);
    public_config.export.item_types = vec![cbindgen::ItemType::Enums, cbindgen::ItemType::Structs];
    // Previously included types are now excluded (to avoid duplicates)
    public_config.export.exclude = private_exported_types.into_iter().collect();
    public_config.export.exclude.push("LogicalPosition".into());
    public_config.export.exclude.push("MenuVTable".into());
    public_config.export.include = public_exported_types.into_iter().map(str::to_string).collect();
    public_config.export.body.insert(
        "Rgb8Pixel".to_owned(),
        "/// \\private\nfriend bool operator==(const Rgb8Pixel&, const Rgb8Pixel&) = default;"
            .into(),
    );
    public_config.export.body.insert(
        "Rgba8Pixel".to_owned(),
        "/// \\private\nfriend bool operator==(const Rgba8Pixel&, const Rgba8Pixel&) = default;"
            .into(),
    );

    cbindgen::Builder::new()
        .with_config(public_config)
        .with_src(crate_dir.join("graphics.rs"))
        .with_src(crate_dir.join("window.rs"))
        .with_src(crate_dir.join("api.rs"))
        .with_src(crate_dir.join("model.rs"))
        .with_src(crate_dir.join("graphics/image.rs"))
        .with_src(crate_dir.join("lengths.rs"))
        .with_include("private/slint_string.h")
        .with_after_include(format!(
            r#"
/// This macro expands to the to the numeric value of the major version of Slint you're
/// developing against. For example if you're using version 1.5.2, this macro will expand to 1.
#define SLINT_VERSION_MAJOR {x}
/// This macro expands to the to the numeric value of the minor version of Slint you're
/// developing against. For example if you're using version 1.5.2, this macro will expand to 5.
#define SLINT_VERSION_MINOR {y}
/// This macro expands to the to the numeric value of the patch version of Slint you're
/// developing against. For example if you're using version 1.5.2, this macro will expand to 2.
#define SLINT_VERSION_PATCH {z}
/// This macro expands to the string representation of the version of Slint you're developing against.
/// For example if you're using version 1.5.2, this macro will expand to "1.5.2".
#define SLINT_VERSION_STRING "{x}.{y}.{z}"

{features}
"#,
            x = env!("CARGO_PKG_VERSION_MAJOR"),
            y = env!("CARGO_PKG_VERSION_MINOR"),
            z = env!("CARGO_PKG_VERSION_PATCH"),
            features = enabled_features.defines()
        ))
        .generate()
        .context("Unable to generate bindings for slint_generated_public.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_generated_public.h"))?;

    config.export.body.insert(
        "ItemTreeNode".to_owned(),
        "    constexpr ItemTreeNode(Item_Body x) : item {x} {}
    constexpr ItemTreeNode(DynamicTree_Body x) : dynamic_tree{x} {}"
            .to_owned(),
    );
    config.export.body.insert(
        "CachedRenderingData".to_owned(),
        "    constexpr CachedRenderingData() : cache_index{}, cache_generation{} {}".to_owned(),
    );
    config.export.body.insert(
        "EasingCurve".to_owned(),
        "    constexpr EasingCurve(EasingCurve::Tag tag = Tag::Linear, float a = 0, float b = 0, float c = 1, float d = 1) : tag(tag), cubic_bezier{{a,b,c,d}} { if (tag == Tag::Spring) { spring._0 = a; } }".into()
    );
    config.export.body.insert(
        "LayoutInfo".to_owned(),
        "    inline LayoutInfo merge(const LayoutInfo &other) const;
    friend inline LayoutInfo operator+(const LayoutInfo &a, const LayoutInfo &b) { return a.merge(b); }
    friend bool operator==(const LayoutInfo&, const LayoutInfo&) = default;".into(),
    );
    config.export.body.insert(
        "WindowEvent".to_owned(),
        "/* Some members of the WindowEvent enum have destructors (with SharedString), but thankfully we don't use these so we can have an empty constructor */
    ~WindowEvent() {}"
            .into(),
    );
    // cbindgen only derives the special member functions and equality for tagged enums in the
    // separate special-config pass, not for the types generated here, so they are provided by
    // hand. The `CustomMouseCursor` variant holds a non-trivial `Image`, so the active union
    // member must be copied, compared and destroyed according to the tag.
    config.export.body.insert(
        "MouseCursorInner".to_owned(),
        "    constexpr MouseCursorInner() : tag(Tag::BuiltIn), built_in{} {}
    explicit MouseCursorInner(BuiltInMouseCursor cursor) : tag(Tag::BuiltIn), built_in{cursor} {}
    explicit MouseCursorInner(Image image, int hotspot_x, int hotspot_y) : tag(Tag::CustomMouseCursor), custom_mouse_cursor{image, hotspot_x, hotspot_y} {}
    MouseCursorInner(const MouseCursorInner &other) : tag(other.tag) {
        switch (tag) {
            case Tag::BuiltIn: new (&built_in) BuiltIn_Body(other.built_in); break;
            case Tag::CustomMouseCursor: new (&custom_mouse_cursor) CustomMouseCursor_Body(other.custom_mouse_cursor); break;
        }
    }
    MouseCursorInner &operator=(const MouseCursorInner &other) {
        if (this != &other) {
            this->~MouseCursorInner();
            new (this) MouseCursorInner(other);
        }
        return *this;
    }
    ~MouseCursorInner() {
        if (tag == Tag::CustomMouseCursor) {
            custom_mouse_cursor.~CustomMouseCursor_Body();
        }
    }
    bool operator==(const MouseCursorInner &other) const {
        if (tag != other.tag) {
            return false;
        }
        switch (tag) {
            case Tag::BuiltIn:
                return built_in._0 == other.built_in._0;
            case Tag::CustomMouseCursor:
                return custom_mouse_cursor.image == other.custom_mouse_cursor.image
                    && custom_mouse_cursor.hotspot_x == other.custom_mouse_cursor.hotspot_x
                    && custom_mouse_cursor.hotspot_y == other.custom_mouse_cursor.hotspot_y;
        }
        return false;
    }
        ".into()
    );

    cbindgen::Builder::new()
        .with_config(config)
        .with_src(crate_dir.join("lib.rs"))
        .with_src(crate_dir.join("../common/bitmapfont.rs"))
        .with_include("private/slint_config.h")
        .with_include("private/vtable.h")
        .with_include("private/slint_string.h")
        .with_include("private/slint_sharedvector.h")
        .with_include("private/slint_keys.h")
        .with_include("private/slint_properties.h")
        .with_include("private/slint_callbacks.h")
        .with_include("private/slint_color.h")
        .with_include("private/slint_image.h")
        .with_include("private/slint_pathdata.h")
        .with_include("private/slint_brush.h")
        .with_include("private/slint_generated_public.h")
        .with_include("private/slint_enums_internal.h")
        .with_include("private/slint_point.h")
        .with_include("private/slint_timer.h")
        .with_include("private/slint_builtin_structs_internal.h")
        .with_include("private/slint_events_internal.h")
        .with_include("private/slint_data_transfer_internal.h")
        .with_include("private/slint_data_transfer.h")
        .with_after_include(
            r#"
namespace slint {
    namespace private_api { class WindowAdapterRc; }
    namespace cbindgen_private {
        using slint::private_api::WindowAdapterRc;
        using namespace vtable;
        using private_api::Property;
        using private_api::PropertyTracker;
        using private_api::PathData;
        using private_api::Point;
        struct ItemTreeVTable;
        struct ItemVTable;
        struct SlintContext;
        using types::IntRect;
        using types::Size;
        using types::BackendMouseEvent;
        struct MouseEvent;

        template<typename T> struct Option;
        // This specialization provides a concrete C++ type for Option types
        template<typename T>
        struct Option<T *> {
            T *ptr = nullptr;
            Option() noexcept = default;
            Option(T *p) noexcept : ptr(p) {}
        };

        // See OnceBox in internal/core/once_box.rs
        template<typename T>
        struct OnceBox {
            // Points at Rust's OnceBoxAlloc<T>, not at a T: only null-check it and pass it to slint_once_box_drop
            Option<T *> alloc;
            OnceBox() noexcept = default;
            OnceBox(const OnceBox &) = delete;
            OnceBox &operator=(const OnceBox &) = delete;
            ~OnceBox();
        };
    }
    template<typename ModelData> class Model;
}"#,
        )
        .with_trailer(gen_item_declarations(&items))
        .generate()
        .context("Unable to generate bindings for slint_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_internal.h"))?;

    Ok(())
}

fn gen_backend_qt(
    root_dir: &Path,
    include_dir: &Path,
    dependencies: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    let mut config = default_config();

    let items = [
        "NativeButton",
        "NativeSpinBox",
        "NativeCheckBox",
        "NativeSlider",
        "NativeProgressIndicator",
        "NativeGroupBox",
        "NativeLineEdit",
        "NativeScrollView",
        "NativeStandardListViewItem",
        "NativeTableHeaderSection",
        "NativeComboBox",
        "NativeComboBoxPopup",
        "NativeTabWidget",
        "NativeTab",
        "NativeStyleMetrics",
        "NativePalette",
    ];

    config.export.include = items.iter().map(|x| x.to_string()).collect();
    config.export.exclude = vec!["FloatArg".into(), "IntArg".into()];

    config.export.body.insert(
        "NativeStyleMetrics".to_owned(),
        "    inline explicit NativeStyleMetrics(void* = nullptr); inline ~NativeStyleMetrics();"
            .to_owned(),
    );

    config.export.body.insert(
        "NativePalette".to_owned(),
        "    inline explicit NativePalette(void* = nullptr); inline ~NativePalette();".to_owned(),
    );

    let mut crate_dir = root_dir.to_owned();
    crate_dir.extend(["internal", "backends", "qt"].iter());

    ensure_cargo_rerun_for_crate(&crate_dir, dependencies)?;

    cbindgen::Builder::new()
        .with_config(config)
        .with_crate(crate_dir)
        .with_include("private/slint_internal.h")
        .with_after_include(
            r"
            namespace slint::cbindgen_private {
                // HACK ALERT: This struct declaration is duplicated in internal/backend/qt/qt_widgets.rs - keep in sync.
                struct SlintTypeErasedWidget
                {
                    virtual ~SlintTypeErasedWidget() = 0;
                    SlintTypeErasedWidget(const SlintTypeErasedWidget&) = delete;
                    SlintTypeErasedWidget& operator=(const SlintTypeErasedWidget&) = delete;

                    virtual void *qwidget() const = 0;
                };
                using SlintTypeErasedWidgetPtr = std::unique_ptr<SlintTypeErasedWidget>;
            }
            ",
        )
        .with_trailer(gen_item_declarations(&items))
        .generate()
        .context("Unable to generate bindings for slint_qt_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_qt_internal.h"))?;

    Ok(())
}

fn gen_testing(
    root_dir: &Path,
    include_dir: &Path,
    dependencies: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    let config = default_config();

    let mut crate_dir = root_dir.to_owned();
    crate_dir.extend(["internal", "backends", "testing"].iter());

    ensure_cargo_rerun_for_crate(&crate_dir, dependencies)?;

    cbindgen::Builder::new()
        .with_config(config)
        .with_crate(crate_dir)
        .generate()
        .context("Unable to generate bindings for slint_testing_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_testing_internal.h"))?;

    Ok(())
}

fn gen_platform(
    root_dir: &Path,
    include_dir: &Path,
    dependencies: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    let config = default_config();
    let mut crate_dir = root_dir.to_owned();
    crate_dir.extend(["api", "cpp"].iter());

    ensure_cargo_rerun_for_crate(&crate_dir, dependencies)?;

    cbindgen::Builder::new()
        .with_config(config)
        .with_crate(crate_dir)
        .with_include("private/slint_image_internal.h")
        .with_include("private/slint_internal.h")
        .with_after_include(
            r"
namespace slint { struct Rgb565Pixel; }
namespace slint::cbindgen_private {
    struct WindowProperties; using slint::Rgb565Pixel;
    using slint::cbindgen_private::types::TexturePixelFormat;
    struct DrawTextureArgs;
    struct DrawRectangleArgs;
    using types::PhysicalRegion;
}
",
        )
        .generate()
        .context("Unable to generate bindings for slint_platform_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_platform_internal.h"))?;

    Ok(())
}

fn gen_interpreter(
    root_dir: &Path,
    include_dir: &Path,
    dependencies: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    let mut config = default_config();
    config.export.exclude = IntoIterator::into_iter([
        "Value",
        "ValueType",
        "PropertyDescriptor",
        "Diagnostic",
        "PropertyDescriptor",
        "Box",
        "LiveReloadingComponentInner",
        // Opaque on the C++ side: slint-interpreter.h defines the struct
        // itself, and the interpreter's `Instance` fields must not leak.
        "Instance",
        "ComponentInstanceInner",
    ])
    .map(String::from)
    .collect();
    // `ComponentInstance.inner` wraps the instance VRc; spell the field
    // with the VRc type the C++ side expects.
    config
        .export
        .rename
        .insert("ComponentInstanceInner".into(), "VRc<ItemTreeVTable, Instance>".into());
    let mut crate_dir = root_dir.to_owned();

    crate_dir.extend(["internal", "interpreter"].iter());
    ensure_cargo_rerun_for_crate(&crate_dir, dependencies)?;

    // Generate a header file with some public API (enums, etc.)
    let mut public_config = config.clone();
    public_config.namespaces = Some(vec!["slint".into(), "interpreter".into()]);
    public_config.export.item_types = vec![cbindgen::ItemType::Enums, cbindgen::ItemType::Structs];

    public_config.export.exclude = IntoIterator::into_iter([
        "ComponentCompilerOpaque",
        "ComponentDefinitionOpaque",
        "ModelAdaptorVTable",
        "StructIteratorOpaque",
        "ComponentInstance",
        "StructIteratorResult",
        "Value",
        "StructOpaque",
        "ModelNotifyOpaque",
        "FileLoaderResult",
    ])
    .map(String::from)
    .collect();

    cbindgen::Builder::new()
        .with_config(public_config)
        .with_crate(crate_dir.clone())
        .generate()
        .context("Unable to generate bindings for slint_interpreter_generated_public.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_interpreter_generated_public.h"))?;

    let mut live_preview_dir = root_dir.to_owned();
    live_preview_dir.extend(["internal", "live-preview"].iter());
    ensure_cargo_rerun_for_crate(&live_preview_dir, dependencies)?;

    cbindgen::Builder::new()
        .with_config(config)
        .with_crate(crate_dir)
        .with_src(live_preview_dir.join("live_component.rs"))
        .with_include("private/slint_internal.h")
        .with_include("private/slint_interpreter_generated_public.h")
        .with_after_include(
            r"
            namespace slint::cbindgen_private {
                struct Value;
                using slint::interpreter::ValueType;
                using slint::interpreter::PropertyDescriptor;
                using slint::interpreter::Diagnostic;
                using types::PathValueType;
                struct LiveReloadingComponentInner;
                struct Instance;
                template <typename T> using Box = T*;
            }",
        )
        .generate()
        .context("Unable to generate bindings for slint_interpreter_internal.h")?
        .write_iso_cpp_to_file(&include_dir.join("slint_interpreter_internal.h"))?;

    Ok(())
}

macro_rules! declare_features {
    ($($f:ident)+) => {
        #[derive(Clone, Copy)]
        pub struct EnabledFeatures {
            $(pub $f: bool,)*
        }
        impl EnabledFeatures {
            /// Generate the `#define`
            pub fn defines(self) -> String {
                let mut defines = String::new();
                $(
                    if self.$f {
                        defines = format!("{defines}///This macro is defined when Slint was configured with the SLINT_FEATURE_{0} flag enabled\n#define SLINT_FEATURE_{0}\n", stringify!($f).to_ascii_uppercase());
                    };
                )*
                defines
            }

            /// Get the feature from the environment variable set by cargo when building running the slint-cpp's build script
            #[allow(unused)]
            pub fn from_env() -> Self {
                Self {
                    $(
                        $f: std::env::var(format!("CARGO_FEATURE_{}", stringify!($f).to_ascii_uppercase())).is_ok(),
                    )*
                }
            }

            #[allow(unused)]
            pub fn all() -> Self {
                Self { $($f: true,)* }
            }
        }
    };
}

declare_features! {
    interpreter
    live_preview
    testing
    backend_qt
    backend_winit
    backend_winit_x11
    backend_winit_wayland
    backend_linuxkms
    backend_linuxkms_libseat
    backend_linuxkms_libinput
    backend_linuxkms_libinput_mouse_touch
    renderer_femtovg
    renderer_skia
    renderer_skia_opengl
    renderer_skia_software
    renderer_skia_vulkan
    renderer_software
    gettext
    image_pixel_format_rgb565
    image_pixel_format_gray8
    accessibility
    system_testing
    mcp
    freestanding
    experimental
}

/// Generate the headers.
/// `root_dir` is the root directory of the slint git repo
/// `out_dir` is the output directory
/// Returns the list of all paths that contain dependencies to the generated output. If you call this
/// function from build.rs, feed each entry to stdout prefixed with `cargo:rerun-if-changed=`.
pub fn gen_all(
    root_dir: &Path,
    out_dir: &Path,
    enabled_features: EnabledFeatures,
) -> anyhow::Result<Vec<PathBuf>> {
    proc_macro2::fallback::force(); // avoid a abort if panic=abort is set
    let gen_dir = out_dir.join("private");
    std::fs::create_dir_all(&gen_dir).context("Could not create the include directory")?;
    let mut deps = Vec::new();
    enums(&gen_dir)?;
    builtin_structs(&gen_dir)?;
    builtin_functions(&gen_dir)?;
    gen_corelib(root_dir, &gen_dir, &mut deps, enabled_features)?;
    gen_backend_qt(root_dir, &gen_dir, &mut deps)?;
    gen_platform(root_dir, &gen_dir, &mut deps)?;
    if enabled_features.testing {
        gen_testing(root_dir, &gen_dir, &mut deps)?;
    }
    if enabled_features.interpreter {
        gen_interpreter(root_dir, &gen_dir, &mut deps)?;
    }
    if enabled_features.live_preview {
        live_preview_enums(&gen_dir)?;
    }
    Ok(deps)
}
