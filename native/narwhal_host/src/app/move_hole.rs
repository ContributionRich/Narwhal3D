// SPDX-License-Identifier: GPL-3.0-or-later
//! MoveHole and CopyHole, run by the host itself (NEW in the native host; `shape_cmds`
//! routes their steps here). A round hole is found in the solid's RECIPE TREE: the
//! cylinder tool (and its coaxial cone drill-point tip) of a Boolean DIFFERENCE --
//! what RoundHole, BooleanDifference with a Cylinder, and their compositions record.
//! MoveHole translates those tools inside the tree; CopyHole subtracts translated copies
//! of them. Either way the result is the edited recipe replayed exactly by OCCT: the
//! hole wall stays ONE analytic CYLINDER face (a tip ONE CONE face), never facets, and
//! the solid is replaced as ONE Undo record. The OCCT replay and checks run on a worker
//! in a live session (`boolean_bg`).
//!
//! OURS (intended, reported): a hole is picked by a point on or inside it (its edge, its
//! centre): the recorded cylinder tool whose axis passes nearest the point, within 1.5
//! radii; holes of an OCCT master (no recipe) and holes not cut by a recorded cylinder
//! tool are refused by name (not implemented yet); the move vector is projected
//! perpendicular to the hole axis (it stays in the face plane of a straight hole); a
//! MoveHole that changes the volume or face count (the hole would leave the face, notch
//! an edge or meet another feature) is refused and nothing changes; a CopyHole that cuts
//! nothing is refused; CopyHole's copies are committed together at Enter; its
//! FromLastPoint / UseLastDistance / UseLastDirection options are not implemented yet.
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use serde_json::Value;

type M4 = [f64; 16];

const IDENTITY: M4 = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

/// Coaxiality / equal-radius tolerance (relative, unit vectors and model units).
const TOL: f64 = 1e-7;

/// MoveHole / CopyHole state of a run.
#[derive(Clone, Debug, Default)]
pub(super) struct State {
    /// The picked holes: indices into [`tools`] of the solid's tree.
    pub holes: Vec<usize>,
    /// The base point.
    pub from: Option<P3>,
    /// CopyHole: the copy targets so far.
    pub to: Vec<P3>,
}

/// One recorded hole tool in a recipe tree.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tool {
    /// Keys from the root to the tool node.
    pub path: Vec<&'static str>,
    pub cone: bool,
    /// The world matrix of the tool's parent node (its xform included).
    pub parent: M4,
    /// The tool's world placement (parent * own xform).
    pub world: M4,
    pub origin: P3,
    /// Unit world axis (local Z).
    pub axis: P3,
    /// World radius (the cone's base radius).
    pub radius: f64,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mulv(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

fn mul4(a: &M4, b: &M4) -> M4 {
    let mut o = [0.0; 16];
    for r in 0..4 {
        for c in 0..4 {
            o[4 * r + c] = (0..4).map(|k| a[4 * r + k] * b[4 * k + c]).sum();
        }
    }
    o
}

/// The linear part of `m` applied to `v`.
fn lin(m: &M4, v: P3) -> P3 {
    [0, 1, 2].map(|r| (0..3).map(|c| m[4 * r + c] * v[c]).sum())
}

/// `m`'s linear part inverted on `v`, or `None` when it is singular.
fn lin_solve(m: &M4, v: P3) -> Option<P3> {
    let col = |c: usize| [m[c], m[4 + c], m[8 + c]];
    let (a, b, c) = (col(0), col(1), col(2));
    let det = dot(a, cross(b, c));
    if det.abs() <= 1e-300 {
        return None;
    }
    // Cramer's rule.
    Some([
        dot(v, cross(b, c)) / det,
        dot(a, cross(v, c)) / det,
        dot(a, cross(b, v)) / det,
    ])
}

/// A node's row-major `xform` (identity when absent).
fn xform_of(node: &Value) -> Result<M4, String> {
    match node.get("xform") {
        None | Some(Value::Null) => Ok(IDENTITY),
        Some(Value::Array(a)) if a.len() == 16 => {
            let mut m = [0.0; 16];
            for (k, v) in a.iter().enumerate() {
                m[k] = v.as_f64().ok_or("the recipe xform is not numeric")?;
            }
            Ok(m)
        }
        Some(_) => Err("the recipe xform is malformed".into()),
    }
}

fn kind(node: &Value) -> &str {
    node.get("kind").and_then(Value::as_str).unwrap_or("")
}

/// A cylinder / cone tool's world data, or `None` (not a round tool, or scaled
/// non-uniformly: not a round hole).
fn tool_at(node: &Value, parent: M4, path: Vec<&'static str>) -> Result<Option<Tool>, String> {
    let cone = match kind(node) {
        "cylinder" => false,
        "cone" => true,
        _ => return Ok(None),
    };
    let Some(r) = node.get("radius").and_then(Value::as_f64) else {
        return Ok(None);
    };
    let world = mul4(&parent, &xform_of(node)?);
    let s = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|e| len(lin(&world, e)));
    let z = lin(&world, [0.0, 0.0, 1.0]);
    let (x, y) = (lin(&world, [1.0, 0.0, 0.0]), lin(&world, [0.0, 1.0, 0.0]));
    let uniform = (s[0] - s[1]).abs() <= TOL * s[0]
        && (s[0] - s[2]).abs() <= TOL * s[0]
        && dot(x, y).abs() <= TOL * s[0] * s[0]
        && dot(x, z).abs() <= TOL * s[0] * s[0];
    if s[0] <= 0.0 || !uniform {
        return Ok(None);
    }
    Ok(Some(Tool {
        path,
        cone,
        parent,
        world,
        origin: [world[3], world[7], world[11]],
        axis: mulv(z, 1.0 / s[2]),
        radius: r * s[0],
    }))
}

fn walk(
    node: &Value,
    parent: M4,
    path: &mut Vec<&'static str>,
    out: &mut Vec<Tool>,
) -> Result<(), String> {
    if kind(node) != "boolean" {
        return Ok(());
    }
    let m = mul4(&parent, &xform_of(node)?);
    let op = node.get("op").and_then(Value::as_str).unwrap_or("");
    if let Some(b) = node.get("b") {
        if op == "DIFFERENCE" {
            let mut p = path.clone();
            p.push("b");
            if let Some(t) = tool_at(b, m, p)? {
                out.push(t);
            }
        } else {
            path.push("b");
            walk(b, m, path, out)?;
            path.pop();
        }
    }
    if let Some(a) = node.get("a") {
        path.push("a");
        walk(a, m, path, out)?;
        path.pop();
    }
    Ok(())
}

/// Every cylinder / cone tool a Boolean DIFFERENCE of the tree subtracts.
pub(super) fn tools(tree: &Value) -> Result<Vec<Tool>, String> {
    let mut out = Vec::new();
    walk(tree, IDENTITY, &mut Vec::new(), &mut out)?;
    Ok(out)
}

/// The distance of `q` from the line through `o` along unit `d`.
fn off_axis(q: P3, o: P3, d: P3) -> f64 {
    len(cross(sub(q, o), d))
}

/// The hole picked at `q`: the cylinder whose axis passes nearest `q` (within 1.5 of its
/// radii) and every coaxial tool of the same radius (its drill-point tip), or `None`.
pub(super) fn pick(tools: &[Tool], q: P3) -> Option<Vec<usize>> {
    let (k, _) = tools
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.cone)
        .map(|(k, t)| (k, off_axis(q, t.origin, t.axis)))
        .filter(|(k, d)| *d <= 1.5 * tools[*k].radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    let c = &tools[k];
    let scale = c.radius.max(1.0);
    Some(
        tools
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                len(cross(t.axis, c.axis)) <= TOL
                    && off_axis(t.origin, c.origin, c.axis) <= TOL * scale
                    && (t.radius - c.radius).abs() <= TOL * scale
            })
            .map(|(i, _)| i)
            .collect(),
    )
}

/// `v` without its component along unit `axis`.
pub(super) fn in_plane(v: P3, axis: P3) -> P3 {
    sub(v, mulv(axis, dot(v, axis)))
}

fn node_mut<'a>(tree: &'a mut Value, path: &[&str]) -> Option<&'a mut Value> {
    path.iter().try_fold(tree, |n, k| n.get_mut(*k))
}

/// `node`'s xform made `T(w) * xform` (local translation `w`).
fn translate_node(node: &mut Value, w: P3) -> Result<(), String> {
    let mut x = xform_of(node)?;
    for (k, d) in w.iter().enumerate() {
        x[4 * k + 3] += d * x[15];
    }
    node["xform"] = serde_json::json!(x.to_vec());
    Ok(())
}

/// The tree with the tools `holes` moved by world `v` (projected perpendicular to the
/// hole axis).
pub(super) fn moved(tree: &Value, tools: &[Tool], holes: &[usize], v: P3) -> Result<Value, String> {
    let mut out = tree.clone();
    for &k in holes {
        let t = tools.get(k).ok_or("the hole is no longer in the recipe")?;
        let w = lin_solve(&t.parent, in_plane(v, t.axis)).ok_or("the hole's frame is singular")?;
        let n = node_mut(&mut out, &t.path).ok_or("the hole is no longer in the recipe")?;
        translate_node(n, w)?;
    }
    Ok(out)
}

/// The tree minus copies of the tools `holes`, one copy per world vector in `vs`
/// (each projected perpendicular to the hole axis).
pub(super) fn copied(
    tree: &Value,
    tools: &[Tool],
    holes: &[usize],
    vs: &[P3],
) -> Result<Value, String> {
    let mut out = tree.clone();
    for v in vs {
        for &k in holes {
            let t = tools.get(k).ok_or("the hole is no longer in the recipe")?;
            let mut copy = node_mut(&mut tree.clone(), &t.path)
                .ok_or("the hole is no longer in the recipe")?
                .clone();
            copy["xform"] = serde_json::json!(t.world.to_vec());
            translate_node(&mut copy, in_plane(*v, t.axis))?;
            out = serde_json::json!({"kind": "boolean", "op": "DIFFERENCE", "a": out, "b": copy});
        }
    }
    Ok(out)
}

/// The MoveHole / CopyHole result check (OURS, see the module doc) of the exact volumes
/// and face counts before and after.
pub(super) fn check(
    copy: bool,
    before: (f64, u64, bool),
    after: (f64, u64, bool),
) -> Result<(), String> {
    let (v0, f0, tight0) = before;
    let (v1, f1, tight1) = after;
    let tol = 1e-7 * v0.abs().max(1.0);
    if tight0 && !tight1 {
        return Err("the result is not airtight; nothing changed".into());
    }
    if copy {
        if v1 >= v0 - tol {
            return Err("the copied hole misses the solid; nothing was cut".into());
        }
        return Ok(());
    }
    if (v1 - v0).abs() > tol || f1 != f0 {
        return Err(
            "the moved hole would leave its face or meet another feature -- \
                    notched and merged holes are not implemented yet; nothing changed"
                .into(),
        );
    }
    Ok(())
}

/// The exact (volume, face count, airtight) of a recipe, replayed by OCCT.
#[cfg(feature = "exact")]
fn measure(json: &str) -> Result<(f64, u64, bool), String> {
    let bytes = crate::exact::replay(json)?;
    let i = crate::exact::inspect_brep(&bytes)?;
    if i.face_count == 0 {
        return Err("the result is empty".into());
    }
    Ok((i.volume, i.face_count, i.airtight != 0))
}

#[cfg(not(feature = "exact"))]
fn measure(_: &str) -> Result<(f64, u64, bool), String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// The edited recipe, checked exactly (OCCT; runs on a worker in a live session).
pub(super) fn hole_result(copy: bool, old: &str, new: Value) -> Result<Geometry, String> {
    let new = new.to_string();
    check(copy, measure(old)?, measure(&new)?)?;
    Ok(Geometry::Solid(crate::exact::Source::Recipe(new)))
}

/// The prompt of a MoveHole / CopyHole step.
pub(super) fn prompt(name: &str, s: &State) -> String {
    let verb = if name == "CopyHole" { "copy" } else { "move" };
    if s.from.is_none() {
        if s.holes.is_empty() {
            return format!("Select the hole to {verb} (click its edge or centre)");
        }
        return format!(
            "Select another hole, or the point to {verb} from{}",
            if name == "CopyHole" {
                " ( FromLastPoint  UseLastDistance  UseLastDirection )"
            } else {
                ""
            }
        );
    }
    if name == "CopyHole" && !s.to.is_empty() {
        return "Point to copy to. Press Enter when done".into();
    }
    format!("Point to {verb} to")
}

impl App {
    /// The recipe tree of the running MoveHole / CopyHole's solid, refused by name.
    pub(super) fn hole_tree(&self, solid: &str) -> Result<(String, Value), String> {
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == solid)
            .ok_or_else(|| format!("{solid}: no longer in the document"))?;
        match &o.geometry {
            Geometry::Solid(crate::exact::Source::Recipe(json)) => {
                let v: Value = serde_json::from_str(json)
                    .map_err(|_| "the solid's recipe is not JSON".to_string())?;
                Ok((json.clone(), v))
            }
            Geometry::Solid(crate::exact::Source::Master(_)) => Err(format!(
                "{solid}: has an analytic master and no recipe -- finding its holes is not \
                 implemented yet"
            )),
            _ => Err(format!(
                "{solid}: only holes in an exact solid can be moved or copied yet"
            )),
        }
    }

    /// A point while a MoveHole / CopyHole runs: a hole, the base point or a target.
    pub(super) fn hole_point(&mut self, name: &'static str, solid: &str, q: P3) -> Changed {
        let mut st = self.shapec_hole_state().unwrap_or_default();
        if st.from.is_none() {
            let found = self.hole_tree(solid).and_then(|(_, tree)| {
                let ts = tools(&tree)?;
                if ts.iter().all(|t| t.cone) {
                    return Err(
                        "has no hole cut by a recorded cylinder tool -- moving such \
                                holes is not implemented yet"
                            .into(),
                    );
                }
                Ok(pick(&ts, q))
            });
            match found {
                Ok(Some(h)) => {
                    if h.iter().all(|k| st.holes.contains(k)) {
                        // OURS: a point on an already-picked hole is the base point.
                        st.from = Some(q);
                    } else {
                        for k in h {
                            if !st.holes.contains(&k) {
                                st.holes.push(k);
                            }
                        }
                    }
                }
                Ok(None) if !st.holes.is_empty() => st.from = Some(q),
                Ok(None) => self
                    .hud
                    .cmd
                    .message(format!("{name}: no recorded round hole there")),
                Err(e) => return self.shapec_hole_end(format!("{name}: {e}")),
            }
            self.shapec_hole_set(st);
            return self.shapec_reask_quiet();
        }
        st.to.push(q);
        if name == "CopyHole" {
            self.shapec_hole_set(st);
            return self.shapec_reask_quiet();
        }
        self.shapec_hole_set(st);
        self.hole_commit(name, solid)
    }

    /// Enter while a MoveHole / CopyHole runs.
    pub(super) fn hole_enter(&mut self, name: &'static str, solid: &str) -> Changed {
        let st = self.shapec_hole_state().unwrap_or_default();
        if name == "CopyHole" && !st.to.is_empty() {
            return self.hole_commit(name, solid);
        }
        self.shapec_hole_end(format!("{name} cancelled"))
    }

    /// Builds the edited recipe and commits it (on a worker in a live session) as ONE
    /// Undo record.
    fn hole_commit(&mut self, name: &'static str, solid: &str) -> Changed {
        let st = self.shapec_hole_state().unwrap_or_default();
        let copy = name == "CopyHole";
        let built = self.hole_tree(solid).and_then(|(old, tree)| {
            let ts = tools(&tree)?;
            let from = st.from.ok_or("no base point")?;
            let vs: Vec<P3> = st.to.iter().map(|t| sub(*t, from)).collect();
            let new = if copy {
                copied(&tree, &ts, &st.holes, &vs)?
            } else {
                moved(&tree, &ts, &st.holes, vs[0])?
            };
            let holes = st
                .holes
                .iter()
                .filter(|k| ts.get(**k).is_some_and(|t| !t.cone))
                .count();
            Ok((old, new, holes))
        });
        let (old, new, holes) = match built {
            Ok(b) => b,
            Err(e) => return self.shapec_hole_end(format!("{name}: {e}")),
        };
        let n = if copy { st.to.len() } else { 1 };
        let color = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == solid)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        let solid = solid.to_string();
        let msg = if copy {
            format!("CopyHole: {n} cop{} made", if n == 1 { "y" } else { "ies" })
        } else {
            format!(
                "MoveHole: {holes} hole{} moved",
                if holes == 1 { "" } else { "s" }
            )
        };
        let build: super::boolean_bg::Build = Box::new(move || {
            let out = hole_result(copy, &old, new)?;
            Ok(super::boolean_bg::Built {
                made: vec![out],
                remove: vec![solid],
                color,
                extra: None,
                suffix: Some(msg),
            })
        });
        self.shapec_spawn_or_publish(name, build)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cyl(r: f64, x: f64, y: f64) -> Value {
        json!({"kind": "cylinder", "radius": r, "height": 14.0,
            "xform": [1., 0., 0., x, 0., -1., 0., y, 0., 0., -1., 12., 0., 0., 0., 1.]})
    }
    fn diff(a: Value, b: Value) -> Value {
        json!({"kind": "boolean", "op": "DIFFERENCE", "a": a, "b": b})
    }
    fn bx() -> Value {
        json!({"kind": "box", "dx": 10, "dy": 10, "dz": 10})
    }

    #[test]
    fn tools_are_found_through_differences_and_picked_by_axis() {
        let t = diff(diff(bx(), cyl(1.0, 3.0, 3.0)), cyl(2.0, 7.0, 7.0));
        let ts = tools(&t).unwrap();
        assert_eq!(ts.len(), 2);
        assert_eq!(ts[0].path, vec!["b"]);
        assert_eq!(ts[1].path, vec!["a", "b"]);
        assert_eq!(ts[0].axis, [0.0, 0.0, -1.0]);
        assert_eq!(ts[0].radius, 2.0);
        assert_eq!(pick(&ts, [7.5, 7.0, 10.0]), Some(vec![0]));
        assert_eq!(
            pick(&ts, [3.0, 4.0, 0.0]),
            Some(vec![1]),
            "its edge, any height"
        );
        assert_eq!(pick(&ts, [5.0, 3.0, 10.0]), None, "between the holes");
        // The tool of a UNION is not a hole; a box tool is not round.
        let u = json!({"kind": "boolean", "op": "UNION", "a": bx(), "b": cyl(1.0, 3.0, 3.0)});
        assert!(tools(&u).unwrap().is_empty());
        assert!(tools(&diff(bx(), bx())).unwrap().is_empty());
    }

    #[test]
    fn a_coaxial_tip_belongs_to_its_hole_and_moves_with_it() {
        let tip = json!({"kind": "cone", "radius": 1.0, "height": 0.6,
            "xform": [1., 0., 0., 3., 0., -1., 0., 3., 0., 0., -1., 6., 0., 0., 0., 1.]});
        let t = diff(
            diff(diff(bx(), cyl(1.0, 3.0, 3.0)), tip),
            cyl(1.0, 7.0, 7.0),
        );
        let ts = tools(&t).unwrap();
        let h = pick(&ts, [3.0, 3.0, 10.0]).unwrap();
        assert_eq!(
            h,
            vec![1, 2],
            "the cylinder and its tip, not the other hole"
        );
        let m = moved(&t, &ts, &h, [1.0, 2.0, 5.0]).unwrap();
        let ts2 = tools(&m).unwrap();
        // Moved in the plane only: z is projected out.
        assert_eq!(ts2[1].origin, [4.0, 5.0, 6.0]);
        assert_eq!(ts2[2].origin, [4.0, 5.0, 12.0]);
        assert_eq!(ts2[0].origin, ts[0].origin, "the other hole stays");
    }

    #[test]
    fn a_moved_tool_under_a_transformed_parent_lands_at_the_world_vector() {
        // The whole solid was rotated 90 deg about Z and moved by (100, 0, 0).
        let mut t = diff(bx(), cyl(1.0, 3.0, 3.0));
        t["xform"] = json!([0., -1., 0., 100., 1., 0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.]);
        let ts = tools(&t).unwrap();
        assert_eq!(ts[0].origin, [97.0, 3.0, 12.0]);
        let m = moved(&t, &ts, &[0], [1.0, 0.0, 0.0]).unwrap();
        assert_eq!(tools(&m).unwrap()[0].origin, [98.0, 3.0, 12.0]);
        // CopyHole: the copies are world-placed DIFFERENCEs of the whole tree.
        let c = copied(&t, &ts, &[0], &[[0.0, 2.0, 0.0], [0.0, 4.0, 0.0]]).unwrap();
        let tc = tools(&c).unwrap();
        let o: Vec<P3> = tc.iter().map(|t| t.origin).collect();
        assert_eq!(
            o,
            vec![[97.0, 7.0, 12.0], [97.0, 5.0, 12.0], [97.0, 3.0, 12.0]]
        );
    }

    #[test]
    fn checks_refuse_a_changed_move_and_an_empty_copy() {
        assert!(check(false, (900.0, 7, true), (900.0, 7, true)).is_ok());
        assert!(check(false, (900.0, 7, true), (901.0, 7, true)).is_err());
        assert!(check(false, (900.0, 7, true), (900.0, 8, true)).is_err());
        assert!(check(false, (900.0, 7, true), (900.0, 7, false)).is_err());
        assert!(check(true, (900.0, 7, true), (880.0, 8, true)).is_ok());
        assert!(check(true, (900.0, 7, true), (900.0, 7, true)).is_err());
    }
}

#[cfg(all(test, feature = "exact"))]
mod app_tests {
    use super::super::tests::{app, solid, typed};
    use super::*;
    use serde_json::json;

    fn summary(a: &App) -> serde_json::Map<String, Value> {
        let d = &a.history.authority.as_ref().unwrap().doc;
        let id = d.object_ids()[0];
        (*d.object(id).unwrap().master.as_ref().unwrap().summary).clone()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l == line)
    }
    /// A 10 box with one RoundHole of radius 1 at (5, 5): `Through=Yes` or blind
    /// `Depth=4 DrillPointAngle=118`.
    fn drilled(a: &mut App, opts: &str) {
        a.ensure_authority().unwrap();
        solid(a, r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#);
        a.scene.selected = vec![0];
        typed(a, &format!("RoundHole\n{opts}\nRadius=1\n5,5,10\n\n"));
        a.scene.selected = vec![0];
    }
    /// The world axis point of the face of the solid nearest `q` when it is a cylinder.
    fn wall_axis(a: &App, q: P3) -> Option<P3> {
        let Geometry::Solid(s) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        let f = crate::exact::nearest_face_radius(s, q).unwrap()?;
        (f.kind == 1).then_some(f.center?)
    }
    const PI: f64 = std::f64::consts::PI;

    /// MoveHole: the hole wall is still ONE cylinder face, now about the new axis; volume
    /// and faces unchanged, airtight, ONE Undo record.
    #[test]
    fn move_hole_moves_the_exact_hole_in_one_undo() {
        let mut a = app();
        drilled(&mut a, "Through=Yes");
        let before = summary(&a);
        let n = undos(&a);
        // The hole by its edge, the base point at its centre, the target (z projected out).
        typed(&mut a, "MoveHole\n6,5,10\n5,5,10\n8,7,13\n");
        assert!(
            said(&a, "MoveHole: 1 hole moved"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let s = summary(&a);
        assert_eq!(s["face_types"], json!({"PLANE": 6, "CYLINDER": 1}), "{s:?}");
        assert_eq!(s["airtight"], true);
        let v = s["volume"].as_f64().unwrap();
        assert!((v - before["volume"].as_f64().unwrap()).abs() < 1e-6);
        assert!((v - (1000.0 - PI * 10.0)).abs() < 1e-6);
        assert_eq!(undos(&a), n + 1);
        let c = wall_axis(&a, [8.0, 7.0, 5.0]).expect("the wall is at the new place");
        assert!(
            (c[0] - 8.0).abs() < 1e-9 && (c[1] - 7.0).abs() < 1e-9,
            "{c:?}"
        );
        assert!(
            wall_axis(&a, [3.0, 3.0, 5.0]).is_none(),
            "no wall at the old place"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(summary(&a), before);
    }

    /// CopyHole: a box with one hole -> three holes in ONE Undo record, volume
    /// 1000 - 3 pi r^2 10; a blind drilled hole keeps its depth and tip.
    #[test]
    fn copy_hole_copies_through_and_blind_holes_exactly() {
        let mut a = app();
        drilled(&mut a, "Through=Yes");
        let n = undos(&a);
        typed(&mut a, "CopyHole\n5,5,10\n5,5,10\n2,2,10\n8,8,10\n\n");
        assert!(
            said(&a, "CopyHole: 2 copies made"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let s = summary(&a);
        assert_eq!(s["face_types"], json!({"PLANE": 6, "CYLINDER": 3}), "{s:?}");
        assert_eq!(s["airtight"], true);
        assert!((s["volume"].as_f64().unwrap() - (1000.0 - 3.0 * PI * 10.0)).abs() < 1e-6);
        assert_eq!(undos(&a), n + 1, "ONE Undo record");

        let mut b = app();
        drilled(&mut b, "Through=No\nDepth=4\nDrillPointAngle=118");
        typed(&mut b, "CopyHole\n5,5,10\n5,5,10\n2,5,10\n\n");
        let s = summary(&b);
        assert_eq!(
            s["face_types"],
            json!({"PLANE": 6, "CYLINDER": 2, "CONE": 2}),
            "{s:?}"
        );
        assert_eq!(s["airtight"], true);
        let h = 1.0 / 59f64.to_radians().tan();
        let want = 1000.0 - 2.0 * (PI * 4.0 + PI * h / 3.0);
        assert!((s["volume"].as_f64().unwrap() - want).abs() < 1e-6, "{s:?}");
    }

    /// A move off the face edge, a copy into empty space and an OCCT master are refused
    /// by name; nothing changes.
    #[test]
    fn hole_refusals_change_nothing() {
        let mut a = app();
        drilled(&mut a, "Through=Yes");
        let (before, n) = (summary(&a), undos(&a));
        typed(&mut a, "MoveHole\n5,5,10\n5,5,10\n9.5,5,10\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.starts_with("MoveHole: the moved hole would leave")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        a.scene.selected = vec![0];
        typed(&mut a, "CopyHole\n5,5,10\n5,5,10\n50,5,10\n\n");
        assert!(said(
            &a,
            "CopyHole: the copied hole misses the solid; nothing was cut"
        ));
        a.scene.selected = vec![0];
        typed(&mut a, "MoveHole\n1,1,10\n");
        assert!(said(&a, "MoveHole: no recorded round hole there"));
        typed(&mut a, "FromLastPoint\n");
        assert!(said(&a, "MoveHole: FromLastPoint: not implemented yet"));
        typed(&mut a, "\n");
        assert_eq!((summary(&a), undos(&a)), (before, n));
        let mut b = app();
        b.ensure_authority().unwrap();
        solid(&mut b, r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#);
        b.scene.selected = vec![0];
        typed(&mut b, "MoveHole\n5,5,10\n");
        assert!(
            b.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("no hole cut by a recorded cylinder")),
            "{:?}",
            b.hud.cmd.transcript()
        );
    }
}
