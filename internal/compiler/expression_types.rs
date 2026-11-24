// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! The types that both the expression tree and the LLR use:
//! units, operators, layout orientations, easing curves, cursors and image references

use crate::langtype::Type;
use alloc::boxed::Box;
use alloc::string::String;
use smol_str::SmolStr;

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum OperatorClass {
    ComparisonOp,
    LogicalOp,
    ArithmeticOp,
}

/// the class of for this (binary) operation
pub fn operator_class(op: char) -> OperatorClass {
    match op {
        '=' | '!' | '<' | '>' | '≤' | '≥' => OperatorClass::ComparisonOp,
        '&' | '|' => OperatorClass::LogicalOp,
        '+' | '-' | '/' | '*' => OperatorClass::ArithmeticOp,
        _ => panic!("Invalid operator {op:?}"),
    }
}

macro_rules! declare_units {
    // A unit written without a conversion is already its type's canonical unit.
    (@normalize $value:ident, $ident:ident) => { ($value, Unit::$ident) };
    // Otherwise scale by the factor and switch to the named canonical unit.
    (@normalize $value:ident, $ident:ident, $canon:ident, $factor:expr) => {
        ($value * ($factor as f64), Unit::$canon)
    };
    ($( $(#[$m:meta])* $ident:ident = $string:literal $(-> $canon:ident * $factor:expr)? ,)*) => {
        /// A unit as written after a number in the source (`px`, `cm`, `grad`, ...).
        ///
        /// These are all the units a user can type. A literal is normalized to the
        /// canonical [`Unit`] of its type the moment it enters the expression tree, so
        /// only the parser and tooling ever handle a `WrittenUnit`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, strum::EnumIter)]
        pub enum WrittenUnit {
            $($(#[$m])* $ident,)*
        }

        impl core::fmt::Display for WrittenUnit {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                match self {
                    $(Self::$ident => write!(f, $string), )*
                }
            }
        }

        impl core::str::FromStr for WrittenUnit {
            type Err = ();
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($string => Ok(Self::$ident), )*
                    _ => Err(())
                }
            }
        }

        impl WrittenUnit {
            /// Scale `value`, written in this surface unit, to the value and canonical
            /// [`Unit`] a `NumberLiteral` stores. The scale and the unit come out
            /// together so they can't drift apart.
            pub fn normalize(self, value: f64) -> (f64, Unit) {
                match self {
                    $(Self::$ident => declare_units!(@normalize value, $ident $(, $canon, $factor)?), )*
                }
            }
        }
    };
}

declare_units! {
    /// No unit was given
    None = "",
    /// Percent value
    Percent = "%",

    // Lengths or Coord

    /// Physical pixels
    Phx = "phx",
    /// Logical pixels
    Px = "px",
    /// Centimeters
    Cm = "cm" -> Px * 37.8,
    /// Millimeters
    Mm = "mm" -> Px * 3.78,
    /// inches
    In = "in" -> Px * 96,
    /// Points
    Pt = "pt" -> Px * 96./72.,
    /// Logical pixels multiplied with the window's default-font-size
    Rem = "rem",

    // durations

    /// Seconds
    S = "s" -> Ms * 1000,
    /// Milliseconds
    Ms = "ms",

    // angles

    /// Degree
    Deg = "deg",
    /// Gradians
    Grad = "grad" -> Deg * 360./180.,
    /// Turns
    Turn = "turn" -> Deg * 360.,
    /// Radians
    Rad = "rad" -> Deg * 360./core::f32::consts::TAU,
}

/// The unit a [`Expression::NumberLiteral`] carries: always the canonical unit of
/// its type, so the stored value is already scaled and needs no further
/// conversion. The units a user can type (`cm`, `pt`, `grad`, ...) are
/// [`WrittenUnit`] and are normalized to one of these on the way in.
///
/// [`Expression::NumberLiteral`]: crate::expression_tree::Expression::NumberLiteral
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Unit {
    /// Dimension-less (`float`, `int`)
    #[default]
    None,
    /// Percent
    Percent,
    /// Physical pixels
    Phx,
    /// Logical pixels
    Px,
    /// Logical pixels multiplied with the window's default-font-size
    Rem,
    /// Milliseconds
    Ms,
    /// Degrees
    Deg,
}

impl Unit {
    pub fn ty(self) -> Type {
        match self {
            Unit::None => Type::Float32,
            Unit::Percent => Type::Percent,
            Unit::Px => Type::LogicalLength,
            Unit::Phx => Type::PhysicalLength,
            Unit::Rem => Type::Rem,
            Unit::Ms => Type::Duration,
            Unit::Deg => Type::Angle,
        }
    }
}

impl core::fmt::Display for Unit {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = match self {
            Unit::None => "",
            Unit::Percent => "%",
            Unit::Px => "px",
            Unit::Phx => "phx",
            Unit::Rem => "rem",
            Unit::Ms => "ms",
            Unit::Deg => "deg",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MinMaxOp {
    Min,
    Max,
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EasingCurve {
    #[default]
    Linear,
    CubicBezier(f32, f32, f32, f32),
    EaseInElastic,
    EaseOutElastic,
    EaseInOutElastic,
    EaseInBounce,
    EaseOutBounce,
    EaseInOutBounce,
    Spring(f32),
    // CubicBezierNonConst([Box<Expression>; 4]),
    // Custom(Box<dyn Fn(f32)->f32>),
}

/// The compiled `mouse-cursor` value: either a built-in cursor or a custom one built from an
/// image. Generic over the expression type so both the tree and the LLR reuse the same shape.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MouseCursorInner<E> {
    BuiltIn(Box<E>),
    CustomMouseCursor { image: Box<E>, hotspot_x: Box<E>, hotspot_y: Box<E> },
}

impl<E: Default> Default for MouseCursorInner<E> {
    fn default() -> Self {
        Self::BuiltIn(Box::default())
    }
}

pub use i_slint_common::gradient_color_space::GradientColorSpace;

/// The ending shape of a `@radial-gradient`, with its explicit size in the element's local
/// coordinate space. `None` means the shape's default size.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RadialGradientShape<E> {
    /// `circle [<radius>]`
    Circle(Option<Box<E>>),
    /// `ellipse [<radius-x> <radius-y>]`
    Ellipse(Option<(Box<E>, Box<E>)>),
}

impl<E> RadialGradientShape<E> {
    /// Iterates over the explicit radii.
    pub fn iter(&self) -> impl Iterator<Item = &E> {
        let (a, b) = match self {
            Self::Circle(r) => (r.as_deref(), None),
            Self::Ellipse(r) => {
                r.as_ref().map_or((None, None), |(rx, ry)| (Some(&**rx), Some(&**ry)))
            }
        };
        a.into_iter().chain(b)
    }

    /// Iterates mutably over the explicit radii.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut E> {
        let (a, b) = match self {
            Self::Circle(r) => (r.as_deref_mut(), None),
            Self::Ellipse(r) => {
                r.as_mut().map_or((None, None), |(rx, ry)| (Some(&mut **rx), Some(&mut **ry)))
            }
        };
        a.into_iter().chain(b)
    }

    pub fn map<F>(&self, mut f: impl FnMut(&E) -> F) -> RadialGradientShape<F> {
        match self {
            Self::Circle(r) => RadialGradientShape::Circle(r.as_ref().map(|r| Box::new(f(r)))),
            Self::Ellipse(r) => RadialGradientShape::Ellipse(
                r.as_ref().map(|(rx, ry)| (Box::new(f(rx)), Box::new(f(ry)))),
            ),
        }
    }
}

// The compiler resolves every `@image-url("foo.png")` into a `Source` or
// `DataUri` reference; the resource lowering pass may then replace it with
// `EmbeddedData`/`EmbeddedTexture` if configured.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ImageReference {
    None,
    /// A file that isn't embedded.
    Source {
        path: crate::source_path::SourcePath,
        /// Set for an image that the runtime loads without reading it.
        header: Option<ImageHeader>,
    },
    /// An inline `data:` URI carrying the image content.
    DataUri(SmolStr),
    EmbeddedData {
        resource_id: crate::embedded_resources::EmbeddedResourcesIdx,
        extension: String,
        /// Set for an image that the runtime loads without reading the data.
        header: Option<ImageHeader>,
    },
    EmbeddedTexture {
        resource_id: crate::embedded_resources::EmbeddedResourcesIdx,
    },
}

/// What the compiler reads from an image file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ImageHeader {
    pub width: u32,
    pub height: u32,
    /// Whether the image has more than one frame.
    pub animated: bool,
}

impl ImageReference {
    /// Classify a URL returned by the resource mapper. It is already a URL, so
    /// the only distinction is a `data:` URI (kept as a string, see
    /// [`Self::DataUri`]) from any other URL.
    #[cfg(feature = "std")]
    pub fn from_mapped_url(url: url::Url) -> Self {
        if url.scheme() == "data" {
            Self::DataUri(url.as_str().into())
        } else {
            Self::Source { path: url.into(), header: None }
        }
    }
}

#[derive(Clone, Debug, Copy, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Orientation {
    Horizontal,
    Vertical,
}

impl Orientation {
    pub fn orthogonal(self) -> Self {
        match self {
            Orientation::Horizontal => Orientation::Vertical,
            Orientation::Vertical => Orientation::Horizontal,
        }
    }
}
