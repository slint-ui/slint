// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use super::{Item, ItemConsts, ItemRc, ItemRendererRef, RenderingResult};
use crate::graphics::Image;
use crate::input::{
    FocusEvent, FocusEventResult, InputEventFilterResult, InputEventResult, InternalKeyEvent,
    KeyEventResult, MouseEvent,
};
use crate::item_rendering::CachedRenderingData;
use crate::item_tree::ItemWeak;
use crate::layout::{LayoutInfo, Orientation};
use crate::lengths::{LogicalLength, LogicalRect, LogicalSize, LogicalVector};
use crate::once_box::OnceBox;
#[cfg(feature = "rtti")]
use crate::rtti::*;
use crate::window::WindowAdapter;
use crate::{Coord, Property, SharedString, SharedVector};
use alloc::rc::Rc;
use alloc::vec::Vec;
use const_field_offset::FieldOffsets;
use core::cell::RefCell;
use core::pin::Pin;
use i_slint_core_macros::*;

/// The implementation of the `ShaderEffect` element
#[repr(C)]
#[derive(FieldOffsets, Default, SlintElement)]
#[pin]
pub struct ShaderEffect {
    /// The WGSL source of the fragment shader.
    pub fragment_shader: Property<SharedString>,
    pub extend: Property<LogicalLength>,
    pub extend_left: Property<LogicalLength>,
    pub extend_top: Property<LogicalLength>,
    pub extend_right: Property<LogicalLength>,
    pub extend_bottom: Property<LogicalLength>,
    /// The contents of the shader's uniform buffer, laid out by the compiler.
    pub uniform_data: Property<SharedVector<Coord>>,
    /// The binding numbers of the shader's textures.
    pub texture_bindings: Property<SharedVector<Coord>>,
    /// The binding numbers of the shader's samplers.
    pub sampler_bindings: Property<SharedVector<Coord>>,
    /// The images of the textures named after `image` properties.
    pub image_data: Property<SharedVector<Image>>,
    /// The binding number of each texture in `image_data`.
    pub image_bindings: Property<SharedVector<Coord>>,
    pub cached_rendering_data: CachedRenderingData,
    sources: OnceBox<ShaderEffectSources>,
}

#[derive(Default)]
struct ShaderEffectSources(RefCell<Vec<ShaderEffectTextureSource>>);

/// An element that a texture of a `ShaderEffect` samples.
#[derive(Clone)]
pub struct ShaderEffectTextureSource {
    /// The binding number of the texture.
    pub binding: u32,
    /// The index in `uniform-data` of the texture's `_rect` uniform.
    pub rect_offset: Option<usize>,
    pub item: ItemWeak,
}

impl ShaderEffect {
    /// Makes the texture at `binding` sample `source`.
    pub fn set_source(&self, binding: i32, rect_offset: i32, source: &ItemRc) {
        let Ok(binding) = u32::try_from(binding) else { return };
        let mut sources = self.sources.get_or_default().0.borrow_mut();
        sources.retain(|s| s.binding != binding);
        sources.push(ShaderEffectTextureSource {
            binding,
            rect_offset: usize::try_from(rect_offset).ok(),
            item: source.downgrade(),
        });
    }

    /// The elements that the textures sample.
    pub fn sources(&self) -> Vec<ShaderEffectTextureSource> {
        self.sources.get().map(|s| s.0.borrow().clone()).unwrap_or_default()
    }

    /// The area the shader draws, relative to the item's origin: its geometry grown by the
    /// `extend` margins.
    pub fn output_rect(self: Pin<&Self>, size: LogicalSize) -> LogicalRect {
        let left = self.extend_left().get().max(0 as Coord);
        let top = self.extend_top().get().max(0 as Coord);
        let right = self.extend_right().get().max(0 as Coord);
        let bottom = self.extend_bottom().get().max(0 as Coord);
        LogicalRect::new(
            (-LogicalVector::new(left, top)).to_point(),
            LogicalSize::new(size.width + left + right, size.height + top + bottom),
        )
    }
}

impl Item for ShaderEffect {
    fn init(self: Pin<&Self>, _self_rc: &ItemRc) {}

    fn deinit(self: Pin<&Self>, _window_adapter: &Rc<dyn WindowAdapter>) {}

    fn layout_info(
        self: Pin<&Self>,
        _orientation: Orientation,
        _cross_axis_constraint: Coord,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> LayoutInfo {
        LayoutInfo { stretch: 1., ..LayoutInfo::default() }
    }

    fn input_event_filter_before_children(
        self: Pin<&Self>,
        _: &MouseEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        _: &mut crate::cursor::MouseCursorInner,
    ) -> InputEventFilterResult {
        InputEventFilterResult::ForwardAndIgnore
    }

    fn input_event(
        self: Pin<&Self>,
        _: &MouseEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        _: &mut crate::cursor::MouseCursorInner,
    ) -> InputEventResult {
        InputEventResult::EventIgnored
    }

    fn capture_key_event(
        self: Pin<&Self>,
        _: &InternalKeyEvent,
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

    fn render(
        self: Pin<&Self>,
        backend: &mut ItemRendererRef,
        self_rc: &ItemRc,
        size: LogicalSize,
    ) -> RenderingResult {
        backend.visit_shader_effect(self, self_rc, size)
    }

    fn bounding_rect(
        self: Pin<&Self>,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        geometry: LogicalRect,
    ) -> LogicalRect {
        self.output_rect(geometry.size).translate(geometry.origin.to_vector())
    }

    fn clips_children(self: Pin<&Self>) -> bool {
        false
    }
}

impl ItemConsts for ShaderEffect {
    const cached_rendering_data_offset: const_field_offset::FieldOffset<
        ShaderEffect,
        CachedRenderingData,
    > = ShaderEffect::FIELD_OFFSETS.cached_rendering_data().as_unpinned_projection();
}

/// The implementation of the `ShaderEffectSource` element
#[repr(C)]
#[derive(FieldOffsets, Default, SlintElement)]
#[pin]
pub struct ShaderEffectSource {
    pub render_in_place: Property<bool>,
    pub live: Property<bool>,
    pub texture_scale: Property<f32>,
    pub cached_rendering_data: CachedRenderingData,
}

impl Item for ShaderEffectSource {
    fn init(self: Pin<&Self>, _self_rc: &ItemRc) {}

    fn deinit(self: Pin<&Self>, _window_adapter: &Rc<dyn WindowAdapter>) {}

    fn layout_info(
        self: Pin<&Self>,
        _orientation: Orientation,
        _cross_axis_constraint: Coord,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> LayoutInfo {
        LayoutInfo { stretch: 1., ..LayoutInfo::default() }
    }

    fn input_event_filter_before_children(
        self: Pin<&Self>,
        _: &MouseEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        _: &mut crate::cursor::MouseCursorInner,
    ) -> InputEventFilterResult {
        InputEventFilterResult::ForwardAndIgnore
    }

    fn input_event(
        self: Pin<&Self>,
        _: &MouseEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        _: &mut crate::cursor::MouseCursorInner,
    ) -> InputEventResult {
        InputEventResult::EventIgnored
    }

    fn capture_key_event(
        self: Pin<&Self>,
        _: &InternalKeyEvent,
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

    fn render(
        self: Pin<&Self>,
        _backend: &mut ItemRendererRef,
        _self_rc: &ItemRc,
        _size: LogicalSize,
    ) -> RenderingResult {
        if self.render_in_place() {
            RenderingResult::ContinueRenderingChildren
        } else {
            RenderingResult::ContinueRenderingWithoutChildren
        }
    }

    fn bounding_rect(
        self: Pin<&Self>,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        geometry: LogicalRect,
    ) -> LogicalRect {
        geometry
    }

    fn clips_children(self: Pin<&Self>) -> bool {
        false
    }
}

impl ItemConsts for ShaderEffectSource {
    const cached_rendering_data_offset: const_field_offset::FieldOffset<
        ShaderEffectSource,
        CachedRenderingData,
    > = ShaderEffectSource::FIELD_OFFSETS.cached_rendering_data().as_unpinned_projection();
}
