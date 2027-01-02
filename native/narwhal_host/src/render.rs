// SPDX-License-Identifier: GPL-3.0-or-later
//! wgpu viewport renderer: grid, shaded display meshes and wires. Backends are chosen by
//! wgpu (Vulkan, DX12, the portable native API, GL). Vertices are uploaded relative to the
//! scene centre so binary32 keeps precision far from the origin.

use crate::camera::{mul, Camera, M4};
use crate::linetype::WireStyles;
use crate::tess::{Shaded, Wires, P3};
use bytemuck::{Pod, Zeroable};
use narwhal_ui_core::grid_render::GridSettings;
use wgpu::util::DeviceExt;

#[path = "render_text_mask.rs"]
mod text_mask;
pub use text_mask::MaskedText;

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
pub(crate) const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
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

/// A pane's background in display `mode` (white when Rendered).
pub fn pane_background(mode: Mode) -> [f64; 4] {
    if mode == Mode::Rendered {
        RENDERED_BACKGROUND
    } else if let Some(s) = mode.line_style().filter(|s| s.paper) {
        [s.paint[0] as f64, s.paint[1] as f64, s.paint[2] as f64, 1.0]
    } else {
        background()
    }
}

/// GradientView (#1868): the two-colour viewport background. An application setting
/// (never in the document), for every pane that shows the theme background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gradient {
    pub on: bool,
    /// The chosen colours (sRGB); None follows the theme ([`theme_gradient`]).
    pub top: Option<[u8; 3]>,
    pub bottom: Option<[u8; 3]>,
}

impl Gradient {
    /// The top and bottom colours as displayed, while the gradient is on.
    pub fn colors(&self) -> Option<[[f32; 4]; 2]> {
        let theme = theme_gradient();
        let pick = |own: Option<[u8; 3]>, theme: [f32; 4]| match own {
            Some([r, g, b]) => [r, g, b, 255].map(|v| v as f32 / 255.0),
            None => theme,
        };
        self.on
            .then(|| [pick(self.top, theme[0]), pick(self.bottom, theme[1])])
    }
}

/// OURS: the gradient's colours when none are chosen: the theme background at the top,
/// and at the bottom that colour away from the grid's (lighter in a light theme, darker
/// in a dark one), so the grid stays as visible as on the solid background.
fn theme_gradient() -> [[f32; 4]; 2] {
    let bg = theme_f32("VIEWPORT_BG");
    let (end, part) = if grid_multiply(theme_f32("GRID_MINOR"), bg) {
        (1.0, 0.7)
    } else {
        (0.0, 0.5)
    };
    let mut bottom = bg;
    for c in &mut bottom[..3] {
        *c += (end - *c) * part;
    }
    [bg, bottom]
}

fn theme_f32(name: &str) -> [f32; 4] {
    crate::ui::token(name).map(|v| v as f32)
}
/// MEASURED narwhal3d/ui.py `SELECT_COLOR` (1.0, 0.85, 0.0): selected objects, curves
/// and sub-objects.
/// The window's present mode. MEASURED 2026-12-21 (real pointer, mouse_qa, Xwayland):
/// with `AutoVsync` (FIFO) a frame drawn for a click reached the screen only 0.7-2 s
/// later -- an Osnap row click showed after ~1.5 s while today's app showed it in
/// ~0.2 s -- and with `AutoNoVsync` (Mailbox, else Immediate) in the first capture
/// after the click. The window redraws only on demand (an event or a running
/// animation), so not waiting for vertical sync does not spin the GPU.
pub const PRESENT_MODE: wgpu::PresentMode = wgpu::PresentMode::AutoNoVsync;

pub const SELECTED: [f32; 4] = [1.0, 0.85, 0.0, 1.0];
/// OURS: a drag preview's shaded colour (the selection yellow).
pub const PREVIEW: [f32; 4] = SELECTED;
/// MEASURED (parity transform/mirror_mouse/02, Front): today's selected edge hidden
/// behind another object is the selection yellow at ~1/3 alpha blended in linear light
/// ((169,148,81) over (90,91,98): 0.338 / 0.332 / 0.344 per channel).
pub const SELECTED_HIDDEN_ALPHA: f32 = 0.34;

/// The viewport display modes the Blender app implements (MEASURED
/// native/pure_core/src/display_modes.rs `POLICIES`, applied by narwhal3d/ui.py
/// `set_display_mode`). X-Ray and the other reference modes are recognised and refused
/// by name there, so they are here too ([`parse_mode`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Shaded,
    Wireframe,
    /// White background, no grid, objects lit in their own colour without edges; curves
    /// still draw.
    Rendered,
    /// Shaded faces at `GHOSTED_XRAY_ALPHA` over each other and the grid, edges shown.
    Ghosted,
    /// NEW (OURS): shaded faces at [`XRAY_ALPHA`] that still hide the grid, with every
    /// edge and curve drawn through every face (wires not depth-tested).
    XRay,
    /// NEW (OURS): hidden-line drawing: white faces hide what is behind them; edges,
    /// curves, creases and the view's silhouettes in 2 px black ink; grid shown.
    Technical,
    /// NEW (OURS): Technical on paper-white, without grid, in 1 px ink.
    Pen,
    /// NEW (OURS): a pencil drawing: grainy cream paper, graphite lines in a doubled
    /// stroke, hidden lines removed.
    Artistic,
    /// OURS (#65): Shaded without colours: every face one light grey under the same
    /// light, every edge and curve in the theme's wire colour (black in the light theme).
    /// The selection keeps its colour, and an analysis its false colours.
    Monochrome,
}

/// How a line-drawing mode ([`Mode::Technical`], [`Mode::Pen`]) paints (OURS).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineStyle {
    /// Faces (and, when `paper`, the pane) in this sRGB colour.
    pub paint: [f32; 3],
    /// Every line in this sRGB colour.
    pub ink: [f32; 3],
    /// Pixel offsets each line is drawn at (its width).
    pub offsets: &'static [(f32, f32)],
    /// The pane is painted `paint` (no grid) instead of the theme background.
    pub paper: bool,
    /// Paper grain: +- this much sRGB noise per pixel on paint.
    pub grain: f32,
}

/// OURS: Artistic's cream paper and graphite (sRGB).
pub const ARTISTIC_PAPER: [f32; 3] = [0.95, 0.93, 0.87];
pub const ARTISTIC_GRAPHITE: [f32; 3] = [0.30, 0.30, 0.33];
/// OURS: a 2 px pen (four 1 px passes).
pub const WIDE: &[(f32, f32)] = &[(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
/// OURS: crease edges are drawn where adjacent display-mesh faces turn more than this.
pub const CREASE_COS: f32 = 0.766; // cos 40 degrees

impl Mode {
    /// MEASURED: pinned openNURBS ON_StandardDisplayModeId constants.
    pub fn document_id(self) -> narwhal_host_document::Id {
        let uuid = match self {
            Self::Wireframe => "1311adcb-d89e-4051-a3f0-f64441fb8ec6",
            Self::Shaded => "8bc8debe-c83b-4c47-b13c-9db074510cac",
            Self::Rendered => "cae60bae-2d51-4299-abf7-a339fca86f3b",
            Self::Ghosted => "ff608b97-81d3-4186-831c-41f7dc140881",
            Self::XRay => "b5c19d5d-0aec-4ff7-a10e-e052e660263a",
            Self::Technical => "63612c72-778f-4afd-b81b-17426fdfe8a6",
            Self::Pen => "f4616fa5-a831-4620-a97e-9b807d5ec376",
            Self::Artistic => "b46ab226-05a0-4568-b454-4b1ab721c675",
            Self::Monochrome => "e1b5c8a2-ed43-4872-9a01-814e612d5363",
        };
        narwhal_host_document::Id::parse_uuid(uuid).expect("standard display UUID")
    }
}

impl Mode {
    /// The implemented modes in the Blender app's catalog order (`views.DISPLAY_MODES`
    /// filtered on `implemented`, as its Display panel lists them).
    pub const IMPLEMENTED: [Mode; 9] = [
        Mode::Wireframe,
        Mode::Shaded,
        Mode::Rendered,
        Mode::Ghosted,
        Mode::XRay,
        Mode::Technical,
        Mode::Pen,
        Mode::Artistic,
        Mode::Monochrome,
    ];

    /// The mode's catalog name (pure_core display_modes `_MODE_NAMES`).
    pub fn name(self) -> &'static str {
        match self {
            Mode::Wireframe => "Wireframe",
            Mode::Shaded => "Shaded",
            Mode::Rendered => "Rendered",
            Mode::Ghosted => "Ghosted",
            Mode::XRay => "X-Ray",
            Mode::Technical => "Technical",
            Mode::Pen => "Pen",
            Mode::Artistic => "Artistic",
            Mode::Monochrome => "Monochrome",
        }
    }

    /// Faces hide what is behind them (picking and snapping occlude).
    pub fn opaque(self) -> bool {
        matches!(
            self,
            Mode::Shaded
                | Mode::Rendered
                | Mode::Technical
                | Mode::Pen
                | Mode::Artistic
                | Mode::Monochrome
        )
    }

    /// A line-drawing mode's style (OURS), `None` for the others.
    pub fn line_style(self) -> Option<LineStyle> {
        match self {
            Mode::Technical => Some(LineStyle {
                paint: [1.0; 3],
                ink: [0.0; 3],
                offsets: WIDE,
                paper: false,
                grain: 0.0,
            }),
            Mode::Pen => Some(LineStyle {
                paint: [1.0; 3],
                ink: [0.0; 3],
                offsets: &[(0.0, 0.0)],
                paper: true,
                grain: 0.0,
            }),
            Mode::Artistic => Some(LineStyle {
                paint: ARTISTIC_PAPER,
                ink: ARTISTIC_GRAPHITE,
                offsets: &[(0.0, 0.0), (1.0, 1.0)],
                paper: true,
                grain: 0.035,
            }),
            _ => None,
        }
    }
}

/// Every display-mode name the Blender app recognises, in catalog order (the viewport
/// menu lists them all; unbuilt ones refuse when chosen).
pub const MODE_NAMES: [&str; 11] = [
    "Wireframe",
    "Shaded",
    "Rendered",
    "Ghosted",
    "X-Ray",
    "Technical",
    "Artistic",
    "Pen",
    "Arctic",
    "Raytraced",
    "Monochrome",
];

/// Typed display-mode text to a mode, with the Blender app's messages (MEASURED
/// narwhal3d/native_display_modes.py `lookup` and ui.py `set_display_mode`): pure_core
/// resolves case-insensitive, prefixed and partial names.
pub fn parse_mode(text: &str) -> Result<Mode, String> {
    use narwhal_pure_core::display_modes as dm;
    match dm::lookup_mode(text) {
        dm::LookupResult::Found(p) => match p.mode_id {
            dm::DISPLAY_MODE_WIREFRAME => Ok(Mode::Wireframe),
            dm::DISPLAY_MODE_SHADED => Ok(Mode::Shaded),
            dm::DISPLAY_MODE_RENDERED => Ok(Mode::Rendered),
            dm::DISPLAY_MODE_GHOSTED => Ok(Mode::Ghosted),
            // NEW natively (the Blender app refuses it).
            dm::DISPLAY_MODE_XRAY => Ok(Mode::XRay),
            dm::DISPLAY_MODE_TECHNICAL => Ok(Mode::Technical),
            dm::DISPLAY_MODE_PEN => Ok(Mode::Pen),
            dm::DISPLAY_MODE_ARTISTIC => Ok(Mode::Artistic),
            dm::DISPLAY_MODE_MONOCHROME => Ok(Mode::Monochrome),
            id => Err(format!(
                "the {} display mode is not implemented yet",
                MODE_NAMES.get(id as usize).unwrap_or(&"?")
            )),
        },
        dm::LookupResult::Empty => Err("no display mode given".into()),
        dm::LookupResult::Ambiguous(mask) => Err(format!(
            "'{text}' is ambiguous: {}",
            MODE_NAMES
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, n)| *n)
                .collect::<Vec<_>>()
                .join(", ")
        )),
        _ => Err(format!("unknown display mode '{text}'")),
    }
}

/// MEASURED ui.py `set_display_mode` (Rendered): `background_color = (1, 1, 1)` and
/// `single_color = (1, 1, 1)`.
pub const RENDERED_BACKGROUND: [f64; 4] = [1.0, 1.0, 1.0, 1.0];
/// MEASURED pure_core display_modes `GHOSTED_XRAY_ALPHA` (Blender `xray_alpha`).
pub const GHOSTED_ALPHA: f32 = narwhal_pure_core::display_modes::GHOSTED_XRAY_ALPHA as f32;
/// How a moving object's faces draw in a pane of each display mode: as that mode
/// draws the still objects' faces. OURS (owner bug report): a Gumball move in a
/// Wireframe pane drew the object shaded until the release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragFaces {
    /// No faces: the moved wires show the object (Wireframe, the line modes).
    None,
    Lit,
    /// Rendered's own-colour faces.
    White,
    Ghosted,
    XRay,
    Monochrome,
}

pub fn drag_faces(mode: Mode) -> DragFaces {
    match mode {
        Mode::Shaded => DragFaces::Lit,
        Mode::Rendered => DragFaces::White,
        Mode::Ghosted => DragFaces::Ghosted,
        Mode::XRay => DragFaces::XRay,
        Mode::Monochrome => DragFaces::Monochrome,
        Mode::Wireframe | Mode::Technical | Mode::Pen | Mode::Artistic => DragFaces::None,
    }
}

/// OURS (#65): Monochrome's faces (sRGB): the grey Shaded gives an object without a colour
/// of its own.
pub const MONOCHROME_GREY: f32 = crate::SHADED_FACE_GREY;

/// OURS: X-Ray's face opacity (mostly shaded; what is behind still shows).
pub const XRAY_ALPHA: f32 = 0.7;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
    color: [f32; 4],
    /// The face's Rendered colour (sRGB bytes): the object's render material colour,
    /// else its display colour ([`crate::document::Document::render_colors`]). Its alpha
    /// is [`OWN_COLOR`], or [`FALSE_COLOR`] where an analysis colours the face.
    render: [u8; 4],
    /// Clipping slots that do not clip this vertex's object (bit k: slot k; Objects
    /// Clipped lists, [`crate::special::exempt_masks`]).
    exempt: u32,
}

/// The alpha of [`Vertex::render`]: a colour of the object's own (Monochrome greys it),
/// or an analysis' false colour (shown in every face mode).
const OWN_COLOR: u8 = 255;
const FALSE_COLOR: u8 = 0;

/// `c` as the bytes of [`Vertex::render`].
fn rgba8(c: [f32; 4]) -> [u8; 4] {
    let [r, g, b, _] = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    [r, g, b, OWN_COLOR]
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_proj: [f32; 16],
    light: [f32; 4],
    /// Line modes: face/paper colour (sRGB) and, in `.w`, the grain amplitude.
    paint: [f32; 4],
    /// Line modes: the ink colour (sRGB).
    ink: [f32; 4],
    /// Anti-aliased wires: the view's size in pixels and, in `.z`, half the line width.
    viewport: [f32; 4],
    /// World -> view rotation rows (view x right, y up, z toward the eye).
    vx: [f32; 4],
    vy: [f32; 4],
    vz: [f32; 4],
    /// The eye in shifted mesh coordinates; `.w` 1 for perspective, 0 for parallel.
    eye: [f32; 4],
    /// `vs_model` only (a Gumball drag's moved preview): shifted mesh -> shifted world
    /// (column-major), and its normal matrix (the linear part's cofactors).
    model: [f32; 16],
    normal_model: [f32; 16],
    /// The document's clipping slots (shifted coordinates; `n . p + d > 0` is clipped),
    /// `counts.x` of them, `counts.z` the mask of those clipping this view; `counts.y`
    /// document lights (Rendered).
    clip: [[f32; 4]; MAX_CLIPS],
    counts: [f32; 4],
    /// Per light: position (shifted) with `.w` 0 directional, 1 point, 2 spot; unit
    /// direction with `.w` the spot cone's cosine; linear colour times intensity.
    lpos: [[f32; 4]; MAX_LIGHTS],
    ldir: [[f32; 4]; MAX_LIGHTS],
    lcol: [[f32; 4]; MAX_LIGHTS],
    /// Dash patterns ([`crate::linetype::WireStyles::table`]), screen px.
    dash: [[f32; 4]; 64],
    /// GradientView: the top colour (sRGB) and the pane's top edge in pixels, the bottom
    /// colour and the pane's height.
    grad_top: [f32; 4],
    grad_bottom: [f32; 4],
    /// Monochrome: the colour of every wire that is not selected (sRGB, the theme's WIRE).
    wire: [f32; 4],
}

/// Clipping planes one view clips by (more are refused by name when drawn: the first
/// [`MAX_CLIPS`] clip, see [`Renderer::set_view_extras`]).
pub const MAX_CLIPS: usize = 8;
/// Document lights Rendered lights by (the first [`MAX_LIGHTS`] that are on).
pub const MAX_LIGHTS: usize = 8;

/// MEASURED: today's Shaded is Blender's Workbench in SOLID / STUDIO light with
/// `studio.sl` (ui.py set_display_mode; the file is Blender's datafiles/studiolights/
/// studio/studio.sl), lights in VIEW space, specular on. Ported in `fs_lit` from
/// Workbench's `get_world_lighting`. Fitted against today's pixels: a default-grey
/// sphere in Top is matched at rms 1.8 / max 3 grey levels with roughness 0.6 and
/// base colour 0.8 (Blender's default material grey); box faces in Perspective
/// 129/168/90 vs today's 131/171/92, face-on in any parallel view 149 vs 148.
pub const STUDIO_ROUGHNESS: f32 = 0.6;

/// One corner of an anti-aliased wire segment's quad (six per segment): this end, the
/// other end, and the corner code (sign: side of the centre line; |code| 1 = START end,
/// 2 = END end). MEASURED port of today's ui.py `_aa_line_arrays` / aa_line.*.glsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LineVertex {
    pos: [f32; 3],
    other: [f32; 3],
    side: f32,
    color: [f32; 4],
    /// Linetype / print width ([`crate::linetype`]): this end's arc length from the wire's
    /// start (world units), its dash pattern (0 continuous, else 1 + the table index)
    /// and half its width in px (0: the view's width).
    style: [f32; 3],
    /// As [`Vertex::exempt`].
    exempt: u32,
}

/// MEASURED ui.py: `CURVE_WIRE_WIDTH` = `CURVE_SELECTED_WIDTH` = 1.0 px, drawn with the
/// app's own anti-aliased line shader (`SMOOTH_LINES`).
pub const WIRE_WIDTH_PX: f32 = 1.0;
/// MEASURED (parity pair select_kinds/01-made, a pixel-aligned box edge in Top): today
/// draws a solid's edges in shaded views at #282D32 over the #A9B4C0 viewport, while a
/// curve over the same background is black (#121315 core). In linear light that is the
/// owner colour at alpha 0.94 (0.053 / 0.057 / 0.061 of the background left per channel).
pub const SOLID_EDGE_ALPHA: f32 = 0.94;
/// Wireframe silhouettes (MEASURED today's wireframe outline: near-black).
const WIREFRAME_SILHOUETTE: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// MEASURED ui.py `_AA_LINE_CORNERS`: triangles (S+, S-, E-) and (S+, E-, E+).
const AA_LINE_CORNERS: [f32; 6] = [1.0, -1.0, -2.0, 1.0, -2.0, 2.0];

const SHADER: &str = r#"
struct U { view_proj: mat4x4<f32>, light: vec4<f32>, paint: vec4<f32>, ink: vec4<f32>, vp: vec4<f32>, vx: vec4<f32>, vy: vec4<f32>, vz: vec4<f32>, eye: vec4<f32>, model: mat4x4<f32>, normal_model: mat4x4<f32>, clip: array<vec4<f32>, 8>, counts: vec4<f32>, lpos: array<vec4<f32>, 8>, ldir: array<vec4<f32>, 8>, lcol: array<vec4<f32>, 8>, dash: array<vec4<f32>, 64>, grad_top: vec4<f32>, grad_bottom: vec4<f32>, wire: vec4<f32> };
// Clipping planes (special.rs): the signed distances of `p` to the first eight planes
// (-1 for unused ones); a fragment with any above 0 is discarded.
struct CD { a: vec4<f32>, b: vec4<f32> };
fn clip_dist(p: vec3<f32>, ex: u32) -> CD {
  var d = array<f32, 8>(-1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0);
  let on = u32(u.counts.z) & ~ex;
  for (var k = 0u; k < 8u; k++) {
    if (f32(k) < u.counts.x && ((on >> k) & 1u) == 1u) { d[k] = dot(u.clip[k].xyz, p) + u.clip[k].w; }
  }
  // A section fill (special.rs exempt_masks, bits 8+): only in the views its plane clips.
  let only = (ex >> 8u) & 0xffu;
  if (only != 0u && (only & u32(u.counts.z)) != only) { d[0] = 1.0; }
  return CD(vec4<f32>(d[0], d[1], d[2], d[3]), vec4<f32>(d[4], d[5], d[6], d[7]));
}
fn clipped(a: vec4<f32>, b: vec4<f32>) -> bool { return any(a > vec4<f32>(0.0)) || any(b > vec4<f32>(0.0)); }
@group(0) @binding(0) var<uniform> u: U;
// Anti-aliased wires (today's ui.py aa_line.vert/frag.glsl): each segment is a screen-space
// quad, half the width plus a 1 px fringe either side; alpha fades with the distance to
// the centre line.
struct L { @builtin(position) pos: vec4<f32>, @location(0) d: f32, @location(1) color: vec4<f32>, @location(2) s: f32, @location(3) @interpolate(flat) pattern: u32, @location(4) @interpolate(flat) halfw: f32, @location(5) ca: vec4<f32>, @location(6) cb: vec4<f32> };
@vertex fn vs_line(@location(0) p: vec3<f32>, @location(1) q: vec3<f32>, @location(2) side: f32, @location(3) c: vec4<f32>, @location(4) st: vec3<f32>, @location(5) ex: u32) -> L {
  return styled(line_w(p, q, side, c, st.z, ex), side, st);
}
// Linetypes (crate::linetype): the screen arc length at this end, `u.vp.w` px per world
// unit; the quad reaches half a width past each end, and so does its arc length.
fn styled(l: L, side: f32, st: vec3<f32>) -> L {
  var o = l;
  let past = select(-o.halfw, o.halfw, abs(side) > 1.5);
  o.s = st.x * u.vp.w + past;
  o.pattern = u32(st.y + 0.5);
  return o;
}
// crate::linetype::dash_on, line for line.
fn dash_on(pattern: u32, s: f32) -> bool {
  if (pattern == 0u || pattern > 16u) { return true; }
  let base = 4u * (pattern - 1u);
  var total = 0.0;
  for (var i = 0u; i < 16u; i++) { total += u.dash[base + i / 4u][i % 4u]; }
  if (total <= 0.0) { return true; }
  var m = s - floor(s / total) * total;
  for (var i = 0u; i < 16u; i++) {
    let len = u.dash[base + i / 4u][i % 4u];
    if (m < len) { return i % 2u == 0u; }
    m -= len;
  }
  return true;
}
// A Gumball move drag's moved wires: the unmoved wire quads under `u.model`.
@vertex fn vs_line_model(@location(0) p: vec3<f32>, @location(1) q: vec3<f32>, @location(2) side: f32, @location(3) c: vec4<f32>, @location(5) ex: u32) -> L {
  return line_w((u.model * vec4<f32>(p, 1.0)).xyz, (u.model * vec4<f32>(q, 1.0)).xyz, side, c, 0.0, ex);
}
fn line_w(p: vec3<f32>, q: vec3<f32>, side: f32, c: vec4<f32>, w: f32, ex: u32) -> L {
  var o: L;
  o.color = c;
  let cd = clip_dist(p, ex); o.ca = cd.a; o.cb = cd.b;
  let halfw = select(u.vp.z, w, w > 0.0);
  o.halfw = halfw;
  o.s = 0.0;
  o.pattern = 0u;
  var a = u.view_proj * vec4<f32>(p, 1.0);
  var b = u.view_proj * vec4<f32>(q, 1.0);
  let perp = select(-1.0, 1.0, side > 0.0);
  o.d = perp * (halfw + 1.0);
  // Clip to the near plane (z >= 0 here) before projecting.
  let da = a.z;
  let db = b.z;
  if (da < 0.0 && db < 0.0) { o.pos = vec4<f32>(0.0, 0.0, 2.0, 1.0); return o; }
  if (da < 0.0) { a = mix(a, b, da / (da - db)); }
  if (db < 0.0) { b = mix(b, a, db / (db - da)); }
  let hv = 0.5 * u.vp.xy;
  let sa = a.xy / a.w * hv;
  let sb = b.xy / b.w * hv;
  var away = sa - sb;
  let len = length(away);
  away = select(vec2<f32>(1.0, 0.0), away / len, len > 1e-6);
  let t = select(-away, away, abs(side) > 1.5);
  let n = vec2<f32>(-t.y, t.x);
  let off = n * o.d + away * halfw;
  o.pos = vec4<f32>((sa + off) / hv, a.z / a.w, 1.0);
  return o;
}
@fragment fn fs_line(v: L) -> @location(0) vec4<f32> { return line(v, v.color.rgb); }
// Monochrome: every wire in one colour, but the selection in its own.
@fragment fn fs_line_mono(v: L) -> @location(0) vec4<f32> {
  let selected = all(abs(v.color.rgb - SELECTED_) < vec3<f32>(0.0005));
  return line(v, select(u.wire.rgb, v.color.rgb, selected));
}
fn line(v: L, c: vec3<f32>) -> vec4<f32> {
  if (clipped(v.ca, v.cb)) { discard; }
  if (!dash_on(v.pattern, v.s)) { discard; }
  var cov = clamp(v.halfw + 0.5 - abs(v.d), 0.0, 1.0);
  if (cov <= 0.0) { discard; }
  // An sRGB target blends in linear light: this alpha blends a dark line as in sRGB.
  if (u.light.w < 0.5) { cov = 1.0 - pow(1.0 - cov, 2.2); }
  return out(to_linear(c), v.color.a * cov);
}
struct V { @builtin(position) pos: vec4<f32>, @location(0) normal: vec3<f32>, @location(1) color: vec4<f32>, @location(2) world: vec3<f32>, @location(3) render: vec4<f32>, @location(4) ca: vec4<f32>, @location(5) cb: vec4<f32> };
@vertex fn vs(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) c: vec4<f32>, @location(3) rc: vec4<f32>, @location(4) ex: u32) -> V {
  var o: V; o.pos = u.view_proj * vec4<f32>(p, 1.0); o.normal = n; o.color = c; o.world = p; o.render = rc;
  let cd = clip_dist(p, ex); o.ca = cd.a; o.cb = cd.b; return o;
}
// A Gumball drag's moved preview: the unmoved display triangles under `u.model`, so a
// pointer move rewrites one matrix instead of rebuilding and uploading the selection.
@vertex fn vs_model(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) c: vec4<f32>, @location(3) rc: vec4<f32>, @location(4) ex: u32) -> V {
  var o: V;
  let w = (u.model * vec4<f32>(p, 1.0)).xyz;
  o.pos = u.view_proj * vec4<f32>(w, 1.0);
  o.normal = (u.normal_model * vec4<f32>(n, 0.0)).xyz;
  o.color = c; o.world = w; o.render = rc;
  let cd = clip_dist(w, ex); o.ca = cd.a; o.cb = cd.b; return o;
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
// The hidden-selected-edge mark: alpha 1 - coverage (min-blended into the target).
@fragment fn fs_line_mark(v: L) -> @location(0) vec4<f32> {
  if (clipped(v.ca, v.cb)) { discard; }
  if (!dash_on(v.pattern, v.s)) { discard; }
  var cov = clamp(v.halfw + 0.5 - abs(v.d), 0.0, 1.0);
  if (cov <= 0.0) { discard; }
  if (u.light.w < 0.5) { cov = 1.0 - pow(1.0 - cov, 2.2); }
  return vec4<f32>(0.0, 0.0, 0.0, 1.0 - v.color.a * cov);
}
// The selection colour (ui.py SELECT_COLOR), for `hidden_resolve`.
@fragment fn fs_selected(v: V) -> @location(0) vec4<f32> { return out(to_linear(SELECTED_), 1.0); }
// Exactly one: the pane clear multiplies it by the blend constant.
@fragment fn fs_one(v: V) -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
@fragment fn fs_flat(v: V) -> @location(0) vec4<f32> { if (clipped(v.ca, v.cb)) { discard; } return out(to_linear(v.color.rgb), v.color.a); }
// Blender Workbench get_world_lighting with studio.sl (see STUDIO_ROUGHNESS), in view
// space; metallic 0, ambient 0.
fn wrapped(nl: f32, w: f32) -> f32 { return clamp((nl + w) / ((w + 1.0) * (w + 1.0)), 0.0, 1.0); }
fn studio(base: vec3<f32>, n: vec3<f32>, i: vec3<f32>) -> vec3<f32> {
  let dirs = array<vec3<f32>, 3>(vec3<f32>(-0.854701, 0.111111, 0.507091), vec3<f32>(0.058607, -0.987943, -0.143295), vec3<f32>(0.972202, 0.075846, -0.221518));
  let cols = array<vec3<f32>, 3>(vec3<f32>(0.723042), vec3<f32>(0.0631, 0.069978, 0.067951), vec3<f32>(0.157432, 0.163405, 0.214035));
  let specs = array<vec3<f32>, 3>(vec3<f32>(0.685956), vec3<f32>(0.145797, 0.162642, 0.157673), vec3<f32>(0.246195, 0.225308, 0.225308));
  let wraps = array<f32, 3>(0.2, 0.719626, 0.28125);
  let rough = 0.6;
  let r = -reflect(i, n);
  var diff = vec3<f32>(0.0);
  var spec = vec3<f32>(0.0);
  for (var k = 0; k < 3; k++) {
    let l = dirs[k]; let w = wraps[k];
    let h = normalize(l + i);
    let sa = clamp(dot(h, n), 0.0, 1.0);
    let nl = clamp(dot(l, n), 0.0, 1.0);
    let sh = exp2(10.0 * (1.0 - rough) * (1.0 - w) + 1.0);
    var s = pow(sa, sh) * nl * (sh * 0.125 + 1.0);
    let env = wrapped(dot(l, r), mix(w, 1.0, rough));
    s = mix(s, env, w * w);
    spec += s * specs[k];
    diff += wrapped(dot(l, n), w) * cols[k];
  }
  let nv = clamp(dot(n, i), 0.0, 1.0);
  let fr = exp2(-8.35 * nv) * (1.0 - rough);
  let sc = mix(vec3<f32>(0.05), vec3<f32>(1.0), fr);
  let e = dot(sc, vec3<f32>(1.0 / 3.0));
  return diff * base * (1.0 - e) + spec * sc;
}
// FlatShade: the triangle's own plane (from the screen derivatives of the position)
// when the pane asks for it (vx.w), else the interpolated normal.
fn shade_normal(v: V) -> vec3<f32> {
  let f = cross(dpdx(v.world), dpdy(v.world));
  if (u.vx.w > 0.5 && dot(f, f) > 0.0) { return normalize(f); }
  return normalize(v.normal);
}
@fragment fn fs_lit(v: V) -> @location(0) vec4<f32> { if (clipped(v.ca, v.cb)) { discard; } return lit(v, v.color.rgb); }
// Monochrome: one grey for every face; an analysis keeps its false colours (render.a).
@fragment fn fs_lit_mono(v: V) -> @location(0) vec4<f32> {
  if (clipped(v.ca, v.cb)) { discard; }
  return lit(v, select(v.color.rgb, vec3<f32>(MONO_GREY_), v.render.a > 0.5));
}
fn lit(v: V, c: vec3<f32>) -> vec4<f32> {
  var n = shade_normal(v);
  if (dot(n, u.light.xyz) < 0.0) { n = -n; }
  let nv = normalize(vec3<f32>(dot(u.vx.xyz, n), dot(u.vy.xyz, n), dot(u.vz.xyz, n)));
  var i = vec3<f32>(0.0, 0.0, 1.0);
  if (u.eye.w > 0.5) {
    let d = u.eye.xyz - v.world;
    i = normalize(vec3<f32>(dot(u.vx.xyz, d), dot(u.vy.xyz, d), dot(u.vz.xyz, d)));
  }
  return out(studio(to_linear(c), nv, i), v.color.a);
}
// Rendered: each object in its own colour (the face colour it carries: display colour,
// by layer / object / material), lit by the headlight. OURS (owner bug report): the
// old single-white Rendered ignored the object's colour.
@fragment fn fs_white(v: V) -> @location(0) vec4<f32> {
  if (clipped(v.ca, v.cb)) { discard; }
  // The document's lights when it has any that are on (special.rs), double-sided as the
  // headlight: a little ambient plus each light's Lambert term, a spot light only
  // inside its cone.
  if (u.counts.y > 0.5) {
    let n = shade_normal(v);
    var acc = vec3<f32>(0.0);
    for (var k = 0; k < 8; k++) {
      if (f32(k) >= u.counts.y) { break; }
      var l = -u.ldir[k].xyz;
      var att = 1.0;
      if (u.lpos[k].w > 0.5) { l = normalize(u.lpos[k].xyz - v.world); }
      if (u.lpos[k].w > 1.5) { att = smoothstep(u.ldir[k].w, min(u.ldir[k].w + 0.02, 1.0), dot(-l, u.ldir[k].xyz)); }
      acc += u.lcol[k].rgb * abs(dot(n, l)) * att;
    }
    return out(to_linear(v.render.rgb) * (vec3<f32>(0.15) + acc), v.color.a);
  }
  let l = abs(dot(shade_normal(v), u.light.xyz));
  return out(to_linear(v.render.rgb) * (0.35 + 0.65 * l), v.color.a);
}
// A moved object's faces in a Ghosted / X-Ray pane: lit, at most that mode's alpha.
@fragment fn fs_lit_ghosted(v: V) -> @location(0) vec4<f32> {
  if (clipped(v.ca, v.cb)) { discard; }
  let c = lit(v, v.color.rgb);
  return vec4<f32>(c.rgb, min(c.a, GHOSTED_ALPHA_));
}
@fragment fn fs_lit_xray(v: V) -> @location(0) vec4<f32> {
  if (clipped(v.ca, v.cb)) { discard; }
  let c = lit(v, v.color.rgb);
  return vec4<f32>(c.rgb, min(c.a, XRAY_ALPHA_));
}
// Line modes: faces and paper in the paint colour, with per-pixel grain.
@fragment fn fs_paint(v: V) -> @location(0) vec4<f32> {
  if (clipped(v.ca, v.cb)) { discard; }
  let p = floor(v.pos.xy);
  let h = fract(sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453) * 2.0 - 1.0;
  return out(to_linear(clamp(u.paint.rgb + vec3<f32>(h * u.paint.w), vec3<f32>(0.0), vec3<f32>(1.0))), 1.0);
}
@fragment fn fs_ink(v: V) -> @location(0) vec4<f32> {
  if (clipped(v.ca, v.cb)) { discard; }
  return out(to_linear(u.ink.rgb), 1.0);
}
// GradientView: even steps of the displayed (sRGB) colour from the pane's top edge down.
@fragment fn fs_gradient(v: V) -> @location(0) vec4<f32> {
  let t = clamp((v.pos.y - u.grad_top.w) / u.grad_bottom.w, 0.0, 1.0);
  return out(to_linear(mix(u.grad_top.rgb, u.grad_bottom.rgb, t)), 1.0);
}
// A pane's own background: a full-view triangle in the given colour.
@vertex fn vs_fill(@builtin(vertex_index) i: u32) -> V {
  var o: V;
  let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
  o.pos = vec4<f32>(p, 1.0, 1.0); o.normal = vec3<f32>(0.0); o.color = vec4<f32>(1.0);
  o.ca = vec4<f32>(-1.0); o.cb = vec4<f32>(-1.0); return o;
}
"#;

/// Pictures: an image on its rectangle, sampled from an sRGB texture (linear values),
/// encoded like every other viewport colour.
const PICTURE_SHADER: &str = r#"
struct U { view_proj: mat4x4<f32>, light: vec4<f32>, paint: vec4<f32>, ink: vec4<f32>, vp: vec4<f32>, vx: vec4<f32>, vy: vec4<f32>, vz: vec4<f32>, eye: vec4<f32>, model: mat4x4<f32>, normal_model: mat4x4<f32>, clip: array<vec4<f32>, 8>, counts: vec4<f32> };
@group(0) @binding(0) var<uniform> u: U;
@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;
struct V { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) world: vec3<f32> };
@vertex fn vs(@location(0) p: vec3<f32>, @location(1) uv: vec2<f32>) -> V {
  var o: V; o.pos = u.view_proj * vec4<f32>(p, 1.0); o.uv = uv; o.world = p; return o;
}
fn to_srgb(c: vec3<f32>) -> vec3<f32> {
  return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}
@fragment fn fs(v: V) -> @location(0) vec4<f32> {
  let c = textureSample(image, smp, v.uv);
  // The view's clipping planes clip a Picture as they clip every other object.
  for (var k = 0; k < 8; k++) {
    let on = ((u32(u.counts.z) >> u32(k)) & 1u) == 1u;
    if (f32(k) < u.counts.x && on && dot(u.clip[k].xyz, v.world) + u.clip[k].w > 0.0) { discard; }
  }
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

/// MEASURED narwhal3d/shaders/grid.frag.glsl and grid.vert.glsl, ported line for line:
/// the finite analytic CPlane grid (box-filtered strokes, density fade at 4..2 px per
/// period, minor/major lattices fading independently, positive half-axes coloured,
/// clipped at `spacing * count`). Ink is a MULTIPLY or ADDITIVE factor (grid_render.py
/// `draw`), converted to linear first on an sRGB target (`srgbTarget`).
const GRID_SHADER: &str = r#"
struct G {
  m: mat4x4<f32>, params: vec4<f32>, bg: vec4<f32>, minor: vec4<f32>, major: vec4<f32>,
  xaxis: vec4<f32>, yaxis: vec4<f32>, flags: vec4<f32>,
  bg2: vec4<f32>, pane: vec4<f32>,
};
@group(0) @binding(0) var<uniform> g: G;
struct V { @builtin(position) pos: vec4<f32>, @location(0) plane: vec2<f32> };
@vertex fn vs(@location(0) p: vec3<f32>, @location(1) uv: vec2<f32>) -> V {
  var o: V; o.pos = g.m * vec4<f32>(p, 1.0); o.plane = uv; return o;
}
fn interval_coverage(center: f32, footprint: f32, lo: f32, hi: f32) -> f32 {
  let a = max(center - 0.5 * footprint, lo);
  let b = min(center + 0.5 * footprint, hi);
  return clamp((b - a) / footprint, 0.0, 1.0);
}
fn density_fade(footprint: f32, period: f32) -> f32 {
  return 1.0 - smoothstep(0.25, 0.5, footprint / period);
}
fn pulse_integral(x: f32, period: f32, half_width: f32) -> f32 {
  let cell = floor(x / period + 0.5);
  return cell * (2.0 * half_width) + clamp(x - cell * period + half_width, 0.0, 2.0 * half_width);
}
fn lattice_coverage(x: f32, footprint: f32, half_width: f32, period: f32, last_line: f32) -> f32 {
  let lo = max(x - 0.5 * footprint, -last_line - half_width);
  let hi = min(x + 0.5 * footprint, last_line + half_width);
  let covered = max(0.0, pulse_integral(hi, period, half_width) - pulse_integral(lo, period, half_width)) / footprint;
  let zero = interval_coverage(x, footprint, -half_width, half_width);
  return clamp(covered - zero, 0.0, 1.0);
}
fn target_color(c: vec3<f32>) -> vec3<f32> {
  if (g.flags.w < 0.5) { return c; }
  return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c < vec3<f32>(0.04045));
}
// The background behind this pixel (sRGB): GradientView's (`fs_gradient`), else bg.
fn background_at(y: f32) -> vec3<f32> {
  if (g.pane.y <= 0.0) { return g.bg.rgb; }
  return mix(g.bg.rgb, g.bg2.rgb, clamp((y - g.pane.x) / g.pane.y, 0.0, 1.0));
}
fn blend_ink(line: vec3<f32>, behind: vec3<f32>, multiply: bool) -> vec3<f32> {
  let bg = target_color(behind);
  let fg = target_color(line);
  if (multiply) { return min(vec3<f32>(1.0), fg / max(bg, vec3<f32>(1e-20))); }
  return max(vec3<f32>(0.0), fg - bg);
}
@fragment fn fs_multiply(v: V) -> @location(0) vec4<f32> { return grid(v, true); }
@fragment fn fs_additive(v: V) -> @location(0) vec4<f32> { return grid(v, false); }
fn grid(v: V, multiply: bool) -> vec4<f32> {
  let behind = background_at(v.pos.y);
  let q = v.plane / g.params.x;
  let footprint = max(fwidth(q), vec2<f32>(1e-8));
  let dx = dpdx(q);
  let dy = dpdy(q);
  let pixel = max(sqrt(dx * dx + dy * dy), vec2<f32>(1e-8));
  let n = g.params.y;
  let every = g.params.z;
  let last_major = floor(n / every) * every;
  let half_width = min(0.5 * g.params.w * pixel, vec2<f32>(0.25));
  let major_half = min(0.5 * g.params.w * pixel, vec2<f32>(0.25 * every));
  var minor = vec2<f32>(0.0);
  var majors = vec2<f32>(0.0);
  for (var i = 0; i < 2; i++) {
    let all_lines = lattice_coverage(q[i], footprint[i], half_width[i], 1.0, n);
    let excluded = lattice_coverage(q[i], footprint[i], half_width[i], every, last_major);
    minor[i] = max(0.0, all_lines - excluded);
    majors[i] = lattice_coverage(q[i], footprint[i], major_half[i], every, last_major);
  }
  minor *= vec2<f32>(density_fade(footprint.x, 1.0), density_fade(footprint.y, 1.0));
  majors *= vec2<f32>(density_fade(footprint.x, every), density_fade(footprint.y, every));
  // MEASURED today's app (fresh-eyes #19, Top view pair): an axis is a 1 px line
  // smoothed over 2 px (two pixels at half strength), not one hard pixel.
  let axis_half = 0.5 * g.params.w * pixel;
  let soft = 2.0 * footprint;
  let u_line = interval_coverage(q.x, soft.x, -axis_half.x, axis_half.x);
  let v_line = interval_coverage(q.y, soft.y, -axis_half.y, axis_half.y);
  let pos_u = interval_coverage(q.x, footprint.x, 0.0, n);
  let pos_v = interval_coverage(q.y, footprint.y, 0.0, n);
  let neg_u = interval_coverage(q.x, footprint.x, -n, 0.0);
  let neg_v = interval_coverage(q.y, footprint.y, -n, 0.0);
  let show_grid = g.flags.x > 0.5;
  let show_axes = g.flags.y > 0.5;
  let minor_cov = 1.0 - (1.0 - minor.x) * (1.0 - minor.y);
  var major_cov = 1.0 - (1.0 - majors.x) * (1.0 - majors.y);
  let x_cov = v_line * pos_u;
  let y_cov = u_line * pos_v;
  let hide = select(pos_u, 0.0, show_axes);
  let hide_v = select(pos_v, 0.0, show_axes);
  let origin_cov = 1.0 - (1.0 - v_line * (neg_u + hide)) * (1.0 - u_line * (neg_v + hide_v));
  major_cov = 1.0 - (1.0 - major_cov) * (1.0 - origin_cov);
  var ink = select(vec3<f32>(0.0), vec3<f32>(1.0), multiply);
  if (show_grid) {
    ink = mix(ink, blend_ink(g.minor.rgb, behind, multiply), minor_cov);
    ink = mix(ink, blend_ink(g.major.rgb, behind, multiply), major_cov);
  }
  if (show_axes) {
    ink = mix(ink, blend_ink(g.xaxis.rgb, behind, multiply), x_cov);
    ink = mix(ink, blend_ink(g.yaxis.rgb, behind, multiply), y_cov);
  }
  if (any(abs(v.plane) > vec2<f32>(g.params.x * n))) { discard; }
  return vec4<f32>(ink, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GridUniforms {
    m: [f32; 16],
    params: [f32; 4],
    bg: [f32; 4],
    minor: [f32; 4],
    major: [f32; 4],
    xaxis: [f32; 4],
    yaxis: [f32; 4],
    /// show_grid, show_axes, unused, sRGB target (1 = true).
    flags: [f32; 4],
    /// GradientView: the bottom colour (`bg` is the top one), and the pane's top edge
    /// and height in pixels (height 0: the background is `bg` alone).
    bg2: [f32; 4],
    pane: [f32; 4],
}

/// MEASURED narwhal3d/grid_render.py `draw` defaults: a 1 px stroke, and the grid pushed
/// `depth_bias * max(view_distance, 1e-3)` away from the camera so a curve lying on a
/// grid line is never overdrawn by it.
pub const GRID_LINE_WIDTH: f64 = 1.0;
pub const GRID_DEPTH_BIAS: f64 = 1e-4;

/// MEASURED grid_render.py `draw`: MULTIPLY when every channel of the minor colour is at
/// most the background's (a light theme), else ADDITIVE.
pub fn grid_multiply(minor: [f32; 4], bg: [f32; 4]) -> bool {
    (0..3).all(|k| minor[k] <= bg[k])
}

/// The grid quad for `cam`: the CPlane square of half-size `extent`, pushed away from
/// the camera, as two triangles of world positions (relative to `origin`) and plane
/// coordinates (grid_render.py `quad_data` and the `nudge` translation).
fn grid_quad(cam: &Camera, extent: f64, origin: P3) -> [PicVertex; 6] {
    let [o, x, y, _] = cam.cplane;
    let f = cam.forward();
    let nudge = GRID_DEPTH_BIAS * cam.distance.max(1e-3);
    let corner = |u: f64, v: f64| PicVertex {
        pos: f32v(
            [0, 1, 2].map(|k| o[k] + u * x[k] + v * y[k] + f[k] * nudge),
            origin,
        ),
        uv: [u as f32, v as f32],
    };
    let e = extent;
    let c = [corner(-e, -e), corner(e, -e), corner(e, e), corner(-e, e)];
    [c[0], c[1], c[2], c[0], c[2], c[3]]
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_info: wgpu::AdapterInfo,
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    errors: std::sync::Arc<GpuErrors>,
}

/// wgpu errors no scope caught. wgpu's default handler PANICS (MEASURED: `wgpu error:
/// Out of Memory` killed the host on a nearly full GPU); the host logs them instead and
/// degrades (see [`Gpu::take_out_of_memory`]).
#[derive(Default)]
pub struct GpuErrors {
    count: std::sync::atomic::AtomicU64,
    out_of_memory: std::sync::atomic::AtomicBool,
}

/// Uncaptured errors logged in full; later ones are only counted (a failing frame
/// repeats its error every frame).
const GPU_ERRORS_LOGGED: u64 = 20;

impl GpuErrors {
    pub fn record(&self, e: &wgpu::Error) {
        use std::sync::atomic::Ordering;
        if matches!(e, wgpu::Error::OutOfMemory { .. }) {
            self.out_of_memory.store(true, Ordering::SeqCst);
        }
        let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        if n <= GPU_ERRORS_LOGGED {
            eprintln!("[narwhal-host] GPU error (continuing): {e}");
        } else if n.is_power_of_two() {
            eprintln!("[narwhal-host] {n} GPU errors so far (continuing)");
        }
    }

    pub fn count(&self) -> u64 {
        self.count.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Serializes process-global GPU driver setup (instance creation, adapter
/// enumeration, device creation); see `Gpu::instance`.
static VULKAN_LOADER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Gpu {
    pub fn new(
        surface: Option<&wgpu::Surface<'_>>,
        instance: wgpu::Instance,
    ) -> Result<Self, String> {
        // Adapter enumeration and device creation share the driver state that
        // `instance()` serializes; MEASURED a SIGSEGV in NVIDIA's
        // `vkGetPhysicalDeviceProperties2` when two threads enumerate at once.
        let _setup = VULKAN_LOADER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("no GPU adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("narwhal-host"),
            required_limits: wgpu::Limits {
                // The default is 256 MB; the triangles of 2,000 solids can be more (#1264).
                max_buffer_size: adapter.limits().max_buffer_size,
                ..wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits())
            },
            ..Default::default()
        }))
        .map_err(|e| format!("no GPU device: {e}"))?;
        let errors = std::sync::Arc::new(GpuErrors::default());
        let sink = errors.clone();
        device.on_uncaptured_error(std::sync::Arc::new(move |e| sink.record(&e)));
        Ok(Self {
            adapter_info: adapter.get_info(),
            device,
            queue,
            instance,
            adapter,
            errors,
        })
    }

    /// A headless instance. MEASURED (2026-12-18, NVIDIA Vulkan ICD): creating
    /// `wgpu::Instance`s from several threads at once SIGSEGVs inside the Vulkan loader
    /// (`loader_icd_scan` jumps to address 0 while another thread is in
    /// `vkCreateInstance`); the loader's ICD list is process-global. Parallel lib tests
    /// hit it about 1 run in 4. Creation is therefore serialized. The instance is NOT
    /// shared: a shared one broke EGL (`BadAccess`, context current on another thread).
    pub fn instance() -> wgpu::Instance {
        let _scan = VULKAN_LOADER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
    }

    /// Instance bound to a window system connection. MEASURED (Xvfb + Mesa, no Vulkan
    /// driver): without it the GL backend reports "gl not compatible with provided
    /// surface"; wgpu requires it for GLES presentation (and Wayland).
    pub fn instance_for_display(
        display: Box<dyn wgpu::wgt::WgpuHasDisplayHandle>,
    ) -> wgpu::Instance {
        // Same process-global loader scan as `instance()`; serialize it.
        let _scan = VULKAN_LOADER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
            display,
        ))
    }

    /// The uncaptured GPU errors seen so far.
    pub fn errors(&self) -> &GpuErrors {
        &self.errors
    }

    /// True once after the device ran out of memory: the caller frees what it can
    /// rebuild (the scene cache) and keeps running.
    pub fn take_out_of_memory(&self) -> bool {
        self.errors
            .out_of_memory
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    pub fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    pub fn wgpu_instance(&self) -> &wgpu::Instance {
        &self.instance
    }
}

#[derive(Clone)]
struct Buffer {
    buffer: wgpu::Buffer,
    count: u32,
    /// Draw order: runs of vertices with the far end of their depth range. None: no object
    /// has a draw order.
    bands: Option<Bands>,
}

type Bands = std::sync::Arc<Vec<(std::ops::Range<u32>, f32)>>;

/// The depth range step between two ranks of the draw order: far above the rounding of a
/// 32-bit depth (and the faces' depth bias), far below any real gap between surfaces.
/// OURS: draw order settles what lies at the same depth; it does not beat real depth.
const DRAW_ORDER_DEPTH_STEP: f32 = 2e-6;

/// The step for a draw order whose highest rank is `top`.
fn depth_step(top: u32) -> f32 {
    DRAW_ORDER_DEPTH_STEP.min(1e-3 / top.max(1) as f32)
}

/// The bands of a vertex buffer made of `runs` (owner, vertex count) in buffer order.
/// `ranks` is [`crate::document::Document::draw_ranks`] (empty: None).
fn depth_bands(ranks: &[u32], runs: impl Iterator<Item = (u32, u32)>) -> Option<Bands> {
    let top = ranks.iter().copied().max()?;
    let step = depth_step(top);
    let mut out: Vec<(std::ops::Range<u32>, f32)> = Vec::new();
    let mut at = 0u32;
    for (owner, n) in runs {
        if n == 0 {
            continue;
        }
        let far = 1.0 - ranks.get(owner as usize).copied().unwrap_or(0) as f32 * step;
        match out.last_mut() {
            Some((r, f)) if *f == far => r.end = at + n,
            _ => out.push((at..at + n, far)),
        }
        at += n;
    }
    Some(std::sync::Arc::new(out))
}

/// The bands of the wires whose owner `keep` accepts, `per_segment` vertices a segment.
fn wire_bands(
    ranks: &[u32],
    wires: &Wires,
    per_segment: usize,
    keep: impl Fn(u32) -> bool,
) -> Option<Bands> {
    depth_bands(
        ranks,
        (0..wires.owner.len())
            .filter(|&k| keep(wires.owner[k]))
            .map(|k| {
                let (a, b) = (wires.offsets[k] as usize, wires.offsets[k + 1] as usize);
                let n = per_segment * b.saturating_sub(a + 1);
                (wires.owner[k], n as u32)
            }),
    )
}

/// Draws `range` of the bound buffer `b`, each draw-order band in its own depth range of
/// the viewport `view` (x, y, width, height).
fn draw_ordered(
    pass: &mut wgpu::RenderPass<'_>,
    view: [f32; 4],
    b: &Buffer,
    range: std::ops::Range<u32>,
) {
    let Some(bands) = &b.bands else {
        pass.draw(range, 0..1);
        return;
    };
    let [x, y, w, h] = view;
    for (band, far) in bands.iter() {
        let part = band.start.max(range.start)..band.end.min(range.end);
        if part.start < part.end {
            pass.set_viewport(x, y, w, h, 0.0, *far);
            pass.draw(part, 0..1);
        }
    }
    pass.set_viewport(x, y, w, h, 0.0, 1.0);
}

/// The mode a view draws in, and the view itself ([`crate::View::id`]): the objects with
/// a display mode of their own there ([`OwnModes`]) draw in that one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneMode {
    pub mode: Mode,
    pub view: u64,
}

/// The part of a view that is drawn when it is a detail of a layout page (#1778): `rect` in
/// target pixels (x, y, width, height), and where the camera's clip coordinates go in it
/// (x scale and offset, then y). The rest of the target keeps its pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageWindow {
    pub rect: [f64; 4],
    pub clip: [[f64; 2]; 2],
}

/// The paper of a layout page: white. OURS: darker than the viewport in a dark theme, where
/// black objects are drawn light.
pub fn paper() -> [f64; 4] {
    let [r, g, b, _] = background();
    match r + g + b > 1.5 {
        true => [1.0; 4],
        false => [r / 2.0, g / 2.0, b / 2.0, 1.0],
    }
}

/// A view that is no viewport of the document (0): only the modes set for all apply.
impl From<Mode> for PaneMode {
    fn from(mode: Mode) -> Self {
        PaneMode { mode, view: 0 }
    }
}

/// SetObjectDisplayMode: per object, the display mode it draws in instead of the view's
/// (None: the view's). Empty lists: no object has one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnModes {
    /// In a view that `by_view` does not list.
    pub all: Vec<Option<Mode>>,
    pub by_view: std::collections::BTreeMap<u64, Vec<Option<Mode>>>,
}

impl OwnModes {
    pub fn is_empty(&self) -> bool {
        self.all.is_empty() && self.by_view.is_empty()
    }

    pub fn of(&self, view: u64) -> &[Option<Mode>] {
        self.by_view.get(&view).unwrap_or(&self.all)
    }

    /// What `pane` draws in which mode: its own mode first, then every other mode an
    /// object has there. One part when no object differs from the pane.
    fn parts(&self, pane: PaneMode) -> Vec<ModePart> {
        let own = self.of(pane.view);
        let mut parts = vec![ModePart {
            mode: pane.mode,
            keep: None,
            rest: true,
        }];
        for mode in Mode::IMPLEMENTED {
            if mode != pane.mode && own.contains(&Some(mode)) {
                parts.push(ModePart {
                    mode,
                    keep: Some(own.iter().map(|m| *m == Some(mode)).collect()),
                    rest: false,
                });
            }
        }
        if parts.len() > 1 {
            let pane_draws = |m: &Option<Mode>| m.is_none_or(|m| m == pane.mode);
            parts[0].keep = Some(own.iter().map(pane_draws).collect());
        }
        parts
    }
}

/// The objects a view draws in one display mode.
#[derive(Clone, Debug, PartialEq)]
struct ModePart {
    mode: Mode,
    /// Per object index (None: every object).
    keep: Option<Vec<bool>>,
    /// Whether an object past the end of `keep` is drawn.
    rest: bool,
}

impl ModePart {
    fn has(&self, owner: u32) -> bool {
        match &self.keep {
            Some(k) => k.get(owner as usize).copied().unwrap_or(self.rest),
            None => true,
        }
    }
}

/// Per vertex buffer, its (object, vertex count) runs in buffer order: what a view needs
/// to draw some of the objects only. Empty when no object has a display mode of its own.
#[derive(Clone, Debug, Default, PartialEq)]
struct OwnerRuns {
    faces: Vec<(u32, u32)>,
    /// The owner of each see-through triangle.
    glass: Vec<u32>,
    /// `wires` and `wires_wireframe`; the ink lines have a third of the vertices.
    wires: Vec<(u32, u32)>,
    rendered: Vec<(u32, u32)>,
    hidden_selected: Vec<(u32, u32)>,
}

impl OwnerRuns {
    fn of_wires(wires: &Wires, keep: impl Fn(u32) -> bool) -> Vec<(u32, u32)> {
        merged_runs((0..wires.owner.len()).filter_map(|k| {
            let (a, b) = (wires.offsets[k] as usize, wires.offsets[k + 1] as usize);
            keep(wires.owner[k]).then_some((wires.owner[k], 6 * b.saturating_sub(a + 1) as u32))
        }))
    }
}

/// `runs` with neighbours of one owner joined.
fn merged_runs(runs: impl Iterator<Item = (u32, u32)>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (owner, n) in runs {
        match out.last_mut() {
            Some(last) if last.0 == owner => last.1 += n,
            _ => out.push((owner, n)),
        }
    }
    out
}

/// The vertices of `runs`, inside `within`, whose owner `keep` accepts.
fn kept_ranges(
    runs: &[(u32, u32)],
    within: std::ops::Range<u32>,
    keep: impl Fn(u32) -> bool,
) -> Vec<std::ops::Range<u32>> {
    let mut out: Vec<std::ops::Range<u32>> = Vec::new();
    let mut at = 0;
    for &(owner, n) in runs {
        let r = at.max(within.start)..(at + n).min(within.end);
        at += n;
        if r.start >= r.end || !keep(owner) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.end == r.start => last.end = r.end,
            _ => out.push(r),
        }
    }
    out
}

/// A pane's silhouette buffer slot: its view, rect and display mode.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SilhouetteKey {
    view: u64,
    /// [`RimPass::through`].
    through: bool,
    rect: [u64; 4],
    mode: u8,
}

/// What a pane's silhouettes depend on: the eye (shifted), the view direction, the
/// projection and the outline data's generation.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SilhouetteSig {
    eye: [u32; 3],
    forward: [u32; 3],
    parallel: bool,
    generation: u64,
    moving: bool,
}

/// The ground shadow drawn: its plane's height, its vertices and their owners' runs.
type GroundShadow = (f64, Buffer, Vec<(u32, u32)>);

pub struct Renderer {
    /// Per pane, the last silhouette buffer built and what it was built for.
    silhouettes: std::cell::RefCell<
        std::collections::HashMap<SilhouetteKey, (SilhouetteSig, Option<Buffer>)>,
    >,
    /// Bumped by each upload that changes the outline data (invalidates `silhouettes`).
    outline_generation: u64,
    /// Silhouette buffers built by draws since the renderer was made (tests).
    pub(crate) silhouette_builds: std::cell::Cell<u64>,
    /// The next drawn view's clipping planes (world `n . p + d > 0` clipped) and the
    /// document lights that are on ([`Renderer::set_view_extras`]).
    extras: std::cell::RefCell<(Vec<[f64; 4]>, Vec<crate::special::SceneLight>, u32)>,
    /// Edges those builds searched (tests: an orbit's per-frame work).
    pub(crate) silhouette_edges: std::cell::Cell<u64>,
    /// A line mode's crease edges, for the outline generation they were found in.
    /// Of `silhouette_edges`, those a view's cluster bounds left to test one by one.
    pub(crate) silhouette_tested: std::cell::Cell<u64>,
    line_creases: std::cell::RefCell<Option<(u64, std::sync::Arc<Vec<OutlineEdge>>)>>,
    lit: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    /// The ground shadow's buffer, built on the first Rendered draw after it changed
    /// (only a Rendered pane draws it: the other modes never pay for its vertices).
    shadow: std::cell::RefCell<Option<GroundShadow>>,
    shadow_dirty: std::cell::Cell<bool>,
    /// Per-owner ground-shadow hulls reused across uploads.
    hull_cache: crate::shadow::HullCache,
    /// The origin `shadow` was uploaded around.
    shadow_origin: P3,
    glass: wgpu::RenderPipeline,
    /// Transparent triangles (alpha < 1), re-sorted back to front for each view.
    glass_tris: Vec<[Vertex; 3]>,
    glass_buffer: Option<wgpu::Buffer>,
    lines: wgpu::RenderPipeline,
    /// Monochrome: faces (opaque, see-through and moved by a drag) in one grey, and wires
    /// in one colour.
    mono: wgpu::RenderPipeline,
    mono_glass: wgpu::RenderPipeline,
    mono_model: wgpu::RenderPipeline,
    lines_mono: wgpu::RenderPipeline,
    /// X-Ray: wires drawn through every face (no depth test).
    lines_through: wgpu::RenderPipeline,
    /// Shaded: selected edges behind OTHER objects' faces (depth test Greater).
    lines_hidden: wgpu::RenderPipeline,
    /// Tints the pixels `lines_hidden` marked (full-pane triangle).
    hidden_resolve: wgpu::RenderPipeline,
    /// Per owning object: selected ([`Renderer::set_selection`], before `set_scene`).
    selected_owner: Vec<bool>,
    /// Opaque shaded vertices of unselected objects come first: this many.
    shaded_split: u32,
    /// The selected objects' wires at [`SELECTED_HIDDEN_ALPHA`].
    hidden_selected: Option<Buffer>,
    /// X-Ray: blended faces that write depth (the grid stays behind them).
    xray_glass: wgpu::RenderPipeline,
    /// Line modes: faces and the pane in the paint colour, lines in ink.
    paint_faces: wgpu::RenderPipeline,
    paint_fill: wgpu::RenderPipeline,
    ink: wgpu::RenderPipeline,
    /// Line modes: display-mesh edges between two faces (silhouette and crease
    /// candidates), kept per owner and reused across uploads while its triangles stay,
    /// and their per-view line buffer.
    outline_cache: OutlineCache,
    /// The selected objects' display-mesh edges, each with its selection wire colour:
    /// their view silhouettes draw in that colour in every pane (a sphere's yellow rim).
    selected_outline: Vec<SelectedOutline>,
    /// Owners whose triangles are split between opaque and glass (their cached outline
    /// is not in scene order, so the selected outline scans them instead).
    mixed_owner: std::collections::HashSet<u32>,
    /// Triangles scanned for the selected outline since the renderer was made: an owner
    /// in [`OutlineCache`] reuses its edges, so this grows only by uncached owners (tests).
    pub(crate) selected_outline_work: u64,
    outline_buffer: Option<wgpu::Buffer>,
    /// Rendered mode: white faces (opaque and glass) and the white pane fill.
    white: wgpu::RenderPipeline,
    white_glass: wgpu::RenderPipeline,
    fill: wgpu::RenderPipeline,
    /// GradientView's background over the clear colour.
    gradient_fill: wgpu::RenderPipeline,
    /// One pane's own clear (its rect only): the background as the blend constant and
    /// the far depth, for a frame that redraws only the panes whose view changed.
    pane_clear: wgpu::RenderPipeline,
    /// Opaque triangles kept for Ghosted mode, which sorts every face from the eye.
    opaque_tris: Vec<[Vertex; 3]>,
    ghost_buffer: Option<wgpu::Buffer>,
    /// Rendered mode: only curve objects' wires.
    wires_rendered: Option<Buffer>,
    /// Grid pipelines: [depth-tested, see-through (wireframe)] x [multiply, additive].
    grid_pipelines: [[wgpu::RenderPipeline; 2]; 2],
    grid_uniforms: wgpu::Buffer,
    grid_bind: wgpu::BindGroup,
    grid_quad: wgpu::Buffer,
    uniforms: wgpu::Buffer,
    bind: wgpu::BindGroup,
    /// A Gumball move drag's preview: drawn unmoved under `preview_model` (world space,
    /// row-major) with its own uniforms, so each pointer move only rewrites the matrix.
    lit_model: wgpu::RenderPipeline,
    /// `lit_model`'s Rendered, Ghosted and X-Ray variants ([`drag_faces`]).
    white_model: wgpu::RenderPipeline,
    ghosted_model: wgpu::RenderPipeline,
    xray_model: wgpu::RenderPipeline,
    /// The preview is the selection's own moved display (uploaded with its colours), not
    /// a construction ghost: it draws by each pane's display mode ([`drag_faces`]).
    preview_is_object: bool,
    preview_uniforms: wgpu::Buffer,
    preview_bind: wgpu::BindGroup,
    preview_model: Option<[f64; 16]>,
    /// A Gumball move drag's wires: `moved_wires` drawn under `moving` (1 px, through
    /// faces) with their own uniforms.
    lines_model: wgpu::RenderPipeline,
    moved_uniforms: wgpu::Buffer,
    moved_bind: wgpu::BindGroup,
    /// The selected objects' wires in the selection colour, built with every upload (the
    /// drag proxy is ready before a Gumball drag starts).
    moved_wires: Option<Buffer>,
    /// A Gumball move drag (world matrix, row-major): the selection's faces (the shaded
    /// buffer after `shaded_split`) and `moved_wires` draw under it, and every other
    /// display of the selection is hidden -- no upload at the drag's start or per move.
    moving: Option<[f64; 16]>,
    /// Whether `moving` also draws `moved_wires` (tests compare the faces alone).
    pub(crate) draw_moved_wires: bool,
    /// Per wire buffer, the vertex runs of unselected owners (drawn while `moving`).
    wire_runs: WireRuns,
    /// The last upload's dash patterns (written into every view's uniforms).
    dash_table: [[f32; 4]; 64],
    /// The display modes the uploaded objects have of their own, and what each buffer
    /// holds of which object (for a view that draws them in more than one mode).
    own_modes: OwnModes,
    owner_runs: OwnerRuns,
    /// The preview's triangles by object.
    preview_runs: Vec<(u32, u32)>,
    /// The line modes' colours, for objects drawn in one in a view of another mode.
    styles: Vec<(Mode, wgpu::Buffer, wgpu::BindGroup)>,
    /// The shadow hulls are on the display worker ([`Renderer::take_build`]).
    caches_away: bool,
    /// Builds begun (each upload's sequence number).
    build_seq: u64,
    /// `moving` ends when the build with this sequence number (or later) lands.
    end_moving_at: Option<u64>,
    /// The selection the last committed upload was built for.
    uploaded_selection: Vec<u32>,
    /// Uploads committed since the renderer was made (tests).
    pub builds_committed: u64,
    /// Uploads built on the calling (event-loop) thread since the renderer was made.
    pub ui_builds: u64,
    origin: P3,
    shaded: Option<Buffer>,
    /// Wires coloured for shaded views and for wireframe views (per-pane display mode),
    /// as anti-aliased quads ([`LineVertex`]).
    wires: Option<Buffer>,
    /// The same wires as a plain line list, for the line modes' ink offsets.
    wires_ink: Option<Buffer>,
    wires_wireframe: Option<Buffer>,
    /// A drag's shaded preview (drawn in every display mode, OURS colour).
    preview: Option<Buffer>,
    pub mode: Mode,
    format: wgpu::TextureFormat,
    /// Picture rectangles, each with its image's bind group.
    pictures: Vec<(Buffer, wgpu::BindGroup)>,
    /// The masks behind annotation text, and their fill: pushed forward as faces are back.
    text_masks: text_mask::TextMasks,
    mask_pipeline: wgpu::RenderPipeline,
    picture_pipeline: wgpu::RenderPipeline,
    picture_preview_pipeline: wgpu::RenderPipeline,
    picture_preview: Option<(
        std::sync::Arc<crate::document::Picture>,
        Buffer,
        wgpu::BindGroup,
    )>,
    picture_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// The multisampled colour and depth targets, made for the target's size.
    msaa: std::cell::RefCell<Option<(wgpu::Extent3d, wgpu::TextureView, wgpu::TextureView)>>,
    /// Views drawn since the renderer was made (every draw passes through the
    /// multisampled targets, so a cached picture that redraws only some panes checks
    /// no other draw used them in between; also a per-frame work counter).
    views_drawn: std::cell::Cell<u64>,
    /// FlatShade (#1756): the next pane drawn lights each triangle by its own plane.
    pub flat_shade: std::cell::Cell<bool>,
    /// ShadeSelected (#1796): the next Wireframe pane drawn shades the selected objects.
    pub shade_selected: std::cell::Cell<bool>,
    /// Draw over this grey (0 black, 1 white) instead of the pane's background, paper and
    /// grid (a capture with a transparent background).
    pub backdrop: std::cell::Cell<Option<f64>>,
    /// The next views are drawn on a layout page, through this window (None: a pane).
    pub window: std::cell::Cell<Option<PageWindow>>,
    /// GradientView (#1868): the top and bottom colours of the next panes drawn.
    pub gradient: std::cell::Cell<Option<[[f32; 4]; 2]>>,
    /// ShowZBuffer (#1863): the next pane drawn shows its depth buffer as greys.
    pub z_buffer: std::cell::Cell<bool>,
    depth_image: std::cell::OnceCell<crate::depth_image::DepthImage>,
}

const IDENTITY_COLS: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// The world-space affine `m` (row-major) acting on mesh coordinates shifted by
/// `origin` (shifted -> shifted: `L p + L o + t - o`), column-major for WGSL, with its
/// normal matrix: the cofactors of `L` (the inverse transpose up to scale, as
/// `preview::transformed` moves normals; the shader's lighting normalises).
fn shifted_model(m: &[f64; 16], origin: P3) -> ([f32; 16], [f32; 16]) {
    let l = |r: usize, c: usize| m[4 * r + c];
    let t: [f64; 3] = std::array::from_fn(|r| {
        (0..3).map(|c| l(r, c) * origin[c]).sum::<f64>() + m[4 * r + 3] - origin[r]
    });
    let mut model = IDENTITY_COLS;
    for c in 0..3 {
        for r in 0..3 {
            model[c * 4 + r] = l(r, c) as f32;
        }
    }
    for r in 0..3 {
        model[12 + r] = t[r] as f32;
    }
    let row = |r: usize| [l(r, 0), l(r, 1), l(r, 2)];
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    // Row i of the cofactor matrix is cross(row j, row k) (as `preview::normal`).
    let cof = [
        cross(row(1), row(2)),
        cross(row(2), row(0)),
        cross(row(0), row(1)),
    ];
    let mut normal = IDENTITY_COLS;
    for i in 0..3 {
        for j in 0..3 {
            // n'_i = sum_j cof[i][j] n_j: matrix element (i, j) at column j, row i.
            normal[j * 4 + i] = cof[i][j] as f32;
        }
    }
    (model, normal)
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
            source: wgpu::ShaderSource::Wgsl(
                SHADER
                    .replace("GHOSTED_ALPHA_", &format!("{GHOSTED_ALPHA:?}"))
                    .replace("XRAY_ALPHA_", &format!("{XRAY_ALPHA:?}"))
                    .replace("MONO_GREY_", &format!("{MONOCHROME_GREY:?}"))
                    .replace("SELECTED_", &{
                        let [r, g, b, _] = SELECTED;
                        format!("vec3<f32>({r:?}, {g:?}, {b:?})")
                    })
                    .into(),
            ),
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
        let preview_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("moved preview"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let preview_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: preview_uniforms.as_entire_binding(),
            }],
        });
        let moved_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("moved wires"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let moved_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: moved_uniforms.as_entire_binding(),
            }],
        });
        let styles = (Mode::IMPLEMENTED.into_iter())
            .filter(|m| m.line_style().is_some())
            .map(|m| {
                let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("line mode"),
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
                (m, uniforms, bind)
            })
            .collect();
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Unorm8x4, 4 => Uint32];
        // `write_glass`: a blended pipeline that still writes depth (X-Ray faces, drawn
        // sorted back to front, so nearer faces blend over farther ones).
        let blended_vs = |vs: &str,
                          topology,
                          fragment: &str,
                          bias: i32,
                          depth: bool,
                          glass: bool,
                          write_glass: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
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
                    depth_write_enabled: Some(depth && (!glass || write_glass)),
                    depth_compare: Some(if depth {
                        wgpu::CompareFunction::LessEqual
                    } else {
                        wgpu::CompareFunction::Always
                    }),
                    stencil: Default::default(),
                    bias: wgpu::DepthBiasState {
                        constant: bias,
                        slope_scale: bias.signum() as f32,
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
        let blended_w =
            |topology, fragment: &str, bias: i32, depth: bool, glass: bool, write_glass: bool| {
                blended_vs("vs", topology, fragment, bias, depth, glass, write_glass)
            };
        // The moved preview: `lit` with its vertices under the drag matrix.
        let lit_model = blended_vs(
            "vs_model",
            wgpu::PrimitiveTopology::TriangleList,
            "fs_lit",
            2,
            true,
            false,
            false,
        );
        // The moved object's faces in the other face modes (see [`drag_faces`]).
        let white_model = blended_vs(
            "vs_model",
            wgpu::PrimitiveTopology::TriangleList,
            "fs_white",
            2,
            true,
            false,
            false,
        );
        let ghosted_model = blended_vs(
            "vs_model",
            wgpu::PrimitiveTopology::TriangleList,
            "fs_lit_ghosted",
            2,
            true,
            true,
            true,
        );
        let xray_model = blended_vs(
            "vs_model",
            wgpu::PrimitiveTopology::TriangleList,
            "fs_lit_xray",
            2,
            true,
            true,
            true,
        );
        let mono_model = blended_vs(
            "vs_model",
            wgpu::PrimitiveTopology::TriangleList,
            "fs_lit_mono",
            2,
            true,
            false,
            false,
        );
        let blended = |topology, fragment: &str, bias: i32, depth: bool, glass: bool| {
            blended_w(topology, fragment, bias, depth, glass, false)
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
        let mono = pipeline(
            wgpu::PrimitiveTopology::TriangleList,
            "fs_lit_mono",
            2,
            true,
        );
        let mono_glass = blended(
            wgpu::PrimitiveTopology::TriangleList,
            "fs_lit_mono",
            2,
            true,
            true,
        );
        let shadow_pipeline = blended(
            wgpu::PrimitiveTopology::TriangleList,
            "fs_flat",
            0,
            true,
            true,
        );
        let mask_pipeline = blended(
            wgpu::PrimitiveTopology::TriangleList,
            "fs_flat",
            -2,
            true,
            true,
        );
        // Wires: anti-aliased screen-space quads (blended), depth-tested unless X-Ray.
        let line_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32, 3 => Float32x4, 4 => Float32x3, 5 => Uint32];
        let aa_lines_with = |vs: &str,
                             depth: bool,
                             compare: wgpu::CompareFunction,
                             fragment: &str,
                             blend: wgpu::BlendState,
                             write_mask: wgpu::ColorWrites| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("aa wires"),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<LineVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &line_attrs,
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(depth),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let aa_lines = |depth: bool, compare: wgpu::CompareFunction| {
            aa_lines_with(
                "vs_line",
                depth,
                compare,
                "fs_line",
                wgpu::BlendState::ALPHA_BLENDING,
                wgpu::ColorWrites::ALL,
            )
        };
        let lines = aa_lines(true, wgpu::CompareFunction::LessEqual);
        let lines_through = aa_lines(false, wgpu::CompareFunction::Always);
        let lines_mono = aa_lines_with(
            "vs_line",
            true,
            wgpu::CompareFunction::LessEqual,
            "fs_line_mono",
            wgpu::BlendState::ALPHA_BLENDING,
            wgpu::ColorWrites::ALL,
        );
        // A Gumball move drag's moved wires: the selection's own wires under `u.model`,
        // through every face (as the overlay band they replace).
        let lines_model = aa_lines_with(
            "vs_line_model",
            false,
            wgpu::CompareFunction::Always,
            "fs_line",
            wgpu::BlendState::ALPHA_BLENDING,
            wgpu::ColorWrites::ALL,
        );
        // Selected edges where another object's faces are in FRONT of them: their
        // coverage is MARKED in the target's alpha (the minimum, so coincident edges --
        // a box's front and back edges in a parallel view -- count once), then
        // `hidden_resolve` tints the marked pixels.
        let min_alpha = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Min,
        };
        let lines_hidden = aa_lines_with(
            "vs_line",
            false,
            wgpu::CompareFunction::Greater,
            "fs_line_mark",
            wgpu::BlendState {
                color: min_alpha,
                alpha: min_alpha,
            },
            wgpu::ColorWrites::ALPHA,
        );
        let xray_glass = blended_w(
            wgpu::PrimitiveTopology::TriangleList,
            "fs_lit",
            2,
            true,
            true,
            true,
        );
        let white = pipeline(wgpu::PrimitiveTopology::TriangleList, "fs_white", 2, true);
        let white_glass = blended(
            wgpu::PrimitiveTopology::TriangleList,
            "fs_white",
            2,
            true,
            true,
        );
        let paint_faces = pipeline(wgpu::PrimitiveTopology::TriangleList, "fs_paint", 2, true);
        let ink = pipeline(wgpu::PrimitiveTopology::LineList, "fs_ink", 0, true);
        // The pane fill: no depth test or write (the depth is cleared per frame).
        let fill_with = |fragment: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("fill"),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_fill"),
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
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let fill = fill_with("fs_flat");
        // The blend constant replaces the colour exactly (Constant * 1 + 0 * target), so
        // it matches the whole-target clear; depth is written to the far plane.
        let pane_clear = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pane clear"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_fill"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_one"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Constant,
                            dst_factor: wgpu::BlendFactor::Zero,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Constant,
                            dst_factor: wgpu::BlendFactor::Zero,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        });
        // result = SELECTED * (1 - mark) + scene * mark; the alpha is restored to 1.
        let hidden_resolve = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("hidden selected edges"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_fill"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_selected"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                            dst_factor: wgpu::BlendFactor::DstAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::Zero,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        });
        let paint_fill = fill_with("fs_paint");
        let gradient_fill = fill_with("fs_gradient");
        let (grid_pipelines, grid_uniforms, grid_bind, grid_quad) = grid_resources(device, format);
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
        let picture_pipeline_with = |preview: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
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
                        blend: preview.then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!preview),
                    depth_compare: Some(if preview {
                        wgpu::CompareFunction::Always
                    } else {
                        wgpu::CompareFunction::LessEqual
                    }),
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
            })
        };
        let picture_pipeline = picture_pipeline_with(false);
        let picture_preview_pipeline = picture_pipeline_with(true);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("picture"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            silhouettes: Default::default(),
            outline_generation: 0,
            silhouette_builds: Default::default(),
            extras: Default::default(),
            silhouette_edges: Default::default(),
            line_creases: Default::default(),
            silhouette_tested: Default::default(),
            pictures: Vec::new(),
            picture_pipeline,
            text_masks: Default::default(),
            mask_pipeline,
            picture_preview_pipeline,
            picture_preview: None,
            picture_layout,
            sampler,
            lit,
            mono,
            mono_glass,
            mono_model,
            lines_mono,
            shadow_pipeline,
            shadow: Default::default(),
            shadow_dirty: Default::default(),
            hull_cache: Default::default(),
            shadow_origin: [f64::NAN; 3],
            glass,
            glass_tris: Vec::new(),
            glass_buffer: None,
            lines,
            lines_through,
            lines_hidden,
            hidden_resolve,
            selected_owner: Vec::new(),
            shaded_split: 0,
            hidden_selected: None,
            xray_glass,
            paint_faces,
            gradient_fill,
            paint_fill,
            ink,
            outline_cache: OutlineCache::default(),
            selected_outline: Vec::new(),
            mixed_owner: Default::default(),
            selected_outline_work: 0,
            outline_buffer: None,
            white,
            white_glass,
            fill,
            pane_clear,
            opaque_tris: Vec::new(),
            ghost_buffer: None,
            wires_rendered: None,
            grid_pipelines,
            grid_uniforms,
            grid_bind,
            grid_quad,
            uniforms,
            bind,
            lit_model,
            white_model,
            ghosted_model,
            xray_model,
            preview_is_object: false,
            preview_uniforms,
            preview_bind,
            preview_model: None,
            lines_model,
            moved_uniforms,
            moved_bind,
            moved_wires: None,
            moving: None,
            draw_moved_wires: true,
            wire_runs: Default::default(),
            dash_table: [[0.0; 4]; 64],
            own_modes: Default::default(),
            owner_runs: Default::default(),
            preview_runs: Vec::new(),
            styles,
            caches_away: false,
            build_seq: 0,
            end_moving_at: None,
            uploaded_selection: Vec::new(),
            builds_committed: 0,
            ui_builds: 0,
            origin: [0.0; 3],
            shaded: None,
            preview: None,
            wires: None,
            wires_ink: None,
            wires_wireframe: None,
            mode: Mode::Shaded,
            format,
            msaa: Default::default(),
            views_drawn: Default::default(),
            flat_shade: Default::default(),
            shade_selected: Default::default(),
            backdrop: Default::default(),
            window: Default::default(),
            gradient: Default::default(),
            z_buffer: Default::default(),
            depth_image: Default::default(),
        }
    }

    /// Views drawn since the renderer was made ([`Renderer::draw_view_grid`] and
    /// [`Renderer::redraw_view_grid`]).
    pub fn views_drawn(&self) -> u64 {
        self.views_drawn.get()
    }

    fn upload<T: Pod>(gpu: &Gpu, vertices: &[T]) -> Option<Buffer> {
        upload_on(&gpu.device, vertices)
    }

    /// Marks the selected owners (call before [`Renderer::set_scene`] and
    /// [`Renderer::set_wires`]): their faces are drawn after the others' so their
    /// edges hidden behind OTHER objects can show dimmed.
    pub fn set_selection(&mut self, selected: &[u32]) {
        self.selected_owner = selected_owners(selected);
    }

    /// Uploads the shaded mesh; `origin` is the scene centre.
    pub fn set_scene(&mut self, gpu: &Gpu, origin: P3, shaded: &Shaded, colors: &[[f32; 4]]) {
        self.set_scene_skipping(gpu, origin, shaded, colors, &[]);
    }

    /// MEASURED (parity creation/sphere_mouse/04): today outlines a SELECTED curved
    /// surface by its view silhouette in the selection colour (a sphere's yellow circle).
    /// `colors` are the per-object wire colours (the selection yellow for `selected`).
    ///
    /// Call after [`Renderer::set_scene`]: an owner whose triangles that upload drew (in
    /// scene order) reuses the edges its [`OutlineCache`] entry already holds -- the same
    /// edges a scan of its triangles finds -- so only skipped or mixed owners are scanned
    /// (MEASURED 200 objects, all selected: the scan was ~37 ms per scene upload).
    pub fn set_selected_outline(&mut self, shaded: &Shaded, selected: &[u32], colors: &[[f32; 4]]) {
        let (outline, work) = selected_outline_part(
            &self.outline_cache,
            &self.mixed_owner,
            shaded,
            selected,
            colors,
            self.origin,
        );
        self.outline_generation += 1;
        self.selected_outline_work += work;
        self.selected_outline = outline;
    }

    /// The selected objects' non-crease outline edges with their colours, in selection
    /// order (none while a Gumball move drag draws the selection moved).
    #[cfg(all(test, feature = "exact"))]
    fn selected_edges(&self) -> impl Iterator<Item = (&OutlineEdge, [f32; 4])> {
        self.silhouette_groups(&RimPass::default())
            .into_iter()
            .flat_map(|(e, _, _, c, _)| e.iter().filter(|g| !g.crease).map(move |g| (g, c)))
    }

    /// The edges a view's silhouettes are found among, in drawing order: with
    /// `wireframe` every outline edge (unlifted, [`WIREFRAME_SILHOUETTE`]), then the
    /// selection's rims (lifted, in their selection colour).
    /// A pane's silhouette cache slot and what its silhouettes depend on now.
    fn silhouette_slot(
        &self,
        cam: &Camera,
        mode: PaneMode,
        pass: &RimPass,
    ) -> (SilhouetteKey, SilhouetteSig) {
        pane_slot(
            cam,
            mode,
            pass,
            self.origin,
            self.outline_generation,
            self.moving.is_some(),
        )
    }

    /// The eye (shifted) and view direction a pane's silhouettes are seen from.
    fn silhouette_eye(&self, cam: &Camera) -> ([f32; 3], [f32; 3]) {
        let (e, o) = (cam.eye(), self.origin);
        (
            [0, 1, 2].map(|k| (e[k] - o[k]) as f32),
            cam.forward().map(|v| v as f32),
        )
    }

    fn cached_silhouette(
        &self,
        key: &SilhouetteKey,
        sig: &SilhouetteSig,
    ) -> Option<Option<Buffer>> {
        self.silhouettes
            .borrow()
            .get(key)
            .filter(|(s, _)| s == sig)
            .map(|(_, b)| b.clone())
    }

    fn store_silhouette(&self, key: SilhouetteKey, sig: SilhouetteSig, built: Option<Buffer>) {
        let mut map = self.silhouettes.borrow_mut();
        if map.values().any(|(s, _)| s.generation != sig.generation) {
            map.clear();
        }
        map.insert(key, (sig, built));
    }

    /// The edges a pane searches in `pass` for silhouettes, or None when it shows none
    /// (counted as a build when Some).
    fn silhouette_groups_for(&self, pass: &RimPass) -> Option<Vec<SilhouetteGroup<'_>>> {
        shows_silhouettes(
            &self.outline_cache,
            &self.selected_outline,
            self.moving.is_some(),
            pass,
        )
        .then(|| {
            self.silhouette_builds.set(self.silhouette_builds.get() + 1);
            let groups = self.silhouette_groups(pass);
            let edges: usize = groups.iter().map(|g| g.0.len()).sum();
            self.silhouette_edges
                .set(self.silhouette_edges.get() + edges as u64);
            groups
        })
    }

    /// Builds, side by side on threads, the silhouettes of every pane in `panes` that
    /// [`Renderer::draw_view_grid`] would otherwise rebuild one after another (the frame
    /// an upload lands rebuilds them all). OURS. MEASURED 1000 selected solids: 4-8 ms a
    /// pane, four panes in a row 20+ ms. The buffers are the ones the views build.
    pub fn prepare_silhouettes(&self, dev: &Gpu, panes: &[(Camera, PaneMode)]) {
        let _t = crate::perf::span("sil:prepare");
        let mut jobs = Vec::new();
        let passes = (panes.iter()).flat_map(|(cam, mode)| {
            let passes = RimPass::of(&self.own_modes.parts(*mode));
            passes.into_iter().map(move |p| (cam, mode, p))
        });
        for (cam, mode, pass) in passes {
            let (key, sig) = self.silhouette_slot(cam, *mode, &pass);
            if self.cached_silhouette(&key, &sig).is_some()
                || jobs
                    .iter()
                    .any(|(k, s, ..): &(SilhouetteKey, SilhouetteSig, _, _, _, _)| {
                        *k == key && *s == sig
                    })
            {
                continue;
            }
            let groups = self.silhouette_groups_for(&pass);
            let (eye, f) = self.silhouette_eye(cam);
            jobs.push((key, sig, groups, eye, f, cam.parallel));
        }
        if jobs.len() < 2 {
            // One pane (or none) gains nothing from a thread; the view builds its own.
            for (key, sig, groups, eye, f, parallel) in jobs {
                let built = groups
                    .and_then(|g| Self::upload(dev, &silhouette_vertices(&g, eye, f, parallel)));
                self.store_silhouette(key, sig, built);
            }
            return;
        }
        let built: Vec<Option<Vec<LineVertex>>> = std::thread::scope(|s| {
            let handles: Vec<_> = jobs
                .iter()
                .map(|(_, _, groups, eye, f, parallel)| {
                    s.spawn(move || {
                        groups
                            .as_ref()
                            .map(|g| silhouette_vertices(g, *eye, *f, *parallel))
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("silhouette thread"))
                .collect()
        });
        for ((key, sig, ..), v) in jobs.into_iter().zip(built) {
            let buffer = v.and_then(|v| Self::upload(dev, &v));
            self.store_silhouette(key, sig, buffer);
        }
    }

    /// The outline's crease edges, found once per outline generation.
    fn line_creases(&self) -> std::sync::Arc<Vec<OutlineEdge>> {
        let mut c = self.line_creases.borrow_mut();
        match &*c {
            Some((g, e)) if *g == self.outline_generation => e.clone(),
            _ => {
                let e = std::sync::Arc::new(
                    self.outline_cache
                        .edges()
                        .filter(|g| g.crease)
                        .cloned()
                        .collect::<Vec<_>>(),
                );
                *c = Some((self.outline_generation, e.clone()));
                e
            }
        }
    }

    fn silhouette_groups(&self, pass: &RimPass) -> Vec<SilhouetteGroup<'_>> {
        silhouette_groups_of(
            &self.outline_cache,
            &self.selected_outline,
            self.moving.is_some(),
            pass,
            &self.selected_owner,
        )
    }

    /// [`Renderer::set_scene`] leaving out the faces of the objects `skip` marks (Pictures,
    /// drawn with their image instead).
    pub fn set_scene_skipping(
        &mut self,
        dev: &Gpu,
        origin: P3,
        shaded: &Shaded,
        colors: &[[f32; 4]],
        skip: &[bool],
    ) {
        let _t = crate::perf::span("up:scene");
        let part = scene_part(
            &mut self.outline_cache,
            &mut self.hull_cache,
            origin,
            shaded,
            colors,
            colors,
            skip,
            &self.selected_owner,
            &[],
            &[],
            &[],
        );
        self.commit_scene(dev, part);
    }

    /// Takes a scene built off the renderer ([`scene_part`]): only GPU buffers are made.
    fn commit_scene(&mut self, dev: &Gpu, mut p: ScenePart) {
        self.origin = p.origin;
        if p.shadow_changed || self.shadow_origin != p.origin {
            self.shadow_origin = p.origin;
            self.shadow_dirty.set(true);
        }
        let outline_len = self.outline_cache.len();
        let b = p
            .buffers
            .take()
            .unwrap_or_else(|| scene_buffers(&dev.device, &p, outline_len));
        self.shaded_split = p.split;
        use std::mem::replace;
        // The replaced arrays and buffers are freed off this thread: MEASURED 1000
        // solids, freeing them here held the frame the upload lands 3-5 ms.
        drop_later((
            replace(&mut self.shaded, b.shaded),
            replace(&mut self.opaque_tris, p.opaque_tris),
            replace(&mut self.glass_tris, p.glass_tris),
            replace(&mut self.mixed_owner, p.mixed_owner),
            replace(&mut self.outline_buffer, b.outline),
            replace(&mut self.ghost_buffer, b.ghost),
            replace(&mut self.glass_buffer, b.glass),
        ));
        self.outline_generation += 1;
    }

    /// Uploads the Picture rectangles and their images (after [`Renderer::set_scene`],
    /// whose origin they share).
    pub fn set_pictures(&mut self, gpu: &Gpu, pictures: &[&crate::document::Picture]) {
        self.pictures = pictures
            .iter()
            .filter_map(|p| self.upload_picture(gpu, p, p.corners))
            .collect();
    }

    pub fn set_picture_preview(
        &mut self,
        gpu: &Gpu,
        preview: Option<&crate::preview::PicturePreview>,
    ) {
        let Some(p) = preview else {
            self.picture_preview = None;
            return;
        };
        if let Some((image, buffer, _)) = &self.picture_preview {
            if std::sync::Arc::ptr_eq(image, &p.image) {
                let v = |k: usize, uv| PicVertex {
                    pos: f32v(p.corners[k], self.origin),
                    uv,
                };
                let quad = [
                    v(0, [0., 1.]),
                    v(1, [1., 1.]),
                    v(2, [1., 0.]),
                    v(0, [0., 1.]),
                    v(2, [1., 0.]),
                    v(3, [0., 0.]),
                ];
                gpu.queue
                    .write_buffer(&buffer.buffer, 0, bytemuck::cast_slice(&quad));
                return;
            }
        }
        self.picture_preview = self
            .upload_picture(gpu, &p.image, p.corners)
            .map(|(b, bind)| (p.image.clone(), b, bind));
    }

    fn upload_picture(
        &self,
        gpu: &Gpu,
        p: &crate::document::Picture,
        corners: [P3; 4],
    ) -> Option<(Buffer, wgpu::BindGroup)> {
        if p.width == 0 || p.height == 0 || p.rgba.len() != (p.width * p.height * 4) as usize {
            return None;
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
        let c = corners;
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
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            });
        Some((
            Buffer {
                buffer,
                count: 6,
                bands: None,
            },
            bind,
        ))
    }

    /// Uploads a drag's shaded preview: in each owning object's own colour from `colors` (a
    /// Gumball move, as today's moving display) or, without, the selection yellow (OURS).
    pub fn set_preview(&mut self, gpu: &Gpu, preview: &Shaded, colors: Option<&[[f32; 4]]>) {
        let _t = crate::perf::span("up:preview");
        let mut v = Vec::with_capacity(preview.triangles.len() * 3);
        for (k, t) in preview.triangles.iter().enumerate() {
            let color = colors
                .and_then(|c| c.get(*preview.owner.get(k)? as usize).copied())
                .unwrap_or(PREVIEW);
            for &i in t {
                let n = preview.normals[i as usize];
                v.push(Vertex {
                    pos: f32v(preview.positions[i as usize], self.origin),
                    normal: [n[0] as f32, n[1] as f32, n[2] as f32],
                    color,
                    render: rgba8(color),
                    exempt: 0,
                });
            }
        }
        self.preview = Self::upload(gpu, &v);
        self.preview_runs = merged_runs(
            (0..preview.triangles.len())
                .map(|k| (preview.owner.get(k).copied().unwrap_or(u32::MAX), 3)),
        );
        self.preview_is_object = colors.is_some();
    }

    /// Draws the preview under the world-space affine `m` (row-major; None: as
    /// uploaded). No upload: the matrix is written per view.
    pub fn set_preview_matrix(&mut self, m: Option<[f64; 16]>) {
        self.preview_model = m;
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
        let _t = crate::perf::span("up:wires");
        let p = wires_part(
            wires,
            shaded,
            wireframe,
            self.origin,
            &self.selected_owner,
            &[],
            &WireStyles::default(),
            &[],
        );
        self.commit_wires(gpu, p);
    }

    fn commit_wires(&mut self, dev: &Gpu, mut p: WiresPart) {
        let b = p
            .buffers
            .take()
            .unwrap_or_else(|| wire_buffers(&dev.device, &p));
        self.wires_ink = b.ink;
        self.wires_wireframe = b.wireframe;
        self.wires_rendered = None;
        self.hidden_selected = b.hidden_selected;
        self.wires = b.wires;
        self.moved_wires = b.moved;
        self.wire_runs.wires = p.runs;
        self.wire_runs.rendered.clear();
    }

    /// Rendered mode's wires: those of the owners `keep` marks (curves), in `colors`
    /// (after [`Renderer::set_wires`]). MEASURED ui.py `set_display_mode`: Rendered turns
    /// the edge overlay off (`show_wireframes = 0`); curve objects still draw.
    pub fn set_rendered_wires(
        &mut self,
        gpu: &Gpu,
        wires: &Wires,
        colors: &[[f32; 4]],
        keep: &[bool],
    ) {
        let _t = crate::perf::span("up:rwires");
        let (v, runs) = rendered_part(
            wires,
            colors,
            self.origin,
            keep,
            &self.selected_owner,
            &WireStyles::default(),
            &[],
        );
        self.wires_rendered = Self::upload(gpu, &v);
        self.wire_runs.rendered = runs;
    }

    /// A Gumball move drag: the selection draws under the world matrix `m` (row-major)
    /// and nowhere else; None ends it. No upload (the drag proxy -- the selection's faces
    /// and wires -- is built with every upload).
    pub fn set_moving(&mut self, m: Option<[f64; 16]>) {
        self.moving = m;
        self.end_moving_at = None;
    }

    /// The running Gumball move's matrix ([`Renderer::set_moving`]).
    pub fn moving(&self) -> Option<[f64; 16]> {
        self.moving
    }

    /// Ends a Gumball move drag when the next upload (one begun after this call) lands:
    /// an applied move keeps drawing moved until its result is drawn, never at its start.
    pub fn end_moving_after_next_build(&mut self) {
        if self.moving.is_some() {
            self.end_moving_at = Some(self.build_seq + 1);
        }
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
    pub fn draw_view(
        &self,
        gpu: &Gpu,
        cam: &Camera,
        mode: Mode,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        clear: bool,
    ) {
        self.draw_view_grid(
            gpu,
            cam,
            mode,
            GridSettings::default(),
            target,
            depth,
            clear,
        );
    }

    /// [`Renderer::draw_view`] with the pane's own Grid settings.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_view_grid(
        &self,
        dev: &Gpu,
        cam: &Camera,
        mode: impl Into<PaneMode>,
        grid_settings: GridSettings,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        clear: bool,
    ) {
        let mode = mode.into();
        let masks = self.pane_masks(&dev.device, cam, mode.mode);
        let masks = masks.as_ref();
        self.draw_view_in(
            dev,
            cam,
            mode,
            grid_settings,
            masks,
            target,
            depth,
            clear,
            false,
        );
    }

    /// Redraws one pane of a picture this renderer drew last (the same `target`, with no
    /// other draw since: see [`Renderer::views_drawn`]): only the pane's own rect is
    /// cleared, the other panes keep their pixels. OURS: an orbit or zoom in one pane
    /// then draws one view, not every view.
    #[allow(clippy::too_many_arguments)]
    pub fn redraw_view_grid(
        &self,
        dev: &Gpu,
        cam: &Camera,
        mode: PaneMode,
        grid_settings: GridSettings,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) {
        let masks = self.pane_masks(&dev.device, cam, mode.mode);
        let masks = masks.as_ref();
        self.draw_view_in(
            dev,
            cam,
            mode,
            grid_settings,
            masks,
            target,
            depth,
            false,
            true,
        );
    }

    /// The clipping planes (world equations, `n . p + d > 0` clipped) and the document
    /// lights the next drawn views use (until set again). Only the first [`MAX_CLIPS`]
    /// planes and [`MAX_LIGHTS`] lights are used.
    pub fn set_view_extras(
        &self,
        clips: &[[f64; 4]],
        mask: u32,
        lights: &[crate::special::SceneLight],
    ) {
        let mut e = self.extras.borrow_mut();
        e.0 = clips.to_vec();
        e.1 = lights.to_vec();
        e.2 = mask;
    }

    /// `u`'s clipping planes and lights from [`Renderer::set_view_extras`], in shifted
    /// coordinates (origin `o`).
    fn fill_extras(&self, u: &mut Uniforms, o: P3, cam: &Camera) {
        let e = self.extras.borrow();
        // OURS: a plane's own widget lies on it; it stays drawn (f32 shifted coordinates).
        let eps = 1e-5 * cam.distance.max(1e-6);
        let clips = e.0.iter().take(MAX_CLIPS);
        for (k, c) in clips.enumerate() {
            let d = c[3] + c[0] * o[0] + c[1] * o[1] + c[2] * o[2] - eps;
            u.clip[k] = [c[0] as f32, c[1] as f32, c[2] as f32, d as f32];
        }
        u.counts[0] = e.0.len().min(MAX_CLIPS) as f32;
        u.counts[2] = (e.2 & ((1 << MAX_CLIPS) - 1)) as f32;
        for (k, l) in e.1.iter().take(MAX_LIGHTS).enumerate() {
            let kind = match l.style {
                narwhal_host_document::display::LIGHT_DIRECTIONAL | 4 => 0.0,
                narwhal_host_document::display::LIGHT_SPOT | 6 => 2.0,
                _ => 1.0,
            };
            let p = l.location;
            u.lpos[k] = [
                (p[0] - o[0]) as f32,
                (p[1] - o[1]) as f32,
                (p[2] - o[2]) as f32,
                kind,
            ];
            let d = l.direction;
            u.ldir[k] = [
                d[0] as f32,
                d[1] as f32,
                d[2] as f32,
                l.spot_angle.cos() as f32,
            ];
            u.lcol[k] = [l.color[0], l.color[1], l.color[2], 1.0];
        }
        u.counts[1] = e.1.len().min(MAX_LIGHTS) as f32;
    }

    /// `color` as this renderer's target stores it.
    fn encoded(&self, color: [f64; 4]) -> [f64; 4] {
        if !self.format.is_srgb() {
            return color;
        }
        let lin = |c: f64| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let [r, g, b, a] = color;
        [lin(r), lin(g), lin(b), a]
    }

    /// Multisampled targets for the target's size (the passed depth is single-sampled
    /// and not used): every view draws into them and resolves into `target`.
    fn msaa_for(
        &self,
        graphics: &Gpu,
        target: &wgpu::TextureView,
    ) -> std::cell::Ref<'_, Option<(wgpu::Extent3d, wgpu::TextureView, wgpu::TextureView)>> {
        let size = target.texture().size();
        let mut msaa = self.msaa.borrow_mut();
        if msaa.as_ref().is_none_or(|(s, _, _)| *s != size) {
            let make = |format, label| {
                graphics
                    .device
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
        drop(msaa);
        self.msaa.borrow()
    }

    /// Fills `rect` of the target (x, y, width, height in pixels) with `color` at the far
    /// depth; `clear` clears the whole target to the background first. A layout page is
    /// drawn with it ([`crate::page_view`]).
    pub fn fill_rect(
        &self,
        graphics: &Gpu,
        rect: [f64; 4],
        color: [f64; 4],
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        clear: bool,
    ) {
        let msaa = self.msaa_for(graphics, target);
        let (_, msaa_color, msaa_depth) = msaa.as_ref().expect("made above");
        let (view, resolve_target, depth) = if SAMPLES > 1 {
            (msaa_color, Some(target), msaa_depth)
        } else {
            (target, None, depth)
        };
        let of = |[r, g, b, a]: [f64; 4]| wgpu::Color { r, g, b, a };
        let mut enc = graphics.device.create_command_encoder(&Default::default());
        {
            let [back, fill] = [of(self.encoded(background())), of(self.encoded(color))];
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("page fill"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: match clear {
                            true => wgpu::LoadOp::Clear(back),
                            false => wgpu::LoadOp::Load,
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: match clear {
                            true => wgpu::LoadOp::Clear(1.0),
                            false => wgpu::LoadOp::Load,
                        },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let [x, y, w, h] = rect;
            pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
            pass.set_scissor_rect(x as u32, y as u32, w as u32, h as u32);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.set_pipeline(&self.pane_clear);
            pass.set_blend_constant(fill);
            pass.draw(0..3, 0..1);
        }
        graphics.queue.submit([enc.finish()]);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_view_in(
        &self,
        graphics: &Gpu,
        cam: &Camera,
        pane: PaneMode,
        grid_settings: GridSettings,
        masks: Option<&text_mask::PaneMasks>,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        clear: bool,
        clear_rect: bool,
    ) {
        let _t = crate::perf::span("view");
        // The background, the grid and the ground are the pane's; the objects draw part
        // by part, each in its own mode.
        let mode = pane.mode;
        let parts = self.own_modes.parts(pane);
        self.views_drawn.set(self.views_drawn.get() + 1);
        let o = self.origin;
        let shift = [
            1.0, 0.0, 0.0, o[0], 0.0, 1.0, 0.0, o[1], 0.0, 0.0, 1.0, o[2], 0.0, 0.0, 0.0, 1.0,
        ];
        let mut m: M4 = mul(&cam.view_projection(), &shift);
        let window = self.window.get();
        for (row, [scale, offset]) in window.iter().flat_map(|w| w.clip).enumerate() {
            for c in 0..4 {
                m[row * 4 + c] = m[row * 4 + c] * scale + m[12 + c] * offset;
            }
        }
        // Where the view is drawn.
        let [x0, y0, width, height] =
            window.map_or([cam.x0, cam.y0, cam.width, cam.height], |w| w.rect);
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
        let style = mode.line_style();
        let colours = |style: Option<LineStyle>| {
            style.map_or(([0.0; 4], [0.0; 4]), |s| {
                (
                    [s.paint[0], s.paint[1], s.paint[2], s.grain],
                    [s.ink[0], s.ink[1], s.ink[2], 1.0],
                )
            })
        };
        let (paint, ink) = colours(style);
        // Only over the theme background: not a mode's own white or paper, nor a
        // capture's transparent one.
        let gradient = self.gradient.get().filter(|_| {
            mode != Mode::Rendered
                && !style.is_some_and(|s| s.paper)
                && self.backdrop.get().is_none()
        });
        let [top, bottom] = gradient.unwrap_or_default();
        let u = Uniforms {
            paint,
            ink,
            view_proj: cols,
            light: [
                (d[0] / n) as f32,
                (d[1] / n) as f32,
                (d[2] / n) as f32,
                if self.format.is_srgb() { 0.0 } else { 1.0 },
            ],
            viewport: [
                width as f32,
                height as f32,
                0.5 * WIRE_WIDTH_PX,
                cam.pixels_per_unit() as f32,
            ],
            vx: {
                let [x, _, _] = cam.view_axes();
                [
                    x[0] as f32,
                    x[1] as f32,
                    x[2] as f32,
                    if self.flat_shade.get() { 1.0 } else { 0.0 },
                ]
            },
            vy: {
                let [_, y, _] = cam.view_axes();
                [y[0] as f32, y[1] as f32, y[2] as f32, 0.0]
            },
            vz: {
                let [_, _, z] = cam.view_axes();
                [z[0] as f32, z[1] as f32, z[2] as f32, 0.0]
            },
            eye: [
                (e[0] - o[0]) as f32,
                (e[1] - o[1]) as f32,
                (e[2] - o[2]) as f32,
                if cam.parallel { 0.0 } else { 1.0 },
            ],
            model: IDENTITY_COLS,
            normal_model: IDENTITY_COLS,
            clip: [[0.0; 4]; MAX_CLIPS],
            counts: [0.0; 4],
            lpos: [[0.0; 4]; MAX_LIGHTS],
            ldir: [[0.0; 4]; MAX_LIGHTS],
            lcol: [[0.0; 4]; MAX_LIGHTS],
            dash: self.dash_table,
            grad_top: [top[0], top[1], top[2], cam.y0 as f32],
            grad_bottom: [bottom[0], bottom[1], bottom[2], cam.height as f32],
            wire: theme_f32("WIRE"),
        };
        let mut u = u;
        self.fill_extras(&mut u, o, cam);
        // The view's uniforms, and the moved preview's (the same view under its model matrix).
        let moved = match (&self.preview_model, &self.preview) {
            (Some(m), Some(_)) => {
                let (model, normal_model) = shifted_model(m, o);
                Some(Uniforms {
                    model,
                    normal_model,
                    ..u
                })
            }
            _ => None,
        };
        let writes =
            std::iter::once((&self.uniforms, u)).chain(moved.map(|m| (&self.preview_uniforms, m)));
        for (buffer, value) in writes {
            graphics
                .queue
                .write_buffer(buffer, 0, bytemuck::bytes_of(&value));
        }
        for (m, buffer, _) in &self.styles {
            if parts[1..].iter().any(|p| p.mode == *m) {
                let (paint, ink) = colours(m.line_style());
                let own = Uniforms { paint, ink, ..u };
                graphics
                    .queue
                    .write_buffer(buffer, 0, bytemuck::bytes_of(&own));
            }
        }
        let bind_of = |m: Mode| match self.styles.iter().find(|s| s.0 == m && m != mode) {
            Some((_, _, bind)) => bind,
            None => &self.bind,
        };
        if let Some(m) = &self.moving {
            let (model, normal_model) = shifted_model(m, o);
            let moved = Uniforms {
                model,
                normal_model,
                ..u
            };
            graphics
                .queue
                .write_buffer(&self.preview_uniforms, 0, bytemuck::bytes_of(&moved));
            // The moved wires are 1 physical px (the overlay band they replace).
            let mut thin = moved;
            thin.viewport[2] = 0.5;
            graphics
                .queue
                .write_buffer(&self.moved_uniforms, 0, bytemuck::bytes_of(&thin));
        }
        // A Gumball move drag: the selection's faces (after the split) draw moved only.
        let still = if self.moving.is_some() {
            self.shaded_split
        } else {
            u32::MAX
        };
        // Transparent faces back to front from this view's eye (shifted coordinates), each
        // with the part that draws it; then the see-through faces a line mode paints.
        let sees_through = |m: Mode| matches!(m, Mode::Ghosted | Mode::XRay);
        let blends = |m: Mode| {
            sees_through(m) || matches!(m, Mode::Shaded | Mode::Rendered | Mode::Monochrome)
        };
        let glass_buffer = if parts.len() > 1 || sees_through(mode) {
            &self.ghost_buffer
        } else {
            &self.glass_buffer
        };
        let mut glass: Vec<(usize, std::ops::Range<u32>)> = Vec::new();
        let mut painted: Vec<(usize, std::ops::Range<u32>)> = Vec::new();
        if let Some(b) = glass_buffer {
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
            // MEASURED ui.py set_display_mode (Ghosted): `show_xray`, every face at
            // `xray_alpha` 0.5. OURS: faces blend back to front (sorted per view) and keep
            // their own lower alpha.
            let faded = |part: usize, t: &[Vertex; 3]| {
                let alpha = match parts[part].mode {
                    Mode::XRay => XRAY_ALPHA,
                    Mode::Ghosted => GHOSTED_ALPHA,
                    _ => return *t,
                };
                t.map(|mut v| {
                    v.color[3] = v.color[3].min(alpha);
                    v
                })
            };
            let part_of = |owner: Option<u32>| match owner {
                Some(o) => parts.iter().position(|p| p.has(o)).unwrap_or(0),
                None => 0,
            };
            let mut sorted: Vec<(usize, [Vertex; 3])> = Vec::new();
            let mut lines: Vec<(usize, [Vertex; 3])> = Vec::new();
            for (k, t) in self.glass_tris.iter().enumerate() {
                let part = part_of(self.owner_runs.glass.get(k).copied());
                if blends(parts[part].mode) {
                    sorted.push((part, faded(part, t)));
                } else if parts[part].mode.line_style().is_some() {
                    lines.push((part, *t));
                }
            }
            let last = still.min(self.opaque_tris.len() as u32 * 3);
            for (part, p) in parts.iter().enumerate() {
                if sees_through(p.mode) {
                    for r in self.part_ranges(&self.owner_runs.faces, p, 0..last, 1) {
                        let tris = &self.opaque_tris[r.start as usize / 3..r.end as usize / 3];
                        sorted.extend(tris.iter().map(|t| (part, faded(part, t))));
                    }
                }
            }
            sorted.sort_by(|a, b| far(&b.1).total_cmp(&far(&a.1)));
            lines.sort_by_key(|t| t.0);
            let mut vertices: Vec<[Vertex; 3]> = Vec::with_capacity(sorted.len() + lines.len());
            for (list, runs) in [(sorted, &mut glass), (lines, &mut painted)] {
                for (part, t) in list {
                    let at = vertices.len() as u32 * 3;
                    match runs.last_mut() {
                        Some((p, r)) if *p == part => r.end = at + 3,
                        _ => runs.push((part, at..at + 3)),
                    }
                    vertices.push(t);
                }
            }
            if !vertices.is_empty() {
                graphics
                    .queue
                    .write_buffer(b, 0, bytemuck::cast_slice(&vertices));
            }
        }
        let msaa = self.msaa_for(graphics, target);
        let (_, msaa_color, msaa_depth) = msaa.as_ref().expect("made above");
        // Single-sampled (SAMPLES = 1): straight into the target and its depth.
        let (color_view, resolve, depth_view) = if SAMPLES > 1 {
            (msaa_color, Some(target), msaa_depth)
        } else {
            (target, None, depth)
        };
        // This view's silhouettes (facing flips) and creases, for its line modes.
        let mut outline: Vec<std::ops::Range<u32>> = vec![0..0; parts.len()];
        let lined = parts.iter().any(|p| p.mode.line_style().is_some());
        match &self.outline_buffer {
            Some(b) if lined => {
                let eye = [
                    (e[0] - o[0]) as f32,
                    (e[1] - o[1]) as f32,
                    (e[2] - o[2]) as f32,
                ];
                let f = cam.forward().map(|v| v as f32);
                let facing = |n: [f32; 3], c: [f32; 3]| -> f32 {
                    let d = if cam.parallel {
                        f
                    } else {
                        [c[0] - eye[0], c[1] - eye[1], c[2] - eye[2]]
                    };
                    n[0] * d[0] + n[1] * d[1] + n[2] * d[2]
                };
                let ink = |v: &mut Vec<Vertex>, g: &OutlineEdge, silhouette: bool| {
                    // A coarse mesh's silhouette edge runs diagonally in depth under the
                    // faces beside it: lift it toward the eye by the size of its
                    // triangles so the faces do not hide it.
                    let c = g.centres;
                    let lift = (0..3)
                        .map(|k| (c[0][k] - c[1][k]).powi(2))
                        .sum::<f32>()
                        .sqrt();
                    for p in g.ends {
                        let d = if cam.parallel {
                            f.map(|v| -v)
                        } else {
                            let d = [eye[0] - p[0], eye[1] - p[1], eye[2] - p[2]];
                            let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-12);
                            d.map(|v| v / l)
                        };
                        // A depth picture shows where the edge is, not the lift.
                        let lift = if silhouette && !self.z_buffer.get() {
                            lift
                        } else {
                            0.0
                        };
                        v.push(Vertex {
                            pos: [0, 1, 2].map(|k| p[k] + d[k] * lift),
                            normal: [0.0; 3],
                            color: [0.0, 0.0, 0.0, 1.0],
                            render: [0, 0, 0, 255],
                            exempt: 0,
                        });
                    }
                };
                // The creases (few; lifted where they are silhouettes too), then the rims'
                // silhouettes, searched cluster by cluster (OURS, #1599: every display
                // edge was tested each frame -- MEASURED 200 filleted boxes, 0.84
                // million edges a frame).
                let mut v = Vec::new();
                let (mut searched, mut tested) = (0, 0);
                for (k, p) in parts.iter().enumerate() {
                    if p.mode.line_style().is_none() {
                        continue;
                    }
                    let start = v.len() as u32;
                    let creases = match p.keep {
                        None => self.line_creases(),
                        Some(_) => std::sync::Arc::new(self.outline_cache.part_creases(p)),
                    };
                    for g in creases.iter() {
                        let silhouette = facing(g.normals[0], g.centres[0])
                            * facing(g.normals[1], g.centres[1])
                            < 0.0;
                        ink(&mut v, g, silhouette);
                    }
                    for r in self.outline_cache.part_rims(p, |_| true) {
                        searched += r.edges.len();
                        tested += for_each_rim_silhouette(
                            &r.edges,
                            &r.planes,
                            &r.clusters,
                            eye,
                            f,
                            cam.parallel,
                            |g| ink(&mut v, g, true),
                        );
                    }
                    outline[k] = start..v.len() as u32;
                }
                self.silhouette_edges
                    .set(self.silhouette_edges.get() + searched as u64);
                self.silhouette_tested
                    .set(self.silhouette_tested.get() + tested as u64);
                graphics.queue.write_buffer(b, 0, bytemuck::cast_slice(&v));
            }
            _ => {}
        }
        // MEASURED (parity pair shade/kinds/02-wireframe): today's Wireframe outlines a
        // curved solid by its view silhouette (a sphere's circle, a torus' rims, a cone's
        // sides); real edges are wires already, so only smooth (non-crease) silhouettes.
        // Reused while this pane's eye, direction and the outline data stay the same
        // (a drag in one pane, a Gumball drag or an idle redraw rebuilds nothing).
        let silhouettes: Vec<(bool, Option<Buffer>)> = RimPass::of(&parts)
            .iter()
            .map(|pass| {
                // ShowZBuffer: at their own depth, without the selection's lift, so not
                // the kept ones.
                if self.z_buffer.get() {
                    let built = self.silhouette_groups_for(pass).and_then(|mut groups| {
                        groups.iter_mut().for_each(|g| g.4 = false);
                        let (eye, f) = self.silhouette_eye(cam);
                        Self::upload(
                            graphics,
                            &silhouette_vertices(&groups, eye, f, cam.parallel),
                        )
                    });
                    return (pass.through, built);
                }
                let (key, sig) = self.silhouette_slot(cam, pane, pass);
                let buffer = self.cached_silhouette(&key, &sig).unwrap_or_else(|| {
                    let built = self.silhouette_groups_for(pass).and_then(|groups| {
                        let (eye, f) = self.silhouette_eye(cam);
                        let (v, tested) = silhouette_scan(&groups, eye, f, cam.parallel);
                        self.silhouette_tested
                            .set(self.silhouette_tested.get() + tested as u64);
                        Self::upload(graphics, &v)
                    });
                    self.store_silhouette(key, sig, built.clone());
                    built
                });
                (pass.through, buffer)
            })
            .collect();
        let view = [x0 as f32, y0 as f32, width as f32, height as f32];
        // MEASURED ui.py `grid_shown_in`: no grid in a Rendered pane. OURS: none on
        // a paper line mode either.
        let backdrop = self.backdrop.get();
        let grid =
            (mode != Mode::Rendered && !style.is_some_and(|s| s.paper) && backdrop.is_none())
                .then(|| self.write_grid(graphics, cam, cols, grid_settings, gradient))
                .flatten();
        let mut enc = graphics.device.create_command_encoder(&Default::default());
        {
            let [r, g, b, a] = match (backdrop, window) {
                (Some(grey), _) => [grey, grey, grey, 1.0],
                (None, Some(_)) => self.encoded(paper()),
                (None, None) => self.encoded(background()),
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
            pass.set_viewport(view[0], view[1], view[2], view[3], 0.0, 1.0);
            let (sx, sy) = (x0.max(0.0) as u32, y0.max(0.0) as u32);
            pass.set_scissor_rect(sx, sy, (width as u32).max(1), (height as u32).max(1));
            pass.set_bind_group(0, &self.bind, &[]);
            if clear_rect {
                pass.set_pipeline(&self.pane_clear);
                pass.set_blend_constant(wgpu::Color { r, g, b, a });
                pass.draw(0..3, 0..1);
            }
            if gradient.is_some() {
                pass.set_pipeline(&self.gradient_fill);
                pass.draw(0..3, 0..1);
            }
            // A Rendered pane paints its own white background over the clear colour.
            if mode == Mode::Rendered && backdrop.is_none() {
                pass.set_pipeline(&self.fill);
                pass.draw(0..3, 0..1);
            }
            if style.is_some_and(|s| s.paper) && backdrop.is_none() {
                pass.set_pipeline(&self.paint_fill);
                pass.draw(0..3, 0..1);
            }
            let filled = |m: Mode| match m {
                Mode::Technical | Mode::Pen | Mode::Artistic => Some(&self.paint_faces),
                Mode::Shaded => Some(&self.lit),
                Mode::Rendered => Some(&self.white),
                Mode::Monochrome => Some(&self.mono),
                Mode::Wireframe | Mode::Ghosted | Mode::XRay => None,
            };
            if let Some(s) = &self.shaded {
                let split = self.shaded_split.min(s.count);
                let faces = |pass: &mut wgpu::RenderPass<'_>, range: std::ops::Range<u32>| {
                    for p in &parts {
                        let Some(pipeline) = filled(p.mode) else {
                            continue;
                        };
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(0, bind_of(p.mode), &[]);
                        pass.set_vertex_buffer(0, s.buffer.slice(..));
                        for r in self.part_ranges(&self.owner_runs.faces, p, range.clone(), 1) {
                            draw_ordered(pass, view, s, r);
                        }
                    }
                    pass.set_bind_group(0, &self.bind, &[]);
                };
                // MEASURED (parity transform/mirror_mouse/02): today shows a selected
                // object's edges THROUGH other objects in front of it, dimmed. The
                // others' faces first, then those edges where they are hidden (depth
                // Greater), then the selected faces (their own back edges stay hidden).
                // ShadeSelected, reference help: "in any shaded kind of display mode,
                // objects will only be shaded when they are selected" -- the unselected
                // faces (the buffer before the split) are skipped; their wires remain.
                if !self.shade_selected.get() {
                    faces(&mut pass, 0..split);
                }
                let marks = |p: &&ModePart| matches!(p.mode, Mode::Shaded | Mode::Monochrome);
                let marked: Vec<&ModePart> = parts.iter().filter(marks).collect();
                if self.moving.is_none() {
                    if let (Some(h), false) = (&self.hidden_selected, marked.is_empty()) {
                        let runs = &self.owner_runs.hidden_selected;
                        pass.set_pipeline(&self.lines_hidden);
                        pass.set_vertex_buffer(0, h.buffer.slice(..));
                        for p in marked {
                            for r in self.part_ranges(runs, p, 0..h.count, 1) {
                                pass.draw(r, 0..1);
                            }
                        }
                        pass.set_pipeline(&self.hidden_resolve);
                        pass.draw(0..3, 0..1);
                    }
                    faces(&mut pass, split..s.count);
                }
                // ShadeSelected (#1796): only the selection's faces (the buffer after the
                // split), lit; the rest stays wireframe.
                if mode == Mode::Wireframe && self.shade_selected.get() && self.moving.is_none() {
                    pass.set_pipeline(&self.lit);
                    pass.set_vertex_buffer(0, s.buffer.slice(..));
                    draw_ordered(&mut pass, view, s, split..s.count);
                }
            }
            // MEASURED ground shadow: Rendered only, visible from above the shared
            // world ground plane; alpha blended and depth-tested, never depth-writing.
            if mode == Mode::Rendered {
                // Hulls on the display worker: the last shadow stays until they return.
                if !self.caches_away && self.shadow_dirty.replace(false) {
                    let batch = self.hull_cache.last();
                    let o = self.shadow_origin;
                    *self.shadow.borrow_mut() = batch.positions.first().and_then(|p| {
                        let vertices: Vec<_> = batch
                            .positions
                            .iter()
                            .zip(&batch.alphas)
                            .map(|(p, a)| Vertex {
                                pos: f32v(*p, o),
                                normal: [0., 0., 1.],
                                color: [0., 0., 0., *a as f32],
                                render: [0; 4],
                                exempt: 0,
                            })
                            .collect();
                        Self::upload(graphics, &vertices)
                            .map(|buffer| (p[2], buffer, self.hull_cache.runs().to_vec()))
                    });
                }
                if let Some((z, buffer, runs)) = &*self.shadow.borrow() {
                    let visible = narwhal_pure_core::ground_shadow::visible_from(
                        *z,
                        (!cam.parallel).then_some(cam.eye()[2]),
                        // The legacy helper takes target-to-eye, not camera forward.
                        cam.parallel.then_some(-cam.forward()[2]),
                    ) == Some(true);
                    if visible {
                        pass.set_pipeline(&self.shadow_pipeline);
                        pass.set_vertex_buffer(0, buffer.buffer.slice(..));
                        // An object drawn in another mode of its own casts none.
                        for r in self.part_ranges(runs, &parts[0], 0..buffer.count, 1) {
                            pass.draw(r, 0..1);
                        }
                    }
                }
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
            // MEASURED (parity display_modes/04-ghosted): today's Ghosted shows the hidden
            // edges THROUGH the translucent faces, dimmed by them; the visible edges are
            // drawn at full strength after the faces (below).
            if let Some(p) = parts.iter().find(|p| p.mode == Mode::Ghosted) {
                if let Some(b) = &self.wires {
                    pass.set_pipeline(&self.lines_through);
                    self.draw_wires(&mut pass, view, b, p);
                }
            }
            for (part, r) in glass {
                let b = glass_buffer.as_ref().expect("filled above");
                let mode = parts[part].mode;
                pass.set_pipeline(if mode == Mode::Rendered {
                    &self.white_glass
                } else if mode == Mode::Monochrome {
                    &self.mono_glass
                } else if matches!(mode, Mode::XRay | Mode::Ghosted) {
                    // MEASURED (parity display_modes/04-ghosted): today's Ghosted faces hide
                    // the grid behind them, so they write depth like X-Ray's.
                    &self.xray_glass
                } else {
                    &self.glass
                });
                pass.set_vertex_buffer(0, b.slice(..));
                pass.draw(r, 0..1);
            }
            // Line modes: see-through faces are painted too (hidden lines stay hidden),
            // then every line in ink at each pixel offset.
            for (k, p) in parts.iter().enumerate() {
                let Some(st) = p.mode.line_style() else {
                    continue;
                };
                pass.set_bind_group(0, bind_of(p.mode), &[]);
                for (_, r) in painted.iter().filter(|(part, _)| *part == k) {
                    let b = glass_buffer.as_ref().expect("filled above");
                    pass.set_pipeline(&self.paint_faces);
                    pass.set_vertex_buffer(0, b.slice(..));
                    pass.draw(r.clone(), 0..1);
                }
                pass.set_pipeline(&self.ink);
                let [x, y, w, h] = view;
                for &(dx, dy) in st.offsets {
                    pass.set_viewport(x + dx, y + dy, w, h, 0.0, 1.0);
                    if let Some(b) = &self.wires_ink {
                        pass.set_vertex_buffer(0, b.buffer.slice(..));
                        for r in self.part_ranges(&self.owner_runs.wires, p, 0..b.count, 3) {
                            draw_ordered(&mut pass, [x + dx, y + dy, w, h], b, r);
                        }
                    }
                    if let (Some(b), false) = (&self.outline_buffer, outline[k].is_empty()) {
                        pass.set_vertex_buffer(0, b.slice(..));
                        pass.draw(outline[k].clone(), 0..1);
                    }
                }
                pass.set_viewport(x, y, w, h, 0.0, 1.0);
                pass.set_bind_group(0, &self.bind, &[]);
            }
            // A moved selection's faces draw as this pane's mode draws faces (none in
            // Wireframe or a line mode, where its moved wires show it); a construction
            // ghost (an extrusion's sides) stays shaded in every mode.
            if let Some(b) = &self.preview {
                let whole = [ModePart {
                    mode: Mode::Shaded,
                    keep: None,
                    rest: true,
                }];
                let ghost = !self.preview_is_object;
                for p in if ghost { &whole[..] } else { &parts[..] } {
                    let faces = drag_faces(p.mode);
                    if faces == DragFaces::None {
                        continue;
                    }
                    if self.preview_model.is_some() {
                        pass.set_pipeline(self.model_pipeline(faces));
                        pass.set_bind_group(0, &self.preview_bind, &[]);
                    } else if faces == DragFaces::Monochrome {
                        pass.set_pipeline(&self.mono);
                    } else {
                        pass.set_pipeline(&self.lit);
                    }
                    pass.set_vertex_buffer(0, b.buffer.slice(..));
                    for r in self.part_ranges(&self.preview_runs, p, 0..b.count, 1) {
                        pass.draw(r, 0..1);
                    }
                    pass.set_bind_group(0, &self.bind, &[]);
                }
            }
            // A Gumball move drag: the selection's own faces under the drag matrix.
            if let (Some(_), Some(s)) = (&self.moving, &self.shaded) {
                for p in &parts {
                    let faces = drag_faces(p.mode);
                    if faces == DragFaces::None {
                        continue;
                    }
                    pass.set_pipeline(self.model_pipeline(faces));
                    pass.set_bind_group(0, &self.preview_bind, &[]);
                    pass.set_vertex_buffer(0, s.buffer.slice(..));
                    let moved = self.shaded_split.min(s.count)..s.count;
                    for r in self.part_ranges(&self.owner_runs.faces, p, moved, 1) {
                        pass.draw(r, 0..1);
                    }
                    pass.set_bind_group(0, &self.bind, &[]);
                }
            }
            // NEW X-Ray: every edge and curve shows through every face (Ghosted: only the
            // visible ones here; its hidden ones were drawn under the faces).
            for p in &parts {
                let wires = match p.mode {
                    Mode::Shaded | Mode::Ghosted | Mode::XRay | Mode::Monochrome => &self.wires,
                    Mode::Technical | Mode::Pen | Mode::Artistic => &None,
                    Mode::Wireframe => &self.wires_wireframe,
                    Mode::Rendered => &self.wires_rendered,
                };
                pass.set_pipeline(match p.mode {
                    Mode::XRay => &self.lines_through,
                    Mode::Monochrome => &self.lines_mono,
                    _ => &self.lines,
                });
                if let Some(b) = wires {
                    self.draw_wires(&mut pass, view, b, p);
                }
            }
            for (through, b) in &silhouettes {
                let Some(b) = b else {
                    continue;
                };
                pass.set_pipeline(if *through {
                    &self.lines_through
                } else {
                    &self.lines
                });
                pass.set_vertex_buffer(0, b.buffer.slice(..));
                pass.draw(0..b.count, 0..1);
            }
            // MEASURED ui.py grid draw handler: the grid draws AFTER the scene, depth-tested
            // (LESS_EQUAL, no depth write) so objects in front hide it, and see-through
            // (ALWAYS) only in a Wireframe view.
            if let Some((passes, n)) = grid {
                let see_through = matches!(mode, Mode::Wireframe);
                pass.set_bind_group(0, &self.grid_bind, &[]);
                pass.set_vertex_buffer(0, self.grid_quad.slice(..));
                for (pipeline, _) in self.grid_pipelines[see_through as usize]
                    .iter()
                    .zip(passes)
                    .filter(|(_, on)| *on)
                {
                    pass.set_pipeline(pipeline);
                    pass.draw(0..n, 0..1);
                }
            }
            if let Some(m) = masks {
                pass.set_bind_group(0, &self.bind, &[]);
                self.draw_text_masks(&mut pass, view, style, m);
            }
            if let Some((_, buffer, bind)) = &self.picture_preview {
                pass.set_pipeline(&self.picture_preview_pipeline);
                pass.set_bind_group(0, &self.bind, &[]);
                pass.set_bind_group(1, bind, &[]);
                pass.set_vertex_buffer(0, buffer.buffer.slice(..));
                pass.draw(0..buffer.count, 0..1);
            }
            // The moved wires last, through everything (as the overlay band they replace).
            if let (Some(_), Some(b), true) =
                (&self.moving, &self.moved_wires, self.draw_moved_wires)
            {
                pass.set_pipeline(&self.lines_model);
                pass.set_bind_group(0, &self.moved_bind, &[]);
                pass.set_vertex_buffer(0, b.buffer.slice(..));
                pass.draw(0..b.count, 0..1);
            }
        }
        if self.z_buffer.get() {
            let pane = crate::depth_image::DepthPane {
                rect: [
                    x0.max(0.0) as u32,
                    y0.max(0.0) as u32,
                    (width as u32).max(1),
                    (height as u32).max(1),
                ],
                clip: (!cam.parallel).then(|| cam.clip()),
            };
            self.depth_image
                .get_or_init(|| crate::depth_image::DepthImage::new(graphics, self.format))
                .paint(graphics, &mut enc, pane, color_view, resolve, depth_view);
        }
        graphics.queue.submit([enc.finish()]);
    }

    /// The moved-faces pipeline for `faces` (not [`DragFaces::None`]).
    fn model_pipeline(&self, faces: DragFaces) -> &wgpu::RenderPipeline {
        match faces {
            DragFaces::White => &self.white_model,
            DragFaces::Ghosted => &self.ghosted_model,
            DragFaces::XRay => &self.xray_model,
            DragFaces::Monochrome => &self.mono_model,
            DragFaces::Lit | DragFaces::None => &self.lit_model,
        }
    }

    /// The part's vertices of a buffer that holds `runs` (`per` vertices there for each one
    /// here), inside `range`.
    fn part_ranges(
        &self,
        runs: &[(u32, u32)],
        part: &ModePart,
        range: std::ops::Range<u32>,
        per: u32,
    ) -> Vec<std::ops::Range<u32>> {
        if part.keep.is_none() {
            return vec![range];
        }
        let within = range.start * per..range.end.saturating_mul(per);
        kept_ranges(runs, within, |o| part.has(o))
            .into_iter()
            .map(|r| r.start / per..r.end / per)
            .collect()
    }

    /// The part's wires of a wire buffer; during a Gumball move drag only those of
    /// unselected owners.
    fn draw_wires(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: [f32; 4],
        b: &Buffer,
        p: &ModePart,
    ) {
        pass.set_vertex_buffer(0, b.buffer.slice(..));
        let rendered = p.mode == Mode::Rendered;
        let moving = self.moving.is_some();
        let ranges = match (&p.keep, rendered) {
            (None, _) if !moving => std::iter::once(0..b.count).collect(),
            (None, false) => self.wire_runs.wires.clone(),
            (None, true) => self.wire_runs.rendered.clone(),
            (Some(_), rendered) => {
                let runs = match rendered {
                    true => &self.owner_runs.rendered,
                    false => &self.owner_runs.wires,
                };
                let still =
                    |o: u32| !(moving && self.selected_owner.get(o as usize) == Some(&true));
                kept_ranges(runs, 0..b.count, |o| p.has(o) && still(o))
            }
        };
        for r in ranges {
            draw_ordered(pass, view, b, r.start.min(b.count)..r.end.min(b.count));
        }
    }
}

/// Frees `garbage` on a background thread (one for the process, made on first use), so
/// a large swap does not hold the event loop; dropped here if that thread is gone. OURS.
pub(crate) fn drop_later<T: Send + 'static>(garbage: T) {
    use std::sync::{mpsc, Mutex, OnceLock};
    type Garbage = Box<dyn Send>;
    static BIN: OnceLock<Option<Mutex<mpsc::Sender<Garbage>>>> = OnceLock::new();
    let bin = BIN.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Garbage>();
        std::thread::Builder::new()
            .name("narwhal-drop".into())
            .spawn(move || rx.into_iter().for_each(drop))
            .ok()
            .map(|_| Mutex::new(tx))
    });
    let garbage: Garbage = Box::new(garbage);
    let left = match bin.as_ref().map(|m| m.lock()) {
        Some(Ok(tx)) => tx.send(garbage).err().map(|e| e.0),
        _ => Some(garbage),
    };
    drop(left);
}

/// A display-mesh edge shared by two triangles: a silhouette where one faces the eye
/// and the other does not, a crease where they turn sharply (display only).
#[derive(Clone, Debug, PartialEq)]
struct OutlineEdge {
    ends: [[f32; 3]; 2],
    normals: [[f32; 3]; 2],
    centres: [[f32; 3]; 2],
    crease: bool,
}

impl OutlineEdge {
    /// Whether any view can see this edge as a silhouette: not a crease, and its two
    /// triangles not one plane. Two triangles of one plane face every eye the same way
    /// (`n . (c - eye)` is the same at any point `c` of the plane), so an orbit never
    /// needs to test them: the box faces and planar caps that are most of a solid's
    /// display edges (OURS, #1599). Edge-on, rounding could flip such a pair and draw a
    /// stray diagonal across a planar face; skipping it is the exact answer.
    fn may_flip(&self) -> bool {
        if self.crease {
            return false;
        }
        let [n0, n1] = self.normals;
        if n0 != n1 {
            return true;
        }
        let [c0, c1] = self.centres;
        let d = [c1[0] - c0[0], c1[1] - c0[1], c1[2] - c0[2]];
        let along = n0[0] * d[0] + n0[1] * d[1] + n0[2] * d[2];
        let span = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        along.abs() > FLAT_EDGE_TOLERANCE * span
    }
}

/// OURS: how far (relative to the distance between the two triangles' centres) a
/// triangle's centre may sit off its neighbour's plane and the pair still count as flat.
const FLAT_EDGE_TOLERANCE: f32 = 1e-5;

/// Outline edges searched for silhouettes: the edges, their [`RimPlanes`], their colour,
/// lifted toward the eye; `.2` holds the [`RimCluster`]s the edges are split into.
type SilhouetteGroup<'a> = (
    &'a [OutlineEdge],
    &'a [RimPlanes],
    &'a [RimCluster],
    [f32; 4],
    bool,
);

/// An edge's two triangles as planes `(n, n . c)` (normal, centre): what the per-frame
/// facing test reads, 32 bytes an edge instead of the whole [`OutlineEdge`] (OURS,
/// #1599: an orbiting pane tests every rim edge each frame -- MEASURED 200 filleted
/// boxes, 0.8 million edges -- and the scan was bound by reading them).
type RimPlanes = [[f32; 4]; 2];

/// Rim edges (the ones a view may see as silhouettes) with their [`RimPlanes`], sorted
/// into [`RimCluster`]s of like-facing edges.
#[derive(Clone, Debug, Default, PartialEq)]
struct Rims {
    edges: Vec<OutlineEdge>,
    planes: Vec<RimPlanes>,
    clusters: Vec<RimCluster>,
}

/// Rim edges per [`RimCluster`] at most (OURS).
const RIM_CLUSTER: usize = 128;

/// A run of consecutive rim edges whose triangles' normals lie in one cone and whose
/// centres lie in one ball: a view that sees the whole cone facing it (or the whole cone
/// facing away) from outside the ball can see none of them as a silhouette, so the
/// per-frame search skips all of them with one test (OURS, #1599: MEASURED 200 filleted
/// boxes, ~4,200 rim edges each, searched one by one every orbit frame).
#[derive(Clone, Copy, Debug, PartialEq)]
struct RimCluster {
    /// Edges in the run.
    len: u32,
    /// The cone's unit axis, and the cosine and sine of its half-angle (`cos` below zero
    /// for a cone that bounds nothing: never skipped).
    axis: [f32; 3],
    cos: f32,
    sin: f32,
    /// The ball around every triangle centre of the run.
    centre: [f32; 3],
    radius: f32,
}

fn unit3(v: [f32; 3]) -> Option<[f32; 3]> {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (l > 0.0 && l.is_finite()).then(|| v.map(|c| c / l))
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The cube-map cell (6 faces of 8 x 8) an edge's mean unit normal points into: edges
/// sorted by it run in narrow normal cones.
fn facing_cell(g: &OutlineEdge) -> u32 {
    let (Some(a), Some(b)) = (unit3(g.normals[0]), unit3(g.normals[1])) else {
        return u32::MAX;
    };
    let u = [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
    let k = (0..3)
        .max_by(|&i, &j| u[i].abs().total_cmp(&u[j].abs()))
        .expect("three");
    let m = u[k].abs();
    if m.is_nan() || m <= 0.0 {
        return u32::MAX;
    }
    let q = |c: f32| (((c / m + 1.0) * 4.0) as u32).min(7);
    let (i, j) = ((k + 1) % 3, (k + 2) % 3);
    ((k as u32 * 2 + (u[k] < 0.0) as u32) * 8 + q(u[i])) * 8 + q(u[j])
}

impl RimCluster {
    fn of(edges: &[OutlineEdge]) -> Self {
        let normals: Vec<Option<[f32; 3]>> =
            edges.iter().flat_map(|g| g.normals.map(unit3)).collect();
        let mut sum = [0.0f32; 3];
        for n in normals.iter().flatten() {
            (0..3).for_each(|k| sum[k] += n[k]);
        }
        let axis = unit3(sum).unwrap_or([0.0, 0.0, 1.0]);
        let mut cos = if normals.iter().any(Option::is_none) {
            -1.0
        } else {
            normals
                .iter()
                .flatten()
                .map(|n| dot3(axis, *n))
                .fold(1.0f32, f32::min)
        };
        if cos.is_nan() || cos <= 0.0 {
            cos = -1.0;
        }
        let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for c in edges.iter().flat_map(|g| g.centres) {
            for k in 0..3 {
                lo[k] = lo[k].min(c[k]);
                hi[k] = hi[k].max(c[k]);
            }
        }
        let centre = [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5);
        let radius = edges
            .iter()
            .flat_map(|g| g.centres)
            .map(|c| {
                let d = [0, 1, 2].map(|k| c[k] - centre[k]);
                dot3(d, d).sqrt()
            })
            .fold(0.0f32, f32::max);
        RimCluster {
            len: edges.len() as u32,
            axis,
            cos,
            sin: (1.0 - cos * cos).max(0.0).sqrt(),
            centre,
            // Rounding of the bound itself: a hair wider.
            radius: radius * (1.0 + 1e-4) + 1e-6,
        }
    }

    /// Whether a view (from `eye`, or along `f` when `parallel`) sees every triangle of
    /// the run facing the same way, so none of its edges can be a silhouette. Exact
    /// bounds with a margin above the facing test's rounding: it never skips an edge the
    /// one-by-one test finds.
    fn hides_silhouettes(&self, eye: [f32; 3], f: [f32; 3], parallel: bool) -> bool {
        if self.cos < 0.0 {
            return false;
        }
        let (v, reach, margin) = if parallel {
            (f, 0.0, 1e-4)
        } else {
            let v = [0, 1, 2].map(|k| self.centre[k] - eye[k]);
            let scale = dot3(eye, eye).sqrt() + dot3(self.centre, self.centre).sqrt();
            (v, self.radius, 1e-4 * (scale + self.radius) + 1e-6)
        };
        let dist = dot3(v, v).sqrt();
        if dist.is_nan() || dist <= reach {
            return false;
        }
        // n . v over the cone, for unit n: between |v| cos(a + t) and |v| cos(a - t).
        let ca = (dot3(self.axis, v) / dist).clamp(-1.0, 1.0);
        let sa = (1.0 - ca * ca).max(0.0).sqrt();
        let upper = if ca >= self.cos {
            1.0
        } else {
            ca * self.cos + sa * self.sin
        };
        let lower = if ca <= -self.cos {
            -1.0
        } else {
            ca * self.cos - sa * self.sin
        };
        // n . (c - eye) = n . v + n . (c - centre), the last within the ball's radius.
        dist * lower - reach > margin || dist * upper + reach < -margin
    }
}

impl Rims {
    /// The edges of `edges` that [`OutlineEdge::may_flip`], sorted (stably) by
    /// [`facing_cell`] and split into [`RimCluster`]s.
    fn new(edges: impl IntoIterator<Item = OutlineEdge>) -> Self {
        let mut keyed: Vec<_> = edges
            .into_iter()
            .filter(OutlineEdge::may_flip)
            .map(|g| (facing_cell(&g), g))
            .collect();
        keyed.sort_by_key(|(k, _)| *k);
        let mut clusters = Vec::new();
        let mut start = 0;
        while start < keyed.len() {
            let cell = keyed[start].0;
            let run = keyed[start..]
                .iter()
                .take(RIM_CLUSTER)
                .take_while(|(k, _)| *k == cell)
                .count();
            let part: Vec<OutlineEdge> = keyed[start..start + run]
                .iter()
                .map(|(_, g)| g.clone())
                .collect();
            clusters.push(RimCluster::of(&part));
            start += run;
        }
        let edges: Vec<_> = keyed.into_iter().map(|(_, g)| g).collect();
        let planes = edges
            .iter()
            .map(|g| {
                [0, 1].map(|s| {
                    let (n, c) = (g.normals[s], g.centres[s]);
                    [n[0], n[1], n[2], n[0] * c[0] + n[1] * c[1] + n[2] * c[2]]
                })
            })
            .collect();
        Rims {
            edges,
            planes,
            clusters,
        }
    }

    fn group(&self, color: [f32; 4], lift: bool) -> SilhouetteGroup<'_> {
        (&self.edges, &self.planes, &self.clusters, color, lift)
    }
}

/// A pane's silhouette cache slot, and what its silhouettes depend on, for scene
/// `origin`, outline `generation` and a running Gumball move (`moving`).
fn pane_slot(
    cam: &Camera,
    PaneMode { mode, view }: PaneMode,
    pass: &RimPass,
    origin: P3,
    generation: u64,
    moving: bool,
) -> (SilhouetteKey, SilhouetteSig) {
    let (e, o) = (cam.eye(), origin);
    (
        SilhouetteKey {
            view,
            through: pass.through,
            rect: [cam.x0, cam.y0, cam.width, cam.height].map(|v| v.to_bits()),
            mode: mode as u8,
        },
        SilhouetteSig {
            eye: [e[0] - o[0], e[1] - o[1], e[2] - o[2]].map(|v| (v as f32).to_bits()),
            forward: cam.forward().map(|v| (v as f32).to_bits()),
            parallel: cam.parallel,
            generation,
            moving,
        },
    )
}

/// A pane's silhouettes built with an upload, for the panes it was begun with.
struct PaneSilhouette {
    key: SilhouetteKey,
    /// The signature, its generation to be set when committed.
    sig: SilhouetteSig,
    vertices: Option<Vec<LineVertex>>,
    /// Made on the worker's device (else from `vertices` when committed).
    buffer: Option<Option<Buffer>>,
}

/// The silhouettes of every pane in `panes`, as each pane would build them once the
/// upload (its `outline`, `selected` outline and `origin`) is committed, built side by
/// side on threads. OURS: the frame an upload lands then rebuilds none (MEASURED 1000
/// selected solids: 4-8 ms a pane on the event loop, four panes in a row).
fn pane_silhouettes(
    panes: &[(Camera, PaneMode)],
    own_modes: &OwnModes,
    origin: P3,
    outline: &OutlineCache,
    selected: &[SelectedOutline],
    moving: bool,
    selected_owner: &[bool],
) -> Vec<PaneSilhouette> {
    let mut jobs: Vec<(SilhouetteKey, SilhouetteSig, &Camera, RimPass)> = Vec::new();
    for (cam, mode) in panes {
        for pass in RimPass::of(&own_modes.parts(*mode)) {
            let (key, sig) = pane_slot(cam, *mode, &pass, origin, 0, moving);
            if !jobs.iter().any(|j| j.0 == key) {
                jobs.push((key, sig, cam, pass));
            }
        }
    }
    let built: Vec<Option<Vec<LineVertex>>> = std::thread::scope(|s| {
        let handles: Vec<_> = jobs
            .iter()
            .map(|(_, _, cam, pass)| {
                s.spawn(move || {
                    shows_silhouettes(outline, selected, moving, pass).then(|| {
                        let e = cam.eye();
                        silhouette_vertices(
                            &silhouette_groups_of(outline, selected, moving, pass, selected_owner),
                            [0, 1, 2].map(|k| (e[k] - origin[k]) as f32),
                            cam.forward().map(|v| v as f32),
                            cam.parallel,
                        )
                    })
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("silhouette thread"))
            .collect()
    });
    jobs.into_iter()
        .zip(built)
        .map(|((key, sig, ..), vertices)| PaneSilhouette {
            key,
            sig,
            vertices,
            buffer: None,
        })
        .collect()
}

/// The silhouettes a view draws at one go: Wireframe's outlines, and the selection's rims,
/// X-Ray's apart (they show through every face, as its edges do).
#[derive(Clone, Debug, Default)]
struct RimPass {
    /// Not depth-tested.
    through: bool,
    /// The objects drawn in Wireframe, if any.
    wireframe: Option<ModePart>,
    /// The objects drawn in X-Ray: their rims belong to the pass `through`, all others
    /// to the other one (None: every rim to this pass).
    xray: Option<ModePart>,
}

impl RimPass {
    fn of(parts: &[ModePart]) -> Vec<RimPass> {
        let part = |mode: Mode| parts.iter().find(|p| p.mode == mode).cloned();
        let (wireframe, xray) = (part(Mode::Wireframe), part(Mode::XRay));
        match xray {
            Some(_) if parts.len() == 1 => vec![RimPass {
                through: true,
                ..Default::default()
            }],
            Some(_) => vec![
                RimPass {
                    through: false,
                    wireframe,
                    xray: xray.clone(),
                },
                RimPass {
                    through: true,
                    wireframe: None,
                    xray,
                },
            ],
            None => vec![RimPass {
                through: false,
                wireframe,
                xray,
            }],
        }
    }

    fn has_rim(&self, owner: u32) -> bool {
        (self.xray.as_ref()).is_none_or(|p| p.has(owner) == self.through)
    }
}

/// Whether a pane shows silhouettes: Wireframe's of every outline, else the selection's
/// (none while a Gumball move draws the selection moved).
fn shows_silhouettes(
    outline: &OutlineCache,
    selected: &[SelectedOutline],
    moving: bool,
    pass: &RimPass,
) -> bool {
    (pass.wireframe.is_some() && outline.len() > 0) || (!selected.is_empty() && !moving)
}

/// The outline edges a pane searches for silhouettes ([`shows_silhouettes`]).
fn silhouette_groups_of<'a>(
    outline: &'a OutlineCache,
    selected: &'a [SelectedOutline],
    moving: bool,
    pass: &RimPass,
    selected_owner: &[bool],
) -> Vec<SilhouetteGroup<'a>> {
    let mut groups = Vec::new();
    if let Some(part) = &pass.wireframe {
        // While a Gumball move draws the selection moved, its outline would stay
        // behind at the old place: the moving objects' silhouettes are left out (their
        // moved wires show them), as the selected silhouettes are. OURS (owner report).
        let moved = |o: u32| moving && selected_owner.get(o as usize).copied().unwrap_or(false);
        for r in outline.part_rims(part, |o| !moved(o)) {
            groups.push(r.group(WIREFRAME_SILHOUETTE, false));
        }
    }
    let shown = if moving { &[][..] } else { selected };
    for e in shown.iter().filter(|e| pass.has_rim(e.owner())) {
        groups.push(match e {
            SelectedOutline::Cached(o, c) => match outline.owners.get(o) {
                Some(w) => w.rims.group(*c, true),
                None => (&[][..], &[][..], &[][..], *c, true),
            },
            SelectedOutline::Scanned(_, v, c) => v.group(*c, true),
        });
    }
    groups
}

/// Edges per silhouette thread below which one thread does it all.
const SILHOUETTE_CHUNK: usize = 16_384;

/// The anti-aliased line vertices of the silhouettes (facing flips, never creases) among
/// `groups`, seen from `eye` (or along `forward` when `parallel`), in `groups` order.
/// Large scans run split over threads into contiguous ranges and concatenated, so the
/// result is the single-threaded one exactly (OURS). MEASURED 200 selected solids: ~3 ms
/// a pane single-threaded, every pane rebuilding in the frame an upload lands.
fn silhouette_vertices(
    groups: &[SilhouetteGroup<'_>],
    eye: [f32; 3],
    forward: [f32; 3],
    parallel: bool,
) -> Vec<LineVertex> {
    silhouette_scan(groups, eye, forward, parallel).0
}

/// [`silhouette_vertices`], and how many edges were tested one by one (the rest lie in
/// clusters the view sees all one way).
fn silhouette_scan(
    groups: &[SilhouetteGroup<'_>],
    eye: [f32; 3],
    forward: [f32; 3],
    parallel: bool,
) -> (Vec<LineVertex>, usize) {
    let _t = crate::perf::span("sil:scan");
    let total: usize = groups.iter().map(|g| g.0.len()).sum();
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 4)
        .min(total / SILHOUETTE_CHUNK + 1);
    let scan = |r: &[SilhouetteGroup<'_>]| {
        let (mut v, mut tested) = (Vec::new(), 0);
        for &(edges, planes, clusters, color, lift) in r {
            tested += silhouettes_into(
                &mut v, edges, planes, clusters, color, lift, eye, forward, parallel,
            );
        }
        (v, tested)
    };
    let (v, tested) = if threads <= 1 {
        scan(groups)
    } else {
        // Contiguous ranges of about total / threads edges (a group may be split, at
        // a cluster's end).
        let per = total.div_ceil(threads);
        let mut ranges: Vec<Vec<SilhouetteGroup<'_>>> = vec![Vec::new()];
        let mut room = per;
        for &(mut edges, mut planes, mut clusters, color, lift) in groups {
            while !clusters.is_empty() {
                if room == 0 {
                    ranges.push(Vec::new());
                    room = per;
                }
                let (mut n, mut take) = (0, 0);
                while n < clusters.len() && take < room {
                    take += clusters[n].len as usize;
                    n += 1;
                }
                let (now, rest) = edges.split_at(take);
                let (now_planes, rest_planes) = planes.split_at(take);
                let (now_clusters, rest_clusters) = clusters.split_at(n);
                ranges
                    .last_mut()
                    .expect("one")
                    .push((now, now_planes, now_clusters, color, lift));
                room = room.saturating_sub(take);
                edges = rest;
                planes = rest_planes;
                clusters = rest_clusters;
            }
        }
        let parts: Vec<(Vec<LineVertex>, usize)> = std::thread::scope(|s| {
            let handles: Vec<_> = ranges.iter().map(|r| s.spawn(move || scan(r))).collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("silhouette thread"))
                .collect()
        });
        let tested = parts.iter().map(|p| p.1).sum();
        let mut v = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum());
        for p in parts {
            v.extend_from_slice(&p.0);
        }
        (v, tested)
    };
    crate::perf::counts(
        "n:silhouette",
        &[("edges", total), ("tested", tested), ("vertices", v.len())],
    );
    (v, tested)
}

/// Calls `each` with the silhouettes (facing flips) among `edges` (`planes` holds each
/// one's [`RimPlanes`], `clusters` their [`RimCluster`]s), in order, seen from `eye` (or
/// along `f` when `parallel`). A cluster the view sees all one way is skipped whole.
fn for_each_rim_silhouette<'a>(
    edges: &'a [OutlineEdge],
    planes: &[RimPlanes],
    clusters: &[RimCluster],
    eye: [f32; 3],
    f: [f32; 3],
    parallel: bool,
    mut each: impl FnMut(&'a OutlineEdge),
) -> usize {
    // A triangle faces the eye by the sign of `n . (c - eye) = n . c - n . eye` (along
    // the view direction, `n . f`).
    let facing = |p: &[f32; 4]| -> f32 {
        if parallel {
            p[0] * f[0] + p[1] * f[1] + p[2] * f[2]
        } else {
            p[3] - (p[0] * eye[0] + p[1] * eye[1] + p[2] * eye[2])
        }
    };
    let (mut start, mut tested) = (0, 0);
    for k in clusters {
        let end = start + k.len as usize;
        if !k.hides_silhouettes(eye, f, parallel) {
            tested += end - start;
            for (g, p) in edges[start..end].iter().zip(&planes[start..end]) {
                if facing(&p[0]) * facing(&p[1]) < 0.0 {
                    each(g);
                }
            }
        }
        start = end;
    }
    tested
}

/// Appends the silhouettes among `edges` ([`for_each_rim_silhouette`]).
#[allow(clippy::too_many_arguments)]
fn silhouettes_into(
    v: &mut Vec<LineVertex>,
    edges: &[OutlineEdge],
    planes: &[RimPlanes],
    clusters: &[RimCluster],
    color: [f32; 4],
    lift: bool,
    eye: [f32; 3],
    f: [f32; 3],
    parallel: bool,
) -> usize {
    for_each_rim_silhouette(edges, planes, clusters, eye, f, parallel, |g| {
        // A selected rim drawn over its own shaded faces: lifted toward the eye by its
        // triangles' size so the faces beside it do not hide it.
        let c = g.centres;
        let by = if lift {
            (0..3)
                .map(|k| (c[0][k] - c[1][k]).powi(2))
                .sum::<f32>()
                .sqrt()
        } else {
            0.0
        };
        let up = |p: [f32; 3]| -> [f32; 3] {
            let d = if parallel {
                f.map(|v| -v)
            } else {
                let d = [eye[0] - p[0], eye[1] - p[1], eye[2] - p[2]];
                let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-12);
                d.map(|v| v / l)
            };
            [0, 1, 2].map(|k| p[k] + d[k] * by)
        };
        let (p, q) = (up(g.ends[0]), up(g.ends[1]));
        for side in AA_LINE_CORNERS {
            let (pos, other) = if side.abs() > 1.5 { (q, p) } else { (p, q) };
            v.push(LineVertex {
                pos,
                other,
                side,
                color,
                style: [0.0; 3],
                exempt: 0,
            });
        }
    })
}

type OpenEdge = ([[f32; 3]; 2], [f32; 3], [f32; 3]);
type EdgeKey = ([i64; 3], [i64; 3]);

/// The edges shared by two of `tris` (matched by position, so separately tessellated
/// faces meet), with each side's mean shading normal and centroid.
fn outline_edges<'a>(tris: impl Iterator<Item = &'a [Vertex; 3]>) -> Vec<OutlineEdge> {
    let mut open = Default::default();
    let mut out = Vec::new();
    let mut seq = 0;
    for t in tris {
        outline_triangle(t, &mut open, &mut out, &mut seq);
    }
    out
}

/// One triangle's step of [`outline_edges`]: closes the open edges it shares and opens
/// the rest, numbering each opened edge from `seq` (its opening order).
fn outline_triangle(
    t: &[Vertex; 3],
    open: &mut std::collections::HashMap<EdgeKey, (OpenEdge, u64)>,
    out: &mut Vec<OutlineEdge>,
    seq: &mut u64,
) {
    let mut n = [0f32; 3];
    let mut c = [0f32; 3];
    for v in t {
        for k in 0..3 {
            n[k] += v.normal[k];
            c[k] += v.pos[k] / 3.0;
        }
    }
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
    let n = n.map(|v| v / l);
    for (a, b) in [(0, 1), (1, 2), (2, 0)] {
        let (pa, pb) = (t[a].pos, t[b].pos);
        let (ka, kb) = (edge_key(pa), edge_key(pb));
        if ka == kb {
            continue;
        }
        let k = if ka < kb { (ka, kb) } else { (kb, ka) };
        if let Some(((ends, n0, c0), _)) = open.remove(&k) {
            out.push(closed_edge(ends, n0, c0, n, c));
        } else {
            open.insert(k, (([pa, pb], n, c), *seq));
            *seq += 1;
        }
    }
}
fn edge_key(p: [f32; 3]) -> [i64; 3] {
    p.map(|v| (v * 4096.0).round() as i64)
}

fn closed_edge(
    ends: [[f32; 3]; 2],
    n0: [f32; 3],
    c0: [f32; 3],
    n: [f32; 3],
    c: [f32; 3],
) -> OutlineEdge {
    let d = n0[0] * n[0] + n0[1] * n[1] + n0[2] * n[2];
    OutlineEdge {
        ends,
        normals: [n0, n],
        centres: [c0, c],
        crease: d < CREASE_COS,
    }
}

/// One object's outline: its triangles (positions and normals, what the outline reads),
/// the edges its own triangles close, and the edges left open (closed by a neighbour or
/// never), in opening order.
struct OwnerOutline {
    tris: Vec<[([f32; 3], [f32; 3]); 3]>,
    closed: Vec<OutlineEdge>,
    /// The `closed` edges a view may see as silhouettes ([`OutlineEdge::may_flip`]), in
    /// order: what an orbiting pane scans every frame.
    rims: Rims,
    open: Vec<(EdgeKey, OpenEdge)>,
}

/// The indices of `owners` grouped by owner, each group in scene order, the groups in
/// order of their first triangle.
fn owner_groups(owners: &[u32]) -> Vec<(u32, Vec<usize>)> {
    let mut at = std::collections::HashMap::new();
    let mut groups: Vec<(u32, Vec<usize>)> = Vec::new();
    for (i, &o) in owners.iter().enumerate() {
        let k = *at.entry(o).or_insert_with(|| {
            groups.push((o, Vec::new()));
            groups.len() - 1
        });
        groups[k].1.push(i);
    }
    groups
}

/// Per-owner outline edges kept across scene uploads (OURS): a background tessellation
/// swap changes one solid's triangles, so only that object's edges are rebuilt; the others
/// are reused after an exact comparison of their triangles. The open edges are then
/// matched across owners in the scene's order, so a manifold scene's edges equal
/// [`outline_edges`] over every triangle (MEASURED 200 solids arriving one at a time:
/// rebuilding all edges per arrival was O(N^2) work on the UI thread).
#[derive(Clone, Default)]
struct OutlineCache {
    /// Shared (Arc): a copy for the display worker costs a map of pointers.
    owners: std::collections::HashMap<u32, std::sync::Arc<OwnerOutline>>,
    /// The owners in scene order.
    order: Vec<u32>,
    /// Edges closed across two owners.
    across: Vec<OutlineEdge>,
    /// The two owners of each `across` edge.
    across_owner: Vec<[u32; 2]>,
    /// `across_rims` by pair of owners, for the views that draw some objects in another
    /// mode ([`OutlineCache::split_across`]).
    across_pairs: Vec<([u32; 2], Rims)>,
    /// The `across` edges that may be silhouettes ([`OutlineEdge::may_flip`]).
    across_rims: Rims,
    /// Triangles whose edges were (re)built: the work the cache saves (tests).
    edge_work: u64,
}

impl OutlineCache {
    /// Rebuilds the outline of `groups` (each object's triangle indices into `tris`, in
    /// scene order), reusing every owner whose triangles did not change.
    fn rebuild<'a>(
        &mut self,
        groups: &[(u32, Vec<usize>)],
        tris: impl Fn(usize) -> &'a [Vertex; 3],
    ) {
        let same = |o: &OwnerOutline, idx: &[usize]| {
            o.tris.len() == idx.len()
                && o.tris.iter().zip(idx).all(|(g, &i)| {
                    let t = tris(i);
                    (0..3).all(|k| g[k] == (t[k].pos, t[k].normal))
                })
        };
        let mut keep = std::collections::HashMap::with_capacity(groups.len());
        self.order.clear();
        for (owner, idx) in groups {
            let entry = match self.owners.remove(owner) {
                Some(o) if same(&o, idx) => o,
                _ => {
                    self.edge_work += idx.len() as u64;
                    let mut open = Default::default();
                    let mut closed = Vec::new();
                    let mut seq = 0;
                    for &i in idx {
                        outline_triangle(tris(i), &mut open, &mut closed, &mut seq);
                    }
                    let mut open: Vec<_> = open.into_iter().collect();
                    open.sort_by_key(|(_, (_, seq))| *seq);
                    std::sync::Arc::new(OwnerOutline {
                        tris: idx
                            .iter()
                            .map(|&i| tris(i).map(|v| (v.pos, v.normal)))
                            .collect(),
                        rims: Rims::new(closed.iter().cloned()),
                        closed,
                        open: open.into_iter().map(|(k, (e, _))| (k, e)).collect(),
                    })
                }
            };
            self.order.push(*owner);
            keep.insert(*owner, entry);
        }
        self.owners = keep;
        self.across.clear();
        self.across_owner.clear();
        self.across_pairs.clear();
        let mut open: std::collections::HashMap<EdgeKey, (OpenEdge, u32)> = Default::default();
        for owner in &self.order {
            for (k, e) in &self.owners[owner].open {
                if let Some(((ends, n0, c0), other)) = open.remove(k) {
                    self.across.push(closed_edge(ends, n0, c0, e.1, e.2));
                    self.across_owner.push([other, *owner]);
                } else {
                    open.insert(*k, (*e, *owner));
                }
            }
        }
        self.across_rims = Rims::new(self.across.iter().cloned());
    }

    /// Sorts the edges across owners by pair, for [`OutlineCache::part_rims`].
    fn split_across(&mut self) {
        let mut pairs: std::collections::BTreeMap<[u32; 2], Vec<OutlineEdge>> = Default::default();
        for (e, pair) in self.across.iter().zip(&self.across_owner) {
            pairs.entry(*pair).or_default().push(e.clone());
        }
        self.across_pairs = (pairs.into_iter())
            .map(|(pair, edges)| (pair, Rims::new(edges)))
            .collect();
    }

    /// The rims of `part`'s objects that `keep` accepts, then those across its objects.
    fn part_rims<'a>(&'a self, part: &ModePart, keep: impl Fn(u32) -> bool) -> Vec<&'a Rims> {
        let mut out: Vec<&Rims> = (self.order.iter())
            .filter(|&&o| part.has(o) && keep(o))
            .map(|o| &self.owners[o].rims)
            .collect();
        if part.keep.is_none() {
            out.push(&self.across_rims);
        } else {
            out.extend(
                (self.across_pairs.iter())
                    .filter(|(pair, _)| pair.iter().all(|&o| part.has(o)))
                    .map(|(_, r)| r),
            );
        }
        out
    }

    /// The crease edges of `part`'s objects, then those across its objects.
    fn part_creases(&self, part: &ModePart) -> Vec<OutlineEdge> {
        let across = (self.across.iter().zip(&self.across_owner))
            .filter(|(_, pair)| pair.iter().all(|&o| part.has(o)))
            .map(|(e, _)| e);
        (self.order.iter())
            .filter(|&&o| part.has(o))
            .flat_map(|o| self.owners[o].closed.iter())
            .chain(across)
            .filter(|g| g.crease)
            .cloned()
            .collect()
    }

    /// Every outline edge: each object's own, then those across owners.
    fn edges(&self) -> impl Iterator<Item = &OutlineEdge> {
        self.order
            .iter()
            .flat_map(|o| self.owners[o].closed.iter())
            .chain(&self.across)
    }

    fn len(&self) -> usize {
        self.order
            .iter()
            .map(|o| self.owners[o].closed.len())
            .sum::<usize>()
            + self.across.len()
    }
}

/// What a selected object's outline draws: the edges of its [`OutlineCache`] entry, or
/// (an owner the scene upload skipped or split) edges scanned from its triangles.
enum SelectedOutline {
    Cached(u32, [f32; 4]),
    Scanned(u32, Rims, [f32; 4]),
}

impl SelectedOutline {
    fn owner(&self) -> u32 {
        match self {
            SelectedOutline::Cached(o, _) | SelectedOutline::Scanned(o, ..) => *o,
        }
    }
}

/// One selected object's non-crease outline edges and its colour.
type OwnerRim = (Vec<OutlineEdge>, [f32; 4]);

/// The outline edges of each selected object's triangles, in selection order.
#[cfg(test)]
fn selected_outline(
    shaded: &Shaded,
    selected: &[u32],
    colors: &[[f32; 4]],
    origin: P3,
) -> Vec<(OutlineEdge, [f32; 4])> {
    selected_outline_groups(shaded, selected, colors, origin)
        .0
        .into_iter()
        .flat_map(|(g, c)| g.into_iter().map(move |e| (e, c)))
        .collect()
}

/// [`selected_outline`] per owner (each drawn object's non-crease edges and colour, in
/// selection order), and the triangles it scanned. The triangles are grouped by owner
/// ONCE: scanning every triangle per selected object was O(triangles x selected) per
/// upload (MEASURED 200 objects, all selected: ~350 ms per scene upload on the UI
/// thread -- each selection change, Gumball commit and rescale).
fn selected_outline_groups(
    shaded: &Shaded,
    selected: &[u32],
    colors: &[[f32; 4]],
    origin: P3,
) -> (Vec<OwnerRim>, u64) {
    let wanted = crate::preview::Owners::new(selected);
    let mut by_owner: std::collections::HashMap<u32, Vec<usize>> = Default::default();
    for (k, o) in shaded.owner.iter().enumerate() {
        if wanted.contains(*o) {
            by_owner.entry(*o).or_default().push(k);
        }
    }
    let (mut out, mut work) = (Vec::new(), 0);
    for &owner in selected {
        let Some(&color) = colors.get(owner as usize) else {
            continue;
        };
        if color[3] <= 0.0 {
            continue;
        }
        let idx = by_owner.get(&owner).map_or(&[][..], |v| &v[..]);
        work += idx.len() as u64;
        let tris: Vec<[Vertex; 3]> = idx
            .iter()
            .map(|&k| {
                shaded.triangles[k].map(|i| {
                    let n = shaded.normals[i as usize];
                    Vertex {
                        pos: f32v(shaded.positions[i as usize], origin),
                        normal: [n[0] as f32, n[1] as f32, n[2] as f32],
                        color,
                        render: rgba8(color),
                        exempt: 0,
                    }
                })
            })
            .collect();
        let edges = outline_edges(tris.iter())
            .into_iter()
            .filter(OutlineEdge::may_flip)
            .collect();
        out.push((edges, color));
    }
    (out, work)
}

/// The colour of display owner `o`. Display data and colours are built from the same
/// document; an owner without a colour is an out-of-step display (the crash after New ->
/// No discarded a document while the old shaded faces stayed). Debug builds fail loudly;
/// release draws the stale piece black for one frame instead of killing the window.
fn owner_color(colors: &[[f32; 4]], o: u32) -> [f32; 4] {
    debug_assert!(
        (o as usize) < colors.len(),
        "display owner {o} has no colour ({} colours): display out of step with the document",
        colors.len()
    );
    colors
        .get(o as usize)
        .copied()
        .unwrap_or([0.0, 0.0, 0.0, 1.0])
}

/// Object `owner`'s clipping exemptions ([`Vertex::exempt`]; none when not given).
fn owner_exempt(exempt: &[u32], owner: u32) -> u32 {
    exempt.get(owner as usize).copied().unwrap_or(0)
}

/// Anti-aliased quad vertices for `wires` (six per segment, [`AA_LINE_CORNERS`]), each
/// coloured by its owner (`colors`).
#[cfg(test)]
fn aa_wire_vertices(
    wires: &Wires,
    colors: &[[f32; 4]],
    origin: P3,
    exempt: &[u32],
) -> Vec<LineVertex> {
    aa_wire_vertices_where(
        wires,
        colors,
        origin,
        &WireStyles::default(),
        exempt,
        |_| true,
    )
}

/// [`aa_wire_vertices`] of the polylines whose owner `keep` accepts.
fn aa_wire_vertices_where(
    wires: &Wires,
    colors: &[[f32; 4]],
    origin: P3,
    styles: &WireStyles,
    exempt: &[u32],
    keep: impl Fn(u32) -> bool,
) -> Vec<LineVertex> {
    let mut v = Vec::new();
    for k in 0..wires.owner.len() {
        if !keep(wires.owner[k]) {
            continue;
        }
        let st = styles.of(wires.owner[k]);
        let mut base = owner_color(colors, wires.owner[k]);
        if let Some(c) = st.print_color {
            // PrintDisplay Color=Print: the print colour, the display colour's alpha.
            base = [0, 1, 2, 3].map(|i| c.get(i).map_or(base[3], |&v| f32::from(v) / 255.0));
        }
        let color = tinted(base, wires.tint.get(k));
        let (a, b) = (wires.offsets[k] as usize, wires.offsets[k + 1] as usize);
        // The arc length from the wire's start (only a dashed wire needs it).
        let arc = if st.pattern > 0 {
            crate::linetype::arc_lengths(&wires.points[a..b])
        } else {
            Vec::new()
        };
        let at = |i: usize| arc.get(i - a).copied().unwrap_or(0.0) as f32;
        for s in a..b.saturating_sub(1) {
            let (p, q) = (
                f32v(wires.points[s], origin),
                f32v(wires.points[s + 1], origin),
            );
            for side in AA_LINE_CORNERS {
                let (pos, other, i) = if side.abs() > 1.5 {
                    (q, p, s + 1)
                } else {
                    (p, q, s)
                };
                v.push(LineVertex {
                    pos,
                    other,
                    side,
                    color,
                    style: [at(i), st.pattern as f32, st.half_width_px],
                    exempt: owner_exempt(exempt, wires.owner[k]),
                });
            }
        }
    }
    v
}

/// The colours `owner`'s wire vertices are drawn in (wireframe), for tests.
#[cfg(test)]
pub(crate) fn owner_wire_colors_for_tests(scene: &crate::Scene, owner: u32) -> Vec<[f32; 4]> {
    let i = scene.upload_input(Mode::Wireframe);
    aa_wire_vertices_where(
        &i.wires,
        &i.wire_wireframe,
        i.origin,
        &i.wire_styles,
        &i.clip_exempt,
        |o| o == owner,
    )
    .into_iter()
    .map(|v| v.color)
    .collect()
}

/// Shaded views: an exact solid's edges at [`SOLID_EDGE_ALPHA`] (curves unchanged).
fn solid_edges_faded(mut v: Vec<LineVertex>, wires: &Wires) -> Vec<LineVertex> {
    let mut at = 0;
    for k in 0..wires.owner.len() {
        let (a, b) = (wires.offsets[k] as usize, wires.offsets[k + 1] as usize);
        let n = 6 * b.saturating_sub(a + 1);
        if wires.solid_edge.get(k).copied().unwrap_or(false) {
            for x in &mut v[at..at + n] {
                x.color[3] *= SOLID_EDGE_ALPHA;
            }
        }
        at += n;
    }
    v
}

/// Line-list vertices for `wires`, each coloured by its owner (`colors`).
fn wire_vertices(wires: &Wires, colors: &[[f32; 4]], origin: P3) -> Vec<Vertex> {
    let mut v = Vec::new();
    for k in 0..wires.owner.len() {
        let c = tinted(owner_color(colors, wires.owner[k]), wires.tint.get(k));
        let (a, b) = (wires.offsets[k] as usize, wires.offsets[k + 1] as usize);
        for s in a..b.saturating_sub(1) {
            for p in [wires.points[s], wires.points[s + 1]] {
                v.push(Vertex {
                    pos: f32v(p, origin),
                    normal: [0.0; 3],
                    color: c,
                    render: rgba8(c),
                    exempt: 0,
                });
            }
        }
    }
    v
}

/// Everything a scene upload reads from the scene, owned ([`crate::Scene::upload_input`]),
/// so the CPU half of the upload can run on the display worker ([`BuildWorker`]).
#[derive(Clone)]
pub struct UploadInput {
    pub origin: P3,
    pub shaded: std::sync::Arc<Shaded>,
    pub wires: std::sync::Arc<Wires>,
    pub selected: Vec<u32>,
    /// Per object: its place in the draw order (empty: none has one).
    pub ranks: Vec<u32>,
    /// Per object: face colour in the renderer's display mode.
    pub face_colors: Vec<[f32; 4]>,
    /// Per object: face colour in a Rendered pane (render material, else display).
    pub render_colors: Vec<[f32; 4]>,
    /// Per object: faces left out (Pictures, a drag's hidden objects).
    pub skip: Vec<bool>,
    /// Per object: the clipping slots that do not clip it
    /// ([`crate::special::exempt_masks`]; empty: every slot clips every object).
    pub clip_exempt: Vec<u32>,
    /// DraftAngleAnalysis: per vertex of `shaded`, the false colour that replaces the
    /// object's face colour (empty: no analysis).
    pub analysis: std::sync::Arc<Vec<Option<[f32; 4]>>>,
    /// Per object: the selected outline's colour.
    pub outline_colors: Vec<[f32; 4]>,
    /// Per object: wire colours for the shaded and the wireframe views.
    pub wire_shaded: Vec<[f32; 4]>,
    pub wire_wireframe: Vec<[f32; 4]>,
    /// Per object: a curve (Rendered views draw only curve wires).
    pub curves: Vec<bool>,
    /// Per object: its wires' linetype and print width ([`crate::linetype`]).
    pub wire_styles: std::sync::Arc<WireStyles>,
    /// The visible panes (camera, display mode): their silhouettes are built with the
    /// upload ([`pane_silhouettes`]).
    pub panes: Vec<(Camera, PaneMode)>,
    /// The display modes the objects have of their own.
    pub own_modes: OwnModes,
}

/// An upload's CPU work, taken from the renderer with the caches it updates
/// ([`Renderer::begin_build`]); [`build`] it anywhere, then [`Renderer::commit`] it.
pub struct BuildJob {
    input: UploadInput,
    outline: OutlineCache,
    hull: crate::shadow::HullCache,
    /// Make the GPU buffers in the build too (on the worker: the commit only swaps).
    device: Option<wgpu::Device>,
    /// A Gumball move was drawing when the build began.
    moving: bool,
    seq: u64,
}

/// A built upload: every vertex array, ready for [`Renderer::commit`] (GPU buffers only).
pub struct SceneBuild {
    selected: Vec<u32>,
    selected_owner: Vec<bool>,
    outline: OutlineCache,
    hull: crate::shadow::HullCache,
    scene: ScenePart,
    selected_outline: Vec<SelectedOutline>,
    selected_outline_work: u64,
    wires: WiresPart,
    rendered: (Vec<LineVertex>, Vec<std::ops::Range<u32>>),
    rendered_buffer: Option<Option<Buffer>>,
    rendered_bands: Option<Bands>,
    silhouettes: Vec<PaneSilhouette>,
    own_modes: OwnModes,
    owner_runs: OwnerRuns,
    seq: u64,
    dash: [[f32; 4]; 64],
}

/// The CPU half of an upload (no GPU): what [`Renderer::upload_now`] did on the event
/// loop, in the same order, so a worker's build draws the same pixels.
pub fn build(job: BuildJob) -> SceneBuild {
    let _t = crate::perf::span("build");
    let BuildJob {
        input: i,
        mut outline,
        mut hull,
        device,
        moving,
        seq,
    } = job;
    let selected_owner = selected_owners(&i.selected);
    let scene = scene_part(
        &mut outline,
        &mut hull,
        i.origin,
        &i.shaded,
        &i.face_colors,
        &i.render_colors,
        &i.skip,
        &selected_owner,
        &i.ranks,
        &i.analysis,
        &i.clip_exempt,
    );
    let owner_runs = if i.own_modes.is_empty() {
        OwnerRuns::default()
    } else {
        outline.split_across();
        let selected = |o: u32| selected_owner.get(o as usize) == Some(&true);
        OwnerRuns {
            faces: merged_runs(scene.opaque_owner.iter().map(|&o| (o, 3))),
            glass: scene.glass_owner.clone(),
            wires: OwnerRuns::of_wires(&i.wires, |_| true),
            rendered: OwnerRuns::of_wires(&i.wires, |o| i.curves.get(o as usize) == Some(&true)),
            hidden_selected: OwnerRuns::of_wires(&i.wires, selected),
        }
    };
    let (selected_outline, selected_outline_work) = selected_outline_part(
        &outline,
        &scene.mixed_owner,
        &i.shaded,
        &i.selected,
        &i.outline_colors,
        i.origin,
    );
    let mut silhouettes = pane_silhouettes(
        &i.panes,
        &i.own_modes,
        i.origin,
        &outline,
        &selected_outline,
        moving,
        &selected_owner,
    );
    let wires = wires_part(
        &i.wires,
        &i.wire_shaded,
        &i.wire_wireframe,
        i.origin,
        &selected_owner,
        &i.ranks,
        &i.wire_styles,
        &i.clip_exempt,
    );
    let rendered = rendered_part(
        &i.wires,
        &i.wire_shaded,
        i.origin,
        &i.curves,
        &selected_owner,
        &i.wire_styles,
        &i.clip_exempt,
    );
    let mut scene = scene;
    let mut wires = wires;
    let mut rendered = rendered;
    let rendered_bands = wire_bands(&i.ranks, &i.wires, 6, |o| {
        i.curves.get(o as usize) == Some(&true)
    });
    let mut rendered_buffer = None;
    if let Some(device) = &device {
        let _b = crate::perf::span("w:buffers");
        scene.buffers = Some(scene_buffers(device, &scene, outline.len()));
        scene.vertices = Vec::new();
        wires.buffers = Some(wire_buffers(device, &wires));
        (wires.wires, wires.ink, wires.wireframe) = (Vec::new(), Vec::new(), Vec::new());
        (wires.hidden_selected, wires.moved) = (Vec::new(), Vec::new());
        rendered_buffer = Some(banded(upload_on(device, &rendered.0), &rendered_bands));
        rendered.0 = Vec::new();
        for p in &mut silhouettes {
            p.buffer = Some(p.vertices.take().and_then(|v| upload_on(device, &v)));
        }
    }
    SceneBuild {
        selected: i.selected,
        selected_owner,
        outline,
        hull,
        scene,
        selected_outline,
        selected_outline_work,
        wires,
        rendered,
        rendered_buffer,
        rendered_bands,
        silhouettes,
        own_modes: i.own_modes,
        owner_runs,
        seq,
        dash: i.wire_styles.table(),
    }
}

impl Renderer {
    /// Uploads `input` now (built on this thread).
    pub fn upload_now(&mut self, dev: &Gpu, mut input: UploadInput) {
        self.ui_builds += 1;
        // On this thread the panes build their own silhouettes when drawn.
        input.panes.clear();
        let job = self.begin_build(input);
        self.commit(dev, build(job));
    }

    /// Takes the caches an upload updates, with its input (the renderer keeps drawing
    /// its current buffers; the last shadow stays until [`Renderer::commit`]).
    pub fn begin_build(&mut self, input: UploadInput) -> BuildJob {
        self.caches_away = true;
        self.build_seq += 1;
        BuildJob {
            seq: self.build_seq,
            input,
            outline: self.outline_cache.clone(),
            hull: std::mem::take(&mut self.hull_cache),
            device: None,
            moving: self.moving.is_some(),
        }
    }

    /// Swaps in a built upload: GPU buffers are made from its arrays (no CPU building).
    pub fn commit(&mut self, dev: &Gpu, b: SceneBuild) {
        let _t = crate::perf::span("commit");
        self.caches_away = false;
        self.selected_owner = b.selected_owner;
        self.uploaded_selection = b.selected;
        self.dash_table = b.dash;
        drop_later(std::mem::replace(&mut self.outline_cache, b.outline));
        self.hull_cache = b.hull;
        self.commit_scene(dev, b.scene);
        self.outline_generation += 1;
        self.selected_outline_work += b.selected_outline_work;
        drop_later(std::mem::replace(
            &mut self.selected_outline,
            b.selected_outline,
        ));
        self.commit_wires(dev, b.wires);
        self.wires_rendered = b
            .rendered_buffer
            .unwrap_or_else(|| banded(Self::upload(dev, &b.rendered.0), &b.rendered_bands));
        self.wire_runs.rendered = b.rendered.1;
        self.own_modes = b.own_modes;
        self.owner_runs = b.owner_runs;
        self.builds_committed += 1;
        if self.end_moving_at.is_some_and(|s| b.seq >= s) {
            self.moving = None;
            self.end_moving_at = None;
        }
        // The panes' silhouettes built with the upload, for this generation (a pane
        // whose camera has moved since rebuilds its own when drawn).
        let moving = self.moving.is_some();
        for p in b.silhouettes {
            if p.sig.moving != moving {
                continue;
            }
            let sig = SilhouetteSig {
                generation: self.outline_generation,
                ..p.sig
            };
            let buffer = p
                .buffer
                .unwrap_or_else(|| p.vertices.and_then(|v| Self::upload(dev, &v)));
            self.store_silhouette(p.key, sig, buffer);
        }
    }

    /// The scene centre the GPU coordinates are relative to.
    pub fn origin(&self) -> P3 {
        self.origin
    }

    /// The selection the last committed upload was built for.
    pub fn uploaded_selection(&self) -> &[u32] {
        &self.uploaded_selection
    }

    /// A build is out on the display worker.
    pub fn building(&self) -> bool {
        self.caches_away
    }
}

/// The display worker (OURS): builds uploads ([`build`]) and display tessellations off
/// the event loop. One job at a time; the window keeps drawing its current buffers until
/// a result is committed (double-buffered: the old buffers show until the new are ready).
pub struct BuildWorker {
    device: wgpu::Device,
    /// None once dropped (the worker's loop then ends).
    jobs: Option<std::sync::mpsc::Sender<WorkerJob>>,
    done: std::sync::mpsc::Receiver<WorkerDone>,
    /// Jobs sent and not yet taken back.
    pub in_flight: usize,
    /// Set by [`Drop`]: jobs still queued are dropped unbuilt.
    closing: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Dropping the worker waits for its thread (MEASURED: a window closed mid-build exited
/// 139, the worker's last device reference running vkDestroyDevice while the exiting
/// process tore the driver down). The job it is on finishes; queued ones are dropped;
/// every GPU object the thread held is released before this returns.
impl Drop for BuildWorker {
    fn drop(&mut self) {
        self.closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        drop(self.jobs.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A display-worker job: run on the worker, its result taken back on the event loop.
pub type WorkerJob = Box<dyn FnOnce() -> WorkerDone + Send>;

/// A display worker's result.
pub enum WorkerDone {
    Upload(Box<SceneBuild>),
    Display(Box<crate::DisplayDone>),
}

impl BuildWorker {
    pub fn spawn(dev: &Gpu) -> Result<Self, String> {
        let (jobs, rx) = std::sync::mpsc::channel::<WorkerJob>();
        let (tx, done) = std::sync::mpsc::channel();
        let closing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = closing.clone();
        let thread = std::thread::Builder::new()
            .name("display-build".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    if stop.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    if tx.send(job()).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("display worker: {e}"))?;
        Ok(Self {
            device: dev.device.clone(),
            jobs: Some(jobs),
            done,
            in_flight: 0,
            closing,
            thread: Some(thread),
        })
    }

    /// Builds `job` on the worker.
    pub fn send_upload(&mut self, mut job: BuildJob) {
        job.device = Some(self.device.clone());
        self.send(Box::new(move || WorkerDone::Upload(Box::new(build(job)))));
    }

    pub fn send(&mut self, job: WorkerJob) {
        if self.jobs.as_ref().is_some_and(|j| j.send(job).is_ok()) {
            self.in_flight += 1;
        }
    }

    /// A finished job, if any (never waits).
    pub fn try_take(&mut self) -> Option<WorkerDone> {
        let d = self.done.try_recv().ok()?;
        self.in_flight -= 1;
        Some(d)
    }

    /// Waits for the next finished job (tests, and a flush before a drag).
    pub fn take(&mut self) -> Option<WorkerDone> {
        if self.in_flight == 0 {
            return None;
        }
        let d = self.done.recv().ok()?;
        self.in_flight -= 1;
        Some(d)
    }
}

/// A vertex buffer of `vertices` (None: empty), made on any thread.
fn upload_on<T: Pod>(device: &wgpu::Device, vertices: &[T]) -> Option<Buffer> {
    (!vertices.is_empty()).then(|| Buffer {
        buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        }),
        count: vertices.len() as u32,
        bands: None,
    })
}

/// A scene upload's face buffers ([`ScenePart`]).
fn banded(b: Option<Buffer>, bands: &Option<Bands>) -> Option<Buffer> {
    b.map(|b| Buffer {
        bands: bands.clone(),
        ..b
    })
}

struct SceneBuffers {
    shaded: Option<Buffer>,
    outline: Option<wgpu::Buffer>,
    ghost: Option<wgpu::Buffer>,
    glass: Option<wgpu::Buffer>,
}

fn scene_buffers(device: &wgpu::Device, p: &ScenePart, outline_len: usize) -> SceneBuffers {
    let scratch = |label, n: usize| {
        (n > 0).then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (n * std::mem::size_of::<Vertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })
    };
    SceneBuffers {
        shaded: banded(upload_on(device, &p.vertices), &p.bands),
        outline: scratch("outline", outline_len * 2),
        ghost: scratch("ghosted", (p.opaque_tris.len() + p.glass_tris.len()) * 3),
        glass: scratch("glass", p.glass_tris.len() * 3),
    }
}

/// A scene upload's wire buffers ([`WiresPart`]).
struct WireBuffers {
    wires: Option<Buffer>,
    ink: Option<Buffer>,
    wireframe: Option<Buffer>,
    hidden_selected: Option<Buffer>,
    moved: Option<Buffer>,
}

fn wire_buffers(device: &wgpu::Device, p: &WiresPart) -> WireBuffers {
    WireBuffers {
        wires: banded(upload_on(device, &p.wires), &p.bands),
        ink: banded(upload_on(device, &p.ink), &p.ink_bands),
        wireframe: banded(upload_on(device, &p.wireframe), &p.bands),
        hidden_selected: upload_on(device, &p.hidden_selected),
        moved: upload_on(device, &p.moved),
    }
}

/// Per owner index: selected.
fn selected_owners(selected: &[u32]) -> Vec<bool> {
    let mut out = Vec::new();
    for &o in selected {
        let o = o as usize;
        if out.len() <= o {
            out.resize(o + 1, false);
        }
        out[o] = true;
    }
    out
}

/// The vertex runs of `buffer` (polylines in order, six vertices per segment, those
/// `keep` accepts) whose owner is not selected: what a Gumball move drag still draws.
fn unselected_runs(
    wires: &Wires,
    selected_owner: &[bool],
    keep: impl Fn(u32) -> bool,
) -> Vec<std::ops::Range<u32>> {
    let mut runs: Vec<std::ops::Range<u32>> = Vec::new();
    let mut at = 0u32;
    for k in 0..wires.owner.len() {
        let o = wires.owner[k];
        if !keep(o) {
            continue;
        }
        let (a, b) = (wires.offsets[k] as usize, wires.offsets[k + 1] as usize);
        let n = 6 * b.saturating_sub(a + 1) as u32;
        if n == 0 {
            continue;
        }
        if selected_owner.get(o as usize) != Some(&true) {
            match runs.last_mut() {
                Some(r) if r.end == at => r.end = at + n,
                _ => runs.push(at..at + n),
            }
        }
        at += n;
    }
    runs
}

/// Per wire buffer, [`unselected_runs`].
#[derive(Clone, Debug, Default, PartialEq)]
struct WireRuns {
    /// `wires` and `wires_wireframe` (the same polylines).
    wires: Vec<std::ops::Range<u32>>,
    rendered: Vec<std::ops::Range<u32>>,
}

/// A scene upload's faces, built off the renderer (CPU only).
pub struct ScenePart {
    origin: P3,
    shadow_changed: bool,
    vertices: Vec<Vertex>,
    split: u32,
    opaque_tris: Vec<[Vertex; 3]>,
    glass_tris: Vec<[Vertex; 3]>,
    /// The owner of each triangle of `opaque_tris` and `glass_tris`.
    opaque_owner: Vec<u32>,
    glass_owner: Vec<u32>,
    mixed_owner: std::collections::HashSet<u32>,
    /// The draw-order bands of `vertices`.
    bands: Option<Bands>,
    /// Made on the display worker (None: [`Renderer::commit`] makes them).
    buffers: Option<SceneBuffers>,
}

/// The faces of `shaded` for upload (the opaque unselected first, then the opaque
/// selected; glass apart), updating the outline and shadow caches.
#[allow(clippy::too_many_arguments)]
fn scene_part(
    outline: &mut OutlineCache,
    hull: &mut crate::shadow::HullCache,
    origin: P3,
    shaded: &Shaded,
    colors: &[[f32; 4]],
    render: &[[f32; 4]],
    skip: &[bool],
    selected_owner: &[bool],
    ranks: &[u32],
    analysis: &[Option<[f32; 4]>],
    exempt: &[u32],
) -> ScenePart {
    let shadow_changed = {
        let _h = crate::perf::span("sc:shadow");
        hull.update(shaded).1
    };
    let mut v = Vec::with_capacity(shaded.triangles.len() * 3);
    let mut sel_v = Vec::new();
    let mut glass_tris = Vec::new();
    let (mut v_owner, mut sel_owner, mut glass_owner) = (Vec::new(), Vec::new(), Vec::new());
    let mut glass_set = std::collections::HashSet::new();
    for (k, t) in shaded.triangles.iter().enumerate() {
        if skip.get(shaded.owner[k] as usize) == Some(&true) {
            continue;
        }
        let c = tinted(owner_color(colors, shaded.owner[k]), shaded.tint.get(k));
        let rc = match render.get(shaded.owner[k] as usize) {
            Some(&r) => rgba8(tinted(r, shaded.tint.get(k))),
            None => rgba8(c),
        };
        let tri = t.map(|i| {
            let n = shaded.normals[i as usize];
            // An analysed vertex shows its false colour in every face mode; the
            // object's alpha stays.
            let (color, render) = match analysis.get(i as usize).copied().flatten() {
                Some(a) => {
                    let a = [a[0], a[1], a[2], c[3]];
                    let [r, g, b, _] = rgba8(a);
                    (a, [r, g, b, FALSE_COLOR])
                }
                None => (c, rc),
            };
            Vertex {
                pos: f32v(shaded.positions[i as usize], origin),
                normal: [n[0] as f32, n[1] as f32, n[2] as f32],
                color,
                render,
                exempt: owner_exempt(exempt, shaded.owner[k]),
            }
        });
        if c[3] < 1.0 {
            glass_tris.push(tri);
            glass_owner.push(shaded.owner[k]);
            glass_set.insert(shaded.owner[k]);
        } else if selected_owner.get(shaded.owner[k] as usize) == Some(&true) {
            sel_v.extend(tri);
            sel_owner.push(shaded.owner[k]);
        } else {
            v.extend(tri);
            v_owner.push(shaded.owner[k]);
        }
    }
    let split = v.len() as u32;
    v.extend(sel_v);
    let opaque_tris: Vec<[Vertex; 3]> = v.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
    let mixed_owner = v_owner
        .iter()
        .chain(&sel_owner)
        .filter(|o| glass_set.contains(*o))
        .copied()
        .collect();
    v_owner.extend(sel_owner);
    let bands = depth_bands(ranks, v_owner.iter().map(|&o| (o, 3)));
    let opaque_owner = v_owner.clone();
    v_owner.extend(&glass_owner);
    {
        let _o = crate::perf::span("sc:outline");
        let (opaque, glass) = (&opaque_tris, &glass_tris);
        outline.rebuild(&owner_groups(&v_owner), |i| {
            opaque.get(i).unwrap_or_else(|| &glass[i - opaque.len()])
        });
    }
    ScenePart {
        origin,
        shadow_changed,
        vertices: v,
        split,
        opaque_tris,
        glass_tris,
        opaque_owner,
        glass_owner,
        mixed_owner,
        bands,
        buffers: None,
    }
}

/// [`Renderer::set_selected_outline`] off the renderer: the selected owners' outlines
/// (cached owners by reference) and the triangles scanned.
fn selected_outline_part(
    cache: &OutlineCache,
    mixed: &std::collections::HashSet<u32>,
    shaded: &Shaded,
    selected: &[u32],
    colors: &[[f32; 4]],
    origin: P3,
) -> (Vec<SelectedOutline>, u64) {
    let mut scan = Vec::new();
    let mut out = Vec::new();
    for &o in selected {
        let Some(&color) = colors.get(o as usize) else {
            continue;
        };
        if color[3] <= 0.0 {
            continue;
        }
        if cache.owners.contains_key(&o) && !mixed.contains(&o) {
            out.push(SelectedOutline::Cached(o, color));
        } else {
            scan.push(o);
            out.push(SelectedOutline::Scanned(o, Rims::default(), color));
        }
    }
    if scan.is_empty() {
        return (out, 0);
    }
    let (groups, work) = selected_outline_groups(shaded, &scan, colors, origin);
    let mut groups = groups.into_iter();
    for e in &mut out {
        if let SelectedOutline::Scanned(_, edges, _) = e {
            *edges = Rims::new(groups.next().map(|(g, _)| g).unwrap_or_default());
        }
    }
    (out, work)
}

/// A scene upload's wires, built off the renderer (CPU only).
pub struct WiresPart {
    wires: Vec<LineVertex>,
    ink: Vec<Vertex>,
    wireframe: Vec<LineVertex>,
    hidden_selected: Vec<LineVertex>,
    moved: Vec<LineVertex>,
    runs: Vec<std::ops::Range<u32>>,
    /// The draw-order bands of `wires` and `wireframe`, and of `ink`.
    bands: Option<Bands>,
    ink_bands: Option<Bands>,
    buffers: Option<WireBuffers>,
}

#[allow(clippy::too_many_arguments)]
fn wires_part(
    wires: &Wires,
    shaded: &[[f32; 4]],
    wireframe: &[[f32; 4]],
    origin: P3,
    selected_owner: &[bool],
    ranks: &[u32],
    styles: &WireStyles,
    exempt: &[u32],
) -> WiresPart {
    let is_selected = |o: u32| selected_owner.get(o as usize) == Some(&true);
    // The shaded-colour quads are built once: dimmed below for the hidden selected
    // edges, then faded for the shaded views (the same values the separate builds had).
    let v = aa_wire_vertices_where(wires, shaded, origin, styles, exempt, |_| true);
    let ink = wire_vertices(wires, shaded, origin);
    let wireframe = aa_wire_vertices_where(wires, wireframe, origin, styles, exempt, |_| true);
    // The selected objects' wires again, dimmed, for where others hide them.
    let (mut k, mut hidden_selected) = (0, Vec::new());
    for (i, &o) in wires.owner.iter().enumerate() {
        let (a, b) = (wires.offsets[i] as usize, wires.offsets[i + 1] as usize);
        let n = 6 * b.saturating_sub(a + 1);
        if is_selected(o) {
            hidden_selected.extend(v[k..k + n].iter().map(|lv| {
                let mut lv = *lv;
                lv.color[3] *= SELECTED_HIDDEN_ALPHA;
                lv
            }));
        }
        k += n;
    }
    WiresPart {
        wires: solid_edges_faded(v, wires),
        ink,
        wireframe,
        hidden_selected,
        moved: moved_wire_vertices(wires, origin, exempt, is_selected),
        runs: unselected_runs(wires, selected_owner, |_| true),
        bands: wire_bands(ranks, wires, 6, |_| true),
        ink_bands: wire_bands(ranks, wires, 2, |_| true),
        buffers: None,
    }
}

/// The selected owners' wires in the selection colour, as a Gumball move drag draws
/// them (today's overlay band: MEASURED `draw_command_preview`, fully SELECTED).
fn moved_wire_vertices(
    wires: &Wires,
    origin: P3,
    exempt: &[u32],
    selected: impl Fn(u32) -> bool,
) -> Vec<LineVertex> {
    let mut v = Vec::new();
    for k in 0..wires.owner.len() {
        if !selected(wires.owner[k]) {
            continue;
        }
        let (a, b) = (wires.offsets[k] as usize, wires.offsets[k + 1] as usize);
        for s in a..b.saturating_sub(1) {
            let (p, q) = (
                f32v(wires.points[s], origin),
                f32v(wires.points[s + 1], origin),
            );
            for side in AA_LINE_CORNERS {
                let (pos, other) = if side.abs() > 1.5 { (q, p) } else { (p, q) };
                v.push(LineVertex {
                    pos,
                    other,
                    side,
                    color: SELECTED,
                    style: [0.0; 3],
                    exempt: owner_exempt(exempt, wires.owner[k]),
                });
            }
        }
    }
    v
}

fn rendered_part(
    wires: &Wires,
    colors: &[[f32; 4]],
    origin: P3,
    keep: &[bool],
    selected_owner: &[bool],
    styles: &WireStyles,
    exempt: &[u32],
) -> (Vec<LineVertex>, Vec<std::ops::Range<u32>>) {
    let kept = |o: u32| keep.get(o as usize).copied().unwrap_or(false);
    // Only the kept owners' quads are built (the same values as building all).
    (
        aa_wire_vertices_where(wires, colors, origin, styles, exempt, kept),
        unselected_runs(wires, selected_owner, kept),
    )
}

/// The grid's pipelines (depth-tested / see-through x multiply / additive), uniform
/// buffer, bind group and quad buffer.
#[allow(clippy::type_complexity)]
fn grid_resources(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> (
    [[wgpu::RenderPipeline; 2]; 2],
    wgpu::Buffer,
    wgpu::BindGroup,
    wgpu::Buffer,
) {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("grid"),
        source: wgpu::ShaderSource::Wgsl(GRID_SHADER.into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("grid"),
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
        label: Some("grid"),
        size: std::mem::size_of::<GridUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("grid"),
        layout: &layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniforms.as_entire_binding(),
        }],
    });
    let quad = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("grid quad"),
        size: (6 * std::mem::size_of::<PicVertex>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("grid"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2];
    // Blender GPU_BLEND_MULTIPLY (dst * src) and GPU_BLEND_ADDITIVE (src * a + dst; the
    // grid writes a = 1).
    let multiply = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::Src,
        operation: wgpu::BlendOperation::Add,
    };
    let additive = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    let make = |see_through: bool, fragment: &str, color: wgpu::BlendComponent| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<PicVertex>() as u64,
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
                    blend: Some(wgpu::BlendState {
                        color,
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            // Two-sided, like the other viewport overlays (grid_render.py docstring).
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(false),
                depth_compare: Some(if see_through {
                    wgpu::CompareFunction::Always
                } else {
                    wgpu::CompareFunction::LessEqual
                }),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        })
    };
    let pipelines = [
        [
            make(false, "fs_multiply", multiply),
            make(false, "fs_additive", additive),
        ],
        [
            make(true, "fs_multiply", multiply),
            make(true, "fs_additive", additive),
        ],
    ];
    (pipelines, uniforms, bind, quad)
}

impl Renderer {
    /// Writes the grid's uniforms and quad for `cam`; `None` when the grid is hidden
    /// (grid_render.py `grid_parameters` returned None), else which pipelines draw it
    /// ([multiply, additive]) and the vertex count. `gradient`: the pane's GradientView
    /// colours.
    fn write_grid(
        &self,
        dev: &Gpu,
        cam: &Camera,
        view_proj: [f32; 16],
        settings: GridSettings,
        gradient: Option<[[f32; 4]; 2]>,
    ) -> Option<([bool; 2], u32)> {
        let p = narwhal_ui_core::grid_render::grid_parameters(settings, GRID_LINE_WIDTH)
            .ok()
            .flatten()?;
        let [bg, bg2] = gradient.unwrap_or([theme_f32("VIEWPORT_BG"); 2]);
        let minor = theme_f32("GRID_MINOR");
        // A gradient can run from darker to lighter than the grid. Multiply darkens and
        // additive lightens a channel to the line's colour, else leaves it: both draw it.
        let passes = match gradient {
            Some(_) => [true; 2],
            None => [grid_multiply(minor, bg), !grid_multiply(minor, bg)],
        };
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        let u = GridUniforms {
            m: view_proj,
            params: [
                p.spacing as f32,
                p.line_count as f32,
                p.major_every as f32,
                p.line_width as f32,
            ],
            bg,
            minor,
            major: theme_f32("GRID_MAJOR"),
            xaxis: theme_f32("AXIS_X"),
            yaxis: theme_f32("AXIS_Y"),
            flags: [
                flag(settings.show_grid),
                flag(settings.show_axes),
                0.0,
                flag(self.format.is_srgb()),
            ],
            bg2,
            pane: match gradient {
                Some(_) => [cam.y0 as f32, cam.height as f32, 0.0, 0.0],
                None => [0.0; 4],
            },
        };
        dev.queue
            .write_buffer(&self.grid_uniforms, 0, bytemuck::bytes_of(&u));
        let quad = grid_quad(cam, p.spacing * p.line_count, self.origin);
        dev.queue
            .write_buffer(&self.grid_quad, 0, bytemuck::cast_slice(&quad));
        Some((passes, 6))
    }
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
    pub fn read_depth(&self, dev: &Gpu) -> Option<Vec<f32>> {
        let msaa = self.msaa.borrow();
        let (size, _, depth) = msaa.as_ref()?;
        let device = &dev.device;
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
        dev.queue.submit([enc.finish()]);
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
    pub fn new(dev: &Gpu, width: u32, height: u32) -> Self {
        let color = dev.device.create_texture(&wgpu::TextureDescriptor {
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
            view_formats: if viewport_format(dev) == FORMAT {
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
            color_view: view(viewport_format(dev)),
            ui_view: view(UI_FORMAT),
            color,
            depth_view: depth_view(dev, width, height),
        }
    }

    /// RGBA8 rows, top to bottom.
    pub fn read(&self, dev: &Gpu) -> Vec<u8> {
        let row = self.width * 4;
        let padded = row.div_ceil(256) * 256;
        let buffer = dev.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (padded * self.height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = dev.device.create_command_encoder(&Default::default());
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
        dev.queue.submit([enc.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = dev.device.poll(wgpu::PollType::wait_indefinitely());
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

#[cfg(test)]
mod present_tests {
    /// A frame must not queue behind vertical sync (see [`super::PRESENT_MODE`]).
    #[test]
    fn frames_do_not_wait_for_vertical_sync() {
        assert!(!matches!(
            super::PRESENT_MODE,
            wgpu::PresentMode::AutoVsync | wgpu::PresentMode::Fifo | wgpu::PresentMode::FifoRelaxed
        ));
    }

    /// [`super::drop_later`] frees what it is given, and never on the calling thread.
    #[test]
    fn replaced_scene_data_is_freed_off_the_event_loop() {
        struct Probe(std::sync::mpsc::Sender<std::thread::ThreadId>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.0.send(std::thread::current().id()).ok();
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..3 {
            super::drop_later((Probe(tx.clone()), vec![0u8; 1 << 20]));
        }
        drop(tx);
        let ids: Vec<_> = (0..3)
            .map(|_| {
                rx.recv_timeout(std::time::Duration::from_secs(10))
                    .expect("not freed")
            })
            .collect();
        assert!(
            ids.iter().all(|t| *t != std::thread::current().id()),
            "freed on the calling thread"
        );
    }
}

#[cfg(test)]
mod gpu_error_tests {
    use super::Gpu;

    /// MEASURED 2026-12-22: `wgpu error: Out of Memory` (wgpu_core.rs:1637) panicked the
    /// host. An uncaptured GPU error is logged and counted; the host keeps running.
    #[test]
    fn an_uncaptured_gpu_error_does_not_panic() {
        let dev = match Gpu::new(None, Gpu::instance()) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("{e}: skipped");
                return;
            }
        };
        let too_big = dev.device.limits().max_texture_dimension_2d + 1;
        let _bad = dev.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("deliberately invalid"),
            size: wgpu::Extent3d {
                width: too_big,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let _ = dev.device.poll(wgpu::PollType::wait_indefinitely());
        assert_eq!(dev.errors().count(), 1, "the error was recorded");
        assert!(
            !dev.take_out_of_memory(),
            "a validation error is not out-of-memory"
        );
    }
}

#[cfg(test)]
mod solid_edge_tests {
    use super::*;

    /// MEASURED today's shaded views: a solid's edges are lighter than a curve
    /// (alpha [`SOLID_EDGE_ALPHA`]); curves keep the owner colour's own alpha.
    #[test]
    fn shaded_solid_edges_fade_and_curves_do_not() {
        let w = Wires {
            points: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0]],
            offsets: vec![0, 2, 4],
            owner: vec![0, 0],
            tint: vec![None, None],
            solid_edge: vec![false, true],
            ..Default::default()
        };
        let v = solid_edges_faded(
            aa_wire_vertices(&w, &[[0.0, 0.0, 0.0, 1.0]], [0.0; 3], &[]),
            &w,
        );
        assert_eq!(v.len(), 12);
        assert!(v[..6].iter().all(|x| x.color[3] == 1.0));
        assert!(v[6..].iter().all(|x| x.color[3] == SOLID_EDGE_ALPHA));
        const { assert!(SOLID_EDGE_ALPHA < 1.0) };
    }
}

#[cfg(test)]
mod selected_outline_tests {
    use super::*;

    /// The per-owner full scan these outlines had, kept as the reference.
    fn by_scan(
        shaded: &Shaded,
        selected: &[u32],
        colors: &[[f32; 4]],
        origin: P3,
    ) -> Vec<(OutlineEdge, [f32; 4])> {
        let mut out = Vec::new();
        for &owner in selected {
            let Some(&color) = colors.get(owner as usize) else {
                continue;
            };
            if color[3] <= 0.0 {
                continue;
            }
            let tris: Vec<[Vertex; 3]> = shaded
                .triangles
                .iter()
                .zip(&shaded.owner)
                .filter(|(_, o)| **o == owner)
                .map(|(t, _)| {
                    t.map(|i| {
                        let n = shaded.normals[i as usize];
                        Vertex {
                            pos: f32v(shaded.positions[i as usize], origin),
                            normal: [n[0] as f32, n[1] as f32, n[2] as f32],
                            color,
                            render: rgba8(color),
                            exempt: 0,
                        }
                    })
                })
                .collect();
            out.extend(
                outline_edges(tris.iter())
                    .into_iter()
                    .filter(OutlineEdge::may_flip)
                    .map(|g| (g, color)),
            );
        }
        out
    }

    /// Owners' fans interleaved in the triangle list; selections unsorted, with a hidden
    /// (alpha 0) owner, an owner past the colours and one with no triangles.
    #[test]
    fn grouped_outlines_are_the_scanned_outlines() {
        let mut s = Shaded::default();
        for k in 0..60u32 {
            let a = k as f64 * 0.37;
            s.positions.push([
                a.cos() * (1.0 + (k % 3) as f64),
                a.sin(),
                (k % 5) as f64 * 0.2,
            ]);
            s.normals.push([0.0, (k % 2) as f64, 1.0 - (k % 2) as f64]);
        }
        for t in 0..90u32 {
            s.triangles.push([t % 60, (t + 1) % 60, (t * 7 + 3) % 60]);
            s.owner.push(t % 9);
            s.tint.push(None);
        }
        let mut colors = vec![[1.0, 1.0, 0.0, 1.0]; 10];
        colors[4][3] = 0.0;
        let origin = [0.5, -0.25, 0.0];
        for sel in [
            vec![8, 2, 5, 0],
            vec![4, 1],
            vec![9, 3],
            vec![12, 6],
            (0..9).rev().collect(),
        ] {
            let want = by_scan(&s, &sel, &colors, origin);
            assert_eq!(selected_outline(&s, &sel, &colors, origin), want, "{sel:?}");
            if sel.contains(&8) {
                assert!(!want.is_empty(), "fixture: {sel:?} outlines something");
            }
        }
    }
}

#[cfg(test)]
#[path = "render_outline_tests.rs"]
mod outline_tests;

// Solids (cylinders, spheres) need the exact build.
#[cfg(all(test, feature = "exact"))]
#[path = "render_perf_tests.rs"]
mod perf_tests;

// Boxes, cylinders and spheres need the exact build.
#[cfg(all(test, feature = "exact"))]
#[path = "render_worker_tests.rs"]
mod worker_tests;

#[cfg(test)]
#[path = "special_tests.rs"]
mod special_tests;

#[cfg(test)]
#[path = "render_frame_tests.rs"]
mod frame_tests;

#[cfg(test)]
mod analysis_colour_tests {
    use super::*;

    /// DraftAngleAnalysis' colour replaces the vertex's face colour in shaded and
    /// Rendered panes, keeping the object's alpha; other vertices keep theirs.
    #[test]
    fn analysis_colour_replaces_the_face_colour_per_vertex() {
        let shaded = Shaded {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            triangles: vec![[0, 1, 2]],
            owner: vec![0],
            ..Default::default()
        };
        let grey = [0.5, 0.5, 0.5, 1.0];
        let part = scene_part(
            &mut OutlineCache::default(),
            &mut Default::default(),
            [0.0; 3],
            &shaded,
            &[grey],
            &[grey],
            &[],
            &[],
            &[],
            &[Some([1.0, 0.0, 0.0, 1.0]), None, Some([0.0, 0.0, 1.0, 0.5])],
            &[],
        );
        let v = part.vertices;
        assert_eq!(v[0].color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(v[0].render, [255, 0, 0, FALSE_COLOR]);
        assert_eq!(v[1].render[3], OWN_COLOR);
        assert_eq!(v[1].color, grey);
        assert_eq!(v[2].color, [0.0, 0.0, 1.0, 1.0]);
    }
}

#[cfg(test)]
#[path = "render_linetype_tests.rs"]
mod linetype_tests;
