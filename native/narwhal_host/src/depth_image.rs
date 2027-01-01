// SPDX-License-Identifier: GPL-3.0-or-later
//! ShowZBuffer (#1863): a pane's depth buffer as a grey picture. Display only.
//!
//! The pane is drawn as usual; then its colours are replaced by the distance of each
//! pixel from the camera, read from that pane's own depth buffer: the nearest pixel is
//! white, the farthest black, and the grey between falls evenly with the distance.
//! The distance is measured along the view direction, as a depth buffer stores it.
//! Pixels where nothing was drawn are black. OURS: the range is that of the pixels the
//! pane shows now, so it follows a zoom or an orbit; with everything at one distance
//! (as far as the depth buffer can tell), all of it is white.
use super::render::{Gpu, DEPTH, SAMPLES};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

// The shader reads a multisampled depth buffer.
const _: () = assert!(SAMPLES > 1);

const RANGE: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;

// The first two passes find the smallest and largest depth in the pane (columns, then
// all columns); the third paints the greys.
const SHADER: &str = r"
struct Pane {
    rect: vec4<i32>,
    // near / (far - near) of a perspective camera.
    near: f32,
    parallel: f32,
    // The target stores what is written through the sRGB curve.
    srgb: f32,
    pad: f32,
}
@group(0) @binding(0) var<uniform> pane: Pane;
@group(0) @binding(1) var depth: texture_depth_multisampled_2d;
@group(1) @binding(0) var range: texture_2d<f32>;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fs_columns(@builtin(position) p: vec4f) -> @location(0) vec4f {
    var lo = 2.0;
    var hi = -1.0;
    for (var y = 0; y < pane.rect.w; y++) {
        let d = textureLoad(depth, vec2i(pane.rect.x + i32(p.x), pane.rect.y + y), 0);
        if d < 1.0 {
            lo = min(lo, d);
            hi = max(hi, d);
        }
    }
    return vec4f(lo, hi, 0.0, 1.0);
}

@fragment fn fs_range() -> @location(0) vec4f {
    var lo = 2.0;
    var hi = -1.0;
    for (var x = 0; x < pane.rect.z; x++) {
        let c = textureLoad(range, vec2i(x, 0), 0);
        lo = min(lo, c.x);
        hi = max(hi, c.y);
    }
    return vec4f(lo, hi, 0.0, 1.0);
}

// A stored depth as a distance from the camera (perspective) or from the near plane
// (parallel), up to a constant factor, which the grey does not depend on.
fn distance_of(d: f32) -> f32 {
    if pane.parallel > 0.5 {
        return d;
    }
    return 1.0 / ((1.0 - d) + pane.near);
}

@fragment fn fs_grey(@builtin(position) p: vec4f) -> @location(0) vec4f {
    let d = textureLoad(depth, vec2i(p.xy), 0);
    if d >= 1.0 {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }
    let c = textureLoad(range, vec2i(0, 0), 0);
    let near = distance_of(c.x);
    let far = distance_of(c.y);
    var g = 1.0;
    // Nearer together than this, the stored depths differ by their rounding only.
    if c.y - c.x > 3e-7 {
        g = clamp((far - distance_of(d)) / (far - near), 0.0, 1.0);
    }
    if pane.srgb > 0.5 {
        g = select(pow((g + 0.055) / 1.055, 2.4), g / 12.92, g <= 0.04045);
    }
    return vec4f(g, g, g, 1.0);
}
";

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Pane {
    rect: [i32; 4],
    near: f32,
    parallel: f32,
    srgb: f32,
    pad: f32,
}

/// The pipelines, made when a pane first shows its depth.
pub(crate) struct DepthImage {
    columns: wgpu::RenderPipeline,
    range: wgpu::RenderPipeline,
    grey: wgpu::RenderPipeline,
    pane_layout: wgpu::BindGroupLayout,
    range_layout: wgpu::BindGroupLayout,
    srgb: bool,
}

/// The pane to repaint: its rect in the target (pixels) and its camera's depth range.
#[derive(Clone, Copy)]
pub(crate) struct DepthPane {
    pub rect: [u32; 4],
    /// The near and far distances of a perspective camera; None: a parallel one.
    pub clip: Option<(f64, f64)>,
}

/// One pass of a screen-filling triangle into `view`, limited to `rect`.
fn fill(
    enc: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    groups: &[&wgpu::BindGroup],
    (view, resolve): (&wgpu::TextureView, Option<&wgpu::TextureView>),
    rect: Option<[u32; 4]>,
) {
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("depth picture"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: resolve,
            ops: wgpu::Operations {
                // The other panes of the target keep their pixels.
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some([x, y, w, h]) = rect {
        pass.set_scissor_rect(x, y, w, h);
    }
    pass.set_pipeline(pipeline);
    for (i, g) in groups.iter().enumerate() {
        pass.set_bind_group(i as u32, *g, &[]);
    }
    pass.draw(0..3, 0..1);
}

impl DepthImage {
    /// For targets of `format`, multisampled as the views are.
    pub(crate) fn new(graphics: &Gpu, format: wgpu::TextureFormat) -> DepthImage {
        let device = &graphics.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("depth picture"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let texture = |binding, sample_type, multisampled| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled,
            },
            count: None,
        };
        let pane_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("depth picture pane"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture(1, wgpu::TextureSampleType::Depth, true),
            ],
        });
        let range_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("depth picture range"),
            entries: &[texture(
                0,
                wgpu::TextureSampleType::Float { filterable: false },
                false,
            )],
        });
        let pipeline = |fragment: &str, format, samples, ranged: bool| {
            let both = [Some(&pane_layout), Some(&range_layout)];
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("depth picture"),
                bind_group_layouts: if ranged { &both } else { &both[..1] },
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("depth picture"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        DepthImage {
            columns: pipeline("fs_columns", RANGE, 1, false),
            range: pipeline("fs_range", RANGE, 1, true),
            grey: pipeline("fs_grey", format, SAMPLES, true),
            pane_layout,
            range_layout,
            srgb: format.is_srgb(),
        }
    }

    /// Repaints `pane` of the multisampled `color` (resolved into `target`) with the
    /// greys of `depth`, the depth buffer it was drawn with ([`DEPTH`]).
    pub(crate) fn paint(
        &self,
        graphics: &Gpu,
        enc: &mut wgpu::CommandEncoder,
        pane: DepthPane,
        color: &wgpu::TextureView,
        target: Option<&wgpu::TextureView>,
        depth: &wgpu::TextureView,
    ) {
        debug_assert_eq!(depth.texture().format(), DEPTH);
        let device = &graphics.device;
        let [x, y, w, h] = pane.rect;
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("depth picture pane"),
            contents: bytemuck::bytes_of(&Pane {
                rect: [x as i32, y as i32, w as i32, h as i32],
                near: pane.clip.map_or(0.0, |(n, f)| (n / (f - n)) as f32),
                parallel: if pane.clip.is_none() { 1.0 } else { 0.0 },
                srgb: if self.srgb { 1.0 } else { 0.0 },
                pad: 0.0,
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let pane_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("depth picture pane"),
            layout: &self.pane_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        });
        let range = |width| {
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("depth picture range"),
                    size: wgpu::Extent3d {
                        width,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: RANGE,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("depth picture range"),
                layout: &self.range_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            (view, group)
        };
        let (columns, whole) = (range(w), range(1));
        fill(enc, &self.columns, &[&pane_group], (&columns.0, None), None);
        fill(
            enc,
            &self.range,
            &[&pane_group, &columns.1],
            (&whole.0, None),
            None,
        );
        fill(
            enc,
            &self.grey,
            &[&pane_group, &whole.1],
            (color, target),
            Some(pane.rect),
        );
    }
}
