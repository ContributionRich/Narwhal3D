//! `Dir`: show the direction of curves / the normal of surfaces, click an object to flip
//! it, Enter ends. Ported from `narwhal3d/commands.py` DirCmd.
//!
//! Every decision and message is command_core's `dir_plan` (as Python's `_plan`); arrow
//! glyphs, their placement fractions and the hover sample are pure_core
//! `direction_arrows` (as Python's `native_curve_direction`). Directions are evaluated on
//! the EXACT document geometry: curve tangents of the NURBS, surface normals of the NURBS
//! (`du x dv`), and for solids the exact OCCT outward face normals (trims honoured,
//! geometry_core `face_normal_samples_v1`). Arrows are display wires only.
//!
//! Undo: the whole Dir session is ONE record (Python opens it at the first flip and
//! closes it when the command ends). The host keeps one record by undoing the session's
//! record and recommitting every object flipped an odd number of times from its original.
//!
//! OURS (intended differences, reported):
//! - A surface's normal flips by reversing its U parameter (exact; the host's document has
//!   no face-orientation flag). Python toggles the face orientation.
//! - An object flipped an even number of times leaves no Undo record (it is unchanged).
//! - Flipping an imported OCCT master (no recipe) is refused by name; a recipe solid is
//!   wrapped in geometry_core's exact `reverse` node, which refuses closed solids.
//! - A trimmed (multi-face) document brep is refused by name: the native document cannot
//!   store it yet.
use super::curves1::Running;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve, NurbsSurface};
use crate::tess::P3;
use narwhal_command_core::other_commands::dir_plan::{
    decide, DirAction, DIR_CURVE, DIR_INPUT, DIR_OPTION, DIR_OPTIONS, DIR_SHOWN, DIR_SURFACE,
};
use narwhal_host_document as hd;
use narwhal_pure_core::direction_arrows as da;
use narwhal_pure_core::nearest::Nurbs;

/// OURS (display sizing, Python DirCmd): arrows per curve, a face's sample grid, the dense
/// hover sampling, arrow length as a fraction of the object's extent, hover reach.
pub(super) const CURVE_ARROWS: usize = 8;
pub(super) const FACE_GRID: usize = 3;
pub(super) const CURVE_DENSE: usize = 128;
pub(super) const FACE_DENSE: usize = 12;
pub(super) const ARROW_FRACTION: f64 = 0.08;
pub(super) const HOVER_FRACTION: f64 = 0.15;
pub(super) const HOVER_REACH: f64 = 0.05;

pub(super) const SHOW_PROMPT: &str = "Select objects for direction display:";
pub(super) const PICK_PROMPT: &str = "Select object to flip direction. Press Enter when done:";

/// One object showing its direction.
#[derive(Clone, Debug)]
pub(super) struct Row {
    pub id: hd::Id,
    pub name: String,
    pub kind: u8,
    pub arrows: Vec<Vec<P3>>,
    pub dense: Vec<P3>,
    pub dirs: Vec<P3>,
}

/// A running Dir session.
#[derive(Clone, Debug, Default)]
pub(super) struct Session {
    /// The direction step (step 1) is showing.
    pub shown: bool,
    pub rows: Vec<Row>,
    pub flipped: usize,
    /// Objects flipped an odd number of times (relative to the session's start).
    pub odd: Vec<hd::Id>,
    /// The session's ONE Undo record exists.
    pub committed: bool,
}

impl Session {
    fn plan(&self, phase: u32, text: &str) -> (DirAction, Vec<usize>, String) {
        let kinds: Vec<u8> = self.rows.iter().map(|r| r.kind).collect();
        let names: Vec<&str> = self.rows.iter().map(|r| r.name.as_str()).collect();
        decide(phase, self.flipped, &kinds, &names, text).unwrap_or((
            DirAction::Stay,
            Vec::new(),
            String::new(),
        ))
    }

    /// The options offered now (Python `_visible_options`).
    pub(super) fn options(&self) -> Vec<String> {
        if !self.shown {
            return Vec::new();
        }
        let m = self.plan(DIR_OPTIONS, "").2;
        m.split('\n')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    }

    pub(super) fn prompt(&self) -> &'static str {
        if self.shown {
            PICK_PROMPT
        } else {
            SHOW_PROMPT
        }
    }
}

fn nurbs(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The surface curve through `(u, v)` along direction `dir` (0 = u): the exact rational
/// curve of homogeneous CVs evaluated across the other direction.
fn iso(s: &NurbsSurface, dir: usize, at: f64) -> Option<Vec<f64>> {
    let [nu, nv] = s.count;
    let (n_along, n_across) = if dir == 0 { (nu, nv) } else { (nv, nu) };
    let other = 1 - dir;
    let mut cvs = Vec::with_capacity(n_along * 4);
    for i in 0..n_along {
        let mut row = Vec::with_capacity(n_across * 4);
        for j in 0..n_across {
            let k = if dir == 0 { i * nv + j } else { j * nv + i };
            row.extend_from_slice(&s.cvs[k * 4..k * 4 + 4]);
        }
        // Each homogeneous channel evaluated as a non-rational curve.
        let mut h = [0.0; 4];
        for (c, slot) in h.iter_mut().enumerate() {
            let ch: Vec<f64> = row
                .chunks_exact(4)
                .flat_map(|p| [p[c], 0.0, 0.0, 1.0])
                .collect();
            *slot = Nurbs::new(s.order[other], &s.knots[other], &ch, false)?.point(at)[0];
        }
        if !s.rational {
            h[3] = 1.0;
        }
        cvs.extend_from_slice(&h);
    }
    Some(cvs)
}

/// Exact point and first partial derivatives `(S, Su, Sv)` of a NURBS surface at `(u, v)`.
pub(super) fn surface_derivs(s: &NurbsSurface, u: f64, v: f64) -> Option<(P3, P3, P3)> {
    let ucv = iso(s, 0, v)?;
    let [p, du] = Nurbs::new(s.order[0], &s.knots[0], &ucv, s.rational)?.point_and_tangent(u);
    let vcv = iso(s, 1, u)?;
    let [_, dv] = Nurbs::new(s.order[1], &s.knots[1], &vcv, s.rational)?.point_and_tangent(v);
    Some((p, du, dv))
}

/// Exact point and unnormalised normal `du x dv` of a NURBS surface at `(u, v)`.
pub(super) fn surface_frame(s: &NurbsSurface, u: f64, v: f64) -> Option<(P3, P3)> {
    let ucv = iso(s, 0, v)?;
    let [p, du] = Nurbs::new(s.order[0], &s.knots[0], &ucv, s.rational)?.point_and_tangent(u);
    let vcv = iso(s, 1, u)?;
    let [_, dv] = Nurbs::new(s.order[1], &s.knots[1], &vcv, s.rational)?.point_and_tangent(v);
    Some((p, cross(du, dv)))
}

fn domain(s: &NurbsSurface, dir: usize) -> (f64, f64) {
    let k = &s.knots[dir];
    (k[s.order[dir] - 2], k[s.count[dir] - 1])
}

/// The same surface with its U parameter reversed: the normal flips, the shape is exact.
pub(super) fn u_reversed(s: &NurbsSurface) -> NurbsSurface {
    let [nu, nv] = s.count;
    let mut cvs = Vec::with_capacity(s.cvs.len());
    for i in (0..nu).rev() {
        cvs.extend_from_slice(&s.cvs[i * nv * 4..(i + 1) * nv * 4]);
    }
    let (a, b) = (s.knots[0][0], s.knots[0][s.knots[0].len() - 1]);
    NurbsSurface {
        order: s.order,
        count: s.count,
        knots: [
            s.knots[0].iter().rev().map(|k| a + b - k).collect(),
            s.knots[1].clone(),
        ],
        cvs,
        rational: s.rational,
    }
}

/// Points and directions at `fractions` (curves) or the `fractions` grid (faces).
fn samples(
    g: &Geometry,
    reversed: &[bool],
    fractions: &[f64],
) -> Result<(u8, Vec<P3>, Vec<P3>), String> {
    match g {
        Geometry::Curve(c) => {
            let n = nurbs(c).ok_or("has no point to show a direction at")?;
            let (t0, t1) = n.domain();
            let (mut pts, mut dirs) = (Vec::new(), Vec::new());
            for f in fractions {
                let [p, d] = n.point_and_tangent(t0 + (t1 - t0) * f);
                pts.push(p);
                dirs.push(d);
            }
            Ok((DIR_CURVE, pts, dirs))
        }
        Geometry::Brep { faces, .. } => {
            let (mut pts, mut dirs) = (Vec::new(), Vec::new());
            for (k, face) in faces.iter().enumerate() {
                let sign = if reversed.get(k).copied().unwrap_or(false) {
                    -1.0
                } else {
                    1.0
                };
                let s = &face.surface;
                let ((u0, u1), (v0, v1)) = (domain(s, 0), domain(s, 1));
                for fu in fractions {
                    for fv in fractions {
                        let (p, n) = surface_frame(s, u0 + (u1 - u0) * fu, v0 + (v1 - v0) * fv)
                            .ok_or("has no point to show a direction at")?;
                        pts.push(p);
                        dirs.push([sign * n[0], sign * n[1], sign * n[2]]);
                    }
                }
            }
            Ok((DIR_SURFACE, pts, dirs))
        }
        Geometry::Solid(source) => {
            let got = crate::exact::face_normal_samples(source, fractions, fractions)
                .map_err(|_| "has an analytic master Dir cannot evaluate".to_string())?;
            Ok((
                DIR_SURFACE,
                got.iter().map(|s| s.0).collect(),
                got.iter().map(|s| s.1).collect(),
            ))
        }
        Geometry::Point(_) => Err("is a Point -- Dir does not show its direction yet".into()),
        Geometry::Mesh { .. } => Err("is a Mesh -- Dir does not show its direction yet".into()),
        Geometry::Instance(_) => {
            Err("is a InstanceReference -- Dir does not show its direction yet".into())
        }
        Geometry::Annotation { .. } => {
            Err("is a AnnotationBase -- Dir does not show its direction yet".into())
        }
    }
}

/// Python `_object_samples`: the arrows, dense hover samples and their directions.
/// `reversed`: per brep face, the face normal opposes the surface's (Python's
/// `OrientationIsReversed`).
pub(super) fn row_of(
    id: hd::Id,
    name: String,
    g: &Geometry,
    reversed: &[bool],
) -> Result<Row, String> {
    let (kind, show_f, dense_f) = match g {
        Geometry::Curve(_) => (DIR_CURVE, CURVE_ARROWS, CURVE_DENSE),
        _ => (DIR_SURFACE, FACE_GRID, FACE_DENSE),
    };
    let (_, sp, sd) = samples(g, reversed, &da::fractions(show_f))?;
    let (k, dense, dirs) = samples(g, reversed, &da::fractions(dense_f))?;
    debug_assert_eq!(k, kind);
    if dense.is_empty() {
        return Err("has no point to show a direction at".into());
    }
    let arrows = match da::arrows(&sp, &sd, &dense, ARROW_FRACTION) {
        Ok(a) => a,
        Err(da::ERR_NO_EXTENT) => return Err("has no extent to show a direction on".into()),
        Err(code) => return Err(format!("Dir native arrows refused ({code})")),
    };
    Ok(Row {
        id,
        name,
        kind,
        arrows: arrows.into_iter().flatten().map(|a| a.to_vec()).collect(),
        dense,
        dirs,
    })
}

/// One object for [`dir_rows`]: id, label, geometry (or why none) and per-face reversal.
pub(super) type DirInput = (hd::Id, String, Result<Geometry, String>, Vec<bool>);

/// Each object's [`row_of`], or `"<name>: <why>"` -- the exact work Dir's first step
/// does, which needs no document (a worker runs it for solids).
pub(super) fn dir_rows(inputs: Vec<DirInput>) -> Vec<Result<Row, String>> {
    inputs
        .into_iter()
        .map(|(id, name, g, reversed)| {
            g.and_then(|g| row_of(id, name.clone(), &g, &reversed))
                .map_err(|e| format!("{name}: {e}"))
        })
        .collect()
}

/// Python `_flip_refusal` + `_perform_flip`: the flipped geometry and its past-tense word.
pub(super) fn flipped(g: &Geometry) -> Result<(Geometry, &'static str), String> {
    flip(g, true)
}

/// [`flipped`]; `check: false` skips the recipe replay that refuses a closed solid (the
/// session's recommit: every object in it was checked when it was clicked).
fn flip(g: &Geometry, check: bool) -> Result<(Geometry, &'static str), String> {
    #[cfg(not(feature = "exact"))]
    let _ = check; // without OCCT nothing replays
    match g {
        Geometry::Curve(c) => Ok((Geometry::Curve(crate::authority::reversed(c)), "reversed")),
        Geometry::Brep { faces, edges } if crate::authority::surface_object(faces, edges) => {
            let mut f = faces[0].clone();
            f.surface = u_reversed(&f.surface);
            Ok((
                Geometry::Brep {
                    faces: vec![f],
                    edges: Vec::new(),
                },
                "flipped",
            ))
        }
        // A document brep flips in its exact archive (`ON_Brep::Flip`, App::dir_flip_archive);
        // the display cache, which has no face orientation, is unchanged.
        Geometry::Brep { .. } => Ok((g.clone(), "flipped")),
        Geometry::Solid(crate::exact::Source::Recipe(json)) => {
            let reversed = format!(r#"{{"kind":"reverse","a":{json}}}"#);
            #[cfg(feature = "exact")]
            if let Err(e) = check.then(|| crate::exact::replay(&reversed)).transpose() {
                return Err(if e.contains("cannot be flipped inward") {
                    "is a closed solid -- closed solids cannot be flipped inward".into()
                } else {
                    e
                });
            }
            Ok((
                Geometry::Solid(crate::exact::Source::Recipe(reversed)),
                "flipped",
            ))
        }
        Geometry::Solid(crate::exact::Source::Master(_)) => Err(
            "has an analytic master; Flip/Reverse of it is not implemented in the native \
             host yet -- flipping the display alone would leave the master unflipped"
                .into(),
        ),
        _ => {
            Err("is neither a curve nor a polysurface/solid -- Flip/Reverse does not apply".into())
        }
    }
}

/// A recipe solid's original recipe when it is one [`flipped`] wrapped (an object flipped an
/// odd number of times turns back to it).
fn unflipped(g: &Geometry) -> Option<Geometry> {
    let Geometry::Solid(crate::exact::Source::Recipe(json)) = g else {
        return None;
    };
    let inner = json
        .strip_prefix(r#"{"kind":"reverse","a":"#)?
        .strip_suffix('}')?;
    Some(Geometry::Solid(crate::exact::Source::Recipe(inner.into())))
}

/// One solid row Dir flips on the worker: its row, id, name, current geometry, and
/// whether the session has it flipped already (it turns back to its original).
pub(super) type FlipInput = (usize, hd::Id, String, Geometry, bool);

/// Per flipped row: its new geometry, past-tense word and re-sampled row (or why not).
type FlipRow = (usize, Result<(&'static str, Result<Row, String>), String>);

/// The exact work of flipping solids (a worker's in a live session): each requested
/// flip checked by replay, its re-sampled row, and the document form and display of
/// every recipe the session's recommit will place -- so the commit replays, measures and
/// tessellates nothing.
pub(super) struct FlipMade {
    /// The rows clicked (or typed), solids or not.
    requested: Vec<usize>,
    rows: Vec<FlipRow>,
    prepared: Vec<(crate::exact::Source, hd::PreparedObject)>,
    display: Option<crate::exact::Prepared>,
}

/// [`FlipMade`] for `inputs`, plus the recipes in `kept` (flipped earlier in the session
/// and still flipped: the recommit places them again).
pub(super) fn flip_made(
    requested: Vec<usize>,
    inputs: Vec<FlipInput>,
    kept: Vec<Geometry>,
    upp: f64,
) -> FlipMade {
    let mut place = kept;
    let mut shown_only = Vec::new();
    let rows = inputs
        .into_iter()
        .map(|(row, id, name, g, odd)| {
            let r = flipped(&g).map(|(new, word)| {
                let new = if odd {
                    // Back to its original: the recommit's Undo restores the object, so
                    // only its display is made here.
                    let back = unflipped(&g).unwrap_or(new);
                    shown_only.push(back.clone());
                    back
                } else {
                    place.push(new.clone());
                    new
                };
                (word, row_of(id, name, &new, &[]))
            });
            (row, r)
        })
        .collect();
    let mut prepared = Vec::new();
    // Displays are made per source (tessellation reads no id or colour).
    let mut shown = crate::document::Document::default();
    for g in place {
        if let Geometry::Solid(s) = &g {
            if let Ok(p) = crate::authority::Authority::prepare_solid(s) {
                prepared.push((s.clone(), p));
                shown.objects.push(crate::document::Object {
                    id: [0; 16],
                    color: [0; 4],
                    geometry: g.clone(),
                });
            }
        }
    }
    for g in shown_only {
        shown.objects.push(crate::document::Object {
            id: [0; 16],
            color: [0; 4],
            geometry: g,
        });
    }
    let display = (!shown.objects.is_empty()).then(|| crate::exact::Prepared::build(&shown, upp));
    FlipMade {
        requested,
        rows,
        prepared,
        display,
    }
}

impl App {
    /// Per face of a document brep: is the face reversed against its surface?
    fn face_reversed(&self, id: hd::Id) -> Vec<bool> {
        let a = self.history.authority.as_ref().expect("ensured");
        match a.doc.display(id) {
            Ok(hd::display::DisplayGeometry::Brep { faces, .. }) => {
                faces.iter().map(|f| f.reversed).collect()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn dir_row(&self, id: hd::Id, name: String) -> Result<Row, String> {
        let g = self
            .geometry_of(id)
            .ok_or_else(|| "no object by that name".to_string())?;
        row_of(id, name, &g, &self.face_reversed(id))
    }

    /// A document brep's flipped exact archive (None: flipped through its geometry).
    fn dir_flip_archive(
        &self,
        id: hd::Id,
        g: &Geometry,
    ) -> Result<Option<std::sync::Arc<[u8]>>, String> {
        match g {
            Geometry::Brep { faces, edges } if !crate::authority::surface_object(faces, edges) => {
                let a = self.history.authority.as_ref().expect("ensured");
                a.doc
                    .flipped_brep_archive(id)
                    .map(Some)
                    .map_err(|e| e.message().trim().to_string())
            }
            _ => Ok(None),
        }
    }

    fn dir(&self) -> &Session {
        self.crv_tool
            .as_ref()
            .and_then(Running::dir_session)
            .expect("Dir running")
    }

    fn dir_mut(&mut self) -> &mut Session {
        self.crv_tool
            .as_mut()
            .and_then(Running::dir_session_mut)
            .expect("Dir running")
    }

    /// Step 0 answered (Python `_enter`): show the arrows; objects Dir cannot show are
    /// dropped by name.
    /// In a live session a solid's exact OCCT face normals are sampled on a worker (the
    /// UI thread keeps drawing); [`App::dir_rows_publish`] shows them when it is done.
    pub(super) fn dir_enter(&mut self, ids: &[hd::Id]) -> Changed {
        let inputs: Vec<DirInput> = ids
            .iter()
            .map(|&id| {
                let name = self.label_of(id);
                let g = self
                    .geometry_of(id)
                    .ok_or_else(|| "no object by that name".to_string());
                let reversed = self.face_reversed(id);
                (id, name, g, reversed)
            })
            .collect();
        let solid = inputs.iter().any(|i| matches!(i.2, Ok(Geometry::Solid(_))));
        if solid && self.host_job_allowed() {
            let job = Box::new(move || Ok(super::boolean_bg::Outcome::DirRows(dir_rows(inputs))));
            if self.spawn_job(
                job,
                super::boolean_bg::Commit::Host(super::boolean_bg::HostCmd::Dir),
            ) {
                self.hud
                    .cmd
                    .message("Dir: sampling the exact face normals... (Esc cancels)");
                return Changed {
                    redraw: true,
                    ..Default::default()
                };
            }
            return self.curve_tool_end("Dir: no worker thread could start".into(), false);
        }
        self.dir_rows_publish(dir_rows(inputs))
    }

    /// Shows the sampled rows (step 1); objects Dir cannot show are dropped by name.
    pub(super) fn dir_rows_publish(&mut self, made: Vec<Result<Row, String>>) -> Changed {
        if self
            .crv_tool
            .as_ref()
            .and_then(Running::dir_session)
            .is_none()
        {
            return Changed::default();
        }
        let mut lines = Vec::new();
        let mut rows = Vec::new();
        for r in made {
            match r {
                Ok(r) => rows.push(r),
                Err(e) => lines.push(e),
            }
        }
        let s = self.dir_mut();
        s.rows = rows;
        s.shown = true;
        let (action, _, head) = s.plan(DIR_SHOWN, "");
        let msg = [head]
            .into_iter()
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n");
        self.scene.selected.clear();
        if action == DirAction::Done {
            return self.dir_end(msg);
        }
        self.curve_tool_say(msg, false)
    }

    /// Ends the command (Enter, Esc or nothing to show); the session record stands.
    pub(super) fn dir_end(&mut self, msg: String) -> Changed {
        let changed = self.dir().committed;
        self.curve_tool_end(msg, changed)
    }

    /// A click on object `k` at the flip step (Python feeds its name).
    pub(super) fn dir_click(&mut self, k: u32) -> Changed {
        let id = hd::Id(self.scene.doc.objects[k as usize].id);
        if !self.dir().shown {
            if !self.scene.selected.contains(&k) {
                self.scene.selected.push(k);
            }
            self.sync();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        match self.dir().rows.iter().position(|r| r.id == id) {
            Some(row) => self.dir_flip(&[row]),
            None => {
                let name = self.label_of(id);
                self.curve_tool_say(
                    format!("Dir: {name} is not one of the objects showing a direction"),
                    false,
                )
            }
        }
    }

    /// Typed text at Dir's steps (Python `DirCmd._feed`).
    pub(super) fn dir_input(&mut self, text: &str) -> Changed {
        if !self.dir().shown {
            let ids = if text.is_empty() {
                self.selected_ids()
            } else {
                let mut ids = Vec::new();
                for word in text.split_whitespace() {
                    match self.object_named(word) {
                        Some((_, id)) => ids.push(id),
                        None => {
                            return self.curve_tool_say(format!("No object named '{word}'"), false)
                        }
                    }
                }
                ids
            };
            if ids.is_empty() {
                // cancel_on_empty_set
                return self.curve_tool_cancel();
            }
            return self.dir_enter(&ids);
        }
        let (action, rows, msg) = self.dir().plan(DIR_INPUT, text);
        match action {
            DirAction::Choose => return self.dir_option(&msg),
            DirAction::Done => return self.dir_end(msg),
            _ => {}
        }
        // A visible option's unique prefix wins over an object name.
        let options = self.dir().options();
        let low = text.to_ascii_lowercase();
        let hits: Vec<&String> = options
            .iter()
            .filter(|o| o.to_ascii_lowercase().starts_with(&low))
            .collect();
        if hits.len() == 1 {
            let o = hits[0].clone();
            return self.dir_option(&o);
        }
        match action {
            DirAction::Flip => self.dir_flip(&rows),
            _ => self.curve_tool_say(msg, false),
        }
    }

    /// An option chosen (Python `on_mode`).
    fn dir_option(&mut self, name: &str) -> Changed {
        let (action, rows, msg) = self.dir().plan(DIR_OPTION, name);
        match action {
            DirAction::Flip => self.dir_flip(&rows),
            DirAction::Done => self.dir_end(msg),
            _ => self.curve_tool_say(msg, false),
        }
    }

    /// Flips `rows` (Python `_flip`) inside the session's ONE Undo record. In a live
    /// session a solid's flip (its replay check, re-sampling and exact document form) runs
    /// on a worker; [`App::dir_flip_publish`] commits it.
    fn dir_flip(&mut self, rows: &[usize]) -> Changed {
        let solids: Vec<FlipInput> = rows
            .iter()
            .filter_map(|&row| {
                let r = &self.dir().rows[row];
                match self.geometry_of(r.id) {
                    Some(g @ Geometry::Solid(_)) => {
                        let odd = self.dir().odd.contains(&r.id);
                        Some((row, r.id, r.name.clone(), g, odd))
                    }
                    _ => None,
                }
            })
            .collect();
        if solids.is_empty() || !self.host_job_allowed() {
            return self.dir_flip_apply(rows, None);
        }
        let requested: Vec<hd::Id> = solids.iter().map(|i| i.1).collect();
        let kept: Vec<Geometry> = self
            .dir()
            .odd
            .iter()
            .filter(|id| !requested.contains(id))
            .filter_map(|&id| self.geometry_of(id))
            .filter(|g| matches!(g, Geometry::Solid(_)))
            .collect();
        let upp = self.scene.exact_target_units_per_pixel();
        let requested_rows = rows.to_vec();
        let job = Box::new(move || {
            Ok(super::boolean_bg::Outcome::DirFlip(Box::new(flip_made(
                requested_rows,
                solids,
                kept,
                upp,
            ))))
        });
        if self.spawn_job(
            job,
            super::boolean_bg::Commit::Host(super::boolean_bg::HostCmd::DirFlip),
        ) {
            self.hud.cmd.message("Dir: flipping... (Esc cancels)");
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        self.curve_tool_say("Dir: no worker thread could start".into(), false)
    }

    /// The worker's flip committed (or refused) exactly as the synchronous path does.
    pub(super) fn dir_flip_publish(&mut self, made: Result<Box<FlipMade>, String>) -> Changed {
        if self
            .crv_tool
            .as_ref()
            .and_then(Running::dir_session)
            .is_none()
        {
            return Changed::default();
        }
        match made {
            Ok(m) => {
                let rows = m.requested.clone();
                self.dir_flip_apply(&rows, Some(*m))
            }
            Err(e) => self.curve_tool_say(format!("Dir: {e}"), false),
        }
    }

    /// [`App::dir_flip`]'s commit; `made`: the worker's solid flips.
    fn dir_flip_apply(&mut self, rows: &[usize], made: Option<FlipMade>) -> Changed {
        let (mut done, prepared, display) = match made {
            Some(m) => (m.rows, m.prepared, m.display),
            None => (Vec::new(), Vec::new(), None),
        };
        let mut resampled = Vec::new();
        let mut lines = Vec::new();
        let mut ok = Vec::new();
        for &row in rows {
            let r = self.dir().rows[row].clone();
            if let Some(k) = done.iter().position(|d| d.0 == row) {
                match done.swap_remove(k).1 {
                    Ok((word, new)) => {
                        ok.push(row);
                        resampled.push((row, new));
                        lines.push(format!("{}: {word}", r.name));
                    }
                    Err(e) => lines.push(format!("{}: {e}", r.name)),
                }
                continue;
            }
            match self.geometry_of(r.id) {
                None => lines.push(format!("{}: no object by that name", r.name)),
                Some(g) => match self.dir_flip_archive(r.id, &g).and_then(|_| flipped(&g)) {
                    Ok((_, word)) => {
                        ok.push(row);
                        lines.push(format!("{}: {word}", r.name));
                    }
                    Err(e) => lines.push(format!("{}: {e}", r.name)),
                },
            }
        }
        if !ok.is_empty() {
            let mut odd = self.dir().odd.clone();
            for &row in &ok {
                let id = self.dir().rows[row].id;
                match odd.iter().position(|o| *o == id) {
                    Some(k) => {
                        odd.remove(k);
                    }
                    None => odd.push(id),
                }
            }
            if let Some(a) = self.history.authority.as_mut() {
                a.prepared_solids = prepared;
            }
            let r = self.dir_recommit(&odd, display);
            if let Some(a) = self.history.authority.as_mut() {
                a.prepared_solids.clear();
            }
            if let Err(e) = r {
                return self.curve_tool_say(format!("Dir: {e}"), false);
            }
            let s = self.dir_mut();
            s.odd = odd;
            s.flipped += ok.len();
            // Re-sample the flipped objects (their arrows turn round).
            for &row in &ok {
                if let Some(k) = resampled.iter().position(|d| d.0 == row) {
                    match resampled.swap_remove(k).1 {
                        Ok(new) => self.dir_mut().rows[row] = new,
                        Err(e) => lines.push(format!("{}: {e}", self.dir().rows[row].name)),
                    }
                    continue;
                }
                let r = self.dir().rows[row].clone();
                match self.dir_row(r.id, r.name.clone()) {
                    Ok(new) => self.dir_mut().rows[row] = new,
                    Err(e) => lines.push(format!("{}: {e}", r.name)),
                }
            }
        }
        let c = self.curve_tool_say(lines.join("\n"), false);
        if ok.is_empty() {
            c
        } else {
            Changed {
                redraw: true,
                geometry: true,
                upload: true,
            }
        }
    }

    /// Replaces the session's record by ONE record flipping every object in `odd` from its
    /// original geometry. `display`: the worker's display of the solids it places.
    fn dir_recommit(
        &mut self,
        odd: &[hd::Id],
        display: Option<crate::exact::Prepared>,
    ) -> Result<(), String> {
        if self.dir().committed {
            if !self.history.undo(&mut self.scene.doc) {
                return Err("the session's Undo record could not be replaced".into());
            }
            // The display rebuilds once, for the final state (a rebuild in between would
            // tessellate the originals again only to drop them).
            self.dir_mut().committed = false;
        }
        if odd.is_empty() {
            if let Some(d) = display {
                self.scene.exact.prefill(d);
            }
            self.scene.rebuild();
            return Ok(());
        }
        let mut edits = Vec::new();
        for &id in odd {
            if let Some(g) = self.geometry_of(id) {
                if let Some(bytes) = self.dir_flip_archive(id, &g)? {
                    edits.push((id.0, bytes));
                }
            }
        }
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits = edits;
        }
        if let Some(d) = display {
            self.scene.exact.prefill(d);
        }
        let names: Vec<String> = self
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| odd.contains(&hd::Id(o.id)))
            .map(|o| o.id_string())
            .collect();
        let r = self.history.modify(&mut self.scene.doc, &names, |g| {
            *g = flip(g, false)?.0;
            Ok(())
        });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        self.scene.rebuild();
        r?;
        self.dir_mut().committed = true;
        Ok(())
    }

    /// The arrows, plus the hover arrow at `cursor` when one object is inspected (Python
    /// `preview_lines` + `hover_arrow`).
    pub(super) fn dir_wires(&self, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let s = self.dir();
        if !s.shown {
            return Vec::new();
        }
        let mut out: Vec<Vec<P3>> = s.rows.iter().flat_map(|r| r.arrows.clone()).collect();
        if let (Some(c), [row]) = (cursor, s.rows.as_slice()) {
            if let Some(i) = da::nearest_sample(&row.dense, c, HOVER_REACH) {
                if let Ok(a) =
                    da::arrows(&[row.dense[i]], &[row.dirs[i]], &row.dense, HOVER_FRACTION)
                {
                    out.extend(a.into_iter().flatten().map(|a| a.to_vec()));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().join("\n").contains(line)
            || a.prompts_seen.iter().any(|l| l.contains(line))
    }

    fn start_x(a: &App) -> f64 {
        match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => nurbs(c).expect("curve").point(nurbs(c).unwrap().domain().0)[0],
            g => panic!("{g:?}"),
        }
    }

    /// Arrow direction sign along `axis` (every arrow agrees).
    fn arrow_sign(a: &App, axis: usize) -> f64 {
        let w = a.curve_tool_wires(None);
        assert!(!w.is_empty());
        let s: Vec<f64> = w
            .iter()
            .map(|l| (l[1][axis] - l[0][axis]).signum())
            .collect();
        assert!(s.iter().all(|v| *v == s[0]), "{s:?}");
        s[0]
    }

    #[test]
    fn dir_shows_flips_hovers_and_undoes_the_session_at_once() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Dir\n");
        assert!(said(
            &a,
            "Dir: showing the direction of 1 object -- click an object to flip it"
        ));
        assert!(said(
            &a,
            "Select object to flip direction. Press Enter when done ( Flip ):"
        ));
        assert_eq!(a.curve_tool_wires(None).len(), CURVE_ARROWS);
        assert_eq!(arrow_sign(&a, 0), 1.0);
        // Hover: one longer arrow at the sample under the cursor; none far away.
        let w = a.curve_tool_wires(Some([5.0, 0.2, 0.0]));
        assert_eq!(w.len(), CURVE_ARROWS + 1);
        let len = |l: &Vec<P3>| (l[1][0] - l[0][0]).abs();
        assert!(len(&w[CURVE_ARROWS]) > len(&w[0]) * 1.8);
        assert!((w[CURVE_ARROWS][0][0] - 5.0).abs() < 0.1);
        assert_eq!(
            a.curve_tool_wires(Some([5.0, 5.0, 0.0])).len(),
            CURVE_ARROWS
        );
        // Three flips (option, option prefix, the object's name), one Undo record.
        let name = a.dir().rows[0].name.clone();
        typed(&mut a, "Flip\n");
        assert!(said(&a, &format!("{name}: reversed")));
        assert_eq!(start_x(&a), 10.0);
        assert_eq!(arrow_sign(&a, 0), -1.0);
        typed(&mut a, "fl\n");
        assert_eq!(start_x(&a), 0.0);
        typed(&mut a, &format!("{name}\n"));
        assert_eq!(start_x(&a), 10.0);
        typed(&mut a, "UReverse\n");
        assert!(said(&a, "Dir: UReverse is not implemented yet"));
        typed(&mut a, "nothing\n");
        assert!(said(
            &a,
            "Dir: nothing is not one of the objects showing a direction"
        ));
        typed(&mut a, "\n");
        assert!(said(&a, "Dir: 3 objects flipped"));
        assert!(a.crv_tool.is_none());
        assert_eq!(start_x(&a), 10.0);
        typed(&mut a, "Undo\n");
        assert_eq!(start_x(&a), 0.0, "one Undo reverses the whole session");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0, "the next Undo is the Line");
    }

    #[test]
    fn dir_asks_for_objects_flips_a_surface_normal_and_refuses_a_closed_solid() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        typed(&mut a, "Box\n10,0,0\n13,2,0\n4\n");
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Dir\n");
        assert!(said(&a, "Select objects for direction display:"));
        typed(&mut a, "\n");
        assert!(said(&a, "Cancelled"));
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Dir\n");
        assert!(
            said(&a, "Dir: showing the direction of 2 objects"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(said(
            &a,
            "Select object to flip direction. Press Enter when done ( FlipAll  NextMode  Mode  FlipU  FlipV  FlipNormal  SwapUV ):"
        ));
        let plane = a.dir().rows[0].clone();
        assert!(
            plane.arrows.iter().all(|l| l[1][2] > l[0][2]),
            "the plane faces +z"
        );
        let boxn = a.dir().rows[1].name.clone();
        typed(&mut a, "FlipAll\n");
        assert!(
            said(&a, &format!("{}: flipped", plane.name)),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(said(
            &a,
            &format!("{boxn}: is a closed solid -- closed solids cannot be flipped inward")
        ));
        assert!(
            a.dir().rows[0].arrows.iter().all(|l| l[1][2] < l[0][2]),
            "flipped to -z"
        );
        typed(&mut a, "\n");
        assert!(said(&a, "Dir: 1 object flipped"));
        let id = plane.id;
        assert_eq!(
            a.face_reversed(id),
            vec![true],
            "stored in the exact archive"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.face_reversed(id), vec![false]);
    }

    #[test]
    fn surface_frame_is_exact_and_u_reversal_flips_the_normal() {
        // A rational quarter-cylinder strip of radius 2 along z (degree 2 x 1).
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let cv = |x: f64, y: f64, z: f64, w: f64| [x * w, y * w, z * w, w];
        let mut cvs = Vec::new();
        for p in [
            cv(2.0, 0.0, 0.0, 1.0),
            cv(2.0, 0.0, 1.0, 1.0),
            cv(2.0, 2.0, 0.0, w),
            cv(2.0, 2.0, 1.0, w),
            cv(0.0, 2.0, 0.0, 1.0),
            cv(0.0, 2.0, 1.0, 1.0),
        ] {
            cvs.extend_from_slice(&p);
        }
        let s = NurbsSurface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 1.0]],
            cvs,
            rational: true,
        };
        let (p, n) = surface_frame(&s, 0.5, 0.25).expect("frame");
        let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
        assert!(
            (r - 2.0).abs() < 1e-12 && (p[2] - 0.25).abs() < 1e-12,
            "{p:?}"
        );
        // Outward (the cross of the arc tangent and +z).
        assert!(n[0] * p[0] + n[1] * p[1] > 0.0, "{n:?}");
        let (q, m) = surface_frame(&u_reversed(&s), 0.5, 0.25).expect("frame");
        assert!((0..3).all(|k| (q[k] - p[k]).abs() < 1e-12));
        assert!(m[0] * p[0] + m[1] * p[1] < 0.0, "flipped: {m:?}");
    }

    /// A live session samples a solid's exact face normals on the worker: no OCCT measure
    /// on the UI thread, and the very rows (arrows, samples) the synchronous path shows.
    #[cfg(feature = "exact")]
    #[test]
    fn a_live_dir_samples_solid_normals_on_the_worker() {
        use super::super::boolean_bg_tests::{counters, wait};
        let shown = |background: bool| {
            let mut a = app();
            a.ensure_authority().unwrap();
            a.background_exact = background;
            // A master (no recipe): only the normal sampling itself measures.
            let m = crate::exact::replay(r#"{"kind":"box","dx":3.25,"dy":2,"dz":1}"#).unwrap();
            a.history
                .add(
                    &mut a.scene.doc,
                    Geometry::Solid(crate::exact::Source::Master(m)),
                )
                .unwrap();
            a.scene.rebuild();
            a.scene.selected = vec![0];
            a.sync();
            let before = counters();
            typed(&mut a, "Dir\n");
            if background {
                assert!(a.exact_job_running(), "{:?}", a.hud.cmd.transcript());
                assert!(!a.dir().shown, "nothing shown before the worker is done");
                wait(&mut a);
                assert_eq!(counters(), before, "no exact measure on the UI thread");
            } else {
                assert!(
                    counters()[1] > before[1],
                    "the synchronous path measures inline"
                );
            }
            assert!(a.dir().shown, "{:?}", a.hud.cmd.transcript());
            let r = &a.dir().rows[0];
            (r.arrows.clone(), r.dense.clone(), r.dirs.clone())
        };
        let live = shown(true);
        assert!(!live.0.is_empty());
        assert_eq!(live, shown(false));
    }

    /// Two open recipe surfaces (exact OCCT arcs extruded) selected and Dir showing them.
    #[cfg(feature = "exact")]
    fn open_recipes(background: bool) -> App {
        let mut a = app();
        a.ensure_authority().unwrap();
        a.background_exact = background;
        for r in [4.0, 2.5] {
            let json = format!(
                r#"{{"kind":"extrusion","profile":{{"ctype":"arc","center":[0,0,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":{r},"start":0.0,"end":1.5707963267948966}},"dir":[0,0,4],"solid":false}}"#
            );
            a.history
                .add(
                    &mut a.scene.doc,
                    Geometry::Solid(crate::exact::Source::Recipe(json)),
                )
                .unwrap();
        }
        a.scene.rebuild();
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Dir\n");
        super::super::boolean_bg_tests::wait(&mut a);
        assert!(a.dir().shown, "{:?}", a.hud.cmd.transcript());
        a
    }

    #[cfg(feature = "exact")]
    fn recipes(a: &App) -> Vec<Geometry> {
        a.scene
            .doc
            .objects
            .iter()
            .map(|o| o.geometry.clone())
            .collect()
    }

    /// A live session flips a recipe solid on the worker: no replay, measure or
    /// tessellation on the UI thread for the flip, its re-sampling or the recommit (of
    /// the object clicked and of one flipped earlier), and exactly the synchronous path's
    /// geometry, arrows and ONE Undo record.
    #[cfg(feature = "exact")]
    #[test]
    fn a_live_dir_flips_recipe_solids_on_the_worker() {
        use super::super::boolean_bg_tests::{counters, wait};
        let run = |background: bool| {
            let mut a = open_recipes(background);
            let original = recipes(&a);
            let mut states = Vec::new();
            // A, then B (A is recommitted), then A again (it turns back).
            for k in [0u32, 1, 0] {
                let before = counters();
                a.dir_click(k);
                if background {
                    assert!(a.exact_job_running(), "{:?}", a.hud.cmd.transcript());
                    wait(&mut a);
                    assert_eq!(
                        counters(),
                        before,
                        "no exact work on the UI thread (click {k})"
                    );
                } else {
                    assert!(
                        counters()[1] > before[1],
                        "the synchronous path replays inline"
                    );
                }
                let arrows: Vec<_> = a.dir().rows.iter().map(|r| r.arrows.clone()).collect();
                states.push((recipes(&a), arrows));
            }
            assert!(said(&a, "flipped"), "{:?}", a.hud.cmd.transcript());
            assert_ne!(states[1].0, original);
            assert_eq!(states[2].0[0], original[0], "A flipped twice is A");
            typed(&mut a, "\n");
            typed(&mut a, "Undo\n");
            assert_eq!(recipes(&a), original, "ONE Undo record for the session");
            states
        };
        let live = run(true);
        assert_eq!(live, run(false));
    }

    /// Esc while a flip computes discards it: nothing changes and Dir ends.
    #[cfg(feature = "exact")]
    #[test]
    fn esc_discards_a_live_dir_flip() {
        let mut a = open_recipes(true);
        let original = recipes(&a);
        a.dir_click(0);
        assert!(a.exact_job_running());
        a.key(crate::app::Key::Esc, 0, "");
        assert!(!a.exact_job_running());
        assert!(said(&a, "Dir cancelled: the last flip was discarded"));
        assert!(a.crv_tool.is_none(), "Dir ended");
        assert_eq!(recipes(&a), original);
    }
}
