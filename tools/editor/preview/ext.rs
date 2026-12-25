// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use i_slint_compiler::expression_types::Orientation;
use i_slint_compiler::layout::LayoutKind;

use crate::preview::ui;

pub trait ElementRcNodeExt {
    fn layout_kind(&self) -> crate::preview::ui::LayoutKind;
}

impl ElementRcNodeExt for i_slint_editor_preview::ElementRcNode {
    fn layout_kind(&self) -> crate::preview::ui::LayoutKind {
        let builtin = self.element.borrow().builtin_type();
        match builtin.and_then(|builtin| LayoutKind::from_builtin_name(&builtin.name)) {
            Some(LayoutKind::Grid) => ui::LayoutKind::Grid,
            Some(LayoutKind::Flexbox) => ui::LayoutKind::Flexbox,
            Some(LayoutKind::Box(Orientation::Horizontal)) => ui::LayoutKind::Horizontal,
            Some(LayoutKind::Box(Orientation::Vertical)) => ui::LayoutKind::Vertical,
            None => ui::LayoutKind::None,
        }
    }
}
