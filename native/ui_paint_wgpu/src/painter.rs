//! The wgpu painter. One call paints a whole list into a caller-owned texture view in
//! one render pass: geometry batches share a vertex buffer, text segments are glyphon
//! renderers sharing one glyph atlas, and paint order is the list order.

use crate::fonts::FontSet;
use crate::ops::{PaintList, PaintOp};
use glyphon::{
    Attrs, Buffer, Cache, Color, Family, Metrics, Resolution, Shaping, SwashCache, TextArea,
    TextAtlas, TextBounds, TextRenderer, Viewport,
};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use wgpu::util::DeviceExt;

/// The format offscreen renders use. Draw-list colours are display-referred values that
/// the current host writes unconverted, so the target is a plain (non-sRGB) RGBA8 texture.
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[derive(Debug)]
pub enum PaintError {
    /// The list references a font id that was never registered.
    UnknownFont(u32),
    /// The list references an image or icon atlas that was never registered.
    UnknownImage(u32),
    /// A shaped run id that `shape_run` never returned.
    UnknownRun(u32),
    /// An operation this painter does not implement yet (named, never approximated).
    Unsupported(&'static str),
    /// Bad list structure (unbalanced clips, bad vertex counts, size mismatch).
    BadList(&'static str),
    Gpu(String),
}

impl std::fmt::Display for PaintError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PaintError {}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    pos: [f32; 2],
    color: [f32; 4],
    uv: [f32; 2],
    local: [f32; 2],
    half: [f32; 2],
    shape: [f32; 4],
    border: [f32; 4],
    dash: [f32; 4],
}

const MODE_ROUNDED: f32 = 1.0;
const MODE_DASHED: f32 = 2.0;
/// Anti-aliased line/edge: `local.x` = signed distance (px) from the centre line,
/// `shape.x` = half the width (today's ui.py aa_line.frag.glsl coverage).
const MODE_AA_LINE: f32 = 3.0;

/// Today's anti-aliased line as quads: per segment, sideways half the width plus a 1 px
/// fringe, lengthways half the width (ui.py aa_line.vert.glsl). `half` 0 = an edge fringe.
fn push_aa_segments(vertices: &mut Vec<Vertex>, pts: &[(f32, f32)], color: [f32; 4], half: f32) {
    for seg in pts.chunks(2) {
        let (a, b) = (seg[0], seg[1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt();
        let (tx, ty) = if len > 1e-6 {
            (dx / len, dy / len)
        } else {
            (1.0, 0.0)
        };
        let (nx, ny) = (-ty, tx);
        let side = half + 1.0;
        let mk = |p: (f32, f32), along: f32, d: f32| Vertex {
            pos: [p.0 + tx * along + nx * d, p.1 + ty * along + ny * d],
            color,
            local: [d, 0.0],
            shape: [half, 0.0, MODE_AA_LINE, 0.0],
            ..Default::default()
        };
        let q = [
            mk(a, -half, side),
            mk(b, half, side),
            mk(b, half, -side),
            mk(a, -half, -side),
        ];
        vertices.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
    }
}
/// See the LINES op: boundary rows resolve like the host's raster rule.
const LINE_ROW_NUDGE: f32 = 1.0 / 64.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Tris,
    Lines,
    Image(u32),
}

/// Physical scissor, top-down: x0, y0, x1, y1 (exclusive).
type Scissor = [u32; 4];

enum Step {
    Geo {
        kind: Kind,
        blend: bool,
        scissor: Scissor,
        range: Range<u32>,
    },
    Text {
        segment: usize,
        scissor: Scissor,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TextKey {
    Run(u32),
    Cached(usize),
}

#[derive(Clone, PartialEq)]
struct TextItem {
    key: TextKey,
    left: f32,
    top: f32,
    bounds: TextBounds,
    color: Color,
}

struct ImageEntry {
    bind_group: wgpu::BindGroup,
}

struct ShapedRun {
    buffer: Buffer,
    baseline: f32,
}

/// Counters for one paint call (tests assert that work really happened).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintStats {
    pub ops: usize,
    pub geometry_batches: usize,
    pub text_segments: usize,
    pub glyph_runs: usize,
    pub vertices: usize,
    /// Text segments prepared (laid out into glyph quads and uploaded) by this paint:
    /// only those that differ from the previous paint's.
    pub text_prepared: usize,
    /// Vertex bytes written to the GPU by this paint: none when its geometry is exactly
    /// the previous paint's.
    pub vertex_bytes_written: usize,
}

/// A reusable painter bound to one device and target format.
pub struct Painter {
    format: wgpu::TextureFormat,
    pipelines: HashMap<(Kind2, bool), wgpu::RenderPipeline>,
    params_buffer: wgpu::Buffer,
    params_group: wgpu::BindGroup,
    image_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    images: BTreeMap<u32, ImageEntry>,
    fonts: FontSet,
    swash: SwashCache,
    atlas: TextAtlas,
    viewport: Viewport,
    renderers: Vec<TextRenderer>,
    runs: Vec<ShapedRun>,
    cached: Vec<ShapedRun>,
    cached_index: HashMap<(u32, u32, String), usize>,
    metrics_hinting: bool,
    /// The vertex buffer reused paint to paint (grown, never shrunk) and how many
    /// times one was made. OURS. MEASURED 2026-12-27, a large test model on the hidden QA
    /// screen: a new 55k-vertex (5 MB) buffer each Gumball-drag paint took the paint
    /// 4 ms; rewriting a kept one is a copy.
    vertex_buffer: Option<wgpu::Buffer>,
    vertex_buffers_made: u64,
    /// The bytes the kept vertex buffer holds (a paint with the same geometry writes
    /// nothing). OURS.
    vertex_bytes: Vec<u8>,
    /// Bumped whenever shaped text may change ([`Painter::clear_runs`],
    /// [`Painter::fonts_mut`]): prepared text is reused only within one generation.
    text_generation: u64,
    /// What the text renderers hold: (generation, target size, every segment's items).
    /// A paint with exactly this text keeps them (and the atlas) as they are. OURS:
    /// an orbit repaints the same chrome text every frame.
    prepared_text: Option<PreparedText>,
    /// Paints in a row that kept some text segments (and so did not trim the atlas).
    partial_text_paints: u32,
    /// [`Painter::measure`]'s widths, and how many times text was shaped.
    widths: HashMap<(u32, u32, String), f32>,
    shapes: u64,
}

/// [`Painter::measure`] keeps at most this many widths (then starts again). OURS.
const MEASURED_WIDTHS_LIMIT: usize = 4096;

/// (text generation, target size, every segment's items) a paint's text renderers hold.
type PreparedText = (u64, (u32, u32), Vec<Vec<TextItem>>);

/// At most this many paints in a row keep text segments before one lays every segment
/// out again and trims the atlas (bounds the glyphs held between trims). OURS.
const PARTIAL_TEXT_LIMIT: u32 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind2 {
    Tris,
    Lines,
    Image,
}

impl Kind {
    fn pipeline(self) -> Kind2 {
        match self {
            Kind::Tris => Kind2::Tris,
            Kind::Lines => Kind2::Lines,
            Kind::Image(_) => Kind2::Image,
        }
    }
}

/// The bytes of `new` to write over `held` so it becomes `new`: from the first to the
/// last that differ (or past the end of `held`), widened to whole 4-byte words (wgpu's
/// copy alignment); None when `held` starts with `new` exactly. Both are vertex arrays,
/// so their lengths are multiples of 4.
fn changed_range(held: &[u8], new: &[u8]) -> Option<Range<usize>> {
    const CHUNK: usize = 256;
    let common = held.len().min(new.len());
    let (a, b) = (&held[..common], &new[..common]);
    // Whole chunks compare as slices (memcmp), then the first differing chunk byte by
    // byte: a byte-wise scan of a large list cost more than the write it saved.
    let mut first = common;
    for (k, (x, y)) in a.chunks(CHUNK).zip(b.chunks(CHUNK)).enumerate() {
        if x != y {
            first = k * CHUNK + x.iter().zip(y).position(|(p, q)| p != q).unwrap_or(0);
            break;
        }
    }
    if first == new.len() {
        return None;
    }
    let last = if new.len() > common {
        new.len()
    } else {
        let mut end = common;
        while end > first {
            let lo = end.saturating_sub(CHUNK).max(first);
            if a[lo..end] != b[lo..end] {
                let back = a[lo..end]
                    .iter()
                    .zip(&b[lo..end])
                    .rev()
                    .position(|(p, q)| p != q)
                    .unwrap_or(0);
                end -= back;
                break;
            }
            end = lo;
        }
        end
    };
    let start = first / 4 * 4;
    let end = last.div_ceil(4) * 4;
    Some(start..end.min(new.len()))
}

fn rgba8(c: [f32; 4]) -> Color {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba(q(c[0]), q(c[1]), q(c[2]), q(c[3]))
}

fn intersect(a: Scissor, b: Scissor) -> Scissor {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = a[2].min(b[2]).max(x0);
    let y1 = a[3].min(b[3]).max(y0);
    [x0, y0, x1, y1]
}

impl Painter {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        fonts: FontSet,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui-paint"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui-paint params"),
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
        let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui-paint image"),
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
        let params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui-paint params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui-paint params"),
            layout: &params_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: params_buffer.as_entire_binding(),
            }],
        });
        let solid_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui-paint solid"),
            bind_group_layouts: &[Some(&params_layout)],
            immediate_size: 0,
        });
        let textured_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui-paint image"),
            bind_group_layouts: &[Some(&params_layout), Some(&image_layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x2, 1 => Float32x4, 2 => Float32x2, 3 => Float32x2,
            4 => Float32x2, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4
        ];
        let mut pipelines = HashMap::new();
        for kind in [Kind2::Tris, Kind2::Lines, Kind2::Image] {
            for blend in [false, true] {
                let (layout, fragment) = if kind == Kind2::Image {
                    (&textured_layout, "fs_image")
                } else {
                    (&solid_layout, "fs_solid")
                };
                let topology = if kind == Kind2::Lines {
                    wgpu::PrimitiveTopology::LineList
                } else {
                    wgpu::PrimitiveTopology::TriangleList
                };
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("ui-paint"),
                    layout: Some(layout),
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
                            blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology,
                        ..Default::default()
                    },
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                });
                pipelines.insert((kind, blend), pipeline);
            }
        }
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ui-paint image"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let cache = Cache::new(device);
        let atlas =
            TextAtlas::with_color_mode(device, queue, &cache, format, glyphon::ColorMode::Web);
        let viewport = Viewport::new(device, &cache);
        Self {
            format,
            pipelines,
            params_buffer,
            params_group,
            image_layout,
            sampler,
            images: BTreeMap::new(),
            fonts,
            swash: SwashCache::new(),
            atlas,
            viewport,
            renderers: Vec::new(),
            runs: Vec::new(),
            cached: Vec::new(),
            cached_index: HashMap::new(),
            metrics_hinting: true,
            vertex_buffer: None,
            vertex_buffers_made: 0,
            vertex_bytes: Vec::new(),
            text_generation: 0,
            prepared_text: None,
            partial_text_paints: 0,
            widths: HashMap::new(),
            shapes: 0,
        }
    }

    /// Snap glyph advances to whole pixels during layout (cosmic-text metrics hinting).
    /// Clears every shaped run, since their layout changes.
    pub fn set_metrics_hinting(&mut self, enabled: bool) {
        if enabled != self.metrics_hinting {
            self.metrics_hinting = enabled;
            self.clear_runs();
        }
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    pub fn fonts_mut(&mut self) -> &mut FontSet {
        self.text_generation += 1;
        self.widths.clear();
        self.prepared_text = None;
        &mut self.fonts
    }

    /// Register (or replace) image `id`: straight-alpha RGBA8 rows, TOP row first.
    /// Draw-list uv follows the host convention (v = 0 is the BOTTOM row); the painter
    /// flips it. Icon atlases are registered the same way.
    pub fn register_image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u32,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), PaintError> {
        if width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
            return Err(PaintError::BadList("image size does not match its pixels"));
        }
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("ui-paint image"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            rgba,
        );
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui-paint image"),
            layout: &self.image_layout,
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
        self.images.insert(id, ImageEntry { bind_group });
        Ok(())
    }

    fn shape(&mut self, font: u32, size: f32, text: &str) -> Result<ShapedRun, PaintError> {
        self.shapes += 1;
        let family = self
            .fonts
            .family(font)
            .ok_or(PaintError::UnknownFont(font))?
            .to_owned();
        let system = &mut self.fonts.system;
        let mut buffer = Buffer::new(system, Metrics::new(size, (size * 1.25).ceil()));
        buffer.set_size(None, None);
        buffer.set_hinting(if self.metrics_hinting {
            glyphon::cosmic_text::Hinting::Enabled
        } else {
            glyphon::cosmic_text::Hinting::Disabled
        });
        buffer.set_text(
            text,
            &Attrs::new().family(Family::Name(&family)),
            Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(system, false);
        let baseline = buffer
            .layout_runs()
            .next()
            .map(|run| run.line_y)
            .unwrap_or(size);
        Ok(ShapedRun { buffer, baseline })
    }

    /// v5: shape `text` once (physical `size` in pixels) and return its run id for
    /// `PaintOp::TextRun`. Runs stay valid until `clear_runs` (e.g. on a DPI change).
    pub fn shape_run(&mut self, font: u32, size: f32, text: &str) -> Result<u32, PaintError> {
        let run = self.shape(font, size, text)?;
        self.runs.push(run);
        Ok((self.runs.len() - 1) as u32)
    }

    /// Width of a shaped run in physical pixels (for layout code and tests).
    pub fn run_width(&self, run: u32) -> Option<f32> {
        self.runs
            .get(run as usize)
            .map(|r| r.buffer.layout_runs().map(|l| l.line_w).fold(0.0, f32::max))
    }

    /// Width in physical pixels of `text` shaped as the TEXT op shapes it, without
    /// keeping a run (host layout: caret and input offsets).
    /// Widths are kept per (font, size, text) until the shaping may change
    /// ([`Painter::clear_runs`], [`Painter::fonts_mut`]). OURS: a frame of the host's
    /// chrome measured about 90 strings, each shaped again every frame.
    pub fn measure(&mut self, font: u32, size: f32, text: &str) -> Result<f32, PaintError> {
        let key = (font, size.to_bits(), text.to_owned());
        if let Some(w) = self.widths.get(&key) {
            return Ok(*w);
        }
        let run = self.shape(font, size, text)?;
        let w = run
            .buffer
            .layout_runs()
            .map(|l| l.line_w)
            .fold(0.0, f32::max);
        if self.widths.len() >= MEASURED_WIDTHS_LIMIT {
            self.widths.clear();
        }
        self.widths.insert(key, w);
        Ok(w)
    }

    /// How many times text has been shaped since the painter was made (tests and
    /// per-frame work counts).
    pub fn shapes(&self) -> u64 {
        self.shapes
    }

    /// Drop all shaped runs and cached text (call when the DPI scale changes).
    pub fn clear_runs(&mut self) {
        self.text_generation += 1;
        self.widths.clear();
        self.prepared_text = None;
        self.runs.clear();
        self.cached.clear();
        self.cached_index.clear();
    }

    fn cached_text(&mut self, font: u32, size: f32, text: &str) -> Result<usize, PaintError> {
        let key = (font, size.to_bits(), text.to_owned());
        if let Some(i) = self.cached_index.get(&key) {
            return Ok(*i);
        }
        let run = self.shape(font, size, text)?;
        self.cached.push(run);
        let i = self.cached.len() - 1;
        self.cached_index.insert(key, i);
        Ok(i)
    }

    /// Paint `list` into `view` (a texture of exactly `list.width` x `list.height`
    /// physical pixels in this painter's format). `clear` clears the target first;
    /// `None` paints over its current contents.
    pub fn paint(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        list: &PaintList,
        clear: Option<[f64; 4]>,
    ) -> Result<PaintStats, PaintError> {
        let (w, h, s) = (list.width, list.height, list.scale);
        if w == 0 || h == 0 || !(s.is_finite() && s > 0.0) {
            return Err(PaintError::BadList("empty target or bad scale"));
        }
        let hf = h as f32;
        let px = |x: f32| x * s;
        let py = |y: f32| hf - y * s;
        let full: Scissor = [0, 0, w, h];
        let mut clips: Vec<Scissor> = vec![full];
        let mut blend = true;
        let mut line_width = 1.0f32;
        let mut smooth = false;
        let mut text_clip: HashMap<u32, [f32; 4]> = HashMap::new();
        let mut vertices: Vec<Vertex> = Vec::new();
        let mut steps: Vec<Step> = Vec::new();
        let mut segments: Vec<Vec<TextItem>> = Vec::new();
        let mut stats = PaintStats {
            ops: list.ops.len(),
            ..Default::default()
        };

        fn add_geo(
            steps: &mut Vec<Step>,
            kind: Kind,
            blend: bool,
            scissor: Scissor,
            start: u32,
            end: u32,
        ) {
            if let Some(Step::Geo {
                kind: k,
                blend: b,
                scissor: sc,
                range,
            }) = steps.last_mut()
            {
                if *k == kind && *b == blend && *sc == scissor && range.end == start {
                    range.end = end;
                    return;
                }
            }
            steps.push(Step::Geo {
                kind,
                blend,
                scissor,
                range: start..end,
            });
        }

        let solid = |x: f32, y: f32, color: [f32; 4]| Vertex {
            pos: [x, y],
            color,
            ..Default::default()
        };
        // Wide lines become quads (the host's wide lines are not a 1 px raster rule).
        let push_lines = |vertices: &mut Vec<Vertex>,
                          pts: &[(f32, f32, f32)],
                          color: [f32; 4],
                          width: f32,
                          dash: Option<(f32, f32)>|
         -> Kind {
            let mode = if dash.is_some() { MODE_DASHED } else { 0.0 };
            let (d, g) = dash.unwrap_or((0.0, 0.0));
            let mk = |x: f32, y: f32, phase: f32| Vertex {
                pos: [x, y],
                color,
                shape: [0.0, 0.0, mode, 0.0],
                dash: [phase, d, g, 0.0],
                ..Default::default()
            };
            if width <= 1.0 {
                for p in pts {
                    vertices.push(mk(p.0, p.1, p.2));
                }
                Kind::Lines
            } else {
                for seg in pts.chunks(2) {
                    let (a, b) = (seg[0], seg[1]);
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    let len = (dx * dx + dy * dy).sqrt().max(1e-6);
                    let (nx, ny) = (-dy / len * width * 0.5, dx / len * width * 0.5);
                    let q = [
                        mk(a.0 + nx, a.1 + ny, a.2),
                        mk(b.0 + nx, b.1 + ny, b.2),
                        mk(b.0 - nx, b.1 - ny, b.2),
                        mk(a.0 - nx, a.1 - ny, a.2),
                    ];
                    vertices.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
                }
                Kind::Tris
            }
        };

        for op in &list.ops {
            let scissor = *clips.last().expect("root clip");
            let start = vertices.len() as u32;
            match op {
                PaintOp::ClipPush(r) => {
                    let x0 = px(r[0]).round().max(0.0) as u32;
                    let x1 = px(r[0] + r[2]).round().max(0.0) as u32;
                    let y0 = py(r[1] + r[3]).round().max(0.0) as u32;
                    let y1 = py(r[1]).round().max(0.0) as u32;
                    clips.push(intersect(scissor, [x0, y0, x1, y1]));
                    continue;
                }
                PaintOp::ClipPop => {
                    if clips.len() == 1 {
                        return Err(PaintError::BadList("clip pop of an empty stack"));
                    }
                    clips.pop();
                    continue;
                }
                PaintOp::Blend(on) => {
                    blend = *on;
                    continue;
                }
                PaintOp::LineSmooth(on) => {
                    smooth = *on;
                    continue;
                }
                PaintOp::LineWidth(width) => {
                    line_width = *width;
                    continue;
                }
                PaintOp::TextClip { font, rect } => {
                    match rect {
                        Some(r) => text_clip.insert(*font, *r),
                        None => text_clip.remove(font),
                    };
                    continue;
                }
                PaintOp::Rect { rect, color } => {
                    let (x0, x1) = (px(rect[0]), px(rect[2]));
                    let (y0, y1) = (py(rect[1]), py(rect[3]));
                    let q = [
                        solid(x0, y0, *color),
                        solid(x1, y0, *color),
                        solid(x1, y1, *color),
                        solid(x0, y1, *color),
                    ];
                    vertices.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
                    add_geo(
                        &mut steps,
                        Kind::Tris,
                        blend,
                        scissor,
                        start,
                        vertices.len() as u32,
                    );
                }
                PaintOp::RoundedRect {
                    rect,
                    radius,
                    fill,
                    border_width,
                    border,
                } => {
                    let (x0, x1) = (px(rect[0].min(rect[2])), px(rect[0].max(rect[2])));
                    let (y0, y1) = (py(rect[1].max(rect[3])), py(rect[1].min(rect[3])));
                    let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
                    let half = [(x1 - x0) * 0.5, (y1 - y0) * 0.5];
                    let mk = |x: f32, y: f32| Vertex {
                        pos: [x, y],
                        color: *fill,
                        local: [x - cx, y - cy],
                        half,
                        shape: [px(*radius), px(*border_width), MODE_ROUNDED, 0.0],
                        border: *border,
                        ..Default::default()
                    };
                    let q = [mk(x0, y0), mk(x1, y0), mk(x1, y1), mk(x0, y1)];
                    vertices.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
                    // A rounded rect is always anti-aliased, so it always blends.
                    add_geo(
                        &mut steps,
                        Kind::Tris,
                        true,
                        scissor,
                        start,
                        vertices.len() as u32,
                    );
                }
                PaintOp::Tris { xy, color } => {
                    if xy.len() % 6 != 0 || xy.is_empty() {
                        return Err(PaintError::BadList("TRIS vertex count"));
                    }
                    for p in xy.chunks(2) {
                        vertices.push(solid(px(p[0]), py(p[1]), *color));
                    }
                    if smooth {
                        // A soft 1 px fringe along every edge (filled shapes such as the
                        // Gumball heads get the lines' anti-aliasing too).
                        let mut edges = Vec::with_capacity(xy.len() * 2);
                        for t in xy.chunks(6) {
                            let v = [(t[0], t[1]), (t[2], t[3]), (t[4], t[5])];
                            for (i, j) in [(0, 1), (1, 2), (2, 0)] {
                                edges.push((px(v[i].0), py(v[i].1)));
                                edges.push((px(v[j].0), py(v[j].1)));
                            }
                        }
                        push_aa_segments(&mut vertices, &edges, *color, 0.0);
                    }
                    add_geo(
                        &mut steps,
                        Kind::Tris,
                        blend || smooth,
                        scissor,
                        start,
                        vertices.len() as u32,
                    );
                }
                PaintOp::Lines { xy, color } => {
                    if xy.len() % 4 != 0 || xy.is_empty() {
                        return Err(PaintError::BadList("LINES vertex count"));
                    }
                    // MEASURED against the host: a 1 px line on a pixel boundary lights the
                    // row BELOW it (bottom-up); nudging down by 1/64 px picks the same row
                    // in the flipped target without moving lines through pixel centres.
                    let kind = if smooth {
                        let xy: Vec<(f32, f32)> =
                            xy.chunks(2).map(|p| (px(p[0]), py(p[1]))).collect();
                        push_aa_segments(&mut vertices, &xy, *color, 0.5 * px(line_width));
                        Kind::Tris
                    } else {
                        // Only the aliased lines take the row nudge (a smooth list built
                        // and dropped it: a 200-object Gumball drag's moved wires).
                        let pts: Vec<(f32, f32, f32)> = xy
                            .chunks(2)
                            .map(|p| (px(p[0]), py(p[1]) + LINE_ROW_NUDGE, 0.0))
                            .collect();
                        push_lines(&mut vertices, &pts, *color, px(line_width), None)
                    };
                    add_geo(
                        &mut steps,
                        kind,
                        blend || smooth,
                        scissor,
                        start,
                        vertices.len() as u32,
                    );
                }
                PaintOp::Projected {
                    persmat,
                    vertices: v,
                    lines,
                    color,
                    dash,
                    gap,
                } => {
                    let stride = narwhal_ui_core::draw_list::PROJECTED_STRIDE;
                    let mut pts = Vec::with_capacity(v.len() / stride);
                    for p in v.chunks(stride) {
                        let m = |r: usize| {
                            persmat[r] * p[0]
                                + persmat[4 + r] * p[1]
                                + persmat[8 + r] * p[2]
                                + persmat[12 + r]
                        };
                        let cw = m(3);
                        if cw <= 0.0 {
                            return Err(PaintError::Unsupported(
                                "PROJECTED vertex behind the eye (no clip-space clipping yet)",
                            ));
                        }
                        // Pixel offsets are physical pixels, as the host shader adds them.
                        let wx = (m(0) / cw * 0.5 + 0.5) * w as f32 + p[3];
                        let wy = (m(1) / cw * 0.5 + 0.5) * hf + p[4];
                        pts.push((wx, hf - wy, p[5]));
                    }
                    let dashed = (*gap > 0.0).then_some((*dash, *gap));
                    if *lines {
                        let kind = push_lines(&mut vertices, &pts, *color, px(line_width), dashed);
                        add_geo(
                            &mut steps,
                            kind,
                            blend,
                            scissor,
                            start,
                            vertices.len() as u32,
                        );
                    } else {
                        for p in &pts {
                            let mut vx = solid(p.0, p.1, *color);
                            if let Some((d, g)) = dashed {
                                vx.shape[2] = MODE_DASHED;
                                vx.dash = [p.2, d, g, 0.0];
                            }
                            vertices.push(vx);
                        }
                        add_geo(
                            &mut steps,
                            Kind::Tris,
                            blend,
                            scissor,
                            start,
                            vertices.len() as u32,
                        );
                    }
                }
                PaintOp::Image {
                    image,
                    flags,
                    rect,
                    uv,
                } => {
                    // The icon-tone shader (narwhal3d icon_tone.frag.glsl) is in
                    // fs_image; the scene-linear shader is not implemented.
                    if *flags & narwhal_ui_core::draw_list::IMAGE_SCENE_LINEAR != 0 {
                        return Err(PaintError::Unsupported(
                            "IMAGE scene-linear shader is not implemented",
                        ));
                    }
                    let start_tone = vertices.len();
                    self.push_quad(&mut vertices, *image, *rect, *uv, [1.0; 4], px, py)?;
                    for v in &mut vertices[start_tone..] {
                        v.shape[2] = *flags as f32;
                    }
                    add_geo(
                        &mut steps,
                        Kind::Image(*image),
                        blend,
                        scissor,
                        start,
                        vertices.len() as u32,
                    );
                }
                PaintOp::Icon {
                    atlas,
                    rect,
                    uv,
                    tint,
                } => {
                    self.push_quad(&mut vertices, *atlas, *rect, *uv, *tint, px, py)?;
                    add_geo(
                        &mut steps,
                        Kind::Image(*atlas),
                        true,
                        scissor,
                        start,
                        vertices.len() as u32,
                    );
                }
                PaintOp::Text {
                    font,
                    x,
                    y,
                    size,
                    color,
                    text,
                    ..
                } => {
                    let index = self.cached_text(*font, px(*size), text)?;
                    let baseline = self.cached[index].baseline;
                    let bounds = Self::text_bounds(scissor, text_clip.get(font), px, py);
                    Self::push_text(
                        &mut steps,
                        &mut segments,
                        scissor,
                        TextItem {
                            key: TextKey::Cached(index),
                            left: px(*x),
                            top: py(*y) - baseline,
                            bounds,
                            color: rgba8(*color),
                        },
                    );
                }
                PaintOp::TextRun { run, x, y, color } => {
                    let shaped = self
                        .runs
                        .get(*run as usize)
                        .ok_or(PaintError::UnknownRun(*run))?;
                    let bounds = Self::text_bounds(scissor, None, px, py);
                    let top = py(*y) - shaped.baseline;
                    Self::push_text(
                        &mut steps,
                        &mut segments,
                        scissor,
                        TextItem {
                            key: TextKey::Run(*run),
                            left: px(*x),
                            top,
                            bounds,
                            color: rgba8(*color),
                        },
                    );
                }
            }
        }
        if clips.len() != 1 {
            return Err(PaintError::BadList("clip pushes left open"));
        }

        // Upload.
        queue.write_buffer(
            &self.params_buffer,
            0,
            bytemuck::cast_slice(&[w as f32, hf, 0.0, 0.0]),
        );
        self.viewport.update(
            queue,
            Resolution {
                width: w,
                height: h,
            },
        );
        stats.text_prepared = self.prepare_text(device, queue, (w, h), &segments)?;
        stats.glyph_runs = segments.iter().map(Vec::len).sum();
        stats.text_segments = segments.len();
        stats.vertices = vertices.len();
        let vertex_buffer = (!vertices.is_empty())
            .then(|| self.vertex_buffer_for(device, queue, &vertices, &mut stats));

        let load = match clear {
            Some(c) => wgpu::LoadOp::Clear(wgpu::Color {
                r: c[0],
                g: c[1],
                b: c[2],
                a: c[3],
            }),
            None => wgpu::LoadOp::Load,
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui-paint"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            for step in &steps {
                let scissor = match step {
                    Step::Geo { scissor, .. } | Step::Text { scissor, .. } => *scissor,
                };
                if scissor[2] <= scissor[0] || scissor[3] <= scissor[1] {
                    continue;
                }
                pass.set_scissor_rect(
                    scissor[0],
                    scissor[1],
                    scissor[2] - scissor[0],
                    scissor[3] - scissor[1],
                );
                match step {
                    Step::Geo {
                        kind, blend, range, ..
                    } => {
                        stats.geometry_batches += 1;
                        pass.set_pipeline(&self.pipelines[&(kind.pipeline(), *blend)]);
                        pass.set_bind_group(0, &self.params_group, &[]);
                        if let Kind::Image(id) = kind {
                            pass.set_bind_group(1, &self.images[id].bind_group, &[]);
                        }
                        pass.set_vertex_buffer(
                            0,
                            vertex_buffer.as_ref().expect("vertices").slice(..),
                        );
                        pass.draw(range.clone(), 0..1);
                    }
                    Step::Text { segment, .. } => {
                        self.renderers[*segment]
                            .render(&self.atlas, &self.viewport, &mut pass)
                            .map_err(|e| PaintError::Gpu(format!("text render: {e}")))?;
                    }
                }
            }
        }
        Ok(stats)
    }

    /// Lays the paint's text segments out into their text renderers and returns how
    /// many it laid out. A segment exactly as its renderer holds it (same shaped runs,
    /// places, clips and colours, same text generation and target size) is kept as it
    /// is. OURS: an orbit repaints the same chrome text every frame but for a readout.
    fn prepare_text(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        segments: &[Vec<TextItem>],
    ) -> Result<usize, PaintError> {
        let held = match self.prepared_text.take() {
            Some((g, s, held)) if g == self.text_generation && s == size => held,
            _ => Vec::new(),
        };
        let kept = |i: usize| held.get(i) == segments.get(i);
        // Only this paint's glyphs are in use: without the trim every glyph ever drawn
        // stays pinned and the atlas only grows (to the adapter's texture limit; MEASURED
        // `wgpu error: Out of Memory` after a toolbar hover sweep). Each paint is
        // submitted before the next one prepares, so the previous paint's glyphs may go.
        // A paint that keeps some segments cannot trim (their glyphs must stay), so it
        // keeps them only while some are unchanged, for at most PARTIAL_TEXT_LIMIT paints
        // in a row, and lays everything out after trimming when the atlas is full.
        let partial =
            self.partial_text_paints < PARTIAL_TEXT_LIMIT && (0..segments.len()).any(kept);
        let mut prepared = None;
        if partial {
            self.partial_text_paints += 1;
            let changed: Vec<usize> = (0..segments.len()).filter(|&i| !kept(i)).collect();
            match self.prepare_segments(device, queue, segments, &changed) {
                Ok(()) => prepared = Some(changed.len()),
                Err(PaintError::Gpu(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let prepared = match prepared {
            Some(n) => n,
            None => {
                self.atlas.trim();
                self.partial_text_paints = 0;
                let all: Vec<usize> = (0..segments.len()).collect();
                self.prepare_segments(device, queue, segments, &all)?;
                all.len()
            }
        };
        self.prepared_text = Some((self.text_generation, size, segments.to_vec()));
        Ok(prepared)
    }

    /// Lays segments `which` of `segments` out into their text renderers.
    fn prepare_segments(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        segments: &[Vec<TextItem>],
        which: &[usize],
    ) -> Result<(), PaintError> {
        while self.renderers.len() < segments.len() {
            self.renderers.push(TextRenderer::new(
                &mut self.atlas,
                device,
                wgpu::MultisampleState::default(),
                None,
            ));
        }
        for &i in which {
            let items = &segments[i];
            let (runs, cached) = (&self.runs, &self.cached);
            let areas = items.iter().map(|item| TextArea {
                buffer: match item.key {
                    TextKey::Run(r) => &runs[r as usize].buffer,
                    TextKey::Cached(c) => &cached[c].buffer,
                },
                left: item.left,
                top: item.top,
                scale: 1.0,
                bounds: item.bounds,
                default_color: item.color,
                custom_glyphs: &[],
            });
            self.renderers[i]
                .prepare(
                    device,
                    queue,
                    &mut self.fonts.system,
                    &mut self.atlas,
                    &self.viewport,
                    areas,
                    &mut self.swash,
                )
                .map_err(|e| PaintError::Gpu(format!("text prepare: {e}")))?;
        }
        Ok(())
    }

    /// The kept vertex buffer holding `vertices` (made, larger, only when they outgrow it).
    /// Each paint is submitted before the next one is prepared (see the atlas trim), so
    /// the write never lands under an unsubmitted draw of an earlier paint.
    fn vertex_buffer_for(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[Vertex],
        stats: &mut PaintStats,
    ) -> wgpu::Buffer {
        let bytes: &[u8] = bytemuck::cast_slice(vertices);
        let need = bytes.len() as u64;
        if self.vertex_buffer.as_ref().is_none_or(|b| b.size() < need) {
            self.vertex_bytes.clear();
            self.vertex_buffers_made += 1;
            self.vertex_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui-paint vertices"),
                size: need.next_power_of_two(),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let buffer = self.vertex_buffer.clone().expect("vertex buffer");
        // Only the bytes that differ from what the buffer holds (none for the same
        // geometry as the paint before): an orbit changes the axis gizmo's vertices and
        // leaves the chrome's as they were.
        if let Some(range) = changed_range(&self.vertex_bytes, bytes) {
            queue.write_buffer(&buffer, range.start as u64, &bytes[range.clone()]);
            stats.vertex_bytes_written = range.len();
            // Outside the range the two already agree.
            self.vertex_bytes.resize(bytes.len(), 0);
            self.vertex_bytes[range.clone()].copy_from_slice(&bytes[range]);
        }
        buffer
    }

    /// How many vertex buffers paints have made (one, grown rarely, when it is reused).
    pub fn vertex_buffers_made(&self) -> u64 {
        self.vertex_buffers_made
    }

    fn text_bounds(
        scissor: Scissor,
        clip: Option<&[f32; 4]>,
        px: impl Fn(f32) -> f32,
        py: impl Fn(f32) -> f32,
    ) -> TextBounds {
        let mut b = TextBounds {
            left: scissor[0] as i32,
            top: scissor[1] as i32,
            right: scissor[2] as i32,
            bottom: scissor[3] as i32,
        };
        if let Some(r) = clip {
            // BLF truncates the clip rectangle to integers.
            b.left = b.left.max(px(r[0].trunc()) as i32);
            b.right = b.right.min(px(r[2].trunc()) as i32);
            b.top = b.top.max(py(r[3].trunc()) as i32);
            b.bottom = b.bottom.min(py(r[1].trunc()) as i32);
        }
        b
    }

    fn push_text(
        steps: &mut Vec<Step>,
        segments: &mut Vec<Vec<TextItem>>,
        scissor: Scissor,
        item: TextItem,
    ) {
        if let Some(Step::Text {
            segment,
            scissor: sc,
        }) = steps.last()
        {
            if *sc == scissor {
                segments[*segment].push(item);
                return;
            }
        }
        segments.push(vec![item]);
        steps.push(Step::Text {
            segment: segments.len() - 1,
            scissor,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_quad(
        &self,
        vertices: &mut Vec<Vertex>,
        image: u32,
        rect: [f32; 4],
        uv: [f32; 4],
        tint: [f32; 4],
        px: impl Fn(f32) -> f32,
        py: impl Fn(f32) -> f32,
    ) -> Result<(), PaintError> {
        if !self.images.contains_key(&image) {
            return Err(PaintError::UnknownImage(image));
        }
        let mk = |x: f32, y: f32, u: f32, v: f32| Vertex {
            pos: [px(x), py(y)],
            color: tint,
            uv: [u, 1.0 - v],
            ..Default::default()
        };
        let q = [
            mk(rect[0], rect[1], uv[0], uv[1]),
            mk(rect[2], rect[1], uv[2], uv[1]),
            mk(rect[2], rect[3], uv[2], uv[3]),
            mk(rect[0], rect[3], uv[0], uv[3]),
        ];
        vertices.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
        Ok(())
    }
}

#[cfg(test)]
mod changed_range_tests {
    use super::changed_range;

    #[test]
    fn only_the_differing_words_are_written() {
        let held: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(changed_range(&held, &held), None, "the same bytes");
        assert_eq!(
            changed_range(&held, &held[..1000]),
            None,
            "a prefix it holds"
        );
        let mut new = held.clone();
        new[1001] ^= 1;
        new[1603] ^= 1;
        // Widened to whole 4-byte words: 1000..1604.
        assert_eq!(changed_range(&held, &new), Some(1000..1604));
        new.extend_from_slice(&[7; 8]);
        assert_eq!(changed_range(&held, &new), Some(1000..2008), "grown");
        assert_eq!(changed_range(&[], &new), Some(0..2008), "nothing held");
        let mut last = held.clone();
        last[1999] ^= 1;
        assert_eq!(changed_range(&held, &last), Some(1996..2000));
        let mut first = held.clone();
        first[0] ^= 1;
        assert_eq!(changed_range(&held, &first), Some(0..4));
    }
}
