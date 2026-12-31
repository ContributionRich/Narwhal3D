// SPDX-License-Identifier: GPL-3.0-or-later
//! FoldFace (#1726), RefitTrim (#1713) and SolidPtOn (#1723), NEW in the native host. The
//! exact work is geometry_core `polyhedron_edit_v1` (OCCT); refusals pass through by name.
//!
//! * FoldFace (in `exactcmds`): a planar face of a solid, then one of its straight edges,
//!   then an angle. The face's plane turns exactly about the edge; the corners off the edge
//!   move to where the turned plane meets their other faces' planes, so the neighbours keep
//!   their planes and are extended or trimmed and the solid stays closed. A positive angle
//!   opens the face outward. `Copy=Yes` keeps the original and adds the folded solid.
//!   Curved faces or edges are refused (not implemented yet).
//! * RefitTrim (in `exactcmds`): a trimmed edge of a single trimmed surface that crosses the
//!   full U or V range of its surface; the surface is refit (an exact B-spline, never
//!   facets) so that the edge becomes an untrimmed boundary, and the max deviation between
//!   the new and the original edge is reported (DERIVED from the command's help). `Degree`
//!   (default: the surface's own, never lower) is the degree in the fitting direction;
//!   `Tolerance` (OURS, the document tolerance) is the fit's. The input is replaced.
//!   CreateBeziers, DeleteInput=No, ShowGrips and EditKnots are not implemented yet; edges
//!   that cannot be fitted are refused by name.
//! * SolidPtOn: the vertices of the selected solids with planar faces and straight edges
//!   become grips (the grip machinery of `grips`: pick, window, drag, Gumball, MoveUVN...).
//!   Moving them rebuilds the faces at those corners exactly: a plane while the corners
//!   stay coplanar, else, for a four-sided face, the exact bilinear surface through its
//!   corners; anything else is refused by name. PointsOff turns them off.
//!
//! OURS: prompt wording; FoldFace's angle default 10 degrees; RefitTrim's Tolerance; one
//! Undo record per change; Esc changes nothing.
use super::exactcmds::{quiet, Kind, Running, Step};
use super::facecmds::{prepared, FaceEditMade};
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;

const OP_DESCRIBE: u32 = 0;
const OP_REBUILD: u32 = 2;
const OP_REFIT_TRIM: u32 = 3;
const OP_FOLD_FACE: u32 = 4;

/// A solid's grips: its vertices and edges (vertex pairs) in OCCT order, and whether every
/// face is planar and every edge straight.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SolidGrips {
    pub(super) points: Vec<P3>,
    pub(super) edges: Vec<[usize; 2]>,
    pub(super) polyhedral: bool,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u32(&mut self) -> Option<usize> {
        let (h, t) = self.0.split_first_chunk::<4>()?;
        self.0 = t;
        Some(u32::from_le_bytes(*h) as usize)
    }
    fn f64(&mut self) -> Option<f64> {
        let (h, t) = self.0.split_first_chunk::<8>()?;
        self.0 = t;
        Some(f64::from_le_bytes(*h))
    }
}

/// Parses geometry_core's polyhedron description (op 0).
fn parse_grips(d: &[u8]) -> Option<SolidGrips> {
    let mut r = Reader(d);
    let nv = r.u32()?;
    let points = (0..nv)
        .map(|_| Some([r.f64()?, r.f64()?, r.f64()?]))
        .collect::<Option<Vec<_>>>()?;
    let mut polyhedral = true;
    let mut edges = Vec::new();
    for _ in 0..r.u32()? {
        let (a, b, straight) = (r.u32()?, r.u32()?, r.u32()?);
        (a < nv && b < nv).then_some(())?;
        polyhedral &= straight == 1;
        edges.push([a, b]);
    }
    for _ in 0..r.u32()? {
        polyhedral &= r.u32()? == 1;
        for _ in 0..6 {
            r.f64()?;
        }
        for _ in 0..r.u32()? {
            for _ in 0..r.u32()? {
                r.u32()?;
            }
        }
    }
    r.0.is_empty().then_some(SolidGrips {
        points,
        edges,
        polyhedral,
    })
}

/// The grips of an exact solid source (OCCT replay of a recipe, or its master).
fn grips_of(source: &crate::exact::Source) -> Result<SolidGrips, String> {
    let bytes = crate::exact::brep_bytes(source)?;
    let d =
        hd::Document::polyhedron_edited(&bytes, OP_DESCRIBE, 0, &[], hd::DEFAULT_BINTOOLS_FORMAT)
            .map_err(|e| e.message().to_string())?;
    parse_grips(&d.bytes.unwrap_or_default()).ok_or_else(|| "its vertices cannot be read".into())
}

/// A fingerprint of a solid's source, so cached grips follow Undo and every other edit.
fn fingerprint(source: &crate::exact::Source) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match source {
        crate::exact::Source::Recipe(j) => (0u8, j).hash(&mut h),
        crate::exact::Source::Master(b) => (1u8, b).hash(&mut h),
    }
    h.finish()
}

fn number(v: Option<&str>) -> Option<f64> {
    v.and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|x| x.is_finite())
}

impl App {
    fn solid_source(&self, id: &[u8; 16]) -> Option<&crate::exact::Source> {
        match self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| &o.id == id)?
            .geometry
        {
            Geometry::Solid(ref s) => Some(s),
            _ => None,
        }
    }

    /// SolidPtOn's grips of `id` (cached by the source's fingerprint); None for anything
    /// that is not a solid with its solid points on.
    pub(super) fn solid_grips(&self, id: &[u8; 16]) -> Option<SolidGrips> {
        if !self.solid_points.contains(id) {
            return None;
        }
        let source = self.solid_source(id)?;
        let key = fingerprint(source);
        let mut cache = self.solid_grip_cache.lock().ok()?;
        if let Some((_, k, g)) = cache.iter().find(|(i, _, _)| i == id) {
            if *k == key {
                return Some(g.clone());
            }
        }
        let g = grips_of(source).ok()?;
        cache.retain(|(i, _, _)| i != id);
        cache.push((*id, key, g.clone()));
        Some(g)
    }

    /// SolidPtOn: the selected solids' vertices become grips (they stay selected). A solid
    /// with a curved face or edge is refused by name.
    pub(super) fn solid_pt_command(&mut self, word: &str) -> Option<Changed> {
        if !word
            .trim_start_matches(['_', '-'])
            .eq_ignore_ascii_case("SolidPtOn")
        {
            return None;
        }
        self.hud.cmd.set_last("SolidPtOn");
        let mut on = Vec::new();
        let mut said = Vec::new();
        for &k in &self.scene.selected {
            let Some(o) = self.scene.doc.objects.get(k as usize) else {
                continue;
            };
            let name = o.id_string();
            match &o.geometry {
                Geometry::Solid(s) => match grips_of(s) {
                    Ok(g) if g.polyhedral => on.push(o.id),
                    Ok(_) => said.push(format!(
                        "'{name}': not implemented yet: solid points of curved faces or edges"
                    )),
                    Err(e) => said.push(format!("'{name}': {e}")),
                },
                _ => said.push(format!("'{name}' is not a polysurface")),
            }
        }
        if self.scene.selected.is_empty() {
            self.hud
                .cmd
                .message("SolidPtOn: select polysurfaces first, then run SolidPtOn");
            return Some(quiet());
        }
        for m in said {
            self.hud.cmd.message(format!("SolidPtOn: {m}"));
        }
        if !on.is_empty() {
            let n = on.len();
            self.cull.forget();
            for id in on {
                if !self.solid_points.contains(&id) {
                    self.solid_points.push(id);
                }
                if !self.points_on.contains(&id) {
                    self.points_on.push(id);
                }
            }
            self.hud
                .cmd
                .message(format!("SolidPtOn: solid points on for {n} object(s)"));
        }
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    /// PointsOff: solid points go with the points they are part of.
    pub(super) fn solid_points_follow(&mut self) {
        let on = self.points_on.clone();
        self.solid_points.retain(|id| on.contains(id));
    }

    /// Moves the picked solid points by `m` as ONE Undo record, each solid rebuilt exactly
    /// (see the module). Mixed with other objects' points: refused.
    pub(super) fn move_solid_points(
        &mut self,
        picked: &[([u8; 16], usize)],
        m: &[f64; 16],
    ) -> Result<usize, String> {
        if picked.iter().any(|(id, _)| self.solid_grips(id).is_none()) {
            return Err("move solid points on their own (not with other objects' points)".into());
        }
        let mut made: Vec<([u8; 16], Geometry)> = Vec::new();
        for (id, _) in picked {
            if made.iter().any(|(i, _)| i == id) {
                continue;
            }
            let g = self.solid_grips(id).ok_or("no such solid")?;
            let mut points = g.points.clone();
            for (_, k) in picked.iter().filter(|(i, _)| i == id) {
                let p = points.get_mut(*k).ok_or("no such solid point")?;
                *p = crate::geom::apply(m, *p);
            }
            let flat: Vec<f64> = points.iter().flatten().copied().collect();
            let source = self.solid_source(id).ok_or("no such solid")?;
            let bytes = crate::exact::brep_bytes(source)?;
            let r = hd::Document::polyhedron_edited(
                &bytes,
                OP_REBUILD,
                0,
                &flat,
                hd::DEFAULT_BINTOOLS_FORMAT,
            )
            .map_err(|e| e.message().to_string())?;
            let Some(out) = r.bytes else {
                continue;
            };
            made.push((*id, Geometry::Solid(crate::exact::Source::Master(out))));
        }
        if made.is_empty() {
            return Ok(0);
        }
        let names: Vec<String> = (self.scene.doc.objects.iter())
            .filter(|o| made.iter().any(|(i, _)| *i == o.id))
            .map(|o| o.id_string())
            .collect();
        let n = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                *g = made
                    .iter()
                    .find(|(i, _)| i == id)
                    .ok_or("no such solid")?
                    .1
                    .clone();
                Ok(())
            })?;
        self.scene.rebuild();
        Ok(n)
    }

    pub(super) fn poly_edits_start(&mut self, mut r: Running) -> Changed {
        if r.kind == Kind::FoldFace {
            r.limit = self.fold_angle;
            return self.face_pick_start(r);
        }
        // RefitTrim: an edge pick (Step::Faces routes its clicks to `poly_edits_click`).
        r.limit = self.doc_tol();
        r.direction = 0;
        r.step = Step::Faces;
        self.exc = Some(r);
        self.sync();
        quiet()
    }

    fn doc_tol(&self) -> f64 {
        let t = (self.history.authority.as_ref()).map_or(0.001, |a| a.doc.units().1);
        if t > 0.0 && t.is_finite() {
            t
        } else {
            0.001
        }
    }

    /// After a face pick (`face_split_merge::face_pick_advance`): FoldFace asks for the
    /// edge (RefitTrim picks an edge, not a face).
    pub(super) fn poly_face_picked(&mut self) -> Option<Changed> {
        let r = self.exc.as_mut()?;
        let name = r.kind.name();
        if r.faces.is_empty() {
            return None;
        }
        if r.faces.len() > 1 {
            r.faces.clear();
            self.sel_parts.clear();
            return Some(self.exc_say(format!("{name}: pick one face -- pick again")));
        }
        let (id, face) = r.faces[0];
        if r.kind == Kind::FoldFace {
            r.step = Step::FoldEdge(id, face);
            self.sync();
            return Some(quiet());
        }
        r.faces.clear();
        Some(self.exc_say(format!("{name}: pick a trimmed edge")))
    }

    pub(super) fn poly_edits_prompt(&self, r: &Running) -> String {
        let g = py_format_g;
        match (r.kind, r.step) {
            (Kind::FoldFace, Step::FoldEdge(..)) => "Select edge to fold the face about:".into(),
            (Kind::FoldFace, Step::FoldAngle(..)) => format!(
                "Folding angle <{}> ( Copy={} ):",
                g(r.limit),
                if r.copy { "Yes" } else { "No" }
            ),
            (Kind::FoldFace, _) => "Select planar face to fold:".into(),
            _ => format!(
                "Select trimmed edge to refit ( Degree={} Tolerance={} ):",
                match r.direction {
                    0 => "Default".to_string(),
                    d => d.to_string(),
                },
                g(r.limit)
            ),
        }
    }

    /// Enter, a value or an option at FoldFace's and RefitTrim's prompts.
    pub(super) fn poly_edits_input(&mut self, text: &str) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        let name = r.kind.name();
        let (opt, val) = match text.split_once('=') {
            Some((o, v)) => (o.trim().to_ascii_lowercase(), Some(v.trim())),
            None => (text.trim().to_ascii_lowercase(), None),
        };
        match (r.kind, r.step) {
            (Kind::FoldFace, Step::FoldAngle(..)) => {
                if opt == "copy" {
                    r.copy = match val.map(str::to_ascii_lowercase).as_deref() {
                        Some("yes") => true,
                        Some("no") => false,
                        None => !r.copy,
                        _ => return self.exc_say(format!("{name}: Copy is Yes or No")),
                    };
                    self.sync();
                    return quiet();
                }
                let a = if text.is_empty() {
                    Some(r.limit)
                } else if opt == "angle" {
                    number(val)
                } else {
                    number(Some(text))
                };
                match a {
                    Some(a) if a != 0.0 && a.abs() < 180.0 => {
                        r.limit = a;
                        self.fold_angle = a;
                        self.fold_run()
                    }
                    _ => self.exc_say(format!(
                        "{name}: the angle must be a number of degrees, not 0, between -180 and 180"
                    )),
                }
            }
            (Kind::RefitTrim, _) if opt == "tolerance" => {
                match number(val) {
                    Some(t) if t > 0.0 => r.limit = t,
                    _ => {
                        return self.exc_say(format!("{name}: Tolerance must be a number above 0"))
                    }
                }
                self.sync();
                quiet()
            }
            (Kind::RefitTrim, _) if opt == "degree" => {
                // The kernel never goes below the surface's own degree (the help).
                match val.map(|v| v.parse::<u32>()) {
                    Some(Ok(d)) if d <= 11 => r.direction = d,
                    _ if val.is_some_and(|v| v.eq_ignore_ascii_case("default")) => r.direction = 0,
                    _ => {
                        return self.exc_say(format!(
                            "{name}: Degree is Default or a whole number from 1 to 11"
                        ))
                    }
                }
                self.sync();
                quiet()
            }
            (Kind::RefitTrim, _)
                if ["createbeziers", "deleteinput", "showgrips", "editknots"]
                    .contains(&opt.as_str()) =>
            {
                self.exc_say(format!("{name}: {text} is not implemented yet"))
            }
            _ if text.is_empty() => self.exc_end(format!("{name} cancelled"), false),
            (Kind::FoldFace, Step::FoldEdge(..)) => {
                self.exc_say(format!("{name}: pick an edge of the face"))
            }
            _ => self.exc_say(format!("{name}: unknown option {text}")),
        }
    }

    /// A viewport click at FoldFace's edge prompt, or at RefitTrim's prompt on a surface
    /// that has no picked face under the cursor.
    pub(super) fn poly_edits_click(&mut self, x: f64, y: f64) -> Changed {
        match self.exc.as_ref().map(|r| (r.kind, r.step)) {
            Some((Kind::FoldFace, Step::FoldEdge(id, _))) => {
                let hit = self.edge_at(x, y).and_then(|(name, i)| {
                    let o = self
                        .scene
                        .doc
                        .objects
                        .iter()
                        .find(|o| o.id_string() == name)?;
                    Some((hd::Id(o.id), i as u32))
                });
                match hit {
                    Some((on, i)) if on == id => self.fold_edge_pick(i.saturating_sub(1)),
                    Some(_) => self.exc_say("FoldFace: pick an edge of the same object".into()),
                    None => self.exc_say("FoldFace: there is no edge under the cursor".into()),
                }
            }
            Some((Kind::RefitTrim, Step::Faces)) => {
                let hit = self.edge_at(x, y).and_then(|(name, i)| {
                    let o = self
                        .scene
                        .doc
                        .objects
                        .iter()
                        .find(|o| o.id_string() == name)?;
                    Some((hd::Id(o.id), i as u32))
                });
                match hit {
                    Some((id, i)) => self.refit_edge_pick(id, i.saturating_sub(1)),
                    None => self.exc_say("RefitTrim: there is no edge under the cursor".into()),
                }
            }
            _ => quiet(),
        }
    }

    /// FoldFace: the axis edge (0-based OCCT edge order) of the picked face's object.
    pub(super) fn fold_edge_pick(&mut self, edge: u32) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        let Step::FoldEdge(id, face) = r.step else {
            return Changed::default();
        };
        r.step = Step::FoldAngle(id, face, edge);
        self.sync();
        quiet()
    }

    fn fold_run(&mut self) -> Changed {
        let Some((Step::FoldAngle(id, face, edge), angle, copy)) =
            self.exc.as_ref().map(|r| (r.step, r.limit, r.copy))
        else {
            return Changed::default();
        };
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("FoldFace: no document".into(), false);
        };
        let (bytes, format) = match a.doc.master_source(id, "FoldFace") {
            Ok(s) => s,
            Err(e) => return self.exc_end(format!("FoldFace: {label}: {}", e.message()), false),
        };
        self.face_edit_spawn(Kind::FoldFace, move || {
            let r = hd::Document::polyhedron_edited(
                &bytes,
                OP_FOLD_FACE,
                face,
                &[f64::from(edge), angle],
                format,
            )
            .map_err(|e| format!("{label}: {}", e.message()))?;
            let out = r.bytes.ok_or("nothing changed")?;
            let (p, _) = prepared(out)?;
            let report = format!(
                "FoldFace: face {} of {label} folded {} degrees about edge {}: {} faces \
                 rebuilt, volume {}",
                face + 1,
                py_format_g(angle),
                edge + 1,
                r.report[0],
                py_format_g(r.report[2])
            );
            Ok(if copy {
                FaceEditMade::added(id, p, report)
            } else {
                FaceEditMade::replaced(id, p, report)
            })
        })
    }

    /// RefitTrim: the picked edge (0-based, the object's OCCT edge order); the kernel refuses
    /// anything but a single trimmed surface by name.
    pub(super) fn refit_edge_pick(&mut self, id: hd::Id, edge: u32) -> Changed {
        self.refit_trim_run(id, edge)
    }

    fn refit_trim_run(&mut self, id: hd::Id, edge: u32) -> Changed {
        let (tolerance, degree) = self
            .exc
            .as_ref()
            .map_or((0.001, 0), |r| (r.limit, r.direction));
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("RefitTrim: no document".into(), false);
        };
        let input = match a.doc.exact_shape_input(id) {
            Ok(i) => i,
            Err(e) => return self.exc_end(format!("RefitTrim: {label}: {}", e.message()), false),
        };
        let format = hd::DEFAULT_BINTOOLS_FORMAT;
        self.face_edit_spawn(Kind::RefitTrim, move || {
            let err = |e: hd::Error| format!("{label}: {}", e.message());
            let bytes = input.shape().map_err(err)?;
            let r = hd::Document::polyhedron_edited(
                &bytes,
                OP_REFIT_TRIM,
                edge,
                &[tolerance, f64::from(degree)],
                format,
            )
            .map_err(err)?;
            let out = r.bytes.ok_or("nothing changed")?;
            Ok(FaceEditMade::replaced(
                id,
                prepared(out)?.0,
                format!(
                    "RefitTrim: edge {} of {label} is now untrimmed; max deviation {} \
                     (surface within {}); degree {} in the fitting direction; area {}",
                    edge + 1,
                    py_format_g(r.report[1]),
                    py_format_g(r.report[3]),
                    r.report[0],
                    py_format_g(r.report[2])
                ),
            ))
        })
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::boolean_bg_tests::doc;
    use super::super::tests::typed;
    use super::*;

    extern "C" {
        fn narwhal_geometry_core_polyhedron_fixture_v1(
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    fn fixture(kind: u32) -> Vec<u8> {
        let n =
            unsafe { narwhal_geometry_core_polyhedron_fixture_v1(kind, std::ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        let p = b.as_mut_ptr();
        assert_eq!(
            unsafe { narwhal_geometry_core_polyhedron_fixture_v1(kind, p, b.len()) },
            n
        );
        b
    }

    fn with(kind: u32) -> (App, hd::Id) {
        let mut a = super::super::tests::app();
        a.ensure_authority().unwrap();
        a.background_exact = false;
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(fixture(kind))),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let id = hd::Id(a.scene.doc.objects.last().unwrap().id);
        (a, id)
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn summary(a: &App, id: hd::Id) -> serde_json::Map<String, serde_json::Value> {
        let o = doc(a).object(id).unwrap();
        o.master.as_ref().unwrap().summary.as_ref().clone()
    }

    fn grips(a: &App, id: hd::Id) -> SolidGrips {
        grips_of(a.solid_source(&id.0).unwrap()).unwrap()
    }

    /// The face of the box whose corners all have coordinate `axis` at `at`.
    fn face_where(a: &App, id: hd::Id, axis: usize, at: f64) -> u32 {
        let bytes = crate::exact::brep_bytes(a.solid_source(&id.0).unwrap()).unwrap();
        let d = hd::Document::polyhedron_edited(&bytes, 0, 0, &[], 4).unwrap();
        let p = narwhal_geometry_core_describe(&d.bytes.unwrap());
        p.iter()
            .position(|l| l.iter().all(|q| (q[axis] - at).abs() < 1e-9))
            .unwrap() as u32
    }

    /// The outer loops' corner points of every face of a description.
    fn narwhal_geometry_core_describe(d: &[u8]) -> Vec<Vec<P3>> {
        let mut r = Reader(d);
        let nv = r.u32().unwrap();
        let pts: Vec<P3> = (0..nv)
            .map(|_| [r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()])
            .collect();
        for _ in 0..r.u32().unwrap() * 3 {
            r.u32();
        }
        let mut out = Vec::new();
        for _ in 0..r.u32().unwrap() {
            r.u32();
            for _ in 0..6 {
                r.f64();
            }
            let mut first = None;
            for _ in 0..r.u32().unwrap() {
                let l: Vec<P3> = (0..r.u32().unwrap())
                    .map(|_| pts[r.u32().unwrap()])
                    .collect();
                first.get_or_insert(l);
            }
            out.push(first.unwrap());
        }
        out
    }

    fn edge_between(a: &App, id: hd::Id, p: P3, q: P3) -> u32 {
        let g = grips(a, id);
        let at = |x: P3| {
            g.points
                .iter()
                .position(|v| (0..3).all(|i| (v[i] - x[i]).abs() < 1e-9))
                .unwrap()
        };
        let (i, j) = (at(p), at(q));
        g.edges
            .iter()
            .position(|e| *e == [i, j] || *e == [j, i])
            .unwrap() as u32
    }

    /// #1726: the box's y = 0 side folded 10 degrees about its bottom edge, one Undo step:
    /// six planes, airtight, the volume of the added wedge; Esc and a curved face record
    /// nothing; Copy=Yes keeps the box.
    #[test]
    fn fold_face_box_side_ten_degrees_in_one_undo() {
        let (mut a, id) = with(0);
        let undos = doc(&a).undo_count();
        typed(&mut a, "FoldFace\n");
        assert_eq!(a.prompt(), "Select planar face to fold:");
        let side = face_where(&a, id, 1, 0.0);
        a.exc_pick_face(id, side + 1);
        assert!(a.face_pick_advance().is_some());
        assert_eq!(a.prompt(), "Select edge to fold the face about:");
        a.fold_edge_pick(edge_between(&a, id, [0.0; 3], [10.0, 0.0, 0.0]));
        assert_eq!(a.prompt(), "Folding angle <10> ( Copy=No ):");
        a.exc_cancel();
        assert_eq!(doc(&a).undo_count(), undos, "Esc records nothing");
        typed(&mut a, "FoldFace\n");
        a.exc_pick_face(id, side + 1);
        a.face_pick_advance();
        a.fold_edge_pick(edge_between(&a, id, [0.0; 3], [10.0, 0.0, 0.0]));
        typed(&mut a, "10\n");
        assert!(last(&a).contains("folded 10 degrees"), "{}", last(&a));
        let s = summary(&a, id);
        assert_eq!(s["airtight"], serde_json::json!(true));
        assert_eq!(s["face_types"], serde_json::json!({"PLANE": 6}));
        let wedge = 0.5 * 1000.0 * 10f64.to_radians().tan();
        assert!(
            (s["volume"].as_f64().unwrap() - 1000.0 - wedge).abs() < 1e-7,
            "{s:?}"
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        // Copy=Yes: the box stays and the folded copy is added.
        let n = doc(&a).objects().count();
        typed(&mut a, "FoldFace\n");
        let side = face_where(&a, id, 0, 10.0);
        a.exc_pick_face(id, side + 1);
        a.face_pick_advance();
        a.fold_edge_pick(edge_between(&a, id, [10.0, 10.0, 0.0], [10.0, 10.0, 10.0]));
        typed(&mut a, "Copy=Yes\n");
        assert_eq!(a.prompt(), "Folding angle <10> ( Copy=Yes ):");
        typed(&mut a, "-5\n");
        assert_eq!(doc(&a).objects().count(), n + 1, "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos + 2);
        let (mut c, cyl) = with(1);
        let undos = doc(&c).undo_count();
        typed(&mut c, "FoldFace\n");
        c.exc_pick_face(cyl, 1);
        c.face_pick_advance();
        c.fold_edge_pick(0);
        typed(&mut c, "10\n");
        assert!(
            last(&c).contains("not implemented yet: curved faces"),
            "{}",
            last(&c)
        );
        assert_eq!(doc(&c).undo_count(), undos);
    }

    /// #1723: SolidPtOn on the box gives its 8 vertices as grips; dragging the top corner up
    /// 1 along z is one Undo step that rebuilds its faces exactly (the top as a bilinear
    /// surface) and stays a closed solid. A cylinder is refused by name.
    #[test]
    fn solid_pt_on_box_corner_up_one() {
        let (mut a, id) = with(0);
        a.scene.selected = vec![0];
        typed(&mut a, "SolidPtOn\n");
        assert!(last(&a).contains("solid points on for 1"), "{}", last(&a));
        let pts = a.document_control_points(&id.0);
        assert_eq!(pts.len(), 8);
        assert_eq!(a.polygon_rows(&id.0, 8).len(), 12, "one row per edge");
        let k = pts.iter().position(|p| *p == [10.0, 10.0, 10.0]).unwrap();
        let undos = doc(&a).undo_count();
        a.sel_points = vec![(id.0, k)];
        let mut m = [0.0; 16];
        for i in 0..4 {
            m[i * 5] = 1.0;
        }
        m[11] = 1.0;
        assert_eq!(a.move_points(&m), Ok(1));
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let s = summary(&a, id);
        assert_eq!(s["airtight"], serde_json::json!(true), "{s:?}");
        assert_eq!(
            s["face_types"],
            serde_json::json!({"PLANE": 5, "BSPLINE": 1}),
            "{s:?}"
        );
        assert!(
            (s["volume"].as_f64().unwrap() - 1025.0).abs() < 1e-6,
            "{s:?}"
        );
        // The grips follow the edit, and Undo.
        assert!(a
            .document_control_points(&id.0)
            .contains(&[10.0, 10.0, 11.0]));
        typed(&mut a, "Undo\n");
        assert!(a
            .document_control_points(&id.0)
            .contains(&[10.0, 10.0, 10.0]));
        typed(&mut a, "PointsOff\n");
        assert!(a.document_control_points(&id.0).is_empty());
        let (mut c, _) = with(1);
        c.scene.selected = vec![0];
        typed(&mut c, "SolidPtOn\n");
        assert!(
            last(&c).contains("not implemented yet: solid points of curved faces"),
            "{}",
            last(&c)
        );
        assert!(c.points_on.is_empty());
    }

    /// RefitTrim (DERIVED from its help): on the flat patch trimmed across its full V range
    /// the picked trim becomes an untrimmed edge in one Undo step, the area of the kept side
    /// exact (8 (1 - 0.35)); the patch's own boundary edges and a polysurface are refused
    /// by name and record nothing.
    #[test]
    fn refit_trim_edge_becomes_untrimmed_in_one_undo() {
        let (mut a, id) = with(6);
        let undos = doc(&a).undo_count();
        typed(&mut a, "RefitTrim\n");
        assert_eq!(
            a.prompt(),
            "Select trimmed edge to refit ( Degree=Default Tolerance=0.01 ):"
        );
        typed(&mut a, "Degree=4\n");
        assert_eq!(
            a.prompt(),
            "Select trimmed edge to refit ( Degree=4 Tolerance=0.01 ):"
        );
        typed(&mut a, "EditKnots\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        let mut said = Vec::new();
        for e in 0..4 {
            if a.exc.is_none() {
                typed(&mut a, "RefitTrim\n");
                typed(&mut a, "Degree=4\n");
            }
            a.refit_edge_pick(id, e);
            said.push(last(&a));
        }
        let made: Vec<&String> = said
            .iter()
            .filter(|s| s.contains("now untrimmed"))
            .collect();
        assert_eq!(made.len(), 1, "{said:?}");
        assert!(
            made[0].contains("degree 4 in the fitting direction"),
            "{}",
            made[0]
        );
        let area: f64 = made[0].rsplit("area ").next().unwrap().parse().unwrap();
        assert!((area - 5.2).abs() < 1e-6, "{area}");
        let refused = said
            .iter()
            .filter(|s| s.contains("nothing to refit"))
            .count();
        assert_eq!(refused, 3, "{said:?}");
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let s = summary(&a, id);
        assert_eq!(s["face_types"], serde_json::json!({"BSPLINE": 1}), "{s:?}");
        let (mut c, cyl) = with(1);
        let undos = doc(&c).undo_count();
        typed(&mut c, "RefitTrim\n");
        c.refit_edge_pick(cyl, 0);
        assert!(last(&c).contains("single trimmed surface"), "{}", last(&c));
        assert_eq!(doc(&c).undo_count(), undos);
    }
}
