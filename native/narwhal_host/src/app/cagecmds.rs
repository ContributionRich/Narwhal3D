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
//! Editing cage points (`move_points`) re-deforms every captive in the SAME Undo step.
//! Only EXACT edits are done: when the new lattice is an affine image of the rest
//! lattice and every captive lies inside the cage, each captive gets that affine map
//! (a solid through host_document's exact transform, keeping its recipe; curves and
//! surfaces through their control points, which is exact under an affine map). Any
//! other cage edit would need an approximation (today's control-point route is labelled
//! approx), so it is refused by name and nothing moves; nothing is ever faceted.
//!
//! OURS: a captive follows the change between the old and the new affine cage map (no
//! rest copy is stored), so a cage moved as a whole object keeps its captives where they
//! are; a solid's inside test uses its exact tight bounding box corners.
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_command_core::other_commands::cage_session::v1::{
    ControllerModeV1 as Ctl, MAX_CAGE_POINT_COUNT,
};
use narwhal_pure_core::cage::Cage;
use std::cell::RefCell;

pub(crate) const CAGE_KEY: &str = "Narwhal3D:Cage";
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
    pub captives: Vec<String>,
}

pub(crate) fn binding_json(cage: &Cage, captives: &[String]) -> String {
    serde_json::json!({
        "origin": cage.origin,
        "axes": cage.axes,
        "degrees": cage.degrees,
        "counts": cage.counts,
        "captives": captives.iter().map(|id| serde_json::json!({"id": id})).collect::<Vec<_>>(),
    })
    .to_string()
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
        .filter_map(|c| c.get("id")?.as_str().map(str::to_string))
        .collect();
    Some(Binding { cage, captives })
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

/// Inverse of a row-major affine (None when singular).
fn inverse(m: &[f64; 16]) -> Option<[f64; 16]> {
    let a = |r: usize, c: usize| m[4 * r + c];
    let det = a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1))
        - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
        + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
    if !det.is_finite() || det.abs() < 1e-300 {
        return None;
    }
    let mut inv = [0.0; 16];
    for r in 0..3 {
        for c in 0..3 {
            let (r1, r2) = ((c + 1) % 3, (c + 2) % 3);
            let (c1, c2) = ((r + 1) % 3, (r + 2) % 3);
            inv[4 * r + c] = (a(r1, c1) * a(r2, c2) - a(r1, c2) * a(r2, c1)) / det;
        }
    }
    for r in 0..3 {
        inv[4 * r + 3] = -(0..3).map(|c| inv[4 * r + c] * m[4 * c + 3]).sum::<f64>();
    }
    inv[15] = 1.0;
    Some(inv)
}

fn mul(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..4 {
        for c in 0..4 {
            m[4 * r + c] = (0..4).map(|k| a[4 * r + k] * b[4 * k + c]).sum();
        }
    }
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
        self.sync();
        self.hud.cmd.message(text);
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

    fn cage_binding_of(&self, id: [u8; 16]) -> Option<Binding> {
        let doc = &self.history.authority.as_ref()?.doc;
        let o = doc.object(narwhal_host_document::Id(id))?;
        let text = o
            .attributes
            .user_strings
            .iter()
            .find(|(k, _)| k == CAGE_KEY)?;
        parse_binding(&text.1)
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
            captives.push(name.clone());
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
        let bytes = crate::authority::encode(&poly)?;
        let name = self.history.next_name("Cage");
        let json = binding_json(&cage, &captives);
        let auth = self.history.authority.as_mut().ok_or("no document")?;
        let layer = auth.layer()?;
        let id = auth.step("CageEdit", |t| {
            let mut o = t.document().new_object(bytes, layer)?;
            o.attributes.name = name.clone();
            o.attributes.user_strings.push((CAGE_KEY.into(), json));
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

    /// The exact affine map each captive receives when the picked points `picked` move
    /// by `m` (`ui._refresh_cage_captives` -> `cage.refresh`), keyed by captive id.
    /// Err refuses the whole edit by name (nothing moves).
    pub(super) fn cage_follow(
        &self,
        picked: &[([u8; 16], usize)],
        m: &[f64; 16],
    ) -> Result<Vec<([u8; 16], [f64; 16])>, String> {
        let mut out: Vec<([u8; 16], [f64; 16])> = Vec::new();
        let mut cages: Vec<[u8; 16]> = picked.iter().map(|(id, _)| *id).collect();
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
            let old: Vec<P3> = c
                .cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect();
            let mut new = old.clone();
            for (pid, k) in picked {
                if *pid == id {
                    if let Some(p) = new.get_mut(*k) {
                        *p = crate::geom::apply(m, *p);
                    }
                }
            }
            let cage = &b.cage;
            let a_old = cage
                .affine_map(&lattice(cage, &old)?)
                .map(|a| m16(&a))
                .ok_or(NON_AFFINE)?;
            let a_new = cage
                .affine_map(&lattice(cage, &new)?)
                .map(|a| m16(&a))
                .ok_or(NON_AFFINE)?;
            let back = inverse(&a_old).ok_or(NON_AFFINE)?;
            let delta = mul(&a_new, &back);
            for cid in &b.captives {
                let Some(co) = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .find(|o| &o.id_string() == cid)
                else {
                    continue; // a deleted captive no longer follows
                };
                // Every point of the captive, taken back to the rest cage, must be inside.
                let pts = captive_points(&co.geometry).map_err(|e| format!("CageEdit: {e}"))?;
                if pts
                    .iter()
                    .any(|p| cage.local(crate::geom::apply(&back, *p)).is_none())
                {
                    return Err(format!(
                        "CageEdit: {cid} is not entirely inside its cage, so deforming it \
                         would need an approximation (not implemented yet); nothing was moved"
                    ));
                }
                if out.iter().any(|(k, _)| *k == co.id) {
                    return Err(format!("CageEdit: {cid} is held by two edited cages"));
                }
                out.push((co.id, delta));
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
        let pts = captive_points(&o.geometry).unwrap();
        let lo = (0..3).map(|i| pts.iter().map(|p| p[i]).fold(f64::INFINITY, f64::min));
        let hi = (0..3).map(|i| pts.iter().map(|p| p[i]).fold(f64::NEG_INFINITY, f64::max));
        let (lo, hi): (Vec<f64>, Vec<f64>) = (lo.collect(), hi.collect());
        let (lo, hi) = ([lo[0], lo[1], lo[2]], [hi[0], hi[1], hi[2]]);
        close(lo, [2.0, 0.0, 0.0]);
        close(hi, [6.0, 1.0, 1.0]);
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
}
