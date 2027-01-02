// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact solid commands of the native host: `BooleanSplit` (OURS: the pieces of solids
//! split by cutters -- the exact OCCT DIFFERENCE and the exact common part, each separated
//! into its solids) and `CreateSolid` (OURS: the closed solids that surfaces and
//! polysurfaces enclose, through a geometry_core `BOPAlgo_MakerVolume` entry).
//!
//! Every piece is exact OCCT geometry, never facets: a piece that is the whole of its
//! Boolean keeps that Boolean's recipe tree (it rebuilds and composes); a Boolean that
//! falls apart into several solids gives each solid as its exact BinTools master. Every
//! operand and every piece is asserted closed (airtight); anything else is refused by
//! name and nothing changes. The build runs on the exact worker in a live session
//! (`boolean_bg`) and is published as ONE Undo step.
use super::boolean_bg::Built;
use crate::document::{Document, Geometry};
use crate::exact::Source;
use narwhal_command_core::surface_cmds::{self as sc, SurfaceRequest};

/// The BinTools format of a separated piece (the document's default).
#[cfg_attr(not(feature = "exact"), allow(dead_code))]
const PIECE_FORMAT: u32 = 4;

/// The exact solid and colour of the object `name`.
pub(super) fn solid_named(
    doc: &Document,
    cmd: &str,
    name: &str,
) -> Result<(Source, [u8; 4]), String> {
    match doc.objects.iter().find(|o| o.id_string() == name) {
        Some(o) => match &o.geometry {
            Geometry::Solid(s) => Ok((s.clone(), o.color)),
            _ => Err(format!(
                "{cmd}: {name} is not a surface or polysurface -- nothing changed"
            )),
        },
        None => Err(format!("{cmd}: {name} is no longer in the document")),
    }
}

/// The exact OCCT shape of the object `name` for CreateSolid, and its colour: an OCCT solid
/// as it is, or an openNURBS surface / polysurface rebuilt face for face as the exact
/// `brep_data` recipe (each face its own NURBS surface, bounded by its own 3-D trim edges,
/// the faces sewn). Reference help: CreateSolid takes surfaces and polysurfaces.
#[cfg_attr(not(feature = "exact"), allow(dead_code))]
fn shape_named(doc: &Document, cmd: &str, name: &str) -> Result<(Vec<u8>, [u8; 4]), String> {
    let o = doc
        .objects
        .iter()
        .find(|o| o.id_string() == name)
        .ok_or_else(|| format!("{cmd}: {name} is no longer in the document"))?;
    match &o.geometry {
        Geometry::Solid(s) => Ok((crate::exact::brep_bytes(s)?, o.color)),
        Geometry::Brep { faces, .. } if !faces.is_empty() => {
            let recipe =
                brep_recipe(faces).map_err(|e| format!("{cmd}: {name}: {e} -- nothing changed"))?;
            let bytes = crate::exact::replay(&recipe.to_string()).map_err(|e| {
                format!("{cmd}: {name}: OCCT could not rebuild it exactly ({e}) -- nothing changed")
            })?;
            Ok((bytes, o.color))
        }
        _ => Err(format!(
            "{cmd}: {name} is not a surface or polysurface -- nothing changed"
        )),
    }
}

/// Euclidean poles and weights of homogeneous CVs.
fn euclidean(cvs: &[f64]) -> (Vec<[f64; 3]>, Vec<f64>) {
    cvs.chunks(4)
        .map(|c| ([c[0] / c[3], c[1] / c[3], c[2] / c[3]], c[3]))
        .unzip()
}

fn curve_json(c: &crate::document::NurbsCurve) -> serde_json::Value {
    let (poles, weights) = euclidean(&c.cvs);
    serde_json::json!({"degree": c.order - 1, "poles": poles, "weights": weights,
        "knots": c.knots, "periodic": false})
}

fn clamped(knots: &[f64], order: usize) -> bool {
    let (d, n) = (order - 1, knots.len());
    n >= 2 * d
        && knots[..d].iter().all(|k| *k == knots[0])
        && knots[n - d..].iter().all(|k| *k == knots[n - 1])
}

/// The `brep_data` recipe of openNURBS faces: untrimmed faces bounded by their four
/// boundary isocurves (exact: rows of the control net), trimmed faces by their 3-D loop
/// edges chained head to tail. Anything else is refused by name, never approximated.
fn brep_recipe(faces: &[crate::document::Face]) -> Result<serde_json::Value, String> {
    use crate::document::NurbsCurve;
    let (mut edges, mut out) = (Vec::new(), Vec::new());
    for (f, face) in faces.iter().enumerate() {
        let s = &face.surface;
        if !clamped(&s.knots[0], s.order[0]) || !clamped(&s.knots[1], s.order[1]) {
            return Err(format!(
                "face {f} is a periodic (unclamped) surface, which is not implemented yet"
            ));
        }
        let [nu, nv] = s.count;
        let cv = |i: usize, j: usize| s.cvs[(i * nv + j) * 4..(i * nv + j) * 4 + 4].to_vec();
        let (poles, weights): (Vec<Vec<[f64; 3]>>, Vec<Vec<f64>>) = (0..nu)
            .map(|i| euclidean(&(0..nv).flat_map(|j| cv(i, j)).collect::<Vec<_>>()))
            .unzip();
        let loops: Vec<Vec<NurbsCurve>> = if face.outer_loop.is_empty() {
            if !face.uv_loops.is_empty() {
                return Err(format!(
                    "face {f} is trimmed but carries no 3-D trim edges; not implemented yet"
                ));
            }
            let row = |pick: &dyn Fn(usize) -> Vec<f64>, n: usize, dir: usize| NurbsCurve {
                order: s.order[dir],
                knots: s.knots[dir].clone(),
                cvs: (0..n).flat_map(pick).collect(),
                rational: s.rational,
            };
            vec![vec![
                row(&|i| cv(i, 0), nu, 0),
                row(&|j| cv(nu - 1, j), nv, 1),
                row(&|i| cv(i, nv - 1), nu, 0),
                row(&|j| cv(0, j), nv, 1),
            ]]
        } else {
            std::iter::once(face.outer_loop.clone())
                .chain(face.inner_loops.iter().cloned())
                .collect()
        };
        let mut json_loops = Vec::new();
        for (l, curves) in loops.iter().enumerate() {
            let ends: Vec<(P3, P3, f64)> = curves
                .iter()
                .map(|c| {
                    let p = crate::tess::sample_curve(c, 0.0);
                    let len = p.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>();
                    (p[0], p[p.len() - 1], len)
                })
                .collect();
            let size = ends.iter().map(|e| e.2).sum::<f64>().max(1e-9);
            let tol = 1e-7 * size.max(1.0);
            let mut trims = Vec::new();
            let mut at: Option<P3> = None;
            for (k, c) in curves.iter().enumerate() {
                let (a, b, len) = ends[k];
                if len <= 1e-9 * size {
                    continue; // a collapsed side (a pole of the surface)
                }
                let back = match at {
                    Some(p) => dist(p, a) > tol,
                    // The first curve runs toward the next one.
                    None => ends[k + 1..]
                        .iter()
                        .find(|n| n.2 > 1e-9 * size)
                        .is_some_and(|n| dist(a, n.0).min(dist(a, n.1)) <= tol),
                };
                at = Some(if back { a } else { b });
                trims.push(serde_json::json!([edges.len(), back]));
                edges.push(curve_json(c));
            }
            json_loops.push(serde_json::json!({"outer": l == 0, "trims": trims}));
        }
        out.push(serde_json::json!({
            "surface": {"degree_u": s.order[0] - 1, "degree_v": s.order[1] - 1,
                "poles": poles, "weights": weights,
                "knots_u": s.knots[0], "knots_v": s.knots[1]},
            "reversed": false, "loops": json_loops}));
    }
    Ok(serde_json::json!({"kind": "brep_data", "data": {"edges": edges, "faces": out}}))
}

type P3 = [f64; 3];

fn dist(a: P3, b: P3) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Geometry-core's two-pass buffer contract.
#[cfg(feature = "exact")]
fn two_pass(what: &str, call: impl Fn(*mut u8, usize) -> i64) -> Result<Vec<u8>, String> {
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(format!("{what}: geometry-core failure {n}"));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(format!("{what}: geometry-core failure {k}"));
    }
    Ok(out)
}

#[cfg(feature = "exact")]
extern "C" {
    fn narwhal_geometry_core_compound_part_v1(
        input: *const u8,
        length: usize,
        index: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
    ) -> i64;
}

/// The solids of exact BinTools bytes: a compound is opened down to its non-compound
/// children (an empty compound has none); anything else is itself the one piece.
#[cfg(feature = "exact")]
pub(super) fn pieces_of(bytes: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    for index in 0u32.. {
        let call = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_compound_part_v1(
                bytes.as_ptr(),
                bytes.len(),
                index,
                PIECE_FORMAT,
                o,
                c,
            )
        };
        if call(std::ptr::null_mut(), 0) == -7 {
            if index == 0 {
                // Not a compound (an empty one has no first child either: told apart by
                // its topology, it has no faces).
                let i = crate::exact::inspect_brep(bytes)?;
                if i.face_count > 0 {
                    out.push(bytes.to_vec());
                }
            }
            break;
        }
        let child = two_pass("compound part", call)?;
        out.extend(pieces_of(&child)?);
    }
    Ok(out)
}

#[cfg(not(feature = "exact"))]
pub(super) fn pieces_of(_: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    Err("exact solids need the exact build".into())
}

/// Asserts `bytes` is one closed solid (OCCT valid and airtight).
pub(super) fn closed(cmd: &str, what: &str, bytes: &[u8]) -> Result<f64, String> {
    let i = crate::exact::inspect_brep(bytes)?;
    if i.valid == 0 || i.airtight == 0 {
        return Err(format!(
            "{cmd}: {what} is not a closed solid (open surfaces are not supported yet) -- \
             nothing changed"
        ));
    }
    Ok(i.volume)
}

/// The exact solids of one Boolean result: the result itself (its recipe tree kept) when
/// it is one solid, else each solid as its exact master. Each piece is asserted closed.
pub(super) fn separated(cmd: &str, result: Source) -> Result<Vec<Source>, String> {
    let bytes = crate::exact::brep_bytes(&result)?;
    let pieces = pieces_of(&bytes)?;
    for p in &pieces {
        closed(cmd, "a piece", p)?;
    }
    Ok(match pieces.len() {
        1 => vec![result],
        _ => pieces.into_iter().map(Source::Master).collect(),
    })
}

/// BooleanSplit's exact result (the synchronous path and the worker both run this):
/// each object to split, minus the cutters, and its common part with them, each
/// separated into solids. A cutter that is also an object to split never cuts itself, and
/// the common part of two such objects is made once (MEASURED commands/booleansplit.htm:
/// the cutting objects and the objects to split can be the same). An
/// object no cutter overlaps stays as it is; when none is overlapped nothing changes.
pub(super) fn boolean_split_built(doc: &Document, r: &SurfaceRequest) -> Result<Built, String> {
    const CMD: &str = "BooleanSplit";
    let mut made: Vec<Geometry> = Vec::new();
    let mut remove: Vec<String> = Vec::new();
    let mut color = None;
    // Objects already split that also cut: their common part with a later object was
    // made with them, so it is not made again (no coincident duplicate solids).
    let mut done: Vec<Source> = Vec::new();
    for name in &r.names {
        let (target, c) = solid_named(doc, CMD, name)?;
        closed(CMD, name, &crate::exact::brep_bytes(&target)?)?;
        let mut cutters = Vec::new();
        for n in r.sections.iter().filter(|n| *n != name) {
            let (s, _) = solid_named(doc, CMD, n)?;
            closed(CMD, n, &crate::exact::brep_bytes(&s)?)?;
            cutters.push(s);
        }
        if cutters.is_empty() {
            return Err(format!(
                "{CMD}: {name} has no cutting object other than itself -- nothing changed"
            ));
        }
        // OURS: the common part with ALL the cutters is the part inside any of them.
        let tool = if cutters.len() == 1 {
            cutters[0].clone()
        } else {
            crate::exact::boolean("UNION", &cutters.iter().collect::<Vec<_>>())?
        };
        // Bounds that do not meet: no cutter overlaps this object, it stays as it is.
        let (lo, hi) = crate::exact::tight_bounds(&target)?;
        let near = cutters.iter().try_fold(false, |any, c| {
            let (l, h) = crate::exact::tight_bounds(c)?;
            Ok::<_, String>(any || (0..3).all(|k| l[k] <= hi[k] && lo[k] <= h[k]))
        })?;
        if !near {
            continue;
        }
        let common = crate::exact::boolean("INTERSECTION", &[&target, &tool])?;
        if separated(CMD, common.clone())?.is_empty() {
            continue;
        }
        let inside = if done.is_empty() {
            separated(CMD, common)?
        } else {
            let mut operands = vec![&common];
            operands.extend(done.iter());
            match crate::exact::boolean("DIFFERENCE", &operands)
                .and_then(|rest| separated(CMD, rest))
            {
                Ok(rest) => rest,
                // No solid left only when the whole common part was already made: measured,
                // not assumed (any other failure is reported).
                Err(e) => {
                    let made = if done.len() == 1 {
                        done[0].clone()
                    } else {
                        crate::exact::boolean("UNION", &done.iter().collect::<Vec<_>>())?
                    };
                    let made = crate::exact::boolean("INTERSECTION", &[&common, &made])?;
                    let volume = |s: &Source| -> Result<f64, String> {
                        Ok(crate::exact::inspect_brep(&crate::exact::brep_bytes(s)?)?.volume)
                    };
                    let (whole, made) = (volume(&common)?, volume(&made)?);
                    if (whole - made).abs() > 1e-9 * whole.abs().max(1.0) {
                        return Err(format!("{CMD}: {e}"));
                    }
                    Vec::new()
                }
            }
        };
        if r.sections.contains(name) {
            done.push(target.clone());
        }
        let mut operands = vec![&target];
        operands.extend(cutters.iter());
        let outside = separated(CMD, crate::exact::boolean("DIFFERENCE", &operands)?)?;
        color.get_or_insert(c);
        made.extend(outside.into_iter().chain(inside).map(Geometry::Solid));
        remove.push(name.clone());
    }
    if made.is_empty() {
        return Err(format!(
            "{CMD}: the cutting objects do not overlap the objects to split -- nothing changed"
        ));
    }
    if r.flag(sc::SURFACE_DELETE_INPUT) {
        for n in &r.sections {
            if !remove.contains(n) {
                remove.push(n.clone());
            }
        }
    } else {
        remove.clear();
    }
    Ok(Built {
        made,
        remove,
        color: color.unwrap_or(crate::edit::DEFAULT_COLOR),
        extra: None,
        suffix: None,
    })
}

#[cfg(feature = "exact")]
extern "C" {
    fn narwhal_geometry_core_compound_v1(
        input: *const u8,
        input_length: usize,
        output: *mut u8,
        capacity: usize,
    ) -> i64;
    fn narwhal_geometry_core_make_volume_v1(
        input: *const u8,
        length: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
    ) -> i64;
}

/// geometry_core `make_volume_v1` over the shapes `parts` (BinTools each): the compound
/// of the closed solids they enclose; `None` when geometry_core finds no clean closed solids.
#[cfg(feature = "exact")]
pub(super) fn make_volume(parts: &[Vec<u8>]) -> Result<Option<Vec<u8>>, String> {
    crate::exact::count_measure();
    let mut input = Vec::new();
    for p in parts {
        input.extend_from_slice(&(p.len() as u64).to_le_bytes());
        input.extend_from_slice(p);
    }
    let compound = two_pass("compound", |o, c| unsafe {
        narwhal_geometry_core_compound_v1(input.as_ptr(), input.len(), o, c)
    })?;
    let call = |o: *mut u8, c: usize| unsafe {
        narwhal_geometry_core_make_volume_v1(compound.as_ptr(), compound.len(), PIECE_FORMAT, o, c)
    };
    if call(std::ptr::null_mut(), 0) == -7 {
        return Ok(None);
    }
    two_pass("the enclosed solids", call).map(Some)
}

#[cfg(not(feature = "exact"))]
pub(super) fn make_volume(_: &[Vec<u8>]) -> Result<Option<Vec<u8>>, String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// CreateSolid's exact result (the synchronous path and the worker both run this): the
/// closed solids the selected surfaces and polysurfaces enclose (OCCT `BOPAlgo_MakerVolume`:
/// each face a trimmed piece of an input face's own surface), each its exact master and
/// asserted airtight. Inputs that enclose nothing are refused; nothing changes.
pub(super) fn create_solid_built(doc: &Document, r: &SurfaceRequest) -> Result<Built, String> {
    const CMD: &str = "CreateSolid";
    let mut parts = Vec::new();
    let mut color = None;
    for name in &r.names {
        let (bytes, c) = shape_named(doc, CMD, name)?;
        color.get_or_insert(c);
        parts.push(bytes);
    }
    if parts.is_empty() {
        return Err(format!("{CMD}: nothing selected -- nothing changed"));
    }
    let solids = match make_volume(&parts).map_err(|e| format!("{CMD}: {e}"))? {
        Some(cells) => pieces_of(&cells)?,
        None => Vec::new(),
    };
    if solids.is_empty() {
        return Err(format!(
            "{CMD}: the selected objects enclose no volume -- nothing changed"
        ));
    }
    for p in &solids {
        closed(CMD, "a result", p)?;
    }
    Ok(Built {
        made: solids
            .into_iter()
            .map(|b| Geometry::Solid(Source::Master(b)))
            .collect(),
        remove: if r.flag(sc::SURFACE_DELETE_INPUT) {
            r.names.clone()
        } else {
            Vec::new()
        },
        color: color.unwrap_or(crate::edit::DEFAULT_COLOR),
        extra: None,
        suffix: None,
    })
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{app, last, solid, typed};
    use super::super::*;
    use super::{boolean_split_built, sc, SurfaceRequest};
    use crate::exact::{inspect_brep, Inspection};

    fn inspect(a: &App, i: usize) -> Inspection {
        let Geometry::Solid(s) = &a.scene.doc.objects[i].geometry else {
            panic!("{:?}", a.scene.doc.objects[i].geometry)
        };
        inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
    }

    fn all(a: &App) -> Vec<Inspection> {
        (0..a.scene.doc.objects.len())
            .map(|i| inspect(a, i))
            .collect()
    }

    fn close(x: f64, y: f64) -> bool {
        (x - y).abs() <= 1e-6 * y.abs().max(1.0)
    }

    const BOX10: &str = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;

    /// Two overlapping boxes: the outside and the inside of A, airtight, their volumes
    /// summing to A's; DeleteInput=Yes consumes A and the cutter; ONE Undo restores them.
    #[test]
    fn two_overlapping_boxes_split_into_exact_airtight_pieces() {
        let mut a = app();
        let bx = solid(&mut a, BOX10);
        let cut = solid(
            &mut a,
            r#"{"kind":"box","dx":10,"dy":10,"dz":10,"xform":[1,0,0,4,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("BooleanSplit\n{bx}\n\n{cut}\n\n"));
        assert!(last(&a).starts_with("Split into "), "{}", last(&a));
        let pieces = all(&a);
        assert_eq!(pieces.len(), 2, "{:?}", a.hud.cmd.transcript());
        for p in &pieces {
            assert_eq!(
                (p.valid, p.airtight, p.face_count, p.kinds[0]),
                (1, 1, 6, 6),
                "{p:?}"
            );
        }
        let v: Vec<f64> = pieces.iter().map(|p| p.volume).collect();
        assert!(close(v[0], 400.0) && close(v[1], 600.0), "{v:?}");
        assert!(close(v.iter().sum(), 1000.0));
        // Each piece is the whole of its Boolean: it keeps the recipe tree.
        for o in &a.scene.doc.objects {
            let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
                panic!("{:?}", o.geometry)
            };
            assert!(j.contains("\"kind\":\"boolean\""), "{j}");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "ONE Undo step");
    }

    /// The same two overlapping boxes in both sets: A-B, B-A and ONE common part, their
    /// volumes summing to the union's (the common part is not made twice).
    #[test]
    fn the_same_objects_in_both_sets_make_the_common_part_once() {
        let mut a = app();
        let bx = solid(&mut a, BOX10);
        let other = solid(
            &mut a,
            r#"{"kind":"box","dx":10,"dy":10,"dz":10,"xform":[1,0,0,4,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        // The request a script or the worker would send.
        let r = SurfaceRequest {
            command: narwhal_command_core::engine::CommandId::BooleanSplit,
            names: vec![bx.clone(), other.clone()],
            sections: vec![bx, other],
            point: None,
            distance: 0.0,
            draft_deg: 0.0,
            corners: String::new(),
            flags: sc::SURFACE_DELETE_INPUT,
            faces: vec![],
            picks: vec![],
            boundary: None,
            cplane_z: [0.0, 0.0, 1.0],
        };
        let built = boolean_split_built(&a.scene.doc, &r).unwrap();
        assert_eq!(built.remove.len(), 2);
        let pieces: Vec<Inspection> = built
            .made
            .iter()
            .map(|g| {
                let Geometry::Solid(s) = g else {
                    panic!("{g:?}")
                };
                inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
            })
            .collect();
        check_common_once(&pieces);
    }

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// A-B, B-A and ONE common part, airtight boxes, volumes summing to the union's.
    fn check_common_once(pieces: &[Inspection]) {
        assert_eq!(pieces.len(), 3, "{pieces:?}");
        assert!(pieces.iter().all(|p| p.airtight == 1 && p.face_count == 6));
        let mut v: Vec<f64> = pieces.iter().map(|p| p.volume).collect();
        v.sort_by(f64::total_cmp);
        assert!(
            close(v[0], 400.0) && close(v[1], 400.0) && close(v[2], 600.0),
            "{v:?}"
        );
        assert!(close(v.iter().sum(), 1400.0), "union volume");
    }

    /// Host level: the same two boxes typed at both pick steps are accepted (reference help,
    /// commands/booleansplit.htm) and make the exact pieces, the common part once; ONE Undo.
    #[test]
    fn the_same_boxes_picked_in_both_sets_split_with_the_common_part_once() {
        let mut a = app();
        let bx = solid(&mut a, BOX10);
        let other = solid(
            &mut a,
            r#"{"kind":"box","dx":10,"dy":10,"dz":10,"xform":[1,0,0,4,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        let before = a.scene.doc.objects.clone();
        typed(
            &mut a,
            &format!("BooleanSplit\n{bx}\n{other}\n\n{bx}\n{other}\n\n"),
        );
        for _ in 0..40 {
            super::super::boolean_bg_tests::wait(&mut a);
            if a.runner.active_name().is_none() {
                break;
            }
        }
        assert!(
            !said(&a).contains("already selected for an earlier prompt"),
            "{}",
            said(&a)
        );
        assert!(last(&a).starts_with("Split into "), "{}", said(&a));
        check_common_once(&all(&a));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "ONE Undo step");
    }

    /// A cylinder through a box: the drilled box and the slug keep their CYLINDER faces.
    #[test]
    fn a_cylinder_through_a_box_keeps_cylindrical_faces() {
        let mut a = app();
        let bx = solid(&mut a, r#"{"kind":"box","dx":10,"dy":10,"dz":4}"#);
        let cyl = solid(
            &mut a,
            r#"{"kind":"cylinder","radius":2,"height":10,"xform":[1,0,0,5,0,1,0,5,0,0,1,-3,0,0,0,1]}"#,
        );
        typed(
            &mut a,
            &format!("BooleanSplit\n{bx}\n\n{cyl}\nDeleteInput=No\n\n"),
        );
        let pieces = all(&a);
        assert_eq!(pieces.len(), 4, "DeleteInput=No keeps both inputs");
        let (drilled, slug) = (pieces[2], pieces[3]);
        let disc = std::f64::consts::PI * 4.0 * 4.0;
        assert_eq!(
            (drilled.face_count, drilled.kinds[1], drilled.airtight),
            (7, 1, 1)
        );
        assert_eq!((slug.face_count, slug.kinds[1], slug.airtight), (3, 1, 1));
        assert!(close(drilled.volume, 400.0 - disc), "{}", drilled.volume);
        assert!(close(slug.volume, disc), "{}", slug.volume);
    }

    /// A cutter through the middle of a bar: the outside falls apart into two solids, each
    /// its own exact master; the inside keeps its recipe.
    #[test]
    fn a_split_that_falls_apart_gives_each_solid() {
        let mut a = app();
        let bar = solid(&mut a, r#"{"kind":"box","dx":10,"dy":2,"dz":2}"#);
        let cut = solid(
            &mut a,
            r#"{"kind":"box","dx":2,"dy":4,"dz":4,"xform":[1,0,0,4,0,1,0,-1,0,0,1,-1,0,0,0,1]}"#,
        );
        typed(&mut a, &format!("BooleanSplit\n{bar}\n\n{cut}\n\n"));
        let pieces = all(&a);
        assert_eq!(pieces.len(), 3, "{:?}", a.hud.cmd.transcript());
        let v: Vec<f64> = pieces.iter().map(|p| p.volume).collect();
        assert!(
            close(v[0], 16.0) && close(v[1], 16.0) && close(v[2], 8.0),
            "{v:?}"
        );
        assert!(pieces.iter().all(|p| p.airtight == 1 && p.face_count == 6));
        let masters = a
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| matches!(o.geometry, Geometry::Solid(crate::exact::Source::Master(_))))
            .count();
        assert_eq!(masters, 2);
    }

    /// Disjoint inputs, an open surface and a missing cutter are refused by name; nothing
    /// changes.
    #[test]
    fn booleansplit_refusals_change_nothing() {
        let mut a = app();
        let bx = solid(&mut a, BOX10);
        let far = solid(
            &mut a,
            r#"{"kind":"box","dx":1,"dy":1,"dz":1,"xform":[1,0,0,50,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        let open = solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-5,-5,5],[15,-5,5],[15,15,5],[-5,15,5],[-5,-5,5]]}]]}"#,
        );
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("BooleanSplit\n{bx}\n\n{far}\n\n"));
        assert!(last(&a).contains("do not overlap"), "{}", last(&a));
        typed(&mut a, &format!("BooleanSplit\n{bx}\n\n{open}\n\n"));
        assert!(last(&a).contains("is not a closed solid"), "{}", last(&a));
        // The same solid as its own cutter: reuse is allowed (reference help), but a cutter
        // never cuts itself, so nothing changes.
        typed(&mut a, &format!("BooleanSplit\n{bx}\n\n{bx}\n\n"));
        assert!(
            !said(&a).contains("already selected for an earlier prompt"),
            "{}",
            said(&a)
        );
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert_eq!(a.scene.doc.objects, before);
    }

    /// An oversized square in the plane `axis` = `at` (-2..12 on the other two axes).
    fn sheet(axis: usize, at: f64) -> String {
        let corners = [
            [-2.0, -2.0],
            [12.0, -2.0],
            [12.0, 12.0],
            [-2.0, 12.0],
            [-2.0, -2.0],
        ];
        let pts: Vec<String> = corners
            .iter()
            .map(|uv| {
                let mut p = [0.0; 3];
                p[axis] = at;
                p[(axis + 1) % 3] = uv[0];
                p[(axis + 2) % 3] = uv[1];
                format!("[{},{},{}]", p[0], p[1], p[2])
            })
            .collect();
        format!(
            r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":[{}]}}]]}}"#,
            pts.join(",")
        )
    }

    /// Six oversized crossing planes enclose one box: 6 PLANE faces, airtight, volume
    /// exactly 10 * 8 * 6; the planes are consumed (DeleteInput=Yes); ONE Undo.
    #[test]
    fn six_crossing_planes_make_an_exact_box() {
        let mut a = app();
        let mut names = Vec::new();
        for (axis, lo, hi) in [(0, 0.0, 10.0), (1, 0.0, 8.0), (2, 0.0, 6.0)] {
            names.push(solid(&mut a, &sheet(axis, lo)));
            names.push(solid(&mut a, &sheet(axis, hi)));
        }
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("CreateSolid\n{}\n\n", names.join("\n")));
        assert!(last(&a).starts_with("Created solid "), "{}", last(&a));
        let made = all(&a);
        assert_eq!(made.len(), 1, "{:?}", a.hud.cmd.transcript());
        let b = made[0];
        assert_eq!(
            (b.valid, b.airtight, b.face_count, b.kinds[0]),
            (1, 1, 6, 6),
            "{b:?}"
        );
        assert!(close(b.volume, 480.0), "{}", b.volume);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "ONE Undo step");
    }

    /// An untrimmed bilinear openNURBS face on four corners (not an OCCT solid).
    fn nurbs_face(c: [[f64; 3]; 4]) -> crate::document::Face {
        crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [2, 2],
                count: [2, 2],
                knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
                cvs: [c[0], c[1], c[3], c[2]]
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2], 1.0])
                    .collect(),
                rational: false,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }

    /// Acceptance (reference help: CreateSolid takes surfaces): six openNURBS surfaces on
    /// the sides of a 10 x 8 x 6 box make ONE exact airtight solid of 6 PLANE faces; the
    /// surfaces are consumed; ONE Undo. A trimmed face without 3-D trim edges is refused by
    /// name and nothing changes.
    #[test]
    fn opennurbs_surfaces_make_an_exact_solid() {
        let mut a = app();
        let (x, y, z) = (10.0, 8.0, 6.0);
        let p = |i: usize| {
            [
                if i & 1 == 0 { 0.0 } else { x },
                if i & 2 == 0 { 0.0 } else { y },
                if i & 4 == 0 { 0.0 } else { z },
            ]
        };
        let sides = [
            [0, 1, 3, 2],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 3, 7, 6],
            [0, 2, 6, 4],
            [1, 3, 7, 5],
        ];
        for s in sides {
            let g = Geometry::Brep {
                faces: vec![nurbs_face(s.map(p))],
                edges: Vec::new(),
            };
            a.history.add(&mut a.scene.doc, g).unwrap();
        }
        a.scene.rebuild();
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        assert!(a
            .scene
            .doc
            .objects
            .iter()
            .all(|o| matches!(o.geometry, Geometry::Brep { .. })));
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("CreateSolid\n{}\n\n", names.join("\n")));
        assert!(last(&a).starts_with("Created solid "), "{}", last(&a));
        let made = all(&a);
        assert_eq!(made.len(), 1, "{:?}", a.hud.cmd.transcript());
        let b = made[0];
        assert_eq!(
            (b.valid, b.airtight, b.face_count, b.kinds[0]),
            (1, 1, 6, 6),
            "{b:?}"
        );
        assert!(close(b.volume, 480.0), "{}", b.volume);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "ONE Undo step");
        // Refused by name: a trimmed face that carries no 3-D trim edges.
        let mut trimmed = nurbs_face(sides[0].map(p));
        trimmed.uv_loops = vec![Vec::new()];
        let e = super::brep_recipe(&[trimmed]).unwrap_err();
        assert!(e.contains("carries no 3-D trim edges"), "{e}");
    }

    /// An open tube cut by two crossing planes: one exact cylinder {CYLINDER:1, PLANE:2},
    /// never facets.
    #[test]
    fn a_tube_and_two_planes_make_an_exact_cylinder() {
        let mut a = app();
        let tube = solid(
            &mut a,
            r#"{"kind":"extrusion","profile":{"ctype":"circle","radius":3,"center":[5,5,-1],"normal":[0,0,1]},"dir":[0,0,8],"both":false,"solid":false}"#,
        );
        let lo = solid(&mut a, &sheet(2, 1.0));
        let hi = solid(&mut a, &sheet(2, 4.0));
        typed(
            &mut a,
            &format!("CreateSolid\n{tube}\n{lo}\n{hi}\nDeleteInput=No\n\n"),
        );
        let made = all(&a);
        assert_eq!(made.len(), 4, "{:?}", a.hud.cmd.transcript());
        let c = made[3];
        assert_eq!(
            (c.airtight, c.face_count, c.kinds[0], c.kinds[1]),
            (1, 3, 2, 1),
            "{c:?}"
        );
        let v = std::f64::consts::PI * 9.0 * 3.0;
        assert!(close(c.volume, v), "{}", c.volume);
    }

    /// Five planes enclose nothing: refused by name, nothing changes.
    #[test]
    fn five_planes_are_refused() {
        let mut a = app();
        let mut names = Vec::new();
        for (axis, lo, hi) in [(0, 0.0, 10.0), (1, 0.0, 8.0)] {
            names.push(solid(&mut a, &sheet(axis, lo)));
            names.push(solid(&mut a, &sheet(axis, hi)));
        }
        names.push(solid(&mut a, &sheet(2, 0.0)));
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("CreateSolid\n{}\n\n", names.join("\n")));
        assert!(last(&a).contains("enclose no volume"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects, before);
    }
}
