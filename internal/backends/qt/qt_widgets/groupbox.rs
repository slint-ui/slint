// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore qobject
use i_slint_core::cursor::MouseCursorInner;
use i_slint_core::input::{FocusEventResult, InternalKeyEvent};
use i_slint_core::platform::PointerEventButton;

use super::*;

#[repr(C)]
#[derive(FieldOffsets, Default, SlintElement)]
#[pin]
pub struct NativeGroupBox {
    pub enabled: Property<bool>,
    pub title: Property<SharedString>,
    pub checkable: Property<bool>,
    pub checked: Property<bool>,
    pub has_focus: Property<bool>,
    pub cached_rendering_data: CachedRenderingData,
    pub native_padding_left: Property<LogicalLength>,
    pub native_padding_right: Property<LogicalLength>,
    pub native_padding_top: Property<LogicalLength>,
    pub native_padding_bottom: Property<LogicalLength>,
    pub clicked: Callback<VoidArg>,
    pressed: Property<bool>,
    sunken: Property<bool>,
    widget_ptr: std::cell::Cell<SlintTypeErasedWidgetPtr>,
    animation_tracker: Property<i32>,
}

#[repr(C)]
#[derive(FieldOffsets, Default)]
#[pin]
struct GroupBoxData {
    title: Property<SharedString>,
    checkable: Property<bool>,
    paddings: Property<qttypes::QMargins>,
}

cpp! {{
    QStyleOptionGroupBox create_group_box_option(QString title, bool checkable) {
        QStyleOptionGroupBox option;
        option.text = title;
        option.lineWidth = 1;
        option.midLineWidth = 0;
        option.subControls = QStyle::SC_GroupBoxFrame;
        if (!title.isEmpty()) {
            option.subControls |= QStyle::SC_GroupBoxLabel;
        }
        if (checkable) {
            option.subControls |= QStyle::SC_GroupBoxCheckBox;
        }
        return option;
    }
}}

fn minimum_group_box_size(title: qttypes::QString, checkable: bool) -> qttypes::QSize {
    cpp!(unsafe [title as "QString", checkable as "bool"] -> qttypes::QSize as "QSize" {
        ensure_initialized();

        QStyleOptionGroupBox option = create_group_box_option(title, checkable);

        // Like QGroupBox::minimumSizeHint()
        QFontMetrics metrics = option.fontMetrics;
        int baseWidth = metrics.horizontalAdvance(title) + metrics.horizontalAdvance(QLatin1Char(' '));
        int baseHeight = metrics.height();
        if (checkable) {
            baseWidth += qApp->style()->pixelMetric(QStyle::PM_IndicatorWidth, &option);
            baseWidth += qApp->style()->pixelMetric(QStyle::PM_CheckBoxLabelSpacing, &option);
            baseHeight = qMax(baseHeight, qApp->style()->pixelMetric(QStyle::PM_IndicatorHeight, &option));
        }

        return qApp->style()->sizeFromContents(QStyle::CT_GroupBox, &option, QSize(baseWidth, baseHeight), nullptr);
    })
}

impl Item for NativeGroupBox {
    fn init(self: Pin<&Self>, _self_rc: &ItemRc) {
        let animation_tracker_property_ptr =
            Self::FIELD_OFFSETS.animation_tracker().apply_pin(self);
        self.widget_ptr.set(cpp! { unsafe [animation_tracker_property_ptr as "void*"] -> SlintTypeErasedWidgetPtr as "std::unique_ptr<SlintTypeErasedWidget>"  {
            return make_unique_animated_widget<QGroupBox>(animation_tracker_property_ptr);
        }});

        let shared_data = Rc::pin(GroupBoxData::default());

        Property::link_two_way(
            Self::FIELD_OFFSETS.title().apply_pin(self),
            GroupBoxData::FIELD_OFFSETS.title().apply_pin(shared_data.as_ref()),
        );
        Property::link_two_way(
            Self::FIELD_OFFSETS.checkable().apply_pin(self),
            GroupBoxData::FIELD_OFFSETS.checkable().apply_pin(shared_data.as_ref()),
        );

        shared_data.paddings.set_binding({
            let shared_data_weak = pin_weak::rc::PinWeak::downgrade(shared_data.clone());
            move || {
                let shared_data = shared_data_weak.upgrade().unwrap();

                let text: qttypes::QString = GroupBoxData::FIELD_OFFSETS.title().apply_pin(shared_data.as_ref()).get().as_str().into();
                let checkable = GroupBoxData::FIELD_OFFSETS.checkable().apply_pin(shared_data.as_ref()).get();

                cpp!(unsafe [
                    text as "QString",
                    checkable as "bool"
                ] -> qttypes::QMargins as "QMargins" {
                    ensure_initialized();
                    QStyleOptionGroupBox option = create_group_box_option(text, checkable);

                    // Just some size big enough to be sure that the frame fits in it
                    option.rect = QRect(0, 0, 10000, 10000);
                    QRect contentsRect = qApp->style()->subControlRect(
                        QStyle::CC_GroupBox, &option, QStyle::SC_GroupBoxContents);
                    //QRect elementRect = qApp->style()->subElementRect(
                    //    QStyle::SE_GroupBoxLayoutItem, &option);

                    auto hs = qApp->style()->pixelMetric(QStyle::PM_LayoutHorizontalSpacing, &option);
                    auto vs = qApp->style()->pixelMetric(QStyle::PM_LayoutVerticalSpacing, &option);

                    return {
                        (contentsRect.left() + hs),
                        (contentsRect.top() + vs),
                        (option.rect.right() - contentsRect.right() + hs),
                        (option.rect.bottom() - contentsRect.bottom() + vs)
                    };
                })
            }
        });

        self.native_padding_left.set_binding({
            let shared_data = shared_data.clone();
            move || {
                let margins =
                    GroupBoxData::FIELD_OFFSETS.paddings().apply_pin(shared_data.as_ref()).get();
                LogicalLength::new(margins.left as _)
            }
        });

        self.native_padding_right.set_binding({
            let shared_data = shared_data.clone();
            move || {
                let margins =
                    GroupBoxData::FIELD_OFFSETS.paddings().apply_pin(shared_data.as_ref()).get();
                LogicalLength::new(margins.right as _)
            }
        });

        self.native_padding_top.set_binding({
            let shared_data = shared_data.clone();
            move || {
                let margins =
                    GroupBoxData::FIELD_OFFSETS.paddings().apply_pin(shared_data.as_ref()).get();
                LogicalLength::new(margins.top as _)
            }
        });

        self.native_padding_bottom.set_binding({
            move || {
                let margins =
                    GroupBoxData::FIELD_OFFSETS.paddings().apply_pin(shared_data.as_ref()).get();
                LogicalLength::new(margins.bottom as _)
            }
        });
    }

    fn deinit(self: Pin<&Self>, _window_adapter: &Rc<dyn WindowAdapter>) {}

    fn layout_info(
        self: Pin<&Self>,
        orientation: Orientation,
        _cross_axis_constraint: Coord,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> LayoutInfo {
        let text: qttypes::QString = self.title().as_str().into();

        let size = minimum_group_box_size(text, self.checkable());

        let min = match orientation {
            Orientation::Horizontal => size.width as f32,
            Orientation::Vertical => size.height as f32,
        };
        LayoutInfo { min, preferred: min, stretch: 1., ..LayoutInfo::default() }
    }

    fn input_event_filter_before_children(
        self: Pin<&Self>,
        _: &MouseEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        _: &mut MouseCursorInner,
    ) -> InputEventFilterResult {
        InputEventFilterResult::ForwardEvent
    }

    fn input_event(
        self: Pin<&Self>,
        event: &MouseEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        self_rc: &i_slint_core::items::ItemRc,
        _: &mut MouseCursorInner,
    ) -> InputEventResult {
        let pressed = Self::FIELD_OFFSETS.pressed().apply_pin(self);
        let sunken = Self::FIELD_OFFSETS.sunken().apply_pin(self);
        if !self.checkable() || !self.enabled() {
            pressed.set(false);
            sunken.set(false);
            return InputEventResult::EventIgnored;
        }
        let on_check_box = || {
            let Some(pos) = event.position() else { return false };
            let size: qttypes::QSize = get_size!(self_rc);
            let pos = qttypes::QPoint { x: pos.x as _, y: pos.y as _ };
            let text: qttypes::QString = self.title().as_str().into();
            cpp!(unsafe [size as "QSize", pos as "QPoint", text as "QString"] -> bool as "bool" {
                QStyleOptionGroupBox option = create_group_box_option(text, true);
                option.rect = QRect(QPoint(), size);
                auto control = qApp->style()->hitTestComplexControl(QStyle::CC_GroupBox, &option, pos);
                // QGroupBox also toggles with a click on the title
                return control == QStyle::SC_GroupBoxCheckBox || control == QStyle::SC_GroupBoxLabel;
            })
        };
        match event {
            MouseEvent::Pressed { button: PointerEventButton::Left, .. } if on_check_box() => {
                pressed.set(true);
                sunken.set(true);
                InputEventResult::GrabMouse
            }
            MouseEvent::Moved { .. } if pressed.get() => {
                sunken.set(on_check_box());
                InputEventResult::GrabMouse
            }
            MouseEvent::Released { button: PointerEventButton::Left, .. } if pressed.get() => {
                pressed.set(false);
                sunken.set(false);
                if on_check_box() {
                    Self::FIELD_OFFSETS.clicked().apply_pin(self).call(&());
                }
                InputEventResult::EventAccepted
            }
            MouseEvent::Exit => {
                pressed.set(false);
                sunken.set(false);
                InputEventResult::EventIgnored
            }
            _ => InputEventResult::EventIgnored,
        }
    }

    fn capture_key_event(
        self: Pin<&Self>,
        _event: &InternalKeyEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> KeyEventResult {
        KeyEventResult::EventIgnored
    }

    fn key_event(
        self: Pin<&Self>,
        _: &InternalKeyEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> KeyEventResult {
        KeyEventResult::EventIgnored
    }

    fn focus_event(
        self: Pin<&Self>,
        _: &FocusEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> FocusEventResult {
        FocusEventResult::FocusIgnored
    }

    fn_render! { this size painter widget initial_state =>
        let text: qttypes::QString =
            this.title().as_str().into();
        let enabled = this.enabled();
        let checkable = this.checkable();
        let checked = this.checked();
        let has_focus = this.has_focus();
        let sunken = Self::FIELD_OFFSETS.sunken().apply_pin(this).get();

        cpp!(unsafe [
            painter as "QPainterPtr*",
            widget as "QWidget*",
            text as "QString",
            enabled as "bool",
            checkable as "bool",
            checked as "bool",
            has_focus as "bool",
            sunken as "bool",
            size as "QSize",
            initial_state as "int"
        ] {
            if (auto groupbox = qobject_cast<QGroupBox *>(widget)) {
                // If not set, the style may render incorrectly
                // https://github.com/qt/qtbase/blob/5be45ff6a6e157d45b0010a4f09d3a11e62fddce/src/widgets/styles/qfusionstyle.cpp#L441
                groupbox->setTitle(text);
            }
            QStyleOptionGroupBox option = create_group_box_option(text, checkable);
            option.styleObject = widget;
            option.state |= QStyle::State(initial_state);
            if (enabled) {
                option.state |= QStyle::State_Enabled;
            } else {
                option.palette.setCurrentColorGroup(QPalette::Disabled);
            }
            if (checkable) {
                option.state |= checked ? QStyle::State_On : QStyle::State_Off;
                if (has_focus) {
                    option.state |= QStyle::State_HasFocus;
                }
                if (sunken) {
                    option.state |= QStyle::State_Sunken;
                    option.activeSubControls = QStyle::SC_GroupBoxCheckBox;
                }
            }
            option.rect = QRect(QPoint(), size);
            option.textColor = QColor(qApp->style()->styleHint(
                QStyle::SH_GroupBox_TextLabelColor, &option));
            qApp->style()->drawComplexControl(QStyle::CC_GroupBox, &option, painter->get(), widget);
        });
    }

    fn bounding_rect(
        self: core::pin::Pin<&Self>,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        geometry: LogicalRect,
    ) -> LogicalRect {
        geometry
    }

    fn clips_children(self: core::pin::Pin<&Self>) -> bool {
        false
    }
}

impl ItemConsts for NativeGroupBox {
    const cached_rendering_data_offset: const_field_offset::FieldOffset<Self, CachedRenderingData> =
        Self::FIELD_OFFSETS.cached_rendering_data().as_unpinned_projection();
}

declare_item_vtable! {
fn slint_get_NativeGroupBoxVTable() -> NativeGroupBoxVTable for NativeGroupBox
}
