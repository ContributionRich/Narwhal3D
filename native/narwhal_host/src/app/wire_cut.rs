// SPDX-License-Identifier: GPL-3.0-or-later
//! WireCut (#1382): solids cut by a curve swept through them, built on the exact worker by
//! `effects_surfaces::surface_built` and published as ONE Undo record.
//!
//! The cutter is the exact extrusion of the curve along its plane normal (a line or a
//! curve that is not planar: along the CPlane normal), as long as the typed or picked depth or, with
//! no depth, past both ends of the solid.
//! * A closed planar curve gives a closed cutter. The pieces are the exact Boolean
//!   DIFFERENCE and INTERSECTION; a piece that is the whole of its Boolean keeps the recipe
//!   tree, as with BooleanSplit.
//! * Any other curve gives an open sheet. The pieces are the closed cells that the solid's
//!   faces and the sheet bound (geometry_core `make_volume_v1`), each its exact master.
//!   A sheet that ends inside the solid bounds no new cell, and the cut is refused.
//!
//! Every piece is asserted closed, and the volumes of the pieces must add up to the
//! volume of the solid; otherwise nothing changes.
//!
//! OURS: depth is signed along the cut direction. One curve; its second cut direction and
//! the other direction choices are not offered.
use super::boolean_bg::Built;
use super::effects_surfaces::plane_normal;
use super::solid_cmds::{closed, make_volume, pieces_of, separated, solid_named};
use super::App;
use crate::document::{Document, Geometry, NurbsCurve};
use crate::exact::Source;
use crate::tess::P3;
use narwhal_command_core::surface_cmds::{self as sc, SurfaceRequest};
use narwhal_pure_core::extrude_plan;

const CMD: &str = "WireCut";
/// The largest relative difference between a solid's volume and the sum of its pieces.
const VOLUME_TOLERANCE: f64 = 1e-4;

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// Exact distances from `p` to a solid (0 inside it).
#[cfg(feature = "exact")]
fn distance_to(bytes: &[u8], p: P3) -> Result<f64, String> {
    extern "C" {
        fn narwhal_geometry_core_distances_v1(
            data: *const u8,
            length: usize,
            points: *const f64,
            count: usize,
            out: *mut f64,
        ) -> i64;
    }
    let mut d = f64::INFINITY;
    let status = unsafe {
        narwhal_geometry_core_distances_v1(bytes.as_ptr(), bytes.len(), p.as_ptr(), 1, &mut d)
    };
    if status < 0 || !d.is_finite() {
        return Err(format!("{CMD}: geometry-core failure {status}"));
    }
    Ok(d)
}

#[cfg(not(feature = "exact"))]
fn distance_to(_: &[u8], _: P3) -> Result<f64, String> {
    Err("exact solids need the exact build".into())
}

/// The curve swept along a direction.
struct Cutter<'a> {
    curve: &'a NurbsCurve,
    poles: Vec<P3>,
    dir: P3,
    /// Signed; `None` cuts through.
    depth: Option<f64>,
    /// A closed planar curve sweeps a closed solid.
    solid: bool,
}

impl<'a> Cutter<'a> {
    fn new(curve: &'a NurbsCurve, r: &SurfaceRequest) -> Result<Self, String> {
        let invalid = |_| format!("{CMD}: the cut direction is not finite");
        let dir =
            extrude_plan::default_direction(plane_normal(curve), r.cplane_z).map_err(invalid)?;
        let length = norm(dir);
        let dir = dir.map(|v| v / length);
        let poles: Vec<P3> = curve
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        let base = *poles.first().ok_or("WireCut: the curve is empty")?;
        let (mut size, mut across) = (0.0f64, 0.0f64);
        for p in &poles {
            let v = sub(*p, base);
            let along = dot(v, dir);
            size = size.max(norm(v));
            across = across.max(norm(sub(v, dir.map(|d| d * along))));
        }
        if across <= 1e-9 * size.max(1.0) {
            return Err(format!(
                "{CMD}: the curve runs along the cut direction, so it sweeps no surface -- \
                 nothing changed"
            ));
        }
        let depth = if r.flag(sc::SURFACE_CUT_THROUGH) {
            None
        } else if let Some(p) = r.point {
            Some(extrude_plan::signed_distance_from_base(base, p, dir).map_err(invalid)?)
        } else {
            Some(r.distance)
        };
        if depth.is_some_and(|d| d.abs() <= 1e-9 * size.max(1.0)) {
            return Err(format!("{CMD}: the cut depth is zero -- nothing changed"));
        }
        Ok(Self {
            curve,
            poles,
            dir,
            depth,
            solid: super::closed_planar(curve),
        })
    }

    /// The exact extrusion that cuts a solid with these bounds.
    fn source(&self, (lo, hi): (P3, P3)) -> Result<Source, String> {
        let (start, end) = match self.depth {
            Some(d) => (0.0, d),
            None => {
                let range = |points: &mut dyn Iterator<Item = P3>| {
                    points.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
                        let t = dot(p, self.dir);
                        (a.min(t), b.max(t))
                    })
                };
                let corner =
                    |i: usize| [0, 1, 2].map(|k| if i >> k & 1 == 0 { lo[k] } else { hi[k] });
                let (s0, s1) = range(&mut (0..8).map(corner));
                let (c0, c1) = range(&mut self.poles.iter().copied());
                let margin = 0.1 * norm(sub(hi, lo));
                (s0 - c1 - margin, s1 - c0 + margin)
            }
        };
        let made = super::exact_solid(
            CMD,
            serde_json::json!({"kind": "extrusion",
                "profile": super::extrusion_profile(self.curve),
                "dir": self.dir.map(|v| v * (end - start)), "both": false,
                "solid": self.solid}),
        )?;
        let Geometry::Solid(s) = made else {
            return Err(format!("{CMD}: the cutter is not an exact surface"));
        };
        if start == 0.0 {
            return Ok(s);
        }
        crate::exact::translate(&s, self.dir.map(|v| v * start))
    }
}

fn overlap(a: &(P3, P3), b: &(P3, P3)) -> bool {
    (0..3).all(|k| a.0[k] <= b.1[k] && b.0[k] <= a.1[k])
}

/// The exact solids of a Boolean of `a` and `b` (volumes given), or `None` when it is empty.
/// geometry_core refuses an empty result and a failed one alike, so an empty one counts only
/// when the volume of the union shows it: `empty` is the union's volume in that case.
fn boolean_solids(
    op: &str,
    (a, va): (&Source, f64),
    (b, vb): (&Source, f64),
    empty: f64,
) -> Result<Option<Vec<Source>>, String> {
    let made = crate::exact::boolean(op, &[a, b]).and_then(|s| separated(CMD, s));
    let why = match made {
        Ok(pieces) if !pieces.is_empty() => return Ok(Some(pieces)),
        Ok(_) => format!("{CMD}: the exact Boolean is empty -- nothing changed"),
        Err(e) => e,
    };
    let union = crate::exact::boolean("UNION", &[a, b])?;
    let mut volume = 0.0;
    for solid in pieces_of(&crate::exact::brep_bytes(&union)?)? {
        volume += crate::exact::inspect_brep(&solid)?.volume;
    }
    if (volume - empty).abs() <= VOLUME_TOLERANCE * va.min(vb) {
        Ok(None)
    } else {
        Err(why)
    }
}

/// The pieces of `target` (its BinTools bytes and volume given), or `None` when the cutter
/// does not divide it.
fn divide(
    target: &Source,
    bytes: &[u8],
    volume: f64,
    cutter: &Cutter,
) -> Result<Option<Vec<Source>>, String> {
    let bounds = crate::exact::tight_bounds(target)?;
    let tool = cutter.source(bounds)?;
    if !overlap(&bounds, &crate::exact::tight_bounds(&tool)?) {
        return Ok(None);
    }
    let tool_bytes = crate::exact::brep_bytes(&tool)?;
    let pieces = if cutter.solid {
        let swept = closed(CMD, "the swept curve", &tool_bytes)?;
        let part = |op, empty| boolean_solids(op, (target, volume), (&tool, swept), empty);
        let Some(inside) = part("INTERSECTION", volume + swept)? else {
            return Ok(None);
        };
        let Some(mut pieces) = part("DIFFERENCE", swept)? else {
            return Ok(None);
        };
        pieces.extend(inside);
        pieces
    } else {
        // A sheet with an edge left inside the solid bounds no clean cells.
        let cells = make_volume(&[bytes.to_vec(), tool_bytes]);
        let Some(cells) = cells.map_err(|e| format!("{CMD}: {e}"))? else {
            return Ok(None);
        };
        let mut pieces = Vec::new();
        for cell in pieces_of(&cells)? {
            // A void or a notch closed off by the sheet is a cell outside the solid.
            let own = closed(CMD, "a piece", &cell)?;
            let cell = Source::Master(cell);
            let whole = (target, volume);
            if boolean_solids("INTERSECTION", (&cell, own), whole, own + volume)?.is_some() {
                pieces.push(cell);
            }
        }
        pieces
    };
    let mut sum = 0.0;
    for p in &pieces {
        sum += closed(CMD, "a piece", &crate::exact::brep_bytes(p)?)?;
    }
    if (sum - volume).abs() > VOLUME_TOLERANCE * volume.abs() {
        return Err(format!(
            "{CMD}: the pieces do not add up to the solid -- nothing changed"
        ));
    }
    Ok((pieces.len() > 1).then_some(pieces))
}

/// KeepAll=No: `pieces` without the one `pick` lies on or in. The pick must be on the
/// solid (to 1% of its size: a viewport pick is on the display mesh) and on one piece only.
fn cut_away(pieces: &mut Vec<Source>, bounds: (P3, P3), pick: P3) -> Result<(), String> {
    let mut near = Vec::new();
    for (i, p) in pieces.iter().enumerate() {
        near.push((distance_to(&crate::exact::brep_bytes(p)?, pick)?, i));
    }
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let size = norm(sub(bounds.1, bounds.0));
    if near[0].0 > 0.01 * size {
        return Err(format!(
            "{CMD}: the picked point is not on the solid -- nothing changed"
        ));
    }
    if near[1].0 - near[0].0 <= 1e-6 * size {
        return Err(format!(
            "{CMD}: the picked point is on the cut, between two parts -- nothing changed"
        ));
    }
    pieces.remove(near[0].1);
    Ok(())
}

/// WireCut's exact result (the synchronous path and the worker both run this).
pub(super) fn built(doc: &Document, r: &SurfaceRequest) -> Result<Built, String> {
    let name = r.sections.first().ok_or("WireCut: no cutting curve")?;
    let curve = match doc.objects.iter().find(|o| o.id_string() == *name) {
        Some(o) => match &o.geometry {
            Geometry::Curve(c) => c,
            _ => {
                return Err(format!(
                    "{CMD}: the cutting object {name} is not a curve -- nothing changed"
                ))
            }
        },
        None => return Err(format!("{CMD}: {name} is no longer in the document")),
    };
    let cutter = Cutter::new(curve, r)?;
    let mut made = Vec::new();
    let mut remove = Vec::new();
    let mut whole = Vec::new();
    let mut color = None;
    for n in &r.names {
        let (target, c) = solid_named(doc, CMD, n)?;
        let bytes = crate::exact::brep_bytes(&target)?;
        let volume = closed(CMD, n, &bytes)?;
        let Some(mut pieces) = divide(&target, &bytes, volume, &cutter)? else {
            whole.push(n.clone());
            continue;
        };
        if !r.flag(sc::SURFACE_KEEP_ALL) {
            let pick = *r.picks.first().ok_or("WireCut: no part to cut away")?;
            cut_away(&mut pieces, crate::exact::tight_bounds(&target)?, pick)?;
        }
        color.get_or_insert(c);
        made.extend(pieces.into_iter().map(Geometry::Solid));
        remove.push(n.clone());
    }
    if made.is_empty() {
        return Err(format!(
            "{CMD}: the curve does not cut all the way through a solid -- nothing changed"
        ));
    }
    if r.flag(sc::SURFACE_DELETE_INPUT) {
        remove.push(name.clone());
    } else {
        remove.clear();
    }
    Ok(Built {
        made,
        remove,
        color: color.unwrap_or(crate::edit::DEFAULT_COLOR),
        extra: (!whole.is_empty()).then(|| {
            format!(
                "{CMD}: the curve does not cut all the way through {}; not changed",
                whole.join(", ")
            )
        }),
        suffix: None,
    })
}

impl App {
    /// WireCut at "Select part to cut away".
    pub(super) fn picking_cut_part(&self) -> bool {
        self.runner.active_name() == Some(CMD)
            && self
                .runner
                .prompt()
                .is_some_and(|p| p.starts_with(sc::CUT_AWAY_PROMPT))
    }

    /// The point of a solid's shown surface under the cursor, never the CPlane point behind it.
    pub(super) fn cut_part_click(&mut self, x: f64, y: f64) -> super::Changed {
        let hit = self.face_hit(x, y).and_then(|(_, _, t)| {
            let (o, d) = self.view_camera(x, y)?.ray(x, y);
            let (u, v) = (sub(t[1], t[0]), sub(t[2], t[0]));
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            let k = dot(sub(t[0], o), n) / dot(d, n);
            k.is_finite().then(|| [0, 1, 2].map(|i| o[i] + d[i] * k))
        });
        let Some(p) = hit else {
            self.hud
                .cmd
                .message(format!("{CMD}: there is no solid under the cursor"));
            return super::Changed::default();
        };
        let step = self
            .runner
            .feed(narwhal_command_core::engine::Input::Point(p));
        self.log(step)
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{app, last, solid, typed};
    use super::*;
    use crate::exact::Inspection;
    use std::f64::consts::PI;

    const BOX10: &str = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;

    /// Runs `line` and gives the name of the one curve it makes.
    fn curve(a: &mut App, line: &str) -> String {
        let n = a.scene.doc.objects.len();
        typed(a, line);
        assert_eq!(a.scene.doc.objects.len(), n + 1, "{}", last(a));
        let o = a.scene.doc.objects.last().unwrap();
        assert!(matches!(o.geometry, Geometry::Curve(_)));
        o.id_string()
    }

    fn solids(a: &App) -> Vec<Inspection> {
        let sources = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Solid(s) => Some(s),
                _ => None,
            });
        sources
            .map(|s| {
                let i = crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap();
                assert_eq!((i.valid, i.airtight), (1, 1), "{i:?}");
                i
            })
            .collect()
    }

    /// The solids' volumes, smallest first.
    fn volumes(a: &App) -> Vec<f64> {
        let mut v: Vec<f64> = solids(a).iter().map(|i| i.volume).collect();
        v.sort_by(f64::total_cmp);
        v
    }

    fn assert_volumes(a: &App, want: &[f64]) {
        let v = volumes(a);
        assert!(
            v.len() == want.len() && v.iter().zip(want).all(|(x, y)| (x - y).abs() <= 1e-6 * y),
            "{v:?} is not {want:?}: {:?}",
            a.hud.cmd.transcript()
        );
    }

    /// Acceptance 1 and 3: a centred line gives two halves of six planes each; one Undo.
    #[test]
    fn a_centred_line_halves_a_box_in_one_undo() {
        let mut a = app();
        let b = solid(&mut a, BOX10);
        let c = curve(&mut a, "Line\n5,-1,0\n5,11,0\n");
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("WireCut\n{c}\n{b}\n\n\n"));
        assert!(last(&a).starts_with("Cut into "), "{}", last(&a));
        assert_volumes(&a, &[500.0, 500.0]);
        assert!(solids(&a)
            .iter()
            .all(|i| (i.face_count, i.kinds[0]) == (6, 6)));
        assert_eq!(a.scene.doc.objects.len(), 2, "the inputs are deleted");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "one Undo restores");
    }

    /// Acceptance 2: a circle leaves one CYLINDER face in each piece, no strips.
    #[test]
    fn a_circle_cut_keeps_cylindrical_faces() {
        let mut a = app();
        let b = solid(&mut a, BOX10);
        let c = curve(&mut a, "Circle\n4,5,3\n2\n");
        typed(&mut a, &format!("WireCut\n{c}\n{b}\n\nDeleteInput=No\n\n"));
        // DeleteInput=No keeps the box and the circle.
        assert_eq!(a.scene.doc.objects.len(), 4);
        assert_volumes(&a, &[40.0 * PI, 1000.0 - 40.0 * PI, 1000.0]);
        let faces: Vec<_> = solids(&a)
            .iter()
            .map(|i| (i.face_count, i.kinds[0], i.kinds[1]))
            .collect();
        assert_eq!(faces, [(6, 6, 0), (7, 6, 1), (3, 2, 1)]);
        // Each piece is the whole of its Boolean, so its recipe is saved with it.
        for o in &a.scene.doc.objects[2..] {
            assert!(matches!(&o.geometry, Geometry::Solid(Source::Recipe(_))));
        }
    }

    /// A typed or picked depth stops the cutter: a pocket and its plug.
    #[test]
    fn a_depth_cuts_a_pocket() {
        for depth in ["-3", "8,8,7"] {
            let mut a = app();
            let b = solid(&mut a, BOX10);
            let c = curve(&mut a, "Circle\n4,5,10\n2\n");
            typed(&mut a, &format!("WireCut\n{c}\n{b}\n\n{depth}\n"));
            assert_volumes(&a, &[12.0 * PI, 1000.0 - 12.0 * PI]);
        }
        // The other way the cutter only touches the box.
        let mut a = app();
        let b = solid(&mut a, BOX10);
        let c = curve(&mut a, "Circle\n4,5,10\n2\n");
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("WireCut\n{c}\n{b}\n\n3\n"));
        assert!(last(&a).contains("does not cut"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects, before);
    }

    /// The cut follows the plane normal of a planar curve (here Y), not the CPlane normal.
    #[test]
    fn a_vertical_corner_curve_cuts_along_its_own_normal() {
        let mut a = app();
        let b = solid(&mut a, BOX10);
        let c = curve(&mut a, "Polyline\n4,-5,-1\n4,-5,6\n11,-5,6\n\n");
        typed(&mut a, &format!("WireCut\n{c}\n{b}\n\n\n"));
        assert_volumes(&a, &[360.0, 640.0]);
        assert_eq!(
            solids(&a).iter().map(|i| i.face_count).sum::<u64>(),
            6 + 8,
            "a box and an L-shaped prism"
        );
    }

    /// A pocket closed off by the sheet is not a piece of the solid.
    #[test]
    fn a_closed_off_pocket_is_not_a_piece() {
        let mut a = app();
        let b = solid(
            &mut a,
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":10},
                "b":{"kind":"box","dx":7,"dy":4,"dz":4,"xform":[1,0,0,4,0,1,0,3,0,0,1,3,0,0,0,1]}}"#,
        );
        let c = curve(&mut a, "Line\n8,-1,0\n8,11,0\n");
        typed(&mut a, &format!("WireCut\n{c}\n{b}\n\n\n"));
        assert_volumes(&a, &[2.0 * 84.0, 1000.0 - 6.0 * 16.0 - 168.0]);
    }

    /// KeepAll=No removes the typed or clicked part; a point on the cut is refused.
    #[test]
    fn keepall_no_cuts_one_part_away() {
        let start = |a: &mut App| {
            let b = solid(a, BOX10);
            let c = curve(a, "Line\n-1,2,0\n11,6,0\n");
            typed(a, &format!("WireCut\n{c}\n{b}\n\nKeepAll=No\n\n"));
            assert!(
                a.prompt().starts_with(sc::CUT_AWAY_PROMPT),
                "{}",
                a.prompt()
            );
        };
        // y = 7/3 at x = 0 and 17/3 at x = 10: 400 below the line, 600 above it.
        for (pick, left) in [("5,1,10", 600.0), ("5,9,5", 400.0)] {
            let mut a = app();
            start(&mut a);
            typed(&mut a, &format!("{pick}\n"));
            assert_volumes(&a, &[left]);
        }
        let mut a = app();
        start(&mut a);
        // The click is on the top face; the CPlane point behind it is outside the box.
        let (x, y) = crate::snap::project(a.scene.camera(), [5.0, 9.0, 10.0]).unwrap();
        a.click(x, y);
        assert_volumes(&a, &[400.0]);
        for (pick, why) in [
            ("5,4,10", "between two parts"),
            ("5,-9,0", "not on the solid"),
        ] {
            let mut a = app();
            start(&mut a);
            let before = a.scene.doc.objects.clone();
            typed(&mut a, &format!("{pick}\n"));
            assert!(last(&a).contains(why), "{}", last(&a));
            assert_eq!(a.scene.doc.objects, before);
        }
    }

    /// A small hole in a large plate is a cut; a circle in a window of the plate is not, and
    /// neither is one around the whole plate.
    #[test]
    fn a_closed_curve_must_meet_the_material() {
        let plate = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":1000,"dy":1000,"dz":5},
            "b":{"kind":"box","dx":400,"dy":400,"dz":7,"xform":[1,0,0,300,0,1,0,300,0,0,1,-1,0,0,0,1]}}"#;
        let run = |circle: &str| {
            let mut a = app();
            let b = solid(&mut a, plate);
            let c = curve(&mut a, &format!("Circle\n{circle}\n"));
            typed(&mut a, &format!("WireCut\n{c}\n{b}\n\n\n"));
            a
        };
        assert_volumes(&run("100,100,0\n0.5"), &[1.25 * PI, 4.2e6 - 1.25 * PI]);
        for miss in ["500,500,0\n50", "500,500,0\n2000"] {
            let a = run(miss);
            assert!(last(&a).contains("does not cut"), "{miss}: {}", last(&a));
            assert_volumes(&a, &[4.2e6]);
        }
    }

    /// A free-form cut: the sheet's own surface is in both pieces.
    #[test]
    fn a_free_curve_cut_shares_one_curved_face() {
        let mut a = app();
        let b = solid(&mut a, BOX10);
        // The parabola y = 2 + x (10 - x) / 5, extended past the box by its control points.
        let y = |x: f64| 2.0 + x * (10.0 - x) / 5.0;
        let (x0, x1) = (-1.0, 11.0);
        // The middle control point is where the two end tangents meet.
        let mid = y(x0) + (10.0 - 2.0 * x0) / 5.0 * (x1 - x0) / 2.0;
        let c = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            rational: false,
            cvs: vec![x0, y(x0), 0.0, 1.0, 5.0, mid, 0.0, 1.0, x1, y(x1), 0.0, 1.0],
        };
        let c = a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.sync();
        typed(&mut a, &format!("WireCut\n{c}\n{b}\n\n\n"));
        // Below the parabola: 10 * (20 + 1000 / 30).
        let below = 10.0 * (20.0 + 100.0 / 3.0);
        assert_volumes(&a, &[1000.0 - below, below]);
        for i in solids(&a) {
            assert_eq!((i.face_count, i.kinds[0]), (6, 5), "{i:?}");
        }
    }

    /// A solid the curve does not divide stays, and is named.
    #[test]
    fn a_missed_solid_stays() {
        let mut a = app();
        let b = solid(&mut a, BOX10);
        let far = solid(
            &mut a,
            r#"{"kind":"box","dx":2,"dy":2,"dz":2,"xform":[1,0,0,50,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        let c = curve(&mut a, "Line\n5,-1,0\n5,11,0\n");
        typed(&mut a, &format!("WireCut\n{c}\n{b}\n{far}\n\n\n"));
        assert_volumes(&a, &[8.0, 500.0, 500.0]);
        assert!(a.scene.doc.objects.iter().any(|o| o.id_string() == far));
        let told = a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains(&far) && l.contains("not changed"));
        assert!(told, "{:?}", a.hud.cmd.transcript());
    }

    /// What cannot be cut is refused by name; nothing changes and no Undo step is added.
    #[test]
    fn refusals_change_nothing() {
        let mut a = app();
        let b = solid(&mut a, BOX10);
        let open = solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-5,-5,5],[15,-5,5],[15,15,5],[-5,15,5],[-5,-5,5]]}]]}"#,
        );
        let through = curve(&mut a, "Line\n5,-1,0\n5,11,0\n");
        let short = curve(&mut a, "Line\n5,-1,0\n5,6,0\n");
        let upright = curve(&mut a, "Line\n5,5,-1\n5,5,11\n");
        let eight = curve(&mut a, "Polyline\n2,2,0\n8,8,0\n8,2,0\n2,8,0\n2,2,0\n");
        let before = a.scene.doc.objects.clone();
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        for (cutter, target, depth, why) in [
            (&short, &b, "", "does not cut all the way through"),
            // A sheet that ends inside the box divides nothing.
            (&through, &b, "4", "does not cut all the way through"),
            (&upright, &b, "", "runs along the cut direction"),
            (&eight, &b, "", "WireCut"),
            (&open, &b, "", "is not a curve"),
            (&through, &open, "", "is not a closed solid"),
            (&through, &short, "", "is not a surface or polysurface"),
        ] {
            typed(&mut a, &format!("WireCut\n{cutter}\n{target}\n\n{depth}\n"));
            assert!(last(&a).contains(why), "{why}: {}", last(&a));
            assert!(!last(&a).starts_with("Cut into"), "{}", last(&a));
            assert_eq!(a.scene.doc.objects, before);
            assert_eq!(a.prompt(), "Command:");
        }
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );
    }
}
