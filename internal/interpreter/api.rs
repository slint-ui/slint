// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore theproperty underscoresanddashespreserved xreadonly
#[cfg(feature = "std")]
use crate::component::AnimationMode;
use crate::prelude::*;
#[cfg(test)]
use alloc::sync::Arc;
use core::future::Future;
use core::time::Duration;
use i_slint_compiler::langtype::Type as LangType;
#[cfg(any(feature = "std", feature = "internal"))]
use i_slint_compiler::source_path::SourcePath;
use i_slint_core::Coord;
use i_slint_core::component_factory::ComponentFactory;
#[cfg(feature = "internal")]
use i_slint_core::component_factory::FactoryContext;
use i_slint_core::graphics::PathData;
use i_slint_core::graphics::euclid::approxeq::ApproxEq as _;
use i_slint_core::items::*;
use i_slint_core::model::{Model, ModelExt, ModelRc};
use i_slint_core::styled_text::StyledText;
#[cfg(feature = "internal")]
use i_slint_core::window::WindowInner;
#[cfg(feature = "std")]
use std::path::{Path, PathBuf};

#[cfg(feature = "std")]
#[doc(inline)]
pub use i_slint_compiler::diagnostics::{Diagnostic, DiagnosticLevel};

pub use i_slint_backend_selector::api::*;
pub use i_slint_core::api::*;

/// Argument of [`Compiler::set_default_translation_context()`]
///
#[cfg(feature = "std")]
pub use i_slint_compiler::DefaultTranslationContext;

#[doc(hidden)]
#[cfg(all(feature = "internal", feature = "internal-mcu-interpreter"))]
pub use crate::static_resources::LoadedResource;

/// This enum represents the different public variants of the [`Value`] enum, without
/// the contained values.
#[derive(Debug, Copy, Clone, PartialEq)]
#[repr(i8)]
#[non_exhaustive]
pub enum ValueType {
    /// The variant that expresses the non-type. This is the default.
    Void,
    /// An `int` or a `float` (this is also used for unit based type such as `length` or `angle`)
    Number,
    /// Correspond to the `string` type in .slint
    String,
    /// Correspond to the `bool` type in .slint
    Bool,
    /// A model (that includes array in .slint)
    Model,
    /// An object
    Struct,
    /// Correspond to `brush` or `color` type in .slint.  For color, this is then a [`Brush::SolidColor`]
    Brush,
    /// Correspond to `image` type in .slint.
    Image,
    /// The type is not a public type but something internal.
    #[doc(hidden)]
    Other = -1,
}

impl From<LangType> for ValueType {
    fn from(ty: LangType) -> Self {
        match ty {
            LangType::Float32
            | LangType::Int32
            | LangType::Duration
            | LangType::Angle
            | LangType::PhysicalLength
            | LangType::LogicalLength
            | LangType::Percent
            | LangType::UnitProduct(_) => Self::Number,
            LangType::String => Self::String,
            LangType::Color => Self::Brush,
            LangType::Brush => Self::Brush,
            LangType::Array(_) => Self::Model,
            LangType::Bool => Self::Bool,
            LangType::Struct { .. } => Self::Struct,
            LangType::Void => Self::Void,
            LangType::Image => Self::Image,
            _ => Self::Other,
        }
    }
}

/// This is a dynamically typed value used in the Slint interpreter.
/// It can hold a value of different types, and you should use the
/// [`From`] or [`TryFrom`] traits to access the value.
///
/// ```
/// # use slint_interpreter::*;
/// use core::convert::TryInto;
/// // create a value containing an integer
/// let v = Value::from(100u32);
/// assert_eq!(v.try_into(), Ok(100u32));
/// ```
#[derive(Clone, Default)]
#[non_exhaustive]
#[repr(u8)]
pub enum Value {
    /// There is nothing in this value. That's the default.
    /// For example, a function that does not return a result would return a Value::Void
    #[default]
    Void = 0,
    /// An `int` or a `float` (this is also used for unit based type such as `length` or `angle`)
    Number(f64) = 1,
    /// Correspond to the `string` type in .slint
    String(SharedString) = 2,
    /// Correspond to the `bool` type in .slint
    Bool(bool) = 3,
    /// Correspond to the `image` type in .slint
    Image(Image) = 4,
    /// A model (that includes array in .slint)
    Model(ModelRc<Value>) = 5,
    /// An object
    Struct(Struct) = 6,
    /// Correspond to `brush` or `color` type in .slint.  For color, this is then a [`Brush::SolidColor`]
    Brush(Brush) = 7,
    #[doc(hidden)]
    /// The elements of a path
    PathData(PathData) = 8,
    #[doc(hidden)]
    /// An easing curve
    EasingCurve(i_slint_core::animations::EasingCurve) = 9,
    #[doc(hidden)]
    /// An enumeration, like `TextHorizontalAlignment::align_center`, represented by `("TextHorizontalAlignment", "align_center")`.
    /// FIXME: consider representing that with a number?
    EnumerationValue(String, String) = 10,
    #[doc(hidden)]
    ArrayOfCoord(SharedVector<Coord>) = 11,
    #[doc(hidden)]
    /// Correspond to the `component-factory` type in .slint
    ComponentFactory(ComponentFactory) = 12,
    #[doc(hidden)] // make visible when we make StyledText public
    /// Correspond to the `styled-text` type in .slint
    StyledText(StyledText) = 13,
    #[doc(hidden)]
    ArrayOfU16(SharedVector<u16>) = 14,
    /// Correspond to the `keys` type in .slint
    Keys(Keys) = 15,
    /// Correspond to the `data-transfer` type in .slint
    DataTransfer(DataTransfer) = 16,
    #[doc(hidden)]
    /// A mouse cursor.
    MouseCursorInner(i_slint_core::cursor::MouseCursorInner) = 17,
}

impl Value {
    /// Returns the type variant that this value holds without the containing value.
    pub fn value_type(&self) -> ValueType {
        match self {
            Value::Void => ValueType::Void,
            Value::Number(_) => ValueType::Number,
            Value::String(_) => ValueType::String,
            Value::Bool(_) => ValueType::Bool,
            Value::Model(_) => ValueType::Model,
            Value::Struct(_) => ValueType::Struct,
            Value::Brush(_) => ValueType::Brush,
            Value::Image(_) => ValueType::Image,
            _ => ValueType::Other,
        }
    }
}

impl i_slint_core::rtti::ValueType for Value {}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match self {
            Value::Void => matches!(other, Value::Void),
            Value::Number(lhs) => matches!(other, Value::Number(rhs) if lhs.approx_eq(rhs)),
            Value::String(lhs) => matches!(other, Value::String(rhs) if lhs == rhs),
            Value::Bool(lhs) => matches!(other, Value::Bool(rhs) if lhs == rhs),
            Value::Image(lhs) => matches!(other, Value::Image(rhs) if lhs == rhs),
            Value::Model(lhs) => {
                if let Value::Model(rhs) = other {
                    lhs == rhs
                } else {
                    false
                }
            }
            Value::Struct(lhs) => matches!(other, Value::Struct(rhs) if lhs == rhs),
            Value::Brush(lhs) => matches!(other, Value::Brush(rhs) if lhs == rhs),
            Value::PathData(lhs) => matches!(other, Value::PathData(rhs) if lhs == rhs),
            Value::EasingCurve(lhs) => matches!(other, Value::EasingCurve(rhs) if lhs == rhs),
            Value::EnumerationValue(lhs_name, lhs_value) => {
                matches!(other, Value::EnumerationValue(rhs_name, rhs_value) if lhs_name == rhs_name && lhs_value == rhs_value)
            }
            Value::ArrayOfCoord(lhs) => matches!(other, Value::ArrayOfCoord(rhs) if lhs == rhs),
            Value::ArrayOfU16(lhs) => matches!(other, Value::ArrayOfU16(rhs) if lhs == rhs),
            Value::ComponentFactory(lhs) => {
                matches!(other, Value::ComponentFactory(rhs) if lhs == rhs)
            }
            Value::StyledText(lhs) => {
                matches!(other, Value::StyledText(rhs) if lhs == rhs)
            }
            Value::Keys(lhs) => {
                matches!(other, Value::Keys(rhs) if lhs == rhs)
            }
            Value::DataTransfer(lhs) => {
                matches!(other, Value::DataTransfer(rhs) if lhs == rhs)
            }
            Value::MouseCursorInner(lhs) => {
                matches!(other, Value::MouseCursorInner(rhs) if lhs == rhs)
            }
        }
    }
}

impl core::fmt::Debug for Value {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Value::Void => write!(f, "Value::Void"),
            Value::Number(n) => write!(f, "Value::Number({n:?})"),
            Value::String(s) => write!(f, "Value::String({s:?})"),
            Value::Bool(b) => write!(f, "Value::Bool({b:?})"),
            Value::Image(i) => write!(f, "Value::Image({i:?})"),
            Value::Model(m) => {
                write!(f, "Value::Model(")?;
                f.debug_list().entries(m.iter()).finish()?;
                write!(f, "])")
            }
            Value::Struct(s) => write!(f, "Value::Struct({s:?})"),
            Value::Brush(b) => write!(f, "Value::Brush({b:?})"),
            Value::PathData(e) => write!(f, "Value::PathElements({e:?})"),
            Value::EasingCurve(c) => write!(f, "Value::EasingCurve({c:?})"),
            Value::EnumerationValue(n, v) => write!(f, "Value::EnumerationValue({n:?}, {v:?})"),
            Value::ArrayOfCoord(v) => write!(f, "Value::ArrayOfCoord({v:?})"),
            Value::ComponentFactory(factory) => write!(f, "Value::ComponentFactory({factory:?})"),
            Value::StyledText(text) => write!(f, "Value::StyledText({text:?})"),
            Value::ArrayOfU16(data) => {
                write!(f, "Value::ArrayOfU16({data:?})")
            }
            Value::Keys(ks) => write!(f, "Value::Keys({ks:?})"),
            Value::DataTransfer(cd) => write!(f, "Value::DataTransfer({cd:?})"),
            Value::MouseCursorInner(m) => write!(f, "Value::MouseCursor({m:?})"),
        }
    }
}

/// Helper macro to implement the From / TryFrom for Value
///
/// For example
/// `declare_value_conversion!(Number => [u32, u64, i32, i64, f32, f64] );`
/// means that `Value::Number` can be converted to / from each of the said rust types
///
/// For `Value::Object` mapping to a rust `struct`, one can use [`declare_value_struct_conversion!`]
/// And for `Value::EnumerationValue` which maps to a rust `enum`, one can use [`declare_value_enum_conversion!`]
macro_rules! declare_value_conversion {
    ( $value:ident => [$($ty:ty),*] ) => {
        $(
            impl From<$ty> for Value {
                fn from(v: $ty) -> Self {
                    Value::$value(v as _)
                }
            }
            impl TryFrom<Value> for $ty {
                type Error = Value;
                fn try_from(v: Value) -> Result<$ty, Self::Error> {
                    match v {
                        Value::$value(x) => Ok(x as _),
                        _ => Err(v)
                    }
                }
            }
        )*
    };
}
declare_value_conversion!(Number => [u32, u64, i32, i64, f32, f64, usize, isize] );
declare_value_conversion!(String => [SharedString] );
declare_value_conversion!(Bool => [bool] );
declare_value_conversion!(Image => [Image] );
declare_value_conversion!(Struct => [Struct] );
declare_value_conversion!(Brush => [Brush] );
declare_value_conversion!(PathData => [PathData]);
declare_value_conversion!(EasingCurve => [i_slint_core::animations::EasingCurve]);
declare_value_conversion!(ArrayOfCoord => [SharedVector<Coord>] );
declare_value_conversion!(ComponentFactory => [ComponentFactory] );
declare_value_conversion!(StyledText => [StyledText] );
declare_value_conversion!(ArrayOfU16 => [SharedVector<u16>] );
declare_value_conversion!(Keys => [Keys]);
declare_value_conversion!(DataTransfer => [DataTransfer]);
declare_value_conversion!(MouseCursorInner => [i_slint_core::cursor::MouseCursorInner]);

/// Implement From / TryFrom for Value that convert a `struct` to/from `Value::Struct`
macro_rules! declare_value_struct_conversion {
    (struct $name:path { $($field:ident),* $(, ..$extra:expr)? }) => {
        impl From<$name> for Value {
            fn from($name { $($field),* , .. }: $name) -> Self {
                let mut struct_ = Struct::default();
                $(struct_.set_field(stringify!($field).into(), $field.into());)*
                Value::Struct(struct_)
            }
        }
        impl TryFrom<Value> for $name {
            type Error = ();
            fn try_from(v: Value) -> Result<$name, Self::Error> {
                #[allow(clippy::field_reassign_with_default)]
                match v {
                    Value::Struct(x) => {
                        type Ty = $name;
                        #[allow(unused)]
                        let mut res: Ty = Ty::default();
                        $(let mut res: Ty = $extra;)?
                        $(res.$field = x.get_field(stringify!($field)).ok_or(())?.clone().try_into().map_err(|_|())?;)*
                        Ok(res)
                    }
                    _ => Err(()),
                }
            }
        }
    };
    ($(
        $(#[$struct_attr:meta])*
        $vis:vis struct $Name:ident {
            $( $(#[$field_attr:meta])* $field:ident : $field_type:ty $(= $field_default:expr)?, )*
        }
    )*) => {
        $(
            impl From<$Name> for Value {
                fn from(item: $Name) -> Self {
                    let mut struct_ = Struct::default();
                    $(struct_.set_field(stringify!($field).into(), item.$field.into());)*
                    Value::Struct(struct_)
                }
            }
            impl TryFrom<Value> for $Name {
                type Error = ();
                fn try_from(v: Value) -> Result<$Name, Self::Error> {
                    #[allow(clippy::field_reassign_with_default)]
                    match v {
                        Value::Struct(x) => {
                            type Ty = $Name;
                            #[allow(unused)]
                            let mut res: Ty = Ty::default();
                            // Every field is required and overwritten, so declared field
                            // defaults do not apply to this conversion
                            $(res.$field = x.get_field(stringify!($field)).ok_or(())?.clone().try_into().map_err(|_|())?;)*
                            Ok(res)
                        }
                        _ => Err(()),
                    }
                }
            }
        )*
    };
}

declare_value_struct_conversion!(struct i_slint_core::layout::LayoutInfo { min, max, min_percent, max_percent, preferred, stretch });
declare_value_struct_conversion!(struct i_slint_core::graphics::Point { x, y, ..Default::default()});
declare_value_struct_conversion!(struct i_slint_core::api::LogicalPosition { x, y });
declare_value_struct_conversion!(struct i_slint_core::api::LogicalSize { width, height });
declare_value_struct_conversion!(struct i_slint_core::properties::StateInfo { current_state, previous_state, change_time });

i_slint_common::for_each_builtin_structs!(declare_value_struct_conversion);

/// Implement From / TryFrom for Value that convert an `enum` to/from `Value::EnumerationValue`
///
/// The `enum` must derive `Display` and `FromStr`
/// (can be done with `strum_macros::EnumString`, `strum_macros::Display` derive macro)
macro_rules! declare_value_enum_conversion {
    ($( $(#[$enum_doc:meta])* $vis:vis enum $Name:ident { $($body:tt)* })*) => { $(
        impl From<i_slint_core::items::$Name> for Value {
            fn from(v: i_slint_core::items::$Name) -> Self {
                Value::EnumerationValue(stringify!($Name).to_owned(), v.to_string())
            }
        }
        impl TryFrom<Value> for i_slint_core::items::$Name {
            type Error = ();
            fn try_from(v: Value) -> Result<i_slint_core::items::$Name, ()> {
                use core::str::FromStr;
                match v {
                    Value::EnumerationValue(enumeration, value) => {
                        if enumeration != stringify!($Name) {
                            return Err(());
                        }
                        i_slint_core::items::$Name::from_str(value.as_str()).map_err(|_| ())
                    }
                    _ => Err(()),
                }
            }
        }
    )*};
}

i_slint_common::for_each_enums!(declare_value_enum_conversion);

impl From<i_slint_core::animations::Instant> for Value {
    fn from(value: i_slint_core::animations::Instant) -> Self {
        Value::Number(value.as_millis() as f64)
    }
}
impl TryFrom<Value> for i_slint_core::animations::Instant {
    type Error = ();
    fn try_from(v: Value) -> Result<i_slint_core::animations::Instant, Self::Error> {
        match v {
            Value::Number(x) => Ok(Duration::from_millis(x as u64).into()),
            _ => Err(()),
        }
    }
}

impl From<()> for Value {
    #[inline]
    fn from(_: ()) -> Self {
        Value::Void
    }
}
impl TryFrom<Value> for () {
    type Error = ();
    #[inline]
    fn try_from(_: Value) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl From<Color> for Value {
    #[inline]
    fn from(c: Color) -> Self {
        Value::Brush(Brush::SolidColor(c))
    }
}
impl TryFrom<Value> for Color {
    type Error = Value;
    #[inline]
    fn try_from(v: Value) -> Result<Color, Self::Error> {
        match v {
            Value::Brush(Brush::SolidColor(c)) => Ok(c),
            _ => Err(v),
        }
    }
}

impl From<i_slint_core::lengths::LogicalLength> for Value {
    #[inline]
    fn from(l: i_slint_core::lengths::LogicalLength) -> Self {
        Value::Number(l.get() as _)
    }
}
impl TryFrom<Value> for i_slint_core::lengths::LogicalLength {
    type Error = Value;
    #[inline]
    fn try_from(v: Value) -> Result<i_slint_core::lengths::LogicalLength, Self::Error> {
        match v {
            Value::Number(n) => Ok(i_slint_core::lengths::LogicalLength::new(n as _)),
            _ => Err(v),
        }
    }
}

impl<T: Into<Value> + TryFrom<Value> + 'static> From<ModelRc<T>> for Value {
    fn from(m: ModelRc<T>) -> Self {
        if let Some(v) = <dyn core::any::Any>::downcast_ref::<ModelRc<Value>>(&m) {
            Value::Model(v.clone())
        } else {
            Value::Model(ModelRc::new(crate::value_model::ValueMapModel(m)))
        }
    }
}
impl<T: TryFrom<Value> + Default + 'static> TryFrom<Value> for ModelRc<T> {
    type Error = Value;
    #[inline]
    fn try_from(v: Value) -> Result<ModelRc<T>, Self::Error> {
        match v {
            Value::Model(m) => {
                if let Some(v) = <dyn core::any::Any>::downcast_ref::<ModelRc<T>>(&m) {
                    Ok(v.clone())
                } else if let Some(v) =
                    m.as_any().downcast_ref::<crate::value_model::ValueMapModel<T>>()
                {
                    Ok(v.0.clone())
                } else {
                    Ok(ModelRc::new(m.map(|v| T::try_from(v).unwrap_or_default())))
                }
            }
            _ => Err(v),
        }
    }
}

#[test]
fn value_model_conversion() {
    use i_slint_core::model::*;
    let m = ModelRc::new(VecModel::from_slice(&[Value::Number(42.), Value::Number(12.)]));
    let v = Value::from(m.clone());
    assert_eq!(v, Value::Model(m.clone()));
    let m2: ModelRc<Value> = v.clone().try_into().unwrap();
    assert_eq!(m2, m);

    let int_model: ModelRc<i32> = v.clone().try_into().unwrap();
    assert_eq!(int_model.row_count(), 2);
    assert_eq!(int_model.iter().collect::<Vec<_>>(), vec![42, 12]);

    let Value::Model(m3) = int_model.clone().into() else { panic!("not a model?") };
    assert_eq!(m3.row_count(), 2);
    assert_eq!(m3.iter().collect::<Vec<_>>(), vec![Value::Number(42.), Value::Number(12.)]);

    let str_model: ModelRc<SharedString> = v.clone().try_into().unwrap();
    assert_eq!(str_model.row_count(), 2);
    // Value::Int doesn't convert to string, but since the mapping can't report error, we get the default constructed string
    assert_eq!(str_model.iter().collect::<Vec<_>>(), vec!["", ""]);

    let err: Result<ModelRc<Value>, _> = Value::Bool(true).try_into();
    assert!(err.is_err());

    let model =
        Rc::new(VecModel::<SharedString>::from_iter(["foo".into(), "bar".into(), "baz".into()]));

    let value: Value = ModelRc::from(model.clone()).into();
    let value_model: ModelRc<Value> = value.clone().try_into().unwrap();
    assert_eq!(value_model.row_data(2).unwrap(), Value::String("baz".into()));
    value_model.set_row_data(1, Value::String("qux".into()));
    value_model.set_row_data(0, Value::Bool(true));
    assert_eq!(value_model.row_data(1).unwrap(), Value::String("qux".into()));
    // This is backed by a string model, so changing to bool has no effect
    assert_eq!(value_model.row_data(0).unwrap(), Value::String("foo".into()));

    // The original values are changed
    assert_eq!(model.row_data(1).unwrap(), SharedString::from("qux"));
    assert_eq!(model.row_data(0).unwrap(), SharedString::from("foo"));

    let the_model: ModelRc<SharedString> = value.try_into().unwrap();
    assert_eq!(the_model.row_data(1).unwrap(), SharedString::from("qux"));
    assert_eq!(
        model.as_ref() as *const VecModel<SharedString>,
        the_model.as_any().downcast_ref::<VecModel<SharedString>>().unwrap()
            as *const VecModel<SharedString>
    );
}

pub(crate) fn normalize_identifier(ident: &str) -> SmolStr {
    i_slint_compiler::names::normalize_identifier(ident)
}

/// This type represents a runtime instance of structure in `.slint`.
///
/// This can either be an instance of a name structure introduced
/// with the `struct` keyword in the .slint file, or an anonymous struct
/// written with the `{ key: value, }`  notation.
///
/// It can be constructed with the [`FromIterator`] trait, and converted
/// into or from a [`Value`] with the [`From`], [`TryFrom`] trait
///
///
/// ```
/// # use slint_interpreter::*;
/// use core::convert::TryInto;
/// // Construct a value from a key/value iterator
/// let value : Value = [("foo".into(), 45u32.into()), ("bar".into(), true.into())]
///     .iter().cloned().collect::<Struct>().into();
///
/// // get the properties of a `{ foo: 45, bar: true }`
/// let s : Struct = value.try_into().unwrap();
/// assert_eq!(s.get_field("foo").cloned().unwrap().try_into(), Ok(45u32));
/// ```
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Struct(pub(crate) HashMap<SmolStr, Value>);
impl Struct {
    /// Get the value for a given struct field
    pub fn get_field(&self, name: &str) -> Option<&Value> {
        if i_slint_compiler::names::is_identifier_normalized(name) {
            self.0.get(name)
        } else {
            self.0.get(&*normalize_identifier(name))
        }
    }
    /// Set the value of a given struct field
    pub fn set_field(&mut self, name: String, value: Value) {
        self.0.insert(normalize_identifier(&name), value);
    }

    /// Iterate over all the fields in this struct
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(a, b)| (a.as_str(), b))
    }
}

impl FromIterator<(String, Value)> for Struct {
    fn from_iter<T: IntoIterator<Item = (String, Value)>>(iter: T) -> Self {
        Self(iter.into_iter().map(|(s, v)| (normalize_identifier(&s), v)).collect())
    }
}

#[test]
fn struct_field_name_normalization() {
    let mut s = Struct::default();
    s.set_field("foo_bar".into(), Value::Number(1.));
    // A real field name longer than SmolStr's 23-byte inline limit (25 bytes)
    s.set_field("cross-axis-self-alignment".into(), Value::Number(2.));
    assert_eq!(s.get_field("foo-bar"), Some(&Value::Number(1.)));
    assert_eq!(s.get_field("foo_bar"), Some(&Value::Number(1.)));
    assert_eq!(s.get_field("cross-axis-self-alignment"), Some(&Value::Number(2.)));
    assert_eq!(s.get_field("cross_axis_self_alignment"), Some(&Value::Number(2.)));
}

#[cfg(feature = "std")]
/// ComponentCompiler is deprecated, use [`Compiler`] instead
#[deprecated(note = "Use slint_interpreter::Compiler instead")]
pub struct ComponentCompiler {
    config: i_slint_compiler::CompilerConfiguration,
    overrides: i_slint_compiler::project_file::Overrides,
    diagnostics: Vec<Diagnostic>,
}

#[cfg(feature = "std")]
#[allow(deprecated)]
impl Default for ComponentCompiler {
    fn default() -> Self {
        let mut config = i_slint_compiler::CompilerConfiguration::new(
            i_slint_compiler::generator::OutputFormat::Interpreter,
        );
        config.components_to_generate = i_slint_compiler::ComponentSelection::LastExported;
        Self { config, overrides: Default::default(), diagnostics: Vec::new() }
    }
}

#[cfg(feature = "std")]
#[allow(deprecated)]
impl ComponentCompiler {
    /// Returns a new ComponentCompiler.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allow access to the underlying `CompilerConfiguration`
    ///
    /// This is an internal function without and ABI or API stability guarantees.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn compiler_configuration(
        &mut self,
        _: i_slint_core::InternalToken,
    ) -> &mut i_slint_compiler::CompilerConfiguration {
        &mut self.config
    }

    /// Sets the include paths used for looking up `.slint` imports to the specified vector of paths.
    ///
    /// These paths come before the include paths of the project file.
    pub fn set_include_paths(&mut self, include_paths: Vec<std::path::PathBuf>) {
        self.overrides.project.include_paths = Some(include_paths.clone());
        self.config.include_paths = include_paths;
    }

    /// Returns the include paths the component compiler is currently configured with.
    pub fn include_paths(&self) -> &Vec<std::path::PathBuf> {
        &self.config.include_paths
    }

    /// Sets the library paths used for looking up `@library` imports to the specified map of library names to paths.
    ///
    /// A library here replaces the project file's library of the same name.
    /// The project file's other libraries stay available.
    pub fn set_library_paths(&mut self, library_paths: HashMap<String, PathBuf>) {
        self.overrides.project.library_paths = Some(library_paths.clone());
        self.config.library_paths = library_paths;
    }

    /// Returns the library paths the component compiler is currently configured with.
    pub fn library_paths(&self) -> &HashMap<String, PathBuf> {
        &self.config.library_paths
    }

    /// Sets the style to be used for widgets.
    ///
    /// Use the "material" style as widget style when compiling:
    /// ```rust
    /// use slint_interpreter::{ComponentDefinition, ComponentCompiler, ComponentHandle};
    ///
    /// let mut compiler = ComponentCompiler::default();
    /// compiler.set_style("material".into());
    /// let definition =
    ///     pollster::block_on(compiler.build_from_path("hello.slint"));
    /// ```
    ///
    pub fn set_style(&mut self, style: String) {
        self.overrides.style = Some(style.clone());
        self.config.style = Some(style);
    }

    /// Returns the widget style the compiler is currently using when compiling .slint files.
    pub fn style(&self) -> Option<&String> {
        self.config.style.as_ref()
    }

    /// Selects the edition whose language behavior to use, as its major and minor version,
    /// such as `(1, 19)`.
    ///
    /// This wins over the edition of the project file.
    /// If the edition is older than 1.18 or newer than this version of Slint, compilation fails.
    pub fn set_edition(&mut self, edition: (u32, u32)) {
        self.overrides.project.edition = Some(edition.into());
    }

    /// The domain used for translations
    pub fn set_translation_domain(&mut self, domain: String) {
        self.config.translation_domain = Some(domain);
    }

    /// Sets the callback that will be invoked when loading imported .slint files. The specified
    /// `file_loader_callback` parameter will be called with a canonical file path as argument
    /// and is expected to return a future that, when resolved, provides the source code of the
    /// .slint file to be imported as a string.
    /// If an error is returned, then the build will abort with that error.
    /// If None is returned, it means the normal resolution algorithm will proceed as if the hook
    /// was not in place (i.e: load from the file system following the include paths)
    pub fn set_file_loader(
        &mut self,
        file_loader_fallback: impl Fn(
            &Path,
        )
            -> Pin<Box<dyn Future<Output = Option<std::io::Result<String>>>>>
        + 'static,
    ) {
        #[expect(deprecated)]
        let open_import_callback: i_slint_compiler::OpenImportCallback =
            Rc::new(move |path| file_loader_fallback(&path.to_legacy_path()));
        self.config.open_import_callback = Some(open_import_callback);
    }

    /// Returns the diagnostics that were produced in the last call to [`Self::build_from_path`] or [`Self::build_from_source`].
    pub fn diagnostics(&self) -> &Vec<Diagnostic> {
        &self.diagnostics
    }

    /// Compile a .slint file into a ComponentDefinition
    ///
    /// Returns the compiled `ComponentDefinition` if there were no errors.
    ///
    /// Any diagnostics produced during the compilation, such as warnings or errors, are collected
    /// in this ComponentCompiler and can be retrieved after the call using the [`Self::diagnostics()`]
    /// function. The [`print_diagnostics`] function can be used to display the diagnostics
    /// to the users.
    ///
    /// Diagnostics from previous calls are cleared when calling this function.
    ///
    /// If the path is `"-"`, the file will be read from stdin.
    /// If the path is a project file (`slint-project.json`) or a directory that contains one, Slint loads that project file.
    /// The project file provides the settings not set on this compiler.
    /// It must contain a `main` entry, which specifies the `.slint` file the compiler loads.
    /// A `.slint` file path compiles without loading a project file.
    /// If the extension of the file .rs, the first `slint!` macro from a rust file will be extracted
    ///
    /// This function is `async`, but its future resolves on the first poll,
    /// unless a [`Self::set_file_loader`] callback returns a future that isn't ready yet.
    /// Any executor works, such as `pollster::block_on`.
    pub async fn build_from_path<P: AsRef<Path>>(
        &mut self,
        path: P,
    ) -> Option<ComponentDefinition> {
        let compiler = Compiler {
            config: self.config.clone(),
            overrides: self.overrides.clone(),
            ..Default::default()
        };
        let r = compiler.build_from_path(path).await;
        self.diagnostics = r.diagnostics.into_iter().collect();
        r.components.into_values().next()
    }

    /// Compile some .slint code into a ComponentDefinition
    ///
    /// The `path` argument will be used for diagnostics and to compute relative
    /// paths while importing.
    ///
    /// Any diagnostics produced during the compilation, such as warnings or errors, are collected
    /// in this ComponentCompiler and can be retrieved after the call using the [`Self::diagnostics()`]
    /// function. The [`print_diagnostics`] function can be used to display the diagnostics
    /// to the users.
    ///
    /// Diagnostics from previous calls are cleared when calling this function.
    ///
    /// This function is `async`, but its future resolves on the first poll,
    /// unless a [`Self::set_file_loader`] callback returns a future that isn't ready yet.
    /// Any executor works, such as `pollster::block_on`.
    pub async fn build_from_source(
        &mut self,
        source_code: String,
        path: PathBuf,
    ) -> Option<ComponentDefinition> {
        let compiler = Compiler {
            config: self.config.clone(),
            overrides: self.overrides.clone(),
            ..Default::default()
        };
        let r = compiler.build_from_source(source_code, path).await;
        self.diagnostics = r.diagnostics.into_iter().collect();
        r.components.into_values().next()
    }

    /// Replaces the diagnostics with a single error about the file at `path`.
    #[cfg(feature = "ffi")]
    pub(crate) fn set_error(&mut self, message: &str, path: PathBuf) {
        use i_slint_compiler::diagnostics::{BuildDiagnostics, SourceFileInner, SourceLocation};
        let mut diagnostics = BuildDiagnostics::default();
        diagnostics.push_error_with_span(
            message.into(),
            SourceLocation {
                source_file: Some(SourceFileInner::from_path_only(SourcePath::new(path))),
                span: Default::default(),
            },
        );
        self.diagnostics = diagnostics.into_iter().collect();
    }
}

#[cfg(feature = "std")]
/// This is the entry point of the crate, it can be used to load a `.slint` file and
/// compile it into a [`CompilationResult`].
pub struct Compiler {
    config: i_slint_compiler::CompilerConfiguration,
    overrides: i_slint_compiler::project_file::Overrides,
    project_file_loader: Option<i_slint_compiler::OpenImportCallback>,
    project_root: Option<SourcePath>,
    resource_loader: Option<crate::component::ResourceLoader>,
}

#[cfg(feature = "std")]
impl Default for Compiler {
    fn default() -> Self {
        let config = i_slint_compiler::CompilerConfiguration::new(
            i_slint_compiler::generator::OutputFormat::Interpreter,
        );
        Self {
            config,
            overrides: Default::default(),
            project_file_loader: None,
            project_root: None,
            resource_loader: None,
        }
    }
}

#[cfg(feature = "std")]
impl Compiler {
    /// Returns a new Compiler.
    pub fn new() -> Self {
        Self::default()
    }

    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn set_project_file_loader(
        &mut self,
        file_loader: i_slint_compiler::OpenImportCallback,
        _: i_slint_core::InternalToken,
    ) {
        self.project_file_loader = Some(file_loader);
    }

    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn set_project_root(&mut self, root: Option<SourcePath>, _: i_slint_core::InternalToken) {
        self.project_root = root.map(i_slint_compiler::project_file::normalize_project_root);
    }

    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn set_overrides(
        &mut self,
        overrides: i_slint_compiler::project_file::Overrides,
        _: i_slint_core::InternalToken,
    ) {
        self.overrides = overrides;
    }

    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn set_embed_resources(&mut self, embed_resources: i_slint_compiler::EmbedResourcesKind) {
        self.config.embed_resources = embed_resources;
    }

    /// Allow access to the underlying `CompilerConfiguration`
    ///
    /// This is an internal function without and ABI or API stability guarantees.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn compiler_configuration(
        &mut self,
        _: i_slint_core::InternalToken,
    ) -> &mut i_slint_compiler::CompilerConfiguration {
        &mut self.config
    }

    /// Sets the include paths used for looking up `.slint` imports to the specified vector of paths.
    ///
    /// These paths come before the include paths of the project file.
    pub fn set_include_paths(&mut self, include_paths: Vec<std::path::PathBuf>) {
        self.overrides.project.include_paths = Some(include_paths);
    }

    /// Returns the include paths the component compiler is currently configured with.
    pub fn include_paths(&self) -> &Vec<std::path::PathBuf> {
        self.overrides.project.include_paths.as_ref().unwrap_or(&self.config.include_paths)
    }

    /// Sets the library paths used for looking up `@library` imports to the specified map of library names to paths.
    ///
    /// A library here replaces the project file's library of the same name.
    /// The project file's other libraries stay available.
    pub fn set_library_paths(&mut self, library_paths: HashMap<String, PathBuf>) {
        self.overrides.project.library_paths = Some(library_paths);
    }

    /// Returns the library paths the component compiler is currently configured with.
    pub fn library_paths(&self) -> &HashMap<String, PathBuf> {
        self.overrides.project.library_paths.as_ref().unwrap_or(&self.config.library_paths)
    }

    /// Sets the style to be used for widgets.
    ///
    /// Use the "material" style as widget style when compiling:
    /// ```rust
    /// use slint_interpreter::{ComponentDefinition, Compiler, ComponentHandle};
    ///
    /// let mut compiler = Compiler::default();
    /// compiler.set_style("material".into());
    /// let result = pollster::block_on(compiler.build_from_path("hello.slint"));
    /// ```
    ///
    pub fn set_style(&mut self, style: String) {
        self.overrides.style = Some(style);
    }

    /// Returns the widget style the compiler is currently using when compiling .slint files.
    pub fn style(&self) -> Option<&String> {
        self.overrides.style.as_ref().or(self.config.style.as_ref())
    }

    #[i_slint_core_macros::slint_doc]
    /// Selects the [edition](slint:Editions) whose language behavior to use,
    /// as its major and minor version, such as `(1, 19)`.
    ///
    /// This wins over the edition of the project file.
    /// If the edition is older than 1.18 or newer than this version of Slint, compilation fails.
    pub fn set_edition(&mut self, edition: (u32, u32)) {
        self.overrides.project.edition = Some(edition.into());
    }

    /// The domain used for translations
    pub fn set_translation_domain(&mut self, domain: String) {
        self.config.translation_domain = Some(domain);
    }

    /// Unless explicitly specified with the `@tr("context" => ...)`, the default translation context is the component name.
    /// Use this option with [`DefaultTranslationContext::None`] to disable the default translation context.
    ///
    /// The translation file must also not have context
    /// (`--no-default-translation-context` argument of `slint-tr-extractor`)
    pub fn set_default_translation_context(
        &mut self,
        default_translation_context: DefaultTranslationContext,
    ) {
        self.config.default_translation_context = default_translation_context;
    }

    /// Bundle the translations found in the given directory into the compiled components, so that
    /// `slint::select_bundled_translation` can switch between the languages at runtime.
    ///
    /// The translation files must be in the gettext `.po` format and follow this pattern:
    /// `<path>/<lang>/LC_MESSAGES/<domain>.po`, where the domain is set with
    /// [`Self::set_translation_domain`].
    #[cfg(feature = "bundle-translations")]
    pub fn set_bundled_translations_path(&mut self, path: impl Into<PathBuf>) {
        self.config.bundled_translations_path = Some(path.into());
    }

    /// Sets the callback that will be invoked when loading imported .slint files. The specified
    /// `file_loader_callback` parameter will be called with a canonical file path as argument
    /// and is expected to return a future that, when resolved, provides the source code of the
    /// .slint file to be imported as a string.
    /// If an error is returned, then the build will abort with that error.
    /// If None is returned, it means the normal resolution algorithm will proceed as if the hook
    /// was not in place (i.e: load from the file system following the include paths)
    pub fn set_file_loader(
        &mut self,
        file_loader_fallback: impl Fn(
            &Path,
        )
            -> Pin<Box<dyn Future<Output = Option<std::io::Result<String>>>>>
        + 'static,
    ) {
        #[expect(deprecated)]
        let open_import_callback: i_slint_compiler::OpenImportCallback =
            Rc::new(move |path| file_loader_fallback(&path.to_legacy_path()));
        self.config.open_import_callback = Some(open_import_callback);
    }

    /// Sets the callback that loads the contents of imported font files while compiling.
    /// With Slint's image decoders enabled, it also loads images referenced by the component.
    /// The compiled components register these fonts when they're created.
    /// Without it, the browser build fetches the fonts by URL,
    /// and other builds read them from the file system when a component is created.
    ///
    /// This is an internal function without API stability guarantees.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn set_resource_loader(
        &mut self,
        resource_loader: impl Fn(SourcePath) -> Pin<Box<dyn Future<Output = std::io::Result<Vec<u8>>>>>
        + 'static,
        _: i_slint_core::InternalToken,
    ) {
        self.resource_loader = Some(Rc::new(resource_loader));
    }

    /// Compile a .slint file
    ///
    /// Returns a structure that holds the diagnostics and the compiled components.
    ///
    /// Any diagnostics produced during the compilation, such as warnings or errors, can be retrieved
    /// after the call using [`CompilationResult::diagnostics()`].
    ///
    /// If the file was compiled without error, the list of component names can be obtained with
    /// [`CompilationResult::component_names`], and the compiled components themselves with
    /// [`CompilationResult::component()`].
    ///
    /// If the path is `"-"`, the file will be read from stdin.
    /// If the path is a project file (`slint-project.json`) or a directory that contains one, Slint loads that project file.
    /// The project file provides the settings not set on this compiler.
    /// It must contain a `main` entry, which specifies the `.slint` file the compiler loads.
    /// A `.slint` file path compiles without loading a project file.
    /// If the extension of the file .rs, the first `slint!` macro from a rust file will be extracted
    ///
    /// This function is `async`, but its future resolves on the first poll,
    /// unless a [`Self::set_file_loader`] callback returns a future that isn't ready yet.
    /// Any executor works, such as `pollster::block_on`.
    pub async fn build_from_path<P: AsRef<Path>>(&self, path: P) -> CompilationResult {
        let input_path = i_slint_compiler::source_path::clean_path(path.as_ref());
        self.build(
            None,
            SourcePath::File(input_path),
            AnimationMode::Running,
            self.project_root.clone(),
            false,
        )
        .await
        .0
    }

    /// Compile some .slint code
    ///
    /// The `path` argument will be used for diagnostics and to compute relative
    /// paths while importing. No project file is loaded.
    ///
    /// Any diagnostics produced during the compilation, such as warnings or errors, can be retrieved
    /// after the call using [`CompilationResult::diagnostics()`].
    ///
    /// This function is `async`, but its future resolves on the first poll,
    /// unless a [`Self::set_file_loader`] callback returns a future that isn't ready yet.
    /// Any executor works, such as `pollster::block_on`.
    pub async fn build_from_source(&self, source_code: String, path: PathBuf) -> CompilationResult {
        self.build(
            Some(source_code),
            SourcePath::new(path),
            AnimationMode::Running,
            self.project_root.clone(),
            false,
        )
        .await
        .0
    }

    /// [`Self::build_from_source`] for a file that may only be reachable by URL.
    ///
    /// Without `source_code`, the file at `path` is read through the project file loader
    /// (see `set_project_file_loader`), or directly without one.
    ///
    /// This is an internal function without API stability guarantees.
    #[doc(hidden)]
    #[cfg(any(feature = "internal", feature = "internal-highlight"))]
    pub async fn build_from_source_path(
        &self,
        source_code: Option<String>,
        path: SourcePath,
        _: i_slint_core::InternalToken,
    ) -> CompilationResult {
        self.build(source_code, path, AnimationMode::Running, self.project_root.clone(), false)
            .await
            .0
    }

    /// [`Self::build_from_source_path`] with debug info, which also returns the type loader
    /// in its state before most passes ran, or `None` if the loading or the compilation failed.
    #[doc(hidden)]
    #[cfg(any(feature = "internal", feature = "internal-highlight"))]
    pub async fn build_with_raw_type_loader(
        &self,
        source_code: Option<String>,
        path: SourcePath,
        animation_mode: AnimationMode,
        _: i_slint_core::InternalToken,
    ) -> (CompilationResult, Option<i_slint_compiler::typeloader::TypeLoader>) {
        self.build(source_code, path, animation_mode, self.project_root.clone(), true).await
    }

    pub(crate) async fn build(
        &self,
        source_code: Option<String>,
        input: SourcePath,
        animation_mode: AnimationMode,
        project_root: Option<SourcePath>,
        keep_raw_type_loader: bool,
    ) -> (CompilationResult, Option<i_slint_compiler::typeloader::TypeLoader>) {
        let mut diagnostics = i_slint_compiler::diagnostics::BuildDiagnostics::default();
        #[cfg_attr(not(feature = "internal"), expect(unused_variables))]
        let (loaded, attempted_paths) = i_slint_compiler::project_file::load_input(
            &input,
            source_code,
            project_root,
            self.project_file_loader.clone(),
            &mut diagnostics,
        )
        .await;
        #[cfg_attr(not(feature = "internal"), allow(unused_mut))]
        let (mut result, raw_type_loader) = match loaded {
            None => (
                CompilationResult {
                    components: HashMap::new(),
                    diagnostics: diagnostics.into_iter().collect(),
                    #[cfg(feature = "internal")]
                    watch_paths: Vec::new(),
                    #[cfg(feature = "internal")]
                    structs_and_enums: Vec::new(),
                },
                None,
            ),
            Some(loaded) => {
                let mut config = self.config.clone();
                self.overrides.apply(loaded.project_file.as_ref(), &mut config);
                config.debug_info |=
                    keep_raw_type_loader || i_slint_backend_selector::testing_backends_requested();
                build_compilation_result(
                    loaded.source_code,
                    loaded.source,
                    config,
                    animation_mode,
                    self.resource_loader.clone(),
                    keep_raw_type_loader,
                )
                .await
            }
        };
        #[cfg(feature = "internal")]
        {
            result.watch_paths.push(input);
            result.watch_paths.extend(attempted_paths);
            result.watch_paths.sort();
            result.watch_paths.dedup();
        }
        (result, raw_type_loader)
    }
}

#[cfg(feature = "std")]
async fn build_compilation_result(
    source_code: String,
    path: SourcePath,
    config: i_slint_compiler::CompilerConfiguration,
    animation_mode: AnimationMode,
    resource_loader: Option<crate::component::ResourceLoader>,
    keep_raw_type_loader: bool,
) -> (CompilationResult, Option<i_slint_compiler::typeloader::TypeLoader>) {
    let result = crate::component::build_from_source(
        source_code,
        path,
        config,
        animation_mode,
        resource_loader,
        keep_raw_type_loader,
    )
    .await;
    let components = result
        .components
        .into_iter()
        .map(|(name, def)| (name, ComponentDefinition { inner: Rc::new(def) }))
        .collect::<HashMap<String, ComponentDefinition>>();
    let compilation_result = CompilationResult {
        components,
        diagnostics: result.diagnostics,
        #[cfg(feature = "internal")]
        watch_paths: result.watch_paths,
        #[cfg(feature = "internal")]
        structs_and_enums: result.structs_and_enums,
    };
    (compilation_result, result.raw_type_loader)
}

/// A [`CompilationResult`] that can be sent to another thread.
///
/// A `CompilationResult` is not `Send`: it shares its compilation unit between
/// its components with an `Rc`. Convert one with
/// [`CompilationResult::into_send()`], move it to the thread that will
/// instantiate the components, and convert it back with `From`. That way a
/// component can be compiled on a worker thread and instantiated on the thread
/// running the event loop.
///
/// ```rust
/// # i_slint_backend_testing::init_no_event_loop();
/// let source = "export component App inherits Window { out property <int> v: 42; }".into();
/// let sent = std::thread::spawn(move || {
///     let compiler = slint_interpreter::Compiler::default();
///     pollster::block_on(compiler.build_from_source(source, Default::default())).into_send()
/// })
/// .join()
/// .unwrap();
/// let result = slint_interpreter::CompilationResult::from(sent);
/// let instance = result.component("App").unwrap().create().unwrap();
/// # assert_eq!(instance.get_property("v").unwrap(), slint_interpreter::Value::Number(42.));
/// ```
pub struct SendableCompilationResult {
    /// `None` when the compilation produced no component.
    pub(crate) compilation_unit: Option<i_slint_compiler::llr::CompilationUnit>,
    /// The index of each component within the unit, by name.
    components: HashMap<String, i_slint_compiler::llr::PublicComponentIdx>,
    font_files: crate::component::FontFiles,
    #[cfg(feature = "internal-mcu-interpreter")]
    pub(crate) pre_rendered: Vec<Option<i_slint_common::pre_rendered::PreRenderedResource>>,
    #[cfg(feature = "std")]
    diagnostics: Vec<Diagnostic>,
    #[cfg(feature = "internal")]
    watch_paths: Vec<SourcePath>,
    #[cfg(feature = "internal")]
    structs_and_enums: Vec<LangType>,
}

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<SendableCompilationResult>();
};

impl From<SendableCompilationResult> for CompilationResult {
    #[cfg_attr(not(feature = "internal-mcu-interpreter"), allow(unused_mut))]
    fn from(mut sent: SendableCompilationResult) -> Self {
        #[cfg(feature = "internal-mcu-interpreter")]
        let pre_rendered = crate::static_resources::PreRendered::from_sendable(core::mem::take(
            &mut sent.pre_rendered,
        ));
        Self::from_sendable(
            sent,
            #[cfg(feature = "internal-mcu-interpreter")]
            pre_rendered,
        )
    }
}

impl CompilationResult {
    fn from_sendable(
        sent: SendableCompilationResult,
        #[cfg(feature = "internal-mcu-interpreter")]
        pre_rendered: crate::static_resources::PreRendered,
    ) -> Self {
        let SendableCompilationResult {
            compilation_unit,
            components,
            font_files,
            #[cfg(feature = "internal-mcu-interpreter")]
                pre_rendered: _,
            #[cfg(feature = "std")]
            diagnostics,
            #[cfg(feature = "internal")]
            watch_paths,
            #[cfg(feature = "internal")]
            structs_and_enums,
        } = sent;
        let compilation_unit = compilation_unit.map(Rc::new);
        let resources = Rc::new(crate::component::Resources {
            font_files,
            #[cfg(feature = "std")]
            images: Default::default(),
            #[cfg(feature = "internal-mcu-interpreter")]
            pre_rendered,
        });
        let components = components
            .into_iter()
            .filter_map(|(name, public_index)| {
                let inner = Rc::new(crate::component::ComponentDefinitionInner {
                    compilation_unit: compilation_unit.clone()?,
                    public_index,
                    resources: resources.clone(),
                });
                Some((name, ComponentDefinition { inner }))
            })
            .collect();
        Self {
            components,
            #[cfg(feature = "std")]
            diagnostics,
            #[cfg(feature = "internal")]
            watch_paths,
            #[cfg(feature = "internal")]
            structs_and_enums,
        }
    }
}

/// The result of a compilation
///
/// If [`Self::has_errors()`] is true, then the compilation failed.
/// The [`Self::diagnostics()`] function can be used to retrieve the diagnostics (errors and/or warnings)
/// or [`Self::print_diagnostics()`] can be used to print them to stderr.
/// The components can be retrieved using [`Self::components()`]
#[derive(Clone)]
pub struct CompilationResult {
    pub(crate) components: HashMap<String, ComponentDefinition>,
    #[cfg(feature = "std")]
    pub(crate) diagnostics: Vec<Diagnostic>,
    #[cfg(feature = "internal")]
    pub(crate) watch_paths: Vec<SourcePath>,
    #[cfg(feature = "internal")]
    pub(crate) structs_and_enums: Vec<LangType>,
}

impl core::fmt::Debug for CompilationResult {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut f = f.debug_struct("CompilationResult");
        f.field("components", &self.components.keys());
        #[cfg(feature = "std")]
        f.field("diagnostics", &self.diagnostics);
        f.finish()
    }
}

impl CompilationResult {
    /// Returns true if the compilation failed.
    /// The errors can be retrieved using the [`Self::diagnostics()`] function.
    #[cfg(feature = "std")]
    pub fn has_errors(&self) -> bool {
        self.diagnostics().any(|diag| diag.level() == DiagnosticLevel::Error)
    }

    /// Return an iterator over the diagnostics.
    ///
    /// You can also call [`Self::print_diagnostics()`] to output the diagnostics to stderr
    #[cfg(feature = "std")]
    pub fn diagnostics(&self) -> impl Iterator<Item = Diagnostic> + '_ {
        self.diagnostics.iter().cloned()
    }

    /// Print the diagnostics to stderr
    ///
    /// The diagnostics are printed in the same style as rustc errors
    ///
    /// This function is available when the `display-diagnostics` is enabled.
    #[cfg(feature = "display-diagnostics")]
    pub fn print_diagnostics(&self) {
        print_diagnostics(&self.diagnostics)
    }

    /// Returns an iterator over the compiled components.
    pub fn components(&self) -> impl Iterator<Item = ComponentDefinition> + '_ {
        self.components.values().cloned()
    }

    /// This is an internal function without API stability guarantees.
    /// A result holding `unit`, such as one that `i_slint_compiler::llr::serialize` read,
    /// and its `resources`, with neither diagnostics nor watch paths.
    #[doc(hidden)]
    #[cfg(all(feature = "internal", feature = "internal-mcu-interpreter"))]
    pub fn from_compilation_unit(
        unit: i_slint_compiler::llr::CompilationUnit,
        resources: impl IntoIterator<Item = LoadedResource>,
        token: i_slint_core::InternalToken,
    ) -> Self {
        Self::from_compilation_unit_with_fonts(unit, resources, [], token)
    }

    /// This is an internal function without API stability guarantees.
    /// Like [`Self::from_compilation_unit()`], with the data of the font files that the unit registers,
    /// by the path that it registers each with, for a unit that runs where those paths don't exist.
    #[doc(hidden)]
    #[cfg(all(feature = "internal", feature = "internal-mcu-interpreter"))]
    pub fn from_compilation_unit_with_fonts(
        unit: i_slint_compiler::llr::CompilationUnit,
        resources: impl IntoIterator<Item = LoadedResource>,
        fonts: impl IntoIterator<Item = (String, Vec<u8>)>,
        _: i_slint_core::InternalToken,
    ) -> Self {
        let components = unit
            .public_components
            .iter_enumerated()
            .map(|(public_index, component)| (component.name.to_string(), public_index))
            .collect();
        let sent = SendableCompilationResult {
            compilation_unit: Some(unit),
            components,
            font_files: fonts
                .into_iter()
                .map(|(path, data)| (path, alloc::sync::Arc::new(data)))
                .collect(),
            pre_rendered: Vec::new(),
            #[cfg(feature = "std")]
            diagnostics: Vec::new(),
            watch_paths: Vec::new(),
            structs_and_enums: Vec::new(),
        };
        Self::from_sendable(sent, crate::static_resources::PreRendered::from_loaded(resources))
    }

    /// Consume the result so that it can be sent to another thread.
    ///
    /// Panics if the result contains images decoded through the internal resource loader.
    pub fn into_send(self) -> SendableCompilationResult {
        let Self {
            components,
            #[cfg(feature = "std")]
            diagnostics,
            #[cfg(feature = "internal")]
            watch_paths,
            #[cfg(feature = "internal")]
            structs_and_enums,
        } = self;

        // Every definition of one result was built from the same unit and resources.
        let mut unit = None::<Rc<i_slint_compiler::llr::CompilationUnit>>;
        let mut resources = None::<Rc<crate::component::Resources>>;
        let components = components
            .into_iter()
            .map(|(name, definition)| {
                let public_index = definition.inner.public_index;
                match &unit {
                    Some(u) => {
                        debug_assert!(Rc::ptr_eq(u, &definition.inner.compilation_unit))
                    }
                    None => {
                        unit = Some(definition.inner.compilation_unit.clone());
                        resources = Some(definition.inner.resources.clone());
                    }
                }
                (name, public_index)
            })
            .collect();
        // The definitions are dropped by now, so the unit and resources are only cloned when
        // the caller kept one of them, or an instance, alive.
        let compilation_unit = unit.map(Rc::unwrap_or_clone);
        let resources = resources.map(Rc::unwrap_or_clone).unwrap_or_default();
        #[cfg(feature = "std")]
        assert!(resources.images.is_empty(), "Decoded images cannot be sent to another thread");

        SendableCompilationResult {
            compilation_unit,
            components,
            font_files: resources.font_files,
            #[cfg(feature = "internal-mcu-interpreter")]
            pre_rendered: resources.pre_rendered.into_sendable(),
            #[cfg(feature = "std")]
            diagnostics,
            #[cfg(feature = "internal")]
            watch_paths,
            #[cfg(feature = "internal")]
            structs_and_enums,
        }
    }

    /// Returns the names of the components that were compiled.
    pub fn component_names(&self) -> impl Iterator<Item = &str> + '_ {
        self.components.keys().map(|s| s.as_str())
    }

    /// Return the component definition for the given name.
    /// If the component does not exist, then `None` is returned.
    pub fn component(&self, name: &str) -> Option<ComponentDefinition> {
        self.components.get(name).cloned()
    }

    /// This is an internal function without API stability guarantees.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn watch_paths(&self, _: i_slint_core::InternalToken) -> &[SourcePath] {
        &self.watch_paths
    }

    /// This is an internal function without API stability guarantees.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn structs_and_enums(
        &self,
        _: i_slint_core::InternalToken,
    ) -> impl Iterator<Item = &LangType> {
        self.structs_and_enums.iter()
    }

    /// This is an internal function without API stability guarantees.
    /// The lowered compilation unit, or `None` when the compilation failed.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn compilation_unit(
        &self,
        _: i_slint_core::InternalToken,
    ) -> Option<&i_slint_compiler::llr::CompilationUnit> {
        self.components.values().next().map(|d| &*d.inner.compilation_unit)
    }
}

/// ComponentDefinition is a representation of a compiled component from .slint markup.
///
/// It can be constructed from a .slint file using the [`Compiler::build_from_path`] or [`Compiler::build_from_source`] functions.
/// And then it can be instantiated with the [`Self::create`] function.
///
/// The ComponentDefinition acts as a factory to create new instances. When you've finished
/// creating the instances it is safe to drop the ComponentDefinition.
///
/// Clones of a ComponentDefinition share the same underlying data, so cloning is cheap.
#[derive(Clone)]
pub struct ComponentDefinition {
    pub(crate) inner: Rc<crate::component::ComponentDefinitionInner>,
}

impl ComponentDefinition {
    /// Creates a new instance of the component and returns a shared handle to it.
    pub fn create(&self) -> Result<ComponentInstance, PlatformError> {
        let instance = self.create_with_options(Default::default())?;
        instance.finish_creation()?;
        Ok(instance)
    }

    /// Creates a new instance of the component that uses `context` instead of the thread's.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn create_with_context(
        &self,
        context: SlintContext,
    ) -> Result<ComponentInstance, PlatformError> {
        let instance = self.create_with_options(InstanceWindow::WithContext(context))?;
        instance.finish_creation()?;
        Ok(instance)
    }

    /// Creates a new instance of the component and returns a shared handle to it.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn create_embedded(&self, ctx: FactoryContext) -> Result<ComponentInstance, PlatformError> {
        self.create_with_options(InstanceWindow::Embed {
            parent_item_tree: ctx.parent_item_tree,
            parent_item_tree_index: ctx.parent_item_tree_index,
        })
    }

    /// Instantiate the component using an existing window.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn create_with_existing_window(
        &self,
        window: &Window,
    ) -> Result<ComponentInstance, PlatformError> {
        self.create_with_options(InstanceWindow::UseExistingWindow(
            WindowInner::from_pub(window).window_adapter(),
        ))
    }

    /// Instantiate the component using an existing window without replacing its component.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn create_detached_with_existing_window(
        &self,
        window: &Window,
        _: i_slint_core::InternalToken,
    ) -> Result<ComponentInstance, PlatformError> {
        let adapter = WindowInner::from_pub(window).window_adapter();
        Ok(ComponentInstance { inner: self.inner.create_detached_with_existing_window(adapter) })
    }

    /// Private implementation of create
    pub(crate) fn create_with_options(
        &self,
        options: InstanceWindow,
    ) -> Result<ComponentInstance, PlatformError> {
        let instance = match options {
            InstanceWindow::CreateNewWindow => self
                .inner
                .create_with_context(i_slint_backend_selector::with_global_context(Clone::clone)?),
            InstanceWindow::UseExistingWindow(adapter) => {
                self.inner.create_with_existing_window(adapter)
            }
            InstanceWindow::Embed { parent_item_tree, parent_item_tree_index } => {
                self.inner.create_embedded(parent_item_tree, parent_item_tree_index)
            }
            InstanceWindow::WithContext(context) => self.inner.create_with_context(context),
        };
        Ok(ComponentInstance { inner: instance })
    }
}

/// Controls how a [`ComponentInstance`] obtains its window on creation.
///
/// Live preview passes `UseExistingWindow` with the previous instance's
/// adapter so reloads keep the same window frame.
#[allow(dead_code)]
#[derive(Default)]
pub(crate) enum InstanceWindow {
    #[default]
    CreateNewWindow,
    UseExistingWindow(i_slint_core::window::WindowAdapterRc),
    Embed {
        parent_item_tree: i_slint_core::item_tree::ItemTreeWeak,
        parent_item_tree_index: u32,
    },
    WithContext(SlintContext),
}

impl ComponentDefinition {
    /// List of publicly declared properties or callback.
    ///
    /// This is internal because it exposes the `Type` from compilerlib.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn properties_and_callbacks(
        &self,
    ) -> impl Iterator<
        Item = (
            String,
            (i_slint_compiler::langtype::Type, i_slint_compiler::native_class::PropertyVisibility),
        ),
    > + '_ {
        self.inner
            .properties_and_callbacks()
            .map(|(n, t, v)| (n.to_string(), (t, v)))
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Returns an iterator over the public properties declared at the root of the component,
    /// excluding inherited ones.
    /// Each iterator item is a tuple of property name and property type.
    pub fn properties(&self) -> impl Iterator<Item = (String, ValueType)> + '_ {
        self.inner
            .properties()
            .map(|(n, t)| (n.to_string(), t.into()))
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Returns the names of the callbacks declared at the root of the component, excluding inherited ones.
    pub fn callbacks(&self) -> impl Iterator<Item = String> + '_ {
        self.inner.callbacks().map(|s| s.to_string()).collect::<Vec<_>>().into_iter()
    }

    /// Returns the names of the public functions declared at the root of the component, excluding inherited ones.
    pub fn functions(&self) -> impl Iterator<Item = String> + '_ {
        self.inner.functions().map(|s| s.to_string()).collect::<Vec<_>>().into_iter()
    }

    /// Returns the names of all exported global singletons
    ///
    /// **Note:** Only globals that are exported or re-exported from the main .slint file will
    /// be exposed in the API
    pub fn globals(&self) -> impl Iterator<Item = String> + '_ {
        self.inner.globals().map(|s| s.to_string()).collect::<Vec<_>>().into_iter()
    }

    /// List of publicly declared properties or callback in the exported global singleton specified by its name.
    ///
    /// This is internal because it exposes the `Type` from compilerlib.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn global_properties_and_callbacks(
        &self,
        global_name: &str,
    ) -> Option<
        impl Iterator<
            Item = (
                String,
                (
                    i_slint_compiler::langtype::Type,
                    i_slint_compiler::native_class::PropertyVisibility,
                ),
            ),
        > + '_,
    > {
        Some(
            self.inner
                .global_properties_and_callbacks(global_name)?
                .map(|(n, t, v)| (n.to_string(), (t, v)))
                .collect::<Vec<_>>()
                .into_iter(),
        )
    }

    /// List of publicly declared properties in the exported global singleton specified by its name.
    pub fn global_properties(
        &self,
        global_name: &str,
    ) -> Option<impl Iterator<Item = (String, ValueType)> + '_> {
        Some(
            self.inner
                .global_properties(global_name)?
                .map(|(n, t)| (n.to_string(), t.into()))
                .collect::<Vec<_>>()
                .into_iter(),
        )
    }

    /// List of publicly declared callbacks in the exported global singleton specified by its name.
    pub fn global_callbacks(&self, global_name: &str) -> Option<impl Iterator<Item = String> + '_> {
        Some(
            self.inner
                .global_callbacks(global_name)?
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .into_iter(),
        )
    }

    /// List of publicly declared functions in the exported global singleton specified by its name.
    pub fn global_functions(&self, global_name: &str) -> Option<impl Iterator<Item = String> + '_> {
        Some(
            self.inner
                .global_functions(global_name)?
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .into_iter(),
        )
    }

    /// The name of this Component as written in the .slint file
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    /// True if instances of this component expose a `slint::Window`-shaped API
    /// (i.e. calling [`ComponentInstance::window`] is meaningful). False for
    /// non-windowed roots such as `SystemTrayIcon`, where `window()` would panic.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn is_window(&self) -> bool {
        self.inner.top_level_type() == i_slint_compiler::llr::TopLevelComponentType::Window
    }
}

/// Print the diagnostics to stderr
///
/// The diagnostics are printed in the same style as rustc errors
///
/// This function is available when the `display-diagnostics` is enabled.
#[cfg(feature = "display-diagnostics")]
pub fn print_diagnostics(diagnostics: &[Diagnostic]) {
    let mut build_diagnostics = i_slint_compiler::diagnostics::BuildDiagnostics::default();
    for d in diagnostics {
        build_diagnostics.push_compiler_error(d.clone())
    }
    build_diagnostics.print_styled_if_terminal();
}

/// This represents an instance of a dynamic component
///
/// You can create an instance with the [`ComponentDefinition::create`] function.
///
/// Properties and callback can be accessed using the associated functions.
///
/// An instance can be put on screen with the [`ComponentInstance::run`] function.
#[repr(C)]
pub struct ComponentInstance {
    pub(crate) inner: crate::component::ComponentInstanceInner,
}

impl ComponentInstance {
    /// Return the [`ComponentDefinition`] that was used to create this instance.
    pub fn definition(&self) -> ComponentDefinition {
        ComponentDefinition { inner: Rc::new(self.inner.definition()) }
    }

    /// Create the window and the whole item tree up front, like the generated `new()` does.
    fn finish_creation(&self) -> Result<(), PlatformError> {
        // SystemTrayIcon-rooted components don't have a real WindowAdapter.
        // Skip the eager window creation and tree instantiation for them.
        if !self.is_system_tray_rooted() {
            // Make sure the window adapter is created so call to `window()` do not panic later.
            self.inner.window_adapter_ref()?;
            // Eagerly instantiate repeaters and conditionals so that layout
            // bindings can see all instances without calling ensure_updated.
            i_slint_core::window::WindowInner::from_pub(self.window()).ensure_tree_instantiated();
        }
        Ok(())
    }

    /// Return the item tree without attaching it as the window's component.
    #[doc(hidden)]
    #[cfg(feature = "internal")]
    pub fn as_item_tree(
        &self,
        _: i_slint_core::InternalToken,
    ) -> i_slint_core::item_tree::ItemTreeRc {
        VRc::into_dyn(self.inner.vrc().clone())
    }

    fn is_system_tray_rooted(&self) -> bool {
        self.inner.top_level_type() == i_slint_compiler::llr::TopLevelComponentType::SystemTrayIcon
    }

    /// Set `visible` directly on the root SystemTrayIcon native item, mirroring
    /// what the Rust/C++ generators emit for tray-rooted public components:
    /// the change-tracker on the item dispatches the value to the platform handle.
    fn set_tray_icon_visible(&self, visible: bool) {
        // The native SystemTrayIcon is item 0 of the root sub-component.
        let item_rc = ItemRc::new(VRc::into_dyn(self.inner.vrc().clone()), 0);
        let tray = item_rc
            .downcast::<SystemTrayIcon>()
            .expect("the root item of a SystemTrayIcon-rooted component is a SystemTrayIcon");
        tray.as_pin_ref().visible.set(visible);
    }

    /// Return the value for a public property of this component.
    ///
    /// ## Examples
    ///
    /// ```
    /// # i_slint_backend_testing::init_no_event_loop();
    /// use slint_interpreter::{ComponentDefinition, Compiler, Value, SharedString};
    /// let code = r#"
    ///     export component MyWin inherits Window {
    ///         in-out property <int> my_property: 42;
    ///     }
    /// "#;
    /// let mut compiler = Compiler::default();
    /// compiler.set_edition((1, 20));
    /// let result = pollster::block_on(
    ///     compiler.build_from_source(code.into(), Default::default()));
    /// assert_eq!(result.diagnostics().count(), 0, "{:?}", result.diagnostics().collect::<Vec<_>>());
    /// let instance = result.component("MyWin").unwrap().create().unwrap();
    /// assert_eq!(instance.get_property("my_property").unwrap(), Value::from(42));
    /// ```
    pub fn get_property(&self, name: &str) -> Result<Value, GetPropertyError> {
        self.inner.get_property(name).ok_or(GetPropertyError::NoSuchProperty)
    }

    /// Set the value for a public property of this component.
    pub fn set_property(&self, name: &str, value: Value) -> Result<(), SetPropertyError> {
        self.inner.set_property(name, value)
    }

    /// Set a handler for the callback with the given name. A callback with that
    /// name must be defined in the document otherwise an error will be returned.
    ///
    /// Note: Since the [`ComponentInstance`] holds the handler, the handler itself should not
    /// contain a strong reference to the instance. So if you need to capture the instance,
    /// you should use [`Self::as_weak`] to create a weak reference.
    ///
    /// ## Examples
    ///
    /// ```
    /// # i_slint_backend_testing::init_no_event_loop();
    /// use slint_interpreter::{Compiler, Value, SharedString, ComponentHandle};
    /// use core::convert::TryInto;
    /// let code = r#"
    ///     export component MyWin inherits Window {
    ///         callback foo(int) -> int;
    ///         in-out property <int> my_prop: 12;
    ///     }
    /// "#;
    /// let mut compiler = Compiler::default();
    /// compiler.set_edition((1, 20));
    /// let result = pollster::block_on(
    ///     compiler.build_from_source(code.into(), Default::default()));
    /// assert_eq!(result.diagnostics().count(), 0, "{:?}", result.diagnostics().collect::<Vec<_>>());
    /// let instance = result.component("MyWin").unwrap().create().unwrap();
    /// let instance_weak = instance.as_weak();
    /// instance.set_callback("foo", move |args: &[Value]| -> Value {
    ///     let arg: u32 = args[0].clone().try_into().unwrap();
    ///     let my_prop = instance_weak.unwrap().get_property("my_prop").unwrap();
    ///     let my_prop : u32 = my_prop.try_into().unwrap();
    ///     Value::from(arg + my_prop)
    /// }).unwrap();
    ///
    /// let res = instance.invoke("foo", &[Value::from(500)]).unwrap();
    /// assert_eq!(res, Value::from(500+12));
    /// ```
    pub fn set_callback(
        &self,
        name: &str,
        callback: impl Fn(&[Value]) -> Value + 'static,
    ) -> Result<(), SetCallbackError> {
        self.inner.set_callback(name, callback).map_err(|()| SetCallbackError::NoSuchCallback)
    }

    /// Call the given callback or function with the arguments
    ///
    /// ## Examples
    /// See the documentation of [`Self::set_callback`] for an example
    pub fn invoke(&self, name: &str, args: &[Value]) -> Result<Value, InvokeError> {
        self.inner.invoke(name, args).ok_or(InvokeError::NoSuchCallable)
    }

    /// Return the value for a property within an exported global singleton used by this component.
    ///
    /// The `global` parameter is the exported name of the global singleton. The `property` argument
    /// is the name of the property
    ///
    /// ## Examples
    ///
    /// ```
    /// # i_slint_backend_testing::init_no_event_loop();
    /// use slint_interpreter::{Compiler, Value, SharedString};
    /// let code = r#"
    ///     global Glob {
    ///         in-out property <int> my_property: 42;
    ///     }
    ///     export { Glob as TheGlobal }
    ///     export component MyWin inherits Window {
    ///     }
    /// "#;
    /// let mut compiler = Compiler::default();
    /// compiler.set_edition((1, 20));
    /// let result = pollster::block_on(compiler.build_from_source(code.into(), Default::default()));
    /// assert_eq!(result.diagnostics().count(), 0, "{:?}", result.diagnostics().collect::<Vec<_>>());
    /// let instance = result.component("MyWin").unwrap().create().unwrap();
    /// assert_eq!(instance.get_global_property("TheGlobal", "my_property").unwrap(), Value::from(42));
    /// ```
    pub fn get_global_property(
        &self,
        global: &str,
        property: &str,
    ) -> Result<Value, GetPropertyError> {
        self.inner.get_global_property(global, property).ok_or(GetPropertyError::NoSuchProperty)
    }

    /// Set the value for a property within an exported global singleton used by this component.
    pub fn set_global_property(
        &self,
        global: &str,
        property: &str,
        value: Value,
    ) -> Result<(), SetPropertyError> {
        self.inner.set_global_property(global, property, value)
    }

    /// Set a handler for the callback in the exported global singleton. A callback with that
    /// name must be defined in the specified global and the global must be exported from the
    /// main document otherwise an error will be returned.
    ///
    /// ## Examples
    ///
    /// ```
    /// # i_slint_backend_testing::init_no_event_loop();
    /// use slint_interpreter::{Compiler, Value, SharedString};
    /// use core::convert::TryInto;
    /// let code = r#"
    ///     export global Logic {
    ///         pure callback to_uppercase(string) -> string;
    ///     }
    ///     export component MyWin inherits Window {
    ///         out property <string> hello: Logic.to_uppercase("world");
    ///     }
    /// "#;
    /// let result = pollster::block_on(
    ///     Compiler::default().build_from_source(code.into(), Default::default()));
    /// let instance = result.component("MyWin").unwrap().create().unwrap();
    /// instance.set_global_callback("Logic", "to_uppercase", |args: &[Value]| -> Value {
    ///     let arg: SharedString = args[0].clone().try_into().unwrap();
    ///     Value::from(SharedString::from(arg.to_uppercase()))
    /// }).unwrap();
    ///
    /// let res = instance.get_property("hello").unwrap();
    /// assert_eq!(res, Value::from(SharedString::from("WORLD")));
    ///
    /// let abc = instance.invoke_global("Logic", "to_uppercase", &[
    ///     SharedString::from("abc").into()
    /// ]).unwrap();
    /// assert_eq!(abc, Value::from(SharedString::from("ABC")));
    /// ```
    pub fn set_global_callback(
        &self,
        global: &str,
        name: &str,
        callback: impl Fn(&[Value]) -> Value + 'static,
    ) -> Result<(), SetCallbackError> {
        self.inner
            .set_global_callback(global, name, callback)
            .map_err(|()| SetCallbackError::NoSuchCallback)
    }

    /// Call the given callback or function within a global singleton with the arguments
    ///
    /// ## Examples
    /// See the documentation of [`Self::set_global_callback`] for an example
    pub fn invoke_global(
        &self,
        global: &str,
        callable_name: &str,
        args: &[Value],
    ) -> Result<Value, InvokeError> {
        self.inner.invoke_global(global, callable_name, args).ok_or(InvokeError::NoSuchCallable)
    }

    /// Find all positions of the components which are pointed by a given source location.
    ///
    /// Returns nothing for components compiled without debug info.
    ///
    /// WARNING: this is not part of the public API
    #[cfg(feature = "internal-highlight")]
    pub fn component_positions(
        &self,
        location: &i_slint_compiler::object_tree::ElementLocation,
    ) -> Vec<crate::highlight::HighlightedRect> {
        crate::highlight::component_positions(self.inner.vrc(), location)
    }

    /// Returns the geometry of `item`, an item of this instance or of a component it contains,
    /// or `None` if `item` has a negative size.
    #[doc(hidden)]
    #[cfg(all(feature = "internal", feature = "internal-highlight"))]
    pub fn item_position(
        &self,
        item: &i_slint_core::items::ItemRc,
        _: i_slint_core::InternalToken,
    ) -> Option<crate::highlight::HighlightedRect> {
        crate::highlight::item_geometry(item, &vtable::VRc::into_dyn(self.inner.vrc().clone()))
    }

    #[doc(hidden)]
    #[cfg(all(feature = "internal", feature = "internal-highlight"))]
    pub fn snapping_geometry(
        &self,
        location: &i_slint_compiler::object_tree::ElementLocation,
        instance_index: usize,
        _: i_slint_core::InternalToken,
    ) -> Option<crate::snapping::SnappingGeometry> {
        crate::snapping::snapping_geometry(self.inner.vrc(), location, instance_index)
    }

    #[doc(hidden)]
    #[cfg(all(feature = "internal", feature = "internal-highlight"))]
    pub fn component_item(
        &self,
        location: &i_slint_compiler::object_tree::ElementLocation,
        instance_index: usize,
        _: i_slint_core::InternalToken,
    ) -> Option<i_slint_core::items::ItemRc> {
        crate::highlight::component_item(self.inner.vrc(), location, instance_index)
    }

    #[doc(hidden)]
    #[cfg(all(feature = "internal", feature = "internal-highlight"))]
    pub fn item_property(
        item: &i_slint_core::items::ItemRc,
        property_name: &str,
        _: i_slint_core::InternalToken,
    ) -> Option<Value> {
        let item_tree = VRc::borrow(item.item_tree());
        let instance = item_tree.downcast::<Instance>()?;
        let (path, local_item_index) = instance.item_table.get(item.index() as usize)?.as_ref()?;
        let mut owner = &instance.root_sub_component;
        for &component_index in path {
            owner = owner.sub_components.get(component_index)?;
        }
        owner.items.get(*local_item_index)?.as_ref().get_property(property_name).ok()
    }

    /// Find source elements rendered under `position`, in selection order.
    ///
    /// Returns nothing for components compiled without debug info.
    ///
    /// WARNING: this is not part of the public API
    #[cfg(feature = "internal-highlight")]
    pub fn element_candidates_at(
        &self,
        position: i_slint_core::lengths::LogicalPoint,
    ) -> Vec<crate::highlight::ElementCandidate> {
        crate::highlight::element_candidates_at(self.inner.vrc(), position)
    }

    /// Set a callback triggered by `Expression::DebugHook`.
    #[cfg(all(feature = "internal", feature = "std"))]
    pub fn set_debug_hook_callback(&self, callback: Option<crate::debug_hook::DebugHookCallback>) {
        crate::debug_hook::set_debug_hook_callback(self.inner.vrc(), callback);
    }
}

impl StrongHandle for ComponentInstance {
    type WeakInner = vtable::VWeak<ItemTreeVTable, Instance>;

    fn upgrade_from_weak_inner(inner: &Self::WeakInner) -> Option<Self> {
        Some(Self { inner: crate::component::ComponentInstanceInner(inner.upgrade()?) })
    }
}

impl ComponentHandle for ComponentInstance {
    fn as_weak(&self) -> Weak<Self>
    where
        Self: Sized,
    {
        Weak::new(VRc::downgrade(self.inner.vrc()))
    }

    fn clone_strong(&self) -> Self {
        Self { inner: self.inner.clone() }
    }

    fn show(&self) -> Result<(), PlatformError> {
        if self.is_system_tray_rooted() {
            self.set_tray_icon_visible(true);
            return Ok(());
        }
        let adapter = self.inner.window_adapter_ref()?;
        // Link the window adapter back to this item tree. Must happen from
        // a lifecycle call site rather than from inside binding evaluation
        // so `set_component` can touch window-item property trackers safely.
        self.inner.0.attach_to_window();
        adapter.window().show()
    }

    fn hide(&self) -> Result<(), PlatformError> {
        if self.is_system_tray_rooted() {
            self.set_tray_icon_visible(false);
            return Ok(());
        }
        self.inner.window_adapter_ref()?.window().hide()
    }

    fn run(&self) -> Result<(), PlatformError> {
        self.show()?;
        run_event_loop()?;
        self.hide()
    }

    fn window(&self) -> &Window {
        let adapter = self.inner.window_adapter_ref().unwrap();
        // `window()` is always called from the public API, never from inside
        // a property binding evaluation, so it's safe to attach the item
        // tree to the window here. This lets test helpers (e.g.
        // `send_mouse_click`) dispatch events even when the caller never
        // called `show()`.
        self.inner.0.attach_to_window();
        adapter.window()
    }

    fn global<'a, T: Global<'a, Self>>(&'a self) -> T
    where
        Self: Sized,
    {
        unreachable!()
    }
}

impl From<ComponentInstance> for VRc<ItemTreeVTable, Instance> {
    fn from(value: ComponentInstance) -> Self {
        value.inner.0
    }
}

/// Error returned by [`ComponentInstance::get_property`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, derive_more::Error, derive_more::Display)]
#[non_exhaustive]
pub enum GetPropertyError {
    /// There is no property with the given name
    #[display("no such property")]
    NoSuchProperty,
}

/// Error returned by [`ComponentInstance::set_property`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, derive_more::Error, derive_more::Display)]
#[non_exhaustive]
pub enum SetPropertyError {
    /// There is no property with the given name.
    #[display("no such property")]
    NoSuchProperty,
    /// The property exists but does not have a type matching the dynamic value.
    ///
    /// This happens for example when assigning a source struct value to a target
    /// struct property, where the source doesn't have all the fields the target struct
    /// requires.
    #[display("wrong type")]
    WrongType,
    /// Attempt to set an output property.
    #[display("access denied")]
    AccessDenied,
}

/// Error returned by [`ComponentInstance::set_callback`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, derive_more::Error, derive_more::Display)]
#[non_exhaustive]
pub enum SetCallbackError {
    /// There is no callback with the given name
    #[display("no such callback")]
    NoSuchCallback,
}

/// Error returned by [`ComponentInstance::invoke`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, derive_more::Error, derive_more::Display)]
#[non_exhaustive]
pub enum InvokeError {
    /// There is no callback or function with the given name
    #[display("no such callback or function")]
    NoSuchCallable,
}

/// Enters the main event loop. This is necessary in order to receive
/// events from the windowing system in order to render to the screen
/// and react to user input.
pub fn run_event_loop() -> Result<(), PlatformError> {
    i_slint_backend_selector::with_platform(|b| b.run_event_loop())
}

/// Spawns a [`Future`] to execute in the Slint event loop.
///
/// See the documentation of `slint::spawn_local()` for more info
pub fn spawn_local<F: Future + 'static>(fut: F) -> Result<JoinHandle<F::Output>, EventLoopError> {
    i_slint_backend_selector::with_global_context(|ctx| ctx.spawn_local(fut))
        .map_err(|_| EventLoopError::NoEventLoopProvider)?
}

#[test]
fn component_definition_properties() {
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let comp_def = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
    export component Dummy {
        in-out property <string> test;
        in-out property <int> underscores-and-dashes_preserved: 44;
        callback hello;
    }"#
            .into(),
            "".into(),
        ),
    )
    .component("Dummy")
    .unwrap();

    let props = comp_def.properties().collect::<Vec<(_, _)>>();

    assert_eq!(props.len(), 2);
    assert_eq!(props[0].0, "test");
    assert_eq!(props[0].1, ValueType::String);
    assert_eq!(props[1].0, "underscores-and-dashes_preserved");
    assert_eq!(props[1].1, ValueType::Number);

    let instance = comp_def.create().unwrap();
    assert_eq!(instance.get_property("underscores_and-dashes-preserved"), Ok(Value::Number(44.)));
    assert_eq!(
        instance.get_property("underscoresanddashespreserved"),
        Err(GetPropertyError::NoSuchProperty)
    );
    assert_eq!(
        instance.set_property("underscores-and_dashes-preserved", Value::Number(88.)),
        Ok(())
    );
    assert_eq!(
        instance.set_property("underscoresanddashespreserved", Value::Number(99.)),
        Err(SetPropertyError::NoSuchProperty)
    );
    assert_eq!(
        instance.set_property("underscores-and_dashes-preserved", Value::String("99".into())),
        Err(SetPropertyError::WrongType)
    );
    assert_eq!(instance.get_property("underscores-and-dashes-preserved"), Ok(Value::Number(88.)));
}

#[test]
fn component_definition_properties2() {
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let comp_def = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
    export component Dummy {
        in-out property <string> sub-text <=> sub.text;
        sub := Text { property <int> private-not-exported; }
        out property <string> xreadonly: "the value";
        private property <string> xx: sub.text;
        callback hello;
    }"#
            .into(),
            "".into(),
        ),
    )
    .component("Dummy")
    .unwrap();

    let props = comp_def.properties().collect::<Vec<(_, _)>>();

    assert_eq!(props.len(), 2);
    assert_eq!(props[0].0, "sub-text");
    assert_eq!(props[0].1, ValueType::String);
    assert_eq!(props[1].0, "xreadonly");

    let callbacks = comp_def.callbacks().collect::<Vec<_>>();
    assert_eq!(callbacks.len(), 1);
    assert_eq!(callbacks[0], "hello");

    let instance = comp_def.create().unwrap();
    assert_eq!(
        instance.set_property("xreadonly", SharedString::from("XXX").into()),
        Err(SetPropertyError::AccessDenied)
    );
    assert_eq!(instance.get_property("xreadonly"), Ok(Value::String("the value".into())));
    assert_eq!(
        instance.set_property("xx", SharedString::from("XXX").into()),
        Err(SetPropertyError::NoSuchProperty)
    );
    assert_eq!(
        instance.set_property("background", Value::default()),
        Err(SetPropertyError::NoSuchProperty)
    );

    assert_eq!(instance.get_property("background"), Err(GetPropertyError::NoSuchProperty));
    assert_eq!(instance.get_property("xx"), Err(GetPropertyError::NoSuchProperty));
}

#[test]
fn globals() {
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let definition = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
    export global My-Super_Global {
        in-out property <int> the-property : 21;
        callback my-callback();
        callback int-callback() -> int;
    }
    export { My-Super_Global as AliasedGlobal }
    export component Dummy {
        callback alias <=> My-Super_Global.my-callback;
    }"#
            .into(),
            "".into(),
        ),
    )
    .component("Dummy")
    .unwrap();

    assert_eq!(definition.globals().collect::<Vec<_>>(), vec!["My-Super_Global", "AliasedGlobal"]);

    assert!(definition.global_properties("not-there").is_none());
    {
        let expected_properties = vec![("the-property".to_string(), ValueType::Number)];
        let expected_callbacks = vec!["int-callback".to_string(), "my-callback".to_string()];

        let assert_properties_and_callbacks = |global_name| {
            assert_eq!(
                definition
                    .global_properties(global_name)
                    .map(|props| props.collect::<Vec<_>>())
                    .as_ref(),
                Some(&expected_properties)
            );
            assert_eq!(
                definition
                    .global_callbacks(global_name)
                    .map(|props| props.collect::<Vec<_>>())
                    .as_ref(),
                Some(&expected_callbacks)
            );
        };

        assert_properties_and_callbacks("My-Super-Global");
        assert_properties_and_callbacks("My_Super-Global");
        assert_properties_and_callbacks("AliasedGlobal");
    }

    let instance = definition.create().unwrap();
    assert_eq!(
        instance.set_global_property("My_Super-Global", "the_property", Value::Number(44.)),
        Ok(())
    );
    assert_eq!(
        instance.set_global_property("AliasedGlobal", "the_property", Value::Number(44.)),
        Ok(())
    );
    assert_eq!(
        instance.set_global_property("DontExist", "the-property", Value::Number(88.)),
        Err(SetPropertyError::NoSuchProperty)
    );

    assert_eq!(
        instance.set_global_property("My_Super-Global", "theproperty", Value::Number(88.)),
        Err(SetPropertyError::NoSuchProperty)
    );
    assert_eq!(
        instance.set_global_property("AliasedGlobal", "theproperty", Value::Number(88.)),
        Err(SetPropertyError::NoSuchProperty)
    );
    assert_eq!(
        instance.set_global_property("My_Super-Global", "the_property", Value::String("88".into())),
        Err(SetPropertyError::WrongType)
    );
    assert_eq!(
        instance.get_global_property("My-Super_Global", "yoyo"),
        Err(GetPropertyError::NoSuchProperty)
    );
    assert_eq!(
        instance.get_global_property("My-Super_Global", "the-property"),
        Ok(Value::Number(44.))
    );

    assert_eq!(
        instance.set_property("the-property", Value::Void),
        Err(SetPropertyError::NoSuchProperty)
    );
    assert_eq!(instance.get_property("the-property"), Err(GetPropertyError::NoSuchProperty));

    assert_eq!(
        instance.set_global_callback("DontExist", "the-property", |_| panic!()),
        Err(SetCallbackError::NoSuchCallback)
    );
    assert_eq!(
        instance.set_global_callback("My_Super_Global", "the-property", |_| panic!()),
        Err(SetCallbackError::NoSuchCallback)
    );
    assert_eq!(
        instance.set_global_callback("My_Super_Global", "yoyo", |_| panic!()),
        Err(SetCallbackError::NoSuchCallback)
    );

    assert_eq!(
        instance.invoke_global("DontExist", "the-property", &[]),
        Err(InvokeError::NoSuchCallable)
    );
    assert_eq!(
        instance.invoke_global("My_Super_Global", "the-property", &[]),
        Err(InvokeError::NoSuchCallable)
    );
    assert_eq!(
        instance.invoke_global("My_Super_Global", "yoyo", &[]),
        Err(InvokeError::NoSuchCallable)
    );

    // Alias to global don't crash (#8238)
    assert_eq!(instance.get_property("alias"), Err(GetPropertyError::NoSuchProperty));

    // Invoking a callback without a handler returns the return type's default
    assert_eq!(
        instance.invoke_global("My_Super_Global", "int-callback", &[]),
        Ok(Value::Number(0.))
    );
}

#[test]
fn call_functions() {
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let definition = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
    export global Gl {
        out property<string> q;
        public function foo-bar(a-a: string, b-b:int) -> string {
            q = a-a;
            return a-a + b-b;
        }
    }
    export component Test {
        out property<int> p;
        public function foo-bar(a: int, b:int) -> int {
            p = a;
            return a + b;
        }
    }"#
            .into(),
            "".into(),
        ),
    )
    .component("Test")
    .unwrap();

    assert_eq!(definition.functions().collect::<Vec<_>>(), ["foo-bar"]);
    assert_eq!(definition.global_functions("Gl").unwrap().collect::<Vec<_>>(), ["foo-bar"]);

    let instance = definition.create().unwrap();

    assert_eq!(
        instance.invoke("foo_bar", &[Value::Number(3.), Value::Number(4.)]),
        Ok(Value::Number(7.))
    );
    assert_eq!(instance.invoke("p", &[]), Err(InvokeError::NoSuchCallable));
    assert_eq!(instance.get_property("p"), Ok(Value::Number(3.)));

    assert_eq!(
        instance.invoke_global(
            "Gl",
            "foo_bar",
            &[Value::String("Hello".into()), Value::Number(10.)]
        ),
        Ok(Value::String("Hello10".into()))
    );
    assert_eq!(instance.get_global_property("Gl", "q"), Ok(Value::String("Hello".into())));
}

#[test]
fn component_definition_struct_properties() {
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let comp_def = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
    export struct Settings {
        string_value: string,
    }
    export component Dummy {
        in-out property <Settings> test;
    }"#
            .into(),
            "".into(),
        ),
    )
    .component("Dummy")
    .unwrap();

    let props = comp_def.properties().collect::<Vec<(_, _)>>();

    assert_eq!(props.len(), 1);
    assert_eq!(props[0].0, "test");
    assert_eq!(props[0].1, ValueType::Struct);

    let instance = comp_def.create().unwrap();

    let valid_struct: Struct =
        [("string_value".to_string(), Value::String("hello".into()))].iter().cloned().collect();

    assert_eq!(instance.set_property("test", Value::Struct(valid_struct.clone())), Ok(()));
    assert_eq!(instance.get_property("test").unwrap().value_type(), ValueType::Struct);

    assert_eq!(instance.set_property("test", Value::Number(42.)), Err(SetPropertyError::WrongType));

    let mut invalid_struct = valid_struct.clone();
    invalid_struct.set_field("other".into(), Value::Number(44.));
    assert_eq!(
        instance.set_property("test", Value::Struct(invalid_struct)),
        Err(SetPropertyError::WrongType)
    );
    let mut invalid_struct = valid_struct;
    invalid_struct.set_field("string_value".into(), Value::Number(44.));
    assert_eq!(
        instance.set_property("test", Value::Struct(invalid_struct)),
        Err(SetPropertyError::WrongType)
    );
}

#[test]
fn component_definition_model_properties() {
    use i_slint_core::model::*;
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    let comp_def = i_slint_compiler::poll_ready(compiler.build_from_source(
        "export component Dummy { in-out property <[int]> prop: [42, 12]; }".into(),
        "".into(),
    ))
    .component("Dummy")
    .unwrap();

    let props = comp_def.properties().collect::<Vec<(_, _)>>();
    assert_eq!(props.len(), 1);
    assert_eq!(props[0].0, "prop");
    assert_eq!(props[0].1, ValueType::Model);

    let instance = comp_def.create().unwrap();

    let int_model =
        Value::Model([Value::Number(14.), Value::Number(15.), Value::Number(16.)].into());
    let empty_model = Value::Model(ModelRc::new(VecModel::<Value>::default()));
    let model_with_string = Value::Model(VecModel::from_slice(&[
        Value::Number(1000.),
        Value::String("foo".into()),
        Value::Number(1111.),
    ]));

    #[track_caller]
    fn check_model(val: Value, r: &[f64]) {
        if let Value::Model(m) = val {
            assert_eq!(r.len(), m.row_count());
            for (i, v) in r.iter().enumerate() {
                assert_eq!(m.row_data(i).unwrap(), Value::Number(*v));
            }
        } else {
            panic!("{val:?} not a model");
        }
    }

    assert_eq!(instance.get_property("prop").unwrap().value_type(), ValueType::Model);
    check_model(instance.get_property("prop").unwrap(), &[42., 12.]);

    instance.set_property("prop", int_model).unwrap();
    check_model(instance.get_property("prop").unwrap(), &[14., 15., 16.]);

    assert_eq!(instance.set_property("prop", Value::Number(42.)), Err(SetPropertyError::WrongType));
    check_model(instance.get_property("prop").unwrap(), &[14., 15., 16.]);
    assert_eq!(instance.set_property("prop", model_with_string), Err(SetPropertyError::WrongType));
    check_model(instance.get_property("prop").unwrap(), &[14., 15., 16.]);

    assert_eq!(instance.set_property("prop", empty_model), Ok(()));
    check_model(instance.get_property("prop").unwrap(), &[]);
}

#[test]
fn lang_type_to_value_type() {
    use alloc::collections::BTreeMap;
    use i_slint_compiler::langtype::Struct as LangStruct;

    assert_eq!(ValueType::from(LangType::Void), ValueType::Void);
    assert_eq!(ValueType::from(LangType::Float32), ValueType::Number);
    assert_eq!(ValueType::from(LangType::Int32), ValueType::Number);
    assert_eq!(ValueType::from(LangType::Duration), ValueType::Number);
    assert_eq!(ValueType::from(LangType::Angle), ValueType::Number);
    assert_eq!(ValueType::from(LangType::PhysicalLength), ValueType::Number);
    assert_eq!(ValueType::from(LangType::LogicalLength), ValueType::Number);
    assert_eq!(ValueType::from(LangType::Percent), ValueType::Number);
    assert_eq!(ValueType::from(LangType::UnitProduct(Vec::new())), ValueType::Number);
    assert_eq!(ValueType::from(LangType::String), ValueType::String);
    assert_eq!(ValueType::from(LangType::Color), ValueType::Brush);
    assert_eq!(ValueType::from(LangType::Brush), ValueType::Brush);
    assert_eq!(ValueType::from(LangType::Array(Arc::new(LangType::Void))), ValueType::Model);
    assert_eq!(ValueType::from(LangType::Bool), ValueType::Bool);
    assert_eq!(
        ValueType::from(LangType::Struct(Arc::new(LangStruct::new(
            BTreeMap::default(),
            i_slint_compiler::langtype::StructName::None
        )))),
        ValueType::Struct
    );
    assert_eq!(ValueType::from(LangType::Image), ValueType::Image);
}

#[test]
fn test_multi_components() {
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = Compiler::default();
    compiler.set_edition((1, 20));
    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(
            r#"
        export struct Settings {
            string_value: string,
        }
        export global ExpGlo { in-out property <int> test: 42; }
        component Common {
            in-out property <Settings> settings: { string_value: "Hello", };
        }
        export component Xyz inherits Window {
            in-out property <int> aaa: 8;
        }
        export component Foo {

            in-out property <int> test: 42;
            c := Common {}
        }
        export component Bar inherits Window {
            in-out property <int> blah: 78;
            c := Common {}
        }
        "#
            .into(),
            PathBuf::from("hello.slint"),
        ),
    );

    assert!(!result.has_errors(), "Error {:?}", result.diagnostics().collect::<Vec<_>>());
    let mut components = result.component_names().collect::<Vec<_>>();
    components.sort();
    assert_eq!(components, vec!["Bar", "Xyz"]);
    let diag = result.diagnostics().collect::<Vec<_>>();
    assert_eq!(diag.len(), 1);
    assert_eq!(diag[0].level(), DiagnosticLevel::Warning);
    assert_eq!(
        diag[0].message(),
        "Exported component 'Foo' doesn't inherit Window. No code will be generated for it"
    );

    let comp1 = result.component("Xyz").unwrap();
    assert_eq!(comp1.name(), "Xyz");
    let instance1a = comp1.create().unwrap();
    let comp2 = result.component("Bar").unwrap();
    let instance2 = comp2.create().unwrap();
    let instance1b = comp1.create().unwrap();

    // globals are not shared between instances
    assert_eq!(instance1a.get_global_property("ExpGlo", "test"), Ok(Value::Number(42.0)));
    assert_eq!(instance1a.set_global_property("ExpGlo", "test", Value::Number(88.0)), Ok(()));
    assert_eq!(instance2.get_global_property("ExpGlo", "test"), Ok(Value::Number(42.0)));
    assert_eq!(instance1b.get_global_property("ExpGlo", "test"), Ok(Value::Number(42.0)));
    assert_eq!(instance1a.get_global_property("ExpGlo", "test"), Ok(Value::Number(88.0)));

    assert!(result.component("Settings").is_none());
    assert!(result.component("Foo").is_none());
    assert!(result.component("Common").is_none());
    assert!(result.component("ExpGlo").is_none());
    assert!(result.component("xyz").is_none());
}

#[cfg(all(test, feature = "internal"))]
pub(crate) fn compiler_with_debug_info() -> Compiler {
    let mut compiler = Compiler::default();
    compiler.set_overrides(
        i_slint_compiler::project_file::Overrides { debug_info: Some(true), ..Default::default() },
        i_slint_core::InternalToken,
    );
    compiler
}

#[cfg(all(test, feature = "internal-highlight"))]
fn compile(code: &str) -> (ComponentInstance, SourcePath) {
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = compiler_with_debug_info();
    compiler.set_style("fluent".into());
    let path = SourcePath::new("/tmp/test.slint");

    let compile_result = i_slint_compiler::poll_ready(compiler.build_from_source_path(
        Some(code.to_string()),
        path.clone(),
        i_slint_core::InternalToken,
    ));

    for d in &compile_result.diagnostics {
        eprintln!("{d}");
    }

    assert!(!compile_result.has_errors());

    let definition = compile_result.components().next().unwrap();
    let instance = definition.create().unwrap();

    (instance, path)
}

/// `component_positions` must return one rect per *instantiation*: a component
/// used twice yields only the queried use site's rect, and elements inside a
/// `for` yield one rect per row.
#[cfg(feature = "internal-highlight")]
#[test]
fn test_component_positions_instances_and_repeaters() {
    use i_slint_core::graphics::euclid;
    let code = r#"
component MyBox inherits Rectangle {
    width: 50px;
    height: 50px;
}

export component Foo3 inherits Window {
    width: 400px;
    height: 400px;
    b1 := MyBox { x: 0px; y: 0px; }
    b2 := MyBox { x: 200px; y: 200px; }
    for xo in [0, 1, 2]: Rectangle {
        x: xo * 10px;
        y: 300px;
        width: 10px;
        height: 10px;
    }
}"#;

    let (handle, path) = compile(code);

    let positions_at = |pattern: &str| {
        handle.component_positions(&i_slint_compiler::object_tree::ElementLocation {
            path: path.clone(),
            offset: (code.find(pattern).unwrap() as u32).into(),
        })
    };

    // Each MyBox use highlights only its own instance.
    let b1_rects = positions_at("MyBox { x: 0px");
    assert_eq!(b1_rects.len(), 1, "{b1_rects:?}");
    assert_eq!(b1_rects[0].rect.origin, euclid::point2(0., 0.));

    let b2_rects = positions_at("MyBox { x: 200px");
    assert_eq!(b2_rects.len(), 1, "{b2_rects:?}");
    assert_eq!(b2_rects[0].rect.origin, euclid::point2(200., 200.));

    // An element inside the component's definition maps to both uses.
    let def_rects = positions_at("Rectangle {\n    width: 50px");
    assert_eq!(def_rects.len(), 2, "{def_rects:?}");

    // A repeated element yields one rect per row, in root coordinates.
    let mut row_rects = positions_at("Rectangle {\n        x: xo");
    row_rects.sort_by(|a, b| a.rect.origin.x.total_cmp(&b.rect.origin.x));
    assert_eq!(row_rects.len(), 3, "{row_rects:?}");
    for (i, r) in row_rects.iter().enumerate() {
        assert_eq!(r.rect.origin, euclid::point2(i as f32 * 10., 300.));
        assert_eq!(r.rect.size, euclid::size2(10., 10.));
    }

    // component_positions covers the same shapes, and an offset outside any
    // element matches nothing.
    let offset = code.find("Rectangle {\n        x: xo").unwrap() as u32;
    assert_eq!(
        handle
            .component_positions(&i_slint_compiler::object_tree::ElementLocation {
                path: path.clone(),
                offset: offset.into()
            })
            .len(),
        3
    );
    assert!(
        handle
            .component_positions(&i_slint_compiler::object_tree::ElementLocation {
                path: path.clone(),
                offset: (code.len() as u32 - 1).into()
            })
            .is_empty()
    );
}

#[cfg(feature = "internal-highlight")]
#[test]
fn component_positions_survive_compilation_result_round_trip() {
    use i_slint_core::graphics::euclid;

    i_slint_backend_testing::init_no_event_loop();
    let code = r#"
component Base inherits Rectangle {
    width: 50px;
    height: 40px;
}

component Derived inherits Base { }

export component App inherits Window {
    width: 400px;
    height: 300px;
    in property <bool> show-conditional: true;
    first := Derived { x: 10px; y: 20px; }
    second := Derived { x: 200px; y: 100px; }
    if root.show-conditional: conditional := Rectangle {
        x: 100px;
        y: 200px;
        width: 20px;
        height: 30px;
    }
    optimized := Rectangle {
        x: 300px;
        y: 10px;
        width: 30px;
        height: 20px;
        background: red;
        redundant := Rectangle { }
    }
    for column in [0, 1]: Derived {
        x: column * 60px;
        y: 250px;
    }
    for column in [0, 1]: Derived {
        x: 150px + column * 60px;
        y: 250px;
    }
}
"#;
    let path = PathBuf::from("/virtual/round-trip.slint");
    let compiler = compiler_with_debug_info();
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), path.clone()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let result = CompilationResult::from(result.into_send());
    let instance = result.component("App").unwrap().create().unwrap();

    let positions_at = |pattern: &str, inside_pattern: usize| {
        let offset = code.find(pattern).unwrap() + inside_pattern;
        instance.component_positions(&i_slint_compiler::object_tree::ElementLocation {
            path: SourcePath::new(&path),
            offset: (offset as u32).into(),
        })
    };

    let first = positions_at("Derived { x: 10px", 2);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].rect.origin, euclid::point2(10., 20.));
    let second = positions_at("Derived { x: 200px", 2);
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(second[0].rect.origin, euclid::point2(200., 100.));

    let definition = positions_at("Rectangle {\n    width: 50px", 3);
    assert_eq!(definition.len(), 6, "{definition:?}");

    let conditional_offset = code.find("Rectangle {\n        x: 100px").unwrap() as u32 + 4;
    let conditional =
        instance.component_positions(&i_slint_compiler::object_tree::ElementLocation {
            path: SourcePath::new(&path),
            offset: conditional_offset.into(),
        });
    assert_eq!(conditional.len(), 1, "{conditional:?}");
    assert_eq!(conditional[0].rect.origin, euclid::point2(100., 200.));

    let optimized = positions_at("Rectangle {\n        x: 300px", 3);
    let redundant = positions_at("Rectangle { }", 3);
    assert_eq!(optimized.len(), 1, "{optimized:?}");
    assert_eq!(redundant.len(), 1, "{redundant:?}");
    assert_eq!(redundant[0].rect, optimized[0].rect);

    let assert_repeated_positions = |mut positions: Vec<crate::highlight::HighlightedRect>,
                                     expected_x_positions| {
        positions.sort_by(|left, right| left.rect.origin.x.total_cmp(&right.rect.origin.x));
        assert_eq!(positions.len(), 2, "{positions:?}");
        for (geometry, expected_x) in positions.iter().zip(expected_x_positions) {
            assert_eq!(geometry.rect.origin, euclid::point2(expected_x, 250.));
        }
    };
    for (pattern, expected_x_positions) in
        [("Derived {\n        x: column", [0., 60.]), ("Derived {\n        x: 150px", [150., 210.])]
    {
        assert_repeated_positions(positions_at(pattern, 2), expected_x_positions);
    }
}

#[cfg(feature = "internal-highlight")]
#[test]
fn component_positions_resolve_imported_sources_after_round_trip() {
    use i_slint_core::graphics::euclid;

    i_slint_backend_testing::init_no_event_loop();
    let imported_code = r#"
export component Imported inherits Rectangle {
    width: 40px;
    height: 30px;
}
"#;
    let main_code = r#"
import { Imported } from "lib.slint";

export component App inherits Window {
    width: 200px;
    height: 200px;
    Imported { x: 25px; y: 35px; }
}
"#;
    let main_path = PathBuf::from("/virtual/main.slint");
    let imported_path = PathBuf::from("/virtual/lib.slint");
    let mut compiler = compiler_with_debug_info();
    compiler.set_file_loader({
        let imported_path = imported_path.clone();
        move |path| {
            let source = (path == imported_path).then(|| Ok(imported_code.to_owned()));
            Box::pin(core::future::ready(source))
        }
    });
    let result = i_slint_compiler::poll_ready(
        compiler.build_from_source(main_code.into(), main_path.clone()),
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let result = CompilationResult::from(result.into_send());
    let instance = result.component("App").unwrap().create().unwrap();

    for (path, code, pattern) in [
        (&main_path, main_code, "Imported { x: 25px"),
        (&imported_path, imported_code, "Rectangle"),
    ] {
        let offset = code.find(pattern).unwrap() as u32;
        let positions =
            instance.component_positions(&i_slint_compiler::object_tree::ElementLocation {
                path: SourcePath::new(path),
                offset: offset.into(),
            });
        assert_eq!(positions.len(), 1, "{positions:?}");
        assert_eq!(positions[0].rect.origin, euclid::point2(25., 35.));
        assert_eq!(positions[0].rect.size, euclid::size2(40., 30.));
    }
}

#[cfg(feature = "internal-highlight")]
#[test]
fn inlined_repeated_source_resolves_each_repeater_once() {
    use i_slint_compiler::diagnostics::BuildDiagnostics;
    use i_slint_compiler::generator::OutputFormat;
    use i_slint_core::graphics::euclid;

    i_slint_backend_testing::init_no_event_loop();
    let code = r#"
component RepeatedBox inherits Rectangle {
    width: 60px;
    height: 20px;
    for value in [0, 1]: Rectangle {
        x: value * 20px;
        y: 0px;
        width: 10px;
        height: 10px;
    }
}

export component App inherits Window {
    width: 200px;
    height: 100px;
    first := RepeatedBox { x: 10px; y: 20px; }
    second := RepeatedBox { x: 100px; y: 20px; }
}
"#;
    let path = SourcePath::new("/virtual/inlined-repeaters.slint");
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node =
        i_slint_compiler::parser::parse(code.into(), Some(path.clone()), None, &mut diagnostics);
    let mut compiler_configuration =
        i_slint_compiler::CompilerConfiguration::new(OutputFormat::Interpreter);
    compiler_configuration.debug_info = true;
    compiler_configuration.inline_all_elements = true;
    let (document, diagnostics, _) =
        i_slint_compiler::poll_ready(i_slint_compiler::compile_syntax_node(
            syntax_node,
            diagnostics,
            compiler_configuration.clone(),
        ));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let definition = crate::component::build_from_document(
        &document,
        &compiler_configuration,
        Default::default(),
        AnimationMode::Running,
    )
    .into_iter()
    .next()
    .expect("component definition");
    let definition = ComponentDefinition { inner: Rc::new(definition) };

    let repeated_offset = code.find("Rectangle {\n        x: value").unwrap();
    let matching_repeated_elements = definition
        .inner
        .compilation_unit
        .sub_components
        .iter()
        .flat_map(|sub_component| sub_component.debug_info.iter())
        .flat_map(|debug_info| debug_info.repeated_elements.iter())
        .filter(|source_location| {
            source_location
                .source_file
                .as_ref()
                .is_some_and(|source_file| source_file.path() == &path)
                && source_location.span.offset == repeated_offset
        })
        .count();
    assert_eq!(matching_repeated_elements, 2);

    let instance = definition.create().unwrap();
    let mut positions =
        instance.component_positions(&i_slint_compiler::object_tree::ElementLocation {
            path: path.clone(),
            offset: (repeated_offset as u32 + 3).into(),
        });
    positions.sort_by(|left, right| left.rect.origin.x.total_cmp(&right.rect.origin.x));
    assert_eq!(positions.len(), 4, "{positions:?}");
    for (geometry, expected_x) in positions.iter().zip([10., 30., 100., 120.]) {
        assert_eq!(geometry.rect.origin, euclid::point2(expected_x, 20.));
    }
}

#[cfg(test)]
mod project_file_tests {

    use super::Compiler;
    use crate::prelude::*;
    use i_slint_compiler::project_file::FILE_NAME;
    use std::path::Path;

    fn with_project(project: &str, f: impl FnOnce(&Path)) {
        let directory = tempfile::TempDir::new().unwrap();
        let root = std::fs::canonicalize(directory.path()).unwrap();
        std::fs::write(root.join(FILE_NAME), project).unwrap();
        f(&root);
    }

    fn compile(root: &Path, source: &str) -> super::CompilationResult {
        let main = root.join("main.slint");
        std::fs::write(&main, source).unwrap();
        i_slint_compiler::poll_ready(Compiler::default().build_from_path(root))
    }

    #[test]
    #[allow(deprecated)]
    fn missing_source_files_have_no_line_or_column() {
        with_project(r#"{"edition":"1.20"}"#, |root| {
            let source = root.join("missing.slint");
            let result = i_slint_compiler::poll_ready(Compiler::default().build_from_path(&source));
            assert!(result.has_errors());
            let mut compiler = super::ComponentCompiler::new();
            assert!(i_slint_compiler::poll_ready(compiler.build_from_path(&source)).is_none());
            for diagnostics in
                [result.diagnostics().collect::<Vec<_>>(), compiler.diagnostics().clone()]
            {
                assert_eq!(diagnostics.len(), 1);
                assert!(diagnostics[0].message().starts_with("Could not load"));
                assert_eq!(diagnostics[0].source_file(), Some(source.as_path()));
                assert_eq!(diagnostics[0].line_column(), (0, 0));
            }
        });
    }

    /// Edition 1.19 reports the inner binding loop as an error, 1.18 only warns.
    const EDITION_DEPENDENT_BODY: &str = "export component Main inherits Window {
        HorizontalLayout { Rectangle { VerticalLayout { Rectangle { width: parent.width; } } } }
    }";

    #[test]
    fn set_edition_wins_over_the_project_file() {
        with_project(r#"{"edition":"1.18","main":"main.slint"}"#, |root| {
            std::fs::write(root.join("main.slint"), EDITION_DEPENDENT_BODY).unwrap();
            let build = |edition: Option<(u32, u32)>| {
                let mut compiler = Compiler::default();
                if let Some(edition) = edition {
                    compiler.set_edition(edition);
                }
                i_slint_compiler::poll_ready(compiler.build_from_path(root))
            };
            assert!(!build(None).has_errors());
            assert!(build(Some((1, 19))).has_errors());
            let newer = build(Some((999, 0)));
            let messages = newer.diagnostics().map(|d| d.message().to_string()).collect::<Vec<_>>();
            assert!(
                messages.iter().any(|m| m.starts_with("The edition is 999.0, newer than Slint")),
                "{messages:?}"
            );
        });
    }

    #[test]
    fn a_rust_file_uses_the_edition_of_its_macro() {
        let directory = tempfile::TempDir::new().unwrap();
        let main = directory.path().join("main.rs");
        let build = |attribute: &str| {
            let source = format!("slint::slint! {{ {attribute} {EDITION_DEPENDENT_BODY} }}");
            std::fs::write(&main, source).unwrap();
            i_slint_compiler::poll_ready(Compiler::default().build_from_path(&main))
        };
        assert!(!build("").has_errors());
        assert!(!build(r#"#[edition = "1.18"]"#).has_errors());
        assert!(build(r#"#[style = "fluent"] #[edition = "1.20"]"#).has_errors());
        let invalid = build(r#"#[edition = "1.19.0"]"#);
        let messages = invalid.diagnostics().map(|d| d.message().to_string()).collect::<Vec<_>>();
        assert!(
            messages.iter().any(|m| m.starts_with("'1.19.0' is not a Slint edition")),
            "{messages:?}"
        );
    }

    #[cfg(feature = "internal")]
    fn compile_source(
        compiler: &Compiler,
        path: super::SourcePath,
        static_compilation: bool,
        source: &str,
    ) -> super::CompilationResult {
        let source = source.into();
        if static_compilation {
            i_slint_compiler::poll_ready(compiler.build(
                Some(source),
                path,
                super::AnimationMode::Static,
                compiler.project_root.clone(),
                false,
            ))
            .0
        } else {
            i_slint_compiler::poll_ready(compiler.build_from_source_path(
                Some(source),
                path,
                i_slint_core::InternalToken,
            ))
        }
    }

    #[cfg(feature = "internal")]
    #[test]
    fn public_file_loader_only_receives_imports() {
        let directory = tempfile::TempDir::new().unwrap();
        let main = directory.path().join("main.slint");
        let source =
            r#"import { Shared } from "lib.slint"; export component Main inherits Shared {}"#;
        std::fs::write(&main, source).unwrap();
        std::fs::write(directory.path().join(FILE_NAME), r#"{"edition":"1.20"}"#).unwrap();
        for remote in [false, true] {
            let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let loader_calls = calls.clone();
            let mut compiler = Compiler::default();
            compiler.set_file_loader(move |path| {
                loader_calls.borrow_mut().push(path.to_path_buf());
                let source = if path.file_name() == Some(std::ffi::OsStr::new("lib.slint")) {
                    "export component Shared inherits Window {}"
                } else {
                    ""
                }
                .to_string();
                Box::pin(async move { Some(Ok(source)) })
            });
            let result = if remote {
                i_slint_compiler::poll_ready(compiler.build_from_source_path(
                    Some(source.into()),
                    super::SourcePath::new("https://example.invalid/ui/main.slint"),
                    i_slint_core::InternalToken,
                ))
            } else {
                i_slint_compiler::poll_ready(compiler.build_from_path(&main))
            };
            assert!(!result.has_errors(), "{result:?}");
            assert!(result.component("Main").is_some());
            let calls = calls.borrow();
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert_eq!(calls[0].file_name(), Some(std::ffi::OsStr::new("lib.slint")));
        }
    }

    #[cfg(feature = "internal")]
    #[test]
    fn directory_compilation_reads_its_entry_through_the_loader() {
        let directory = tempfile::TempDir::new().unwrap();
        let manifest = directory.path().join(FILE_NAME);
        let entry = directory.path().join("main.slint");
        std::fs::write(&manifest, r#"{"edition":"1.20","main":"main.slint"}"#).unwrap();
        let loader_entry = entry.clone();
        let mut compiler = Compiler::default();
        compiler.set_project_file_loader(
            std::rc::Rc::new(move |path| {
                let contents = if path.as_native_path() == Some(loader_entry.as_path()) {
                    Ok("export component Main inherits Window {}".into())
                } else {
                    Err(std::io::ErrorKind::NotFound.into())
                };
                Box::pin(async move { Some(contents) })
            }),
            i_slint_core::InternalToken,
        );
        let result = i_slint_compiler::poll_ready(compiler.build_from_path(directory.path()));
        assert!(!result.has_errors(), "{result:?}");
        assert!(result.component("Main").is_some());
        for dependency in [&manifest, &entry] {
            assert!(result.watch_paths.contains(&super::SourcePath::new(dependency)));
        }
    }

    #[cfg(feature = "internal")]
    #[test]
    fn from_json_files_are_watched() {
        let directory = tempfile::TempDir::new().unwrap();
        let entry = directory.path().join("main.slint");
        let json = directory.path().join("data.json");
        std::fs::write(
            &entry,
            r#"export component Main inherits Window {
                in property <string> greeting: @from-json("data.json").greeting;
            }"#,
        )
        .unwrap();
        std::fs::write(&json, r#"{ "greeting": "hello" }"#).unwrap();
        let result = i_slint_compiler::poll_ready(Compiler::default().build_from_path(&entry));
        assert!(!result.has_errors(), "{result:?}");
        assert!(
            result.watch_paths.contains(&super::SourcePath::new(&json)),
            "{:?}",
            result.watch_paths
        );
    }

    #[cfg(feature = "internal")]
    #[test]
    fn a_project_file_url_compiles_its_main_file_through_the_loader() {
        let manifest = super::SourcePath::new("https://example.invalid/project/slint-project.json");
        let entry = super::SourcePath::new("https://example.invalid/project/ui/main.slint");
        let mut compiler = Compiler::default();
        compiler.set_project_file_loader(
            std::rc::Rc::new({
                let (manifest, entry) = (manifest.clone(), entry.clone());
                move |path| {
                    let contents = if path == manifest {
                        Ok(r#"{"edition":"1.20", /* comment */ "main":"ui/main.slint"}"#.into())
                    } else if path == entry {
                        Ok("export component Main inherits Window {}".into())
                    } else {
                        Err(std::io::ErrorKind::NotFound.into())
                    };
                    Box::pin(async move { Some(contents) })
                }
            }),
            i_slint_core::InternalToken,
        );
        let result = i_slint_compiler::poll_ready(compiler.build_from_source_path(
            None,
            manifest.clone(),
            i_slint_core::InternalToken,
        ));
        assert!(!result.has_errors(), "{result:?}");
        assert!(result.component("Main").is_some());
        for dependency in [&manifest, &entry] {
            assert!(result.watch_paths.contains(dependency));
        }
    }

    #[cfg(feature = "internal")]
    #[test]
    fn source_compilers_read_current_loader_settings_and_replace_overrides() {
        let source = "export component Main inherits Window { ComponentContainer {} }";
        use i_slint_compiler::{project_file::Overrides, source_path::SourcePath};
        for path in [
            SourcePath::new("/virtual/main.slint"),
            SourcePath::new("https://example.invalid/ui/main.slint"),
        ] {
            for static_compilation in [false, true] {
                let manifest = path.parent().join(FILE_NAME).unwrap();
                let current_experimental = std::rc::Rc::new(std::cell::RefCell::new("[]"));
                let mut compiler = Compiler::default();
                compiler.set_project_root(Some(path.parent()), i_slint_core::InternalToken);
                let loader_experimental = current_experimental.clone();
                let loader_manifest = manifest.clone();
                compiler.project_file_loader = Some(std::rc::Rc::new(move |path| {
                    let contents = if path == loader_manifest {
                        Ok(format!(
                            r#"{{"edition":"1.20","experimental-features":{}}}"#,
                            loader_experimental.borrow()
                        ))
                    } else {
                        Err(std::io::ErrorKind::NotFound.into())
                    };
                    Box::pin(async move { Some(contents) })
                }));
                assert!(
                    compile_source(&compiler, path.clone(), static_compilation, source)
                        .has_errors()
                );
                compiler.set_overrides(
                    Overrides {
                        style: Some("fluent".into()),
                        project: i_slint_compiler::project_file::ProjectFileData {
                            experimental_features: Some(
                                i_slint_compiler::ExperimentalFeature::ComponentContainer.into(),
                            ),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    i_slint_core::InternalToken,
                );
                compiler.set_include_paths(vec!["previous-include".into()]);
                compiler.set_library_paths(std::collections::HashMap::from([(
                    "previous".into(),
                    "previous-library".into(),
                )]));
                assert!(
                    !compile_source(&compiler, path.clone(), static_compilation, source)
                        .has_errors()
                );
                compiler.set_overrides(Overrides::default(), i_slint_core::InternalToken);
                assert!(compiler.style().is_none());
                assert!(compiler.include_paths().is_empty());
                assert!(compiler.library_paths().is_empty());
                assert!(
                    compile_source(&compiler, path.clone(), static_compilation, source)
                        .has_errors()
                );
                *current_experimental.borrow_mut() = r#"["component-container"]"#;
                let result = compile_source(&compiler, path.clone(), static_compilation, source);
                assert!(!result.has_errors(), "{result:?}");
                assert!(result.watch_paths.contains(&manifest));
            }
        }
    }

    #[cfg(feature = "internal")]
    #[test]
    fn attempted_manifests_are_dependencies_even_when_missing_or_invalid() {
        let source = "export component Main inherits Window {}";
        use super::SourcePath;
        let path = SourcePath::new("https://example.invalid/ui/main.slint");
        let manifest = path.parent().join(FILE_NAME).unwrap();
        for invalid in [false, true] {
            for static_compilation in [false, true] {
                let mut compiler = Compiler::default();
                compiler.set_project_root(Some(path.parent()), i_slint_core::InternalToken);
                compiler.project_file_loader = Some(std::rc::Rc::new(move |_| {
                    Box::pin(async move {
                        Some(if invalid {
                            Ok("{".into())
                        } else {
                            Err(std::io::ErrorKind::NotFound.into())
                        })
                    })
                }));
                let result = compile_source(&compiler, path.clone(), static_compilation, source);
                assert_eq!(result.has_errors(), invalid, "{result:?}");
                assert!(result.watch_paths.contains(&manifest));
            }
        }
    }

    #[cfg(feature = "internal")]
    #[test]
    fn native_compilation_does_not_watch_missing_ancestor_manifests() {
        let directory = tempfile::TempDir::new().unwrap();
        let manifest = directory.path().join(FILE_NAME);
        let main = directory.path().join("main.slint");
        let compiler = Compiler::default();
        let source = "export component Main inherits Window {}";
        for contents in [None, Some(r#"{"edition":"1.20"}"#), Some("{")] {
            if let Some(contents) = contents {
                std::fs::write(&manifest, contents).unwrap();
            }
            let result = i_slint_compiler::poll_ready(
                compiler.build_from_source(source.into(), main.clone()),
            );
            assert!(!result.has_errors(), "{result:?}");
            let expected_paths = vec![super::SourcePath::new(&main)];
            let native_paths = result
                .watch_paths
                .iter()
                .filter(|path| path.as_native_path().is_some())
                .collect::<Vec<_>>();
            assert_eq!(native_paths.len(), expected_paths.len(), "{native_paths:?}");
            for path in expected_paths {
                assert!(result.watch_paths.contains(&path));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_root_relative_manifest_source_is_an_error() {
        let result = i_slint_compiler::poll_ready(
            Compiler::default()
                .build_from_source("{}".into(), r"\project\slint-project.json".into()),
        );
        assert!(result.has_errors(), "{result:?}");
        assert_eq!(
            result
                .diagnostics()
                .map(|diagnostic| diagnostic.message().to_string())
                .collect::<Vec<_>>(),
            [format!(
                "A `{FILE_NAME}` cannot be compiled directly; pass its directory instead ({})",
                Path::new(r"\project\slint-project.json").parent().unwrap().display()
            )]
        );
        assert_eq!(result.components().count(), 0);
    }

    #[test]
    fn a_relative_manifest_source_is_an_error() {
        let current_directory = std::env::current_dir().unwrap();
        let directory = tempfile::tempdir_in(&current_directory).unwrap();
        let manifest = directory.path().join(FILE_NAME);
        std::fs::write(&manifest, "{").unwrap();
        let relative_manifest = manifest.strip_prefix(&current_directory).unwrap().to_path_buf();
        let result = i_slint_compiler::poll_ready(
            Compiler::default().build_from_source("{}".into(), relative_manifest),
        );
        assert!(result.has_errors(), "{result:?}");
        assert_eq!(
            result
                .diagnostics()
                .map(|diagnostic| diagnostic.message().to_string())
                .collect::<Vec<_>>(),
            [format!(
                "A `{FILE_NAME}` cannot be compiled directly; pass its directory instead ({})",
                manifest.strip_prefix(&current_directory).unwrap().parent().unwrap().display()
            )]
        );
        assert_eq!(result.components().count(), 0);
    }

    #[cfg(feature = "internal")]
    #[test]
    fn internal_source_compilers_load_only_the_explicit_root() {
        use super::SourcePath;
        let source = "export component Main inherits Window {}";
        for root in [
            SourcePath::new("/virtual/project"),
            SourcePath::new("https://example.invalid/project/"),
        ] {
            let main = root.join("ui/main.slint").unwrap();
            let manifest = root.join(FILE_NAME).unwrap();
            for manifest_contents in
                [r#"{"edition":"1.20"}"#, r#"{"edition":"1.20","main":"other.slint"}"#]
            {
                for (project_root, static_compilation) in [
                    (root.clone(), false),
                    (root.clone(), true),
                    (manifest.clone(), false),
                    (manifest.clone(), true),
                ] {
                    let requested = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
                    let loader_requested = requested.clone();
                    let loader_manifest = manifest.clone();
                    let mut compiler = Compiler::default();
                    compiler.set_project_root(Some(project_root), i_slint_core::InternalToken);
                    compiler.set_project_file_loader(
                        std::rc::Rc::new(move |path| {
                            loader_requested.borrow_mut().push(path.clone());
                            let contents = if path == loader_manifest {
                                Ok(manifest_contents.into())
                            } else {
                                Ok("{".into())
                            };
                            Box::pin(async move { Some(contents) })
                        }),
                        i_slint_core::InternalToken,
                    );
                    let result =
                        compile_source(&compiler, main.clone(), static_compilation, source);
                    assert!(!result.has_errors(), "{result:?}");
                    assert!(result.component("Main").is_some());
                    assert!(result.watch_paths.contains(&manifest));
                    assert_eq!(*requested.borrow(), vec![manifest.clone()]);
                }
            }
        }
    }

    #[cfg(feature = "internal")]
    #[test]
    fn explicit_root_switch_and_clear_replace_project_settings() {
        let source = "export component Main inherits Window { ComponentContainer {} }";
        let main = super::SourcePath::new("https://example.invalid/ui/main.slint");
        let disabled_root = super::SourcePath::new("https://example.invalid/disabled/");
        let enabled_root = super::SourcePath::new("https://example.invalid/enabled/");
        let enabled_manifest = enabled_root.join(FILE_NAME).unwrap();
        let mut compiler = Compiler::default();
        compiler.set_project_file_loader(
            std::rc::Rc::new(move |path| {
                let contents = if path == enabled_manifest {
                    Ok(r#"{"edition":"1.20","experimental-features":["component-container"]}"#
                        .into())
                } else {
                    Ok(r#"{"edition":"1.20","experimental-features":[]}"#.into())
                };
                Box::pin(async move { Some(contents) })
            }),
            i_slint_core::InternalToken,
        );
        for (root, has_errors) in
            [(Some(disabled_root), true), (Some(enabled_root), false), (None, true)]
        {
            compiler.set_project_root(root, i_slint_core::InternalToken);
            let result = compile_source(&compiler, main.clone(), false, source);
            assert_eq!(result.has_errors(), has_errors, "{result:?}");
        }
    }

    #[test]
    fn the_project_file_include_paths_are_used() {
        with_project(
            r#"{ "edition": "1.20", "main": "main.slint", "include-paths": ["include"] }"#,
            |root| {
                let include = root.join("include");
                std::fs::create_dir_all(&include).unwrap();
                std::fs::write(include.join("shared.slint"), "export component Shared { }")
                    .unwrap();

                let result = compile(
                    root,
                    r#"import { Shared } from "shared.slint";
                   export component Main inherits Window { Shared { } }"#,
                );
                assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
            },
        );
    }

    #[test]
    fn explicit_empty_include_paths_win_for_both_interpreter_compilers() {
        with_project(r#"{"edition":"1.20","include-paths":["include"]}"#, |root| {
            let include = root.join("include");
            std::fs::create_dir_all(&include).unwrap();
            std::fs::write(include.join("shared.slint"), "export component Shared {}").unwrap();
            let source = r#"import { Shared } from "shared.slint";
                export component Main inherits Window { Shared {} }"#;
            let main = root.join("main.slint");
            std::fs::write(&main, source).unwrap();
            let mut compiler = Compiler::default();
            compiler.set_include_paths(vec![]);
            assert!(compiler.include_paths().is_empty());
            let result = i_slint_compiler::poll_ready(compiler.build_from_path(&main));
            assert!(result.has_errors());
            assert!(
                result
                    .diagnostics()
                    .any(|diagnostic| diagnostic.message().contains("shared.slint"))
            );

            #[allow(deprecated)]
            let mut compiler = super::ComponentCompiler::new();
            #[allow(deprecated)]
            compiler.set_include_paths(vec![]);
            #[allow(deprecated)]
            let result = i_slint_compiler::poll_ready(compiler.build_from_path(&main));
            assert!(result.is_none());
            #[allow(deprecated)]
            let missing_import = compiler
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.message().contains("shared.slint"));
            assert!(missing_import);
        });
    }

    #[cfg(feature = "internal")]
    #[test]
    fn explicit_empty_include_paths_apply_to_source_path_compilation() {
        with_project(r#"{ "edition": "1.20" }"#, |root| {
            let include_directory = root.join("include");
            std::fs::create_dir(&include_directory).unwrap();
            std::fs::write(include_directory.join("shared.slint"), "export component Shared {}")
                .unwrap();
            let source =
                "import { Shared } from \"shared.slint\"; export component Main inherits Shared {}";
            for path in [
                super::SourcePath::new(root.join("main.slint")),
                super::SourcePath::new("https://example.invalid/main.slint"),
            ] {
                for static_compilation in [false, true] {
                    let mut compiler = Compiler::default();
                    compiler.compiler_configuration(i_slint_core::InternalToken).include_paths =
                        vec![include_directory.clone()];
                    compiler.set_include_paths(Vec::new());
                    let result = if static_compilation {
                        i_slint_compiler::poll_ready(compiler.build(
                            Some(source.into()),
                            path.clone(),
                            super::AnimationMode::Static,
                            compiler.project_root.clone(),
                            false,
                        ))
                        .0
                    } else {
                        i_slint_compiler::poll_ready(compiler.build_from_source_path(
                            Some(source.into()),
                            path.clone(),
                            i_slint_core::InternalToken,
                        ))
                    };
                    assert!(result.has_errors());
                    assert!(
                        result
                            .diagnostics()
                            .any(|diagnostic| diagnostic.message().contains("shared.slint"))
                    );
                }
            }
        });
    }

    #[test]
    fn the_project_file_fonts_must_exist() {
        with_project(
            r#"{ "edition": "1.20", "main": "main.slint", "fonts": ["Font.ttf", "Missing.ttf"] }"#,
            |root| {
                std::fs::write(root.join("Font.ttf"), "").unwrap();
                let result = compile(root, "export component Main inherits Window { }");
                let errors: Vec<_> = result
                    .diagnostics()
                    .filter(|d| d.level() == super::DiagnosticLevel::Error)
                    .collect();
                assert_eq!(errors.len(), 1, "{errors:?}");
                assert!(errors[0].message().contains("Missing.ttf"), "{errors:?}");
                assert_eq!(errors[0].source_file(), Some(root.join(FILE_NAME).as_path()));
                assert_eq!(errors[0].line_column(), (1, 66));
            },
        );
    }

    #[test]
    fn an_invalid_project_file_is_reported() {
        with_project("{", |root| {
            let result = compile(root, "export component Main inherits Window { }");
            assert!(result.has_errors());
            let project_file = root.join(FILE_NAME);
            assert!(result.diagnostics().any(|diagnostic| {
                diagnostic.source_file() == Some(project_file.as_path())
                    && diagnostic.message().contains("EOF while parsing an object")
            }));
        });
    }

    // The C++ interpreter API goes through the deprecated ComponentCompiler.
    #[test]
    fn the_deprecated_compiler_reads_the_project_file() {
        with_project(
            r#"{ "edition": "1.20", "main": "main.slint", "include-paths": ["include"] }"#,
            |root| {
                std::fs::create_dir(root.join("include")).unwrap();
                std::fs::write(root.join("include/shared.slint"), "export component Shared {}")
                    .unwrap();
                let main = root.join("main.slint");
                std::fs::write(&main, r#"import { Shared } from "shared.slint"; export component Main inherits Window { Shared {} }"#).unwrap();

                #[allow(deprecated)]
                let mut compiler = super::ComponentCompiler::new();
                #[allow(deprecated)]
                let definition = i_slint_compiler::poll_ready(compiler.build_from_path(root));
                assert!(definition.is_some());
            },
        );
    }

    #[test]
    fn a_project_directory_compiles_its_main_file() {
        with_project(r#"{ "edition": "1.20", "main": "ui/main.slint" }"#, |root| {
            std::fs::create_dir_all(root.join("ui")).unwrap();
            std::fs::write(root.join("ui/main.slint"), "export component Main inherits Window { }")
                .unwrap();

            let result = i_slint_compiler::poll_ready(Compiler::default().build_from_path(root));
            assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
            assert!(result.component_names().any(|name| name == "Main"));
        });
    }

    #[test]
    fn a_project_directory_without_an_entry_is_an_error() {
        with_project(r#"{"edition":"1.20"}"#, |root| {
            let result = i_slint_compiler::poll_ready(Compiler::default().build_from_path(root));
            assert!(result.has_errors());
            assert!(
                result
                    .diagnostics()
                    .any(|diagnostic| diagnostic.message().contains("has no 'main' to compile"))
            );
            assert_eq!(result.components().count(), 0);
        });
    }

    #[test]
    fn a_project_file_path_loads_its_main_file() {
        with_project(r#"{"edition": "1.20", "main":"main.slint"}"#, |root| {
            std::fs::write(root.join("main.slint"), "export component Main inherits Window { }")
                .unwrap();
            let result = i_slint_compiler::poll_ready(
                Compiler::default().build_from_path(root.join(FILE_NAME)),
            );
            assert!(!result.has_errors(), "{result:?}");
            assert!(result.component_names().any(|name| name == "Main"));
        });
    }

    #[test]
    fn the_deprecated_compiler_compiles_the_main_file_of_a_project_directory() {
        with_project(r#"{ "edition": "1.20", "main": "main.slint" }"#, |root| {
            std::fs::write(root.join("main.slint"), "export component Main inherits Window { }")
                .unwrap();

            #[allow(deprecated)]
            let mut compiler = super::ComponentCompiler::new();
            #[allow(deprecated)]
            let definition = i_slint_compiler::poll_ready(compiler.build_from_path(root));
            assert_eq!(
                definition.map(|definition| definition.name().to_string()),
                Some("Main".into())
            );
        });
    }

    #[test]
    fn no_project_file_keeps_the_defaults() {
        let directory = tempfile::TempDir::new().unwrap();
        let root = std::fs::canonicalize(directory.path()).unwrap();
        let main = root.join("main.slint");
        std::fs::write(&main, "export component Main inherits Window { }").unwrap();
        let result = i_slint_compiler::poll_ready(Compiler::default().build_from_path(&main));
        assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    }

    #[test]
    fn relative_directory_inputs_compile() {
        if std::env::var_os("SLINT_INTERPRETER_PROJECT_ROOT_TEST").is_some() {
            for input in [".", "ui/.."] {
                let result =
                    i_slint_compiler::poll_ready(Compiler::default().build_from_path(input));
                assert!(!result.has_errors(), "{result:?}");
                assert!(result.component("Main").is_some());
            }
            return;
        }

        let project_directory = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(project_directory.path().join("ui")).unwrap();
        std::fs::write(
            project_directory.path().join(FILE_NAME),
            r#"{"edition":"1.20","main":"main.slint"}"#,
        )
        .unwrap();
        std::fs::write(
            project_directory.path().join("main.slint"),
            "export component Main inherits Window { }",
        )
        .unwrap();

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .current_dir(project_directory.path())
            .env("SLINT_INTERPRETER_PROJECT_ROOT_TEST", "1")
            .args(["--exact", "api::project_file_tests::relative_directory_inputs_compile"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}
