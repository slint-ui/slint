// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! The render pass of the `ShaderEffect` element, shared by the renderers that use wgpu.

use super::wgpu;
use crate::SharedString;
use crate::item_rendering::{ItemCache, ItemRenderer};
use crate::item_tree::{ItemRc, ItemWeak, ParentItemTraversalMode};
use crate::items::{RenderingResult, ShaderEffect, ShaderEffectSource};
use crate::lengths::{LogicalRect, PhysicalPx};
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::pin::Pin;
use std::collections::HashMap;

type PhysicalSize = euclid::Size2D<f32, PhysicalPx>;

/// The format of the texture that [`ShaderEffectPass::run`] returns.
pub const OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Draws a quad over the whole target. `uv` spans the target, and `pos` is the position in
/// logical pixels relative to the element, from the rectangle in `geometry`.
const VERTEX_SHADER: &str = r#"
struct Geometry { rect: vec4<f32> }
@group(1) @binding(0) var<uniform> geometry: Geometry;

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) pos: vec2<f32>,
}

@vertex
fn main(@builtin(vertex_index) index: u32) -> Output {
    let uv = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    var out: Output;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    out.pos = geometry.rect.xy + uv * geometry.rect.zw;
    return out;
}
"#;

/// Copies a texture, upside down.
const FLIP_SHADER: &str = r#"
@group(0) @binding(0) var source: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    return vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    let texel = vec2<i32>(position.xy);
    return textureLoad(source, vec2<i32>(texel.x, size.y - 1 - texel.y), 0);
}
"#;

struct Shared {
    vertex_module: wgpu::ShaderModule,
    flip_layout: wgpu::BindGroupLayout,
    flip_pipeline: wgpu::RenderPipeline,
    geometry_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Bound to the textures that have no source.
    transparent: wgpu::Texture,
}

/// The pipeline of a shader, and the layout of its group 0.
#[derive(Clone)]
struct Pipeline {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

/// Runs the fragment shaders of `ShaderEffect` elements.
///
/// Keep one per device: it caches a pipeline for each shader. A shader that fails to compile
/// is reported once, and [`Self::run`] returns `None` for it from then on.
#[derive(Default)]
pub struct ShaderEffectPass {
    shared: RefCell<Option<(wgpu::Device, Rc<Shared>)>>,
    pipelines: RefCell<HashMap<SharedString, Option<Pipeline>>>,
}

impl ShaderEffectPass {
    fn shared(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Rc<Shared> {
        let mut shared = self.shared.borrow_mut();
        if let Some((shared_device, shared)) = shared.as_ref()
            && shared_device == device
        {
            return shared.clone();
        }
        self.pipelines.borrow_mut().clear();

        let vertex_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Slint ShaderEffect vertex shader"),
            source: wgpu::ShaderSource::Wgsl(VERTEX_SHADER.into()),
        });
        let geometry_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Slint ShaderEffect geometry"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Slint ShaderEffect sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let flip_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Slint ShaderEffect flip"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let flip_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Slint ShaderEffect flip"),
            source: wgpu::ShaderSource::Wgsl(FLIP_SHADER.into()),
        });
        let flip_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Slint ShaderEffect flip"),
            bind_group_layouts: &[Some(&flip_layout)],
            immediate_size: 0,
        });
        let flip_pipeline = render_pipeline(
            device,
            &flip_pipeline_layout,
            &flip_module,
            Some("vertex"),
            &flip_module,
            Some("fragment"),
        );
        let transparent = output_texture(
            device,
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        clear(device, queue, &transparent);
        let new = Rc::new(Shared {
            vertex_module,
            flip_layout,
            flip_pipeline,
            geometry_layout,
            sampler,
            transparent,
        });
        *shared = Some((device.clone(), new.clone()));
        new
    }

    fn pipeline(
        &self,
        device: &wgpu::Device,
        shared: &Shared,
        shader: &SharedString,
        texture_bindings: &[u32],
        sampler_bindings: &[u32],
    ) -> Option<Pipeline> {
        if let Some(pipeline) = self.pipelines.borrow().get(shader) {
            return pipeline.clone();
        }
        let uniforms = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let textures = texture_bindings.iter().map(|binding| wgpu::BindGroupLayoutEntry {
            binding: *binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        let samplers = sampler_bindings.iter().map(|binding| wgpu::BindGroupLayoutEntry {
            binding: *binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
        let entries =
            core::iter::once(uniforms).chain(textures).chain(samplers).collect::<Vec<_>>();

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Slint ShaderEffect bindings"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Slint ShaderEffect"),
            bind_group_layouts: &[Some(&layout), Some(&shared.geometry_layout)],
            immediate_size: 0,
        });
        let fragment_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Slint ShaderEffect fragment shader"),
            source: wgpu::ShaderSource::Wgsl(shader.as_str().into()),
        });
        let pipeline = render_pipeline(
            device,
            &pipeline_layout,
            &shared.vertex_module,
            None,
            &fragment_module,
            None,
        );
        // On the web, the error arrives asynchronously, and the pipeline is used regardless.
        let pipeline = match super::poll_once(scope.pop()).flatten() {
            Some(error) => {
                crate::debug_log!("ShaderEffect: the shader can't be used: {error}");
                None
            }
            None => Some(Pipeline { layout, pipeline }),
        };
        self.pipelines.borrow_mut().insert(shader.clone(), pipeline.clone());
        pipeline
    }

    /// Runs `shader`, and returns the result in a texture of `size`, in [`OUTPUT_FORMAT`].
    ///
    /// `uniform_data` is the item's `uniform-data`, with the rectangles of the textures filled
    /// in.
    /// `texture_bindings` and `sampler_bindings` are the item's properties of the same name.
    /// `textures` has the texture for each binding that has a source.
    /// Each must allow `TEXTURE_BINDING`.
    /// `rect` is the area that the result covers, relative to the item.
    /// `previous` is what this returned for the same item before: its texture and buffers are
    /// reused where they fit.
    /// Submit the returned commands before sampling the texture.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        shader: &SharedString,
        uniform_data: &[f32],
        texture_bindings: &[u32],
        sampler_bindings: &[u32],
        textures: &[(u32, wgpu::Texture)],
        size: wgpu::Extent3d,
        rect: LogicalRect,
        previous: Option<&PassOutput>,
    ) -> Option<(PassOutput, wgpu::CommandBuffer)> {
        let shared = self.shared(device, queue);
        let pipeline =
            self.pipeline(device, &shared, shader, texture_bindings, sampler_bindings)?;

        let output = match previous {
            Some(previous) if previous.texture.size() == size => previous.texture.clone(),
            _ => output_texture(device, size),
        };
        // A uniform buffer can't be empty, and its size must be a multiple of 16.
        let mut uniforms = uniform_data.to_vec();
        uniforms.resize(uniforms.len().next_multiple_of(4).max(4), 0.);
        let uniform_buffer = buffer(
            device,
            queue,
            "Slint ShaderEffect uniforms",
            &uniforms,
            previous.map(|previous| &previous.uniforms),
        );
        let geometry =
            [rect.origin.x, rect.origin.y, rect.size.width, rect.size.height].map(|v| v as f32);
        let geometry_buffer = buffer(
            device,
            queue,
            "Slint ShaderEffect geometry",
            &geometry,
            previous.map(|previous| &previous.geometry),
        );

        let views = texture_bindings
            .iter()
            .map(|binding| {
                let texture = textures
                    .iter()
                    .find(|(b, _)| b == binding)
                    .map_or(&shared.transparent, |(_, texture)| texture);
                (*binding, texture.create_view(&Default::default()))
            })
            .collect::<Vec<_>>();
        let entries = core::iter::once(wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform_buffer.as_entire_binding(),
        })
        .chain(views.iter().map(|(binding, view)| wgpu::BindGroupEntry {
            binding: *binding,
            resource: wgpu::BindingResource::TextureView(view),
        }))
        .chain(sampler_bindings.iter().map(|binding| wgpu::BindGroupEntry {
            binding: *binding,
            resource: wgpu::BindingResource::Sampler(&shared.sampler),
        }))
        .collect::<Vec<_>>();
        let effect_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Slint ShaderEffect bindings"),
            layout: &pipeline.layout,
            entries: &entries,
        });
        let geometry_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Slint ShaderEffect geometry"),
            layout: &shared.geometry_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: geometry_buffer.as_entire_binding(),
            }],
        });

        let commands = draw(
            device,
            &output,
            Some((&pipeline.pipeline, &[&effect_bind_group, &geometry_bind_group])),
        );
        Some((
            PassOutput { texture: output, uniforms: uniform_buffer, geometry: geometry_buffer },
            commands,
        ))
    }

    /// Returns a copy of `source` that is upside down.
    ///
    /// `source` must allow `TEXTURE_BINDING`.
    pub fn flip_vertically(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
    ) -> wgpu::Texture {
        let shared = self.shared(device, queue);
        let output = output_texture(device, source.size());
        let source_view = source.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Slint ShaderEffect flip"),
            layout: &shared.flip_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&source_view),
            }],
        });
        queue.submit(Some(draw(device, &output, Some((&shared.flip_pipeline, &[&bind_group])))));
        output
    }
}

fn render_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    vertex_module: &wgpu::ShaderModule,
    vertex_entry_point: Option<&str>,
    fragment_module: &wgpu::ShaderModule,
    fragment_entry_point: Option<&str>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Slint ShaderEffect"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: vertex_module,
            entry_point: vertex_entry_point,
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: fragment_module,
            entry_point: fragment_entry_point,
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: OUTPUT_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn output_texture(device: &wgpu::Device, size: wgpu::Extent3d) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Slint ShaderEffect output"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OUTPUT_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn clear(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) {
    queue.submit(Some(draw(device, target, None)));
}

/// Returns the commands that clear `target` to transparent, then draw a quad over all of it
/// with the pipeline and its bind groups.
fn draw(
    device: &wgpu::Device,
    target: &wgpu::Texture,
    pipeline: Option<(&wgpu::RenderPipeline, &[&wgpu::BindGroup])>,
) -> wgpu::CommandBuffer {
    let view = target.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Slint ShaderEffect"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Slint ShaderEffect"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some((pipeline, bind_groups)) = pipeline {
            pass.set_pipeline(pipeline);
            for (index, bind_group) in bind_groups.iter().enumerate() {
                pass.set_bind_group(index as u32, *bind_group, &[]);
            }
            pass.draw(0..4, 0..1);
        }
    }
    encoder.finish()
}

/// Writes `data` into `previous` if it has the size, otherwise into a new buffer.
fn buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    data: &[f32],
    previous: Option<&wgpu::Buffer>,
) -> wgpu::Buffer {
    let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
    let buffer = match previous {
        Some(previous) if previous.size() == bytes.len() as u64 => previous.clone(),
        _ => device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
    };
    queue.write_buffer(&buffer, 0, &bytes);
    buffer
}

/// What [`ShaderEffectPass::run`] returns: the shader's output, and the buffers it read.
#[derive(Clone)]
pub struct PassOutput {
    /// The shader's output.
    pub texture: wgpu::Texture,
    uniforms: wgpu::Buffer,
    geometry: wgpu::Buffer,
}

/// The textures of the `ShaderEffect` items that a renderer draws, and the pass that runs
/// their shaders.
pub struct ShaderEffectCache<Image> {
    pass: ShaderEffectPass,
    /// Each source element, rendered into its own geometry, and the texture that the shaders
    /// sample.
    sources: ItemCache<Option<(Image, wgpu::Texture)>>,
    /// The shader's output for each item, with the rectangle it covers relative to the item.
    outputs: ItemCache<Option<EffectOutput<Image>>>,
    /// The sources being rendered, so that a source that contains its own effect renders as
    /// transparent instead of recursing.
    rendering: RefCell<Vec<ItemRc>>,
    /// The items drawn since [`prepare_shader_effects`].
    drawn: RefCell<Vec<ItemWeak>>,
    /// Whether a source was rendered since [`ShaderEffectRenderer::finish_images`].
    unfinished_sources: Cell<bool>,
}

impl<Image> Default for ShaderEffectCache<Image> {
    fn default() -> Self {
        Self {
            pass: Default::default(),
            sources: Default::default(),
            outputs: Default::default(),
            rendering: Default::default(),
            drawn: Default::default(),
            unfinished_sources: Default::default(),
        }
    }
}

impl<Image: Clone> ShaderEffectCache<Image> {
    /// Call at the start of each frame.
    pub fn clear_cache_if_scale_factor_changed(&self, window: &crate::api::Window) {
        self.sources.clear_cache_if_scale_factor_changed(window);
        self.outputs.clear_cache_if_scale_factor_changed(window);
    }

    /// Drops the textures of the items of `component`.
    pub fn component_destroyed(&self, component: crate::item_tree::ItemTreeRef) {
        self.sources.component_destroyed(component);
        self.outputs.component_destroyed(component);
    }

    /// Whether there are no textures.
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty() && self.outputs.is_empty()
    }

    /// Drops every texture.
    pub fn clear_all(&self) {
        self.sources.clear_all();
        self.outputs.clear_all();
    }
}

/// What [`render_shader_effect`] keeps for an item.
#[derive(Clone)]
struct EffectOutput<Image> {
    /// The area the output covers, relative to the item.
    rect: LogicalRect,
    image: Image,
    pass: PassOutput,
    /// The texture of each image of `image-data`, to reuse while the image stays.
    images: Vec<(crate::graphics::Image, wgpu::Texture)>,
}

/// A renderer that draws `ShaderEffect` items with [`render_shader_effect`].
///
/// The `'cache` lifetime lets `shader_effect_cache` hand out a reference that doesn't
/// borrow `self`.
pub trait ShaderEffectRenderer<'cache>: ItemRenderer {
    /// The renderer's handle to a texture.
    type Image: Clone;

    /// The cache that [`render_shader_effect`] keeps the textures in.
    fn shader_effect_cache(&self) -> &'cache ShaderEffectCache<Self::Image>;

    /// The device and queue the renderer draws with, or `None` when it doesn't currently draw
    /// with wgpu.
    fn wgpu_device_and_queue(&self) -> Option<(wgpu::Device, wgpu::Queue)>;

    /// Creates an image of `physical_size`, cleared to transparent, and calls `render` with a
    /// renderer that draws into it, with the origin at the image's top-left corner.
    ///
    /// `previous` is what this returned for the same source before.
    /// Reuse its texture when it has the size.
    fn render_to_image(
        &mut self,
        physical_size: PhysicalSize,
        previous: Option<Self::Image>,
        render: &mut dyn FnMut(&mut dyn ItemRenderer),
    ) -> Option<Self::Image>;

    /// Returns the texture of `image`, which allows `TEXTURE_BINDING`.
    /// The texture may lack the drawing into `image` until [`Self::finish_images`].
    fn image_to_wgpu_texture(&mut self, image: &Self::Image) -> Option<wgpu::Texture>;

    /// Finishes the drawing into the images of [`Self::render_to_image`] so far.
    fn finish_images(&mut self) {}

    /// Submits `commands`, which render into textures that the renderer then draws, ahead of
    /// the drawing.
    fn submit_commands(&mut self, commands: wgpu::CommandBuffer) {
        if let Some((_, queue)) = self.wgpu_device_and_queue() {
            queue.submit(Some(commands));
        }
    }

    /// Whether the textures of [`Self::render_to_image`] store the bottom row first.
    fn source_is_flipped(&self) -> bool {
        false
    }

    /// Wraps `texture`, in [`OUTPUT_FORMAT`] and with premultiplied colors, as an image.
    fn wgpu_texture_to_image(&mut self, texture: wgpu::Texture) -> Option<Self::Image>;

    /// Draws `image` over `rect`, relative to the current item.
    fn draw_shader_effect_image(&mut self, image: &Self::Image, rect: LogicalRect);
}

/// Draws `effect`: the output of its shader, which samples the effect's sources.
///
/// The textures of the sources stay cached while only the uniforms change.
/// When the renderer has no device, or the shader fails, this draws nothing and returns
/// [`RenderingResult::ContinueRenderingChildren`], so the children appear unchanged.
pub fn render_shader_effect<'cache, R>(
    renderer: &mut R,
    effect: Pin<&ShaderEffect>,
    item_rc: &ItemRc,
) -> RenderingResult
where
    R: ShaderEffectRenderer<'cache> + ?Sized + 'cache,
{
    let Some((device, queue)) = renderer.wgpu_device_and_queue() else {
        return RenderingResult::ContinueRenderingChildren;
    };
    let cache = renderer.shader_effect_cache();
    cache.drawn.borrow_mut().push(item_rc.downgrade());

    let output = cache.outputs.get_or_update_cache_entry(item_rc, || {
        let rect = effect.output_rect(item_rc.geometry().size);
        let size = texture_size(renderer, &device, rect)?;
        let mut uniforms: Vec<f32> = effect.uniform_data().iter().map(|v| *v as f32).collect();
        let origin = window_origin(item_rc);
        let previous = cache.outputs.with_entry(item_rc, |entry| entry.clone());
        let mut textures = Vec::new();
        let mut images = Vec::new();
        for (image, binding) in effect.image_data().iter().zip(effect.image_bindings().iter()) {
            let reused = previous
                .iter()
                .flat_map(|previous| &previous.images)
                .find(|(previous, _)| previous == image)
                .map(|(_, texture)| texture.clone());
            if let Some(texture) = reused.or_else(|| image_texture(&device, &queue, image)) {
                textures.push((*binding as u32, texture.clone()));
                images.push((image.clone(), texture));
            }
        }
        for source in effect.sources() {
            let Some(source_rc) = source.item.upgrade() else { continue };
            if let Some(offset) = source.rect_offset
                && let Some(slots) = uniforms.get_mut(offset..offset + 4)
            {
                let position = window_origin(&source_rc) - origin;
                let size = source_rc.geometry().size;
                slots.copy_from_slice(
                    &[position.x, position.y, size.width, size.height].map(|v| v as f32),
                );
            }
            if let Some(texture) = source_texture(renderer, &device, &queue, &source_rc) {
                textures.push((source.binding, texture));
            }
        }
        if cache.unfinished_sources.take() {
            renderer.finish_images();
        }
        let bindings =
            |values: &[crate::Coord]| values.iter().map(|v| *v as u32).collect::<Vec<_>>();
        let (output, commands) = cache.pass.run(
            &device,
            &queue,
            &effect.fragment_shader(),
            &uniforms,
            &bindings(&effect.texture_bindings()),
            &bindings(&effect.sampler_bindings()),
            &textures,
            size,
            rect,
            previous.as_ref().map(|previous| &previous.pass),
        )?;
        renderer.submit_commands(commands);
        let image = match previous {
            Some(previous) if previous.pass.texture == output.texture => previous.image,
            _ => renderer.wgpu_texture_to_image(output.texture.clone())?,
        };
        Some(EffectOutput { rect, image, pass: output, images })
    });

    match output {
        Some(EffectOutput { rect, image, .. }) => {
            renderer.draw_shader_effect_image(&image, rect);
            RenderingResult::ContinueRenderingWithoutChildren
        }
        None => RenderingResult::ContinueRenderingChildren,
    }
}

/// Renders the sources of the items that the previous frame drew, so that the renderer finishes
/// them at once instead of in the middle of the frame.
///
/// Call at the start of each frame, before drawing into the frame.
pub fn prepare_shader_effects<'cache, R>(renderer: &mut R)
where
    R: ShaderEffectRenderer<'cache> + ?Sized + 'cache,
{
    let Some((device, queue)) = renderer.wgpu_device_and_queue() else { return };
    let cache = renderer.shader_effect_cache();
    let drawn = cache.drawn.take();
    for effect_rc in drawn.iter().filter_map(ItemWeak::upgrade) {
        let Some(effect) = effect_rc.downcast::<ShaderEffect>() else { continue };
        for source in effect.as_pin_ref().sources() {
            // A source that contains its effect draws the effect with the source transparent,
            // and the cache would keep that output.
            if let Some(source_rc) = source.item.upgrade()
                && !contains(&source_rc, &effect_rc)
            {
                source_texture(renderer, &device, &queue, &source_rc);
            }
        }
    }
    if cache.unfinished_sources.take() {
        renderer.finish_images();
    }
}

/// Whether `item` is `ancestor` or one of its descendants.
fn contains(ancestor: &ItemRc, item: &ItemRc) -> bool {
    let mut item = Some(item.clone());
    while let Some(current) = item {
        if &current == ancestor {
            return true;
        }
        item = current.parent_item(ParentItemTraversalMode::FindAllParents);
    }
    false
}

/// The size in physical pixels of a texture that covers `rect`, or `None` when it would be
/// empty or too large for the device.
fn texture_size<R: ItemRenderer + ?Sized>(
    renderer: &R,
    device: &wgpu::Device,
    rect: LogicalRect,
) -> Option<wgpu::Extent3d> {
    let (size, _) = scaled_texture_size(renderer, device, rect, 1.)?;
    Some(size)
}

/// The size of a texture that holds `rect` at `scale` times the window's resolution, and the
/// scale that fits the device's maximum texture size.
fn scaled_texture_size<R: ItemRenderer + ?Sized>(
    renderer: &R,
    device: &wgpu::Device,
    rect: LogicalRect,
    scale: f32,
) -> Option<(wgpu::Extent3d, f32)> {
    let full_size = rect.size.cast::<f32>() * renderer.scale_factor().get();
    let max_size = device.limits().max_texture_dimension_2d as f32;
    let scale = scale.min(max_size / full_size.width).min(max_size / full_size.height);
    if scale.is_nan() || scale <= 0. {
        return None;
    }
    let size = (full_size * scale).ceil().try_cast::<u32>()?;
    (!size.is_empty()).then_some((
        wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
        scale,
    ))
}

/// The position of the item's top-left corner in the window.
fn window_origin(item_rc: &ItemRc) -> euclid::Vector2D<crate::Coord, crate::lengths::LogicalPx> {
    item_rc.map_to_window(item_rc.geometry().origin).to_vector()
}

/// The texture of `source_rc`, rendered over its geometry.
///
/// A `ShaderEffectSource` renders at `texture-scale` times the window's resolution.
/// With `live` set to `false`, it keeps the texture it rendered first.
fn source_texture<'cache, R>(
    renderer: &mut R,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    source_rc: &ItemRc,
) -> Option<wgpu::Texture>
where
    R: ShaderEffectRenderer<'cache> + ?Sized + 'cache,
{
    let cache = renderer.shader_effect_cache();
    if cache.rendering.borrow().contains(source_rc) {
        return None;
    }
    let (_, texture) = cache.sources.get_or_update_cache_entry(source_rc, || {
        let size = source_rc.geometry().size;
        let wrapper = source_rc.downcast::<ShaderEffectSource>();
        let live = wrapper.as_ref().is_none_or(|wrapper| wrapper.as_pin_ref().live());
        let texture_scale =
            wrapper.as_ref().map_or(1., |wrapper| wrapper.as_pin_ref().texture_scale());
        let (physical_size, texture_scale) =
            scaled_texture_size(renderer, device, LogicalRect::from_size(size), texture_scale)?;

        let previous = cache.sources.with_entry(source_rc, |entry| entry.clone());
        let mut previous = previous.map(|(image, _)| image);
        cache.rendering.borrow_mut().push(source_rc.clone());
        let mut render = || {
            renderer.render_to_image(
                euclid::size2(physical_size.width, physical_size.height).cast(),
                previous.take(),
                &mut |item_renderer| {
                    let window_adapter = item_renderer.window().window_adapter();
                    if wrapper.is_some() {
                        item_renderer.scale(texture_scale, texture_scale);
                        crate::item_rendering::render_item_children(
                            item_renderer,
                            source_rc.item_tree(),
                            source_rc.index() as isize,
                            &window_adapter,
                        );
                    } else {
                        let origin =
                            crate::properties::evaluate_no_tracking(|| source_rc.geometry().origin);
                        item_renderer.translate(-origin.to_vector());
                        crate::item_rendering::render_item(
                            item_renderer,
                            source_rc,
                            &window_adapter,
                        );
                    }
                },
            )
        };
        let image = if live { render() } else { crate::properties::evaluate_no_tracking(render) };
        cache.rendering.borrow_mut().pop();

        let image = image?;
        cache.unfinished_sources.set(true);
        let texture = renderer.image_to_wgpu_texture(&image)?;
        let texture = if renderer.source_is_flipped() {
            cache.pass.flip_vertically(device, queue, &texture)
        } else {
            texture
        };
        Some((image, texture))
    })?;
    Some(texture)
}

/// The texture of `image`: a wgpu texture as it is, with all its mip levels, or another image
/// uploaded with one level and its colors not premultiplied.
fn image_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &crate::graphics::Image,
) -> Option<wgpu::Texture> {
    #[cfg(feature = "unstable-wgpu-31")]
    if let Some(texture) = image.to_wgpu_31_texture() {
        return Some(texture);
    }
    let pixels = image.to_rgba8()?;
    let size =
        wgpu::Extent3d { width: pixels.width(), height: pixels.height(), depth_or_array_layers: 1 };
    if size.width == 0 || size.height == 0 {
        return None;
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Slint ShaderEffect image"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        texture.as_image_copy(),
        pixels.as_bytes(),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size.width * 4),
            rows_per_image: None,
        },
        size,
    );
    Some(texture)
}
