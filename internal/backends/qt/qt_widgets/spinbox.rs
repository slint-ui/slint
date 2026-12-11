// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use i_slint_core::{
    cursor::MouseCursorInner,
    input::{FocusEventResult, InternalKeyEvent},
    platform::PointerEventButton,
};

use super::*;

#[derive(Default, Copy, Clone, Debug, PartialEq)]
#[repr(C)]
struct NativeSpinBoxData {
    active_controls: u32,
    pressed: bool,
}

#[repr(C)]
#[derive(FieldOffsets, Default, SlintElement)]
#[pin]
pub struct NativeSpinBox {
    pub enabled: Property<bool>,
    pub read_only: Property<bool>,
    pub has_focus: Property<bool>,
    pub native_padding_left: Property<LogicalLength>,
    pub native_padding_right: Property<LogicalLength>,
    pub native_padding_top: Property<LogicalLength>,
    pub native_padding_bottom: Property<LogicalLength>,
    pub cached_rendering_data: CachedRenderingData,
    pub pressed: Callback<VoidArg>,
    pub increment: Callback<VoidArg>,
    pub decrement: Callback<VoidArg>,
    data: Property<NativeSpinBoxData>,
    widget_ptr: std::cell::Cell<SlintTypeErasedWidgetPtr>,
    animation_tracker: Property<i32>,
    repeat_timer: i_slint_core::timers::Timer,
}

cpp! {{
void initQSpinBoxOptions(QStyleOptionSpinBox &option, bool pressed, bool enabled, bool read_only, int active_controls) {
auto style = qApp->style();
option.subControls = QStyle::SC_SpinBoxEditField | QStyle::SC_SpinBoxUp | QStyle::SC_SpinBoxDown;
if (style->styleHint(QStyle::SH_SpinBox_ButtonsInsideFrame, nullptr, nullptr))
    option.subControls |= QStyle::SC_SpinBoxFrame;
option.activeSubControls = {active_controls};
if (enabled) {
    option.state |= QStyle::State_Enabled;
} else {
    option.palette.setCurrentColorGroup(QPalette::Disabled);
}
if (read_only) {
    option.state |= QStyle::State_ReadOnly;
}
if (pressed) {
    option.state |= QStyle::State_Sunken | QStyle::State_MouseOver;
}
/*if (active_controls) {
        option.state |= QStyle::State_MouseOver;
    }*/
option.stepEnabled = QAbstractSpinBox::StepDownEnabled | QAbstractSpinBox::StepUpEnabled;
option.frame = true;
}

QStyleOptionFrame spinBoxEditFrameOptions(const QStyleOptionSpinBox &option, QWidget *widget) {
auto style = qApp->style();
QStyleOptionFrame frame;
frame.state = option.state;
frame.palette = option.palette;
frame.lineWidth = style->styleHint(QStyle::SH_SpinBox_ButtonsInsideFrame, &option, widget) ? 0
    : style->pixelMetric(QStyle::PM_DefaultFrameWidth, &option, widget);
frame.midLineWidth = 0;
frame.rect = style->subControlRect(QStyle::CC_SpinBox, &option, QStyle::SC_SpinBoxEditField, widget);
return frame;
}

QSize spinBoxSizeHint(const QStyleOptionSpinBox &option, QWidget *widget) {
auto style = qApp->style();
QStyleOptionFrame frame = spinBoxEditFrameOptions(option, widget);
auto content = option.fontMetrics.boundingRect("0000");
const QSize margins(2 * 2, 2 * 1); // QLineEditPrivate::verticalMargin and QLineEditPrivate::horizontalMargin
auto line_edit_size = style->sizeFromContents(QStyle::CT_LineEdit, &frame, content.size() + margins, widget);
return style->sizeFromContents(QStyle::CT_SpinBox, &option, line_edit_size, widget);
}
}}

impl NativeSpinBox {
    fn increment(self: Pin<&Self>) {
        Self::FIELD_OFFSETS.increment().apply_pin(self).call(&());
    }

    fn decrement(self: Pin<&Self>) {
        Self::FIELD_OFFSETS.decrement().apply_pin(self).call(&());
    }

    /// Steps if `control` is the up or down button and the value is editable.
    /// Returns whether it stepped.
    fn step_for_control(self: Pin<&Self>, control: u32) -> bool {
        if !self.enabled() || self.read_only() {
            return false;
        }
        if control == cpp!(unsafe []->u32 as "int" { return QStyle::SC_SpinBoxUp;}) {
            self.increment();
        } else if control == cpp!(unsafe []->u32 as "int" { return QStyle::SC_SpinBoxDown;}) {
            self.decrement();
        } else {
            return false;
        }
        true
    }

    /// Repeats the step while the button stays pressed, like QAbstractSpinBox.
    fn start_auto_repeat(self: Pin<&Self>, self_rc: &ItemRc) {
        let mut delays = [0i32; 2];
        let delays_ptr = delays.as_mut_ptr();
        cpp!(unsafe [delays_ptr as "int*"] {
            auto style = qApp->style();
            delays_ptr[0] = style->styleHint(QStyle::SH_SpinBox_ClickAutoRepeatThreshold);
            delays_ptr[1] = style->styleHint(QStyle::SH_SpinBox_ClickAutoRepeatRate);
        });
        let [threshold, rate] =
            delays.map(|ms| core::time::Duration::from_millis(ms.max(1) as u64));
        let self_weak = self_rc.downgrade();
        let mut first_repeat = true;
        self.repeat_timer.start(i_slint_core::timers::TimerMode::Repeated, threshold, move || {
            let Some(self_rc) = self_weak.upgrade() else { return };
            let Some(this) = self_rc.downcast::<NativeSpinBox>() else { return };
            let this = this.as_pin_ref();
            let data = this.data();
            if !data.pressed || !this.step_for_control(data.active_controls) {
                this.repeat_timer.stop();
            } else if first_repeat {
                first_repeat = false;
                this.repeat_timer.set_interval(rate);
            }
        });
    }
}

impl Item for NativeSpinBox {
    fn init(self: Pin<&Self>, _self_rc: &ItemRc) {
        let animation_tracker_property_ptr =
            Self::FIELD_OFFSETS.animation_tracker().apply_pin(self);
        self.widget_ptr.set(cpp! { unsafe [animation_tracker_property_ptr as "void*"] -> SlintTypeErasedWidgetPtr as "std::unique_ptr<SlintTypeErasedWidget>" {
            return make_unique_animated_widget<QSpinBox>(animation_tracker_property_ptr);
        }});

        let widget = SlintTypeErasedWidgetPtr::qwidget_ptr(&self.widget_ptr);
        let paddings = cpp!(unsafe [widget as "QWidget*"] -> qttypes::QMargins as "QMargins" {
            ensure_initialized();
            QStyleOptionSpinBox option;
            initQSpinBoxOptions(option, false, true, false, 0);
            // The height is fixed to the size hint; the width is big enough for the buttons.
            option.rect = QRect(QPoint(), QSize(1000, spinBoxSizeHint(option, widget).height()));
            QStyleOptionFrame frame = spinBoxEditFrameOptions(option, widget);
            QRect contents = qApp->style()->subElementRect(QStyle::SE_LineEditContents, &frame, widget);
            // Plus QLineEditPrivate::horizontalMargin and QLineEditPrivate::verticalMargin
            return {
                contents.left() + 2,
                contents.top() + 1,
                option.rect.right() - contents.right() + 2,
                option.rect.bottom() - contents.bottom() + 1
            };
        });
        self.native_padding_left.set(LogicalLength::new(paddings.left as _));
        self.native_padding_right.set(LogicalLength::new(paddings.right as _));
        self.native_padding_top.set(LogicalLength::new(paddings.top as _));
        self.native_padding_bottom.set(LogicalLength::new(paddings.bottom as _));
    }

    fn deinit(self: Pin<&Self>, _window_adapter: &Rc<dyn WindowAdapter>) {}

    fn layout_info(
        self: Pin<&Self>,
        orientation: Orientation,
        _cross_axis_constraint: Coord,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> LayoutInfo {
        let data = self.data();
        let active_controls = data.active_controls;
        let pressed = data.pressed;
        let enabled = self.enabled();
        let read_only = self.read_only();
        let widget: NonNull<()> = SlintTypeErasedWidgetPtr::qwidget_ptr(&self.widget_ptr);

        let size = cpp!(unsafe [
            active_controls as "int",
            pressed as "bool",
            enabled as "bool",
            read_only as "bool",
            widget as "QWidget*"
        ] -> qttypes::QSize as "QSize" {
            ensure_initialized();
            QStyleOptionSpinBox option;
            initQSpinBoxOptions(option, pressed, enabled, read_only, active_controls);
            return spinBoxSizeHint(option, widget);
        });
        match orientation {
            Orientation::Horizontal => LayoutInfo {
                min: size.width as f32,
                preferred: size.width as f32,
                stretch: 1.,
                ..LayoutInfo::default()
            },
            Orientation::Vertical => LayoutInfo {
                min: size.height as f32,
                preferred: size.height as f32,
                max: size.height as f32,
                ..LayoutInfo::default()
            },
        }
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
        let size: qttypes::QSize = get_size!(self_rc);
        let enabled = self.enabled();
        let read_only = self.read_only();
        let mut data = self.data();
        let active_controls = data.active_controls;
        let pressed = data.pressed;
        let widget: NonNull<()> = SlintTypeErasedWidgetPtr::qwidget_ptr(&self.widget_ptr);

        let pos = event
            .position()
            .map(|p| qttypes::QPoint { x: p.x as _, y: p.y as _ })
            .unwrap_or_default();

        let new_control = cpp!(unsafe [
            pos as "QPoint",
            size as "QSize",
            enabled as "bool",
            read_only as "bool",
            active_controls as "int",
            pressed as "bool",
            widget as "QWidget*"
        ] -> u32 as "int" {
            ensure_initialized();
            auto style = qApp->style();

            QStyleOptionSpinBox option;
            option.rect = { QPoint{}, size };
            initQSpinBoxOptions(option, pressed, enabled, read_only, active_controls);

            return style->hitTestComplexControl(QStyle::CC_SpinBox, &option, pos, widget);
        });
        let changed = match event {
            MouseEvent::Pressed { button, .. } => {
                data.pressed = true;
                if *button == PointerEventButton::Left && self.step_for_control(new_control) {
                    self.start_auto_repeat(self_rc);
                }
                true
            }
            MouseEvent::Exit => {
                data.pressed = false;
                self.repeat_timer.stop();
                true
            }
            MouseEvent::Released { .. } => {
                data.pressed = false;
                self.repeat_timer.stop();
                true
            }
            MouseEvent::Moved { .. } => false,
            MouseEvent::Wheel { delta_y, .. } => {
                if self.read_only() || !enabled {
                    return InputEventResult::EventIgnored;
                }
                if *delta_y > 0. {
                    self.increment();
                } else if *delta_y < 0. {
                    self.decrement();
                }
                true
            }
            MouseEvent::PinchGesture { .. } | MouseEvent::RotationGesture { .. } => false,
            MouseEvent::DragMove { .. } | MouseEvent::Drop { .. } => false,
        } || new_control != active_controls;
        data.active_controls = new_control;
        if changed {
            self.data.set(data);
        }

        if let MouseEvent::Pressed { .. } = event {
            Self::FIELD_OFFSETS.pressed().apply_pin(self).call(&());
        }
        InputEventResult::EventAccepted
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
        let enabled = this.enabled();
        let has_focus = this.has_focus();
        let data = this.data();
        let active_controls = data.active_controls;
        let pressed = data.pressed;
        let read_only = this.read_only();

        cpp!(unsafe [
            painter as "QPainterPtr*",
            widget as "QWidget*",
            enabled as "bool",
            read_only as "bool",
            has_focus as "bool",
            size as "QSize",
            active_controls as "int",
            pressed as "bool",
            initial_state as "int"
        ] {
            auto style = qApp->style();
            QStyleOptionSpinBox option;
            option.styleObject = widget;
            option.state |= QStyle::State(initial_state);
            if (enabled && has_focus) {
                option.state |= QStyle::State_HasFocus;
            }
            option.rect = QRect(QPoint(), size);
            initQSpinBoxOptions(option, pressed, enabled, read_only, active_controls);
            style->drawComplexControl(QStyle::CC_SpinBox, &option, painter->get(), widget);

            QStyleOptionFrame frame = spinBoxEditFrameOptions(option, widget);
            style->drawPrimitive(QStyle::PE_PanelLineEdit, &frame, painter->get(), widget);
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

impl ItemConsts for NativeSpinBox {
    const cached_rendering_data_offset: const_field_offset::FieldOffset<Self, CachedRenderingData> =
        Self::FIELD_OFFSETS.cached_rendering_data().as_unpinned_projection();
}

declare_item_vtable! {
fn slint_get_NativeSpinBoxVTable() -> NativeSpinBoxVTable for NativeSpinBox
}
