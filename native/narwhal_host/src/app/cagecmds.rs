// SPDX-License-Identifier: GPL-3.0-or-later
//! CageEdit (#1303): bind captive objects to a control cage and re-deform them when
//! the cage's points are edited.
//!
//! Ported from `narwhal3d/surface_commands.py` (`CageEditCmd`) and `narwhal3d/cage.py`:
//! the same prompts, options, messages and sticky values. Controllers BoundingBox,
//! Line, Rectangle and Box; the cage frame, lattice and affine detection are
//! `pure_core::cage`, and the controller axes are command_core's `cage_session`
//! (`ControllerModeV1`). The cage is a degree-1 polyline whose vertices are the lattice
//! points in serpentine order, carrying its binding as object user text
//! (`Narwhal3D:Cage`), created as ONE Undo step.
//!
//! The binding is stored exactly as today's app stores it: a JSON object (`origin`,
//! `axes`, `degrees`, `counts`, `captives`) as the cage polyline's GEOMETRY user text,
//! each captive `{"id", "rest"}` where `rest` is the standalone object encoding
//! (`version`, `archive3dm`, `opennurbs`, base64 `data` of the object's openNURBS
//! archive) of the captive as it was when caged. Cages therefore round-trip both ways.
//!
//! Editing cage points (`move_points`) rebuilds every captive from its REST copy in the
//! SAME Undo step, as `cage.refresh` does. Only EXACT edits are done: when the new
//! lattice is an affine image of the rest lattice and every point of the rest captive is
//! inside the cage, the captive becomes its rest copy under that affine map (a solid
//! replayed from its recipe; anything else through openNURBS's exact transform of the
//! archive). Any other cage edit takes the APPROX control-point route for points,
//! meshes, curves and untrimmed surfaces (NURBS degree, knots and weights kept), named
//! in the history with the measured maximum deviation from the exact deformation;
//! trimmed surfaces, polysurfaces and solids are refused by name and nothing moves.
//! Nothing is ever faceted. A cage moved as a whole object leaves its captives where they are
//! (today's app refreshes only on cage POINT edits); the next point edit then rebuilds
//! them from the rest copies against the moved cage, as today.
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
const LIMITATION: &str = "Limited mode: structure-preserving only; \
                          Global/Local influence and refitting are not implemented yet.";
const NON_AFFINE: &str = "CageEdit: this cage edit is not an affine map of the cage, so \
                          deforming its captives would need an approximation \
                          (not implemented yet); nothing was moved";
const CONTROLLERS: [Ctl; 4] = [Ctl::BoundingBox, Ctl::Line, Ctl::Rectangle, Ctl::Box];
const PARAMS: [&str; 6] = [
    "XPointCount",
    "YPointCount",
    "ZPointCount",
    "XDegree",
    "YDegree",
    "ZDegree",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Captives,
    Control,
    Pick(usize),
    Coords,
    Params,
    Region,
}

#[derive(Clone, Copy)]
struct Sticky {
    cplane: bool,
    values: [f64; 6],
}

thread_local! {
    /// OURS (as today): coordinate system, point counts and degrees persist across runs.
    static STICKY: RefCell<Sticky> = const {
        RefCell::new(Sticky { cplane: false, values: [4.0, 4.0, 4.0, 3.0, 3.0, 3.0] })
    };
}

pub(super) struct Running {
    stage: Stage,
    controller: Ctl,
    /// The "Select control object" prompt is skipped when a controller was typed at the
    /// captive prompt.
    control_step: bool,
    captives: Vec<String>,
    cplane: bool,
    values: [f64; 6],
    points: Vec<P3>,
    height: Option<f64>,
    pending: Option<usize>,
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

/// Indices into [`PARAMS`] of the controller's active axes, in option order.
fn param_indices(c: Ctl) -> Vec<usize> {
    let n = c.active_axes().len();
    (0..n).chain(3..3 + n).collect()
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
        Geometry::Annotation { .. } => Err("an annotation cannot be a cage captive yet".into()),
    }
}

/// The cage binding as stored on the cage polyline (`cage._build_cage_from_frame`).
#[derive(Clone, Debug)]
pub(crate) struct Binding {
    pub cage: Cage,
    /// (captive id, its rest archive when the binding carries one).
    pub captives: Vec<(String, Option<Vec<u8>>)>,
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

/// The binding text, keys in today's order and `json.dumps` separators.
pub(crate) fn binding_json(cage: &Cage, captives: &[(String, serde_json::Value)]) -> String {
    let j = |v: serde_json::Value| v.to_string();
    let rest = |v: &serde_json::Value| {
        format!(
            "{{\"version\": {}, \"archive3dm\": {}, \"opennurbs\": {}, \"data\": {}}}",
            v["version"], v["archive3dm"], v["opennurbs"], v["data"]
        )
    };
    let list = |v: serde_json::Value| j(v).replace(',', ", ");
    format!(
        "{{\"origin\": {}, \"axes\": {}, \"degrees\": {}, \"counts\": {}, \"captives\": [{}]}}",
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
            Some((id, c.get("rest").and_then(decode_rest)))
        })
        .collect();
    Some(Binding {
        cage,
        captives,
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

/// The control-point route (APPROX): every Euclidean control point through the cage,
/// its weight kept.
fn deform_cvs(cage: &Cage, lat: &[P3], cvs: &mut [f64]) {
    for h in cvs.chunks_exact_mut(4) {
        let w = h[3];
        let q = cage.deform(lat, [h[0] / w, h[1] / w, h[2] / w]);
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

/// The non-affine cage edit of a rest captive by the control-point route. Points and
/// mesh vertices map exactly; a curve or an untrimmed surface keeps its NURBS structure
/// (degree, knots, weights) and only APPROXIMATES the exact deformation, so the
/// returned deviation is the measured maximum distance between the result and the
/// exactly deformed rest points at sampled parameters.
pub(crate) fn approx_deform(
    cage: &Cage,
    lat: &[P3],
    rest: &Geometry,
) -> Result<(Geometry, f64), String> {
    let mut g = rest.clone();
    let dev = match &mut g {
        Geometry::Point(p) => {
            *p = cage.deform(lat, *p);
            0.0
        }
        Geometry::Mesh { vertices, .. } => {
            for v in vertices.iter_mut() {
                *v = cage.deform(lat, *v);
            }
            0.0
        }
        Geometry::Curve(c) => {
            let before = quads(&c.cvs);
            deform_cvs(cage, lat, &mut c.cvs);
            let after = quads(&c.cvs);
            samples(c.order, &c.knots, 64)
                .into_iter()
                .map(|t| {
                    let exact = cage.deform(lat, nurbs_point(c.order, &c.knots, &before, t));
                    dist(exact, nurbs_point(c.order, &c.knots, &after, t))
                })
                .fold(0.0, f64::max)
        }
        Geometry::Brep { faces, edges } if crate::authority::surface_object(faces, edges) => {
            let s = &mut faces[0].surface;
            let before = quads(&s.cvs);
            deform_cvs(cage, lat, &mut s.cvs);
            let after = quads(&s.cvs);
            let [nu, nv] = s.count;
            let row =
                |cv: &[[f64; 4]], i: usize| -> Vec<[f64; 4]> { cv[i * nv..(i + 1) * nv].to_vec() };
            let point = |cv: &[[f64; 4]], u: f64, v: f64| -> P3 {
                // v first within each u row, then u across the rows (homogeneous).
                let col: Vec<[f64; 4]> = (0..nu)
                    .map(|i| {
                        let q = nurbs_point(s.order[1], &s.knots[1], &row(cv, i), v);
                        let w = homog_w(s.order[1], &s.knots[1], &row(cv, i), v);
                        [q[0] * w, q[1] * w, q[2] * w, w]
                    })
                    .collect();
                nurbs_point(s.order[0], &s.knots[0], &col, u)
            };
            let mut dev: f64 = 0.0;
            for u in samples(s.order[0], &s.knots[0], 16) {
                for v in samples(s.order[1], &s.knots[1], 16) {
                    let exact = cage.deform(lat, point(&before, u, v));
                    dev = dev.max(dist(exact, point(&after, u, v)));
                }
            }
            dev
        }
        _ => {
            return Err(
                "deforming this captive by a non-affine cage edit is not implemented yet \
                 (trimmed surfaces, polysurfaces and solids move only under an affine cage \
                 edit); nothing was moved"
                    .into(),
            )
        }
    };
    Ok((g, dev))
}

/// The homogeneous weight of the NURBS point (the weights' own B-spline).
fn homog_w(order: usize, knots: &[f64], cvs: &[[f64; 4]], t: f64) -> f64 {
    let w: Vec<[f64; 4]> = cvs.iter().map(|h| [h[3], 0.0, 0.0, 1.0]).collect();
    nurbs_point(order, knots, &w, t)[0]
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
            cplane: s.cplane,
            values: s.values,
            points: Vec::new(),
            height: None,
            pending: None,
        });
        self.cagec_ask();
        Some(quiet())
    }

    fn cagec_visible(r: &Running) -> Vec<String> {
        let params = || {
            param_indices(r.controller)
                .into_iter()
                .map(|i| format!("{}={}", PARAMS[i], format_num(r.values[i])))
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
            Stage::Control => ctls(),
            Stage::Pick(_) => Vec::new(),
            Stage::Coords => vec!["CPlane".into(), "World".into()],
            Stage::Params => params(),
            Stage::Region => vec!["Global".into()],
        }
    }

    fn cagec_prompt(r: &Running) -> String {
        if let Some(i) = r.pending {
            return format!("{}:", PARAMS[i]);
        }
        let coords = format!(
            "Coordinate system <{}>:",
            if r.cplane { "CPlane" } else { "World" }
        );
        let base = match r.stage {
            Stage::Captives => "Select captive objects:",
            Stage::Control => "Select control object:",
            Stage::Pick(k) => pick_prompts(r.controller)[k],
            Stage::Coords => coords.as_str(),
            Stage::Params => "Cage parameters:",
            Stage::Region => "Region to edit <Global>:",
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

    pub(super) fn cagec_step_kind(&self) -> Option<narwhal_command_core::protocol::StepKind> {
        (self.cagec.as_ref()?.stage == Stage::Captives)
            .then_some(narwhal_command_core::protocol::StepKind::ObjectsMulti)
    }

    /// The stage after the one just answered.
    fn cagec_next(&mut self) -> Changed {
        let Some(r) = self.cagec.as_mut() else {
            return quiet();
        };
        let picks = pick_prompts(r.controller).len();
        r.stage = match r.stage {
            Stage::Captives if r.control_step => Stage::Control,
            Stage::Captives | Stage::Control if picks > 0 => Stage::Pick(0),
            Stage::Captives | Stage::Control => Stage::Coords,
            Stage::Pick(k) if k + 1 < picks => Stage::Pick(k + 1),
            Stage::Pick(_) if r.controller == Ctl::BoundingBox => Stage::Coords,
            Stage::Pick(_) | Stage::Coords => Stage::Params,
            Stage::Params if r.controller == Ctl::BoundingBox => Stage::Region,
            Stage::Params | Stage::Region => return self.cagec_execute(),
        };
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
        // NAME=value for a parameter option.
        if let Some((name, value)) = text.split_once('=') {
            if let Some(opt) = Self::cagec_option(r, name.trim()) {
                if let Some(i) = PARAMS.iter().position(|p| *p == opt) {
                    match narwhal_command_core::text::parse_number(value.trim(), "") {
                        Ok(v) => r.values[i] = v,
                        Err(e) => self.hud.cmd.message(format!("CageEdit: {e}")),
                    }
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
                self.cagec_ask();
                quiet()
            }
            Stage::Pick(k) => {
                let height_step = r.controller == Ctl::Box && k == 2;
                if height_step {
                    if let Ok(h) = narwhal_command_core::text::parse_number(text, "mm") {
                        r.height = Some(h);
                        return self.cagec_next();
                    }
                }
                let [origin, x, y, z] = self.scene.camera().cplane;
                let plane = narwhal_command_core::protocol::CPlane { origin, x, y, z };
                let last = r.points.last().copied();
                match narwhal_command_core::text::parse_point(text, &plane, last, "mm") {
                    Ok(q) => self.cagec_point(q),
                    Err(e) => {
                        self.hud.cmd.message(format!("CageEdit: {e}"));
                        self.cagec_ask();
                        quiet()
                    }
                }
            }
            _ if text.is_empty() => {
                if r.stage == Stage::Control {
                    return self.cagec_choose("BoundingBox");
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

    /// A picked point at a controller pick step (the Box height from a point is its
    /// signed distance along the CPlane normal from the first base corner).
    fn cagec_point(&mut self, q: P3) -> Changed {
        let z = self.scene.camera().cplane[3];
        let Some(r) = self.cagec.as_mut() else {
            return quiet();
        };
        let Stage::Pick(k) = r.stage else {
            return quiet();
        };
        if r.controller == Ctl::Box && k == 2 {
            let b = r.points[0];
            r.height = Some((0..3).map(|i| (q[i] - b[i]) * z[i]).sum());
        } else {
            r.points.push(q);
        }
        self.cagec_next()
    }

    fn cagec_choose(&mut self, opt: &str) -> Changed {
        let r = self.cagec.as_mut().expect("running");
        if let Some(i) = PARAMS.iter().position(|p| *p == opt) {
            r.pending = Some(i);
            self.cagec_ask();
            return quiet();
        }
        if let Some(c) = CONTROLLERS.iter().find(|c| c.label() == opt) {
            r.controller = *c;
            r.points.clear();
            r.height = None;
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
            "CPlane" | "World" => {
                r.cplane = opt == "CPlane";
                self.cagec_next()
            }
            _ => self.cagec_next(), // Global
        }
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
            Stage::Pick(_) => match self.snapped(x, y).map(|s| s.point) {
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
        match self.cage_create(&r) {
            Ok(msg) => {
                {
                    STICKY.with(|s| {
                        let mut s = s.borrow_mut();
                        if r.controller == Ctl::BoundingBox {
                            s.cplane = r.cplane;
                        }
                        for i in param_indices(r.controller) {
                            s.values[i] = r.values[i];
                        }
                    });
                }
                self.cagec_end(msg)
            }
            Err(e) => self.cagec_end(format!("CageEdit: {e}")),
        }
    }

    /// `CageEditCmd.execute`: validates, builds the cage and adds it with its binding as
    /// ONE Undo step. Err is the reason (shown after "CageEdit: ").
    fn cage_create(&mut self, r: &Running) -> Result<String, String> {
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
            if ho.master.is_some() && ho.geometry.recipe().is_none() {
                return Err(format!(
                    "{name:?} is an exact solid without a recipe, so a cage could not \
                     rebuild it exactly from its rest copy (not implemented yet). \
                     Nothing was created."
                ));
            }
            let rest = doc
                .geometry_archive(narwhal_host_document::Id(o.id))
                .map_err(|e| e.to_string())?;
            captives.push((name.clone(), encode_rest(&rest)?));
        }
        if captives.is_empty() {
            return Err("select the objects to edit".into());
        }
        let n = r.controller.active_axes().len();
        let idx = param_indices(r.controller);
        let vals: Vec<f64> = idx.iter().map(|&i| r.values[i]).collect();
        if vals.iter().any(|v| !v.is_finite() || v.fract() != 0.0) {
            return Err("PointCount and Degree must be finite whole numbers".into());
        }
        let (counts, degrees) = vals.split_at(n);
        if counts
            .iter()
            .any(|&c| c < 2.0 || c > MAX_CAGE_POINT_COUNT as f64)
        {
            return Err(
                "PointCount must be at least 2 and at most 64 (implementation limit)".into(),
            );
        }
        if degrees.iter().any(|&d| !(1.0..=63.0).contains(&d)) {
            return Err("Degree must be from 1 to 63 (implementation limit)".into());
        }
        let cu = |k: usize| counts[k] as usize;
        let du = |k: usize| degrees[k] as usize;
        let [_, x, y, z] = self.scene.camera().cplane;
        let plane = [x, y, z];
        let p = &r.points;
        let cage = match r.controller {
            Ctl::BoundingBox => {
                let axes = if r.cplane {
                    plane
                } else {
                    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
                };
                Cage::bounding(&points, axes, [du(0), du(1), du(2)], [cu(0), cu(1), cu(2)])
                    .map_err(|code| {
                        format!(
                            "{}. Nothing was created.",
                            match code {
                                -4 => "the captives have no extent to cage",
                                -5 => "PointCount must be at least 2 in every direction",
                                _ => "the cage frame is not valid",
                            }
                        )
                    })?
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
        let poly = Geometry::Curve(crate::geom::polyline(&verts));
        let json = binding_json(&cage, &captives);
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

    /// What editing the picked cage points `picked` by `m` does to the captives
    /// (`ui._refresh_cage_captives` -> `cage.refresh`): each captive is rebuilt from its
    /// rest copy under the cage's exact affine map. Err refuses the whole edit by name
    /// (nothing moves).
    pub(super) fn cage_follow(
        &self,
        picked: &[([u8; 16], usize)],
        m: &[f64; 16],
    ) -> Result<Follow, String> {
        use narwhal_host_document as hd;
        let mut out = Follow::default();
        let mut cages: Vec<[u8; 16]> = picked.iter().map(|(id, _)| *id).collect();
        cages.sort_unstable();
        cages.dedup();
        for id in cages {
            let Some(b) = self.cage_binding_of(id) else {
                continue;
            };
            let Some(o) = self.scene.doc.objects.iter().find(|o| o.id == id) else {
                continue;
            };
            let Geometry::Curve(c) = &o.geometry else {
                return Err("CageEdit: the cage is no longer a polyline".into());
            };
            let mut nc = c.clone();
            for (pid, k) in picked {
                if *pid == id {
                    if let Some(h) = nc.cvs.get_mut(4 * k..4 * k + 4) {
                        let w = h[3];
                        let p = crate::geom::apply(m, [h[0] / w, h[1] / w, h[2] / w]);
                        h[0] = p[0] * w;
                        h[1] = p[1] * w;
                        h[2] = p[2] * w;
                    }
                }
            }
            let new: Vec<P3> = nc
                .cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect();
            let cage = &b.cage;
            let lat = lattice(cage, &new)?;
            let affine = cage.affine_map(&lat).map(|a| m16(&a));
            // The edited cage keeps its binding text byte for byte.
            let cage_bytes = hd::build::with_user_string(
                &crate::authority::encode(&Geometry::Curve(nc))?,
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
            for (cid, rest) in &b.captives {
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
                        return Err(format!(
                            "CageEdit: the rest copy of {cid} is an exact solid without a \
                             recipe, so it cannot be rebuilt exactly (not implemented yet); \
                             nothing was moved"
                        ));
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
                // Every point of the rest captive must be inside the rest cage.
                let pts = captive_points(&rest_geom).map_err(|e| format!("CageEdit: {e}"))?;
                if pts.iter().any(|p| cage.local(*p).is_none()) {
                    return Err(format!(
                        "CageEdit: {cid} is not entirely inside its cage, so deforming it \
                         would need an approximation (not implemented yet); nothing was moved"
                    ));
                }
                if out.geoms.iter().any(|(k, _)| *k == co.id) {
                    return Err(format!("CageEdit: {cid} is held by two edited cages"));
                }
                let Some(a) = affine else {
                    if solid {
                        return Err(NON_AFFINE.into());
                    }
                    let (g, dev) = approx_deform(cage, &lat, &rest_geom)
                        .map_err(|e| format!("CageEdit: {cid}: {e}"))?;
                    if dev > 0.0 {
                        let worst = out.deviation.max(dev);
                        out.deviation = worst;
                        out.note = Some(format!(
                            "CageEdit: approx (control-point route): the captives keep \
                             their NURBS structure; max deviation from the exact \
                             deformation {}",
                            format_num(worst)
                        ));
                    }
                    out.geoms.push((co.id, g));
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
        let Geometry::Curve(c) = &o.geometry else {
            panic!("not a curve")
        };
        c.cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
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
            "Select captive objects ( BoundingBox  Line  Rectangle  Box  XPointCount=4  \
             XDegree=3 ):"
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
            "Select control object ( BoundingBox  Line  Rectangle  Box ):"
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
            "CageEdit: choose one of: BoundingBox Line Rectangle Box, or press Enter"
        );
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Coordinate system <World> ( CPlane  World ):");
        typed(&mut a, "\nXPointCount=1\n\n\n");
        assert_eq!(
            last(&a),
            "CageEdit: PointCount must be at least 2 and at most 64 (implementation limit)"
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "nothing was created");
    }

    /// BoundingBox cage around a curve and a box solid: one Undo step; moving ALL cage
    /// points (affine) moves both captives exactly in the same step; moving one point
    /// (not affine) is refused by name and nothing moves.
    #[cfg(feature = "exact")]
    #[test]
    fn cage_moves_captives_exactly_in_one_undo_step_and_refuses_non_affine() {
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
        // One cage point alone: not affine -> refused, nothing moves.
        a.sel_points = vec![(cage_id, 0)];
        let before = cvs(&a, &cage_name);
        let e = a
            .move_points(&crate::geom::translation([0.0, 0.0, 3.0]))
            .unwrap_err();
        assert!(e.contains("not an affine map"), "{e}");
        assert_eq!(cvs(&a, &cage_name), before);
        close(cvs(&a, &line)[1], [8.0, 2.0, 1.0]);
        // Undo restores cage and captives together.
        typed(&mut a, "Undo\n");
        close(cvs(&a, &line)[1], [4.0, 2.0, 1.0]);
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
        close(after[1], [4.0, 2.0, 4.0]);
        let msg = a.hud.cmd.transcript().join("\n");
        assert!(msg.contains("approx (control-point route)"), "{msg}");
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
        typed(&mut a, "SelControls\n");
        assert_eq!(a.scene.selected, vec![index(&a, cage1)]);
    }
}
