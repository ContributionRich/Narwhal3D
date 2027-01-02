// SPDX-License-Identifier: GPL-3.0-or-later
//! CageEdit (#1303): bind captive objects to a control cage and re-deform them when
//! the cage's points are edited.
//!
//! Ported from `narwhal3d/surface_commands.py` (`CageEditCmd`) and `narwhal3d/cage.py`,
//! extended to the measured prompt flow: captives -> `Select control object`
//! (BoundingBox Line Rectangle Box Deformation PreserveStructure Rigid, or an existing
//! cage / a line picked as the control object) -> `Coordinate system` (CPlane World
//! 3Point, ObjectPlane for coplanar captives) -> `Cage parameters` (PointCount/Degree for
//! one direction, U/V for two, X/Y/Z for three) -> `Region to edit` (Global Local Other).
//! The cage frame, lattice and affine detection are `pure_core::cage`, and the controller
//! axes are command_core's `cage_session` (`ControllerModeV1`). The cage is a degree-1
//! polyline whose vertices are the lattice points in serpentine order (a flat cage: a NURBS surface), carrying its
//! binding as object user text (`Narwhal3D:Cage`), created as ONE Undo step.
//!
//! The binding is stored as today's app stores it: a JSON object (`origin`, `axes`,
//! `degrees`, `counts`, `captives`) as the cage polyline's GEOMETRY user text, each
//! captive `{"id", "rest"}` where `rest` is the standalone object encoding of the
//! captive's openNURBS archive as it was when caged. The command's options follow as a
//! VERSIONED `narwhal` object (`version` 2: deformation, preserveStructure, rigid,
//! region); a binding without it (today's app) is the legacy mode: Fast, structure kept,
//! not rigid, Global.
//!
//! Editing cage points (`move_points`) rebuilds every captive from its REST copy in the
//! SAME Undo step, as `cage.refresh` does:
//! * Rigid=Yes: the captive is translated, exactly, by the influence-weighted cage
//!   displacement of its bounding-box centre (OURS: translation only), so every kind of
//!   object -- solids included -- follows exactly.
//! * Global region and a lattice that is an affine image of the rest lattice, with every
//!   point of the captive inside the cage: the captive becomes its rest copy under that
//!   affine map, exactly (a solid replayed from its recipe; anything else through
//!   openNURBS's exact transform of the archive).
//! * Anything else takes the APPROX control-point route for points, meshes, curves and
//!   untrimmed surfaces: Fast (or PreserveStructure=Yes) keeps the NURBS structure
//!   (degree, knots, weights); Accurate with PreserveStructure=No first refines the
//!   knots exactly (knot insertion) until the measured deviation from the exact
//!   deformation is within the model tolerance (or a refinement limit is reached). The
//!   history names the route and reports the measured maximum deviation. Trimmed
//!   surfaces, polysurfaces and solids (an exact recipe, or an OCCT master kept in the
//!   binding as `rest.master`) take the exact OCCT route of `crate::cage_exact`:
//!   converted to NURBS, poles mapped, faces, trims and edges kept, refused by name
//!   unless valid (and airtight when the rest copy was). Nothing is ever faceted.
//!
//! A flat (2-D) cage is a real NURBS surface (`surface_cage`), a 1-D or 3-D cage the
//! serpentine polyline; both carry the same binding.
//!
//! Regions: Global is the cage polynomial everywhere, EXTRAPOLATED outside the box
//! (MEASURED reference). Local on a 3-D (Box/BoundingBox) cage asks only the falloff and
//! scales the Global displacement by the product over the axes of `1 - smoothstep(s)`, `s`
//! the distance outside the box along the axis over the falloff (MEASURED reference).
//! Otherwise (influence weight w, the displacement scaled by w): Local on a Line or
//! Rectangle cage w = 1 within `radius` of the cage, falling to 0 at `radius + falloff`
//! by `1 - 3t^2 + 2t^3`; Other (Sphere, Cylinder, Box) the same law SQUARED about the
//! region's solid. DERIVED from reference samples; those laws are unmeasured.
//! Outside the cage such a point takes the
//! displacement of its nearest cage point.
//!
//! A cage moved as a whole object leaves its captives where they are (today's app
//! refreshes only on cage POINT edits); the next point edit then rebuilds them from the
//! rest copies against the moved cage, as today.
//!
//! OURS: a solid's inside test uses its exact tight bounding box corners; a solid with
//! an exact master but no recipe is refused at creation (its rest copy could not be
//! rebuilt exactly).
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_command_core::other_commands::cage_session::v1::{
    ControllerModeV1 as Ctl, MAX_CAGE_POINT_COUNT,
};
use narwhal_pure_core::cage::Cage;
use std::cell::RefCell;

pub(crate) const CAGE_KEY: &str = "Narwhal3D:Cage";
/// `cage.CAGE_DEFORM_KEY` / `CAGE_AFFINE_VALUE`: set on a captive rebuilt by an exact
/// affine cage move.
pub(crate) const CAGE_DEFORM_KEY: &str = "Narwhal3D:CageDeformation";
const CAGE_AFFINE_VALUE: &str = "affine";
const LIMITATION: &str = "Global leaves points outside the cage where they are; a \
                          non-affine edit maps control points, so it approximates curves, \
                          surfaces and solids (deviation reported).";
const NON_AFFINE: &str = "CageEdit: deforming a polysurface or trimmed surface without \
                          an exact master by a non-affine cage edit is not implemented yet \
                          (Rigid=Yes moves it exactly); nothing was moved";
const CONTROLLERS: [Ctl; 4] = [Ctl::BoundingBox, Ctl::Line, Ctl::Rectangle, Ctl::Box];
const PARAMS: [&str; 6] = [
    "XPointCount",
    "YPointCount",
    "ZPointCount",
    "XDegree",
    "YDegree",
    "ZDegree",
];
/// OURS: refinement levels (each halves every knot span) for Accurate.
const REFINE_LEVELS: usize = 6;
/// OURS: no refinement past this many control points.
const REFINE_MAX_CVS: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Captives,
    Control,
    Pick(usize),
    Coords,
    ThreePoint(usize),
    Params,
    Region,
    OtherKind,
    RegionStep(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Coord {
    World,
    CPlane,
    ThreePoint,
    ObjectPlane,
}

/// The region a cage edit influences.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RegionKind {
    Global,
    Local,
    Sphere,
    Cylinder,
    Box,
}

impl RegionKind {
    fn label(self) -> &'static str {
        match self {
            RegionKind::Global => "Global",
            RegionKind::Local => "Local",
            RegionKind::Sphere => "Sphere",
            RegionKind::Cylinder => "Cylinder",
            RegionKind::Box => "Box",
        }
    }
    fn parse(s: &str) -> Option<RegionKind> {
        [
            RegionKind::Global,
            RegionKind::Local,
            RegionKind::Sphere,
            RegionKind::Cylinder,
            RegionKind::Box,
        ]
        .into_iter()
        .find(|k| k.label() == s)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RStep {
    Point(&'static str),
    Radius,
    Falloff,
}

/// A Box or BoundingBox controller: a 3-D cage.
fn solid_controller(c: Ctl) -> bool {
    matches!(c, Ctl::Box | Ctl::BoundingBox)
}

/// The region's prompts; `solid`: a Box or BoundingBox controller (a 3-D cage).
fn region_steps(k: RegionKind, solid: bool) -> &'static [RStep] {
    match k {
        RegionKind::Global => &[],
        // MEASURED (reference, Box control): Local asks only "Falloff distance". A Line
        // or Rectangle cage keeps its radius (its falloff metric is unmeasured).
        RegionKind::Local if solid => &[RStep::Falloff],
        RegionKind::Local => &[RStep::Radius, RStep::Falloff],
        RegionKind::Sphere => &[
            RStep::Point("Center of sphere:"),
            RStep::Radius,
            RStep::Falloff,
        ],
        RegionKind::Cylinder => &[
            RStep::Point("Center of base:"),
            RStep::Radius,
            RStep::Point("End of cylinder:"),
            RStep::Falloff,
        ],
        RegionKind::Box => &[
            RStep::Point("First corner of box:"),
            RStep::Point("Opposite corner of box:"),
            RStep::Falloff,
        ],
    }
}

/// Where a cage edit acts and how strongly (see the module doc).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Influence {
    pub kind: RegionKind,
    pub points: Vec<P3>,
    pub radius: f64,
    pub falloff: f64,
}

impl Influence {
    pub(crate) fn global() -> Influence {
        Influence {
            kind: RegionKind::Global,
            points: Vec::new(),
            radius: 0.0,
            falloff: 0.0,
        }
    }

    /// The influence weight at `p` for the rest cage `cage`.
    pub(crate) fn weight(&self, cage: &Cage, p: P3) -> f64 {
        let smooth = |outside: f64| -> f64 {
            if outside <= 0.0 {
                1.0
            } else if self.falloff <= 0.0 || outside >= self.falloff {
                0.0
            } else {
                let t = outside / self.falloff;
                1.0 - 3.0 * t * t + 2.0 * t * t * t
            }
        };
        let sq = |w: f64| w * w;
        let pt = |k: usize| self.points.get(k).copied().unwrap_or([0.0; 3]);
        match self.kind {
            RegionKind::Global => 1.0,
            RegionKind::Local => smooth(dist(p, clamp_to_cage(cage, p)) - self.radius),
            RegionKind::Sphere => sq(smooth(dist(p, pt(0)) - self.radius)),
            RegionKind::Cylinder => {
                let (a, b) = (pt(0), pt(1));
                let axis = sub(b, a);
                let len2 = dot(axis, axis);
                let t = if len2 > 0.0 {
                    dot(sub(p, a), axis) / len2
                } else {
                    0.0
                };
                let foot = add(a, scale(axis, t));
                let radial = (dist(p, foot) - self.radius).max(0.0);
                let axial = if t < 0.0 {
                    -t * len2.sqrt()
                } else if t > 1.0 {
                    (t - 1.0) * len2.sqrt()
                } else {
                    0.0
                };
                sq(smooth((radial * radial + axial * axial).sqrt()))
            }
            RegionKind::Box => {
                let (a, b) = (pt(0), pt(1));
                let d: f64 = (0..3)
                    .map(|i| {
                        let (lo, hi) = (a[i].min(b[i]), a[i].max(b[i]));
                        let e = (lo - p[i]).max(p[i] - hi).max(0.0);
                        e * e
                    })
                    .sum::<f64>()
                    .sqrt();
                sq(smooth(d))
            }
        }
    }
}

/// The options a binding was made with.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    pub accurate: bool,
    pub preserve: bool,
    pub rigid: bool,
    pub influence: Influence,
}

impl Settings {
    /// A binding without options (today's app): its only route, Fast with the structure
    /// kept, Global.
    fn legacy() -> Settings {
        Settings {
            accurate: false,
            preserve: true,
            rigid: false,
            influence: Influence::global(),
        }
    }
}

#[derive(Clone, Copy)]
struct Sticky {
    cplane: bool,
    values: [f64; 6],
    accurate: bool,
    preserve: bool,
    rigid: bool,
    radius: f64,
    falloff: f64,
}

thread_local! {
    /// OURS (as today): coordinate system, point counts and degrees persist across runs.
    /// MEASURED: Deformation, PreserveStructure and Rigid are sticky (defaults Accurate,
    /// No, No).
    static STICKY: RefCell<Sticky> = const {
        RefCell::new(Sticky {
            cplane: false,
            values: [4.0, 4.0, 4.0, 3.0, 3.0, 3.0],
            accurate: true,
            preserve: false,
            rigid: false,
            radius: 1.0,
            falloff: 1.0,
        })
    };
}

pub(super) struct Running {
    stage: Stage,
    controller: Ctl,
    /// The "Select control object" prompt is skipped when a controller was typed at the
    /// captive prompt.
    control_step: bool,
    captives: Vec<String>,
    coord: Coord,
    values: [f64; 6],
    points: Vec<P3>,
    height: Option<f64>,
    pending: Option<usize>,
    accurate: bool,
    preserve: bool,
    rigid: bool,
    /// The 3Point coordinate system's picks (origin, X direction, Y direction).
    frame_picks: Vec<P3>,
    /// The captives' own plane, offered as ObjectPlane when they are coplanar.
    object_plane: Option<[P3; 3]>,
    /// The Cage parameters shown: (option name, index into `values`).
    param_names: Vec<(String, usize)>,
    /// A line picked as the control object: its ends are the Line controller.
    from_object: bool,
    /// An existing cage picked as the control object: the captives join it.
    existing: Option<[u8; 16]>,
    region: RegionKind,
    region_points: Vec<P3>,
    radius: f64,
    falloff: f64,
}

fn mode_message(c: Ctl) -> &'static str {
    match c {
        Ctl::BoundingBox => "CageEdit: the cage is the captives' bounding box",
        Ctl::Line => "CageEdit: Line controller -- pick the start and end of the line",
        Ctl::Rectangle => "CageEdit: Rectangle controller -- pick two opposite corners",
        Ctl::Box => {
            "CageEdit: Box controller -- pick two base corners and a height \
             (control points outside the box remain unchanged)"
        }
    }
}

fn pick_prompts(c: Ctl) -> &'static [&'static str] {
    match c {
        Ctl::BoundingBox => &[],
        Ctl::Line => &["Start of line:", "End of line:"],
        Ctl::Rectangle => &["First corner of rectangle:", "Other corner of rectangle:"],
        Ctl::Box => &["First corner of base:", "Other corner of base:", "Height:"],
    }
}

const THREE_POINT_PROMPTS: [&str; 3] = [
    "Origin of coordinate system:",
    "X axis direction:",
    "Y axis direction:",
];

/// MEASURED option names: one direction `PointCount`/`Degree`, two `U`/`V`, three
/// `X`/`Y`/`Z`. `active` are the lattice directions (0..3) that have extent.
fn named_params(active: &[usize]) -> Vec<(String, usize)> {
    let letters: &[&str] = match active.len() {
        1 => &[""],
        2 => &["U", "V"],
        _ => &["X", "Y", "Z"],
    };
    let mut out = Vec::new();
    for (l, &d) in letters.iter().zip(active) {
        out.push((format!("{l}PointCount"), d));
    }
    for (l, &d) in letters.iter().zip(active) {
        out.push((format!("{l}Degree"), 3 + d));
    }
    out
}

/// Lattice indices (i fastest) in the order the cage polyline visits them
/// (`cage.serpentine`).
pub(crate) fn serpentine(counts: [usize; 3]) -> Vec<usize> {
    let [nx, ny, nz] = counts;
    let mut order = Vec::with_capacity(nx * ny * nz);
    for k in 0..nz {
        let rows: Vec<usize> = if k % 2 == 0 {
            (0..ny).collect()
        } else {
            (0..ny).rev().collect()
        };
        for (step, j) in rows.into_iter().enumerate() {
            let forward = (step + k * ny) % 2 == 0;
            let cols: Vec<usize> = if forward {
                (0..nx).collect()
            } else {
                (0..nx).rev().collect()
            };
            order.extend(cols.into_iter().map(|i| i + nx * (j + ny * k)));
        }
    }
    order
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

fn format_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l > 1e-12 && l.is_finite()).then(|| scale(a, 1.0 / l))
}

/// The nearest point of the rest cage's solid (its parameter box) to `p`.
fn clamp_to_cage(cage: &Cage, p: P3) -> P3 {
    let rel = sub(p, cage.origin);
    let mut q = cage.origin;
    for a in cage.axes {
        let l2 = dot(a, a);
        if l2 > 0.0 {
            q = add(q, scale(a, (dot(rel, a) / l2).clamp(0.0, 1.0)));
        }
    }
    q
}

/// MEASURED (reference Local region, 7 outside points incl. off-axis corners, 3 dp): the
/// Global displacement is scaled by PRODUCT over the cage axes of `1 - (3s^2 - 2s^3)`,
/// `s` the distance outside the box along that axis over `falloff`, clamped to [0, 1].
/// Inside the box 1; at or past `falloff` (or with no falloff) outside, 0.
fn local_factor(cage: &Cage, falloff: f64, p: P3) -> f64 {
    let t = cage.local_extended(p);
    let mut f = 1.0;
    for (d, a) in cage.axes.iter().enumerate() {
        let len = dot(*a, *a).sqrt();
        let out = (-t[d]).max(t[d] - 1.0).max(0.0) * len;
        if out <= 0.0 {
            continue;
        }
        if falloff <= 0.0 || out >= falloff {
            return 0.0;
        }
        let s = out / falloff;
        f *= 1.0 - (3.0 * s * s - 2.0 * s * s * s);
    }
    f
}

/// The point map of a cage edit: the cage displacement scaled by the influence weight.
/// Global is the cage polynomial everywhere (extrapolated outside the box); Local scales
/// it by [`local_factor`]; Other points outside the cage take the displacement of their
/// nearest cage point (OURS, unmeasured).
fn point_map<'a>(cage: &'a Cage, lat: &'a [P3], inf: &'a Influence) -> impl Fn(P3) -> P3 + 'a {
    move |p| {
        match inf.kind {
            RegionKind::Global => return cage.deform_extrapolated(lat, p),
            RegionKind::Local if cage.axes.iter().all(|a| dot(*a, *a) > 0.0) => {
                let full = sub(cage.deform_extrapolated(lat, p), p);
                return add(p, scale(full, local_factor(cage, inf.falloff, p)));
            }
            _ => {}
        }
        let w = inf.weight(cage, p);
        if w == 0.0 {
            return p;
        }
        let q = clamp_to_cage(cage, p);
        add(p, scale(sub(cage.deform(lat, q), q), w))
    }
}

/// An orthonormal frame `[x, y, z]` of coplanar `points`, None when they are not
/// coplanar (relative 1e-9) or are collinear.
fn plane_of(points: &[P3]) -> Option<[P3; 3]> {
    let p0 = *points.first()?;
    let far = points
        .iter()
        .copied()
        .max_by(|a, b| dist(*a, p0).total_cmp(&dist(*b, p0)))?;
    let size = dist(far, p0);
    let x = unit(sub(far, p0))?;
    let side = points
        .iter()
        .map(|p| cross(x, sub(*p, p0)))
        .max_by(|a, b| dot(*a, *a).total_cmp(&dot(*b, *b)))?;
    if dot(side, side).sqrt() <= 1e-9 * size {
        return None;
    }
    let z = unit(side)?;
    if points
        .iter()
        .any(|p| dot(sub(*p, p0), z).abs() > 1e-9 * size)
    {
        return None;
    }
    Some([x, cross(z, x), z])
}

/// The 3Point frame: X toward the second pick, Y toward the third in that plane.
fn three_point_frame(o: P3, px: P3, py: P3) -> Option<[P3; 3]> {
    let x = unit(sub(px, o))?;
    let v = sub(py, o);
    let y = unit(sub(v, scale(x, dot(v, x))))?;
    Some([x, y, cross(x, y)])
}

/// The exact points whose containment decides an exact cage move: control points of
/// curves and surfaces, the point itself, mesh vertices, and a solid's exact tight
/// bounding box corners. A kind no cage can hold is refused by name (`_unsupported`).
fn captive_points(g: &Geometry) -> Result<Vec<P3>, String> {
    let dehom = |cvs: &[f64]| -> Vec<P3> {
        cvs.chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
    };
    match g {
        Geometry::Point(p) => Ok(vec![*p]),
        Geometry::Points(ps) => Ok(ps.clone()),
        Geometry::Curve(c) => Ok(dehom(&c.cvs)),
        Geometry::Brep { faces, .. } => {
            Ok(faces.iter().flat_map(|f| dehom(&f.surface.cvs)).collect())
        }
        Geometry::Mesh { vertices, .. } => Ok(vertices.clone()),
        Geometry::Solid(s) => {
            let (lo, hi) = crate::exact::tight_bounds(s)?;
            Ok((0..8)
                .map(|k| {
                    [
                        if k & 1 == 0 { lo[0] } else { hi[0] },
                        if k & 2 == 0 { lo[1] } else { hi[1] },
                        if k & 4 == 0 { lo[2] } else { hi[2] },
                    ]
                })
                .collect())
        }
        Geometry::Instance(_) => Err("a block instance cannot be a cage captive yet".into()),
        Geometry::SubD(_) => Err("a SubD cannot be a cage captive yet".into()),
        Geometry::Annotation { .. } => Err("an annotation cannot be a cage captive yet".into()),
    }
}

/// The centre of the points' bounding box.
fn bbox_center(pts: &[P3]) -> P3 {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in pts {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    [0, 1, 2].map(|i| 0.5 * (lo[i] + hi[i]))
}

/// One bound captive: (id, rest archive, exact master of a recipe-less rest copy).
pub(crate) type Captive = (String, Option<Vec<u8>>, Option<Vec<u8>>);

/// The cage binding as stored on the cage object (`cage._build_cage_from_frame`).
#[derive(Clone, Debug)]
pub(crate) struct Binding {
    pub cage: Cage,
    /// (captive id, its rest archive when the binding carries one, and the exact OCCT
    /// master of a rest copy that has no recipe -- OURS `rest.master`, BinTools base64).
    pub captives: Vec<Captive>,
    pub settings: Settings,
    /// The binding text as stored, kept byte for byte when the cage is edited.
    pub text: String,
}

/// `CommonObject.Encode()`: the standalone object encoding of an openNURBS archive.
pub(crate) fn encode_rest(bytes: &[u8]) -> Result<serde_json::Value, String> {
    use base64::Engine as _;
    let version = narwhal_host_document::build::opennurbs_version().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "version": 10000,
        "archive3dm": 80,
        "opennurbs": version,
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
    }))
}

fn decode_rest(v: &serde_json::Value) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(v.get("data")?.as_str()?)
        .ok()
}

/// The binding text, keys in today's order and `json.dumps` separators; the versioned
/// `narwhal` options follow the captives when given.
pub(crate) fn binding_json(
    cage: &Cage,
    captives: &[(String, serde_json::Value)],
    settings: Option<&Settings>,
) -> String {
    let j = |v: serde_json::Value| v.to_string();
    let rest = |v: &serde_json::Value| {
        format!(
            "{{\"version\": {}, \"archive3dm\": {}, \"opennurbs\": {}, \"data\": {}{}}}",
            v["version"],
            v["archive3dm"],
            v["opennurbs"],
            v["data"],
            v.get("master")
                .map_or(String::new(), |m| format!(", \"master\": {m}"))
        )
    };
    let list = |v: serde_json::Value| j(v).replace(',', ", ");
    let options = settings.map_or(String::new(), |s| {
        let i = &s.influence;
        format!(
            ", \"narwhal\": {{\"version\": 2, \"deformation\": \"{}\", \
             \"preserveStructure\": {}, \"rigid\": {}, \"region\": {{\"kind\": \"{}\", \
             \"points\": {}, \"radius\": {}, \"falloff\": {}}}}}",
            if s.accurate { "Accurate" } else { "Fast" },
            s.preserve,
            s.rigid,
            i.kind.label(),
            list(serde_json::json!(i.points)),
            serde_json::json!(i.radius),
            serde_json::json!(i.falloff),
        )
    });
    format!(
        "{{\"origin\": {}, \"axes\": {}, \"degrees\": {}, \"counts\": {}, \"captives\": [{}]{options}}}",
        list(serde_json::json!(cage.origin)),
        list(serde_json::json!(cage.axes)),
        list(serde_json::json!(cage.degrees)),
        list(serde_json::json!(cage.counts)),
        captives
            .iter()
            .map(|(id, r)| format!(
                "{{\"id\": {}, \"rest\": {}}}",
                j(serde_json::json!(id)),
                rest(r)
            ))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn parse_settings(v: Option<&serde_json::Value>) -> Option<Settings> {
    let Some(v) = v else {
        return Some(Settings::legacy());
    };
    if v.get("version")?.as_u64()? != 2 {
        return None; // a newer binding than this build reads
    }
    let r = v.get("region")?;
    let points = r
        .get("points")?
        .as_array()?
        .iter()
        .map(|p| {
            let a = p.as_array()?;
            Some([
                a.first()?.as_f64()?,
                a.get(1)?.as_f64()?,
                a.get(2)?.as_f64()?,
            ])
        })
        .collect::<Option<Vec<P3>>>()?;
    Some(Settings {
        accurate: v.get("deformation")?.as_str()? == "Accurate",
        preserve: v.get("preserveStructure")?.as_bool()?,
        rigid: v.get("rigid")?.as_bool()?,
        influence: Influence {
            kind: RegionKind::parse(r.get("kind")?.as_str()?)?,
            points,
            radius: r.get("radius")?.as_f64()?,
            falloff: r.get("falloff")?.as_f64()?,
        },
    })
}

pub(crate) fn parse_binding(text: &str) -> Option<Binding> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let p3 = |v: &serde_json::Value| -> Option<P3> {
        let a = v.as_array()?;
        Some([
            a.first()?.as_f64()?,
            a.get(1)?.as_f64()?,
            a.get(2)?.as_f64()?,
        ])
    };
    let u3 = |v: &serde_json::Value| -> Option<[usize; 3]> {
        let a = v.as_array()?;
        let g = |k: usize| a.get(k)?.as_u64().map(|x| x as usize);
        Some([g(0)?, g(1)?, g(2)?])
    };
    let axes = v.get("axes")?.as_array()?;
    let cage = Cage::new(
        p3(v.get("origin")?)?,
        [p3(axes.first()?)?, p3(axes.get(1)?)?, p3(axes.get(2)?)?],
        u3(v.get("degrees")?)?,
        u3(v.get("counts")?)?,
    )?;
    let captives = v
        .get("captives")?
        .as_array()?
        .iter()
        .filter_map(|c| {
            let id = c.get("id")?.as_str()?.to_string();
            let rest = c.get("rest");
            let master = rest.and_then(|r| r.get("master")?.as_str()).and_then(|m| {
                use base64::Engine as _;
                base64::engine::general_purpose::STANDARD.decode(m).ok()
            });
            Some((id, rest.and_then(decode_rest), master))
        })
        .collect();
    Some(Binding {
        cage,
        captives,
        settings: parse_settings(v.get("narwhal"))?,
        text: text.to_string(),
    })
}

/// What a cage point edit does besides moving the cage's points: each captive's new
/// display geometry, and the exact archives the authority stores for the edited objects
/// (the cage, with its binding text kept, and every non-solid captive).
#[derive(Default)]
pub(crate) struct Follow {
    pub geoms: Vec<([u8; 16], Geometry)>,
    pub edits: Vec<([u8; 16], std::sync::Arc<[u8]>)>,
    /// Set when a captive took the APPROXIMATE control-point route: names it and
    /// reports the measured deviation from the exact deformation.
    pub note: Option<String>,
    pub deviation: f64,
}

/// Homogeneous de Boor: the point of a NURBS of `order` with `knots` (openNURBS
/// convention, no end knots) and homogeneous `cvs` (stride 4, `stride` between CVs).
fn nurbs_point(order: usize, knots: &[f64], cvs: &[[f64; 4]], t: f64) -> P3 {
    let p = order - 1;
    let n = cvs.len();
    // Full knot vector with the two openNURBS-omitted end knots.
    let mut k = Vec::with_capacity(knots.len() + 2);
    k.push(knots[0]);
    k.extend_from_slice(knots);
    k.push(*knots.last().unwrap_or(&0.0));
    let mut span = p;
    while span + 1 < n && t >= k[span + 1] {
        span += 1;
    }
    let mut d: Vec<[f64; 4]> = (0..=p).map(|j| cvs[span - p + j]).collect();
    for r in 1..=p {
        for j in (r..=p).rev() {
            let i = span - p + j;
            let den = k[i + p + 1 - r] - k[i];
            let a = if den.abs() < 1e-300 {
                0.0
            } else {
                (t - k[i]) / den
            };
            let prev = d[j - 1];
            for (c, v) in d[j].iter_mut().enumerate() {
                *v = (1.0 - a) * prev[c] + a * *v;
            }
        }
    }
    let h = d[p];
    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
}

fn quads(cvs: &[f64]) -> Vec<[f64; 4]> {
    cvs.chunks_exact(4)
        .map(|h| [h[0], h[1], h[2], h[3]])
        .collect()
}

/// The control-point route (APPROX): every Euclidean control point through the map,
/// its weight kept.
fn deform_cvs(map: &dyn Fn(P3) -> P3, cvs: &mut [f64]) {
    for h in cvs.chunks_exact_mut(4) {
        let w = h[3];
        let q = map([h[0] / w, h[1] / w, h[2] / w]);
        h[0] = q[0] * w;
        h[1] = q[1] * w;
        h[2] = q[2] * w;
    }
}

fn dist(a: P3, b: P3) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn samples(order: usize, knots: &[f64], n: usize) -> Vec<f64> {
    let (a, b) = (knots[order - 2], knots[knots.len() - order + 1]);
    (0..=n).map(|i| a + (b - a) * i as f64 / n as f64).collect()
}

/// The midpoints of every nonempty knot span of the domain.
fn span_midpoints(order: usize, knots: &[f64]) -> Vec<f64> {
    let dom = &knots[order - 2..knots.len() - order + 2];
    dom.windows(2)
        .filter(|w| w[1] > w[0])
        .map(|w| 0.5 * (w[0] + w[1]))
        .collect()
}

/// Exact knot insertion of every `ts` into a 1-D homogeneous control polygon.
fn insert_all(
    order: usize,
    knots: &mut Vec<f64>,
    cvs: &mut Vec<f64>,
    rational: bool,
    ts: &[f64],
) -> Result<(), String> {
    use narwhal_pure_core::nurbs_kinks::{insert_control_point, InsertedKink};
    for &t in ts {
        match insert_control_point(order, knots, cvs, rational, t) {
            Some(InsertedKink::Inserted {
                knots: k, cvs: c, ..
            }) => {
                *knots = k;
                *cvs = c;
            }
            Some(_) => {}
            None => return Err("the curve could not be refined".into()),
        }
    }
    Ok(())
}

/// Refines a surface in direction `dir` (0 = u) at `ts`, exactly.
fn refine_surface(
    s: &mut crate::document::NurbsSurface,
    dir: usize,
    ts: &[f64],
) -> Result<(), String> {
    let [nu, nv] = s.count;
    let (lines, len) = if dir == 0 { (nv, nu) } else { (nu, nv) };
    let at = |a: usize, b: usize| if dir == 0 { b * nv + a } else { a * nv + b };
    let mut new_lines = Vec::with_capacity(lines);
    let mut new_knots = s.knots[dir].clone();
    for a in 0..lines {
        let mut line: Vec<f64> = (0..len)
            .flat_map(|b| s.cvs[4 * at(a, b)..4 * at(a, b) + 4].to_vec())
            .collect();
        let mut k = s.knots[dir].clone();
        insert_all(s.order[dir], &mut k, &mut line, s.rational, ts)?;
        new_knots = k;
        new_lines.push(line);
    }
    let new_len = new_lines.first().map_or(len, |l| l.len() / 4);
    let mut count = s.count;
    count[dir] = new_len;
    let mut cvs = vec![0.0; 4 * count[0] * count[1]];
    for (a, line) in new_lines.iter().enumerate() {
        for b in 0..new_len {
            let idx = if dir == 0 {
                b * count[1] + a
            } else {
                a * count[1] + b
            };
            cvs[4 * idx..4 * idx + 4].copy_from_slice(&line[4 * b..4 * b + 4]);
        }
    }
    s.cvs = cvs;
    s.count = count;
    s.knots[dir] = new_knots;
    Ok(())
}

/// The homogeneous weight of the NURBS point (the weights' own B-spline).
fn homog_w(order: usize, knots: &[f64], cvs: &[[f64; 4]], t: f64) -> f64 {
    let w: Vec<[f64; 4]> = cvs.iter().map(|h| [h[3], 0.0, 0.0, 1.0]).collect();
    nurbs_point(order, knots, &w, t)[0]
}

fn surface_point(s: &crate::document::NurbsSurface, cv: &[[f64; 4]], u: f64, v: f64) -> P3 {
    let [nu, nv] = s.count;
    let row = |i: usize| -> Vec<[f64; 4]> { cv[i * nv..(i + 1) * nv].to_vec() };
    // v first within each u row, then u across the rows (homogeneous).
    let col: Vec<[f64; 4]> = (0..nu)
        .map(|i| {
            let q = nurbs_point(s.order[1], &s.knots[1], &row(i), v);
            let w = homog_w(s.order[1], &s.knots[1], &row(i), v);
            [q[0] * w, q[1] * w, q[2] * w, w]
        })
        .collect();
    nurbs_point(s.order[0], &s.knots[0], &col, u)
}

/// What the control-point route did to one captive.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Approx {
    pub geometry: Geometry,
    /// The measured maximum distance from the exact deformation at sampled parameters.
    pub deviation: f64,
    /// Exact knot-refinement levels applied first (Accurate, PreserveStructure=No).
    pub levels: usize,
}

/// The non-affine cage edit of a rest captive by the control-point route. Points and
/// mesh vertices map exactly; a curve or an untrimmed surface keeps its NURBS structure
/// (degree, knots, weights) and only APPROXIMATES the exact deformation, so the
/// returned deviation is the measured maximum distance between the result and the
/// exactly mapped rest points at sampled parameters. With `refine_to` (Accurate,
/// PreserveStructure=No) the rest shape is first refined by EXACT knot insertion, span
/// halving, until the deviation is within that tolerance or [`REFINE_LEVELS`] /
/// [`REFINE_MAX_CVS`] is reached.
pub(crate) fn deform_by(
    map: &dyn Fn(P3) -> P3,
    rest: &Geometry,
    refine_to: Option<f64>,
) -> Result<Approx, String> {
    let mut levels = 0;
    let mut current = rest.clone();
    loop {
        let mut g = current.clone();
        let dev = match &mut g {
            Geometry::Point(p) => {
                *p = map(*p);
                0.0
            }
            Geometry::Mesh { vertices, .. } => {
                for v in vertices.iter_mut() {
                    *v = map(*v);
                }
                0.0
            }
            Geometry::Curve(c) => {
                let before = quads(&c.cvs);
                deform_cvs(map, &mut c.cvs);
                let after = quads(&c.cvs);
                samples(c.order, &c.knots, 64)
                    .into_iter()
                    .map(|t| {
                        let exact = map(nurbs_point(c.order, &c.knots, &before, t));
                        dist(exact, nurbs_point(c.order, &c.knots, &after, t))
                    })
                    .fold(0.0, f64::max)
            }
            Geometry::Brep { faces, edges } if crate::authority::surface_object(faces, edges) => {
                let s = &mut faces[0].surface;
                let before = quads(&s.cvs);
                deform_cvs(map, &mut s.cvs);
                let after = quads(&s.cvs);
                let mut dev: f64 = 0.0;
                for u in samples(s.order[0], &s.knots[0], 16) {
                    for v in samples(s.order[1], &s.knots[1], 16) {
                        let exact = map(surface_point(s, &before, u, v));
                        dev = dev.max(dist(exact, surface_point(s, &after, u, v)));
                    }
                }
                dev
            }
            _ => {
                return Err(
                    "deforming this captive by a non-affine cage edit is not implemented yet \
                     (trimmed surfaces, polysurfaces and solids move only under an affine cage \
                     edit or with Rigid=Yes); nothing was moved"
                        .into(),
                )
            }
        };
        let Some(tol) = refine_to else {
            return Ok(Approx {
                geometry: g,
                deviation: dev,
                levels,
            });
        };
        let too_big = match &current {
            Geometry::Curve(c) => c.cvs.len() / 4 * 2 > REFINE_MAX_CVS,
            Geometry::Brep { faces, .. } => {
                faces[0].surface.count[0] * faces[0].surface.count[1] * 4 > REFINE_MAX_CVS
            }
            _ => true,
        };
        if dev <= tol || levels >= REFINE_LEVELS || too_big {
            return Ok(Approx {
                geometry: g,
                deviation: dev,
                levels,
            });
        }
        match &mut current {
            Geometry::Curve(c) => {
                let ts = span_midpoints(c.order, &c.knots);
                insert_all(c.order, &mut c.knots, &mut c.cvs, c.rational, &ts)?;
            }
            Geometry::Brep { faces, .. } => {
                let s = &mut faces[0].surface;
                for dir in 0..2 {
                    let ts = span_midpoints(s.order[dir], &s.knots[dir]);
                    refine_surface(s, dir, &ts)?;
                }
            }
            _ => unreachable!("only curves and surfaces are refined"),
        }
        levels += 1;
    }
}

/// The non-affine cage edit of an exact solid, polysurface or trimmed surface by the
/// exact OCCT route ([`crate::cage_exact`]). OURS: PreserveStructure=Yes keeps every
/// degree; otherwise surfaces and edges are raised exactly to degree 3 first so a flat
/// face bends smoothly, and Accurate also refines by exact knot insertion until the
/// measured deviation is within the model tolerance (or [`REFINE_LEVELS`]).
#[cfg(feature = "exact")]
fn exact_cage_route(
    source: &crate::exact::Source,
    map: &dyn Fn(P3) -> P3,
    set: &Settings,
    tol: f64,
) -> Result<(Geometry, f64), String> {
    let degree = if set.preserve { 1 } else { 3 };
    let refine = (set.accurate && !set.preserve).then_some(tol);
    let d = crate::cage_exact::cage_deform(source, map, degree, refine, REFINE_LEVELS as i32)?;
    Ok((
        Geometry::Solid(crate::exact::Source::Master(d.bytes)),
        d.deviation,
    ))
}

#[cfg(not(feature = "exact"))]
fn exact_cage_route(
    _: &crate::exact::Source,
    _: &dyn Fn(P3) -> P3,
    _: &Settings,
    _: f64,
) -> Result<(Geometry, f64), String> {
    Err("deforming an exact solid by a non-affine cage edit needs the exact build".into())
}

/// [`deform_by`] with the Global cage map and no refinement (Fast).
#[cfg(test)]
pub(crate) fn approx_deform(
    cage: &Cage,
    lat: &[P3],
    rest: &Geometry,
) -> Result<(Geometry, f64), String> {
    deform_by(&|p| cage.deform(lat, p), rest, None).map(|a| (a.geometry, a.deviation))
}

/// Row-major 4x4 of a 3x4 affine.
fn m16(a: &[[f64; 4]; 3]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        m[4 * r..4 * r + 4].copy_from_slice(&a[r]);
    }
    m[15] = 1.0;
    m
}

/// The two active lattice directions of a flat (2-D) cage, or None.
fn flat_dirs(cage: &Cage) -> Option<[usize; 2]> {
    let a: Vec<usize> = (0..3).filter(|d| cage.counts[*d] > 1).collect();
    (a.len() == 2).then(|| [a[0], a[1]])
}

/// OURS: a 2-D cage (flat captives, the Rectangle controller) is a real NURBS SURFACE
/// whose control point (i, j) is the lattice point i along its first active direction
/// and j along its second, with the cage's own degrees and clamped uniform knots
/// (`pure_core::cage` knots without their end knots, the openNURBS convention). At rest
/// it is exactly the flat cage rectangle (B-splines reproduce the Greville rest
/// lattice's linear field); edited, it is the very surface its flat captives follow.
fn surface_cage(cage: &Cage, lat: &[P3]) -> Option<Geometry> {
    let [a, b] = flat_dirs(cage)?;
    let knots = |d: usize| -> Vec<f64> {
        let (n, p) = (cage.counts[d], cage.degrees[d]);
        let spans = n - p;
        let mut k = vec![0.0; p];
        k.extend((1..spans).map(|i| i as f64 / spans as f64));
        k.extend(std::iter::repeat_n(1.0, p));
        k
    };
    let (na, nb) = (cage.counts[a], cage.counts[b]);
    let mut cvs = Vec::with_capacity(4 * na * nb);
    for i in 0..na {
        for j in 0..nb {
            let mut ijk = [0usize; 3];
            ijk[a] = i;
            ijk[b] = j;
            let p = lat[cage.index(ijk[0], ijk[1], ijk[2])];
            cvs.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
        }
    }
    Some(Geometry::Brep {
        faces: vec![crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [cage.degrees[a] + 1, cage.degrees[b] + 1],
                count: [na, nb],
                knots: [knots(a), knots(b)],
                cvs,
                rational: false,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: Vec::new(),
    })
}

/// The cage object's control points (homogeneous): a polyline's CVs, or a surface
/// cage's.
fn cage_cvs_mut(g: &mut Geometry) -> Option<&mut Vec<f64>> {
    match g {
        Geometry::Curve(c) => Some(&mut c.cvs),
        Geometry::Brep { faces, edges } if crate::authority::surface_object(faces, edges) => {
            Some(&mut faces[0].surface.cvs)
        }
        _ => None,
    }
}

/// The lattice (index order) read back from the cage object: a polyline's vertices
/// in serpentine order, or a surface cage's control points (see [`surface_cage`]).
fn cage_lattice(cage: &Cage, g: &Geometry) -> Result<Vec<P3>, String> {
    let lost = || "CageEdit: the cage has lost points; it cannot drive its captives".to_string();
    let mut g = g.clone();
    let surface = matches!(g, Geometry::Brep { .. });
    let verts = dehom(
        cage_cvs_mut(&mut g).ok_or("CageEdit: the cage is no longer a polyline or a surface")?,
    );
    if !surface {
        return lattice(cage, &verts);
    }
    let [a, b] = flat_dirs(cage).ok_or_else(lost)?;
    if verts.len() != cage.counts[a] * cage.counts[b] {
        return Err(lost());
    }
    let mut out = cage.rest_points();
    for (k, v) in verts.iter().enumerate() {
        let mut ijk = [0usize; 3];
        ijk[a] = k / cage.counts[b];
        ijk[b] = k % cage.counts[b];
        out[cage.index(ijk[0], ijk[1], ijk[2])] = *v;
    }
    Ok(out)
}

fn dehom(cvs: &[f64]) -> Vec<P3> {
    cvs.chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect()
}

/// The lattice (index order) read back from the cage polyline's vertices.
fn lattice(cage: &Cage, verts: &[P3]) -> Result<Vec<P3>, String> {
    let order = serpentine(cage.counts);
    if verts.len() != order.len() {
        return Err("CageEdit: the cage has lost points; it cannot drive its captives".into());
    }
    let mut out = vec![[0.0; 3]; order.len()];
    for (v, i) in verts.iter().zip(order) {
        out[i] = *v;
    }
    Ok(out)
}

impl App {
    /// Starts CageEdit by name; preselected objects are the captives.
    pub(super) fn cagec_command(&mut self, word: &str) -> Option<Changed> {
        let w = word.trim_start_matches(['_', '-', '!']);
        if !w.eq_ignore_ascii_case("CageEdit") {
            return None;
        }
        self.hud.cmd.set_last("CageEdit");
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("CageEdit: {e}"));
            return Some(quiet());
        }
        let s = STICKY.with(|s| *s.borrow());
        let captives = self.selection_names();
        let stage = if captives.is_empty() {
            Stage::Captives
        } else {
            Stage::Control
        };
        self.cagec = Some(Running {
            stage,
            controller: Ctl::BoundingBox,
            control_step: true,
            captives,
            coord: if s.cplane {
                Coord::CPlane
            } else {
                Coord::World
            },
            values: s.values,
            points: Vec::new(),
            height: None,
            pending: None,
            accurate: s.accurate,
            preserve: s.preserve,
            rigid: s.rigid,
            frame_picks: Vec::new(),
            object_plane: None,
            param_names: Vec::new(),
            from_object: false,
            existing: None,
            region: RegionKind::Global,
            region_points: Vec::new(),
            radius: s.radius,
            falloff: s.falloff,
        });
        self.cagec_refresh_params();
        self.cagec_ask();
        Some(quiet())
    }

    /// The Cage parameters for the current controller: a BoundingBox cage drops the
    /// directions in which the captives are flat (MEASURED: a planar captive gets a U/V
    /// control).
    fn cagec_refresh_params(&mut self) {
        let Some(r) = self.cagec.as_ref() else { return };
        let active: Vec<usize> = if r.controller == Ctl::BoundingBox {
            match (self.cagec_points(r), self.cagec_axes(r)) {
                (Ok(pts), Some(axes)) if !pts.is_empty() => (0..3)
                    .filter(|&d| {
                        let t: Vec<f64> = pts.iter().map(|p| dot(*p, axes[d])).collect();
                        let lo = t.iter().copied().fold(f64::INFINITY, f64::min);
                        let hi = t.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                        hi - lo > 0.0
                    })
                    .collect(),
                _ => vec![0, 1, 2],
            }
        } else {
            (0..r.controller.active_axes().len()).collect()
        };
        let active = if active.is_empty() {
            vec![0, 1, 2]
        } else {
            active
        };
        let names = named_params(&active);
        if let Some(r) = self.cagec.as_mut() {
            r.param_names = names;
        }
    }

    /// Every captive's exact containment points.
    fn cagec_points(&self, r: &Running) -> Result<Vec<P3>, String> {
        let mut out = Vec::new();
        for name in &r.captives {
            if let Some(o) = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| &o.id_string() == name)
            {
                out.extend(captive_points(&o.geometry)?);
            }
        }
        Ok(out)
    }

    /// The BoundingBox frame of the chosen coordinate system.
    fn cagec_axes(&self, r: &Running) -> Option<[P3; 3]> {
        let [_, x, y, z] = self.scene.camera().cplane;
        match r.coord {
            Coord::World => Some([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            Coord::CPlane => Some([x, y, z]),
            Coord::ThreePoint => match r.frame_picks.as_slice() {
                [o, px, py] => three_point_frame(*o, *px, *py),
                _ => None,
            },
            Coord::ObjectPlane => r.object_plane,
        }
    }

    fn cagec_visible(r: &Running) -> Vec<String> {
        let params = || {
            r.param_names
                .iter()
                .map(|(n, i)| format!("{n}={}", format_num(r.values[*i])))
                .collect::<Vec<_>>()
        };
        let ctls = || {
            CONTROLLERS
                .iter()
                .map(|c| c.label().to_string())
                .collect::<Vec<_>>()
        };
        match r.stage {
            Stage::Captives => [ctls(), params()].concat(),
            Stage::Control => [
                ctls(),
                vec![
                    format!(
                        "Deformation={}",
                        if r.accurate { "Accurate" } else { "Fast" }
                    ),
                    format!("PreserveStructure={}", yes_no(r.preserve)),
                    format!("Rigid={}", yes_no(r.rigid)),
                ],
            ]
            .concat(),
            Stage::Pick(_) | Stage::ThreePoint(_) | Stage::RegionStep(_) => Vec::new(),
            Stage::Coords => {
                let mut v = vec!["CPlane".into(), "World".into(), "3Point".into()];
                if r.object_plane.is_some() {
                    v.push("ObjectPlane".into());
                }
                v
            }
            Stage::Params => params(),
            Stage::Region => vec!["Global".into(), "Local".into(), "Other".into()],
            Stage::OtherKind => vec!["Sphere".into(), "Cylinder".into(), "Box".into()],
        }
    }

    fn cagec_prompt(r: &Running) -> String {
        if let Some(i) = r.pending {
            let name = r
                .param_names
                .iter()
                .find(|(_, k)| *k == i)
                .map_or(PARAMS[i].to_string(), |(n, _)| n.clone());
            return format!("{name}:");
        }
        let coord = match r.coord {
            Coord::World => "World",
            Coord::CPlane => "CPlane",
            Coord::ThreePoint => "3Point",
            Coord::ObjectPlane => "ObjectPlane",
        };
        let coords = format!("Coordinate system <{coord}>:");
        let step = match r.stage {
            Stage::RegionStep(k) => {
                match region_steps(r.region, solid_controller(r.controller)).get(k) {
                    Some(RStep::Point(p)) => p.to_string(),
                    Some(RStep::Radius) => format!("Radius <{}>:", format_num(r.radius)),
                    Some(RStep::Falloff) => {
                        format!("Falloff distance <{}>:", format_num(r.falloff))
                    }
                    None => String::new(),
                }
            }
            _ => String::new(),
        };
        let base = match r.stage {
            Stage::Captives => "Select captive objects:",
            Stage::Control => "Select control object:",
            Stage::Pick(k) => pick_prompts(r.controller)[k],
            Stage::Coords => coords.as_str(),
            Stage::ThreePoint(k) => THREE_POINT_PROMPTS[k],
            Stage::Params => "Cage parameters:",
            Stage::Region => "Region to edit <Global>:",
            Stage::OtherKind => "Region type <Sphere>:",
            Stage::RegionStep(_) => step.as_str(),
        };
        let cps = |s: &str| s.chars().map(u32::from).collect::<Vec<u32>>();
        let fields: Vec<Vec<u32>> = Self::cagec_visible(r).iter().map(|f| cps(f)).collect();
        narwhal_pure_core::options_prompt::assemble(&cps(base), &fields, 0)
            .map(|segs| {
                segs.iter()
                    .flat_map(|s| s.text.iter().filter_map(|c| char::from_u32(*c)))
                    .collect()
            })
            .unwrap_or_else(|_| base.to_string())
    }

    fn cagec_ask(&mut self) {
        let Some(r) = &self.cagec else { return };
        let text = Self::cagec_prompt(r);
        self.post_ask(text);
    }

    fn cagec_end(&mut self, msg: String) -> Changed {
        self.cagec = None;
        self.hud.cmd.message(msg);
        self.sync();
        quiet()
    }

    pub(super) fn cagec_cancel(&mut self) -> Changed {
        self.cagec_end("CageEdit cancelled".into())
    }

    /// The step a viewport click answers: objects at the captive and control prompts, a
    /// point (the pick crosshair) at every point step.
    pub(super) fn cagec_step_kind(&self) -> Option<narwhal_command_core::protocol::StepKind> {
        use narwhal_command_core::protocol::StepKind as K;
        let r = self.cagec.as_ref()?;
        match r.stage {
            Stage::Captives => Some(K::ObjectsMulti),
            Stage::Control => Some(K::Objects),
            Stage::Pick(k) if r.controller == Ctl::Box && k == 2 => Some(K::DistanceOrPoint),
            Stage::Pick(_) | Stage::ThreePoint(_) => Some(K::Point),
            Stage::RegionStep(k) => {
                match region_steps(r.region, solid_controller(r.controller)).get(k) {
                    Some(RStep::Point(_)) => Some(K::Point),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// CageEdit is waiting for a picked point (snap, crosshair and preview).
    pub(super) fn cagec_wants_point(&self) -> bool {
        use narwhal_command_core::protocol::StepKind as K;
        matches!(self.cagec_step_kind(), Some(K::Point | K::DistanceOrPoint))
    }

    /// The live preview at a point step with the cursor at `at`: the line, rectangle or
    /// box being picked, the 3Point axes, or the region's box.
    pub(super) fn cagec_preview(&self, at: P3) -> Option<Vec<Vec<P3>>> {
        let r = self.cagec.as_ref()?;
        let [_, x, y, z] = self.scene.camera().cplane;
        let rect = |a: P3, b: P3, lift: P3| -> Vec<P3> {
            let d = sub(b, a);
            let (dx, dy) = (scale(x, dot(d, x)), scale(y, dot(d, y)));
            let c = [a, add(a, dx), add(add(a, dx), dy), add(a, dy), a];
            c.iter().map(|p| add(*p, lift)).collect()
        };
        let wires = match r.stage {
            Stage::Pick(k) => match (r.controller, k, r.points.as_slice()) {
                (Ctl::Line, 1, [a]) => vec![vec![*a, at]],
                (Ctl::Rectangle | Ctl::Box, 1, [a]) => vec![rect(*a, at, [0.0; 3])],
                (Ctl::Box, 2, [a, b]) => {
                    let h = scale(z, dot(sub(at, *a), z));
                    let base = rect(*a, *b, [0.0; 3]);
                    let top = rect(*a, *b, h);
                    let mut w = vec![base.clone(), top.clone()];
                    for i in 0..4 {
                        w.push(vec![base[i], top[i]]);
                    }
                    w
                }
                _ => Vec::new(),
            },
            Stage::ThreePoint(k) => match r.frame_picks.as_slice() {
                [o] if k == 1 => vec![vec![*o, at]],
                [o, px] if k == 2 => vec![vec![*o, *px], vec![*o, at]],
                _ => Vec::new(),
            },
            Stage::RegionStep(k) => match (r.region, k, r.region_points.as_slice()) {
                (RegionKind::Box, 1, [a]) => {
                    let (lo, hi) = (
                        [0, 1, 2].map(|i| a[i].min(at[i])),
                        [0, 1, 2].map(|i| a[i].max(at[i])),
                    );
                    let c =
                        |m: usize| [0, 1, 2].map(|i| if m >> i & 1 == 1 { hi[i] } else { lo[i] });
                    let edges = [
                        (0, 1),
                        (1, 3),
                        (3, 2),
                        (2, 0),
                        (4, 5),
                        (5, 7),
                        (7, 6),
                        (6, 4),
                        (0, 4),
                        (1, 5),
                        (2, 6),
                        (3, 7),
                    ];
                    edges.iter().map(|(p, q)| vec![c(*p), c(*q)]).collect()
                }
                (RegionKind::Cylinder, 2, [a]) => vec![vec![*a, at]],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        (!wires.is_empty()).then_some(wires)
    }

    /// The stage after the one just answered.
    fn cagec_next(&mut self) -> Changed {
        let Some(r) = self.cagec.as_mut() else {
            return quiet();
        };
        let picks = if r.from_object {
            0
        } else {
            pick_prompts(r.controller).len()
        };
        let steps = region_steps(r.region, solid_controller(r.controller)).len();
        r.stage = match r.stage {
            Stage::Captives if r.control_step => Stage::Control,
            Stage::Captives | Stage::Control if r.existing.is_some() => {
                return self.cagec_execute()
            }
            Stage::Captives | Stage::Control if picks > 0 => Stage::Pick(0),
            Stage::Captives | Stage::Control if r.controller == Ctl::BoundingBox => Stage::Coords,
            Stage::Captives | Stage::Control => Stage::Params,
            Stage::Pick(k) if k + 1 < picks => Stage::Pick(k + 1),
            Stage::Pick(_) => Stage::Params,
            Stage::Coords if r.coord == Coord::ThreePoint => {
                r.frame_picks.clear();
                Stage::ThreePoint(0)
            }
            Stage::Coords => Stage::Params,
            Stage::ThreePoint(k) if k < 2 => Stage::ThreePoint(k + 1),
            Stage::ThreePoint(_) => Stage::Params,
            Stage::Params => Stage::Region,
            Stage::Region if r.region == RegionKind::Global => return self.cagec_execute(),
            Stage::Region if r.region == RegionKind::Local => Stage::RegionStep(0),
            Stage::Region => Stage::OtherKind,
            Stage::OtherKind => Stage::RegionStep(0),
            Stage::RegionStep(k) if k + 1 < steps => Stage::RegionStep(k + 1),
            Stage::RegionStep(_) => return self.cagec_execute(),
        };
        let entering = r.stage;
        if entering == Stage::Coords {
            let pts = self.cagec_points(self.cagec.as_ref().expect("running"));
            let plane = pts.ok().and_then(|p| plane_of(&p));
            let r = self.cagec.as_mut().expect("running");
            r.object_plane = plane;
            if plane.is_none() && r.coord == Coord::ObjectPlane {
                r.coord = Coord::World;
            }
        }
        if entering == Stage::Params {
            self.cagec_refresh_params();
        }
        self.cagec_ask();
        quiet()
    }

    /// The option `text` names among the visible ones (unique prefix), or by full name.
    fn cagec_option(r: &Running, text: &str) -> Option<String> {
        let t = text.to_ascii_lowercase();
        let visible: Vec<String> = Self::cagec_visible(r)
            .into_iter()
            .map(|f| f.split('=').next().unwrap_or_default().to_string())
            .collect();
        let hits: Vec<&String> = visible
            .iter()
            .filter(|n| n.to_ascii_lowercase().starts_with(&t))
            .collect();
        if let Some(exact) = visible.iter().find(|n| n.eq_ignore_ascii_case(text)) {
            return Some(exact.clone());
        }
        match hits.as_slice() {
            [one] => Some((*one).clone()),
            _ => None,
        }
    }

    /// `NAME=value` for a toggle option at the control prompt.
    fn cagec_set_toggle(r: &mut Running, opt: &str, value: &str) -> bool {
        let v = value.to_ascii_lowercase();
        let yes = match v.as_str() {
            "yes" | "y" | "true" | "accurate" => true,
            "no" | "n" | "false" | "fast" => false,
            _ => return false,
        };
        match opt {
            "Deformation" if v != "yes" && v != "no" => r.accurate = yes,
            "PreserveStructure" => r.preserve = yes,
            "Rigid" => r.rigid = yes,
            _ => return false,
        }
        true
    }

    pub(super) fn cagec_input(&mut self, line: &str) -> Changed {
        let Some(r) = self.cagec.as_mut() else {
            return Changed::default();
        };
        let text = line.trim();
        if let Some(i) = r.pending.take() {
            match narwhal_command_core::text::parse_number(text, "") {
                Ok(v) => r.values[i] = v,
                Err(e) => self.hud.cmd.message(format!("CageEdit: {e}")),
            }
            self.cagec_ask();
            return quiet();
        }
        // NAME=value for a parameter or toggle option.
        if let Some((name, value)) = text.split_once('=') {
            if let Some(opt) = Self::cagec_option(r, name.trim()) {
                if let Some(&(_, i)) = r.param_names.iter().find(|(n, _)| *n == opt) {
                    match narwhal_command_core::text::parse_number(value.trim(), "") {
                        Ok(v) => r.values[i] = v,
                        Err(e) => self.hud.cmd.message(format!("CageEdit: {e}")),
                    }
                    self.cagec_ask();
                    return quiet();
                }
                if Self::cagec_set_toggle(r, &opt, value.trim()) {
                    self.cagec_ask();
                    return quiet();
                }
            }
        }
        if !text.is_empty() {
            if let Some(opt) = Self::cagec_option(r, text) {
                return self.cagec_choose(&opt);
            }
        }
        match r.stage {
            Stage::Captives => {
                if text.is_empty() {
                    let mut names = self.selection_names();
                    let r = self.cagec.as_mut().expect("running");
                    for n in r.captives.drain(..) {
                        if !names.contains(&n) {
                            names.push(n);
                        }
                    }
                    if names.is_empty() {
                        return self.cagec_cancel();
                    }
                    r.captives = names;
                    self.cagec_refresh_params();
                    return self.cagec_next();
                }
                for word in text.split_whitespace() {
                    match self.cagec_object(word) {
                        Some(n) => {
                            let r = self.cagec.as_mut().expect("running");
                            if !r.captives.contains(&n) {
                                r.captives.push(n);
                            }
                        }
                        None => self
                            .hud
                            .cmd
                            .message(format!("CageEdit: no object named {word:?}")),
                    }
                }
                self.cagec_refresh_params();
                self.cagec_ask();
                quiet()
            }
            Stage::Control if !text.is_empty() => match self.cagec_object(text) {
                Some(name) => self.cagec_control_object(&name),
                None => {
                    self.hud.cmd.message(
                        "CageEdit: choose one of: BoundingBox Line Rectangle Box, pick a \
                         control object, or press Enter",
                    );
                    self.cagec_ask();
                    quiet()
                }
            },
            Stage::Pick(_) | Stage::ThreePoint(_) => {
                if let Stage::Pick(k) = r.stage {
                    if r.controller == Ctl::Box && k == 2 {
                        if let Ok(h) = narwhal_command_core::text::parse_number(text, "mm") {
                            r.height = Some(h);
                            return self.cagec_next();
                        }
                    }
                }
                self.cagec_typed_point(text)
            }
            Stage::RegionStep(k) => match region_steps(r.region, solid_controller(r.controller))
                .get(k)
                .copied()
            {
                Some(RStep::Point(_)) => self.cagec_typed_point(text),
                Some(step) => {
                    if text.is_empty() {
                        return self.cagec_next();
                    }
                    match narwhal_command_core::text::parse_number(text, "mm") {
                        Ok(v) if v.is_finite() && v >= 0.0 => {
                            if step == RStep::Radius {
                                r.radius = v;
                            } else {
                                r.falloff = v;
                            }
                            self.cagec_next()
                        }
                        Ok(_) => {
                            self.hud
                                .cmd
                                .message("CageEdit: the distance must not be negative");
                            self.cagec_ask();
                            quiet()
                        }
                        Err(e) => {
                            self.hud.cmd.message(format!("CageEdit: {e}"));
                            self.cagec_ask();
                            quiet()
                        }
                    }
                }
                None => self.cagec_next(),
            },
            _ if text.is_empty() => {
                if r.stage == Stage::Control {
                    return self.cagec_choose("BoundingBox");
                }
                if r.stage == Stage::OtherKind {
                    return self.cagec_choose("Sphere");
                }
                self.cagec_next()
            }
            _ => {
                let names: Vec<String> = Self::cagec_visible(r)
                    .iter()
                    .map(|f| f.split('=').next().unwrap_or_default().to_string())
                    .collect();
                self.hud.cmd.message(format!(
                    "CageEdit: choose one of: {}, or press Enter",
                    names.join(" ")
                ));
                self.cagec_ask();
                quiet()
            }
        }
    }

    fn cagec_typed_point(&mut self, text: &str) -> Changed {
        let [origin, x, y, z] = self.scene.camera().cplane;
        let plane = narwhal_command_core::protocol::CPlane { origin, x, y, z };
        let Some(r) = self.cagec.as_ref() else {
            return quiet();
        };
        let last = match r.stage {
            Stage::ThreePoint(_) => r.frame_picks.last(),
            Stage::RegionStep(_) => r.region_points.last(),
            _ => r.points.last(),
        }
        .copied();
        match narwhal_command_core::text::parse_point(text, &plane, last, "mm") {
            Ok(q) => self.cagec_point(q),
            Err(e) => {
                self.hud.cmd.message(format!("CageEdit: {e}"));
                self.cagec_ask();
                quiet()
            }
        }
    }

    /// A picked point at a point step (the Box height from a point is its signed
    /// distance along the CPlane normal from the first base corner).
    fn cagec_point(&mut self, q: P3) -> Changed {
        let z = self.scene.camera().cplane[3];
        let Some(r) = self.cagec.as_mut() else {
            return quiet();
        };
        match r.stage {
            Stage::Pick(k) => {
                if r.controller == Ctl::Box && k == 2 {
                    let b = r.points[0];
                    r.height = Some((0..3).map(|i| (q[i] - b[i]) * z[i]).sum());
                } else {
                    r.points.push(q);
                }
            }
            Stage::ThreePoint(k) => {
                r.frame_picks.truncate(k);
                r.frame_picks.push(q);
                if k == 2 {
                    let f = &r.frame_picks;
                    if three_point_frame(f[0], f[1], f[2]).is_none() {
                        r.frame_picks.truncate(2);
                        self.hud.cmd.message(
                            "CageEdit: the three points must not be collinear; pick the Y \
                             axis direction again",
                        );
                        self.cagec_ask();
                        return quiet();
                    }
                } else if k == 1 && dist(r.frame_picks[0], q) <= 1e-12 {
                    r.frame_picks.truncate(1);
                    self.hud
                        .cmd
                        .message("CageEdit: the X axis direction must differ from the origin");
                    self.cagec_ask();
                    return quiet();
                }
            }
            Stage::RegionStep(_) => r.region_points.push(q),
            _ => return quiet(),
        }
        self.cagec_next()
    }

    /// An object picked (or named) at the control prompt: an existing cage takes the
    /// captives; a straight two-point line is the Line controller. Anything else is
    /// refused by name and the prompt stays.
    fn cagec_control_object(&mut self, name: &str) -> Changed {
        let Some(o) = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
        else {
            return quiet();
        };
        let id = o.id;
        let line = match &o.geometry {
            Geometry::Curve(c) if c.order == 2 && c.cvs.len() == 8 => {
                let p = |k: usize| {
                    let h = &c.cvs[4 * k..4 * k + 4];
                    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
                };
                Some([p(0), p(1)])
            }
            _ => None,
        };
        let r = self.cagec.as_ref().expect("running");
        if r.captives.contains(&name.to_string()) {
            self.hud
                .cmd
                .message("CageEdit: a captive cannot be its own control object");
            self.cagec_ask();
            return quiet();
        }
        if self.cage_binding_of(id).is_some() {
            let r = self.cagec.as_mut().expect("running");
            r.existing = Some(id);
            self.hud
                .cmd
                .message(format!("CageEdit: the captives join the cage {name}"));
            return self.cagec_next();
        }
        if let Some([a, b]) = line.filter(|[a, b]| dist(*a, *b) > 0.0) {
            let r = self.cagec.as_mut().expect("running");
            r.controller = Ctl::Line;
            r.points = vec![a, b];
            r.from_object = true;
            self.hud
                .cmd
                .message(format!("CageEdit: the line {name} is the Line controller"));
            return self.cagec_next();
        }
        self.hud.cmd.message(format!(
            "CageEdit: {name} cannot be a control object yet (only an existing cage or a \
             straight line); choose a controller"
        ));
        self.cagec_ask();
        quiet()
    }

    fn cagec_choose(&mut self, opt: &str) -> Changed {
        let r = self.cagec.as_mut().expect("running");
        if let Some(&(_, i)) = r.param_names.iter().find(|(n, _)| n == opt) {
            r.pending = Some(i);
            self.cagec_ask();
            return quiet();
        }
        if let Some(c) = CONTROLLERS.iter().find(|c| c.label() == opt) {
            r.controller = *c;
            r.points.clear();
            r.height = None;
            r.from_object = false;
            self.cagec_refresh_params();
            let r = self.cagec.as_mut().expect("running");
            if r.stage == Stage::Control {
                self.hud.cmd.message(mode_message(*c));
                return self.cagec_next();
            }
            r.control_step = false;
            self.hud.cmd.message(mode_message(*c));
            self.cagec_ask();
            return quiet();
        }
        match opt {
            "Deformation" => r.accurate = !r.accurate,
            "PreserveStructure" => r.preserve = !r.preserve,
            "Rigid" => r.rigid = !r.rigid,
            "CPlane" | "World" | "3Point" | "ObjectPlane" => {
                r.coord = match opt {
                    "CPlane" => Coord::CPlane,
                    "World" => Coord::World,
                    "3Point" => Coord::ThreePoint,
                    _ => Coord::ObjectPlane,
                };
                return self.cagec_next();
            }
            "Global" | "Local" => {
                r.region = RegionKind::parse(opt).expect("region");
                return self.cagec_next();
            }
            "Other" => {
                r.region = RegionKind::Sphere;
                return self.cagec_next();
            }
            "Sphere" | "Cylinder" | "Box" => {
                r.region = RegionKind::parse(opt).expect("region");
                r.region_points.clear();
                return self.cagec_next();
            }
            _ => return self.cagec_next(),
        }
        self.cagec_ask();
        quiet()
    }

    pub(super) fn cagec_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(r) = &self.cagec else {
            return Changed::default();
        };
        match r.stage {
            Stage::Captives => {
                if let Some(k) = self.pick_object(x, y) {
                    if !self.scene.selected.contains(&k) {
                        self.scene.selected.push(k);
                        self.scene.selected.sort_unstable();
                    }
                }
                self.cagec_ask();
                quiet()
            }
            Stage::Control => match self.pick_object(x, y) {
                Some(k) => {
                    let name = self.scene.doc.objects[k as usize].id_string();
                    self.cagec_control_object(&name)
                }
                None => Changed::default(),
            },
            _ if self.cagec_wants_point() => match self.snapped(x, y).map(|s| s.point) {
                Some(q) => self.cagec_point(q),
                None => Changed::default(),
            },
            _ => Changed::default(),
        }
    }

    fn cagec_object(&self, word: &str) -> Option<String> {
        let doc = &self.history.authority.as_ref()?.doc;
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| {
                o.id_string().eq_ignore_ascii_case(word)
                    || doc
                        .object(narwhal_host_document::Id(o.id))
                        .is_some_and(|d| !d.attributes.name.is_empty() && d.attributes.name == word)
            })
            .map(|o| o.id_string())
    }

    pub(super) fn cage_binding_of(&self, id: [u8; 16]) -> Option<Binding> {
        let doc = &self.history.authority.as_ref()?.doc;
        let o = doc.object(narwhal_host_document::Id(id))?;
        parse_binding(o.geometry.user_string(CAGE_KEY)?)
    }

    fn cagec_execute(&mut self) -> Changed {
        let r = self.cagec.take().expect("running");
        let result = match r.existing {
            Some(id) => self.cage_join(&r, id),
            None => self.cage_create(&r),
        };
        match result {
            Ok(msg) => {
                {
                    STICKY.with(|s| {
                        let mut s = s.borrow_mut();
                        if r.controller == Ctl::BoundingBox
                            && matches!(r.coord, Coord::World | Coord::CPlane)
                        {
                            s.cplane = r.coord == Coord::CPlane;
                        }
                        for (_, i) in &r.param_names {
                            s.values[*i] = r.values[*i];
                        }
                        s.accurate = r.accurate;
                        s.preserve = r.preserve;
                        s.rigid = r.rigid;
                        s.radius = r.radius;
                        s.falloff = r.falloff;
                    });
                }
                self.cagec_end(msg)
            }
            Err(e) => self.cagec_end(format!("CageEdit: {e}")),
        }
    }

    /// The rest copies of the captives (`(id, encoded rest)`) and their exact points.
    #[allow(clippy::type_complexity)]
    fn cage_rests(
        &self,
        r: &Running,
    ) -> Result<(Vec<(String, serde_json::Value)>, Vec<P3>), String> {
        let mut captives = Vec::new();
        let mut points = Vec::new();
        for name in &r.captives {
            let Some(o) = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| &o.id_string() == name)
            else {
                return Err(format!("{name:?} is not in the document"));
            };
            if self.cage_binding_of(o.id).is_some() {
                return Err(format!("{name:?} is itself a cage"));
            }
            points.extend(
                captive_points(&o.geometry).map_err(|e| format!("{e}. Nothing was created."))?,
            );
            // The rest copy: the captive's exact archive as the document holds it.
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let ho = doc
                .object(narwhal_host_document::Id(o.id))
                .ok_or("no document object")?;
            let rest = doc
                .geometry_archive(narwhal_host_document::Id(o.id))
                .map_err(|e| e.to_string())?;
            let mut entry = encode_rest(&rest)?;
            // An exact master with no recipe (a joined polysurface, a trimmed surface):
            // its rest copy carries the master itself, so it rebuilds exactly (OURS).
            if let (Some(m), None) = (&ho.master, ho.geometry.recipe()) {
                use base64::Engine as _;
                entry["master"] = base64::engine::general_purpose::STANDARD
                    .encode(&m.bintools[..])
                    .into();
            }
            captives.push((name.clone(), entry));
        }
        if captives.is_empty() {
            return Err("select the objects to edit".into());
        }
        Ok((captives, points))
    }

    fn cagec_settings(r: &Running) -> Settings {
        Settings {
            accurate: r.accurate,
            preserve: r.preserve,
            rigid: r.rigid,
            influence: Influence {
                kind: r.region,
                points: if r.region == RegionKind::Global || r.region == RegionKind::Local {
                    Vec::new()
                } else {
                    r.region_points.clone()
                },
                radius: if r.region == RegionKind::Global {
                    0.0
                } else {
                    r.radius
                },
                falloff: if r.region == RegionKind::Global {
                    0.0
                } else {
                    r.falloff
                },
            },
        }
    }

    /// An existing cage picked as the control object: the captives join its binding
    /// (their rest copies as they are now), as ONE Undo step. Only a cage at rest takes
    /// new captives: a rest copy is the captive's shape in the REST cage.
    fn cage_join(&mut self, r: &Running, id: [u8; 16]) -> Result<String, String> {
        let b = self
            .cage_binding_of(id)
            .ok_or("the control object is no longer a cage")?;
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id == id) else {
            return Err("the cage is not in the document".into());
        };
        let lat = cage_lattice(&b.cage, &o.geometry)?;
        if lat
            .iter()
            .zip(b.cage.rest_points())
            .any(|(p, q)| dist(*p, q) > 1e-9)
        {
            return Err(
                "the cage has been edited; adding captives to an edited cage is not \
                 implemented yet. Nothing was changed."
                    .into(),
            );
        }
        let (mut captives, _) = self.cage_rests(r)?;
        let v: serde_json::Value = serde_json::from_str(&b.text).map_err(|e| e.to_string())?;
        let mut all: Vec<(String, serde_json::Value)> = v["captives"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|c| Some((c.get("id")?.as_str()?.to_string(), c.get("rest")?.clone())))
            .collect();
        captives.retain(|(n, _)| !all.iter().any(|(k, _)| k == n));
        let added = captives.len();
        all.extend(captives);
        let settings = v.get("narwhal").map(|_| b.settings.clone());
        let json = binding_json(&b.cage, &all, settings.as_ref());
        let cage_name = o.id_string();
        let auth = self.history.authority.as_mut().ok_or("no document")?;
        let n = auth
            .doc
            .with_geometry_user_string(narwhal_host_document::Id(id), CAGE_KEY, Some(&json))
            .map_err(|e| e.to_string())?;
        auth.step("CageEdit", |t| t.replace_object(n))?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(format!(
            "{added} object(s) added to the cage {cage_name}; edit its points to deform them."
        ))
    }

    /// `CageEditCmd.execute`: validates, builds the cage and adds it with its binding as
    /// ONE Undo step. Err is the reason (shown after "CageEdit: ").
    fn cage_create(&mut self, r: &Running) -> Result<String, String> {
        let (captives, points) = self.cage_rests(r)?;
        let idx: Vec<usize> = r.param_names.iter().map(|(_, i)| *i).collect();
        let vals: Vec<f64> = idx.iter().map(|&i| r.values[i]).collect();
        if vals.iter().any(|v| !v.is_finite() || v.fract() != 0.0) {
            return Err("PointCount and Degree must be finite whole numbers".into());
        }
        let half = idx.len() / 2;
        if vals[..half]
            .iter()
            .any(|&c| c < 2.0 || c > MAX_CAGE_POINT_COUNT as f64)
        {
            return Err(
                "PointCount must be at least 2 and at most 64 (implementation limit)".into(),
            );
        }
        if vals[half..].iter().any(|&d| !(1.0..=63.0).contains(&d)) {
            return Err("Degree must be from 1 to 63 (implementation limit)".into());
        }
        let cu = |k: usize| r.values[k] as usize;
        let du = |k: usize| r.values[3 + k] as usize;
        let [_, x, y, z] = self.scene.camera().cplane;
        let plane = [x, y, z];
        let p = &r.points;
        let cage = match r.controller {
            Ctl::BoundingBox => {
                let axes = self
                    .cagec_axes(r)
                    .ok_or("the coordinate system is not valid. Nothing was created.")?;
                // A flat direction (not a shown parameter) is dropped by `bounding`;
                // give it a valid count so it is not refused.
                let c = |k: usize| if idx.contains(&k) { cu(k) } else { 2 };
                let d = |k: usize| if idx.contains(&(3 + k)) { du(k) } else { 1 };
                Cage::bounding(&points, axes, [d(0), d(1), d(2)], [c(0), c(1), c(2)]).map_err(
                    |code| {
                        format!(
                            "{}. Nothing was created.",
                            match code {
                                -4 => "the captives have no extent to cage",
                                -5 => "PointCount must be at least 2 in every direction",
                                _ => "the cage frame is not valid",
                            }
                        )
                    },
                )?
            }
            Ctl::Line => Cage::from_line(p[0], p[1], du(0), cu(0))
                .ok_or("Line controller requires two distinct points. Nothing was created.")?,
            Ctl::Rectangle => {
                Cage::from_rectangle(p[0], p[1], plane, [du(0), du(1)], [cu(0), cu(1)]).ok_or(
                    "Rectangle controller requires two corners with nonzero width and length. \
                     Nothing was created.",
                )?
            }
            Ctl::Box => Cage::from_box(
                p[0],
                p[1],
                r.height.unwrap_or(0.0),
                plane,
                [du(0), du(1), du(2)],
                [cu(0), cu(1), cu(2)],
            )
            .ok_or(
                "Box controller requires two base corners with nonzero width and length and \
                 a nonzero height. Nothing was created.",
            )?,
        };
        let rest = cage.rest_points();
        let verts: Vec<P3> = serpentine(cage.counts)
            .into_iter()
            .map(|i| rest[i])
            .collect();
        if verts.len() == 1 {
            return Err(
                "the captives are a single point; there is nothing to cage. Nothing was created."
                    .into(),
            );
        }
        // A flat cage is a real NURBS surface; a 1-D or 3-D one the serpentine polyline.
        let poly = surface_cage(&cage, &rest)
            .unwrap_or_else(|| Geometry::Curve(crate::geom::polyline(&verts)));
        let json = binding_json(&cage, &captives, Some(&Self::cagec_settings(r)));
        // The binding is GEOMETRY user text, as `cage.SetUserString` stores it.
        let bytes = narwhal_host_document::build::with_user_string(
            &crate::authority::encode(&poly)?,
            CAGE_KEY,
            Some(&json),
        )
        .map_err(|e| e.to_string())?;
        let name = self.history.next_name("Cage");
        let auth = self.history.authority.as_mut().ok_or("no document")?;
        let layer = auth.layer()?;
        let id = auth.step("CageEdit", |t| {
            let mut o = t.document().new_object(bytes, layer)?;
            o.attributes.name = name.clone();
            t.add_object(o)
        })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        // The cage's points are shown so they can be edited at once (`ui.set_points_on`).
        if !self.points_on.contains(&id.0) {
            self.points_on.push(id.0);
        }
        let shape = cage
            .counts
            .iter()
            .filter(|c| **c > 1)
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
            .join(" x ");
        let note = if r.controller == Ctl::Box {
            " Control points outside the box remain unchanged."
        } else {
            ""
        };
        Ok(format!(
            "Created {name} ({shape} cage points) around {} object(s); edit its points to \
             deform them.{note} {LIMITATION}",
            captives.len()
        ))
    }

    /// What moving the cage points by their shares `picked` of `m` does to the captives
    /// (`ui._refresh_cage_captives` -> `cage.refresh`): each captive is rebuilt from its
    /// rest copy by the route the module doc describes. Err refuses the whole edit by
    /// name (nothing moves).
    pub(super) fn cage_follow(
        &self,
        picked: &super::soft_transform::Shares,
        m: &[f64; 16],
    ) -> Result<Follow, String> {
        use narwhal_host_document as hd;
        let mut out = Follow::default();
        let tol = self.model_tolerance();
        for (id, shares) in picked {
            let id = *id;
            let Some(b) = self.cage_binding_of(id) else {
                continue;
            };
            let Some(o) = self.scene.doc.objects.iter().find(|o| o.id == id) else {
                continue;
            };
            let mut nc = o.geometry.clone();
            let ncv = cage_cvs_mut(&mut nc)
                .ok_or("CageEdit: the cage is no longer a polyline or a surface")?;
            super::soft_transform::move_cvs(ncv, shares, m);
            let cage = &b.cage;
            let set = &b.settings;
            let lat = cage_lattice(cage, &nc)?;
            let map = point_map(cage, &lat, &set.influence);
            let global = set.influence.kind == RegionKind::Global;
            let affine = cage.affine_map(&lat).filter(|_| global).map(|a| m16(&a));
            // The edited cage keeps its binding text byte for byte.
            let cage_bytes = hd::build::with_user_string(
                &crate::authority::encode(&nc)?,
                CAGE_KEY,
                Some(&b.text),
            )
            .map_err(|e| e.to_string())?;
            out.edits.push((id, cage_bytes));
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let layer = self
                .history
                .authority
                .as_ref()
                .ok_or("no document")?
                .layer()?;
            for (cid, rest, master) in &b.captives {
                let Some(co) = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .find(|o| &o.id_string() == cid)
                else {
                    continue; // a deleted captive is not refreshed (`replace_geometry`)
                };
                let rest = rest.as_ref().ok_or_else(|| {
                    format!("CageEdit: the cage holds no rest copy of {cid}; nothing was moved")
                })?;
                let parsed = doc
                    .new_object(rest.clone().into(), layer)
                    .map_err(|e| format!("CageEdit: the rest copy of {cid} is unreadable ({e})"))?;
                let (rest_geom, solid) = match parsed.geometry.recipe() {
                    Some(r) => (
                        Geometry::Solid(crate::exact::Source::Recipe(r.to_string())),
                        true,
                    ),
                    None if parsed.geometry.user_string(hd::MASTER_KEY).is_some() => {
                        let Some(m) = master else {
                            return Err(format!(
                                "CageEdit: the rest copy of {cid} is an exact solid without a \
                                 recipe or a kept master (a cage made by an older version), so \
                                 it cannot be rebuilt exactly; nothing was moved"
                            ));
                        };
                        (
                            Geometry::Solid(crate::exact::Source::Master(m.clone())),
                            true,
                        )
                    }
                    None => (
                        hd::display::decode(rest)
                            .ok()
                            .and_then(crate::authority::from_display)
                            .ok_or_else(|| {
                                format!("CageEdit: the rest copy of {cid} cannot be drawn")
                            })?,
                        false,
                    ),
                };
                if out.geoms.iter().any(|(k, _)| *k == co.id) {
                    return Err(format!("CageEdit: {cid} is held by two edited cages"));
                }
                let pts = captive_points(&rest_geom).map_err(|e| format!("CageEdit: {e}"))?;
                let inside = pts.iter().all(|p| cage.local(*p).is_some());
                // The exact affine route: Rigid (a translation), or a Global affine edit
                // of a captive entirely inside the cage.
                let exact = if set.rigid {
                    let c = bbox_center(&pts);
                    Some(crate::geom::translation(sub(map(c), c)))
                } else if inside {
                    affine
                } else {
                    None
                };
                let Some(a) = exact else {
                    let structured = solid
                        || !matches!(
                            &rest_geom,
                            Geometry::Point(_) | Geometry::Mesh { .. } | Geometry::Curve(_)
                        ) && !matches!(&rest_geom, Geometry::Brep { faces, edges }
                                if crate::authority::surface_object(faces, edges));
                    if let (true, Geometry::Solid(source)) = (structured, &rest_geom) {
                        // The exact OCCT route (`cage_exact`): NURBS-converted, poles
                        // mapped, topology kept, valid and airtight or refused by name.
                        let (geom, dev) = exact_cage_route(source, &map, set, tol)
                            .map_err(|e| format!("CageEdit: {cid}: {e}; nothing was moved"))?;
                        let worst = out.deviation.max(dev);
                        out.deviation = worst;
                        out.note = Some(format!(
                            "CageEdit: approx (exact OCCT control-point route): the captives \
                             keep their faces, trims and edges as smooth NURBS; max deviation \
                             from the exact deformation {}",
                            format_num(worst)
                        ));
                        out.geoms.push((co.id, geom));
                        continue;
                    }
                    if structured {
                        return Err(format!("{NON_AFFINE} ({cid})"));
                    }
                    let refine = (set.accurate && !set.preserve).then_some(tol);
                    let ap = deform_by(&map, &rest_geom, refine)
                        .map_err(|e| format!("CageEdit: {cid}: {e}"))?;
                    if ap.deviation > 0.0 || ap.levels > 0 {
                        let worst = out.deviation.max(ap.deviation);
                        out.deviation = worst;
                        let route = if ap.levels > 0 {
                            format!(
                                "control-point route, Accurate: knots refined exactly {} \
                                 time(s) toward the tolerance {}",
                                ap.levels,
                                format_num(tol)
                            )
                        } else {
                            "control-point route".to_string()
                        };
                        out.note = Some(format!(
                            "CageEdit: approx ({route}): the captives keep their NURBS \
                             degree and weights; max deviation from the exact deformation {}",
                            format_num(worst)
                        ));
                    }
                    out.geoms.push((co.id, ap.geometry));
                    continue;
                };
                let geom = if solid {
                    let mut g = rest_geom;
                    crate::geom::transform(&mut g, &a)?;
                    g
                } else {
                    let bytes = hd::build::with_user_string(
                        &hd::build::transformed(rest, &a).map_err(|e| {
                            format!("CageEdit: the exact affine cage move failed ({e})")
                        })?,
                        CAGE_DEFORM_KEY,
                        Some(CAGE_AFFINE_VALUE),
                    )
                    .map_err(|e| e.to_string())?;
                    let g = hd::display::decode(&bytes)
                        .ok()
                        .and_then(crate::authority::from_display)
                        .ok_or_else(|| format!("CageEdit: {cid} cannot be drawn after the move"))?;
                    out.edits.push((co.id, bytes));
                    g
                };
                out.geoms.push((co.id, geom));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    fn cvs(a: &App, name: &str) -> Vec<P3> {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .unwrap();
        let mut g = o.geometry.clone();
        dehom(cage_cvs_mut(&mut g).expect("a curve or a surface"))
    }

    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    fn cage_points(a: &App, name: &str) -> Vec<P3> {
        cvs(a, name)
    }

    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    fn close(p: P3, q: P3) {
        assert!((0..3).all(|i| (p[i] - q[i]).abs() < 1e-9), "{p:?} != {q:?}");
    }

    #[test]
    fn serpentine_visits_every_lattice_point_once_adjacent() {
        let o = serpentine([3, 2, 2]);
        assert_eq!(o, vec![0, 1, 2, 5, 4, 3, 9, 10, 11, 8, 7, 6]);
        let mut s = o.clone();
        s.sort_unstable();
        assert_eq!(s, (0..12).collect::<Vec<_>>());
    }

    #[test]
    fn prompts_options_and_refusals_as_today() {
        let mut a = app();
        typed(&mut a, "CageEdit\n");
        assert_eq!(
            last(&a),
            "Select captive objects ( BoundingBox  Line  Rectangle  Box  XPointCount=4  \
             YPointCount=4  ZPointCount=4  XDegree=3  YDegree=3  ZDegree=3 ):"
        );
        typed(&mut a, "Line\n");
        assert_eq!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .rev()
                .nth(1)
                .cloned()
                .unwrap_or_default(),
            "CageEdit: Line controller -- pick the start and end of the line"
        );
        assert_eq!(
            last(&a),
            "Select captive objects ( BoundingBox  Line  Rectangle  Box  PointCount=4  \
             Degree=3 ):"
        );
        typed(&mut a, "\n");
        assert_eq!(last(&a), "CageEdit cancelled");
        assert!(a.cagec.is_none());
        // A curve is captive; the control prompt only takes a controller or Enter.
        typed(&mut a, "Line\nw0,0,0\nw4,2,0\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("CageEdit\n{line}\n\n"));
        assert_eq!(
            last(&a),
            "Select control object ( BoundingBox  Line  Rectangle  Box  \
             Deformation=Accurate  PreserveStructure=No  Rigid=No ):"
        );
        typed(&mut a, "zz\n");
        assert_eq!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .rev()
                .nth(1)
                .cloned()
                .unwrap_or_default(),
            "CageEdit: choose one of: BoundingBox Line Rectangle Box, pick a control object, \
             or press Enter"
        );
        typed(&mut a, "\n");
        assert_eq!(
            last(&a),
            "Coordinate system <World> ( CPlane  World  3Point ):"
        );
        typed(&mut a, "\n");
        // The line is flat in Z: a U/V control (MEASURED naming).
        assert_eq!(
            last(&a),
            "Cage parameters ( UPointCount=4  VPointCount=4  UDegree=3  VDegree=3 ):"
        );
        typed(&mut a, "UPointCount=1\n\n\n");
        assert_eq!(
            last(&a),
            "CageEdit: PointCount must be at least 2 and at most 64 (implementation limit)"
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "nothing was created");
    }

    /// BoundingBox cage around a curve and a box solid: one Undo step; moving ALL cage
    /// points (affine) moves both captives exactly in the same step; moving one point
    /// (not affine) deforms the solids by the exact OCCT route.
    #[cfg(feature = "exact")]
    #[test]
    fn cage_moves_captives_exactly_in_one_undo_step_and_deforms_solids_exactly() {
        let mut a = app();
        typed(&mut a, "Line\nw0,0,0\nw4,2,1\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, "Box\nw1,0,0\nw3,1,0\n1\n");
        let bx = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, "Cylinder\nw2,4,0\n1\n2\n");
        let cyl = a.scene.doc.objects.last().unwrap().id_string();
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n0 = steps(&a);
        typed(
            &mut a,
            &format!("CageEdit\n{line} {bx} {cyl}\n\nBoundingBox\n\n"),
        );
        typed(&mut a, "XPointCount=2\nYPointCount=2\nZPointCount=2\n\n\n");
        assert!(
            last(&a).starts_with("Created Cage1 (2 x 2 x 2 cage points) around 3 object(s)"),
            "{}",
            last(&a)
        );
        assert_eq!(steps(&a), n0 + 1, "the cage is one Undo step");
        let cage = a.scene.doc.objects.last().unwrap();
        let (cage_name, cage_id) = (cage.id_string(), cage.id);
        assert!(a.points_on.contains(&cage_id));
        assert_eq!(cvs(&a, &cage_name).len(), 8);
        // Stretch: every cage point scaled 2x in X about the origin (affine).
        let mut m = crate::geom::translation([0.0; 3]);
        m[0] = 2.0;
        a.sel_points = (0..8).map(|k| (cage_id, k)).collect();
        let n1 = steps(&a);
        a.move_points(&m).expect("affine cage edit");
        assert_eq!(steps(&a), n1 + 1, "cage and captives in ONE Undo step");
        let l = cvs(&a, &line);
        close(l[0], [0.0, 0.0, 0.0]);
        close(l[1], [8.0, 2.0, 1.0]);
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == bx)
            .unwrap();
        // The box is an exact recipe solid (6 PLANE faces): its exact bounds.
        let Geometry::Solid(s) = &o.geometry else {
            panic!("the box stays an exact solid")
        };
        let (lo, hi) = crate::exact::tight_bounds(s).unwrap();
        // A stretched box is rebuilt on six planes whose vertices carry OCCT's 1e-7
        // tolerance, which tight_bounds includes (geometry_core
        // `rigid_move_scale_and_stretch_are_exact_and_singular_is_refused`).
        for (g, w) in lo.iter().chain(&hi).zip([2.0, 0.0, 0.0, 6.0, 1.0, 1.0]) {
            assert!((g - w).abs() <= 2e-7, "{lo:?} {hi:?}");
        }
        let id = narwhal_host_document::Id(o.id);
        let summary = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .exact_solid_summary(id);
        assert_eq!(
            summary.unwrap(),
            "6 faces: Plane 6, closed",
            "still six planes"
        );
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == cyl)
            .unwrap();
        let Geometry::Solid(s) = &o.geometry else {
            panic!("the cylinder stays an exact solid")
        };
        let (lo, hi) = crate::exact::tight_bounds(s).unwrap();
        close(lo, [2.0, 3.0, 0.0]);
        close(hi, [6.0, 5.0, 2.0]);
        // One cage point alone: not affine. The curve takes the control-point route and
        // the solids the exact OCCT route: still exact, closed, same faces.
        // SoftTransform would change the solids through the cage: it says it is left out.
        typed(&mut a, "SoftTransform Enable=Yes Radius=100\n");
        a.sel_points = vec![(cage_id, 0)];
        a.move_points(&crate::geom::translation([0.0, 0.0, 3.0]))
            .expect("a non-affine edit deforms solids by the exact OCCT route");
        close(cvs(&a, &line)[0], [0.0, 0.0, 3.0]);
        close(*cvs(&a, &line).last().unwrap(), [8.0, 2.0, 1.0]);
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("not applied to the corners of solids and the points of cages")));
        for (name, faces) in [(&bx, "6 faces"), (&cyl, "3 faces")] {
            let o = a.scene.doc.objects.iter().find(|o| &o.id_string() == name);
            let summary = a
                .history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .exact_solid_summary(narwhal_host_document::Id(o.unwrap().id))
                .unwrap();
            assert!(
                summary.starts_with(faces) && summary.ends_with("closed"),
                "{summary}"
            );
        }
        // Undo restores cage and captives together.
        typed(&mut a, "Undo\n");
        close(cvs(&a, &line)[0], [0.0, 0.0, 0.0]);
        close(cvs(&a, &line)[1], [8.0, 2.0, 1.0]);
    }

    /// Today's app's binding for a 2x2x2 degree-1 cage around the line (0,0,0)-(4,2,1),
    /// made by `cage.make_cage` (rest: `CommonObject.Encode()`, archive3dm 60). The
    /// captive id is replaced by the native line's.
    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    const TODAY_BINDING: &str = r#"{"origin": [0.0, 0.0, 0.0], "axes": [[4.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 1.0]], "degrees": [1, 1, 1], "counts": [2, 2, 2], "captives": [{"id": "4bc1d78e-c179-4943-bca2-cb6aa243dbab", "rest": {"version": 10000, "archive3dm": 60, "opennurbs": -1869833980, "data": "+n8CAM4AAAAAAAAA+/8CABQAAAAAAAAA3dTXTkfp0xG/5QAQgwEi8BDyeHD8/wIAlgAAAAAAAAARAwAAAAAAAAACAAAAAgAAAAAAAAAAAAAAAAAAAAAA8D8AAAAAAAAAAAAAAAAAAAAAAAAAAAAA8L8AAAAAAAAAAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAAAAA8D8CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAEEAAAAAAAAAAQAAAAAAAAPA/AF1lvlH/fwKAAAAAAAAAAAA="}}]}"#;
    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    const TODAY_ID: &str = "4bc1d78e-c179-4943-bca2-cb6aa243dbab";

    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    fn cage_text(a: &App, name: &str) -> String {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .unwrap();
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.object(narwhal_host_document::Id(o.id))
            .unwrap()
            .geometry
            .user_string(CAGE_KEY)
            .expect("the binding is geometry user text")
            .to_string()
    }

    /// A 2x2x2 degree-1 cage around the line (0,0,0)-(4,2,1): (line, cage name, cage id).
    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    fn line_cage(a: &mut App) -> (String, String, [u8; 16]) {
        typed(a, "Line\nw0,0,0\nw4,2,1\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        typed(a, &format!("CageEdit\n{line}\n\nBoundingBox\n\n"));
        typed(
            a,
            "XPointCount=2\nYPointCount=2\nZPointCount=2\nXDegree=1\nYDegree=1\nZDegree=1\n\n\n",
        );
        let cage = a.scene.doc.objects.last().unwrap();
        (line, cage.id_string(), cage.id)
    }

    /// A single cage point moved (not affine): a curve captive follows by the named
    /// APPROX control-point route, the deviation is reported, ONE Undo restores it.
    #[cfg(feature = "exact")]
    #[test]
    fn non_affine_cage_edit_deforms_curve_by_named_approx_route() {
        let mut a = app();
        let (line, cage_name, cage_id) = line_cage(&mut a);
        let before = cvs(&a, &line);
        let cage_before = cvs(&a, &cage_name);
        // The cage corner nearest the line's end (4,2,1).
        let k = (0..cage_before.len())
            .min_by(|&i, &j| {
                dist(cage_before[i], [4.0, 2.0, 1.0])
                    .total_cmp(&dist(cage_before[j], [4.0, 2.0, 1.0]))
            })
            .unwrap();
        a.sel_points = vec![(cage_id, k)];
        a.move_points(&crate::geom::translation([0.0, 0.0, 3.0]))
            .expect("non-affine edit of a curve captive");
        let after = cvs(&a, &line);
        close(after[0], before[0]);
        close(*after.last().unwrap(), [4.0, 2.0, 4.0]);
        let msg = a.hud.cmd.transcript().join("\n");
        assert!(msg.contains("approx (control-point route"), "{msg}");
        typed(&mut a, "Undo\n");
        close(cvs(&a, &line)[1], before[1]);
        close(cvs(&a, &cage_name)[k], cage_before[k]);
    }

    /// The control-point route's reported deviation is measured: zero for an affine
    /// lattice, positive for a curved image of a straight segment.
    #[test]
    fn approx_deviation_is_measured() {
        let cage = Cage::new(
            [0.0; 3],
            [[4.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 1.0]],
            [1, 1, 1],
            [2, 2, 2],
        )
        .expect("cage");
        let rest = cage.rest_points();
        let line = Geometry::Curve(crate::document::NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 4.0, 2.0, 1.0, 1.0],
            rational: false,
        });
        let (_, d0) = approx_deform(&cage, &rest, &line).unwrap();
        assert!(d0 < 1e-12, "{d0}");
        let mut moved = rest.clone();
        // Lift the corner (4,0,0): the diagonal's exact image bends.
        let i = moved
            .iter()
            .position(|p| dist(*p, [4.0, 0.0, 0.0]) < 1e-9)
            .unwrap();
        moved[i][2] += 2.0;
        let (_, d1) = approx_deform(&cage, &moved, &line).unwrap();
        assert!(d1 > 0.05, "{d1}");
    }

    #[cfg_attr(not(feature = "exact"), allow(dead_code))]
    fn scale_all_x2(a: &mut App, cage_id: [u8; 16]) {
        let mut m = crate::geom::translation([0.0; 3]);
        m[0] = 2.0;
        a.sel_points = (0..8).map(|k| (cage_id, k)).collect();
        a.move_points(&m).expect("affine cage edit");
    }

    /// The stored binding is today's text: same keys, order and frame as `cage.make_cage`
    /// writes, and a rest copy in the standalone object encoding that decodes to the line.
    #[cfg(feature = "exact")]
    #[test]
    fn binding_is_stored_in_todays_format() {
        let mut a = app();
        let (line, cage_name, _) = line_cage(&mut a);
        let text = cage_text(&a, &cage_name);
        let head = TODAY_BINDING.split(TODAY_ID).next().unwrap();
        assert_eq!(text.split(&line).next().unwrap(), head, "{text}");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let rest = &v["captives"][0]["rest"];
        let keys: Vec<&String> = rest.as_object().unwrap().keys().collect();
        let mut want = vec!["archive3dm", "data", "opennurbs", "version"];
        want.sort_unstable();
        assert_eq!(keys, want);
        assert_eq!(rest["version"], 10000);
        assert_eq!(
            rest["archive3dm"], 80,
            "the archive version the bytes were written with"
        );
        let today: serde_json::Value = serde_json::from_str(TODAY_BINDING).unwrap();
        assert_eq!(rest["opennurbs"], today["captives"][0]["rest"]["opennurbs"]);
        let b = parse_binding(&text).unwrap();
        let g = narwhal_host_document::display::decode(b.captives[0].1.as_ref().unwrap())
            .ok()
            .and_then(crate::authority::from_display)
            .unwrap();
        let Geometry::Curve(c) = g else {
            panic!("the rest is the line")
        };
        assert_eq!(c.cvs.len(), 8);
        close([c.cvs[4], c.cvs[5], c.cvs[6]], [4.0, 2.0, 1.0]);
    }

    /// A cage made by today's app drives a native captive from its REST copy: the line is
    /// moved away first, and the cage edit rebuilds it from the rest (as `cage.refresh`).
    #[cfg(feature = "exact")]
    #[test]
    fn cage_made_by_today_refreshes_from_its_rest_copy() {
        let mut a = app();
        let (line, cage_name, cage_id) = line_cage(&mut a);
        let today = TODAY_BINDING.replace(TODAY_ID, &line);
        let auth = a.history.authority.as_mut().unwrap();
        let o = auth
            .doc
            .with_geometry_user_string(narwhal_host_document::Id(cage_id), CAGE_KEY, Some(&today))
            .unwrap();
        auth.step("Today", |t| t.replace_object(o)).unwrap();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        typed(&mut a, &format!("Move\n{line}\n\n0,0,0\n0,0,5\n"));
        close(cvs(&a, &line)[0], [0.0, 0.0, 5.0]);
        scale_all_x2(&mut a, cage_id);
        let l = cvs(&a, &line);
        close(l[0], [0.0, 0.0, 0.0]);
        close(l[1], [8.0, 2.0, 1.0]);
        assert_eq!(
            cage_text(&a, &cage_name),
            today,
            "the binding text is kept byte for byte"
        );
    }

    /// A whole-cage Move leaves the captives where they are; the next point edit rebuilds
    /// them from their rest copies against the MOVED cage (today's `cage.refresh`).
    #[cfg(feature = "exact")]
    #[test]
    fn whole_cage_move_then_point_edit_as_today() {
        let mut a = app();
        let (line, cage_name, cage_id) = line_cage(&mut a);
        let text = cage_text(&a, &cage_name);
        typed(&mut a, &format!("Move\n{cage_name}\n\n0,0,0\n10,0,0\n"));
        close(cvs(&a, &cage_name)[0], [10.0, 0.0, 0.0]);
        close(cvs(&a, &line)[1], [4.0, 2.0, 1.0]);
        assert_eq!(
            cage_text(&a, &cage_name),
            text,
            "a moved cage keeps its binding"
        );
        // An identity edit of all points: the captive is its rest under the moved cage.
        a.sel_points = (0..8).map(|k| (cage_id, k)).collect();
        a.move_points(&crate::geom::translation([0.0; 3])).unwrap();
        let l = cvs(&a, &line);
        close(l[0], [10.0, 0.0, 0.0]);
        close(l[1], [14.0, 2.0, 1.0]);
    }

    /// #1395: SelControls adds the visible, unlocked CageEdit cages -- never their
    /// captives or ordinary objects with control points on -- and records no Undo.
    #[cfg(feature = "exact")]
    #[test]
    fn selcontrols_selects_the_cages_only() {
        let mut a = app();
        typed(&mut a, "Line\nw0,5,0\nw4,5,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sel_points.clear();
        typed(&mut a, "SelControls\n");
        assert!(a.scene.selected.is_empty());
        assert!(last(&a).contains("No objects added"), "{}", last(&a));
        let (_, _, cage1) = line_cage(&mut a);
        let (_, _, cage2) = line_cage(&mut a);
        let index = |a: &App, id: [u8; 16]| {
            a.scene.doc.objects.iter().position(|o| o.id == id).unwrap() as u32
        };
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected.clear();
        a.sel_points.clear();
        let n0 = steps(&a);
        typed(&mut a, "SelControls\n");
        let mut want = vec![index(&a, cage1), index(&a, cage2)];
        want.sort_unstable();
        assert_eq!(a.scene.selected, want, "{:?}", a.hud.cmd.transcript());
        assert_eq!(steps(&a), n0, "selection only: no Undo record");
        // A hidden cage is skipped.
        a.scene.selected = vec![index(&a, cage2)];
        typed(&mut a, "Hide\n");
        a.scene.selected.clear();
        a.sel_points.clear();
        typed(&mut a, "SelControls\n");
        assert_eq!(a.scene.selected, vec![index(&a, cage1)]);
    }

    #[cfg(feature = "exact")]
    fn settings_of(a: &App, cage_name: &str) -> Settings {
        parse_binding(&cage_text(a, cage_name)).unwrap().settings
    }

    fn reset_sticky() {
        STICKY.with(|s| {
            let mut s = s.borrow_mut();
            s.accurate = true;
            s.preserve = false;
            s.rigid = false;
            s.cplane = false;
            s.radius = 1.0;
            s.falloff = 1.0;
        });
    }

    /// MEASURED control prompt: Deformation (Accurate/Fast), PreserveStructure and Rigid
    /// toggle when chosen, take NAME=value, are stored in the versioned binding and stick.
    #[cfg(feature = "exact")]
    #[test]
    fn control_prompt_toggles_are_stored_and_sticky() {
        reset_sticky();
        let mut a = app();
        typed(&mut a, "Line\nw0,0,0\nw4,2,1\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("CageEdit\n{line}\n\nDeformation\n"));
        assert!(last(&a).contains("Deformation=Fast"), "{}", last(&a));
        typed(&mut a, "PreserveStructure\nRigid=Yes\n");
        assert!(
            last(&a).ends_with("Deformation=Fast  PreserveStructure=Yes  Rigid=Yes ):"),
            "{}",
            last(&a)
        );
        typed(&mut a, "BoundingBox\n\n\n\n");
        let cage = a.scene.doc.objects.last().unwrap().id_string();
        let s = settings_of(&a, &cage);
        assert!(!s.accurate && s.preserve && s.rigid, "{s:?}");
        assert!(cage_text(&a, &cage).contains("\"narwhal\": {\"version\": 2"));
        // Sticky into the next run.
        typed(&mut a, &format!("CageEdit\n{line}\n\n"));
        assert!(
            last(&a).ends_with("Deformation=Fast  PreserveStructure=Yes  Rigid=Yes ):"),
            "{}",
            last(&a)
        );
        typed(&mut a, "\x1b");
        reset_sticky();
    }

    /// Rigid=Yes: a non-affine edit (one cage point) moves even an exact SOLID captive,
    /// exactly, by the cage displacement of its centre; still six planes; one Undo.
    #[cfg(feature = "exact")]
    #[test]
    fn rigid_moves_a_solid_exactly_under_a_non_affine_edit() {
        reset_sticky();
        let mut a = app();
        typed(&mut a, "Box\nw0,0,0\nw2,2,0\n2\n");
        let bx = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("CageEdit\n{bx}\n\nRigid\nBoundingBox\n\n"));
        typed(
            &mut a,
            "XPointCount=2\nYPointCount=2\nZPointCount=2\nXDegree=1\nYDegree=1\nZDegree=1\n\n\n",
        );
        let cage = a.scene.doc.objects.last().unwrap();
        let (cage_name, cage_id) = (cage.id_string(), cage.id);
        assert!(settings_of(&a, &cage_name).rigid);
        // Every corner up by 4 except none: lift ALL top corners by 4 and one bottom
        // corner by 4 -- not affine.
        let pts = cvs(&a, &cage_name);
        let top: Vec<usize> = (0..8).filter(|&k| pts[k][2] > 1.0).collect();
        let bottom = (0..8).find(|&k| pts[k][2] < 1.0).unwrap();
        a.sel_points = top.iter().map(|&k| (cage_id, k)).collect();
        a.sel_points.push((cage_id, bottom));
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n0 = steps(&a);
        a.move_points(&crate::geom::translation([0.0, 0.0, 4.0]))
            .expect("rigid follows a non-affine edit");
        assert_eq!(steps(&a), n0 + 1);
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == bx)
            .unwrap();
        let Geometry::Solid(s) = &o.geometry else {
            panic!("still an exact solid")
        };
        let (lo, hi) = crate::exact::tight_bounds(s).unwrap();
        // Centre (1,1,1): trilinear weights of the five moved corners 5/8 -> +2.5 in Z.
        for (g, w) in lo.iter().chain(&hi).zip([0.0, 0.0, 2.5, 2.0, 2.0, 4.5]) {
            assert!((g - w).abs() <= 1e-6, "{lo:?} {hi:?}");
        }
        let summary = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .exact_solid_summary(narwhal_host_document::Id(o.id));
        assert_eq!(summary.unwrap(), "6 faces: Plane 6, closed");
        reset_sticky();
    }

    /// The exact OCCT route without Rigid: a box solid bent by one lifted cage corner
    /// stays ONE exact master with its six faces, now smooth B-splines (never facets),
    /// valid and airtight; its top corner follows the cage corner exactly, the history
    /// names the route and its measured deviation, and one Undo restores it.
    #[cfg(feature = "exact")]
    #[test]
    fn non_affine_edit_bends_a_solid_by_the_exact_occt_route() {
        reset_sticky();
        let mut a = app();
        typed(&mut a, "Box\nw0,0,0\nw2,2,0\n2\n");
        let bx = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("CageEdit\n{bx}\n\nBoundingBox\n\n"));
        typed(
            &mut a,
            "XPointCount=2\nYPointCount=2\nZPointCount=2\nXDegree=1\nYDegree=1\nZDegree=1\n\n\n",
        );
        let cage = a.scene.doc.objects.last().unwrap();
        let (cage_name, cage_id) = (cage.id_string(), cage.id);
        let pts = cvs(&a, &cage_name);
        let corner = (0..8)
            .find(|&k| pts[k][0] > 1.0 && pts[k][1] > 1.0 && pts[k][2] > 1.0)
            .unwrap();
        a.sel_points = vec![(cage_id, corner)];
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n0 = steps(&a);
        a.move_points(&crate::geom::translation([0.0, 0.0, 1.0]))
            .expect("the exact OCCT route");
        assert_eq!(steps(&a), n0 + 1, "one Undo step");
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains("exact OCCT control-point route"), "{said}");
        let dev: f64 = said
            .rsplit("exact deformation ")
            .next()
            .and_then(|t| t.split_whitespace().next())
            .and_then(|t| t.parse().ok())
            .expect("the measured deviation");
        assert!(
            dev > 0.0 && dev < 0.5,
            "a measured, nonzero deviation: {said}"
        );
        let o = a.scene.doc.objects.iter().find(|o| o.id_string() == bx);
        let Some(Geometry::Solid(s @ crate::exact::Source::Master(bytes))) = o.map(|o| &o.geometry)
        else {
            panic!("an exact OCCT master")
        };
        let i = crate::exact::inspect_brep(bytes).unwrap();
        assert_eq!((i.valid, i.airtight, i.face_count), (1, 1, 6), "{i:?}");
        assert_eq!(i.kinds[6], 6, "six smooth B-spline faces: {i:?}");
        // The lifted corner (2,2,2) is a vertex of the box: it moves exactly to z=3.
        let (lo, hi) = crate::exact::tight_bounds(s).unwrap();
        assert!(
            (hi[2] - 3.0).abs() < 1e-6 && lo[2].abs() < 1e-6,
            "{lo:?} {hi:?}"
        );
        // The volume grew (the top bulges up) but less than a uniform lift would.
        assert!(i.volume > 8.0 + 1e-3 && i.volume < 16.0, "{}", i.volume);
        typed(&mut a, "Undo\n");
        let o = a.scene.doc.objects.iter().find(|o| o.id_string() == bx);
        assert!(matches!(
            o.map(|o| &o.geometry),
            Some(Geometry::Solid(crate::exact::Source::Recipe(_)))
        ));
        reset_sticky();
    }

    /// A joined polysurface and a trimmed surface (exact masters without a recipe) are
    /// caged with their masters kept in the binding, and bend by the exact OCCT route:
    /// same faces and edges, valid, the measured deviation reported.
    #[cfg(feature = "exact")]
    #[test]
    fn non_affine_edit_bends_polysurfaces_and_trimmed_surfaces_exactly() {
        reset_sticky();
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n5,10,0\n");
        typed(&mut a, "Plane\n5,0,0\n10,10,0\n");
        typed(&mut a, "SelAll\nJoin\n");
        let poly = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, "SelNone\nPlane\n0,12,0\n10,20,0\n");
        typed(&mut a, "Line\n4,11,0\n4,21,0\n");
        let n = a.scene.doc.objects.len();
        let (srf, cut) = (
            a.scene.doc.objects[n - 2].id_string(),
            a.scene.doc.objects[n - 1].id_string(),
        );
        typed(&mut a, &format!("Trim\n{cut}\n\n8,15,0\n\n"));
        let trimmed = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() != poly && o.id_string() != cut)
            .unwrap()
            .id_string();
        let _ = srf;
        typed(&mut a, &format!("Delete\n{cut}\n\n"));
        let masters = |a: &App, name: &str| {
            let o = a.scene.doc.objects.iter().find(|o| o.id_string() == name);
            match o.map(|o| &o.geometry) {
                Some(Geometry::Solid(crate::exact::Source::Master(b))) => {
                    crate::exact::inspect_brep(b).unwrap()
                }
                g => panic!("{name}: not an exact master: {g:?}"),
            }
        };
        let (p0, t0) = (masters(&a, &poly), masters(&a, &trimmed));
        typed(
            &mut a,
            &format!("CageEdit\n{poly} {trimmed}\n\nBoundingBox\n\n"),
        );
        typed(
            &mut a,
            "UPointCount=3\nVPointCount=3\nUDegree=2\nVDegree=2\n\n\n",
        );
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains("Created Cage"), "{said}");
        let cage = a.scene.doc.objects.last().unwrap();
        let (cage_name, cage_id) = (cage.id_string(), cage.id);
        let pts = cage_points(&a, &cage_name);
        let c = bbox_center(&pts);
        let middle = (0..pts.len())
            .min_by(|&i, &j| dist(pts[i], c).total_cmp(&dist(pts[j], c)))
            .unwrap();
        a.sel_points = vec![(cage_id, middle)];
        a.move_points(&crate::geom::translation([0.0, 0.0, 2.0]))
            .expect("the exact OCCT route");
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains("exact OCCT control-point route"), "{said}");
        for (name, before) in [(&poly, p0), (&trimmed, t0)] {
            let i = masters(&a, name);
            assert_eq!(i.valid, 1, "{name}: {i:?}");
            assert_eq!(
                (i.face_count, i.edge_count, i.airtight),
                (before.face_count, before.edge_count, before.airtight),
                "{name}: topology kept"
            );
            assert_eq!(i.kinds[6], i.face_count, "{name}: smooth NURBS faces");
            let o = a.scene.doc.objects.iter().find(|o| &o.id_string() == name);
            let Some(Geometry::Solid(s)) = o.map(|o| &o.geometry) else {
                unreachable!()
            };
            let (_, hi) = crate::exact::tight_bounds(s).unwrap();
            assert!(hi[2] > 1e-3, "{name} bent upward: {hi:?}");
        }
        reset_sticky();
    }

    /// Accurate with PreserveStructure=No refines the knots EXACTLY until the measured
    /// deviation is within the tolerance; Fast keeps the structure and its larger error.
    #[test]
    fn accurate_refines_to_tolerance_fast_keeps_structure() {
        let cage = Cage::new(
            [0.0; 3],
            [[4.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 1.0]],
            [1, 1, 1],
            [2, 2, 2],
        )
        .unwrap();
        let mut lat = cage.rest_points();
        let i = lat
            .iter()
            .position(|p| dist(*p, [4.0, 0.0, 0.0]) < 1e-9)
            .unwrap();
        lat[i][2] += 2.0;
        let line = Geometry::Curve(crate::document::NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 4.0, 2.0, 1.0, 1.0],
            rational: false,
        });
        let map = |p| cage.deform(&lat, p);
        let fast = deform_by(&map, &line, None).unwrap();
        let acc = deform_by(&map, &line, Some(1e-3)).unwrap();
        assert_eq!(fast.levels, 0);
        assert!(fast.deviation > 0.05, "{}", fast.deviation);
        assert!(acc.levels > 0 && acc.deviation <= 1e-3, "{acc:?}");
        let Geometry::Curve(c) = &acc.geometry else {
            panic!()
        };
        assert_eq!(c.order, 2, "degree kept");
        assert!(c.cvs.len() / 4 > 2, "refined");
        // A surface refines in both directions.
        let srf = Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: crate::document::NurbsSurface {
                    order: [2, 2],
                    count: [2, 2],
                    knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
                    // z = x / 4: the cage's Z weight varies along the surface.
                    cvs: vec![
                        0.0, 0.0, 0.0, 1.0, 0.0, 2.0, 0.0, 1.0, 4.0, 0.0, 1.0, 1.0, 4.0, 2.0, 1.0,
                        1.0,
                    ],
                    rational: false,
                },
                planar: true,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        };
        let f = deform_by(&map, &srf, None).unwrap();
        let s = deform_by(&map, &srf, Some(1e-3)).unwrap();
        assert!(
            s.levels > 0 && s.deviation <= 1e-3 && s.deviation < f.deviation,
            "{s:?}"
        );
    }

    /// MEASURED (reference, Box 0..10 control 4x4x4 degree 3, the x = 10 face raised 3):
    /// Global extrapolates the cage polynomial; Local (falloff 5) scales it by the product
    /// of per-axis smoothsteps of the distance outside the box.
    #[test]
    fn box_cage_global_extrapolates_and_local_falls_off_per_axis() {
        let cage = Cage::new(
            [0.0; 3],
            [[10.0, 0.0, 0.0], [0.0, 10.0, 0.0], [0.0, 0.0, 10.0]],
            [3; 3],
            [4; 3],
        )
        .unwrap();
        let mut lat = cage.rest_points();
        for k in 0..4 {
            for j in 0..4 {
                lat[cage.index(3, j, k)][2] += 3.0;
            }
        }
        let dz = |inf: &Influence, p: P3| point_map(&cage, &lat, inf)(p)[2] - p[2];
        let global = Influence::global();
        assert!((dz(&global, [20.0, 5.0, 5.0]) - 24.0).abs() < 5e-4);
        assert!((dz(&global, [-5.0, 5.0, 5.0]) + 0.375).abs() < 5e-4);
        let local = Influence {
            kind: RegionKind::Local,
            points: Vec::new(),
            radius: 0.0,
            falloff: 5.0,
        };
        for (p, want) in [
            ([11.0, 5.0, 5.0], 3.578),
            ([12.0, 5.0, 5.0], 3.359),
            ([13.0, 5.0, 5.0], 2.320),
            ([14.0, 5.0, 5.0], 0.856),
            ([12.0, 12.0, 5.0], 2.177),
            ([12.0, 12.0, 12.0], 1.411),
            ([15.0, 5.0, 5.0], 0.0),
            ([-5.0, 5.0, 5.0], 0.0),
            ([10.0, 5.0, 5.0], 3.0),
        ] {
            let got = dz(&local, p);
            assert!((got - want).abs() < 5e-4, "{p:?}: {got}");
        }
    }

    /// Region weights: Local is the smoothstep of the distance past `radius` from the
    /// cage; Other/Sphere its square (DERIVED from the reference samples at x = 5).
    #[test]
    fn region_weights_follow_the_falloff_laws() {
        let cage = Cage::from_line([0.0; 3], [10.0, 0.0, 0.0], 1, 2).unwrap();
        let local = Influence {
            kind: RegionKind::Local,
            points: Vec::new(),
            radius: 1.0,
            falloff: 1.0,
        };
        let w = |i: &Influence, p: P3| i.weight(&cage, p);
        assert_eq!(w(&local, [5.0, 1.0, 0.0]), 1.0);
        assert!((w(&local, [5.0, 1.5, 0.0]) - 0.5).abs() < 1e-12);
        assert!((w(&local, [5.0, 1.9, 0.0]) - 0.028).abs() < 1e-9);
        assert_eq!(w(&local, [5.0, 2.0, 0.0]), 0.0);
        assert_eq!(w(&local, [-1.0, 0.0, 0.0]), 1.0, "within radius of the end");
        let sphere = Influence {
            kind: RegionKind::Sphere,
            points: vec![[5.0, 0.0, 0.0]],
            radius: 1.0,
            falloff: 1.0,
        };
        assert!((w(&sphere, [5.0, 1.5, 0.0]) - 0.25).abs() < 1e-12);
        assert_eq!(w(&sphere, [11.0, 0.0, 0.0]), 0.0);
        let cyl = Influence {
            kind: RegionKind::Cylinder,
            points: vec![[5.0, 0.0, -1.0], [5.0, 0.0, 1.0]],
            radius: 1.0,
            falloff: 1.0,
        };
        assert_eq!(w(&cyl, [5.0, 0.5, 0.0]), 1.0);
        assert!((w(&cyl, [5.0, 1.5, 0.0]) - 0.25).abs() < 1e-12);
        assert_eq!(w(&cyl, [5.0, 0.0, 3.0]), 0.0);
        let bx = Influence {
            kind: RegionKind::Box,
            points: vec![[4.0, -1.0, -1.0], [6.0, 1.0, 1.0]],
            radius: 0.0,
            falloff: 1.0,
        };
        assert_eq!(w(&bx, [5.0, 0.0, 0.0]), 1.0);
        assert!((w(&bx, [5.0, 1.5, 0.0]) - 0.25).abs() < 1e-12);
        // The map: half the displacement at w = 0.5.
        let mut lat = cage.rest_points();
        lat[1][1] += 2.0;
        let m = point_map(&cage, &lat, &local);
        let full = cage.deform(&lat, [5.0, 1.5, 0.0]);
        let half = m([5.0, 1.5, 0.0]);
        close(half, [5.0, 1.5 + 0.5 * (full[1] - 1.5), 0.0]);
        close(m([5.0, 2.5, 0.0]), [5.0, 2.5, 0.0]);
    }

    /// Region to edit: Local asks radius and falloff, Other a region type and its picks;
    /// the binding stores them, and a Local edit moves a nearby point partially.
    #[cfg(feature = "exact")]
    #[test]
    fn local_and_other_regions_are_prompted_stored_and_applied() {
        reset_sticky();
        let mut a = app();
        typed(&mut a, "Point\nw5,1.5,0\n");
        let pt = a.scene.doc.objects.last().unwrap().id_string();
        typed(
            &mut a,
            &format!("CageEdit\n{pt}\n\nLine\nw0,0,0\nw10,0,0\n"),
        );
        assert_eq!(last(&a), "Cage parameters ( PointCount=4  Degree=3 ):");
        typed(&mut a, "PointCount=2\nDegree=1\n\n");
        assert_eq!(
            last(&a),
            "Region to edit <Global> ( Global  Local  Other ):"
        );
        typed(&mut a, "Local\n");
        assert_eq!(last(&a), "Radius <1>:");
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Falloff distance <1>:");
        typed(&mut a, "\n");
        let cage = a.scene.doc.objects.last().unwrap();
        let (cage_name, cage_id) = (cage.id_string(), cage.id);
        let s = settings_of(&a, &cage_name);
        assert_eq!(s.influence.kind, RegionKind::Local);
        assert_eq!((s.influence.radius, s.influence.falloff), (1.0, 1.0));
        // Lift the end control point by 2 in Y: the point gets half the displacement.
        a.sel_points = vec![(cage_id, 1)];
        a.move_points(&crate::geom::translation([0.0, 2.0, 0.0]))
            .unwrap();
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == pt)
            .unwrap();
        let Geometry::Point(p) = o.geometry else {
            panic!()
        };
        close(p, [5.0, 2.0, 0.0]);
        // Other -> Sphere with its picks.
        typed(&mut a, "Point\nw5,0,0\n");
        let pt2 = a.scene.doc.objects.last().unwrap().id_string();
        a.scene.selected.clear();
        a.sel_points.clear();
        typed(
            &mut a,
            &format!("CageEdit\n{pt2}\n\nLine\nw0,0,0\nw10,0,0\n\nOther\n"),
        );
        assert_eq!(
            last(&a),
            "Region type <Sphere> ( Sphere  Cylinder  Box ):",
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Center of sphere:");
        assert!(a.cagec_wants_point());
        typed(&mut a, "w5,0,0\n2\n0.5\n");
        let cage2 = a.scene.doc.objects.last().unwrap().id_string();
        let s = settings_of(&a, &cage2);
        assert_eq!(s.influence.kind, RegionKind::Sphere);
        assert_eq!(s.influence.points, vec![[5.0, 0.0, 0.0]]);
        assert_eq!((s.influence.radius, s.influence.falloff), (2.0, 0.5));
        reset_sticky();
    }

    /// 3Point: the BoundingBox cage is built in the picked frame (here rotated 90 degrees
    /// about Z, so its first axis runs along world Y).
    #[cfg(feature = "exact")]
    #[test]
    fn three_point_coordinate_system_frames_the_cage() {
        reset_sticky();
        let mut a = app();
        typed(&mut a, "Line\nw0,0,0\nw1,3,2\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        typed(
            &mut a,
            &format!("CageEdit\n{line}\n\nBoundingBox\n3Point\n"),
        );
        assert_eq!(last(&a), "Origin of coordinate system:");
        assert!(a.cagec_wants_point());
        typed(&mut a, "w0,0,0\nw0,1,0\n");
        assert_eq!(last(&a), "Y axis direction:");
        // Collinear third point: refused, asked again.
        typed(&mut a, "w0,5,0\n");
        assert_eq!(last(&a), "Y axis direction:");
        typed(&mut a, "w-1,0,0\n");
        assert!(
            last(&a).starts_with("Cage parameters ( XPointCount="),
            "{}",
            last(&a)
        );
        typed(&mut a, "\n\n");
        let cage = a.scene.doc.objects.last().unwrap().id_string();
        let b = parse_binding(&cage_text(&a, &cage)).unwrap();
        close(b.cage.axes[0], [0.0, 3.0, 0.0]);
        close(b.cage.axes[1], [-1.0, 0.0, 0.0]);
        close(b.cage.axes[2], [0.0, 0.0, 2.0]);
        reset_sticky();
    }

    /// ObjectPlane is offered only for coplanar captives and frames a 2-D (U/V) cage in
    /// their plane.
    #[cfg(feature = "exact")]
    #[test]
    fn object_plane_for_coplanar_captives() {
        reset_sticky();
        let mut a = app();
        // A tilted triangle polyline in the plane x = z.
        typed(&mut a, "Polyline\nw0,0,0\nw2,0,2\nw0,3,0\n\n");
        let pl = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("CageEdit\n{pl}\n\nBoundingBox\n"));
        assert_eq!(
            last(&a),
            "Coordinate system <World> ( CPlane  World  3Point  ObjectPlane ):"
        );
        typed(&mut a, "ObjectPlane\n");
        assert!(
            last(&a).starts_with("Cage parameters ( UPointCount="),
            "{}",
            last(&a)
        );
        typed(&mut a, "\n\n");
        let cage = a.scene.doc.objects.last().unwrap().id_string();
        let b = parse_binding(&cage_text(&a, &cage)).unwrap();
        assert_eq!(
            b.cage.counts.iter().filter(|c| **c > 1).count(),
            2,
            "a U/V cage"
        );
        let n = [1.0 / 2f64.sqrt(), 0.0, -1.0 / 2f64.sqrt()];
        for ax in b.cage.axes {
            assert!(dot(ax, n).abs() < 1e-9, "{ax:?} lies in the plane");
        }
        reset_sticky();
    }

    /// An existing cage picked as the control object takes the new captive (one Undo
    /// step); a picked line is the Line controller; any other object is refused by name.
    #[cfg(feature = "exact")]
    #[test]
    fn existing_cage_or_line_as_control_object() {
        reset_sticky();
        let mut a = app();
        let (_, cage_name, cage_id) = line_cage(&mut a);
        typed(&mut a, "Line\nw1,1,0.5\nw2,1,0.5\n");
        let l2 = a.scene.doc.objects.last().unwrap().id_string();
        let n = a.scene.doc.objects.len();
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n0 = steps(&a);
        typed(&mut a, &format!("CageEdit\n{l2}\n\n{cage_name}\n"));
        assert!(last(&a).contains("added to the cage"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), n, "no new cage");
        assert_eq!(steps(&a), n0 + 1);
        let b = a.cage_binding_of(cage_id).unwrap();
        assert_eq!(b.captives.len(), 2);
        scale_all_x2(&mut a, cage_id);
        close(cvs(&a, &l2)[1], [4.0, 1.0, 0.5]);
        // A line as the control object.
        typed(&mut a, "Point\nw3,0,0\n");
        let pt = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, "Line\nw0,0,0\nw10,0,0\n");
        let ctl = a.scene.doc.objects.last().unwrap().id_string();
        a.scene.selected.clear();
        a.sel_points.clear();
        typed(&mut a, &format!("CageEdit\n{pt}\n\n{ctl}\n"));
        assert_eq!(
            last(&a),
            "Cage parameters ( PointCount=2  Degree=1 ):",
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\n\n");
        let cage = a.scene.doc.objects.last().unwrap().id_string();
        let b = parse_binding(&cage_text(&a, &cage)).unwrap();
        close(b.cage.axes[0], [10.0, 0.0, 0.0]);
        // A point is no control object.
        a.scene.selected.clear();
        a.sel_points.clear();
        typed(&mut a, &format!("CageEdit\n{l2}\n\n{pt}\n"));
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("cannot be a control object yet")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(last(&a).starts_with("Select control object"));
        typed(&mut a, "\x1b");
        reset_sticky();
    }

    /// A flat (2-D) cage is a real NURBS surface: at rest it IS the cage rectangle, and
    /// after a point edit a flat captive's control points lie on that very surface.
    #[test]
    fn flat_cage_is_a_real_nurbs_surface_its_captives_follow() {
        reset_sticky();
        let mut a = app();
        typed(&mut a, "Polyline\nw1,1,0\nw2,2,0\nw3,1,0\n\n");
        let ln = a.scene.doc.objects.last().unwrap().id_string();
        typed(
            &mut a,
            &format!("CageEdit\n{ln}\n\nRectangle\nw0,0,0\nw4,4,0\n"),
        );
        typed(
            &mut a,
            "UPointCount=3\nVPointCount=3\nUDegree=2\nVDegree=2\n\n\n",
        );
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains("Created Cage"), "{said}");
        let cage = a.scene.doc.objects.last().unwrap();
        let (cage_name, cage_id) = (cage.id_string(), cage.id);
        let Geometry::Brep { faces, edges } = &cage.geometry else {
            panic!("a surface cage: {:?}", cage.geometry)
        };
        assert!(crate::authority::surface_object(faces, edges));
        let s = faces[0].surface.clone();
        assert_eq!((s.order, s.count), ([3, 3], [3, 3]));
        assert_eq!(
            s.knots,
            [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]]
        );
        let eval = |s: &crate::document::NurbsSurface, u: f64, v: f64| {
            surface_point(s, &quads(&s.cvs), u, v)
        };
        // At rest: the flat rectangle, linear in (u, v).
        for (u, v) in [(0.0, 0.0), (0.25, 0.5), (1.0, 0.75)] {
            close(eval(&s, u, v), [4.0 * u, 4.0 * v, 0.0]);
        }
        // Lift the middle control point; the captive follows the edited surface.
        let pts = cage_points(&a, &cage_name);
        let mid = (0..pts.len())
            .find(|&k| (pts[k][0] - 2.0).abs() < 1e-9 && (pts[k][1] - 2.0).abs() < 1e-9)
            .unwrap();
        a.sel_points = vec![(cage_id, mid)];
        a.move_points(&crate::geom::translation([0.0, 0.0, 2.0]))
            .expect("a flat cage edit");
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == cage_name);
        let Some(Geometry::Brep { faces, .. }) = o.map(|o| &o.geometry) else {
            panic!("still a surface cage")
        };
        let s = faces[0].surface.clone();
        // The map keeps x and y here (only z moved), so each CV sits over its own (u, v).
        for p in cvs(&a, &ln) {
            let on = eval(&s, p[0] / 4.0, p[1] / 4.0);
            assert!((0..3).all(|c| (p[c] - on[c]).abs() < 1e-9), "{p:?} {on:?}");
        }
        assert!(cvs(&a, &ln).iter().any(|p| p[2] > 0.3), "the middle rose");
        reset_sticky();
    }

    /// The controller pick steps show the pick crosshair and a live preview of the
    /// cage being picked.
    #[test]
    fn pick_steps_show_crosshair_and_live_preview() {
        reset_sticky();
        let mut a = crate::app::tests::four_views();
        a.scene.active = 0;
        let (x, y) = crate::snap::project(&a.scene.views[0].camera, [0.0; 3]).unwrap();
        typed(&mut a, "Point\nw1,1,0\n");
        let pt = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("CageEdit\n{pt}\n\n"));
        assert!(!a.pick_cursor(x, y), "the control prompt picks objects");
        typed(&mut a, "Rectangle\n");
        assert!(a.pick_cursor(x, y), "first corner: the crosshair");
        assert!(a.cagec_preview([2.0, 3.0, 0.0]).is_none());
        typed(&mut a, "0,0,0\n");
        let w = a.cagec_preview([2.0, 3.0, 0.0]).expect("rectangle preview");
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].len(), 5);
        close(w[0][2], [2.0, 3.0, 0.0]);
        typed(&mut a, "\x1b");
        typed(&mut a, &format!("CageEdit\n{pt}\n\nBox\n0,0,0\n2,2,0\n"));
        assert!(a.pick_cursor(x, y), "the height step");
        let w = a.cagec_preview([0.0, 0.0, 5.0]).expect("box preview");
        assert_eq!(w.len(), 6, "base, top and four uprights");
        close(w[1][0], [0.0, 0.0, 5.0]);
        typed(&mut a, "\x1b");
    }
}
