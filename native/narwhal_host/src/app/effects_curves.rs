// SPDX-License-Identifier: GPL-3.0-or-later
//! Document effects of command_core's curve commands: Fillet and Chamfer between two
//! curves, and ArcBlend's two-arc blend.
//! command_core owns the steps, options, refusals and the exact solvers; the host
//! applies the exact output (new NURBS curves, or exact sub-curves of the fed curve) as ONE
//! Undo record. A result the native host cannot hold yet (a joined curve of several
//! segments) is refused by name and changes nothing.
use super::App;
use crate::commands::Effect;
use crate::document::{Geometry, NurbsCurve};
use narwhal_command_core::curve_output::OutputCurve;
use narwhal_command_core::evaluate_uv_pt::{EvaluateUvPtOptions, EvaluateUvPtRequest};
use narwhal_command_core::{arc_blend, fillet, offset, split, trim};
use narwhal_host_document as hd;
use narwhal_pure_core::curve_join::{assemble, Member};
use narwhal_pure_core::curve_offset::Nc;
use narwhal_pure_core::nurbs_record::SurfaceRecord;
use std::sync::Arc;

/// Whether [`App::curve_effect`] applies `effect`.
pub(super) fn handles(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::Corner { .. }
            | Effect::Join(_)
            | Effect::Offset(_)
            | Effect::Split(_)
            | Effect::Trim(_)
            | Effect::Divide(_)
            | Effect::Extend(_)
            | Effect::ArcBlend(_)
            | Effect::ConvertToSingleSpans(_)
            | Effect::MakeNonPeriodic(_)
            | Effect::MakeUniform(_)
            | Effect::MakePeriodic(_)
            | Effect::Rigid { .. }
            | Effect::MarkCurvature { .. }
            | Effect::EvaluateUVPt(_)
    )
}

/// An output curve's exact NURBS form as a document curve.
fn curve_of(c: &OutputCurve) -> Result<Geometry, String> {
    let d = c.data.as_ref().ok_or("an output curve without data")?;
    Ok(Geometry::Curve(NurbsCurve {
        order: d.degree + 1,
        knots: d.knots.clone(),
        cvs: d.cvs.clone(),
        rational: d.rational,
    }))
}

/// CloseCrv: (input name, curve, its end, its start, its layer).
pub(super) type CloseSegment = (String, NurbsCurve, [f64; 3], [f64; 3], Option<hd::Id>);

/// A new object for one Undo record: what the display draws, and its exact archive
/// (a curve's own NURBS, or a polycurve of exact segments).
pub(super) struct Made {
    shown: Geometry,
    archive: Arc<[u8]>,
}

impl Made {
    /// A joined chain ([`join_all`]) as a new object.
    pub(super) fn from_joined((shown, archive): Joined) -> Self {
        Made { shown, archive }
    }

    /// What is drawn and the exact archive (MeshToNURB tags the archive).
    pub(super) fn parts(self) -> (Geometry, Arc<[u8]>) {
        (self.shown, self.archive)
    }
}

pub(super) fn nurbs(c: &NurbsCurve) -> Result<Made, String> {
    let shown = Geometry::Curve(c.clone());
    let archive = crate::authority::encode(&shown)?;
    Ok(Made { shown, archive })
}

/// A brep of joined faces as a new object, from its description
/// (`hd::build::brep_from_description`).
pub(super) fn brep_made(description: &str) -> Result<Made, String> {
    let archive = hd::build::brep_from_description(description)
        .map_err(|e| e.message().trim().to_string())?;
    let display = hd::display::decode(&archive).map_err(|e| e.message().to_string())?;
    let shown = crate::authority::from_display(display).ok_or("a brep that does not display")?;
    Ok(Made { shown, archive })
}

/// An untrimmed surface as a new object.
pub(super) fn surface_made(surface: crate::document::NurbsSurface) -> Result<Made, String> {
    let face = crate::document::Face {
        surface,
        planar: false,
        outer_loop: Vec::new(),
        inner_loops: Vec::new(),
        uv_loops: Vec::new(),
    };
    let shown = Geometry::Brep {
        faces: vec![face],
        edges: Vec::new(),
    };
    let archive = crate::authority::encode(&shown)?;
    Ok(Made { shown, archive })
}

/// One curve, or ONE polycurve of `parts` in order (each segment kept exact).
pub(super) fn joined(parts: &[NurbsCurve]) -> Result<Made, String> {
    match parts {
        [] => Err("no curve to make".into()),
        [c] => nurbs(c),
        _ => {
            let segments = parts
                .iter()
                .map(|c| crate::authority::encode(&Geometry::Curve(c.clone())))
                .collect::<Result<Vec<_>, _>>()?;
            let refs: Vec<&[u8]> = segments.iter().map(|a| &a[..]).collect();
            let archive = hd::build::poly_curve(&refs).map_err(|e| e.message().to_string())?;
            let shown = match hd::display::decode(&archive).map_err(|e| e.message().to_string())? {
                hd::display::DisplayGeometry::Curve(c) => Geometry::Curve(NurbsCurve {
                    order: c.order,
                    knots: c.knots,
                    cvs: c.cvs,
                    rational: c.rational,
                }),
                _ => return Err("a polycurve that does not display as a curve".into()),
            };
            Ok(Made { shown, archive })
        }
    }
}

fn data_of(c: &OutputCurve) -> Result<NurbsCurve, String> {
    let Geometry::Curve(n) = curve_of(c)? else {
        unreachable!()
    };
    Ok(n)
}

/// One group's object: its single curve, or one polycurve of its pieces in order (the
/// app's `_TwoCurveCmd._native_apply`).
fn group(curves: &[OutputCurve], group: u32, what: &str) -> Result<Made, String> {
    let parts = curves
        .iter()
        .filter(|c| c.group == group)
        .map(data_of)
        .collect::<Result<Vec<_>, _>>()?;
    if parts.is_empty() {
        return Err(format!(
            "{what}: command_core gave no curve for a changed input"
        ));
    }
    joined(&parts).map_err(|e| format!("{what}: the pieces could not be joined ({e})"))
}

pub(super) fn nc_of(c: &NurbsCurve) -> Nc {
    Nc {
        kind: narwhal_pure_core::curve_offset::KIND_NURBS,
        degree: c.order - 1,
        rational: c.rational,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
    }
}

pub(super) fn curve_of_nc(c: &Nc) -> NurbsCurve {
    NurbsCurve {
        order: c.degree + 1,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
        rational: c.rational,
    }
}

/// The exact sub-curve of `c` over `[a, b]` (pure_core `nurbs_trim`). Shared with
/// CurveThroughPolyline's SubCrv (the temporary shortening).
pub(super) fn cut(c: &NurbsCurve, a: f64, b: f64) -> Result<NurbsCurve, String> {
    let (knots, cvs) =
        narwhal_pure_core::nurbs_trim::trimmed(c.order, c.rational, &c.knots, &c.cvs, a, b)
            .ok_or("planned interval could not be cut")?;
    Ok(NurbsCurve {
        order: c.order,
        knots,
        cvs,
        rational: c.rational,
    })
}

fn segment_distance(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let w = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let dd = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    let t = if dd > 0.0 {
        ((w[0] * d[0] + w[1] * d[1] + w[2] * d[2]) / dd).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (0..3)
        .map(|k| (w[k] - t * d[k]).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// A clamped curve's end points (its first and last control points).
fn ends(c: &NurbsCurve) -> ([f64; 3], [f64; 3]) {
    let p = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    let n = c.cvs.len();
    (p(&c.cvs[..4]), p(&c.cvs[n - 4..]))
}

/// Join's chains (pure_core `joinchain`): per chain its members (index, reversed).
pub(super) fn chains(curves: &[NurbsCurve], tol: f64) -> Result<Vec<Vec<(usize, bool)>>, String> {
    let n = curves.len();
    let (mut starts, mut stops) = (Vec::with_capacity(3 * n), Vec::with_capacity(3 * n));
    for c in curves {
        let (a, b) = ends(c);
        starts.extend(a);
        stops.extend(b);
    }
    let (mut off, mut len, mut closed) = (vec![0i64; n], vec![0i64; n], vec![0u8; n]);
    let mut xyz = [
        vec![0f64; n],
        vec![0f64; n],
        vec![0f64; n],
        vec![0f64; n],
        vec![0f64; n],
        vec![0f64; n],
    ];
    let (mut seg, mut rev) = (vec![0i64; n], vec![0u8; n]);
    let (mut nc, mut nm) = (0i64, 0i64);
    let [sx, sy, sz, ex, ey, ez] = &mut xyz;
    // SAFETY: every buffer holds `n` elements and starts/stops `3 n`, as the ABI requires.
    let rc = unsafe {
        narwhal_pure_core::joinchain::joinchain_packed(
            n as i64,
            starts.as_ptr(),
            stops.as_ptr(),
            tol,
            off.as_mut_ptr(),
            len.as_mut_ptr(),
            closed.as_mut_ptr(),
            sx.as_mut_ptr(),
            sy.as_mut_ptr(),
            sz.as_mut_ptr(),
            ex.as_mut_ptr(),
            ey.as_mut_ptr(),
            ez.as_mut_ptr(),
            seg.as_mut_ptr(),
            rev.as_mut_ptr(),
            &mut nc,
            &mut nm,
        )
    };
    if rc != 0 {
        return Err(format!("Join: chaining failed ({rc})"));
    }
    Ok((0..nc as usize)
        .map(|k| {
            let (o, l) = (off[k] as usize, len[k] as usize);
            (o..o + l).map(|m| (seg[m] as usize, rev[m] != 0)).collect()
        })
        .collect())
}

/// A joined chain: its geometry and exact polycurve archive.
pub(super) type Joined = (Geometry, Arc<[u8]>);

/// `bridge.join_curves` asked for ONE result: `curves` joined exactly end to end within
/// `tol` (each segment kept exact, a polycurve archive), or `None` when they do not all
/// form one chain. BlendCrv's Join=Yes.
pub(super) fn join_all(curves: &[NurbsCurve], tol: f64) -> Result<Option<Joined>, String> {
    let all = chains(curves, tol)?;
    let [one] = all.as_slice() else {
        return Ok(None);
    };
    if one.len() != curves.len() {
        return Ok(None);
    }
    let members: Vec<Member> = one
        .iter()
        .map(|&(k, reverse)| Member {
            segments: vec![nc_of(&curves[k])],
            reverse,
        })
        .collect();
    let Some(object) = assemble(&members, tol) else {
        return Ok(None);
    };
    let parts: Vec<NurbsCurve> = object.iter().map(curve_of_nc).collect();
    let m = joined(&parts)?;
    Ok(Some((m.shown, m.archive)))
}

/// `curves` joined end to end within `tol` into every chain they form (pure_core
/// `joinchain`), each chain ONE exact curve or polycurve; an unjoined curve stays itself.
/// DupBorder's borders.
pub(super) fn join_chains(curves: &[NurbsCurve], tol: f64) -> Result<Vec<Made>, String> {
    let mut made = Vec::new();
    for chain in chains(curves, tol)? {
        let members: Vec<Member> = chain
            .iter()
            .map(|&(k, reverse)| Member {
                segments: vec![nc_of(&curves[k])],
                reverse,
            })
            .collect();
        let object = assemble(&members, tol)
            .ok_or("the border edges could not be joined exactly; nothing changed")?;
        let parts: Vec<NurbsCurve> = object.iter().map(curve_of_nc).collect();
        made.push(joined(&parts)?);
    }
    Ok(made)
}

/// The display name of a document id (as `Object::id_string`).
fn name_of(id: hd::Id) -> String {
    crate::document::Object {
        id: id.0,
        color: [0; 4],
        geometry: Geometry::Point([0.0; 3]),
    }
    .id_string()
}

/// EvaluateUVPt's report from an exact face's (u, v) and surface domain; `None` on a
/// degenerate domain.
fn exact_uv_report(
    f: &crate::exact::FaceUv,
    options: EvaluateUvPtOptions,
) -> Option<narwhal_command_core::evaluate_uv_pt::EvaluateUvPtReport> {
    let [u0, u1, v0, v1] = f.domain;
    if !(u1 - u0 > 0.0 && v1 - v0 > 0.0) {
        return None;
    }
    let result = narwhal_pure_core::evaluate_uv_pt::EvaluateUvPtResult {
        u: f.uv[0],
        v: f.uv[1],
        u_norm: (f.uv[0] - u0) / (u1 - u0),
        v_norm: (f.uv[1] - v0) / (v1 - v0),
        u_domain: [u0, u1],
        v_domain: [v0, v1],
        point: f.point,
        distance: f.distance,
        on_edge: false,
    };
    Some(narwhal_command_core::evaluate_uv_pt::EvaluateUvPtReport {
        message: narwhal_pure_core::evaluate_uv_pt::format_uv_report(&result, options.normalized),
        result,
        create_point: options.create_point,
        normalized: options.normalized,
    })
}

impl App {
    /// The document id of display object `name`.
    fn id_named(&self, name: &str) -> Result<hd::Id, String> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .map(|o| hd::Id(o.id))
            .ok_or_else(|| format!("no object {name}"))
    }

    /// One authority transaction (ONE Undo record): `remove` deleted, `made` added on
    /// `layer` (the current layer when `None`) and `extra` (exact objects built by
    /// host_document) added as they are. Returns the new names in order; nothing changes on
    /// failure.
    pub(super) fn commit_exact(
        &mut self,
        label: &str,
        remove: &[String],
        made: Vec<Made>,
        layer: Option<hd::Id>,
        extra: Vec<hd::Object>,
    ) -> Result<Vec<String>, String> {
        self.commit_exact_grouped(label, remove, made, layer, extra, false)
            .map(|(names, _)| names)
    }

    /// `curve` added on `layer` and `remove` deleted, as ONE Undo record named `label`.
    /// Returns the new object's name.
    pub(super) fn add_curve_exact(
        &mut self,
        label: &str,
        remove: &[String],
        curve: NurbsCurve,
        layer: Option<hd::Id>,
    ) -> Result<String, String> {
        self.commit_exact(label, remove, vec![nurbs(&curve)?], layer, Vec::new())
            .map(|mut names| names.remove(0))
    }

    /// [`Self::commit_exact`]; with `group`, every new object joins ONE new group (named
    /// as Group does) in the same Undo record. Returns the names and the group's name.
    fn commit_exact_grouped(
        &mut self,
        label: &str,
        remove: &[String],
        made: Vec<Made>,
        layer: Option<hd::Id>,
        extra: Vec<hd::Object>,
        group: bool,
    ) -> Result<(Vec<String>, Option<String>), String> {
        let made = made.into_iter().map(|m| (m, None)).collect();
        self.commit_exact_layered_grouped(label, remove, made, layer, extra, group)
    }

    /// [`Self::commit_exact`] with a layer per new object (a `None` entry uses `layer`,
    /// or the current layer when that is `None` too), still ONE Undo record.
    pub(super) fn commit_exact_layered(
        &mut self,
        label: &str,
        remove: &[String],
        made: Vec<(Made, Option<hd::Id>)>,
    ) -> Result<Vec<String>, String> {
        self.commit_exact_layered_grouped(label, remove, made, None, Vec::new(), false)
            .map(|(names, _)| names)
    }

    fn commit_exact_layered_grouped(
        &mut self,
        label: &str,
        remove: &[String],
        made: Vec<(Made, Option<hd::Id>)>,
        layer: Option<hd::Id>,
        extra: Vec<hd::Object>,
        group: bool,
    ) -> Result<(Vec<String>, Option<String>), String> {
        let remove = remove
            .iter()
            .map(|n| self.id_named(n))
            .collect::<Result<Vec<_>, _>>()?;
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let layer = match layer {
            Some(l) => l,
            None => a.layer()?,
        };
        let mut objects = Vec::new();
        for (m, own_layer) in made {
            objects.push(
                a.doc
                    .new_object(m.archive, own_layer.unwrap_or(layer))
                    .map_err(|e| e.message().to_string())?,
            );
        }
        objects.extend(extra);
        let names: Vec<String> = objects.iter().map(|o| name_of(o.id)).collect();
        let group_name = group.then(|| {
            let taken: Vec<String> = a
                .doc
                .groups()
                .iter()
                .map(|g| g.name.to_lowercase())
                .collect();
            (1..)
                .map(|n| format!("Group{n:02}"))
                .find(|n| !taken.contains(&n.to_lowercase()))
                .expect("unbounded")
        });
        let mut tx = a.doc.begin(label);
        let done = (|| {
            let g = match &group_name {
                Some(n) => Some(tx.add_group(n)?),
                None => None,
            };
            for id in remove {
                tx.delete_object(id)?;
            }
            for mut o in objects {
                if let Some(g) = g {
                    o.attributes.groups.push(g);
                }
                tx.add_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok((names, group_name))
    }

    /// Scale Rigid: each object moves (or a copy moves) by `m`'s image of its TIGHT
    /// bounding-box centre minus that centre, measured by OCCT on its exact shape; its shape
    /// and size never change. ONE Undo record. APPLIED: the count (moved) or the copies'
    /// names (copied).
    fn rigid(
        &mut self,
        names: &[String],
        m: &[f64; 16],
        copy: bool,
    ) -> Result<(String, bool), String> {
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("no document: edits need the native document")?;
        let mut moves = Vec::new();
        for n in names {
            let id = self.id_named(n)?;
            let b = a
                .doc
                .exact_bounds(id)
                .map_err(|e| format!("Scale Rigid: {n}: {}", e.message()))?;
            let c = [
                0.5 * (b[0] + b[3]),
                0.5 * (b[1] + b[4]),
                0.5 * (b[2] + b[5]),
            ];
            // column-major 4x4 (crate::geom::from_columns)
            let image = |k: usize| m[k] * c[0] + m[4 + k] * c[1] + m[8 + k] * c[2] + m[12 + k];
            let v = [image(0) - c[0], image(1) - c[1], image(2) - c[2]];
            // row-major 4x4 (host_document transformed_object)
            let mut t = [0.0; 16];
            t[0] = 1.0;
            t[5] = 1.0;
            t[10] = 1.0;
            t[15] = 1.0;
            t[3] = v[0];
            t[7] = v[1];
            t[11] = v[2];
            let mut o = a
                .doc
                .transformed_object(id, &t)
                .map_err(|e| format!("Scale Rigid: {n}: {}", e.message()))?;
            if copy {
                o.id = a
                    .doc
                    .duplicate_object(id)
                    .map_err(|e| e.message().to_string())?
                    .id;
            }
            moves.push((o, t));
        }
        let made: Vec<String> = moves.iter().map(|(o, _)| name_of(o.id)).collect();
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let mut tx = a.doc.begin(if copy { "Scale Copy" } else { "Scale" });
        let done = (|| {
            for (o, t) in moves {
                if copy {
                    tx.add_object(o)?;
                } else {
                    let id = o.id;
                    tx.replace_object(o)?;
                    tx.object_moved(id, &t)?;
                }
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(if copy {
            (made.join("\n"), !made.is_empty())
        } else {
            (made.len().to_string(), !made.is_empty())
        })
    }

    /// Extend: each output curve enters as command_core says -- `NEW` a new curve,
    /// `MERGE` one longer curve replacing its source, `JOINED` the segments of one
    /// polycurve per extended curve (a `SOURCE` segment is the source curve itself, exact),
    /// replacing its source -- all in ONE Undo record. APPLIED: one name per extended curve.
    fn extend(
        &mut self,
        r: narwhal_command_core::extend::ExtendRequest,
    ) -> Result<(String, bool), String> {
        use narwhal_command_core::curve_output::{FLAG_SOURCE, JOIN_JOINED};
        let mut made: Vec<Made> = Vec::new();
        // the made object for each extended curve (its first output curve)
        let mut owner: Vec<Option<usize>> = vec![None; r.extended.len()];
        let mut segments: Vec<Vec<NurbsCurve>> = vec![Vec::new(); r.extended.len()];
        for c in &r.curves {
            let g = c.group as usize;
            let src = r
                .extended
                .get(g)
                .ok_or("an output curve of no extended curve")?;
            let curve = if c.flags & FLAG_SOURCE != 0 {
                self.curve_named(&src.name)?.0
            } else {
                let Geometry::Curve(k) = curve_of(c)? else {
                    unreachable!()
                };
                k
            };
            if c.join == JOIN_JOINED {
                segments[g].push(curve);
            } else {
                owner[g].get_or_insert(made.len());
                made.push(nurbs(&curve)?);
            }
        }
        for (g, parts) in segments.iter().enumerate() {
            if !parts.is_empty() {
                owner[g].get_or_insert(made.len());
                made.push(joined(parts)?);
            }
        }
        let remove: Vec<String> = r
            .extended
            .iter()
            .filter(|e| e.replace)
            .map(|e| e.name.clone())
            .collect();
        let names = self.commit_exact("Extend", &remove, made, None, Vec::new())?;
        let lines: Vec<String> = owner
            .iter()
            .map(|k| k.map_or_else(String::new, |k| names[k].clone()))
            .collect();
        Ok((lines.join("\n"), true))
    }

    /// Divide: points (Split=No) or the curve's exact pieces (Split=Yes; the shorter
    /// remainder dropped when asked), plus the end marks, optionally grouped (GroupOutput),
    /// as ONE Undo record. APPLIED text: `"<pieces> [group]"`.
    fn divide(
        &mut self,
        r: narwhal_command_core::divide::DivideRequest,
    ) -> Result<(String, bool), String> {
        let point = |p: [f64; 3]| -> Result<Made, String> {
            let shown = Geometry::Point(p);
            let archive = crate::authority::encode(&shown)?;
            Ok(Made { shown, archive })
        };
        let mut made = Vec::new();
        let mut remove = Vec::new();
        let mut pieces = 0;
        for plan in &r.plans {
            if r.split {
                let (_, lo, hi) = self.curve_named(&plan.name)?;
                let mut at = vec![lo];
                at.extend(
                    plan.items
                        .iter()
                        .map(|p| p[0])
                        .filter(|&t| t > lo && t < hi),
                );
                at.push(hi);
                let mut rows: Vec<[f64; 3]> = at.windows(2).map(|w| [w[0], w[1], 0.0]).collect();
                if plan.delete_last && rows.len() > 1 {
                    // Measured from the picked end, the remainder is the first piece.
                    if plan.remainder_first {
                        rows.remove(0);
                    } else {
                        rows.pop();
                    }
                }
                let cut = self.split_curve(&plan.name, &rows)?;
                pieces += cut.len();
                made.extend(cut);
                remove.push(plan.name.clone());
            } else {
                for p in &plan.items {
                    made.push(point(*p)?);
                }
            }
            for p in &plan.marks {
                made.push(point(*p)?);
            }
        }
        if made.is_empty() {
            return Ok(("0".into(), false));
        }
        let (_, group) =
            self.commit_exact_grouped("Divide", &remove, made, None, Vec::new(), r.group)?;
        Ok((
            match group {
                Some(g) => format!("{pieces} {g}"),
                None => pieces.to_string(),
            },
            true,
        ))
    }

    /// Applies a curve command's effect as one Undo record; refusals change nothing.
    pub(super) fn curve_effect(&mut self, effect: Effect) -> Result<(String, bool), String> {
        match effect {
            Effect::Corner { chamfer, request } => self.corner(chamfer, request),
            Effect::ArcBlend(request) => self.arc_blend(request),
            Effect::ConvertToSingleSpans(request) => self.convert_to_single_spans(request),
            Effect::MakeNonPeriodic(request) => self.make_nonperiodic(request),
            Effect::MakeUniform(request) => self.make_uniform(request),
            Effect::MakePeriodic(request) => self.make_periodic(request),
            Effect::Join(names) => self.join(names),
            Effect::Offset(request) => self.offset(request),
            Effect::Split(request) => self.split(request),
            Effect::Divide(request) => self.divide(request),
            Effect::Extend(request) => self.extend(request),
            Effect::Rigid { names, m, copy } => self.rigid(&names, &m, copy),
            Effect::EvaluateUVPt(request) => self.evaluate_uv_pt(request),
            Effect::Trim(request) => self.trim(request),
            Effect::MarkCurvature {
                point,
                circles,
                report,
            } => {
                // The point and each exact curvature circle, as one Undo record.
                let mut made = vec![Geometry::Point(point)];
                made.extend(circles.iter().map(|c| {
                    Geometry::Curve(crate::geom::circle(c.center, c.radius, c.x_axis, c.y_axis))
                }));
                self.history
                    .add_all(&mut self.scene.doc, made, crate::edit::DEFAULT_COLOR)?;
                Ok((report, true))
            }
            _ => Err("not a curve effect".into()),
        }
    }

    /// The exact NURBS record of a document surface: homogeneous CVs kept when it is
    /// rational, weights dropped otherwise.
    pub(super) fn surface_record(s: &crate::document::NurbsSurface) -> SurfaceRecord {
        SurfaceRecord {
            rational: s.rational,
            order: s.order,
            count: s.count,
            knots: [s.knots[0].clone(), s.knots[1].clone()],
            cvs: if s.rational {
                s.cvs.clone()
            } else {
                s.cvs
                    .chunks_exact(4)
                    .flat_map(|h| [h[0], h[1], h[2]])
                    .collect()
            },
        }
    }

    /// Whether a surface closes in u and v (its first and last CV rows coincide).
    fn surface_closed(s: &crate::document::NurbsSurface) -> (bool, bool) {
        let [nu, nv] = s.count;
        let at = |i: usize, j: usize| {
            let h = &s.cvs[(i * nv + j) * 4..][..4];
            [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
        };
        let same = |p: [f64; 3], q: [f64; 3]| (0..3).all(|k| (p[k] - q[k]).abs() <= 1e-12);
        (
            (0..nv).all(|j| same(at(0, j), at(nu - 1, j))),
            (0..nu).all(|i| same(at(i, 0), at(i, nv - 1))),
        )
    }

    /// EvaluateUVPt: the exact `(u, v)` of the picked point on the nearest face of the
    /// named surface or polysurface (its untrimmed underlying surface: trims do not
    /// change the parameters), reported by `pure_core`. With CreatePoint=Yes a point at
    /// the evaluated location is added as ONE Undo record.
    fn evaluate_uv_pt(&mut self, req: EvaluateUvPtRequest) -> Result<(String, bool), String> {
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == req.target_name)
            .ok_or_else(|| format!("EvaluateUVPt: no object {}", req.target_name))?;
        let options = EvaluateUvPtOptions {
            create_point: req.create_point,
            normalized: req.normalized,
        };
        // Reference help: any surface, and a polysurface's face at the pick. An exact
        // shape is evaluated on its nearest OCCT face's own surface.
        if matches!(o.geometry, Geometry::Solid(_)) {
            let id = hd::Id(o.id);
            let bytes = self
                .exact_shape(id)
                .map_err(|e| format!("EvaluateUVPt: {}: {e}", req.target_name))?;
            let report = crate::exact::nearest_face_uv(&bytes, req.point)?
                .and_then(|f| exact_uv_report(&f, options))
                .ok_or_else(|| {
                    format!(
                        "EvaluateUVPt: {}: the point could not be evaluated on its surface",
                        req.target_name
                    )
                })?;
            return self.finish_uv_pt(report);
        }
        let Geometry::Brep { faces, .. } = &o.geometry else {
            return Err(format!(
                "EvaluateUVPt: {} is not a surface or polysurface",
                req.target_name
            ));
        };
        let tol = self
            .history
            .authority
            .as_ref()
            .map_or(crate::commands::DOCUMENT_TOLERANCE, |a| a.doc.units().1);
        let mut best: Option<narwhal_command_core::evaluate_uv_pt::EvaluateUvPtReport> = None;
        for f in faces {
            let srf = Self::surface_record(&f.surface);
            let (closed_u, closed_v) = Self::surface_closed(&f.surface);
            if let Ok(report) = narwhal_command_core::evaluate_uv_pt::evaluate_nurbs_uv(
                &srf, closed_u, closed_v, req.point, options, tol,
            ) {
                if best
                    .as_ref()
                    .is_none_or(|b| report.result.distance < b.result.distance)
                {
                    best = Some(report);
                }
            }
        }
        let report = best.ok_or_else(|| {
            format!(
                "EvaluateUVPt: {}: the point could not be evaluated on its surface",
                req.target_name
            )
        })?;
        self.finish_uv_pt(report)
    }

    /// EvaluateUVPt's report, adding the evaluated point (one Undo step) on CreatePoint=Yes.
    fn finish_uv_pt(
        &mut self,
        report: narwhal_command_core::evaluate_uv_pt::EvaluateUvPtReport,
    ) -> Result<(String, bool), String> {
        if report.create_point {
            self.history
                .add(&mut self.scene.doc, Geometry::Point(report.result.point))?;
            Ok((report.message, true))
        } else {
            Ok((report.message, false))
        }
    }

    /// Removes `remove` and adds `made` (each with its exact archive) as ONE Undo record.
    fn publish(
        &mut self,
        remove: &[String],
        made: Vec<Made>,
        color: [u8; 4],
    ) -> Result<Vec<String>, String> {
        let (shown, archives): (Vec<_>, Vec<_>) =
            made.into_iter().map(|m| (m.shown, m.archive)).unzip();
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let out = self
            .history
            .replace(&mut self.scene.doc, remove, shown, color);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        out
    }

    /// Join: the named curves end to end within the document tolerance, each chain of two
    /// or more becoming ONE curve (a polyline when every member is straight, else a
    /// polycurve of the exact segments), in one Undo record. Anything that is not a curve
    /// is refused by name and nothing changes.
    fn join(&mut self, names: Vec<String>) -> Result<(String, bool), String> {
        self.join_as(names, "Join", false)
    }

    /// [`Self::join`] as `cmd`; `keep` (JoinCopy) adds the joined results and deletes
    /// no input ("Joined copies of ...", Python JoinCopyCmd).
    pub(super) fn join_as(
        &mut self,
        names: Vec<String>,
        cmd: &str,
        keep: bool,
    ) -> Result<(String, bool), String> {
        let tol = self
            .history
            .authority
            .as_ref()
            .map_or(0.001, |a| a.doc.units().1);
        let mut curves = Vec::new();
        let mut curve_names = Vec::new();
        let mut breps = Vec::new();
        for name in &names {
            let o = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| &o.id_string() == name)
                .ok_or_else(|| format!("{cmd}: no object {name}"))?;
            match &o.geometry {
                Geometry::Curve(c) => {
                    curves.push(c.clone());
                    curve_names.push(name.clone());
                }
                Geometry::Brep { .. } | Geometry::Solid(_) => breps.push(hd::Id(o.id)),
                _ => return Err(format!("{cmd}: {name} is not a curve or surface")),
            }
        }
        // Surfaces: OCCT's exact sewing within twice the document tolerance (the app's
        // policy); a refusal keeps every input, curves included.
        let mut remove = Vec::new();
        let mut surfaces = Vec::new();
        let mut joined_count = 0;
        if breps.len() >= 2 {
            let a = self
                .history
                .authority
                .as_ref()
                .ok_or("no document: edits need the native document")?;
            for (members, object) in a
                .doc
                .join_surfaces(&breps, 2.0 * tol)
                .map_err(|e| format!("{cmd}: {}; all inputs kept", e.message()))?
            {
                joined_count += members.len();
                remove.extend(members.into_iter().map(name_of));
                surfaces.push(object);
            }
        }
        let surface_count = joined_count;
        let mut made = Vec::new();
        for chain in chains(&curves, tol)? {
            if chain.len() < 2 {
                continue;
            }
            let members: Vec<Member> = chain
                .iter()
                .map(|&(k, reverse)| Member {
                    segments: vec![nc_of(&curves[k])],
                    reverse,
                })
                .collect();
            let object = assemble(&members, tol).ok_or(format!(
                "{cmd}: the curves could not be joined exactly; nothing changed"
            ))?;
            let parts: Vec<NurbsCurve> = object.iter().map(curve_of_nc).collect();
            made.push(joined(&parts)?);
            joined_count += chain.len();
            remove.extend(chain.iter().map(|&(k, _)| curve_names[k].clone()));
        }
        if made.is_empty() && surfaces.is_empty() {
            return Err(format!(
                "{cmd}: those objects do not touch end-to-end (within {tol})"
            ));
        }
        let n = made.len() + surfaces.len();
        if keep {
            remove.clear();
        }
        let new = self.commit_exact(cmd, &remove, made, None, surfaces)?;
        let verb = if keep { "Joined copies of" } else { "Joined" };
        let noun = if surface_count == 0 {
            "curves"
        } else {
            "objects"
        };
        Ok((
            format!("{verb} {joined_count} {noun} into {n}: {}", new.join("; ")),
            true,
        ))
    }

    /// CloseCrv's ONE Undo record: each `moved` curve replaced in place (same object),
    /// and each `segments` curve joined exactly with a line from its end to its start,
    /// the input replaced by the closed result (`Curve<n>`, on the input's layer).
    /// Returns how many segments closed.
    pub(super) fn close_with_segments(
        &mut self,
        moved: &[(String, NurbsCurve)],
        segments: &[CloseSegment],
        tol: f64,
    ) -> Result<usize, String> {
        let mut replaced = Vec::new();
        for (name, c) in moved {
            replaced.push((self.id_named(name)?, nurbs(c)?.archive));
        }
        let mut made = Vec::new();
        for (name, c, end, start, layer) in segments {
            let members = [
                Member {
                    segments: vec![nc_of(c)],
                    reverse: false,
                },
                Member {
                    segments: vec![nc_of(&crate::edit::line_curve(*end, *start))],
                    reverse: false,
                },
            ];
            let Some(object) = assemble(&members, tol) else {
                continue;
            };
            let parts: Vec<NurbsCurve> = object.iter().map(curve_of_nc).collect();
            made.push((self.id_named(name)?, joined(&parts)?.archive, *layer));
        }
        let closed = made.len();
        let names: Vec<String> = made
            .iter()
            .map(|_| self.history.next_name("Curve"))
            .collect();
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let current = a.layer()?;
        let mut swaps = Vec::new();
        for (id, archive) in replaced {
            let old = a
                .doc
                .object(id)
                .ok_or("CloseCrv: the curve vanished")?
                .clone();
            let mut o = a
                .doc
                .new_object(archive, old.attributes.layer)
                .map_err(|e| e.message().to_string())?;
            o.id = old.id;
            o.attributes = old.attributes.clone();
            let o = a
                .doc
                .with_geometry_user_text_of(o, &old)
                .map_err(|e| e.message().to_string())?;
            swaps.push(o);
        }
        let mut adds = Vec::new();
        for ((source, archive, layer), name) in made.into_iter().zip(names) {
            let mut o = a
                .doc
                .new_object(archive, layer.unwrap_or(current))
                .map_err(|e| e.message().to_string())?;
            o.attributes.name = name;
            adds.push((source, o));
        }
        let mut tx = a.doc.begin("CloseCrv");
        let done = (|| {
            for o in swaps {
                tx.replace_object(o)?;
            }
            for (source, o) in adds {
                tx.delete_object(source)?;
                tx.add_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(closed)
    }

    /// Offset: pure_core's exact offset of the named curve (each result object a curve,
    /// or one polycurve of its segments), added as one Undo record. APPLIED text as the
    /// app's `OffsetCmd.execute`: "Created <first>" plus pure_core's suffix.
    /// The exact offset curves (as pure_core returns them) for `r`: shared by the commit
    /// and the live preview so both draw the same curve.
    pub(super) fn offset_result(
        &self,
        r: &offset::OffsetRequest,
    ) -> Result<narwhal_pure_core::curve_offset::Run, String> {
        use narwhal_pure_core::curve_offset::{run, Options};
        use narwhal_pure_core::offset_corners as oc;
        let curve = match self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == r.name)
        {
            Some(o) => match &o.geometry {
                Geometry::Curve(c) => c.clone(),
                _ => return Err(format!("No curve named {:?}", r.name)),
            },
            None => return Err(format!("No curve named {:?}", r.name)),
        };
        // SubCrv: only the picked part, cut exactly; the curve itself is read, never changed.
        let curve = match r.part {
            Some([start, end]) => super::intersect::subcrv_span(&curve, start, end)
                .map_err(|e| format!("Offset: the picked span could not be cut ({e})"))?,
            None => curve,
        };
        // command_core's CORNERS order: Sharp, Round, Smooth, Chamfer.
        let corner = [
            oc::CORNER_SHARP,
            oc::CORNER_ROUND,
            oc::CORNER_SMOOTH,
            oc::CORNER_CHAMFER,
        ]
        .get(r.corner)
        .copied()
        .ok_or("Offset: unknown corner style")?;
        let options = Options {
            corner,
            cap: r.cap as u32,
            loose: r.flags & offset::OFFSET_LOOSE != 0,
            trim: r.flags & offset::OFFSET_TRIM != 0,
            tolerance: r.tolerance,
        };
        let normal = (r.flags & offset::OFFSET_IN_CPLANE != 0).then_some(r.normal);
        let result = run(
            &nc_of(&curve),
            r.distance,
            Some(r.side),
            r.flags & offset::OFFSET_BOTH_SIDES != 0,
            normal,
            &options,
        )?;
        Ok(result)
    }

    /// `Offset SubCrv`: checks the picked curve, then the part between the two places, as soon
    /// as each is known. A refusal says why, and the prompt asks for it again.
    pub(super) fn check_offset_part(&mut self) {
        let Some(wanted) = self.runner.offset_part_wanted() else {
            return;
        };
        let object = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == wanted.name);
        let refusal = match (object.map(|o| &o.geometry), wanted.part) {
            (Some(Geometry::Curve(c)), Some([start, end])) => {
                super::intersect::subcrv_span(c, start, end)
                    .err()
                    .map(|e| format!("Offset: the picked span could not be cut ({e})"))
            }
            (Some(Geometry::Curve(_)), None) => None,
            (Some(_), _) => {
                let label = match (object, &self.history.authority) {
                    (Some(o), Some(_)) => self.label_of(hd::Id(o.id)),
                    _ => wanted.name.clone(),
                };
                Some(format!(
                    "Offset: SubCrv needs a curve, and {label} is not one"
                ))
            }
            (None, _) => Some(format!("No curve named {:?}", wanted.name)),
        };
        for m in self.runner.answer_offset_part(refusal).messages {
            self.hud.cmd.message(m);
        }
    }

    /// MEASURED preview.preview_offset: the offset curve(s) a click at `cursor` would add,
    /// computed by the same exact offset as the commit (display only).
    pub(super) fn offset_preview(&self, cursor: crate::tess::P3) -> Option<Vec<NurbsCurve>> {
        let r = self.runner.offset_preview_request(cursor)?;
        let result = self.offset_result(&r).ok()?;
        Some(result.objects.iter().flatten().map(curve_of_nc).collect())
    }

    fn offset(&mut self, r: offset::OffsetRequest) -> Result<(String, bool), String> {
        let result = self.offset_result(&r)?;
        let made = result
            .objects
            .iter()
            .map(|o| joined(&o.iter().map(curve_of_nc).collect::<Vec<_>>()))
            .collect::<Result<Vec<_>, _>>()?;
        if made.is_empty() {
            return Err("Offset: no curve was made".into());
        }
        // OutputLayer=Input, or a Cap without an explicit OutputLayer: the input's layer.
        let input_layer = r.flags & offset::OFFSET_OUTPUT_LAYER_INPUT != 0
            || (r.cap != 0 && r.flags & offset::OFFSET_OUTPUT_LAYER_EXPLICIT == 0);
        let layer = if input_layer {
            let id = self.id_named(&r.name)?;
            let a = self.history.authority.as_ref().ok_or("no document")?;
            Some(a.doc.object(id).ok_or("no such object")?.attributes.layer)
        } else {
            None
        };
        let names = self.commit_exact("Offset", &[], made, layer, Vec::new())?;
        Ok((format!("Created {}{}", names[0], result.suffix), true))
    }

    /// Split: cut each curve at command_core's planned intervals (a seam-wrapping piece is
    /// one polycurve of its two exact parts) and replace it by its pieces, all in one Undo
    /// record. The APPLIED text is one outcome line per object, as command_core expects:
    /// the piece count, "0" (unchanged) or "!" and a refusal. Surfaces are refused by name.
    fn split(&mut self, r: split::SplitRequest) -> Result<(String, bool), String> {
        let mut lines = Vec::new();
        let mut remove = Vec::new();
        let mut made = Vec::new();
        let mut surfaces = Vec::new();
        let cutters: Vec<hd::Id> = r
            .names
            .iter()
            .skip(r.items.len())
            .map(|n| self.id_named(n))
            .collect::<Result<_, _>>()?;
        for item in &r.items {
            let outcome = if item.kind == split::ITEM_SURFACE {
                self.split_surface(&item.name, &cutters, None)
                    .map(|pieces| {
                        let n = pieces.len();
                        surfaces.extend(pieces);
                        n
                    })
            } else if item.kind == split::ITEM_CURVE {
                self.split_curve(&item.name, &item.rows).map(|pieces| {
                    let n = pieces.len();
                    if n >= 2 {
                        made.extend(pieces);
                    }
                    n
                })
            } else if r.flags & split::SPLIT_SHRINK != 0 {
                Err("Shrink=Yes is not implemented in the native host yet".into())
            } else {
                let direction = if r.flags & split::SPLIT_DIRECTION_BOTH != 0 {
                    2
                } else if r.flags & split::SPLIT_DIRECTION_V != 0 {
                    1
                } else {
                    0
                };
                self.split_isocurve(&item.name, &item.rows, direction)
                    .map(|pieces| {
                        let n = pieces.len();
                        surfaces.extend(pieces);
                        n
                    })
            };
            match outcome {
                Ok(n) if n < 2 => lines.push("0".into()),
                Ok(n) => {
                    lines.push(n.to_string());
                    remove.push(item.name.clone());
                }
                Err(e) => lines.push(format!("!{}: {e}", item.name)),
            }
        }
        let text = lines.join("\n");
        if remove.is_empty() {
            return Err(text);
        }
        self.commit_exact("Split", &remove, made, None, surfaces)?;
        Ok((text, true))
    }

    /// Split Isocurve: one surface's exact pieces along its own isocurves through
    /// `points` (host_document `split_isocurve`; `direction` 0 U, 1 V, 2 both).
    fn split_isocurve(
        &self,
        name: &str,
        points: &[[f64; 3]],
        direction: u32,
    ) -> Result<Vec<hd::Object>, String> {
        let id = self.id_named(name)?;
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("no document: edits need the native document")?;
        a.doc
            .split_isocurve(id, points, direction)
            .map_err(|e| e.message().to_string())
    }

    /// A surface's exact pieces cut by `cutters` through OCCT (host_document
    /// `split_surface`); with `pick` the piece under it is dropped (Trim).
    fn split_surface(
        &self,
        name: &str,
        cutters: &[hd::Id],
        pick: Option<[f64; 3]>,
    ) -> Result<Vec<hd::Object>, String> {
        let id = self.id_named(name)?;
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("no document: edits need the native document")?;
        a.doc
            .split_surface(id, cutters, pick)
            .map_err(|e| e.message().to_string())
    }

    /// Trim: the picked curve replaced by its kept spans (one curve across a closed
    /// curve's seam when command_core joins them), one Undo record per pick; the session
    /// continues. A picked surface is refused by name.
    fn trim(&mut self, r: trim::TrimRequest) -> Result<(String, bool), String> {
        let name = r.names.first().ok_or("Trim: no target")?.clone();
        if r.kind == trim::ITEM_SURFACE {
            let cutters: Vec<hd::Id> = r
                .names
                .iter()
                .skip(1)
                .map(|n| self.id_named(n))
                .collect::<Result<_, _>>()?;
            let kept = self
                .split_surface(&name, &cutters, Some(r.pick))
                .map_err(|e| format!("Trim: {e}"))?;
            let names = self.commit_exact("Trim", &[name], Vec::new(), None, kept)?;
            return Ok((names.join("\n"), true));
        }
        if r.kind != trim::ITEM_CURVE {
            return Err("Trim: that object is not trimmed in the native host yet".into());
        }
        let rows: Vec<[f64; 3]> = r.spans.iter().map(|s| [s[0], s[1], 0.0]).collect();
        let made = if r.flags & trim::TRIM_JOINED != 0 {
            let parts = self
                .cut_curve(&name, &rows)
                .map_err(|e| format!("Trim: {name}: {e}"))?;
            vec![joined(&parts).map_err(|e| format!("Trim: {name}: {e}"))?]
        } else {
            self.split_curve(&name, &rows)
                .map_err(|e| format!("Trim: {name}: {e}"))?
        };
        let color = self.color_of(&name);
        let names = self.publish(&[name], made, color)?;
        Ok((names.join("\n"), true))
    }

    /// Exact data the running session waits for outside Divide's feed: Trim's target under
    /// its pick (or why nothing is there), CrvDeviation's two curves, Curvature's target.
    pub(super) fn session_feeds(&mut self) -> Vec<crate::commands::Step> {
        let mut steps = Vec::new();
        if let Some(pick) = self.runner.wanted_target() {
            steps.push(
                match self.curve_under(pick).or_else(|| self.surface_under(pick)) {
                    Some(name) => {
                        let data = self.curve_data(&name);
                        self.runner.feed_curve(data)
                    }
                    None => self.runner.feed(narwhal_command_core::engine::Input::Text(
                        "Trim: no curve under the pick",
                    )),
                },
            );
        }
        for _ in 0..2 {
            let Some(name) = self.runner.wanted_deviation_curve() else {
                break;
            };
            let data = self.curve_data(&name);
            steps.push(self.runner.feed_curve(data));
        }
        if let Some(w) = self.runner.wanted_primitive() {
            use narwhal_command_core::primitives::{Supplied, Wanted};
            let data = match w {
                Wanted::Tangent => {
                    self.tangent_start_primitive();
                    return steps;
                }
                Wanted::ProjectOsnap => {
                    self.osnap.project = !self.osnap.project;
                    Supplied::ProjectOsnap(self.osnap.project)
                }
                Wanted::Curve(name) => {
                    Supplied::Curve(self.curve_named(&name).ok().map(|(c, _, _)| {
                        let (p, q) = ends(&c);
                        let closed = (0..3).all(|k| (p[k] - q[k]).abs() <= 1e-12);
                        narwhal_command_core::curvature::CurvatureTarget::NurbsCurve {
                            order: c.order,
                            knots: c.knots,
                            cvs: c.cvs,
                            rational: c.rational,
                            closed,
                        }
                    }))
                }
                Wanted::FitPoints(names) => Supplied::FitPoints(
                    names
                        .iter()
                        .filter_map(|n| self.fit_points_of(n).map(|p| (n.clone(), p)))
                        .collect(),
                ),
            };
            steps.push(self.runner.feed_primitive_data(data));
        }
        if let Some(name) = self.runner.wanted_curvature_target() {
            if let Ok((c, _, _)) = self.curve_named(&name) {
                let (p, q) = ends(&c);
                let closed = (0..3).all(|k| (p[k] - q[k]).abs() <= 1e-12);
                self.runner.set_curvature_target(
                    narwhal_command_core::curvature::CurvatureTarget::NurbsCurve {
                        order: c.order,
                        knots: c.knots,
                        cvs: c.cvs,
                        rational: c.rational,
                        closed,
                    },
                );
            } else {
                let faces = self.surface_curvature_targets(&name);
                if let Some(t) = faces.first() {
                    self.runner.set_curvature_target(t.clone());
                }
                self.runner.curvature_faces = if faces.len() > 1 { faces } else { Vec::new() };
            }
        }
        steps
    }

    /// Curvature's exact target for a single surface: its own NURBS surface (the
    /// untrimmed surface; trims do not change curvature). Polysurfaces have no target here.
    fn surface_curvature_targets(
        &self,
        name: &str,
    ) -> Vec<narwhal_command_core::curvature::CurvatureTarget> {
        let Some(o) = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
        else {
            return Vec::new();
        };
        let Geometry::Brep { faces, .. } = &o.geometry else {
            return Vec::new();
        };
        faces
            .iter()
            .filter_map(|f| face_curvature_target(&f.surface))
            .collect()
    }

    /// A surface or polysurface (as displayed) whose extents hold `p` (the smallest one),
    /// for Trim's pick; an exact recipe solid by the box of its OCCT display
    /// (OURS: picking only selects; the cut itself is OCCT's).
    fn surface_under(&self, p: [f64; 3]) -> Option<String> {
        self.scene
            .doc
            .objects
            .iter()
            .filter_map(|o| {
                let (lo, hi) = match &o.geometry {
                    Geometry::Brep { .. } => crate::geom::bounds(&o.geometry)?,
                    // An exact recipe solid: the box of its OCCT display.
                    Geometry::Solid(_) => {
                        let d = self.scene.exact.get(&o.id)?;
                        let mut pts = d.faces.iter().flat_map(|f| f.vertices.iter());
                        let first = *pts.next()?;
                        pts.fold((first, first), |(lo, hi), q| {
                            (
                                [0, 1, 2].map(|i| lo[i].min(q[i])),
                                [0, 1, 2].map(|i| hi[i].max(q[i])),
                            )
                        })
                    }
                    _ => return None,
                };
                let pad = 1e-6 * (0..3).map(|k| hi[k] - lo[k]).fold(1.0, f64::max);
                (0..3)
                    .all(|k| p[k] >= lo[k] - pad && p[k] <= hi[k] + pad)
                    .then(|| {
                        (
                            (0..3).map(|k| (hi[k] - lo[k]).max(pad)).product::<f64>(),
                            o.id_string(),
                        )
                    })
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, n)| n)
    }

    /// The curve nearest `p` on its display samples, within 1% of the scene's extent
    /// (OURS: the host's typed or clicked pick; picking selects, it never cuts).
    fn curve_under(&self, p: [f64; 3]) -> Option<String> {
        let mut best: Option<(f64, String)> = None;
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for o in &self.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            let pts = crate::tess::sample_curve(c, 1000.0);
            for q in &pts {
                for k in 0..3 {
                    lo[k] = lo[k].min(q[k]);
                    hi[k] = hi[k].max(q[k]);
                }
            }
            let d = pts
                .windows(2)
                .map(|w| segment_distance(p, w[0], w[1]))
                .fold(f64::MAX, f64::min);
            if best.as_ref().is_none_or(|(b, _)| d < *b) {
                best = Some((d, o.id_string()));
            }
        }
        let extent = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
        best.filter(|(d, _)| *d <= (0.01 * extent).max(1e-6))
            .map(|(_, n)| n)
    }

    /// Split's pieces of `name`: one per `[start, end, wrap]` row; a wrapping row is one
    /// polycurve of [start, domain end] then [domain start, end].
    fn split_curve(&self, name: &str, rows: &[[f64; 3]]) -> Result<Vec<Made>, String> {
        let (c, lo, hi) = self.curve_named(name)?;
        rows.iter()
            .map(|&[a, b, wrap]| {
                if wrap != 0.0 {
                    joined(&[cut(&c, a, hi)?, cut(&c, lo, b)?])
                } else {
                    nurbs(&cut(&c, a, b)?)
                }
            })
            .collect()
    }

    /// The exact sub-curves of `name` over each row's `[a, b]`.
    fn cut_curve(&self, name: &str, rows: &[[f64; 3]]) -> Result<Vec<NurbsCurve>, String> {
        let (c, _, _) = self.curve_named(name)?;
        rows.iter().map(|&[a, b, _]| cut(&c, a, b)).collect()
    }

    /// The named curve with its domain.
    /// FitPoints (MEASURED `_extract_fit_points`): a point's location, a mesh's vertices,
    /// a curve's control points, a one-face surface's control grid, else a polysurface's
    /// vertices (its edge ends). `None`: no object of that name (a typed coordinate).
    fn fit_points_of(&self, name: &str) -> Option<Vec<[f64; 3]>> {
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)?;
        let dehom = |cvs: &[f64]| -> Vec<[f64; 3]> {
            cvs.chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect()
        };
        Some(match &o.geometry {
            Geometry::Point(p) => vec![*p],
            Geometry::Mesh { vertices, .. } => vertices.clone(),
            Geometry::Curve(c) => dehom(&c.cvs),
            Geometry::Brep { faces, .. } if faces.len() == 1 => dehom(&faces[0].surface.cvs),
            Geometry::Brep { edges, .. } => {
                let mut v: Vec<[f64; 3]> = Vec::new();
                for e in edges {
                    let (a, b) = ends(e);
                    for p in [a, b] {
                        if !v
                            .iter()
                            .any(|q| (0..3).all(|k| (q[k] - p[k]).abs() <= 1e-12))
                        {
                            v.push(p);
                        }
                    }
                }
                v
            }
            Geometry::Solid(src) => {
                let mut v: Vec<[f64; 3]> = Vec::new();
                for e in crate::exact::edge_curves(src).unwrap_or_default() {
                    let (a, b) = ends(&e);
                    for p in [a, b] {
                        if !v
                            .iter()
                            .any(|q| (0..3).all(|k| (q[k] - p[k]).abs() <= 1e-12))
                        {
                            v.push(p);
                        }
                    }
                }
                v
            }
            _ => Vec::new(),
        })
    }

    fn curve_named(&self, name: &str) -> Result<(NurbsCurve, f64, f64), String> {
        let c = match self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
        {
            Some(o) => match &o.geometry {
                Geometry::Curve(c) => c.clone(),
                _ => return Err("not a curve".into()),
            },
            None => return Err("no such object".into()),
        };
        let (lo, hi) = (c.knots[c.order - 2], c.knots[c.knots.len() - c.order + 1]);
        Ok((c, lo, hi))
    }

    fn color_of(&self, name: &str) -> [u8; 4] {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color)
    }

    /// Fillet / Chamfer: replace or delete each input as command_core says and add the
    /// corner curve, all in one record. APPLIED text: the corner's name when one was added,
    /// else the first replacement's (the app's `_TwoCurveCmd._native_apply`).
    fn corner(
        &mut self,
        chamfer: bool,
        r: fillet::CornerRequest,
    ) -> Result<(String, bool), String> {
        let what = if chamfer { "Chamfer" } else { "Fillet" };
        let mut remove = Vec::new();
        let mut made = Vec::new();
        for (k, action) in r.actions.iter().enumerate() {
            let Some(name) = r.names.get(k) else { continue };
            match *action {
                fillet::REPLACE => {
                    made.push(group(&r.curves, k as u32, what)?);
                    remove.push(name.clone());
                }
                fillet::DELETE => remove.push(name.clone()),
                _ => {}
            }
        }
        if r.flags & fillet::ADD_CORNER != 0 {
            made.push(group(&r.curves, 2, what)?);
        }
        if made.is_empty() && remove.is_empty() {
            return Ok((String::new(), false));
        }
        let color = r
            .names
            .first()
            .map_or(crate::edit::DEFAULT_COLOR, |n| self.color_of(n));
        let names = self.publish(&remove, made, color)?;
        let shown = if r.flags & fillet::ADD_CORNER != 0 {
            names.last().cloned()
        } else {
            names.first().cloned()
        };
        Ok((shown.unwrap_or_default(), true))
    }

    /// ConvertToSingleSpans (#1287): every named curve split into its exact single-span
    /// Bezier pieces by knot insertion, added in ONE Undo record (each input kept unless
    /// `DeleteInput` is set). APPLIED: the number of source curves converted.
    fn convert_to_single_spans(
        &mut self,
        r: narwhal_command_core::convert_to_single_spans::ConvertToSingleSpansRequest,
    ) -> Result<(String, bool), String> {
        if r.spans.len() != r.names.len() || r.spans.iter().sum::<usize>() != r.curves.len() {
            return Err("ConvertToSingleSpans: one span count per curve is required".into());
        }
        let mut made = Vec::with_capacity(r.curves.len());
        let mut next = 0;
        for (k, name) in r.names.iter().enumerate() {
            // Each source's pieces go on that source's own layer.
            let layer = match self.history.authority.as_ref() {
                Some(a) => self
                    .id_named(name)
                    .ok()
                    .and_then(|id| a.doc.object(id))
                    .map(|o| o.attributes.layer),
                None => None,
            };
            let end = next + r.spans[k];
            for out in &r.curves[next..end] {
                let Geometry::Curve(c) = curve_of(out)? else {
                    return Err("ConvertToSingleSpans: the output is not one curve".into());
                };
                made.push((nurbs(&c)?, layer));
            }
            next = end;
        }
        if next != r.curves.len() {
            return Err("ConvertToSingleSpans: one span count per curve is required".into());
        }
        let remove = if r.delete_input {
            r.names.clone()
        } else {
            Vec::new()
        };
        self.commit_exact_layered("ConvertToSingleSpans", &remove, made)?;
        Ok((r.names.len().to_string(), true))
    }

    /// MakePeriodic (#1288): every named closed curve made periodic (the exact
    /// periodic curve of the same shape), added in ONE Undo record (each input
    /// kept unless `DeleteInput` is set, on its own source's layer). APPLIED:
    /// the number of source curves converted.
    fn make_periodic(
        &mut self,
        r: narwhal_command_core::make_periodic::MakePeriodicRequest,
    ) -> Result<(String, bool), String> {
        if r.curves.len() != r.names.len() {
            return Err("MakePeriodic: one periodic curve per source curve is required".into());
        }
        let mut made = Vec::with_capacity(r.curves.len());
        for (k, name) in r.names.iter().enumerate() {
            // Each periodic curve goes on its source's own layer.
            let layer = match self.history.authority.as_ref() {
                Some(a) => self
                    .id_named(name)
                    .ok()
                    .and_then(|id| a.doc.object(id))
                    .map(|o| o.attributes.layer),
                None => None,
            };
            let Geometry::Curve(c) = curve_of(&r.curves[k])? else {
                return Err("MakePeriodic: the output is not one curve".into());
            };
            made.push((nurbs(&c)?, layer));
        }
        let remove = if r.delete_input {
            r.names.clone()
        } else {
            Vec::new()
        };
        self.commit_exact_layered("MakePeriodic", &remove, made)?;
        Ok((r.names.len().to_string(), true))
    }

    /// ArcBlend: two tangent arcs blending two curves. The request decides the layout:
    /// a REPLACE action's input is replaced by its group's exact pieces (the trimmed
    /// remainder, or the whole joined chain when Join and Trim are both on), a DELETE
    /// action's input is deleted, KEEP leaves it; the new arcs are made from groups 2
    /// (and 3) — ONE joined object when the Join option is on, one object per arc
    /// otherwise. ONE Undo record; refusals change nothing.
    fn arc_blend(&mut self, r: arc_blend::ArcBlendRequest) -> Result<(String, bool), String> {
        let what = "ArcBlend";
        let mut remove = Vec::new();
        let mut made = Vec::new();
        for (k, action) in r.actions.iter().enumerate() {
            let Some(name) = r.names.get(k) else { continue };
            match *action {
                fillet::REPLACE => {
                    made.push(group(&r.curves, k as u32, what)?);
                    remove.push(name.clone());
                }
                fillet::DELETE => remove.push(name.clone()),
                _ => {}
            }
        }
        if r.flags & arc_blend::ADD_BLEND != 0 {
            made.push(group(&r.curves, 2, what)?);
            if r.flags & arc_blend::ADD_BLEND2 != 0 {
                made.push(group(&r.curves, 3, what)?);
            }
        }
        if made.is_empty() && remove.is_empty() {
            return Ok((String::new(), false));
        }
        let color = r
            .names
            .first()
            .map_or(crate::edit::DEFAULT_COLOR, |n| self.color_of(n));
        let names = self.publish(&remove, made, color)?;
        // Shown: the first new arc when the blend added arcs (after the replacements),
        // else the first object (the joined chain that replaced the first input).
        let repl_count = r.actions.iter().filter(|&&a| a == fillet::REPLACE).count();
        let shown = if r.flags & arc_blend::ADD_BLEND != 0 {
            names.get(repl_count).cloned()
        } else {
            names.first().cloned()
        };
        Ok((shown.unwrap_or_default(), true))
    }

    /// MakeNonPeriodic (#1207): each clamped curve or surface is added on its input's layer
    /// in its input's colour, and the inputs are deleted when asked, in one record. A surface
    /// that is not periodic is left alone. APPLIED text: how many objects were added.
    fn make_nonperiodic(
        &mut self,
        r: narwhal_command_core::make_nonperiodic::MakeNonPeriodicRequest,
    ) -> Result<(String, bool), String> {
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("no document: edits need the native document")?;
        let mut converted: Vec<(&String, std::sync::Arc<[u8]>)> = Vec::new();
        for (name, curve) in r.curve_names().iter().zip(&r.curves) {
            let Geometry::Curve(c) = curve_of(curve)? else {
                return Err("MakeNonPeriodic: the output is not a curve".into());
            };
            converted.push((name, nurbs(&c)?.archive));
        }
        for name in r.surfaces() {
            let id = self.id_named(name)?;
            let g = self
                .geometry_of(id)
                .ok_or_else(|| format!("no object {name}"))?;
            let clamped = nonperiodic_surface(&g).map_err(|why| {
                format!(
                    "MakeNonPeriodic: '{}' {why}; nothing changed",
                    self.label_of(id)
                )
            })?;
            if let Some(g) = clamped {
                converted.push((name, crate::authority::encode(&g)?));
            }
        }
        if converted.is_empty() {
            let n = r.unchanged + r.surfaces().len();
            let what = if r.unchanged > 0 {
                "object(s)"
            } else {
                "surface(s)"
            };
            return Err(format!(
                "MakeNonPeriodic: {n} {what} already non-periodic; nothing changed"
            ));
        }
        let mut made = Vec::new();
        for (name, archive) in &converted {
            let input = a
                .doc
                .object(self.id_named(name)?)
                .ok_or_else(|| format!("no object {name}"))?;
            let mut object = a
                .doc
                .new_object(archive.clone(), input.attributes.layer)
                .map_err(|e| e.message().to_string())?;
            object.attributes.color_source = input.attributes.color_source;
            object.attributes.color = input.attributes.color;
            made.push(object);
        }
        let remove: Vec<String> = if r.delete_input {
            converted.iter().map(|(name, _)| (*name).clone()).collect()
        } else {
            Vec::new()
        };
        let added = self.commit_exact("MakeNonPeriodic", &remove, Vec::new(), None, made)?;
        Ok((added.len().to_string(), true))
    }

    /// MakeUniform (#91): each curve is replaced in place by its uniform form (same id,
    /// layer and attributes), all in one record. APPLIED text: how many curves changed.
    fn make_uniform(
        &mut self,
        r: narwhal_command_core::make_uniform::MakeUniformRequest,
    ) -> Result<(String, bool), String> {
        let ids = r
            .names
            .iter()
            .map(|n| self.id_named(n))
            .collect::<Result<Vec<_>, _>>()?;
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let mut swaps = Vec::new();
        for (id, curve) in ids.into_iter().zip(&r.curves) {
            let Geometry::Curve(c) = curve_of(curve)? else {
                return Err("MakeUniform: the output is not a curve".into());
            };
            let old = a
                .doc
                .object(id)
                .ok_or("MakeUniform: the curve vanished")?
                .clone();
            let mut o = a
                .doc
                .new_object(nurbs(&c)?.archive, old.attributes.layer)
                .map_err(|e| e.message().to_string())?;
            o.id = old.id;
            o.attributes = old.attributes.clone();
            let o = a
                .doc
                .with_geometry_user_text_of(o, &old)
                .map_err(|e| e.message().to_string())?;
            swaps.push(o);
        }
        let changed = swaps.len();
        let mut tx = a.doc.begin("MakeUniform");
        let done = (|| {
            for o in swaps {
                tx.replace_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok((changed.to_string(), true))
    }

    /// InsertLineIntoCrv: the curve `id` replaced, as the same object, by `parts` joined
    /// end to end the way Join does it, in ONE record.
    pub(super) fn replace_curve_with_chain(
        &mut self,
        label: &str,
        id: hd::Id,
        parts: &[NurbsCurve],
        tolerance: f64,
    ) -> Result<(), String> {
        let members: Vec<Member> = parts
            .iter()
            .map(|c| Member {
                segments: vec![nc_of(c)],
                reverse: false,
            })
            .collect();
        let object = assemble(&members, tolerance).ok_or("the pieces could not be joined")?;
        let parts: Vec<NurbsCurve> = object.iter().map(curve_of_nc).collect();
        let archive = joined(&parts)?.archive;
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let old = a.doc.object(id).ok_or("the curve vanished")?.clone();
        let mut o = a
            .doc
            .new_object(archive, old.attributes.layer)
            .map_err(|e| e.message().to_string())?;
        o.id = old.id;
        o.attributes = old.attributes.clone();
        let o = a
            .doc
            .with_geometry_user_text_of(o, &old)
            .map_err(|e| e.message().to_string())?;
        let mut tx = a.doc.begin(label);
        if let Err(e) = tx.replace_object(o) {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(())
    }

    /// DeleteSubCrv: the curve `id` replaced by `pieces` in ONE record. The first piece
    /// keeps the curve's id and attributes; any further piece is a new object with the same
    /// attributes and a new name. Returns the names in order.
    pub(super) fn replace_curve_with_pieces(
        &mut self,
        label: &str,
        id: hd::Id,
        pieces: Vec<NurbsCurve>,
    ) -> Result<Vec<String>, String> {
        self.replace_curves_with_pieces(label, vec![(id, pieces)], true)
    }

    /// [`App::replace_curve_with_pieces`] for several curves in ONE record (SplitKink):
    /// every piece keeps its curve's attributes (layer, colour, user text, groups), and
    /// its name too unless `rename` gives the further pieces new names.
    pub(super) fn replace_curves_with_pieces(
        &mut self,
        label: &str,
        split: Vec<(hd::Id, Vec<NurbsCurve>)>,
        rename: bool,
    ) -> Result<Vec<String>, String> {
        let extra: Vec<Vec<String>> = split
            .iter()
            .map(|(_, p)| {
                (1..if rename { p.len() } else { 1 })
                    .map(|_| self.history.next_name("Curve"))
                    .collect()
            })
            .collect();
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let mut objects = Vec::new();
        for ((id, pieces), extra) in split.iter().zip(&extra) {
            let old = a
                .doc
                .object(*id)
                .ok_or_else(|| format!("{label}: the curve vanished"))?
                .clone();
            for (k, piece) in pieces.iter().enumerate() {
                let mut o = a
                    .doc
                    .new_object(nurbs(piece)?.archive, old.attributes.layer)
                    .map_err(|e| e.message().to_string())?;
                o.attributes = old.attributes.clone();
                if k == 0 {
                    o.id = old.id;
                } else if rename {
                    o.attributes.name = extra[k - 1].clone();
                }
                let o = a
                    .doc
                    .with_geometry_user_text_of(o, &old)
                    .map_err(|e| e.message().to_string())?;
                objects.push((k == 0, o));
            }
        }
        let ids: Vec<hd::Id> = objects.iter().map(|(_, o)| o.id).collect();
        let mut tx = a.doc.begin(label);
        let done = (|| {
            for (first, o) in objects {
                if first {
                    tx.replace_object(o)?;
                } else {
                    tx.add_object(o)?;
                }
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(ids
            .into_iter()
            .map(|i| {
                self.scene
                    .doc
                    .objects
                    .iter()
                    .find(|o| o.id == i.0)
                    .map(|o| o.id_string())
                    .unwrap_or_default()
            })
            .collect())
    }
}

/// A rounded rectangle as ONE exact closed degree-2 NURBS curve (OURS): each side a
/// degree-2 line, each corner a rational quarter circle of radius `r` (weight 1/sqrt 2 on
/// the corner), tangent where they meet. Corners `c` in loop order; parameter = arc length.
pub(crate) fn rounded_rectangle(
    c: [[f64; 3]; 4],
    r: f64,
) -> Result<crate::document::NurbsCurve, String> {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let len = |a: [f64; 3]| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let at = |p: [f64; 3], d: [f64; 3], t: f64| [p[0] + d[0] * t, p[1] + d[1] * t, p[2] + d[2] * t];
    let side = |i: usize| sub(c[(i + 1) % 4], c[i]);
    let short = (0..4).map(|i| len(side(i))).fold(f64::MAX, f64::min);
    if r <= 0.0 || !r.is_finite() || r > 0.5 * short + 1e-12 {
        return Err(format!(
            "Rounded rectangle: the corner radius {r} does not fit (at most half the shorter side)"
        ));
    }
    let unit = |i: usize| {
        let d = side(i);
        let l = len(d);
        [d[0] / l, d[1] / l, d[2] / l]
    };
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let mut cvs: Vec<f64> = Vec::new();
    let mut knots = vec![0.0, 0.0];
    let mut t = 0.0;
    let mut push = |p: [f64; 3], wt: f64| cvs.extend([p[0] * wt, p[1] * wt, p[2] * wt, wt]);
    let start = at(c[0], unit(0), r);
    push(start, 1.0);
    for i in 0..4 {
        let d = unit(i);
        let a = at(c[i], d, r);
        let b = at(c[(i + 1) % 4], d, -r);
        let l = len(sub(b, a));
        if l > 1e-12 {
            push(at(a, d, 0.5 * l), 1.0);
            push(b, 1.0);
            t += l;
            knots.extend([t, t]);
        }
        // the corner arc at c[i + 1]: from b, through the corner (weighted), to the next side
        let e = at(c[(i + 1) % 4], unit((i + 1) % 4), r);
        push(c[(i + 1) % 4], w);
        push(e, 1.0);
        t += r * std::f64::consts::FRAC_PI_2;
        knots.extend([t, t]);
    }
    Ok(crate::document::NurbsCurve {
        order: 3,
        knots,
        cvs,
        rational: true,
    })
}

/// Curvature's exact target for one face: its own untrimmed NURBS surface (OURS).
fn face_curvature_target(
    s: &crate::document::NurbsSurface,
) -> Option<narwhal_command_core::curvature::CurvatureTarget> {
    let cvs: Vec<f64> = if s.rational {
        s.cvs.clone()
    } else {
        s.cvs
            .chunks_exact(4)
            .flat_map(|h| [h[0], h[1], h[2]])
            .collect()
    };
    let [nu, nv] = s.count;
    let at = |i: usize, j: usize| {
        let h = &s.cvs[(i * nv + j) * 4..][..4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    };
    let same = |p: [f64; 3], q: [f64; 3]| (0..3).all(|k| (p[k] - q[k]).abs() <= 1e-12);
    let closed_u = (0..nv).all(|j| same(at(0, j), at(nu - 1, j)));
    let closed_v = (0..nu).all(|i| same(at(i, 0), at(i, nv - 1)));
    narwhal_command_core::curvature::CurvatureTarget::nurbs_surface(
        s.order,
        s.knots[0].clone(),
        s.knots[1].clone(),
        cvs,
        s.rational,
        closed_u,
        closed_v,
    )
    .ok()
}

/// The surface clamped in every direction it is periodic in (MakeNonPeriodic); `Ok(None)`
/// when it is periodic in neither, or why it is refused.
fn nonperiodic_surface(g: &Geometry) -> Result<Option<Geometry>, String> {
    let (face, edges) = match g {
        Geometry::Brep { faces, edges } if faces.len() == 1 => (&faces[0], edges),
        _ => return Err("is not a single surface".into()),
    };
    let s = &face.surface;
    let made = narwhal_pure_core::make_nonperiodic::make_nonperiodic_surface(
        s.order, s.count, &s.knots, &s.cvs, s.rational,
    )
    .map_err(|_| "has invalid surface data".to_string())?;
    let Some(made) = made else { return Ok(None) };
    // OURS: a trimmed face needs its trims kept, which this command does not do yet.
    if !crate::authority::surface_object(std::slice::from_ref(face), edges) {
        return Err("is trimmed -- trimmed periodic surfaces are not implemented yet".into());
    }
    let mut face = face.clone();
    face.surface.knots = made.knots;
    face.surface.cvs = made.cvs;
    Ok(Some(Geometry::Brep {
        faces: vec![face],
        edges: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use crate::document::Geometry;
    use crate::tess::P3;

    /// The curve's control points (dehomogenized) and weights.
    fn curve(a: &super::App, k: usize) -> (Vec<P3>, Vec<f64>) {
        let Geometry::Curve(c) = &a.scene.doc.objects[k].geometry else {
            panic!("not a curve: {:?}", a.scene.doc.objects[k].geometry)
        };
        (
            c.cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect(),
            c.cvs.chunks_exact(4).map(|h| h[3]).collect(),
        )
    }

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    fn ends(a: &super::App, k: usize) -> (P3, P3) {
        let (p, _) = curve(a, k);
        (p[0], *p.last().unwrap())
    }

    fn names(a: &super::App) -> Vec<String> {
        a.scene.doc.objects.iter().map(|o| o.id_string()).collect()
    }

    /// Two lines meeting at the origin: along -x from (10,0,0), then up to (0,10,0).
    fn corner() -> (super::App, String, String) {
        let mut a = app();
        typed(&mut a, "Line\n10,0,0\n0,0,0\n");
        typed(&mut a, "Line\n0,0,0\n0,10,0\n");
        let n = names(&a);
        (a, n[0].clone(), n[1].clone())
    }

    #[test]
    fn fillet_trims_both_lines_and_adds_an_exact_arc_in_one_undo() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nRadius=2\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let arc = (0..3)
            .find(|k| curve(&a, *k).1.iter().any(|w| (w - 1.0).abs() > 1e-12))
            .expect("a rational arc");
        let (s, e) = ends(&a, arc);
        assert!(
            (near(s, [2.0, 0.0, 0.0]) && near(e, [0.0, 2.0, 0.0]))
                || (near(e, [2.0, 0.0, 0.0]) && near(s, [0.0, 2.0, 0.0])),
            "{s:?} {e:?}"
        );
        let (cvs, w) = curve(&a, arc);
        assert_eq!(cvs.len(), 3, "one exact quarter arc: 3 control points");
        assert!((w[1] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        // the lines now stop at the arc
        let lines: Vec<(P3, P3)> = (0..3).filter(|k| *k != arc).map(|k| ends(&a, k)).collect();
        assert!(lines
            .iter()
            .any(|(p, q)| near(*p, [10.0, 0.0, 0.0]) && near(*q, [2.0, 0.0, 0.0])));
        assert!(lines
            .iter()
            .any(|(p, q)| near(*p, [0.0, 2.0, 0.0]) && near(*q, [0.0, 10.0, 0.0])));
        assert_eq!(a.prompt(), "Command:");
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l1, l2], "one Undo restores both lines");
    }

    #[cfg(has_opennurbs)]
    #[test]
    fn fillet_dynamic_yes_commits_exact_arc_in_one_undo_matching_preview() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nDynamic=Yes\n{l1}\n{l2}\n"));
        assert!(
            a.prompt()
                .starts_with("Specify fillet radius, or pick two points"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "1,1,0\n");
        assert!(a.prompt().starts_with("Second point for radius"));
        let (x, y) = crate::snap::project(a.scene.camera(), [3.5, 1.0, 0.0]).unwrap();
        a.cursor(x, y);
        assert!(a.hud.marks.preview.len() >= 64);
        typed(&mut a, "3.5,1,0\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert!(a.hud.marks.preview.is_empty());
        let arc = (0..3)
            .find(|k| curve(&a, *k).1.iter().any(|w| (w - 1.0).abs() > 1e-12))
            .expect("a rational arc");
        let (s, e) = ends(&a, arc);
        assert!(
            (near(s, [2.5, 0.0, 0.0]) && near(e, [0.0, 2.5, 0.0]))
                || (near(e, [2.5, 0.0, 0.0]) && near(s, [0.0, 2.5, 0.0])),
            "{s:?} {e:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l1, l2], "one Undo restores both lines");
    }

    #[test]
    fn chamfer_cuts_both_lines_and_adds_the_exact_chamfer_line() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Chamfer\nDistances\n1\n3\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let segment = (0..3).map(|k| ends(&a, k)).find(|(p, q)| {
            (near(*p, [1.0, 0.0, 0.0]) && near(*q, [0.0, 3.0, 0.0]))
                || (near(*q, [1.0, 0.0, 0.0]) && near(*p, [0.0, 3.0, 0.0]))
        });
        assert!(
            segment.is_some(),
            "{:?}",
            (0..3).map(|k| ends(&a, k)).collect::<Vec<_>>()
        );
    }

    /// ArcBlend's default (Trim=Yes, Join=No) on two lines meeting at the origin:
    /// both lines trimmed to the tangent points, two exact tangent arcs added, ONE
    /// Undo record. The selection fills both object steps; the host feeds their exact
    /// data and the blend plans itself (the page's type-zero auto mode).
    /// The document's curve `k` as stored: order, knots and control points.
    fn stored(a: &super::App, k: usize) -> crate::document::NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            other => panic!("not a curve: {other:?}"),
        }
    }

    /// MakeNonPeriodic (#1207): Curve's Close makes a periodic cubic; the clamped copy has
    /// the same shape and starts and ends on its own control points. One Undo each time.
    #[test]
    fn make_nonperiodic_clamps_a_closed_curve_and_one_undo_restores_it() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n6,0,0\n6,6,0\n0,6,0\nClose\n");
        let (name, before) = (names(&a), stored(&a, 0));
        assert_eq!((name.len(), before.order), (1, 4), "{}", last(&a));
        let domain = (before.knots[2], before.knots[before.knots.len() - 3]);
        assert!(
            before.knots[0] < domain.0,
            "a periodic curve is not clamped"
        );
        // The input gets its own colour, and another layer becomes the current one.
        let attributes = |a: &super::App, k: usize| {
            let auth = a.history.authority.as_ref().unwrap();
            let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
            auth.doc.object(id).unwrap().attributes.clone()
        };
        let input = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_mut().unwrap();
        let settings = auth.doc.layers()[0].clone();
        let mut object = auth.doc.object(input).unwrap().clone();
        object.attributes.color_source = 1;
        object.attributes.color = [200, 30, 40, 255];
        let mut tx = auth.doc.begin("Set up");
        tx.replace_object(object).unwrap();
        let other = tx.add_layer_path("Other", &settings).unwrap();
        tx.commit();
        auth.set_current_layer(other).unwrap();

        typed(&mut a, &format!("MakeNonPeriodic\n{}\n\n", name[0]));
        assert!(
            last(&a).contains("Made 1 curve(s) non-periodic; input kept"),
            "{}",
            last(&a)
        );
        assert_eq!(names(&a).len(), 2);
        assert_eq!(names(&a)[0], name[0]);
        let (source, copy) = (attributes(&a, 0), attributes(&a, 1));
        assert_ne!(copy.layer, other, "not the current layer");
        assert_eq!(copy.layer, source.layer);
        assert_eq!((copy.color_source, copy.color), (1, [200, 30, 40, 255]));
        let after = stored(&a, 1);
        let end = after.knots.len() - 3;
        assert_eq!(after.knots[..3], [domain.0; 3]);
        assert_eq!(after.knots[end..], [domain.1; 3]);
        let shape = |c: &crate::document::NurbsCurve, t: f64| {
            narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .unwrap()
                .point(t)
        };
        for i in 0..=100 {
            let t = domain.0 + (domain.1 - domain.0) * f64::from(i) / 100.0;
            assert!(near(shape(&before, t), shape(&after, t)), "at {t}");
        }
        // By hand: a uniform cubic starts at (P0 + 4 P1 + P2) / 6 of its first three points.
        let first: Vec<f64> = (0..3)
            .map(|k| (before.cvs[k] + 4.0 * before.cvs[4 + k] + before.cvs[8 + k]) / 6.0)
            .collect();
        assert!(near(ends(&a, 1).0, [first[0], first[1], first[2]]));

        // The new curve is already non-periodic: reported, and nothing changes.
        let made = names(&a)[1].clone();
        typed(&mut a, &format!("MakeNonPeriodic\n{made}\n\n"));
        assert!(last(&a).contains("already non-periodic"), "{}", last(&a));
        assert_eq!(names(&a).len(), 2);

        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), name, "one Undo removes the new curve");

        typed(
            &mut a,
            &format!("MakeNonPeriodic\nDeleteInput\n{}\n\n", name[0]),
        );
        assert!(last(&a).contains("input deleted"), "{}", last(&a));
        assert_eq!(names(&a).len(), 1);
        assert_ne!(names(&a), name);
        assert_eq!(stored(&a, 0).cvs, after.cvs);
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), name, "one Undo brings the input back");
        assert_eq!(stored(&a, 0).cvs, before.cvs);
        assert_eq!(stored(&a, 0).knots, before.knots);
    }

    /// The document's surface `k` as stored.
    fn stored_surface(a: &super::App, k: usize) -> crate::document::NurbsSurface {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Brep { faces, .. } if faces.len() == 1 => faces[0].surface.clone(),
            other => panic!("not one surface: {other:?}"),
        }
    }

    /// A surface: uniform periodic cubic in U round an uneven quadrilateral that grows with
    /// V, clamped quadratic in V. Not symmetric, so a mixed-up row or direction shows.
    fn periodic_surface() -> crate::document::NurbsSurface {
        let ring = [[0.0, 0.0], [6.0, 1.0], [7.0, 8.0], [-1.0, 5.0]];
        crate::document::NurbsSurface {
            order: [4, 3],
            count: [7, 3],
            knots: [
                (0..9).map(|i| f64::from(i) - 2.0).collect(),
                vec![0.0, 0.0, 2.0, 2.0],
            ],
            cvs: (0..7)
                .flat_map(|i| {
                    let p: [f64; 2] = ring[i % 4];
                    (0..3).flat_map(move |j| {
                        let v = j as f64;
                        [p[0] * (1.0 + v) + v, p[1] + v * v, 4.0 * v, 1.0]
                    })
                })
                .collect(),
            rational: false,
        }
    }

    fn surface_object(surface: crate::document::NurbsSurface) -> Geometry {
        Geometry::Brep {
            faces: vec![crate::document::Face {
                surface,
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    fn undos(a: &super::App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// MakeNonPeriodic on a surface (#1207): the periodic direction gets clamped end knots,
    /// the shape stays, the copy keeps the input's layer and colour, a surface that is
    /// already non-periodic is reported, DeleteInput works and each run is one Undo.
    #[test]
    fn make_nonperiodic_clamps_a_periodic_surface_and_one_undo_restores_it() {
        let mut a = app();
        let before = periodic_surface();
        a.history
            .add(&mut a.scene.doc, surface_object(before.clone()))
            .unwrap();
        a.scene.rebuild();
        assert_eq!(stored_surface(&a, 0), before, "stored periodic");
        let name = names(&a);
        // The input gets its own colour, and another layer becomes the current one.
        let attributes = |a: &super::App, k: usize| {
            let auth = a.history.authority.as_ref().unwrap();
            let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
            auth.doc.object(id).unwrap().attributes.clone()
        };
        let input = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_mut().unwrap();
        let settings = auth.doc.layers()[0].clone();
        let mut object = auth.doc.object(input).unwrap().clone();
        object.attributes.color_source = 1;
        object.attributes.color = [200, 30, 40, 255];
        let mut tx = auth.doc.begin("Set up");
        tx.replace_object(object).unwrap();
        let other = tx.add_layer_path("Other", &settings).unwrap();
        tx.commit();
        auth.set_current_layer(other).unwrap();

        let n = undos(&a);
        typed(&mut a, &format!("MakeNonPeriodic\n{}\n\n", name[0]));
        assert!(
            last(&a).contains("Made 1 surface(s) non-periodic; input kept"),
            "{}",
            last(&a)
        );
        assert_eq!(undos(&a), n + 1);
        assert_eq!((names(&a).len(), &names(&a)[0]), (2, &name[0]));
        let (source, copy) = (attributes(&a, 0), attributes(&a, 1));
        assert_eq!(copy.layer, source.layer);
        assert_ne!(copy.layer, other, "not the current layer");
        assert_eq!((copy.color_source, copy.color), (1, [200, 30, 40, 255]));
        let after = stored_surface(&a, 1);
        assert_eq!(
            after.knots[0],
            [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0]
        );
        assert_eq!(after.knots[1], before.knots[1], "V is not touched");
        assert_eq!((after.order, after.count), (before.order, before.count));
        // openNURBS itself reads the input as periodic in U and the new surface as periodic in
        // neither direction, and a saved file gives the new surface back unchanged.
        let id = |a: &super::App, k: usize| narwhal_host_document::Id(a.scene.doc.objects[k].id);
        let (old, new) = (id(&a, 0), id(&a, 1));
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        assert_eq!(doc.what(old).unwrap().facts.periodic, [true, false]);
        assert_eq!(doc.what(new).unwrap().facts.periodic, [false, false]);
        let dir = std::env::temp_dir().join(format!("nh-nonperiodic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.3dm");
        doc.save_3dm(&path).unwrap();
        let again = narwhal_host_document::Document::open_3dm(&path).unwrap();
        assert_eq!(
            again.geometry_archive(new).unwrap(),
            doc.geometry_archive(new).unwrap()
        );
        std::fs::remove_dir_all(&dir).unwrap();
        // By hand: the row at V = 0 starts at (P0 + 4 P1 + P2) / 6 = (31, 12) / 6.
        assert!(near(
            [after.cvs[0], after.cvs[1], after.cvs[2]],
            [31.0 / 6.0, 2.0, 0.0]
        ));
        // The point of a surface with unit weights: the curve along V through the points at
        // `u` of its control-point rows along U.
        let at = |s: &crate::document::NurbsSurface, (u, v): (f64, f64)| {
            let point = |order, knots: &[f64], cvs: &[f64], t| {
                narwhal_pure_core::nearest::Nurbs::new(order, knots, cvs, false)
                    .unwrap()
                    .point(t)
            };
            let across: Vec<f64> = (0..s.count[1])
                .flat_map(|j| {
                    let row: Vec<f64> = (0..s.count[0])
                        .flat_map(|i| s.cvs[(i * s.count[1] + j) * 4..][..4].to_vec())
                        .collect();
                    let [x, y, z] = point(s.order[0], &s.knots[0], &row, u);
                    [x, y, z, 1.0]
                })
                .collect();
            point(s.order[1], &s.knots[1], &across, v)
        };
        for i in 0..=20 {
            for j in 0..=10 {
                let uv = (f64::from(i) / 5.0, f64::from(j) / 5.0);
                let (p, q) = (at(&before, uv), at(&after, uv));
                assert!(
                    (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9),
                    "{uv:?}: {p:?} {q:?}"
                );
            }
        }

        // The new surface is already non-periodic: reported, and nothing changes.
        let made = names(&a)[1].clone();
        typed(&mut a, &format!("MakeNonPeriodic\n{made}\n\n"));
        assert!(
            last(&a).contains("1 surface(s) already non-periodic; nothing changed"),
            "{}",
            last(&a)
        );
        assert_eq!((names(&a).len(), undos(&a)), (2, n + 1));

        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), name, "one Undo removes the new surface");

        typed(
            &mut a,
            &format!("MakeNonPeriodic\nDeleteInput\n{}\n\n", name[0]),
        );
        assert!(last(&a).contains("input deleted"), "{}", last(&a));
        assert_eq!(names(&a).len(), 1);
        assert_ne!(names(&a), name);
        assert_eq!(stored_surface(&a, 0), after);
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), name, "one Undo brings the input back");
        assert_eq!(stored_surface(&a, 0), before);
    }

    /// Curves and surfaces go in one run and one Undo record; DeleteInput deletes only what
    /// was converted, and what was not periodic is counted.
    #[test]
    fn make_nonperiodic_takes_curves_and_surfaces_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n6,0,0\n6,6,0\n0,6,0\nClose\n");
        a.history
            .add(&mut a.scene.doc, surface_object(periodic_surface()))
            .unwrap();
        a.scene.rebuild();
        typed(&mut a, "Plane\n20,0,0\n24,3,0\n");
        let (before, n) = (names(&a), undos(&a));
        assert_eq!(before.len(), 3, "{}", last(&a));
        let plane = before[2].clone();
        typed(
            &mut a,
            &format!("MakeNonPeriodic\nDeleteInput\n{}\n\n", before.join("\n")),
        );
        assert!(
            last(&a).contains(
                "Made 1 curve(s) and 1 surface(s) non-periodic; input deleted; \
                 1 already non-periodic"
            ),
            "{}",
            last(&a)
        );
        let now = names(&a);
        assert_eq!((now.len(), undos(&a)), (3, n + 1));
        assert!(now.contains(&plane), "the plane was not converted");
        assert!(!now.contains(&before[0]) && !now.contains(&before[1]));
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), before);
    }

    /// A trimmed periodic surface is refused by name (a trimmed one that is not periodic is
    /// only counted, see the plane above), and a mesh stops the whole run.
    #[test]
    fn make_nonperiodic_refuses_trimmed_periodic_surfaces_and_meshes() {
        let Geometry::Brep { mut faces, edges } = surface_object(periodic_surface()) else {
            unreachable!()
        };
        faces[0].uv_loops = vec![Vec::new()];
        assert_eq!(
            super::nonperiodic_surface(&Geometry::Brep { faces, edges }).unwrap_err(),
            "is trimmed -- trimmed periodic surfaces are not implemented yet"
        );
        let mut a = app();
        a.history
            .add(&mut a.scene.doc, surface_object(periodic_surface()))
            .unwrap();
        a.scene.rebuild();
        typed(&mut a, "MeshPlane\nXCount=2\nYCount=2\n20,0,0\n24,4,0\n");
        let (before, n) = (names(&a), undos(&a));
        assert_eq!(before.len(), 2, "{}", last(&a));
        typed(
            &mut a,
            &format!("MakeNonPeriodic\n{}\n{}\n\n", before[0], before[1]),
        );
        assert!(
            last(&a).contains("is not a curve or a single surface; nothing changed"),
            "{}",
            last(&a)
        );
        assert_eq!((names(&a), undos(&a)), (before, n));
    }

    /// MakeUniform (#91): InterpCrv through unevenly spaced points has uneven knots; the
    /// curve is replaced in place by the same control points on evenly spaced knots over
    /// the same domain. One Undo restores it.
    #[test]
    fn make_uniform_replaces_a_curve_in_place_and_one_undo_restores_it() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(
            &mut a,
            "InterpCrv\n0,0,0\n1,0,0\n9,3,0\n10,3,0\n11,8,0\n30,9,0\n\n",
        );
        let (name, before) = (names(&a), stored(&a, 0));
        assert_eq!(name.len(), 1, "{}", last(&a));
        let n = before.knots.len();
        let (d0, d1) = (before.knots[0], before.knots[n - 1]);
        let spans = before.cvs.len() / 4 - (before.order - 1);
        let even: Vec<f64> = (0..=spans)
            .map(|i| d0 + (d1 - d0) * i as f64 / spans as f64)
            .collect();
        let interior = &before.knots[before.order - 2..n - before.order + 2];
        assert_ne!(interior, &even[..], "InterpCrv's knots are not uniform");

        typed(&mut a, &format!("MakeUniform\n{}\n\n", name[0]));
        assert!(last(&a).contains("Made 1 curve(s) uniform"), "{}", last(&a));
        assert_eq!(names(&a), name, "replaced in place");
        let after = stored(&a, 0);
        assert_eq!(after.cvs, before.cvs, "the control points stay");
        assert_eq!(after.order, before.order);
        let got = &after.knots[after.order - 2..n - after.order + 2];
        for (g, w) in got.iter().zip(&even) {
            assert!((g - w).abs() < 1e-12, "{got:?} {even:?}");
        }

        typed(&mut a, &format!("MakeUniform\n{}\n\n", name[0]));
        assert!(last(&a).contains("already uniform"), "{}", last(&a));

        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), name);
        assert_eq!(
            stored(&a, 0).knots,
            before.knots,
            "one Undo restores the knots"
        );
    }

    #[test]
    fn arc_blend_trims_both_lines_and_adds_two_exact_arcs_in_one_undo() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, "SelAll\nArcBlend\n");
        assert!(last(&a).contains("two arcs of radius 2.5"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 2, "nothing created before Enter");
        typed(&mut a, "\n");
        assert!(last(&a).contains("two-arc blend"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 4, "{:?}", a.hud.cmd.transcript());
        // The 90-degree corner splits into two 45-degree arcs of radius 2.5 on the
        // circle about (2.5, 2.5, 0): each an exact rational quadratic, midpoint
        // weight cos(pi/8).
        let arcs: Vec<usize> = (0..4)
            .filter(|k| curve(&a, *k).1.iter().any(|w| (w - 1.0).abs() > 1e-12))
            .collect();
        assert_eq!(arcs.len(), 2, "two rational arcs");
        let qm = 2.5 * (1.0 - std::f64::consts::FRAC_1_SQRT_2);
        let w = ((1.0 + std::f64::consts::FRAC_1_SQRT_2) / 2.0).sqrt();
        for k in &arcs {
            let (cvs, weights) = curve(&a, *k);
            assert_eq!(cvs.len(), 3, "one exact 45-degree arc: 3 control points");
            assert!((weights[1] - w).abs() < 1e-9, "weight={}", weights[1]);
        }
        let has = |p: P3, q: P3| {
            (0..4).any(|k| {
                let (s, e) = ends(&a, k);
                (near(s, p) && near(e, q)) || (near(s, q) && near(e, p))
            })
        };
        // The chain Q1 -> QM -> Q2: the arcs meet on the corner bisector and each
        // meets a trimmed line at its tangent point.
        assert!(has([2.5, 0.0, 0.0], [qm, qm, 0.0]), "arc 1");
        assert!(has([qm, qm, 0.0], [0.0, 2.5, 0.0]), "arc 2");
        assert!(has([10.0, 0.0, 0.0], [2.5, 0.0, 0.0]), "trimmed line 1");
        assert!(has([0.0, 2.5, 0.0], [0.0, 10.0, 0.0]), "trimmed line 2");
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l1, l2], "one Undo restores both lines");
    }

    /// ArcBlend with Join=Yes (Trim stays Yes): the trimmed pieces and the two arcs
    /// become ONE exact polycurve replacing the first input; the second input is
    /// deleted.
    #[test]
    fn arc_blend_join_makes_one_polycurve_and_deletes_the_second_input() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("ArcBlend\nJoin=Yes\n{l1}\n{l2}\n\n"));
        assert!(
            last(&a).contains("two-arc blend and joined"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let (class, what) = class_and_what(&a, 0);
        assert_eq!(class, "ON_PolyCurve", "{what}");
        // The chain runs from the first line's far end to the second's far end, and
        // the arcs inside stay rational.
        let (p, wts) = curve(&a, 0);
        assert!(near(p[0], [10.0, 0.0, 0.0]), "{:?}", p[0]);
        assert!(near(*p.last().unwrap(), [0.0, 10.0, 0.0]), "{:?}", p.last());
        assert!(
            wts.iter().any(|w| (w - 1.0).abs() > 1e-9),
            "the arcs stay rational"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l1, l2], "one Undo restores both lines");
    }

    /// The authority's class and What line of display object `k`.
    fn class_and_what(a: &super::App, k: usize) -> (String, String) {
        let auth = a.history.authority.as_ref().unwrap();
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        (
            auth.doc.object(id).unwrap().geometry.class.clone(),
            auth.what(id).unwrap(),
        )
    }

    #[test]
    fn fillet_join_makes_one_exact_polycurve_in_one_undo() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nRadius=2\nJoin=Yes\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let (class, what) = class_and_what(&a, 0);
        assert_eq!(class, "ON_PolyCurve", "{what}");
        assert!(what.starts_with("polycurve"), "{what}");
        let (p, w) = curve(&a, 0);
        assert!(w
            .iter()
            .any(|w| (w - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12));
        let ends = (p[0], *p.last().unwrap());
        assert!(
            (near(ends.0, [10.0, 0.0, 0.0]) && near(ends.1, [0.0, 10.0, 0.0]))
                || (near(ends.1, [10.0, 0.0, 0.0]) && near(ends.0, [0.0, 10.0, 0.0])),
            "{ends:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l1, l2], "one Undo restores both lines");
    }

    #[test]
    fn join_lines_and_an_arc_into_one_polycurve_that_saves_exactly() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nRadius=2\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3);
        typed(&mut a, "SelAll\nJoin\n");
        assert!(last(&a).contains("Joined 3 curves into 1"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        let (class, _) = class_and_what(&a, 0);
        assert_eq!(class, "ON_PolyCurve");
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let dir = std::env::temp_dir().join(format!("nh-join-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("j.3dm");
        let auth = a.history.authority.as_mut().unwrap();
        let before = auth.doc.geometry_archive(id).unwrap();
        auth.doc.save_3dm(&path).unwrap();
        let again = narwhal_host_document::Document::open_3dm(&path).unwrap();
        assert_eq!(again.object(id).unwrap().geometry.class, "ON_PolyCurve");
        assert_eq!(&*again.geometry_archive(id).unwrap(), &*before);
        let _ = std::fs::remove_dir_all(&dir);
        typed(&mut a, "Undo\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            3,
            "one Undo restores the three curves"
        );
    }

    /// Explode of a joined polycurve gives back each exact segment (lines as lines, the
    /// fillet arc as the same rational arc) in ONE Undo step; a circle is not exploded.
    #[test]
    fn explode_a_joined_polycurve_into_its_exact_segments_in_one_undo() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nRadius=2\n{l1}\n{l2}\n"));
        let key = |p: &(Vec<P3>, Vec<f64>)| {
            let mut v: Vec<String> =
                p.0.iter()
                    .zip(&p.1)
                    .map(|(q, w)| {
                        // within 1e-9; a shared joint CV may differ by an ulp, so -0 is 0
                        format!("{:.9} {:.9} {:.9} {:.9}", q[0], q[1], q[2], w)
                            .replace("-0.000000000", "0.000000000")
                    })
                    .collect();
            v.sort();
            v
        };
        let mut want: Vec<Vec<String>> = (0..3).map(|k| key(&curve(&a, k))).collect();
        want.sort();
        typed(&mut a, "SelAll\nJoin\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        typed(&mut a, "SelAll\nExplode\n");
        assert!(
            last(&a).contains("Exploded a curve into 3 segments."),
            "{}",
            last(&a)
        );
        let mut got: Vec<Vec<String>> = (0..3).map(|k| key(&curve(&a, k))).collect();
        got.sort();
        assert_eq!(got, want, "the segments come back exactly");
        let orders: Vec<usize> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| match &o.geometry {
                Geometry::Curve(c) => c.order,
                _ => 0,
            })
            .collect();
        assert_eq!(orders.iter().filter(|&&k| k == 2).count(), 2, "{orders:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "one Undo restores the polycurve"
        );
        let mut c = app();
        typed(&mut c, "Circle\n0,0,0\n3\n");
        typed(&mut c, "SelAll\nExplode\n");
        assert_eq!(c.scene.doc.objects.len(), 1);
        assert!(last(&c).contains("not exploded"), "{}", last(&c));
    }

    /// Join's Undo option takes back the LAST CLICKED object, not the last in the (sorted)
    /// selection; with nothing picked it says so and the command keeps asking.
    #[test]
    fn join_undo_removes_the_last_clicked_object_from_the_set() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n2,0,0\n");
        typed(&mut a, "Line\n2,0,0\n2,2,0\n");
        typed(&mut a, "Line\n8,8,0\n9,9,0\n");
        typed(&mut a, "SelNone\nJoin\nUndo\n");
        assert!(
            last(&a).contains("no selected object to undo"),
            "{}",
            last(&a)
        );
        let click = |a: &mut super::App, p: P3| {
            let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
            a.click(x, y);
        };
        click(&mut a, [1.0, 0.0, 0.0]);
        click(&mut a, [8.5, 8.5, 0.0]);
        click(&mut a, [2.0, 1.0, 0.0]);
        assert_eq!(a.scene.selected, vec![0, 1, 2]);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.selected, vec![0, 2], "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "\n");
        assert!(last(&a).contains("do not touch"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    #[test]
    fn join_two_lines_is_one_polyline_and_apart_is_refused() {
        let (mut a, _, _) = corner();
        typed(&mut a, "SelAll\nJoin\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        let (p, _) = curve(&a, 0);
        assert_eq!(p.len(), 3, "one polyline through the shared corner");
        // a member drawn the other way is reversed into the chain
        let mut r = app();
        typed(&mut r, "Line\n0,0,0\n1,0,0\n");
        typed(&mut r, "Line\n2,0,0\n1,0,0\n");
        typed(&mut r, "SelAll\nJoin\n");
        let (p, _) = curve(&r, 0);
        assert_eq!(p.len(), 3, "{p:?}");
        assert!(
            near(p[0], [0.0, 0.0, 0.0]) && near(p[2], [2.0, 0.0, 0.0]),
            "{p:?}"
        );
        let mut b = app();
        typed(&mut b, "Line\n0,0,0\n1,0,0\n");
        typed(&mut b, "Line\n5,0,0\n6,0,0\n");
        typed(&mut b, "SelAll\nJoin\n");
        assert!(last(&b).contains("do not touch"), "{}", last(&b));
        assert_eq!(b.scene.doc.objects.len(), 2);
    }

    #[test]
    fn scale2d_scale1d_and_rotate3d_transform_exactly() {
        let mut a = app();
        typed(&mut a, "Line\n1,0,1\n2,0,1\n");
        let l = names(&a)[0].clone();
        typed(&mut a, &format!("SelNone\nScale2D\n{l}\n\n0,0,0\n2\n"));
        assert_eq!(
            ends(&a, 0),
            ([2.0, 0.0, 1.0], [4.0, 0.0, 1.0]),
            "{}",
            last(&a)
        );
        typed(
            &mut a,
            &format!("SelNone\nScale1D\n{l}\n\n0,0,0\n0.5\n1,0,0\n"),
        );
        assert_eq!(
            ends(&a, 0),
            ([1.0, 0.0, 1.0], [2.0, 0.0, 1.0]),
            "{}",
            last(&a)
        );
        typed(
            &mut a,
            &format!("SelNone\nRotate3D\n{l}\n\n0,0,0\n0,0,1\n90\n"),
        );
        let (p, q) = ends(&a, 0);
        assert!(
            near(p, [0.0, 1.0, 1.0]) && near(q, [0.0, 2.0, 1.0]),
            "{p:?} {q:?} {}",
            last(&a)
        );
        typed(&mut a, "Undo\n");
        assert_eq!(ends(&a, 0), ([1.0, 0.0, 1.0], [2.0, 0.0, 1.0]));
    }

    #[test]
    fn offset_line_and_polyline_exactly_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let l = names(&a)[0].clone();
        typed(&mut a, &format!("Offset\n{l}\nDistance=2\n5,5,0\n"));
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert!(last(&a).contains("Created"), "{}", last(&a));
        let (p, q) = ends(&a, 1);
        assert!(
            near(p, [0.0, 2.0, 0.0]) && near(q, [10.0, 2.0, 0.0]),
            "{p:?} {q:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l]);
        // a polyline with a corner: one exact sharp-cornered polyline on the inside
        typed(&mut a, "Polyline\n0,0,0\n10,0,0\n10,10,0\n\n");
        let pl = names(&a)[1].clone();
        typed(&mut a, &format!("Offset\n{pl}\nDistance=1\n5,1,0\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let (p, _) = curve(&a, 2);
        assert!(
            p.iter().any(|v| near(*v, [9.0, 1.0, 0.0])),
            "the inner corner: {p:?}"
        );
    }

    #[test]
    fn split_a_line_by_a_crossing_line_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Line\n4,-5,0\n4,5,0\n");
        let n = names(&a);
        typed(&mut a, &format!("Split\n{}\n\n{}\n\n", n[0], n[1]));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let pieces: Vec<(P3, P3)> = (0..3)
            .filter(|k| a.scene.doc.objects[*k].id_string() != n[1])
            .map(|k| ends(&a, k))
            .collect();
        assert_eq!(pieces.len(), 2);
        assert!(pieces
            .iter()
            .any(|(p, q)| near(*p, [0.0, 0.0, 0.0]) && near(*q, [4.0, 0.0, 0.0])));
        assert!(pieces
            .iter()
            .any(|(p, q)| near(*p, [4.0, 0.0, 0.0]) && near(*q, [10.0, 0.0, 0.0])));
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), n, "one Undo restores the line");
    }

    #[test]
    fn trim_removes_the_picked_side_and_continues() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Line\n4,-5,0\n4,5,0\n");
        let n = names(&a);
        typed(&mut a, &format!("Trim\n{}\n\n8,0,0\n", n[1]));
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let kept = (0..2)
            .find(|k| a.scene.doc.objects[*k].id_string() != n[1])
            .expect("the trimmed line");
        let (p, q) = ends(&a, kept);
        assert!(
            near(p, [0.0, 0.0, 0.0]) && near(q, [4.0, 0.0, 0.0]),
            "{p:?} {q:?} {:?}",
            a.hud.cmd.transcript()
        );
        // nothing under the next pick: refused by name, the session goes on
        typed(&mut a, "50,50,0\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|m| m.contains("no curve under the pick")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\n");
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), n, "one Undo per pick restores the line");
    }

    #[test]
    fn trim_extend_cutting_lines_cuts_curve_and_rejects_non_line_without_opennurbs() {
        use super::super::tests::{H, W};
        use super::super::{App, Mode};
        use crate::commands::Effect;
        use crate::document::{Document, Object};
        use crate::edit::{History, DEFAULT_COLOR};
        use crate::Scene;
        use narwhal_command_core::engine::Input;

        let obj = |id: u8, geometry| Object {
            id: [id; 16],
            color: DEFAULT_COLOR,
            geometry,
        };
        let target_obj = obj(
            1,
            Geometry::Curve(crate::geom::polyline(&[[-5.0, 5.0, 0.0], [5.0, 5.0, 0.0]])),
        );
        let short_cutter_obj = obj(
            2,
            Geometry::Curve(crate::geom::polyline(&[[0.0, -1.0, 0.0], [0.0, 1.0, 0.0]])),
        );
        let arc_cutter_obj = obj(
            3,
            Geometry::Curve(
                crate::geom::arc3([0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0])
                    .expect("valid arc"),
            ),
        );
        let target_name = target_obj.id_string();
        let short_name = short_cutter_obj.id_string();
        let arc_name = arc_cutter_obj.id_string();

        let doc = Document {
            objects: vec![target_obj, short_cutter_obj, arc_cutter_obj],
            ..Default::default()
        };
        let mut scene = Scene::new(doc, W as f64, crate::ui::viewport_height(H) as f64);
        scene.maximize(true);
        let mut a = App::with_history(scene, Mode::Shaded, H, History::default());

        // Start Trim with short line cutter and default ExtendCuttingLines=No.
        a.runner.start("Trim").expect("Trim starts");
        a.runner.feed(Input::Text(&short_name));
        a.runner.feed(Input::Enter);
        while let Some(cname) = a.runner.wanted_curve() {
            let data = a.curve_data(&cname);
            a.runner.feed_curve(data);
        }

        // ExtendCuttingLines=No: does not cross target.
        a.runner.feed(Input::Point([3.0, 5.0, 0.0]));
        let pick_no = a.runner.wanted_target().expect("pick pending");
        let under_no = a.curve_under(pick_no).expect("target under pick");
        assert_eq!(under_no, target_name);
        let data_no = a.curve_data(&under_no);
        let step_no = a.runner.feed_curve(data_no);
        assert!(step_no.effect.is_none());
        assert_eq!(
            step_no.messages,
            vec![format!(
                "Trim: the cutting objects do not cross {target_name}"
            )]
        );

        // Enable ExtendCuttingLines=Yes and pick again -> cuts at (0, 5, 0).
        let opt_step = a.runner.feed(Input::Text("ExtendCuttingLines=Yes"));
        assert_eq!(
            opt_step.messages,
            vec!["ExtendCuttingLines=Yes".to_string()]
        );
        a.runner.feed(Input::Point([3.0, 5.0, 0.0]));
        let pick_yes = a.runner.wanted_target().expect("pick pending");
        let under_yes = a.curve_under(pick_yes).expect("target under pick");
        let data_yes = a.curve_data(&under_yes);
        let step_yes = a.runner.feed_curve(data_yes);
        let Some(Effect::Trim(req)) = step_yes.effect else {
            panic!("expected Trim effect, got {:?}", step_yes);
        };
        assert_eq!(req.kind, narwhal_command_core::trim::ITEM_CURVE);
        assert_eq!(req.spans.len(), 1);
        let rows: Vec<[f64; 3]> = req.spans.iter().map(|s| [s[0], s[1], 0.0]).collect();
        let kept = a.cut_curve(&target_name, &rows).expect("cut_curve");
        assert_eq!(kept.len(), 1);
        let p0 = [
            kept[0].cvs[0] / kept[0].cvs[3],
            kept[0].cvs[1] / kept[0].cvs[3],
            kept[0].cvs[2] / kept[0].cvs[3],
        ];
        let p1 = [
            kept[0].cvs[4] / kept[0].cvs[7],
            kept[0].cvs[5] / kept[0].cvs[7],
            kept[0].cvs[6] / kept[0].cvs[7],
        ];
        assert!(near(p0, [-5.0, 5.0, 0.0]), "{p0:?}");
        assert!(near(p1, [0.0, 5.0, 0.0]), "{p1:?}");
        a.runner.feed(Input::Cancel);

        // Non-line arc cutter is NOT extended even with ExtendCuttingLines=Yes.
        a.runner.start("Trim").expect("Trim starts");
        a.runner.feed(Input::Text("ExtendCuttingLines=Yes"));
        a.runner.feed(Input::Text(&arc_name));
        a.runner.feed(Input::Enter);
        while let Some(cname) = a.runner.wanted_curve() {
            let data = a.curve_data(&cname);
            a.runner.feed_curve(data);
        }
        a.runner.feed(Input::Point([3.0, 5.0, 0.0]));
        let pick_arc = a.runner.wanted_target().expect("pick pending");
        let under_arc = a.curve_under(pick_arc).expect("target under pick");
        let data_arc = a.curve_data(&under_arc);
        let step_arc = a.runner.feed_curve(data_arc);
        assert!(step_arc.effect.is_none());
        assert_eq!(
            step_arc.messages,
            vec![format!(
                "Trim: the cutting objects do not cross {target_name} (non-line cutters are not extended)"
            )]
        );
    }

    #[test]
    fn trim_extend_cutting_lines_closed_circle_without_opennurbs() {
        use super::super::tests::{H, W};
        use super::super::{App, Mode};
        use crate::commands::Effect;
        use crate::document::{Document, Object};
        use crate::edit::{History, DEFAULT_COLOR};
        use crate::Scene;
        use narwhal_command_core::engine::Input;

        let obj = |id: u8, geometry| Object {
            id: [id; 16],
            color: DEFAULT_COLOR,
            geometry,
        };
        let circle_obj = obj(
            1,
            Geometry::Curve(crate::geom::circle(
                [0.0, 0.0, 0.0],
                5.0,
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            )),
        );
        let cutter_obj = obj(
            2,
            Geometry::Curve(crate::geom::polyline(&[
                [0.0, -10.0, 0.0],
                [0.0, -7.0, 0.0],
            ])),
        );
        let circle_name = circle_obj.id_string();
        let cutter_name = cutter_obj.id_string();
        let doc = Document {
            objects: vec![circle_obj, cutter_obj],
            ..Default::default()
        };
        let mut scene = Scene::new(doc, W as f64, crate::ui::viewport_height(H) as f64);
        scene.maximize(true);
        let mut a = App::with_history(scene, Mode::Shaded, H, History::default());

        a.runner.start("Trim").expect("Trim starts");
        a.runner.feed(Input::Text("ExtendCuttingLines=Yes"));
        a.runner.feed(Input::Text(&cutter_name));
        a.runner.feed(Input::Enter);
        while let Some(cname) = a.runner.wanted_curve() {
            let data = a.curve_data(&cname);
            a.runner.feed_curve(data);
        }
        a.runner.feed(Input::Point([-5.0, 0.0, 0.0]));
        let pick = a.runner.wanted_target().expect("pick pending");
        let under = a.curve_under(pick).expect("circle under pick");
        assert_eq!(under, circle_name);
        let data = a.curve_data(&under);
        let step = a.runner.feed_curve(data);
        let Some(Effect::Trim(req)) = step.effect else {
            panic!("expected Trim effect, got {:?}", step);
        };
        assert_ne!(req.flags & narwhal_command_core::trim::TRIM_JOINED, 0);
        assert_eq!(req.spans.len(), 2);
        let rows: Vec<[f64; 3]> = req.spans.iter().map(|s| [s[0], s[1], 0.0]).collect();
        let parts = a.cut_curve(&circle_name, &rows).expect("cut_curve");
        assert_eq!(parts.len(), 2);
        let end_pt = |c: &crate::document::NurbsCurve, last: bool| {
            let idx = if last { c.cvs.len() - 4 } else { 0 };
            [
                c.cvs[idx] / c.cvs[idx + 3],
                c.cvs[idx + 1] / c.cvs[idx + 3],
                c.cvs[idx + 2] / c.cvs[idx + 3],
            ]
        };
        assert!(near(end_pt(&parts[0], false), [0.0, -5.0, 0.0]));
        assert!(near(end_pt(&parts[0], true), [5.0, 0.0, 0.0]));
        assert!(near(end_pt(&parts[1], false), [5.0, 0.0, 0.0]));
        assert!(near(end_pt(&parts[1], true), [0.0, 5.0, 0.0]));
    }

    #[test]
    fn curvature_marks_the_exact_point_and_circle_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let c = names(&a)[0].clone();
        typed(
            &mut a,
            &format!("Curvature\nMarkCurvature=Yes\n{c}\n5,0,0\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert!(
            matches!(a.scene.doc.objects[1].geometry, Geometry::Point(p) if near(p, [5.0, 0.0, 0.0]))
        );
        let (cvs, w) = curve(&a, 2);
        assert_eq!(
            cvs.len(),
            9,
            "the curvature circle is an exact rational circle"
        );
        assert!(w
            .iter()
            .any(|w| (w - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12));
        assert!(cvs
            .iter()
            .step_by(2)
            .all(|p| ((p[0] * p[0] + p[1] * p[1]).sqrt() - 5.0).abs() < 1e-9 && p[2].abs() < 1e-9));
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![c], "{:?}", a.hud.cmd.transcript());
    }

    #[test]
    fn crv_deviation_reports_the_exact_distance_and_changes_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Line\n0,1,0\n10,2,0\n");
        let n = names(&a);
        typed(&mut a, &format!("CrvDeviation\n{}\n{}\n", n[0], n[1]));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("Minimum deviation = ") && t.contains("Maximum deviation = 1.99007438"),
            "{t}"
        );
        // The deviation display: green minimum and red maximum marks on both curves,
        // plus the interval ends, each pair joined by an indicator line.
        a.sync();
        let marks = a.runner.deviation_marks();
        assert_eq!(marks.iter().filter(|m| m.2 == 1).count(), 1);
        assert_eq!(marks.iter().filter(|m| m.2 == 2).count(), 1);
        let (ma, mb, _) = marks.iter().find(|m| m.2 == 2).unwrap();
        let d = (0..3).map(|k| (ma[k] - mb[k]).powi(2)).sum::<f64>().sqrt();
        assert!((d - 1.99007438).abs() < 1e-6, "{ma:?} {mb:?}");
        let green = a
            .hud
            .marks
            .points
            .iter()
            .filter(|p| p.1 == [0.0, 0.8, 0.0, 1.0])
            .count();
        let red = a
            .hud
            .marks
            .points
            .iter()
            .filter(|p| p.1 == [0.9, 0.0, 0.0, 1.0])
            .count();
        assert!(green >= 2 && red >= 2, "{green} {red}");
        assert!(a.hud.marks.preview.len() >= marks.len());
        typed(&mut a, "\n");
        a.sync();
        assert!(a.runner.deviation_marks().is_empty());
        let red = a
            .hud
            .marks
            .points
            .iter()
            .filter(|p| p.1 == [0.9, 0.0, 0.0, 1.0])
            .count();
        assert_eq!(red, 0);
        assert_eq!(names(&a), n);
    }

    /// x range of a surface piece's exact edge control points (display object `k`), read
    /// from the document's exact form.
    fn piece_xs(a: &super::App, k: usize) -> [f64; 2] {
        let auth = a.history.authority.as_ref().unwrap();
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        assert!(
            auth.doc.object(id).unwrap().master.is_some(),
            "an exact OCCT master"
        );
        let narwhal_host_document::display::DisplayGeometry::Brep { edges, faces } =
            auth.doc.display(id).unwrap()
        else {
            panic!("not a brep")
        };
        assert_eq!(faces.len(), 1);
        let x: Vec<f64> = edges
            .iter()
            .flat_map(|e| e.cvs.chunks(4).map(|h| h[0] / h[3]).collect::<Vec<_>>())
            .collect();
        [
            x.iter().copied().fold(f64::MAX, f64::min),
            x.iter().copied().fold(f64::MIN, f64::max),
        ]
    }

    fn surfaces(a: &super::App) -> Vec<usize> {
        (0..a.scene.doc.objects.len())
            .filter(|k| !matches!(a.scene.doc.objects[*k].geometry, Geometry::Curve(_)))
            .collect()
    }

    #[test]
    fn split_and_trim_a_surface_exactly_through_occt() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n10,10,0\n");
        typed(&mut a, "Line\n4,-1,0\n4,11,0\n");
        let n = names(&a);
        typed(&mut a, &format!("Split\n{}\n\n{}\n\n", n[0], n[1]));
        let s = surfaces(&a);
        assert_eq!(s.len(), 2, "{:?}", a.hud.cmd.transcript());
        let mut spans: Vec<[f64; 2]> = s.iter().map(|k| piece_xs(&a, *k)).collect();
        spans.sort_by(|x, y| x[0].total_cmp(&y[0]));
        assert!(
            near([spans[0][0], spans[0][1], 0.0], [0.0, 4.0, 0.0]),
            "{spans:?}"
        );
        assert!(
            near([spans[1][0], spans[1][1], 0.0], [4.0, 10.0, 0.0]),
            "{spans:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), n, "one Undo restores the surface");
        // Trim: the side under the pick goes
        typed(&mut a, &format!("Trim\n{}\n\n8,5,0\n\n", n[1]));
        let s = surfaces(&a);
        assert_eq!(s.len(), 1, "{:?}", a.hud.cmd.transcript());
        let x = piece_xs(&a, s[0]);
        assert!(near([x[0], x[1], 0.0], [0.0, 4.0, 0.0]), "{x:?}");
    }

    #[test]
    fn join_adjacent_surfaces_into_one_polysurface_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n5,10,0\n");
        typed(&mut a, "Plane\n5,0,0\n10,10,0\n");
        let n = names(&a);
        typed(&mut a, "SelAll\nJoin\n");
        assert!(
            last(&a).contains("Joined 2 objects into 1"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
        let auth = a.history.authority.as_ref().unwrap();
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        assert!(
            auth.doc.object(id).unwrap().master.is_some(),
            "an exact OCCT master"
        );
        let what = auth.what(id).unwrap();
        assert!(
            what.starts_with("polysurface") && what.contains("2 faces"),
            "{what}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), n, "one Undo restores both surfaces");
    }

    fn no_osnap() -> super::App {
        let mut a = app();
        if a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        a
    }

    /// Whether the newest lines of the command window hold `text`.
    fn said(a: &super::App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
    }

    /// SubCrv at the curve prompt: curve, start, end, then the side as always. Only the part
    /// is offset, exactly; the curve itself is unchanged and one Undo takes the result away.
    #[test]
    fn offset_subcrv_offsets_only_the_picked_part() {
        let mut a = no_osnap();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let l = names(&a)[0].clone();
        typed(&mut a, "Offset\nSubCrv\n");
        assert_eq!(a.prompt(), "Select curve to temporarily shorten:");
        typed(&mut a, &format!("{l}\n"));
        assert_eq!(a.prompt(), "Start of curve:");
        typed(&mut a, "2,0,0\n");
        assert_eq!(a.prompt(), "End of curve:");
        typed(&mut a, "7,1,0\n");
        assert!(a.prompt().starts_with("Side to offset ("), "{}", a.prompt());
        typed(&mut a, "Distance=3\n5,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let (p, q) = ends(&a, 1);
        assert!(
            near(p, [2.0, 3.0, 0.0]) && near(q, [7.0, 3.0, 0.0]),
            "the second pick is taken on the curve: {p:?} {q:?}"
        );
        assert_eq!(ends(&a, 0), ([0.0; 3], [10.0, 0.0, 0.0]), "only read");
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l]);
    }

    /// A part of a circle is an exact open arc: BothSides and Cap work on it (a whole circle
    /// refuses a cap), and the cap still follows the input's layer.
    #[test]
    fn offset_subcrv_of_a_circle_is_exact_and_takes_the_other_options() {
        let mut a = no_osnap();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let c = names(&a)[0].clone();
        a.scene.selected = vec![0];
        // The side prompt has the curve already, so SubCrv goes on with the part's start.
        typed(&mut a, "Offset\nDistance=1\nBothSides=Yes\nSubCrv\n");
        assert_eq!(a.prompt(), "Start of curve:");
        typed(&mut a, "5,0,0\n0,5,0\n0,9,0\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let mut radii = Vec::new();
        for k in 1..3 {
            let (p, q) = ends(&a, k);
            let r = p[0];
            assert!(
                near(p, [r, 0.0, 0.0]) && near(q, [0.0, r, 0.0]),
                "{p:?} {q:?}"
            );
            let Geometry::Curve(c) = &a.scene.doc.objects[k].geometry else {
                panic!("a curve")
            };
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .unwrap();
            let (t0, t1) = n.domain();
            for i in 0..=16 {
                let v = n.point(t0 + (t1 - t0) * f64::from(i) / 16.0);
                assert!(
                    ((v[0] * v[0] + v[1] * v[1]).sqrt() - r).abs() < 1e-9,
                    "{v:?}"
                );
                assert!(v[0] > -1e-9 && v[1] > -1e-9, "the picked quarter: {v:?}");
            }
            radii.push(r.round());
        }
        radii.sort_by(f64::total_cmp);
        assert_eq!(radii, [4.0, 6.0]);
        let before = a.scene.doc.objects.len();
        typed(
            &mut a,
            &format!("Offset\nBothSides=No\nCap=Flat\nSubCrv\n{c}\n5,0,0\n0,5,0\n0,9,0\n"),
        );
        assert!(a.scene.doc.objects.len() > before, "{}", last(&a));
        let (p, q) = ends(&a, before);
        assert!(near(p, q), "capped to one closed outline: {p:?} {q:?}");
    }

    /// Refusals keep the command going and ask again: an object that is no curve, and two
    /// places that leave no part. Esc leaves nothing behind.
    #[test]
    fn offset_subcrv_refuses_by_name_and_asks_again() {
        let mut a = no_osnap();
        typed(&mut a, "Plane\n0,0,0\n5,5,0\n");
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let n = names(&a);
        typed(&mut a, &format!("Offset\nSubCrv\n{}\n", n[0]));
        assert!(
            said(&a, "Offset: SubCrv needs a curve, and"),
            "{}",
            last(&a)
        );
        assert_eq!(a.prompt(), "Select curve to temporarily shorten:");
        typed(&mut a, &format!("{}\n4,0,0\n4,2,0\n", n[1]));
        assert!(
            said(&a, "Offset: the picked span could not be cut"),
            "{}",
            last(&a)
        );
        assert_eq!(a.prompt(), "Start of curve:");
        typed(&mut a, "4,0,0\n8,0,0\n5,-5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let (p, q) = ends(&a, 2);
        assert!(near(p, [4.0, -1.0, 0.0]) && near(q, [8.0, -1.0, 0.0]));
        // Enter at a place cancels, as at the other commands' SubCrv prompts.
        typed(&mut a, &format!("Offset\nSubCrv\n{}\n\n", n[1]));
        assert!(said(&a, "Offset cancelled"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    #[test]
    fn offset_cap_goes_on_the_input_layer() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let l = names(&a)[0].clone();
        let auth = a.history.authority.as_mut().unwrap();
        let home = auth.doc.layers()[0].id;
        let settings = auth.doc.layers()[0].clone();
        let mut tx = auth.doc.begin("Layer");
        let other = tx.add_layer_path("Other", &settings).unwrap();
        tx.commit();
        auth.set_current_layer(other).unwrap();
        let layer_of = |a: &super::App, k: usize| {
            let auth = a.history.authority.as_ref().unwrap();
            let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
            auth.doc.object(id).unwrap().attributes.layer
        };
        typed(&mut a, &format!("Offset\n{l}\nDistance=1\n5,5,0\n"));
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_eq!(layer_of(&a, 1), other, "no Cap: the current layer");
        typed(
            &mut a,
            &format!("Offset\n{l}\nCap=Flat\nDistance=1\n5,5,0\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert_eq!(layer_of(&a, 2), home, "Cap: the input's layer");
    }

    #[test]
    fn split_and_trim_a_polysurface_keep_it_one_polysurface() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n5,10,0\n");
        typed(&mut a, "Plane\n5,0,0\n10,10,0\n");
        typed(&mut a, "SelAll\nJoin\n");
        typed(&mut a, "SelNone\n");
        typed(&mut a, "Line\n7,-1,0\n7,11,0\n");
        let n = names(&a);
        typed(&mut a, &format!("Split\n{}\n\n{}\n\n", n[0], n[1]));
        let faces = |a: &super::App| {
            let auth = a.history.authority.as_ref().unwrap();
            let mut f: Vec<usize> = surfaces(a)
                .iter()
                .map(|k| {
                    let id = narwhal_host_document::Id(a.scene.doc.objects[*k].id);
                    match auth.doc.display(id).unwrap() {
                        narwhal_host_document::display::DisplayGeometry::Brep { faces, .. } => {
                            faces.len()
                        }
                        g => panic!("{g:?}"),
                    }
                })
                .collect();
            f.sort();
            f
        };
        assert_eq!(faces(&a), vec![1, 2], "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), n);
        typed(&mut a, &format!("Trim\n{}\n\n9,5,0\n\n", n[1]));
        assert_eq!(faces(&a), vec![2], "{:?}", a.hud.cmd.transcript());
    }

    #[cfg(feature = "exact")]
    #[test]
    fn trim_finds_a_recipe_solid_under_the_pick() {
        let mut a = app();
        typed(&mut a, "Cylinder\n1,2,0\n2\n5\n");
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Solid(_)
        ));
        typed(&mut a, "Line\n-2,2,5\n4,2,5\n");
        let n = names(&a);
        typed(&mut a, &format!("Trim\n{}\n\n1,3,5\n\n", n[1]));
        let t = a.hud.cmd.transcript().join("\n");
        // The host received the solid: a curve on one face cannot separate it, so the
        // exact splitter refuses it by name (not "nothing trimmable under the pick").
        assert!(t.contains("do not separate it exactly"), "{t}");
        assert_eq!(names(&a), n);
    }

    #[test]
    fn split_isocurve_cuts_a_surface_along_its_own_isocurves() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n10,10,0\n");
        let n = names(&a);
        typed(
            &mut a,
            &format!("Split\n{}\n\nIsocurve\nDirection\nBoth\n4,6,0\n\n", n[0]),
        );
        assert_eq!(surfaces(&a).len(), 4, "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), n);
        typed(
            &mut a,
            &format!("Split\n{}\n\nShrink=Yes\nIsocurve\n4,6,0\n\n", n[0]),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Shrink=Yes is not implemented"), "{t}");
        assert_eq!(names(&a), n);
    }

    #[test]
    fn curvature_on_a_surface_marks_its_exact_principal_circle() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n10,10,0\n");
        // Its face becomes an exact quarter cylinder of radius 5 about the z axis.
        let Geometry::Brep { faces, .. } = &mut a.scene.doc.objects[0].geometry else {
            panic!()
        };
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let mut cvs = Vec::new();
        for (p, wt) in [([5.0, 0.0], 1.0), ([5.0, 5.0], w), ([0.0, 5.0], 1.0)] {
            for z in [0.0, 10.0] {
                cvs.extend([p[0] * wt, p[1] * wt, z * wt, wt]);
            }
        }
        faces[0].surface = crate::document::NurbsSurface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 1.0]],
            cvs,
            rational: true,
        };
        faces[0].planar = false;
        let s = names(&a)[0].clone();
        typed(
            &mut a,
            &format!("Curvature\nMarkCurvature=Yes\n{s}\n5,0,5\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        let circles: Vec<_> = (1..a.scene.doc.objects.len())
            .filter(|&k| matches!(a.scene.doc.objects[k].geometry, Geometry::Curve(_)))
            .map(|k| curve(&a, k).0)
            .collect();
        assert!(
            circles.iter().any(|c| c.iter().step_by(2).all(|p| {
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - 5.0).abs() < 1e-9 && (p[2] - 5.0).abs() < 1e-9
            })),
            "{t}"
        );
    }

    #[test]
    fn rounded_rectangle_is_one_exact_curve_of_lines_and_quarter_circles() {
        let mut a = app();
        typed(&mut a, "Rectangle\nRounded\n0,0,0\n10,6,0\n2\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!("{:?}", a.scene.doc.objects[0].geometry)
        };
        assert!(c.rational && c.order == 3);
        assert_eq!(c.cvs.len() / 4, 17);
        // Every point of the curve lies on the rounded outline: on a side, or exactly r from
        // its corner arc's centre.
        let centres = [[2.0, 2.0], [8.0, 2.0], [8.0, 4.0], [2.0, 4.0]];
        let pts = crate::tess::sample_curve(c, 1000.0);
        assert!(pts.len() > 40);
        for p in pts {
            let on_side = (p[1].abs() < 1e-9 || (p[1] - 6.0).abs() < 1e-9)
                && (2.0..=8.0).contains(&p[0])
                || (p[0].abs() < 1e-9 || (p[0] - 10.0).abs() < 1e-9) && (2.0..=4.0).contains(&p[1]);
            let on_arc = centres.iter().any(|q| {
                (((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt() - 2.0).abs() < 1e-9
            });
            assert!(on_side || on_arc, "{p:?}");
        }
        typed(&mut a, "Rectangle\nRounded\n0,0,0\n10,6,0\n4\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "a radius past half the short side is refused"
        );
        let quad = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 6.0, 0.0],
            [0.0, 6.0, 0.0],
        ];
        assert!(super::rounded_rectangle(quad, 3.0).is_ok());
        assert!(super::rounded_rectangle(quad, 3.5).is_err());
    }

    /// ConvertToSingleSpans (#1287): a multi-span interpolated cubic is split exactly
    /// into its spans (the input kept by default), and ONE Undo restores the document.
    #[test]
    fn convert_to_single_spans_splits_exactly_and_one_undo_restores() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "the document authority needs the openNURBS glue; this test must not skip"
        );
        let mut a = app();
        typed(&mut a, "New\n");
        typed(&mut a, "Curve\n0,0,0\n1,2,0\n2,-1,0\n3,2,0\n4,0,0\n\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let name = names(&a)[0].clone();
        let Geometry::Curve(before) = a.scene.doc.objects[0].geometry.clone() else {
            panic!("not a curve")
        };
        assert!(before.knots.len() > 6, "a multi-span interpolated cubic");
        let count = before.cvs.len() / 4;
        let order = before.order;
        let spans = (0..=count - order)
            .filter(|&s| before.knots[s + order - 1] > before.knots[s + order - 2])
            .count();
        assert!(spans > 1, "{spans}");
        typed(&mut a, &format!("ConvertToSingleSpans\n{name}\n\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(last(&a).contains("single-span curve(s)"), "{t}");
        // The input is kept by default; each span is its own clamped Bezier.
        assert_eq!(a.scene.doc.objects.len(), 1 + spans, "{t}");
        assert_eq!(names(&a)[0], name, "the input is kept");
        for k in 1..=spans {
            assert_eq!(curve(&a, k).0.len(), order, "span {k} is one Bezier");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "one Undo record");
        let Geometry::Curve(undone) = &a.scene.doc.objects[0].geometry else {
            panic!("not a curve")
        };
        assert_eq!(undone.cvs, before.cvs, "one Undo restores the curve");
        assert_eq!(undone.knots, before.knots);
        assert_eq!(names(&a), vec![name.clone()]);
        // DeleteInput=Yes removes the source in the same Undo record.
        typed(
            &mut a,
            &format!("ConvertToSingleSpans\nDeleteInput\n{name}\n\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), spans, "{}", last(&a));
        assert!(!names(&a).contains(&name), "the input is deleted");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "one Undo record");
        assert_eq!(names(&a), vec![name]);
    }

    /// A curve already in single-span form is reported and left untouched.
    #[test]
    fn convert_to_single_spans_reports_an_already_single_span_curve() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "the document authority needs the openNURBS glue; this test must not skip"
        );
        let mut a = app();
        typed(&mut a, "New\n");
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        let name = names(&a)[0].clone();
        typed(&mut a, &format!("ConvertToSingleSpans\n{name}\n\n"));
        assert!(last(&a).contains("already single span"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(names(&a), vec![name]);
    }

    /// Two multi-span curves on different layers: each source's pieces land on its own
    /// source's layer, all in ONE Undo record.
    #[test]
    fn convert_to_single_spans_keeps_each_sources_layer_in_one_undo() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "the document authority needs the openNURBS glue; this test must not skip"
        );
        let mut a = app();
        typed(&mut a, "New\n");
        let curve_text = "Curve\n0,0,0\n1,2,0\n2,-1,0\n3,2,0\n4,0,0\n\n";
        typed(&mut a, curve_text);
        let other = a
            .history
            .authority
            .as_mut()
            .unwrap()
            .new_layer(narwhal_host_document::Id::NIL)
            .unwrap();
        a.history
            .authority
            .as_mut()
            .unwrap()
            .set_current_layer(other)
            .unwrap();
        typed(&mut a, "Curve\n0,10,0\n1,12,0\n2,9,0\n3,12,0\n4,10,0\n\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let n = names(&a);
        let layer_of = |a: &super::App, k: usize| {
            let auth = a.history.authority.as_ref().unwrap();
            let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
            auth.doc.object(id).unwrap().attributes.layer
        };
        let (home, second) = (layer_of(&a, 0), layer_of(&a, 1));
        assert_ne!(home, second, "the two sources are on different layers");
        let spans_of = |a: &super::App, k: usize| {
            let Geometry::Curve(c) = &a.scene.doc.objects[k].geometry else {
                panic!("not a curve")
            };
            let count = c.cvs.len() / 4;
            let order = c.order;
            (0..=count - order)
                .filter(|&s| c.knots[s + order - 1] > c.knots[s + order - 2])
                .count()
        };
        let (spans0, spans1) = (spans_of(&a, 0), spans_of(&a, 1));
        assert!(spans0 > 1 && spans1 > 1, "{spans0} {spans1}");
        typed(
            &mut a,
            &format!("ConvertToSingleSpans\n{}\n{}\n\n", n[0], n[1]),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert_eq!(a.scene.doc.objects.len(), 2 + spans0 + spans1, "{t}");
        let mut k = 2;
        for _ in 0..spans0 {
            assert_eq!(layer_of(&a, k), home, "piece {k} stays on source 0's layer");
            k += 1;
        }
        for _ in 0..spans1 {
            assert_eq!(
                layer_of(&a, k),
                second,
                "piece {k} stays on source 1's layer"
            );
            k += 1;
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "one Undo record");
        assert_eq!(names(&a), n);
        assert_eq!((layer_of(&a, 0), layer_of(&a, 1)), (home, second));
    }

    /// MakePeriodic (#1288): a closed clamped cubic becomes periodic, sampling
    /// within 1e-9 of the input (the input kept by default), and ONE Undo
    /// restores the document. With DeleteInput=Yes the input is removed in the
    /// same Undo record.
    #[test]
    fn make_periodic_converts_a_closed_cubic_exactly_and_one_undo_restores() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "the document authority needs the openNURBS glue; this test must not skip"
        );
        let mut a = app();
        typed(&mut a, "New\n");
        // A closed clamped cubic: the typed Curve command would read a
        // repeated closing point as a periodic curve, so the closed
        // non-periodic form is added exactly as document geometry.
        // C2 seam (see the pure_core fixture), so an exact periodic form exists.
        let points: [[f64; 3]; 9] = [
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [3.0, 1.0, 0.0],
            [3.0, 4.0, 0.0],
            [0.0, 6.0, 0.0],
            [-3.0, 4.0, 0.0],
            [-9.0, 1.0, 0.0],
            [-2.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        let name = a
            .history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(crate::document::NurbsCurve {
                    order: 4,
                    knots: vec![0., 0., 0., 1., 2., 3., 4., 5., 6., 6., 6.],
                    cvs: points
                        .iter()
                        .flat_map(|p| [p[0], p[1], p[2], 1.0])
                        .collect(),
                    rational: false,
                }),
            )
            .unwrap();
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let Geometry::Curve(before) = a.scene.doc.objects[0].geometry.clone() else {
            panic!("not a curve")
        };
        assert_eq!(before.order, 4, "a cubic");
        assert_eq!(
            before.knots,
            vec![0., 0., 0., 1., 2., 3., 4., 5., 6., 6., 6.]
        );
        typed(&mut a, &format!("MakePeriodic\n{name}\n\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(last(&a).contains("Made 1 curve(s) periodic"), "{t}");
        assert!(last(&a).contains("input kept"), "{t}");
        // The input is kept; the periodic curve is a new object.
        assert_eq!(a.scene.doc.objects.len(), 2, "{t}");
        assert_eq!(names(&a)[0], name, "the input is kept");
        let Geometry::Curve(after) = a.scene.doc.objects[1].geometry.clone() else {
            panic!("not a curve")
        };
        // Periodic in openNURBS' sense: the last degree control points repeat
        // the first degree (in reverse pairing).
        let n = after.cvs.len() / 4;
        let p = after.order - 1;
        for j in 0..p {
            assert_eq!(
                &after.cvs[(p - 1 - j) * 4..(p - j) * 4],
                &after.cvs[(n - 1 - j) * 4..(n - j) * 4],
                "wrapped control point {j}"
            );
        }
        // Same shape: samples at matching parameters agree within 1e-9.
        let src = narwhal_pure_core::nearest::Nurbs::new(
            before.order,
            &before.knots,
            &before.cvs,
            before.rational,
        )
        .unwrap();
        let dst = narwhal_pure_core::nearest::Nurbs::new(
            after.order,
            &after.knots,
            &after.cvs,
            after.rational,
        )
        .unwrap();
        assert_eq!(dst.domain(), src.domain());
        let (t0, t1) = src.domain();
        for i in 0..=100 {
            let t = t0 + (t1 - t0) * i as f64 / 100.0;
            let (pa, pb) = (src.point(t), dst.point(t));
            let d = (0..3).map(|c| (pa[c] - pb[c]).powi(2)).sum::<f64>().sqrt();
            assert!(d < 1e-9, "at {t}: {pb:?} != {pa:?} (d={d})");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "one Undo record");
        let Geometry::Curve(undone) = &a.scene.doc.objects[0].geometry else {
            panic!("not a curve")
        };
        assert_eq!(undone.cvs, before.cvs, "one Undo restores the curve");
        assert_eq!(undone.knots, before.knots);
        assert_eq!(names(&a), vec![name.clone()]);
        // DeleteInput=Yes removes the source in the same Undo record.
        typed(&mut a, &format!("MakePeriodic\nDeleteInput\n{name}\n\n"));
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert!(!names(&a).contains(&name), "the input is deleted");
        let Geometry::Curve(made) = &a.scene.doc.objects[0].geometry else {
            panic!("not a curve")
        };
        assert_eq!(made.order, 4, "the periodic curve keeps the degree");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "one Undo record");
        assert_eq!(names(&a), vec![name]);
    }

    /// An open curve is refused by name and left untouched.
    #[test]
    fn make_periodic_refuses_an_open_curve_by_name() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "the document authority needs the openNURBS glue; this test must not skip"
        );
        let mut a = app();
        typed(&mut a, "New\n");
        typed(&mut a, "Curve\n0,0,0\n1,2,0\n2,-1,0\n3,2,0\n4,0,0\n\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let name = names(&a)[0].clone();
        let Geometry::Curve(before) = a.scene.doc.objects[0].geometry.clone() else {
            panic!("not a curve")
        };
        typed(&mut a, &format!("MakePeriodic\n{name}\n\n"));
        assert!(last(&a).contains("is open"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(names(&a), vec![name]);
        let Geometry::Curve(still) = &a.scene.doc.objects[0].geometry else {
            panic!("not a curve")
        };
        assert_eq!(still.cvs, before.cvs, "an open curve is not altered");
        assert_eq!(still.knots, before.knots);
    }

    /// A curve already periodic is reported and left untouched.
    #[test]
    fn make_periodic_reports_an_already_periodic_curve() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "the document authority needs the openNURBS glue; this test must not skip"
        );
        let mut a = app();
        typed(&mut a, "New\n");
        typed(&mut a, "Curve\n0,0,0\n1,0,0\n1,1,0\n0,1,0\nClose\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let name = names(&a)[0].clone();
        typed(&mut a, &format!("MakePeriodic\n{name}\n\n"));
        assert!(last(&a).contains("already periodic"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(names(&a), vec![name]);
    }

    #[test]
    fn divide_splits_exactly_and_groups_its_output_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let l = names(&a)[0].clone();
        typed(&mut a, &format!("Divide\nSplit=Yes\n{l}\n\n4\n"));
        let t = a.hud.cmd.transcript().join("\n");
        let mut spans: Vec<[i64; 2]> = (0..a.scene.doc.objects.len())
            .map(|k| {
                let (p, _) = curve(&a, k);
                [p[0][0], p.last().unwrap()[0]].map(|x| (x * 1e9).round() as i64)
            })
            .collect();
        spans.sort();
        let g = 1_000_000_000_i64;
        let want: Vec<[i64; 2]> = (0..4)
            .map(|i| [i * 25 * g / 10, (i + 1) * 25 * g / 10])
            .collect();
        assert_eq!(spans, want, "{t}");
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l.clone()], "one Undo record");
        // GroupOutput: the points join ONE new group.
        typed(&mut a, &format!("Divide\nGroupOutput=Yes\n{l}\n\n4\n"));
        let auth = a.history.authority.as_ref().unwrap();
        let groups = auth.doc.groups().to_vec();
        assert_eq!(groups.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert_eq!(auth.doc.group_members(groups[0].id).len(), 5);
    }

    /// Reference help (Divide): "Click the curve to start measuring from the other end".
    /// A line 0..10 clicked near x=10, Length 4: points at 10, 6, 2. Clicked near x=0 the
    /// points are at 0, 4, 8; a typed name measures from the start.
    #[test]
    fn divide_length_measures_from_the_clicked_end() {
        let xs = |a: &super::super::App| {
            let mut v: Vec<i64> = a
                .scene
                .doc
                .objects
                .iter()
                .filter_map(|o| match o.geometry {
                    Geometry::Point(p) => Some((p[0] * 1e9).round() as i64),
                    _ => None,
                })
                .collect();
            v.sort_unstable();
            v
        };
        let g = 1_000_000_000_i64;
        for (at, want) in [(9.5, [2 * g, 6 * g, 10 * g]), (0.5, [0, 4 * g, 8 * g])] {
            let mut a = app();
            typed(&mut a, "Line\n0,0,0\n10,0,0\n");
            typed(&mut a, "SelNone\nDivide\nLength\n");
            let (x, y) = crate::snap::project(a.scene.camera(), [at, 0.0, 0.0]).unwrap();
            a.click(x, y);
            typed(&mut a, "\n4\n");
            assert_eq!(xs(&a), want, "{:?}", a.hud.cmd.transcript());
        }
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let l = names(&a)[0].clone();
        typed(&mut a, &format!("SelNone\nDivide\nLength\n{l}\n\n4\n"));
        assert_eq!(xs(&a), [0, 4 * g, 8 * g], "{:?}", a.hud.cmd.transcript());
    }

    #[test]
    fn scale_rigid_moves_by_the_tight_box_centre_and_keeps_the_shape() {
        let mut a = app();
        // A 120 degree arc: its control hull reaches y = 2/sqrt 3, its tight box only y = 1,
        // so the tight centre is (0.25, 0.5).
        let h = 0.75_f64.sqrt();
        typed(&mut a, &format!("Arc\n0,0,0\n1,0,0\n-0.5,{h},0\n"));
        let n = names(&a)[0].clone();
        let (before, _) = curve(&a, 0);
        typed(
            &mut a,
            &format!("SelNone\nScale\n{n}\n\nRigid=Yes\n0,0,0\n2\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        let (after, _) = curve(&a, 0);
        assert!(near(after[0], [1.25, 0.5, 0.0]), "{after:?}\n{t}");
        assert!(
            near(*after.last().unwrap(), [-0.25, 0.5 + h, 0.0]),
            "{after:?}"
        );
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        for p in crate::tess::sample_curve(c, 1000.0) {
            let r = ((p[0] - 0.25).powi(2) + (p[1] - 0.5).powi(2)).sqrt();
            assert!(
                (r - 1.0).abs() < 1e-9 && p[2].abs() < 1e-12,
                "{p:?}: same radius-1 arc"
            );
        }
        typed(&mut a, "Undo\n");
        assert!(near(curve(&a, 0).0[0], before[0]), "one Undo record");
        // Copy=Yes: the copy moves, the source stays.
        typed(
            &mut a,
            &format!("SelNone\nScale\n{n}\n\nCopy=Yes\nRigid=Yes\n0,0,0\n2\n\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert!(near(curve(&a, 0).0[0], before[0]));
        assert!(near(curve(&a, 1).0[0], [1.25, 0.5, 0.0]));
    }

    #[test]
    fn curvature_on_a_polysurface_measures_the_face_nearest_each_pick() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n10,10,0\n");
        let Geometry::Brep { faces, .. } = &mut a.scene.doc.objects[0].geometry else {
            panic!()
        };
        // A second face: an exact quarter cylinder of radius 5 about the z axis.
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let mut cvs = Vec::new();
        for (p, wt) in [([5.0, 0.0], 1.0), ([5.0, 5.0], w), ([0.0, 5.0], 1.0)] {
            for z in [0.0, 10.0] {
                cvs.extend([p[0] * wt, p[1] * wt, z * wt, wt]);
            }
        }
        let mut f = faces[0].clone();
        f.surface = crate::document::NurbsSurface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 1.0]],
            cvs,
            rational: true,
        };
        f.planar = false;
        faces.push(f);
        let s = names(&a)[0].clone();
        typed(
            &mut a,
            &format!("Curvature\nMarkCurvature=Yes\n{s}\n8,8,0\n"),
        );
        typed(
            &mut a,
            &format!("Curvature\nMarkCurvature=Yes\n{s}\n5,0,5\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        let circles: Vec<_> = (1..a.scene.doc.objects.len())
            .filter(|&k| matches!(a.scene.doc.objects[k].geometry, Geometry::Curve(_)))
            .map(|k| curve(&a, k).0)
            .collect();
        // the cylinder pick: its radius-5 circle; the plane pick adds no circle (k = 0)
        assert!(
            circles.iter().any(|c| c.iter().step_by(2).all(|p| {
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - 5.0).abs() < 1e-9 && (p[2] - 5.0).abs() < 1e-9
            })),
            "{t}"
        );
        let points: Vec<_> = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect();
        assert!(
            points.iter().any(|p| near(*p, [8.0, 8.0, 0.0])),
            "{points:?}\n{t}"
        );
        assert!(
            points.iter().any(|p| near(*p, [5.0, 0.0, 5.0])),
            "{points:?}\n{t}"
        );
    }

    /// A one-face planar Brep: a 10 x 20 rectangle in the XY plane.
    fn plane_brep() -> Geometry {
        Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: crate::document::NurbsSurface {
                    order: [2, 2],
                    count: [2, 2],
                    knots: [vec![0.0, 10.0], vec![0.0, 20.0]],
                    cvs: vec![
                        0.0, 0.0, 0.0, 1.0, 0.0, 20.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0, 10.0, 20.0,
                        0.0, 1.0,
                    ],
                    rational: false,
                },
                planar: true,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    fn add_plane(a: &mut super::App) -> String {
        a.scene.doc.objects.push(crate::document::Object {
            id: [7; 16],
            color: crate::edit::DEFAULT_COLOR,
            geometry: plane_brep(),
        });
        a.scene.selected = vec![0];
        a.scene.doc.objects[0].id_string()
    }

    /// EvaluateUVPt reports the exact (u, v) of the pick on the nearest face, raw or
    /// normalized, and CreatePoint=No creates nothing.
    #[test]
    fn evaluate_uv_pt_reports_the_exact_parameters() {
        let mut a = app();
        add_plane(&mut a);
        typed(&mut a, "EvaluateUVPt\n5,5,0\n");
        assert_eq!(
            last(&a),
            "Surface parameters: u = 5.000000, v = 5.000000    \
             Point = (5.000000, 5.000000, 0.000000)"
        );
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "CreatePoint=No changes nothing"
        );
        assert_eq!(a.prompt(), "Command:");
        typed(&mut a, "EvaluateUVPt\nNormalized=Yes\n5,5,0\n");
        assert_eq!(
            last(&a),
            "Surface normalized parameters: u = 0.500000, v = 0.250000    \
             Point = (5.000000, 5.000000, 0.000000)"
        );
    }

    /// EvaluateUVPt refuses a target that is not a surface by name, changing nothing.
    #[test]
    fn evaluate_uv_pt_refuses_a_curve_target() {
        let mut a = app();
        a.scene.doc.objects.push(crate::document::Object {
            id: [9; 16],
            color: crate::edit::DEFAULT_COLOR,
            geometry: Geometry::Curve(crate::geom::polyline(&[[0.0; 3], [1.0, 0.0, 0.0]])),
        });
        a.scene.selected = vec![0];
        typed(&mut a, "EvaluateUVPt\n0.5,0,0\n");
        assert!(
            last(&a).contains("is not a surface or polysurface"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(a.prompt(), "Command:");
    }

    /// CreatePoint=Yes adds the evaluated point as ONE Undo step.
    #[cfg(has_opennurbs)]
    #[test]
    fn evaluate_uv_pt_create_point_is_one_undo_step() {
        let mut a = app();
        add_plane(&mut a);
        // The authoritative document holds the plane before the command runs, so Undo
        // has exactly the point to take back.
        a.history.authority = None;
        a.ensure_authority().unwrap();
        typed(&mut a, "EvaluateUVPt\nCreatePoint=Yes\n5,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", last(&a));
        assert!(
            matches!(a.scene.doc.objects[1].geometry, Geometry::Point(p) if near(p, [5.0, 5.0, 0.0])),
            "{:?}",
            a.scene.doc.objects[1].geometry
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "one Undo removes the point");
    }
}
