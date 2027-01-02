// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipping planes and lights as the host shows them.
//!
//! Both are document objects (host_document `special`), drawn as wire widgets: they pick,
//! snap and move like any other object, and a move goes through the document's exact
//! transform. They are never manufacturable geometry.
//!
//! * A clipping plane clips the viewports it names on the GPU (the renderer discards every
//!   fragment on its clipped side, [`crate::render::MAX_CLIPS`] per view). MEASURED
//!   openNURBS ON_ClippingPlaneInfo: a point is visible where the plane equation is <= 0, so
//!   the side the normal points to is hidden. The widget is its rectangle and an arrow
//!   toward the visible side (the reference's direction indicator points to the visible
//!   side).
//! * A light that is on lights the Rendered display when the document has any (else the
//!   headlight does). OURS: the widgets' shapes and sizes (a point light's star, a spot
//!   light's cone to its target, a directional light's arrow, a rectangular light's
//!   rectangle with its direction, a linear light's line with a ring at each end).
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_host_document::display::{self as d, ClippingPlane, Light};

/// An enabled clipping plane: `equation` `(n, d)` with `n . p + d > 0` on the clipped side,
/// and the viewport ids it clips.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub id: [u8; 16],
    pub equation: [f64; 4],
    pub viewports: Vec<[u8; 16]>,
    /// The shown objects it does not clip (its Objects Clipped lists; MEASURED help:
    /// commands/clippingplane "Controls clipping state by objects or layers").
    pub spares: Vec<[u8; 16]>,
}

/// A light that is on, as Rendered uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneLight {
    /// openNURBS ON::light_style.
    pub style: u32,
    pub location: [f64; 3],
    /// Unit direction (directional and spot lights).
    pub direction: [f64; 3],
    /// A spot light's cone half angle (radians); 0 otherwise.
    pub spot_angle: f64,
    /// Linear RGB times intensity.
    pub color: [f32; 3],
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn norm(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}
fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = norm(a);
    if l > 0.0 {
        scale(a, 1.0 / l)
    } else {
        [0.0, 0.0, -1.0]
    }
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
/// Two unit vectors perpendicular to unit `n` (and to each other).
fn frame(n: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let a = if n[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let x = unit(cross(n, a));
    (x, cross(n, x))
}

/// A circle of radius `r` about `c` in the plane of `x`, `y`, as a closed polyline.
fn circle(c: [f64; 3], x: [f64; 3], y: [f64; 3], r: f64) -> Vec<[f64; 3]> {
    (0..=32)
        .map(|k| {
            let t = k as f64 / 32.0 * std::f64::consts::TAU;
            add(c, add(scale(x, r * t.cos()), scale(y, r * t.sin())))
        })
        .collect()
}

/// An arrow from `a` to `b` with a head of size `h`.
fn arrow(a: [f64; 3], b: [f64; 3], h: f64) -> Vec<Vec<[f64; 3]>> {
    let dir = unit([b[0] - a[0], b[1] - a[1], b[2] - a[2]]);
    let (x, y) = frame(dir);
    let back = add(b, scale(dir, -h));
    let mut out = vec![vec![a, b]];
    for s in [x, y, scale(x, -1.0), scale(y, -1.0)] {
        out.push(vec![b, add(back, scale(s, 0.4 * h))]);
    }
    out
}

fn widget(lines: Vec<Vec<[f64; 3]>>) -> Geometry {
    Geometry::Annotation {
        lines,
        text: None,
        strokes: Vec::new(),
        mask: None,
    }
}

/// A clipping plane's widget: its rectangle, its diagonals' centre cross and an arrow from
/// the centre toward the visible side.
pub fn clipping_plane_widget(c: &ClippingPlane) -> Geometry {
    let k = c.corners();
    let mut lines = vec![vec![k[0], k[1], k[2], k[3], k[0]]];
    let centre = scale(add(add(k[0], k[1]), add(k[2], k[3])), 0.25);
    let size = norm([k[2][0] - k[0][0], k[2][1] - k[0][1], k[2][2] - k[0][2]]);
    let n = unit(c.plane[3]);
    // The visible side is opposite the normal.
    let tip = add(centre, scale(n, -0.2 * size));
    lines.extend(arrow(centre, tip, 0.06 * size));
    // MEASURED (help: commands/clippingplane): the depth point "Only visible when Custom
    // Depth is enabled. The length of the dotted line is the depth distance". OURS: the
    // line runs from the centre toward the visible side in dashes of a twentieth of the
    // widget's size, and the point is a small cross.
    if let Some(p) = depth_point(c) {
        let dash = (0.05 * size).max(1e-9);
        let steps = (c.depth / dash).floor() as usize;
        for k in (0..steps.min(2000)).step_by(2) {
            let a = add(centre, scale(n, -(k as f64) * dash));
            let b = add(centre, scale(n, -((k + 1) as f64 * dash).min(c.depth)));
            lines.push(vec![a, b]);
        }
        let (x, y) = frame(n);
        let h = 0.03 * size;
        lines.push(vec![add(p, scale(x, -h)), add(p, scale(x, h))]);
        lines.push(vec![add(p, scale(y, -h)), add(p, scale(y, h))]);
    }
    widget(lines)
}

/// ON::SectionLabelStyle values (openNURBS opennurbs_defines.h): a clipping plane's label.
pub const LABEL_NONE: u8 = 0;
pub const LABEL_DOT: u8 = 1;
pub const LABEL_TEXT: u8 = 2;

/// A clipping plane's widget with its name label. MEASURED (help: commands/clippingplane,
/// Label): "Displays the name in viewports if the Clipping Plane was given a name" -- None,
/// Dot ("There is no control over the font and size for the dot labels") or Text
/// ("Displays the name as Text near the direction indicators"). OURS: the dot sits at the
/// arrow's tip (drawn by the same screen label as a text dot); the text starts there, in
/// the plane's own x/y axes, a twentieth of the widget's size high.
pub fn labelled_clipping_plane_widget(c: &ClippingPlane, name: &str, style: u8) -> Geometry {
    let mut g = clipping_plane_widget(c);
    let name = name.trim();
    if name.is_empty() || !matches!(style, LABEL_DOT | LABEL_TEXT) {
        return g;
    }
    let k = c.corners();
    let size = norm([k[2][0] - k[0][0], k[2][1] - k[0][1], k[2][2] - k[0][2]]);
    let tip = add(clip_centre(c), scale(unit(c.plane[3]), -0.2 * size));
    if let Geometry::Annotation { text, strokes, .. } = &mut g {
        *text = Some((tip, name.to_string()));
        if style == LABEL_TEXT {
            let h = (0.05 * size).max(1e-6);
            *strokes = crate::strokefont::strokes(name, tip, unit(c.plane[1]), unit(c.plane[2]), h);
        }
    }
    g
}

/// The centre of a clipping plane's rectangle.
pub fn clip_centre(c: &ClippingPlane) -> [f64; 3] {
    let k = c.corners();
    scale(add(add(k[0], k[1]), add(k[2], k[3])), 0.25)
}

/// A custom-depth clipping plane's depth point: `depth` from the centre toward the visible
/// side (None without custom depth). OURS: measured from the rectangle's centre.
pub fn depth_point(c: &ClippingPlane) -> Option<[f64; 3]> {
    c.depth_enabled
        .then(|| add(clip_centre(c), scale(unit(c.plane[3]), -c.depth.max(0.0))))
}

/// The depth a pointer ray `(o, d)` gives plane `c`: the distance from the centre toward
/// the visible side of the ray's closest point on the normal line (at least 0; None when
/// the ray runs along the normal).
pub fn depth_from_ray(c: &ClippingPlane, o: [f64; 3], d: [f64; 3]) -> Option<f64> {
    let centre = clip_centre(c);
    let n = unit(c.plane[3]);
    let p = crate::snap::ray_axis_point(o, d, centre, n)?;
    let along = (0..3).map(|i| (p[i] - centre[i]) * -n[i]).sum::<f64>();
    Some(along.max(0.0))
}

/// A light's widget (see the module notes).
pub fn light_widget(l: &Light) -> Geometry {
    let p = l.location;
    let dir = l.direction;
    let len = norm(dir);
    let mut lines = Vec::new();
    match l.style {
        d::LIGHT_SPOT | 6 => {
            let n = unit(dir);
            let (x, y) = frame(n);
            let base = add(p, dir);
            let r = len * l.spot_angle.clamp(0.0, 1.5).tan();
            let ring = circle(base, x, y, r);
            for q in [0, 8, 16, 24] {
                lines.push(vec![p, ring[q]]);
            }
            lines.push(ring);
            lines.push(vec![p, base]);
        }
        d::LIGHT_DIRECTIONAL | 4 => {
            let size = if len > 0.0 { len } else { 1.0 };
            let end = add(p, scale(unit(dir), size));
            lines.extend(arrow(p, end, 0.15 * size));
            let (x, y) = frame(unit(dir));
            lines.push(circle(p, x, y, 0.15 * size));
        }
        d::LIGHT_LINEAR => {
            let end = add(p, l.length);
            let (x, y) = frame(unit(l.length));
            let r = 0.05 * norm(l.length);
            lines.push(vec![p, end]);
            lines.push(circle(p, x, y, r));
            lines.push(circle(end, x, y, r));
        }
        d::LIGHT_RECTANGULAR => {
            let (a, b) = (l.length, l.width);
            let k = [p, add(p, a), add(add(p, a), b), add(p, b)];
            lines.push(vec![k[0], k[1], k[2], k[3], k[0]]);
            let centre = add(p, scale(add(a, b), 0.5));
            let size = norm(a).max(norm(b)).max(1e-9);
            lines.extend(arrow(
                centre,
                add(centre, scale(unit(dir), 0.5 * size)),
                0.1 * size,
            ));
        }
        _ => {
            // A point light: three axis rays either way and three rings.
            let r = 0.5;
            for a in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
                lines.push(vec![add(p, scale(a, -r)), add(p, scale(a, r))]);
            }
            lines.push(circle(p, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0.5 * r));
            lines.push(circle(p, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], 0.5 * r));
            lines.push(circle(p, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], 0.5 * r));
        }
    }
    widget(lines)
}

/// sRGB byte -> linear.
fn linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The shown clipping planes and lights of `doc` into `shown` (enabled planes and lights
/// that are on), and the opened file's viewport ids.
pub fn collect(doc: &hd::Document, shown: &mut crate::document::Document) {
    shown.clips.clear();
    shown.lights.clear();
    for o in &shown.objects {
        let id = hd::Id(o.id);
        if let Some(c) = doc.clipping_plane(id) {
            if c.enabled {
                let spares: Vec<[u8; 16]> = if c.participation.enabled {
                    shown
                        .objects
                        .iter()
                        .filter(|x| !doc.clip_applies(&c, hd::Id(x.id)))
                        .map(|x| x.id)
                        .collect()
                } else {
                    Vec::new()
                };
                // Custom depth adds the far side of the visible slab as a second plane.
                for equation in c.equations() {
                    shown.clips.push(Clip {
                        id: o.id,
                        equation,
                        viewports: c.viewports.iter().map(|v| v.0).collect(),
                        spares: spares.clone(),
                    });
                }
            }
        } else if let Some(l) = doc.light(id) {
            if l.on && l.style != 10 {
                let i = l.intensity.max(0.0) as f32;
                shown.lights.push(SceneLight {
                    style: l.style,
                    location: match l.style {
                        d::LIGHT_RECTANGULAR | d::LIGHT_LINEAR => {
                            add(l.location, scale(add(l.length, l.width), 0.5))
                        }
                        _ => l.location,
                    },
                    direction: unit(l.direction),
                    spot_angle: if matches!(l.style, d::LIGHT_SPOT | 6) {
                        l.spot_angle
                    } else {
                        0.0
                    },
                    color: [
                        linear(l.color[0]) * i,
                        linear(l.color[1]) * i,
                        linear(l.color[2]) * i,
                    ],
                });
            }
        }
    }
    shown.view_ids = doc.viewport_views().iter().map(|v| v.id.0).collect();
    collect_sections(doc, shown);
}

/// The id the host gives pane `k` in a saved file's viewport table.
pub fn view_id(k: usize) -> [u8; 16] {
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&(k as u64 + 1).to_le_bytes());
    id[8..].copy_from_slice(b"nwview\x40\x80");
    id
}

/// Whether `c` clips pane `k` (its host id, or the opened file's id for it).
fn clips_view(doc: &crate::document::Document, c: &Clip, k: usize) -> bool {
    let mine = view_id(k);
    let file = doc.view_ids.get(k).copied();
    c.viewports.iter().any(|v| *v == mine || Some(*v) == file)
}

/// The clipping planes that are on and clip pane `k`.
pub fn planes_clipping(doc: &crate::document::Document, k: usize) -> Vec<[u8; 16]> {
    doc.clips
        .iter()
        .filter(|c| clips_view(doc, c, k))
        .map(|c| c.id)
        .collect()
}

/// The plane equations clipping pane `k`.
pub fn view_clips(doc: &crate::document::Document, k: usize) -> Vec<[f64; 4]> {
    doc.clips
        .iter()
        .filter(|c| clips_view(doc, c, k))
        .map(|c| c.equation)
        .collect()
}

/// The renderer's clipping slots: every shown plane equation in document order (the
/// first [`crate::render::MAX_CLIPS`] are used; OURS), and the mask of those clipping
/// pane `k` (bit s: slot s).
pub fn clip_slots(doc: &crate::document::Document, k: usize) -> (Vec<[f64; 4]>, u32) {
    slots_where(doc, |c| clips_view(doc, c, k))
}

/// [`clip_slots`] of the viewport with one of these ids (a detail of a layout page).
pub fn clip_slots_of(doc: &crate::document::Document, ids: &[[u8; 16]]) -> (Vec<[f64; 4]>, u32) {
    slots_where(doc, |c| c.viewports.iter().any(|v| ids.contains(v)))
}

fn slots_where(
    doc: &crate::document::Document,
    clips: impl Fn(&Clip) -> bool,
) -> (Vec<[f64; 4]>, u32) {
    let mut mask = 0u32;
    for (s, c) in doc.clips.iter().take(crate::render::MAX_CLIPS).enumerate() {
        if clips(c) {
            mask |= 1 << s;
        }
    }
    (doc.clips.iter().map(|c| c.equation).collect(), mask)
}

/// Per shown object: the clipping slots that do not clip it (bit s: slot s of
/// [`clip_slots`]), from the planes' Objects Clipped lists.
pub fn exempt_masks(doc: &crate::document::Document) -> Vec<u32> {
    let mut out = vec![0u32; doc.objects.len()];
    // A section fill lies in its own plane: that plane never clips it (bit s), and it is
    // drawn only in the views that plane clips (bit 8 + s, the shader's clip_dist).
    for f in &doc.sections {
        if let Some(k) = doc.objects.iter().position(|o| o.id == f.id) {
            out[k] |= (1 << f.slot) | (1 << (8 + f.slot));
        }
    }
    for (s, c) in doc.clips.iter().take(crate::render::MAX_CLIPS).enumerate() {
        if c.spares.is_empty() {
            continue;
        }
        for (k, o) in doc.objects.iter().enumerate() {
            if c.spares.contains(&o.id) {
                out[k] |= 1 << s;
            }
        }
    }
    out
}

/// A clipping plane's section fill of one solid ([`collect`]): the fill object `id` in the
/// shown document, the clipping slot of the plane that makes it, and its boundary's wire
/// colour (None: Boundary Show is off).
#[derive(Clone, Debug, PartialEq)]
pub struct SectionFill {
    pub id: [u8; 16],
    pub slot: usize,
    pub boundary: Option<[u8; 4]>,
}

/// ON::SectionAttributesSource values (openNURBS opennurbs_defines.h).
pub const SECTION_FROM_LAYER: u8 = 0;
pub const SECTION_FROM_OBJECT: u8 = 1;
pub const SECTION_FROM_PARENT: u8 = 2;
pub const SECTION_FROM_PLANE: u8 = 3;
/// ON_SectionStyle::SectionBackgroundFillMode values.
pub const FILL_NONE: u8 = 0;
pub const FILL_VIEWPORT: u8 = 1;
pub const FILL_SOLID: u8 = 2;

/// The section style that fills `object`'s cut by the clipping plane `plane`. MEASURED
/// (help: properties/object, Section Style): By Layer, By Parent, By Clipping Plane
/// ("filled by the clipping plane's Section Style") or Custom (the object's own); MEASURED
/// (commands/clippingplane): a plane's own style is By Layer or Custom. OURS: layer and
/// parent section styles are not read yet, so By Layer and By Parent fall through to the
/// clipping plane's style, and a plane By Layer offers none (no fill).
pub fn section_style_for(
    object: &hd::Attributes,
    plane: &hd::Attributes,
) -> Option<hd::SectionStyle> {
    // MEASURED openNURBS (ON_3dmObjectAttributes::Write): a custom style equal to the
    // default is not written, so Custom with none is the default style (Viewport fill).
    for a in [object, plane] {
        if a.section_source == SECTION_FROM_OBJECT {
            return Some(a.section_style.clone().unwrap_or_default());
        }
    }
    None
}

/// The id of the fill of `object` cut by plane `clip` (OURS: a fixed mix of the two ids,
/// marked so it can never be a document object's).
pub fn section_fill_id(clip: &[u8; 16], object: &[u8; 16]) -> [u8; 16] {
    let mut id = [0u8; 16];
    for k in 0..16 {
        id[k] = clip[k] ^ object[(k + 5) % 16].rotate_left(3);
    }
    id[6] = 0x5e;
    id[7] = 0xc7;
    id
}

/// The exact section fills of the shown solids (MEASURED help: view_display_mode
/// clippingplanes, "When a clipping plane intersects a 3-D object and the section is
/// closed, the section is filled"; popup sectionstyle, Pattern None / solid / hatch). Each
/// is an exact OCCT plane section of the solid (geometry_core `plane_section`: the planar
/// face(s) of the solid in the plane), shown as a locked, unpickable solid drawn only in the
/// views the plane clips; its edges are the section boundary. OURS: only exact solids are
/// filled; Viewport fill uses the object's display colour; a hatch pattern is not drawn
/// (only its background fill); a custom depth's far side is not filled.
fn collect_sections(doc: &hd::Document, shown: &mut crate::document::Document) {
    use base64::Engine as _;
    // Made again each time: the previous fills leave first.
    let old: std::collections::HashSet<[u8; 16]> = shown.sections.drain(..).map(|f| f.id).collect();
    if !old.is_empty() {
        shown.objects.retain(|o| !old.contains(&o.id));
        shown.locked.retain(|id| !old.contains(id));
    }
    let mut slot = 0usize;
    let mut fills = Vec::new();
    for o in &shown.objects {
        let Some(c) = doc.clipping_plane(hd::Id(o.id)) else {
            continue;
        };
        if !c.enabled {
            continue;
        }
        let here = slot;
        slot += c.equations().len();
        if here >= crate::render::MAX_CLIPS || c.viewports.is_empty() {
            continue;
        }
        let Some(plane_attrs) = doc.object(hd::Id(o.id)).map(|p| p.attributes.clone()) else {
            continue;
        };
        for s in &shown.objects {
            let Geometry::Solid(source) = &s.geometry else {
                continue;
            };
            let Some(obj) = doc.object(hd::Id(s.id)) else {
                continue;
            };
            if !doc.clip_applies(&c, hd::Id(s.id)) {
                continue;
            }
            let Some(style) = section_style_for(&obj.attributes, &plane_attrs) else {
                continue;
            };
            let color = match (style.fill, style.fill_color) {
                (FILL_SOLID, Some(c)) => c,
                (FILL_SOLID | FILL_VIEWPORT, _) => s.color,
                _ => continue,
            };
            let operand = match (&obj.master, source) {
                (Some(m), _) => {
                    let data = base64::engine::general_purpose::STANDARD.encode(&m.bintools[..]);
                    serde_json::json!({"kind": "native_master", "data": data})
                }
                (None, crate::exact::Source::Recipe(r)) => match serde_json::from_str(r) {
                    Ok(v) => v,
                    Err(_) => continue,
                },
                (None, crate::exact::Source::Master(b)) => {
                    let data = base64::engine::general_purpose::STANDARD.encode(b);
                    serde_json::json!({"kind": "native_master", "data": data})
                }
            };
            let recipe = serde_json::json!({
                "kind": "plane_section",
                "a": operand,
                "origin": c.plane[0],
                "normal": c.plane[3],
            });
            let id = section_fill_id(&o.id, &s.id);
            fills.push(crate::document::Object {
                id,
                color,
                geometry: Geometry::Solid(crate::exact::Source::Recipe(recipe.to_string())),
            });
            shown.sections.push(SectionFill {
                id,
                slot: here,
                boundary: style
                    .boundary_visible
                    .then(|| style.boundary_color.unwrap_or(color)),
            });
        }
    }
    for f in fills {
        shown.locked.insert(f.id);
        shown.objects.push(f);
    }
}
