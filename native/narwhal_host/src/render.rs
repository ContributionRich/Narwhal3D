// SPDX-License-Identifier: GPL-3.0-or-later
//! wgpu viewport renderer: grid, shaded display meshes and wires. Backends are chosen by
//! wgpu (Vulkan, DX12, the portable native API, GL). Vertices are uploaded relative to the
//! scene centre so binary32 keeps precision far from the origin.

use crate::camera::{mul, Camera, M4};
use crate::tess::{Shaded, Wires, P3};
use bytemuck::{Pod, Zeroable};
use narwhal_ui_core::grid_render::GridSettings;
use wgpu::util::DeviceExt;

/// The viewport's target format: sRGB, so shading and blending happen in linear light
/// and the hardware encodes on write (the MSAA resolve and glass blend are linear too).
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The format the viewport renders an [`Offscreen`] frame in on this device: [`FORMAT`]
/// where texture views may reinterpret sRGB (`DownlevelFlags::VIEW_FORMATS`), else the
/// plain [`UI_FORMAT`] with the shader encoding sRGB itself (the GL backend).
pub fn viewport_format(gpu: &Gpu) -> wgpu::TextureFormat {
    if gpu
        .adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::VIEW_FORMATS)
    {
        FORMAT
    } else {
        UI_FORMAT
    }
}

/// The 2D chrome's format: the same texels viewed without sRGB encoding (its colours
/// are already display values).
pub const UI_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// OURS: multisample anti-aliasing of the viewport (edges and silhouettes), resolved
/// into the target. 4 is the count every wgpu backend supports for these formats.
pub const SAMPLES: u32 = 4;

/// Viewport colours as displayed (sRGB-encoded 0..1; the shader decodes them to
/// linear light, so a flat colour shows exactly as written). MEASURED: the Blender
/// host takes the viewport background, grid and axis colours from the theme tokens
/// (narwhal3d/grid_render.py `draw`: design.VIEWPORT_BG, GRID_MINOR, GRID_MAJOR,
/// AXIS_X, AXIS_Y; ui.py `VIEWPORT_BG`), so these read the host's theme
/// ([`crate::ui::theme`]) the same way.
pub fn background() -> [f64; 4] {
    crate::ui::token("VIEWPORT_BG")
}
fn theme_f32(name: &str) -> [f32; 4] {
    crate::ui::token(name).map(|v| v as f32)
}
/// MEASURED narwhal3d/ui.py `SELECT_COLOR` (1.0, 0.85, 0.0): selected objects, curves
/// and sub-objects.
pub const SELECTED: [f32; 4] = [1.0, 0.85, 0.0, 1.0];
/// OURS: a drag preview's shaded colour (the selection yellow).
pub const PREVIEW: [f32; 4] = SELECTED;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Shaded,
    Wireframe,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_proj: [f32; 16],
    light: [f32; 4],
}

const SHADER: &str = r#"
struct U { view_proj: mat4x4<f32>, light: vec4<f32> };
@group(0) @binding(0) var<uniform> u: U;
struct V { @builtin(position) pos: vec4<f32>, @location(0) normal: vec3<f32>, @location(1) color: vec4<f32> };
@vertex fn vs(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) c: vec4<f32>) -> V {
  var o: V; o.pos = u.view_proj * vec4<f32>(p, 1.0); o.normal = n; o.color = c; return o;
}
// Colours arrive sRGB-encoded (as displayed) and are lit in linear light. light.w is 1
// when the target cannot encode (a non-sRGB surface): the shader encodes instead.
fn to_linear(c: vec3<f32>) -> vec3<f32> {
  return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}
fn to_srgb(c: vec3<f32>) -> vec3<f32> {
  return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}
fn out(c: vec3<f32>, a: f32) -> vec4<f32> {
  if (u.light.w > 0.5) { return vec4<f32>(to_srgb(c), a); }
  return vec4<f32>(c, a);
}
@fragment fn fs_flat(v: V) -> @location(0) vec4<f32> { return out(to_linear(v.color.rgb), v.color.a); }
@fragment fn fs_lit(v: V) -> @location(0) vec4<f32> {
  let l = abs(dot(normalize(v.normal), u.light.xyz));
  return out(to_linear(v.color.rgb) * (0.35 + 0.65 * l), v.color.a);
}
"#;

/// Pictures: an image on its rectangle, sampled from an sRGB texture (linear values),
/// encoded like every other viewport colour.
const PICTURE_SHADER: &str = r#"
struct U { view_proj: mat4x4<f32>, light: vec4<f32> };
@group(0) @binding(0) var<uniform> u: U;
@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;
struct V { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex fn vs(@location(0) p: vec3<f32>, @location(1) uv: vec2<f32>) -> V {
  var o: V; o.pos = u.view_proj * vec4<f32>(p, 1.0); o.uv = uv; return o;
}
fn to_srgb(c: vec3<f32>) -> vec3<f32> {
  return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}
@fragment fn fs(v: V) -> @location(0) vec4<f32> {
  let c = textureSample(image, smp, v.uv);
  if (u.light.w > 0.5) { return vec4<f32>(to_srgb(c.rgb), 1.0); }
  return vec4<f32>(c.rgb, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PicVertex {
    pos: [f32; 3],
    uv: [f32; 2],
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_info: wgpu::AdapterInfo,
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
}

impl Gpu {
    pub fn new(
        surface: Option<&wgpu::Surface<'_>>,
        instance: wgpu::Instance,
    ) -> Result<Self, String> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("no GPU adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("narwhal-host"),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| format!("no GPU device: {e}"))?;
        Ok(Self {
            adapter_info: adapter.get_info(),
            device,
            queue,
            instance,
            adapter,
        })
    }

    pub fn instance() -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
    }

    /// Instance bound to a window system connection. MEASURED (Xvfb + Mesa, no Vulkan
    /// driver): without it the GL backend reports "gl not compatible with provided
    /// surface"; wgpu requires it for GLES presentation (and Wayland).
    pub fn instance_for_display(
        display: Box<dyn wgpu::wgt::WgpuHasDisplayHandle>,
    ) -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
            display,
        ))
    }

    pub fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    pub fn wgpu_instance(&self) -> &wgpu::Instance {
        &self.instance
    }
}

struct Buffer {
    buffer: wgpu::Buffer,
    count: u32,
}

pub struct Renderer {
    lit: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    /// Transparent triangles (alpha < 1), re-sorted back to front for each view.
    glass_tris: Vec<[Vertex; 3]>,
    glass_buffer: Option<wgpu::Buffer>,
    lines: wgpu::RenderPipeline,
    backdrop: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    bind: wgpu::BindGroup,
    origin: P3,
    grid: Option<Buffer>,
    shaded: Option<Buffer>,
    /// Wires coloured for shaded views and for wireframe views (per-pane display mode).
    wires: Option<Buffer>,
    wires_wireframe: Option<Buffer>,
    /// A drag's shaded preview (drawn in every display mode, OURS colour).
    preview: Option<Buffer>,
    pub mode: Mode,
    format: wgpu::TextureFormat,
    /// Picture rectangles, each with its image's bind group.
    pictures: Vec<(Buffer, wgpu::BindGroup)>,
    picture_pipeline: wgpu::RenderPipeline,
    picture_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// The multisampled colour and depth targets, made for the target's size.
    msaa: std::cell::RefCell<Option<(wgpu::Extent3d, wgpu::TextureView, wgpu::TextureView)>>,
}

fn f32v(p: P3, o: P3) -> [f32; 3] {
    [
        (p[0] - o[0]) as f32,
        (p[1] - o[1]) as f32,
        (p[2] - o[2]) as f32,
    ]
}

impl Renderer {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Self {
        let device = &gpu.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewport"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4];
        let blended = |topology, fragment: &str, bias: i32, depth: bool, glass: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attrs,
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: glass.then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(depth && !glass),
                    depth_compare: Some(if depth {
                        wgpu::CompareFunction::LessEqual
                    } else {
                        wgpu::CompareFunction::Always
                    }),
                    stencil: Default::default(),
                    bias: wgpu::DepthBiasState {
                        constant: bias,
                        slope_scale: if bias != 0 { 1.0 } else { 0.0 },
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = |topology, fragment: &str, bias: i32, depth: bool| {
            blended(topology, fragment, bias, depth, false)
        };
        // Transparent faces: depth-tested against the opaque scene, not written, blended
        // back to front (sorted per view in `draw_view`).
        let glass = blended(
            wgpu::PrimitiveTopology::TriangleList,
            "fs_lit",
            2,
            true,
            true,
        );
        // Faces are pushed back slightly so their own edges draw on top.
        let lit = pipeline(wgpu::PrimitiveTopology::TriangleList, "fs_lit", 2, true);
        let lines = pipeline(wgpu::PrimitiveTopology::LineList, "fs_flat", 0, true);
        // The grid is a backdrop: drawn first, never occluding or depth-fighting objects.
        let backdrop = pipeline(wgpu::PrimitiveTopology::LineList, "fs_flat", 0, false);
        let picture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("picture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pic_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("picture"),
            source: wgpu::ShaderSource::Wgsl(PICTURE_SHADER.into()),
        });
        let pic_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout), Some(&picture_layout)],
            immediate_size: 0,
        });
        let pic_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2];
        let picture_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("picture"),
            layout: Some(&pic_pl),
            vertex: wgpu::VertexState {
                module: &pic_module,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<PicVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &pic_attrs,
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &pic_module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 1.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("picture"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pictures: Vec::new(),
            picture_pipeline,
            picture_layout,
            sampler,
            lit,
            glass,
            glass_tris: Vec::new(),
            glass_buffer: None,
            lines,
            backdrop,
            uniforms,
            bind,
            origin: [0.0; 3],
            grid: None,
            shaded: None,
            preview: None,
            wires: None,
            wires_wireframe: None,
            mode: Mode::Shaded,
            format,
            msaa: Default::default(),
        }
    }

    fn upload(gpu: &Gpu, vertices: &[Vertex]) -> Option<Buffer> {
        (!vertices.is_empty()).then(|| Buffer {
            buffer: gpu
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytemuck::cast_slice(vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            count: vertices.len() as u32,
        })
    }

    /// Uploads the shaded mesh and grid; `origin` is the scene centre.
    pub fn set_scene(&mut self, gpu: &Gpu, origin: P3, shaded: &Shaded, colors: &[[f32; 4]]) {
        self.set_scene_skipping(gpu, origin, shaded, colors, &[]);
    }

    /// [`Renderer::set_scene`] leaving out the faces of the objects `skip` marks (Pictures,
    /// drawn with their image instead).
    pub fn set_scene_skipping(
        &mut self,
        gpu: &Gpu,
        origin: P3,
        shaded: &Shaded,
        colors: &[[f32; 4]],
        skip: &[bool],
    ) {
        self.origin = origin;
        let mut v = Vec::with_capacity(shaded.triangles.len() * 3);
        self.glass_tris.clear();
        for (k, t) in shaded.triangles.iter().enumerate() {
            if skip.get(shaded.owner[k] as usize) == Some(&true) {
                continue;
            }
            let c = tinted(colors[shaded.owner[k] as usize], shaded.tint.get(k));
            let tri = t.map(|i| {
                let n = shaded.normals[i as usize];
                Vertex {
                    pos: f32v(shaded.positions[i as usize], origin),
                    normal: [n[0] as f32, n[1] as f32, n[2] as f32],
                    color: c,
                }
            });
            if c[3] < 1.0 {
                self.glass_tris.push(tri);
            } else {
                v.extend(tri);
            }
        }
        self.shaded = Self::upload(gpu, &v);
        self.glass_buffer = (!self.glass_tris.is_empty()).then(|| {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("glass"),
                size: (self.glass_tris.len() * 3 * std::mem::size_of::<Vertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        self.grid = Self::upload(gpu, &grid_vertices(origin));
    }

    /// Uploads the Picture rectangles and their images (after [`Renderer::set_scene`],
    /// whose origin they share).
    pub fn set_pictures(&mut self, gpu: &Gpu, pictures: &[&crate::document::Picture]) {
        self.pictures.clear();
        for p in pictures {
            if p.width == 0 || p.height == 0 || p.rgba.len() != (p.width * p.height * 4) as usize {
                continue;
            }
            let size = wgpu::Extent3d {
                width: p.width,
                height: p.height,
                depth_or_array_layers: 1,
            };
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("picture"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            gpu.queue.write_texture(
                texture.as_image_copy(),
                &p.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(p.width * 4),
                    rows_per_image: None,
                },
                size,
            );
            let view = texture.create_view(&Default::default());
            let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("picture"),
                layout: &self.picture_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            // Image rows run top (t = 1) to bottom (t = 0).
            let c = p.corners;
            let v = |k: usize, uv: [f32; 2]| PicVertex {
                pos: f32v(c[k], self.origin),
                uv,
            };
            let quad = [
                v(0, [0.0, 1.0]),
                v(1, [1.0, 1.0]),
                v(2, [1.0, 0.0]),
                v(0, [0.0, 1.0]),
                v(2, [1.0, 0.0]),
                v(3, [0.0, 0.0]),
            ];
            let buffer = gpu
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("picture"),
                    contents: bytemuck::cast_slice(&quad),
                    usage: wgpu::BufferUsages::VERTEX,
                });
            self.pictures.push((Buffer { buffer, count: 6 }, bind));
        }
    }

    /// Uploads a drag's shaded preview (OURS: the selection highlight yellow, lit).
    pub fn set_preview(&mut self, gpu: &Gpu, preview: &Shaded) {
        let mut v = Vec::with_capacity(preview.triangles.len() * 3);
        for t in &preview.triangles {
            for &i in t {
                let n = preview.normals[i as usize];
                v.push(Vertex {
                    pos: f32v(preview.positions[i as usize], self.origin),
                    normal: [n[0] as f32, n[1] as f32, n[2] as f32],
                    color: PREVIEW,
                });
            }
        }
        self.preview = Self::upload(gpu, &v);
    }

    /// Uploads the wires (rebuilt when the view density changes): once with the shaded
    /// views' colours and once with the wireframe views' colours.
    pub fn set_wires(
        &mut self,
        gpu: &Gpu,
        wires: &Wires,
        shaded: &[[f32; 4]],
        wireframe: &[[f32; 4]],
    ) {
        self.wires = Self::upload(gpu, &wire_vertices(wires, shaded, self.origin));
        self.wires_wireframe = Self::upload(gpu, &wire_vertices(wires, wireframe, self.origin));
    }

    /// Clears the target and draws one view.
    pub fn draw(
        &self,
        gpu: &Gpu,
        cam: &Camera,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) {
        self.draw_view(gpu, cam, self.mode, target, depth, true);
    }

    /// Draws one view into its rect (`cam.x0, y0, width, height`) in display `mode`,
    /// clearing the whole target first when `clear` (the first view of a frame).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_view(
        &self,
        gpu: &Gpu,
        cam: &Camera,
        mode: Mode,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        clear: bool,
    ) {
        let o = self.origin;
        let shift = [
            1.0, 0.0, 0.0, o[0], 0.0, 1.0, 0.0, o[1], 0.0, 0.0, 1.0, o[2], 0.0, 0.0, 0.0, 1.0,
        ];
        let m: M4 = mul(&cam.view_projection(), &shift);
        let mut cols = [0f32; 16];
        for r in 0..4 {
            for c in 0..4 {
                cols[c * 4 + r] = m[r * 4 + c] as f32;
            }
        }
        let e = cam.eye();
        let t = cam.target;
        let d = [e[0] - t[0], e[1] - t[1], e[2] - t[2]];
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let u = Uniforms {
            view_proj: cols,
            light: [
                (d[0] / n) as f32,
                (d[1] / n) as f32,
                (d[2] / n) as f32,
                if self.format.is_srgb() { 0.0 } else { 1.0 },
            ],
        };
        gpu.queue
            .write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        // Transparent faces back to front from this view's eye (shifted coordinates).
        let glass = match (&self.glass_buffer, mode) {
            (Some(b), Mode::Shaded) => {
                let eye = [
                    (e[0] - o[0]) as f32,
                    (e[1] - o[1]) as f32,
                    (e[2] - o[2]) as f32,
                ];
                let far = |t: &[Vertex; 3]| -> f32 {
                    if cam.parallel {
                        let f = cam.forward();
                        let c = [0, 1, 2].map(|k| (t[0].pos[k] + t[1].pos[k] + t[2].pos[k]) / 3.0);
                        // Along the view direction: larger is farther.
                        c[0] * f[0] as f32 + c[1] * f[1] as f32 + c[2] * f[2] as f32
                    } else {
                        (0..3)
                            .map(|k| {
                                let c = (t[0].pos[k] + t[1].pos[k] + t[2].pos[k]) / 3.0 - eye[k];
                                c * c
                            })
                            .sum()
                    }
                };
                let mut sorted = self.glass_tris.clone();
                sorted.sort_by(|a, b| far(b).total_cmp(&far(a)));
                gpu.queue.write_buffer(b, 0, bytemuck::cast_slice(&sorted));
                Some((b, sorted.len() as u32 * 3))
            }
            _ => None,
        };
        // Multisampled targets for the target's size (the passed depth is single-sampled
        // and not used): every view draws into them and resolves into `target`.
        let size = target.texture().size();
        let mut msaa = self.msaa.borrow_mut();
        if msaa.as_ref().is_none_or(|(s, _, _)| *s != size) {
            let make = |format, label| {
                gpu.device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size,
                        mip_level_count: 1,
                        sample_count: SAMPLES,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        // TEXTURE_BINDING: [`Renderer::read_depth`] samples the depth.
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            *msaa = Some((
                size,
                make(self.format, "msaa colour"),
                make(DEPTH, "msaa depth"),
            ));
        }
        let (_, msaa_color, msaa_depth) = msaa.as_ref().expect("made above");
        // Single-sampled (SAMPLES = 1): straight into the target and its depth.
        let (color_view, resolve, depth_view) = if SAMPLES > 1 {
            (msaa_color, Some(target), msaa_depth)
        } else {
            (target, None, depth)
        };
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let [r, g, b, a] = if self.format.is_srgb() {
                let lin = |c: f64| {
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                };
                let [r, g, b, a] = background();
                [lin(r), lin(g), lin(b), a]
            } else {
                background()
            };
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target: resolve,
                    ops: wgpu::Operations {
                        load: if clear {
                            wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a })
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: if clear {
                            wgpu::LoadOp::Clear(1.0)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // The camera's rect is its viewport; views never overlap, so sharing the
            // depth buffer is safe. The rest of the target is left for the overlay.
            pass.set_viewport(
                cam.x0 as f32,
                cam.y0 as f32,
                cam.width as f32,
                cam.height as f32,
                0.0,
                1.0,
            );
            let (sx, sy) = (cam.x0.max(0.0) as u32, cam.y0.max(0.0) as u32);
            pass.set_scissor_rect(
                sx,
                sy,
                (cam.width as u32).max(1),
                (cam.height as u32).max(1),
            );
            pass.set_bind_group(0, &self.bind, &[]);
            if let Some(g) = &self.grid {
                pass.set_pipeline(&self.backdrop);
                pass.set_vertex_buffer(0, g.buffer.slice(..));
                pass.draw(0..g.count, 0..1);
            }
            if let (Mode::Shaded, Some(s)) = (mode, &self.shaded) {
                pass.set_pipeline(&self.lit);
                pass.set_vertex_buffer(0, s.buffer.slice(..));
                pass.draw(0..s.count, 0..1);
            }
            // Pictures show in every display mode (their image is what they are).
            if !self.pictures.is_empty() {
                pass.set_pipeline(&self.picture_pipeline);
                for (b, bind) in &self.pictures {
                    pass.set_bind_group(1, bind, &[]);
                    pass.set_vertex_buffer(0, b.buffer.slice(..));
                    pass.draw(0..b.count, 0..1);
                }
            }
            if let Some((b, n)) = glass {
                pass.set_pipeline(&self.glass);
                pass.set_vertex_buffer(0, b.slice(..));
                pass.draw(0..n, 0..1);
            }
            if let Some(p) = &self.preview {
                pass.set_pipeline(&self.lit);
                pass.set_vertex_buffer(0, p.buffer.slice(..));
                pass.draw(0..p.count, 0..1);
            }
            pass.set_pipeline(&self.lines);
            let wires = match mode {
                Mode::Shaded => &self.wires,
                Mode::Wireframe => &self.wires_wireframe,
            };
            if let Some(b) = wires {
                pass.set_vertex_buffer(0, b.buffer.slice(..));
                pass.draw(0..b.count, 0..1);
            }
        }
        gpu.queue.submit([enc.finish()]);
    }
}

/// Line-list vertices for `wires`, each coloured by its owner (`colors`).
fn wire_vertices(wires: &Wires, colors: &[[f32; 4]], origin: P3) -> Vec<Vertex> {
    let mut v = Vec::new();
    for k in 0..wires.owner.len() {
        let c = tinted(colors[wires.owner[k] as usize], wires.tint.get(k));
        let (a, b) = (wires.offsets[k] as usize, wires.offsets[k + 1] as usize);
        for s in a..b - 1 {
            for p in [wires.points[s], wires.points[s + 1]] {
                v.push(Vertex {
                    pos: f32v(p, origin),
                    normal: [0.0; 3],
                    color: c,
                });
            }
        }
    }
    v
}

/// CPlane grid lines from ui_core's default settings; positive half-axes coloured.
fn grid_vertices(origin: P3) -> Vec<Vertex> {
    let g = GridSettings::default();
    let (minor, major) = (theme_f32("GRID_MINOR"), theme_f32("GRID_MAJOR"));
    let (axis_x, axis_y) = (theme_f32("AXIS_X"), theme_f32("AXIS_Y"));
    let n = g.line_count;
    let ext = g.spacing * n as f64;
    let mut v = Vec::new();
    let mut line = |a: P3, b: P3, c: [f32; 4]| {
        for p in [a, b] {
            v.push(Vertex {
                pos: f32v(p, origin),
                normal: [0.0; 3],
                color: c,
            });
        }
    };
    for i in -n..=n {
        let s = i as f64 * g.spacing;
        let c = if i % g.major_every == 0 { major } else { minor };
        if i == 0 {
            line([-ext, 0.0, 0.0], [0.0, 0.0, 0.0], major);
            line([0.0, 0.0, 0.0], [ext, 0.0, 0.0], axis_x);
            line([0.0, -ext, 0.0], [0.0, 0.0, 0.0], major);
            line([0.0, 0.0, 0.0], [0.0, ext, 0.0], axis_y);
        } else {
            line([s, -ext, 0.0], [s, ext, 0.0], c);
            line([-ext, s, 0.0], [ext, s, 0.0], c);
        }
    }
    v
}

const DEPTH_COPY: &str = r"
@group(0) @binding(0) var d: texture_depth_multisampled_2d;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
    return vec4f(textureLoad(d, vec2i(p.xy), 0), 0.0, 0.0, 1.0);
}
";

impl Renderer {
    /// The depth of the last frame drawn with [`Renderer::draw_view`] (every view of
    /// that frame), for tests: one f32 per pixel, rows top first, the target's size.
    ///
    /// Semantics: SAMPLE 0 of the 4x-multisampled depth buffer (depth is not
    /// resolved; the colour is), wgpu NDC depth 0 = near plane .. 1 = far plane, and
    /// 1.0 where nothing was drawn (the clear value). None before the first frame.
    pub fn read_depth(&self, gpu: &Gpu) -> Option<Vec<f32>> {
        let msaa = self.msaa.borrow();
        let (size, _, depth) = msaa.as_ref()?;
        let device = &gpu.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("depth copy"),
            source: wgpu::ShaderSource::Wgsl(DEPTH_COPY.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: true,
                },
                count: None,
            }],
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(depth),
            }],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let format = wgpu::TextureFormat::R32Float;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("depth copy"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let out = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth copy"),
            size: *size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = out.create_view(&Default::default());
        let (w, h) = (size.width, size.height);
        let row = w * 4;
        let padded = row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (padded * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        enc.copy_texture_to_buffer(
            out.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            *size,
        );
        gpu.queue.submit([enc.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let data = slice.get_mapped_range().expect("mapped depth");
        let mut v = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            let s = (y * padded) as usize;
            v.extend(
                data[s..s + row as usize]
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])),
            );
        }
        Some(v)
    }
}

/// Offscreen target: colour + depth + readback.
pub struct Offscreen {
    pub width: u32,
    pub height: u32,
    color: wgpu::Texture,
    /// The viewport's view of the frame ([`viewport_format`]).
    pub color_view: wgpu::TextureView,
    /// The chrome's view of the same frame ([`UI_FORMAT`]).
    pub ui_view: wgpu::TextureView,
    pub depth_view: wgpu::TextureView,
}

pub fn depth_view(gpu: &Gpu, width: u32, height: u32) -> wgpu::TextureView {
    gpu.device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl Offscreen {
    pub fn new(gpu: &Gpu, width: u32, height: u32) -> Self {
        let color = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: UI_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: if viewport_format(gpu) == FORMAT {
                &[FORMAT]
            } else {
                &[]
            },
        });
        let view = |format| {
            color.create_view(&wgpu::TextureViewDescriptor {
                format: Some(format),
                ..Default::default()
            })
        };
        Self {
            width,
            height,
            color_view: view(viewport_format(gpu)),
            ui_view: view(UI_FORMAT),
            color,
            depth_view: depth_view(gpu, width, height),
        }
    }

    /// RGBA8 rows, top to bottom.
    pub fn read(&self, gpu: &Gpu) -> Vec<u8> {
        let row = self.width * 4;
        let padded = row.div_ceil(256) * 256;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (padded * self.height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            self.color.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            self.color.size(),
        );
        gpu.queue.submit([enc.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        let data = slice.get_mapped_range().expect("mapped frame");
        let mut out = Vec::with_capacity((row * self.height) as usize);
        for y in 0..self.height {
            let s = (y * padded) as usize;
            out.extend_from_slice(&data[s..s + row as usize]);
        }
        out
    }
}

/// A block-instance member draws in its own resolved colour, unless the instance is
/// selected (the selection colour wins).
pub fn tinted(owner: [f32; 4], tint: Option<&Option<[u8; 4]>>) -> [f32; 4] {
    match tint {
        Some(Some(c)) if owner != SELECTED => c.map(|v| v as f32 / 255.0),
        _ => owner,
    }
}
