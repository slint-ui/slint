// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::preview::ui;
use slint::VecModel;
pub use slint_editor::component_support::brushes::*;
use std::rc::Rc;

pub fn fill_from_expression(
    expression: &i_slint_compiler::expression_tree::Expression,
    mut fill: ui::FillData,
    settings: Option<crate::preview::eval::EvalSettings>,
) -> Option<ui::FillData> {
    use crate::preview::eval::fully_eval_expression_tree_expression as eval;
    use i_slint_compiler::expression_tree::Expression;
    use i_slint_compiler::expression_types::RadialGradientShape;
    if let Expression::Cast { from, .. } = expression {
        return fill_from_expression(from, fill, settings);
    }
    let number = |e: &Expression| -> Option<f32> {
        let value: f32 = eval(e, settings)?.try_into().ok()?;
        value.is_finite().then_some(value)
    };
    let (stops, angle, center, radii) = match expression {
        Expression::LinearGradient { angle, stops, .. } => (stops, Some(&**angle), None, None),
        Expression::RadialGradient { stops, center, shape, .. } => {
            let radii = match shape {
                RadialGradientShape::Circle(None) => None,
                RadialGradientShape::Circle(Some(r)) => Some((number(r)?, None)),
                RadialGradientShape::Ellipse(None) => {
                    fill.radial_ellipse = true;
                    None
                }
                RadialGradientShape::Ellipse(Some((rx, ry))) => {
                    fill.radial_ellipse = true;
                    Some((number(rx)?, Some(number(ry)?)))
                }
            };
            (stops, None, center.as_ref(), radii)
        }
        Expression::ConicGradient { from_angle, stops, center, .. } => {
            (stops, Some(&**from_angle), center.as_ref(), None)
        }
        _ => return Some(fill),
    };
    if let Some(angle) = angle {
        fill.angle = number(angle)?;
    }
    if let Some((x, y)) = center {
        fill.custom_center = true;
        fill.center_x = number(x)?;
        fill.center_y = number(y)?;
    }
    if let Some((radius, radius_y)) = radii {
        fill.custom_radius = true;
        fill.radius = radius;
        fill.radius_y = radius_y.unwrap_or(radius);
    }
    let stops = stops
        .iter()
        .map(|(color, position)| {
            Some(ui::GradientStop {
                color: eval(color, settings)?.try_into().ok()?,
                position: number(position)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    fill.stops = Rc::new(VecModel::from(stops)).into();
    Some(fill)
}
