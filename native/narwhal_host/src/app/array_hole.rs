// SPDX-License-Identifier: GPL-3.0-or-later
//! ArrayHole (NEW in the native host, #1535): a round hole of a solid copied in rows and
//! columns. The hole is picked as in `move_hole` (its recorded cylinder tool with its
//! drill-point tip), then: the number in the first direction, a point that gives that
//! direction, its spacing, the number in the second direction and its spacing.
//!
//! OURS: the picked hole is position (1,1). Both directions are perpendicular to the hole
//! axis; the second is the first turned by 90 degrees, counter-clockwise as seen against
//! the CPlane Z (a negative spacing goes the other way). A spacing is typed or picked; Enter
//! takes the distance to the direction point for the first and the first spacing for the
//! second. The number of a direction with one hole leaves no spacing to ask for.
//!
//! The result is the recipe minus moved copies of the hole's tools, replayed by OCCT, so
//! every wall is ONE analytic cylinder face. The copies of one tool are one balanced UNION:
//! a chain of differences would pass the nesting limit of recipes at about 60 holes. Every
//! copy must cut exactly what the picked hole cuts (volume, and faces of each type, edges
//! and vertices); otherwise the whole array is refused with the first position that differs.
use super::move_hole::{
    cross, dot, hole_at, in_plane, len, mulv, placed, sub, tools, without, Tool, TOL,
};
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use serde_json::{json, Value};

pub(super) const NAME: &str = "ArrayHole";

/// The most positions of one array.
const MAX_HOLES: u64 = 10_000;

/// The typed and picked array so far (the hole itself is in `move_hole::State`).
#[derive(Clone, Debug, Default)]
pub(super) struct Grid {
    n1: Option<u32>,
    /// Unit first direction, perpendicular to the hole axis.
    dir: Option<P3>,
    /// The distance from the hole to the direction point.
    reach: f64,
    s1: Option<f64>,
    n2: Option<u32>,
    s2: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Hole,
    Count1,
    Direction,
    Spacing1,
    Count2,
    Spacing2,
    Ready,
}

fn step(picked: bool, g: &Grid) -> Step {
    match () {
        _ if !picked => Step::Hole,
        _ if g.n1.is_none() => Step::Count1,
        _ if g.dir.is_none() => Step::Direction,
        _ if g.s1.is_none() && g.n1 != Some(1) => Step::Spacing1,
        _ if g.n2.is_none() => Step::Count2,
        _ if g.s2.is_none() && g.n2 != Some(1) => Step::Spacing2,
        _ => Step::Ready,
    }
}

impl Grid {
    /// The spacing taken by Enter.
    fn default_spacing(&self) -> f64 {
        self.s1.unwrap_or(self.reach)
    }

    /// Every copy as (its position, its offset from the picked hole), row by row.
    fn copies(&self, second: P3) -> Vec<((u32, u32), P3)> {
        let first = self.dir.unwrap_or_default();
        let (s1, s2) = (self.s1.unwrap_or(0.0), self.s2.unwrap_or(0.0));
        let mut out = Vec::new();
        for j in 0..self.n2.unwrap_or(1) {
            for i in 0..self.n1.unwrap_or(1) {
                if (i, j) != (0, 0) {
                    let (a, b) = (s1 * f64::from(i), s2 * f64::from(j));
                    out.push((
                        (i + 1, j + 1),
                        [0, 1, 2].map(|k| first[k] * a + second[k] * b),
                    ));
                }
            }
        }
        out
    }
}

/// The second direction: `first` turned by 90 degrees about the hole `axis`,
/// counter-clockwise as seen against the CPlane normal `up`.
fn second_direction(first: P3, axis: P3, up: P3) -> P3 {
    // An axis in the CPlane: the side the hole is drilled from is up.
    let n = if dot(axis, up) > TOL {
        axis
    } else {
        mulv(axis, -1.0)
    };
    cross(n, first)
}

/// A typed number of holes.
fn count(word: &str) -> Result<u32, String> {
    match word.trim().parse::<u32>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!("{word}: type a whole number of 1 or more")),
    }
}

/// One UNION of `nodes`, nested as little as possible.
fn union(nodes: &[Value]) -> Value {
    match nodes {
        [one] => one.clone(),
        _ => {
            let (a, b) = nodes.split_at(nodes.len() / 2);
            json!({"kind": "boolean", "op": "UNION", "a": union(a), "b": union(b)})
        }
    }
}

/// The tree minus a copy of the tools `holes` at each offset. A cylinder is cut before its
/// tip, in the recorded order.
fn arrayed(tree: &Value, tools: &[Tool], holes: &[usize], at: &[P3]) -> Result<Value, String> {
    let mut out = tree.clone();
    for &k in holes.iter().rev() {
        let t = tools.get(k).ok_or("the hole is no longer in the recipe")?;
        let copies = at
            .iter()
            .map(|v| placed(tree, t, *v))
            .collect::<Result<Vec<_>, _>>()?;
        out = json!({"kind": "boolean", "op": "DIFFERENCE", "a": out, "b": union(&copies)});
    }
    Ok(out)
}

/// What is compared between solids: the volume, then the faces of each type, the edges
/// and the vertices.
#[derive(Clone, Debug, PartialEq)]
struct Measure {
    volume: f64,
    airtight: bool,
    counts: Vec<i64>,
}

fn measure(bytes: &[u8]) -> Result<Measure, String> {
    let i = crate::exact::inspect_brep(bytes)?;
    let mut counts: Vec<i64> = i.kinds.iter().map(|n| *n as i64).collect();
    counts.extend([
        i.face_count as i64,
        i.edge_count as i64,
        i.vertex_count as i64,
    ]);
    Ok(Measure {
        volume: i.volume,
        airtight: i.airtight != 0,
        counts,
    })
}

/// Whether `after` is `old` with `n` more holes, each one exactly what the picked hole is
/// to the solid without it (`plain`).
fn same_holes(plain: &Measure, old: &Measure, after: &Measure, n: usize) -> bool {
    let cut = plain.volume - old.volume;
    let tol = TOL * plain.volume.abs().max(1.0);
    after.airtight
        && (old.volume - after.volume - n as f64 * cut).abs() <= tol
        && (0..old.counts.len()).all(|k| {
            after.counts[k] - old.counts[k] == n as i64 * (old.counts[k] - plain.counts[k])
        })
}

/// The first index in `0..n` refused by `good` (`good(k)`: the first `k` copies are good),
/// when all `n` together are refused. A copy that is refused stays refused among more.
fn first_bad(n: usize, mut good: impl FnMut(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, n);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if good(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Whether the picked hole is cut short by an edge of the solid or by another feature: an
/// open edge runs around its wall (the seam of a full wall is parallel to the axis).
fn cut_short(bytes: &[u8], t: &Tool) -> Result<bool, String> {
    let tol = 1e-6 * t.radius.max(1.0);
    let on_wall = |p: P3| (len(in_plane(sub(p, t.origin), t.axis)) - t.radius).abs() <= tol;
    Ok(crate::exact::edge_curves_of(bytes)?.iter().any(|c| {
        let p = crate::tess::sample_curve(c, 1.0);
        let (Some(a), Some(b)) = (p.first(), p.last()) else {
            return false;
        };
        len(in_plane(sub(*b, *a), t.axis)) > tol && p.iter().all(|q| on_wall(*q))
    }))
}

/// The arrayed solid, checked exactly (OCCT; runs on a worker in a live session).
fn result(old: &str, holes: &[usize], copies: &[((u32, u32), P3)]) -> Result<Geometry, String> {
    let tree: Value = serde_json::from_str(old).map_err(|_| "the solid's recipe is not JSON")?;
    let ts = tools(&tree)?;
    let wall = holes
        .iter()
        .filter_map(|k| ts.get(*k))
        .find(|t| !t.cone)
        .ok_or("no hole picked")?;
    let at: Vec<P3> = copies.iter().map(|c| c.1).collect();
    let refused = |(i, j): (u32, u32), why: &str| {
        Err(format!("the hole at ({i},{j}) {why}; nothing changed"))
    };
    // The copies among themselves (touching walls leave no material between them).
    if let Some(c) = copies
        .iter()
        .find(|c| len(c.1) <= 2.0 * wall.radius * (1.0 + TOL))
    {
        return refused(c.0, "would overlap the hole beside it");
    }
    let bytes = crate::exact::replay(old)?;
    if cut_short(&bytes, wall)? {
        return Err(
            "the picked hole is not a whole round hole (an edge or another feature cuts it): \
             not implemented yet"
                .into(),
        );
    }
    let before = measure(&bytes)?;
    let plain = without(&tree, &ts, holes).ok_or("the hole is no longer in the recipe")?;
    let plain = measure(&crate::exact::replay(&plain.to_string())?)?;
    let build = |n: usize| -> Result<(String, bool), String> {
        let new = arrayed(&tree, &ts, holes, &at[..n])?.to_string();
        let m = measure(&crate::exact::replay(&new)?)?;
        Ok((new, same_holes(&plain, &before, &m, n)))
    };
    let why = match build(at.len()) {
        Ok((new, true)) => return Ok(Geometry::Solid(crate::exact::Source::Recipe(new))),
        Ok((_, false)) => "would leave the face or meet another feature".to_string(),
        Err(e) => format!("cannot be cut ({e})"),
    };
    let bad = first_bad(at.len(), |n| matches!(build(n), Ok((_, true))));
    refused(copies[bad].0, &why)
}

/// The prompt of an ArrayHole step.
pub(super) fn prompt(picked: bool, g: &Grid) -> String {
    let spacing = |which: &str| {
        format!(
            "Spacing in the {which} direction <{}>:",
            super::shape_cmds::py_g(g.default_spacing())
        )
    };
    match step(picked, g) {
        Step::Hole => "Select the hole to array (click its edge or centre)".into(),
        Step::Count1 => "Number of holes in the first direction:".into(),
        Step::Direction => "First direction point".into(),
        Step::Spacing1 => spacing("first"),
        Step::Count2 => "Number of holes in the second direction:".into(),
        Step::Spacing2 | Step::Ready => spacing("second"),
    }
}

impl App {
    /// A picked or typed point: the hole, the first direction or a spacing.
    pub(super) fn array_hole_point(&mut self, solid: &str, q: P3) -> Changed {
        let mut st = self.shapec_hole_state().unwrap_or_default();
        let at = step(!st.holes.is_empty(), &st.array);
        if at == Step::Hole {
            match self.hole_tree(solid).and_then(|(_, t)| hole_at(&t, q)) {
                Ok(Some(h)) => {
                    st.holes = h;
                    self.shapec_hole_set(st);
                }
                Ok(None) => self
                    .hud
                    .cmd
                    .message(format!("{NAME}: no recorded round hole there")),
                Err(e) => return self.shapec_hole_end(format!("{NAME}: {e}")),
            }
            return self.shapec_reask_quiet();
        }
        let wall = match self.array_hole_wall(solid, &st.holes) {
            Ok(t) => t,
            Err(e) => return self.shapec_hole_end(format!("{NAME}: {e}")),
        };
        let v = in_plane(sub(q, wall.origin), wall.axis);
        match at {
            Step::Direction if len(v) > TOL * wall.radius.max(1.0) => {
                st.array.reach = len(v);
                st.array.dir = Some(mulv(v, 1.0 / len(v)));
                self.shapec_hole_set(st);
            }
            Step::Direction => self
                .hud
                .cmd
                .message(format!("{NAME}: that point is on the hole axis")),
            Step::Spacing1 | Step::Spacing2 => {
                let first = st.array.dir.unwrap_or_default();
                let along = if at == Step::Spacing1 {
                    first
                } else {
                    second_direction(first, wall.axis, self.array_hole_up())
                };
                return self.array_hole_spacing(solid, dot(v, along));
            }
            _ => self
                .hud
                .cmd
                .message(format!("{NAME}: type a whole number of 1 or more")),
        }
        self.shapec_reask_quiet()
    }

    /// Enter: the shown spacing; without one the command ends.
    pub(super) fn array_hole_enter(&mut self, solid: &str) -> Changed {
        let st = self.shapec_hole_state().unwrap_or_default();
        match step(!st.holes.is_empty(), &st.array) {
            Step::Spacing1 | Step::Spacing2 => {
                self.array_hole_spacing(solid, st.array.default_spacing())
            }
            _ => self.shapec_hole_end(format!("{NAME} cancelled")),
        }
    }

    /// A typed number.
    pub(super) fn array_hole_word(&mut self, solid: &str, word: &str) -> Changed {
        let mut st = self.shapec_hole_state().unwrap_or_default();
        let at = step(!st.holes.is_empty(), &st.array);
        let refused = match at {
            Step::Count1 | Step::Count2 => match count(word) {
                Ok(n) if u64::from(n) * u64::from(st.array.n1.unwrap_or(1)) > MAX_HOLES => {
                    format!("{word}: more than {MAX_HOLES} holes in one array")
                }
                Ok(n) => {
                    if at == Step::Count1 {
                        st.array.n1 = Some(n);
                    } else {
                        st.array.n2 = Some(n);
                    }
                    self.shapec_hole_set(st);
                    return self.array_hole_next(solid);
                }
                Err(e) => e,
            },
            Step::Spacing1 | Step::Spacing2 => match word.trim().parse::<f64>() {
                Ok(s) => return self.array_hole_spacing(solid, s),
                Err(_) => format!("{word}: type a distance or pick a point"),
            },
            _ => format!("{word}: not implemented yet"),
        };
        self.hud.cmd.message(format!("{NAME}: {refused}"));
        self.shapec_reask_quiet()
    }

    fn array_hole_spacing(&mut self, solid: &str, s: f64) -> Changed {
        if !s.is_finite() || s.abs() <= TOL {
            self.hud
                .cmd
                .message(format!("{NAME}: the spacing must not be 0"));
            return self.shapec_reask_quiet();
        }
        let mut st = self.shapec_hole_state().unwrap_or_default();
        if step(true, &st.array) == Step::Spacing1 {
            st.array.s1 = Some(s);
        } else {
            st.array.s2 = Some(s);
        }
        self.shapec_hole_set(st);
        self.array_hole_next(solid)
    }

    /// Asks for the next value, or builds the array when nothing is missing.
    fn array_hole_next(&mut self, solid: &str) -> Changed {
        let st = self.shapec_hole_state().unwrap_or_default();
        if step(!st.holes.is_empty(), &st.array) != Step::Ready {
            return self.shapec_reask_quiet();
        }
        let (n1, n2) = (st.array.n1.unwrap_or(1), st.array.n2.unwrap_or(1));
        if (n1, n2) == (1, 1) {
            return self
                .shapec_hole_end(format!("{NAME}: 1 x 1 is the picked hole; nothing changed"));
        }
        let ready = self
            .array_hole_wall(solid, &st.holes)
            .and_then(|w| Ok((w, self.hole_tree(solid)?.0)));
        let (wall, old) = match ready {
            Ok(r) => r,
            Err(e) => return self.shapec_hole_end(format!("{NAME}: {e}")),
        };
        let first = st.array.dir.unwrap_or_default();
        let second = second_direction(first, wall.axis, self.array_hole_up());
        let copies = st.array.copies(second);
        let color = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == solid)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        let solid = solid.to_string();
        let build: super::boolean_bg::Build = Box::new(move || {
            Ok(super::boolean_bg::Built {
                made: vec![result(&old, &st.holes, &copies)?],
                remove: vec![solid],
                color,
                extra: None,
                suffix: Some(format!("{NAME}: {n1} x {n2} holes, {} added", copies.len())),
            })
        });
        self.shapec_spawn_or_publish(NAME, build)
    }

    /// The cylinder tool of the picked hole.
    fn array_hole_wall(&self, solid: &str, holes: &[usize]) -> Result<Tool, String> {
        let ts = tools(&self.hole_tree(solid)?.1)?;
        holes
            .iter()
            .filter_map(|k| ts.get(*k))
            .find(|t| !t.cone)
            .cloned()
            .ok_or_else(|| "the hole is no longer in the recipe".into())
    }

    /// The Z direction of the active CPlane.
    fn array_hole_up(&self) -> P3 {
        self.scene.camera().cplane[3]
    }
}

#[cfg(test)]
mod tests {
    use super::super::move_hole::pick;
    use super::*;

    fn cyl(x: f64, y: f64) -> Value {
        json!({"kind": "cylinder", "radius": 1.0, "height": 6.0,
            "xform": [1., 0., 0., x, 0., -1., 0., y, 0., 0., -1., 5., 0., 0., 0., 1.]})
    }
    fn plate() -> Value {
        json!({"kind": "boolean", "op": "DIFFERENCE", "b": cyl(3.0, 3.0),
            "a": {"kind": "box", "dx": 20, "dy": 20, "dz": 4}})
    }
    fn depth(n: &Value) -> usize {
        ["a", "b"]
            .iter()
            .filter_map(|k| n.get(*k))
            .map(|c| 1 + depth(c))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn many_copies_stay_shallow_and_every_copy_is_a_hole_again() {
        let t = plate();
        let ts = tools(&t).unwrap();
        let at: Vec<P3> = (1..=1000).map(|k| [f64::from(k), 0.0, 0.0]).collect();
        let out = arrayed(&t, &ts, &[0], &at).unwrap();
        assert_eq!(depth(&out), 11, "the tools, under 10 levels of UNION");
        let back = tools(&out).unwrap();
        assert_eq!(back.len(), 1001);
        let h = pick(&back, [503.0, 3.0, 4.0]).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(back[h[0]].origin, [503.0, 3.0, 5.0]);
    }

    #[test]
    fn a_removed_tool_leaves_its_neighbours_in_place() {
        // A turned solid: the placement of the removed difference goes to the box.
        let turned = json!([0., -1., 0., 100., 1., 0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.]);
        let mut t = plate();
        t["xform"] = turned.clone();
        let ts = tools(&t).unwrap();
        let bare = without(&t, &ts, &[0]).unwrap();
        assert_eq!(bare["kind"], "box");
        assert_eq!(bare["xform"], turned);
        // One member of a UNION: the others stay where they were.
        let many = arrayed(&t, &ts, &[0], &[[0.0, 5.0, 0.0], [0.0, 9.0, 0.0]]).unwrap();
        let all = tools(&many).unwrap();
        let gone = pick(&all, [97.0, 8.0, 0.0]).unwrap();
        let left = tools(&without(&many, &all, &gone).unwrap()).unwrap();
        let y: Vec<f64> = left.iter().map(|t| t.origin[1]).collect();
        assert_eq!(y, vec![12.0, 3.0]);
    }

    #[test]
    fn the_first_refused_copy_is_found() {
        for bad in 0..9 {
            assert_eq!(first_bad(9, |n| n <= bad), bad);
        }
    }

    #[test]
    fn the_second_direction_turns_counter_clockwise_seen_from_above() {
        let (x, z) = ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        for axis in [z, [0.0, 0.0, -1.0]] {
            assert_eq!(second_direction(x, axis, z), [0.0, 1.0, 0.0]);
        }
    }
}

#[cfg(all(test, feature = "exact"))]
mod app_tests {
    use super::super::tests::{app, solid, typed};
    use super::*;
    use serde_json::Map;

    const PI: f64 = std::f64::consts::PI;

    fn summary(a: &App) -> Map<String, Value> {
        let d = &a.history.authority.as_ref().unwrap().doc;
        let id = d.object_ids()[0];
        (*d.object(id).unwrap().master.as_ref().unwrap().summary).clone()
    }
    fn volume(a: &App) -> f64 {
        summary(a)["volume"].as_f64().unwrap()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l == line)
    }
    fn recipe(a: &App) -> String {
        match &a.scene.doc.objects[0].geometry {
            Geometry::Solid(crate::exact::Source::Recipe(j)) => j.clone(),
            g => panic!("{g:?}"),
        }
    }
    /// A 20 x 20 x 4 plate with RoundHoles of radius 1 at `at`, selected.
    fn plate(opts: &str, at: &[&str]) -> App {
        let mut a = app();
        a.ensure_authority().unwrap();
        solid(&mut a, r#"{"kind":"box","dx":20,"dy":20,"dz":4}"#);
        for p in at {
            a.scene.selected = vec![0];
            typed(&mut a, &format!("RoundHole\n{opts}\nRadius=1\n{p},4\n\n"));
        }
        a.scene.selected = vec![0];
        a
    }
    /// The (x, y, lowest z) of every whole circle of radius 1 around a wall's lower end.
    fn floors(a: &App) -> Vec<[i64; 3]> {
        let bytes = crate::exact::replay(&recipe(a)).unwrap();
        let mut out = Vec::new();
        for c in crate::exact::edge_curves_of(&bytes).unwrap() {
            let p = crate::tess::sample_curve(&c, 10.0);
            let (lo, hi) = p.iter().fold(([f64::MAX; 3], [f64::MIN; 3]), |(l, h), q| {
                (
                    [0, 1, 2].map(|k| l[k].min(q[k])),
                    [0, 1, 2].map(|k| h[k].max(q[k])),
                )
            });
            if (hi[0] - lo[0] - 2.0).abs() < 1e-2 && hi[2] - lo[2] < 1e-9 && hi[2] < 3.9 {
                let k = |v: f64| (v * 100.0).round() as i64;
                out.push([k((lo[0] + hi[0]) / 2.0), k((lo[1] + hi[1]) / 2.0), k(lo[2])]);
            }
        }
        out.sort_unstable();
        out
    }

    /// The acceptance case: 3 x 2 through holes, ONE Undo step, the same after save and
    /// reload.
    #[test]
    fn a_plate_gets_three_by_two_exact_holes_that_survive_a_reload() {
        let mut a = plate("Through=Yes", &["3,3"]);
        let (single, n) = (summary(&a), undos(&a));
        typed(&mut a, "ArrayHole\n4,3,4\n3\n9,3,4\n5\n2\n7\n");
        assert!(
            said(&a, "ArrayHole: 3 x 2 holes, 5 added"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let s = summary(&a);
        assert_eq!(s["face_types"], json!({"PLANE": 6, "CYLINDER": 6}), "{s:?}");
        assert_eq!(s["airtight"], true);
        assert!((volume(&a) - (1600.0 - 24.0 * PI)).abs() < 1e-6);
        let at: Vec<[i64; 3]> = [3, 8, 13]
            .iter()
            .flat_map(|x| [3, 10].map(|y| [x * 100, y * 100, 0]))
            .collect();
        assert_eq!(floors(&a), at);
        assert_eq!(undos(&a), n + 1);

        let dir = std::env::temp_dir().join(format!("nw-arrayhole-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plate.3dm");
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        doc.save_3dm_copy(&path).unwrap();
        let mut b = app();
        typed(&mut b, &format!("Open {}\n", path.display()));
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(b.scene.doc.objects.len(), 1, "{:?}", b.hud.cmd.transcript());
        let json = |a: &App| serde_json::from_str::<Value>(&recipe(a)).unwrap();
        assert_eq!(json(&b), json(&a), "the recipe");
        assert_eq!(
            crate::exact::replay(&recipe(&b)).unwrap(),
            crate::exact::replay(&recipe(&a)).unwrap(),
            "rebuilt byte for byte"
        );
        assert_eq!(summary(&b)["volume"], s["volume"]);

        typed(&mut a, "Undo\n");
        assert_eq!(summary(&a), single);
    }

    /// Blind holes keep their depth, flat or with a drill point.
    #[test]
    fn blind_holes_keep_their_depth() {
        let mut a = plate("Through=No\nDepth=2\nDrillPointAngle=180", &["3,3"]);
        let cut = 1600.0 - volume(&a);
        assert!((cut - 2.0 * PI).abs() < 1e-6, "{cut}");
        // Enter takes the distance to the direction point, then the first spacing.
        typed(&mut a, "ArrayHole\n3,3,4\n2\n8,3,4\n\n2\n\n");
        assert!(
            (volume(&a) - (1600.0 - 8.0 * PI)).abs() < 1e-6,
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(
            floors(&a),
            [[300, 300], [300, 800], [800, 300], [800, 800]].map(|[x, y]| [x, y, 200])
        );

        let mut b = plate("Through=No\nDepth=2\nDrillPointAngle=118", &["3,3"]);
        let cut = 1600.0 - volume(&b);
        typed(&mut b, "ArrayHole\n3,3,4\n2\n9,3,4\n6\n2\n6\n");
        let s = summary(&b);
        assert_eq!(
            s["face_types"],
            json!({"PLANE": 6, "CYLINDER": 4, "CONE": 4}),
            "{:?}",
            b.hud.cmd.transcript()
        );
        assert!((volume(&b) - (1600.0 - 4.0 * cut)).abs() < 1e-6);
        assert_eq!(
            floors(&b),
            [[300, 300], [300, 900], [900, 300], [900, 900]].map(|[x, y]| [x, y, 200])
        );
    }

    /// A number below 1 is asked for again; 1 x 1 changes nothing.
    #[test]
    fn counts_are_asked_again_and_one_by_one_is_a_no_op() {
        let mut a = plate("Through=Yes", &["3,3"]);
        let (before, n) = (summary(&a), undos(&a));
        typed(&mut a, "ArrayHole\n3,3,4\n0\n-2\n1.5\n");
        for w in ["0", "-2", "1.5"] {
            let line = format!("ArrayHole: {w}: type a whole number of 1 or more");
            assert!(said(&a, &line), "{:?}", a.hud.cmd.transcript());
        }
        typed(&mut a, "1\n9,3,4\n0\n20000\n1\n");
        assert!(said(
            &a,
            "ArrayHole: 20000: more than 10000 holes in one array"
        ));
        assert!(said(
            &a,
            "ArrayHole: 1 x 1 is the picked hole; nothing changed"
        ));
        assert_eq!((summary(&a), undos(&a)), (before, n));
        // One column only: the direction point still gives the second direction. The
        // spacing is picked.
        a.scene.selected = vec![0];
        typed(&mut a, "ArrayHole\n3,3,4\n1\n9,3,4\n3\n0\n17,8,4\n");
        assert!(said(&a, "ArrayHole: the spacing must not be 0"));
        assert_eq!(floors(&a), [[300, 300, 0], [300, 800, 0], [300, 1300, 0]]);
    }

    /// Every refusal names the first position that fails; the solid is unchanged.
    #[test]
    fn a_bad_position_refuses_the_whole_array_by_name() {
        let mut a = plate("Through=Yes", &["3,3", "13,10"]);
        let (before, n) = (summary(&a), undos(&a));
        let feature = "would leave the face or meet another feature";
        for (input, at, why) in [
            // Over the edge, wholly off the plate, and touching the edge from inside.
            ("4\n9,3,4\n5.5\n1\n", "(4,1)", feature),
            ("3\n9,3,4\n40\n1\n", "(2,1)", feature),
            ("3\n9,3,4\n8\n1\n", "(3,1)", feature),
            // Into the other hole, and touching it.
            ("3\n9,3,4\n5\n2\n6\n", "(3,2)", feature),
            ("3\n9,3,4\n5\n2\n5\n", "(3,2)", feature),
            // Into each other, and touching each other.
            (
                "3\n9,3,4\n1.5\n1\n",
                "(2,1)",
                "would overlap the hole beside it",
            ),
            (
                "1\n9,3,4\n2\n2\n",
                "(1,2)",
                "would overlap the hole beside it",
            ),
        ] {
            a.scene.selected = vec![0];
            typed(&mut a, &format!("ArrayHole\n3,3,4\n{input}"));
            let want = format!("ArrayHole: the hole at {at} {why}; nothing changed");
            let t = a.hud.cmd.transcript();
            assert!(t.iter().rev().take(2).any(|l| *l == want), "{want}: {t:?}");
            assert_eq!((summary(&a), undos(&a)), (before.clone(), n), "{want}");
        }
    }

    /// Square holes, holes cut by an edge and solids without a recipe are refused by name.
    #[test]
    fn holes_that_are_not_round_or_recorded_are_refused() {
        let cut = |tool: &str| {
            let mut a = app();
            a.ensure_authority().unwrap();
            solid(
                &mut a,
                &format!(
                    r#"{{"kind":"boolean","op":"DIFFERENCE","a":{{"kind":"box","dx":20,"dy":20,"dz":4}},"b":{tool}}}"#
                ),
            );
            a.scene.selected = vec![0];
            a
        };
        let has = |a: &App, s: &str| a.hud.cmd.transcript().iter().any(|l| l.contains(s));
        let mut a = cut(
            r#"{"kind":"box","dx":2,"dy":2,"dz":8,"xform":[1,0,0,3,0,1,0,3,0,0,1,-2,0,0,0,1]}"#,
        );
        typed(&mut a, "ArrayHole\n4,4,4\n");
        assert!(has(
            &a,
            "ArrayHole: has no hole cut by a recorded cylinder tool"
        ));
        // A notch in the edge, and one in the corner.
        for (x, y) in [(5, 0), (0, 0)] {
            let mut a = cut(&format!(
                r#"{{"kind":"cylinder","radius":1,"height":8,"xform":[1,0,0,{x},0,1,0,{y},0,0,1,-2,0,0,0,1]}}"#
            ));
            let before = recipe(&a);
            typed(
                &mut a,
                &format!("ArrayHole\n{x},{y},4\n2\n15,{y},4\n5\n1\n"),
            );
            assert!(
                has(&a, "the picked hole is not a whole round hole"),
                "{:?}",
                a.hud.cmd.transcript()
            );
            assert_eq!(recipe(&a), before);
        }
        let mut m = app();
        m.ensure_authority().unwrap();
        let bytes = crate::exact::replay(&recipe(&cut(
            r#"{"kind":"cylinder","radius":1,"height":8,"xform":[1,0,0,5,0,1,0,5,0,0,1,-2,0,0,0,1]}"#,
        )))
        .unwrap();
        m.history
            .add(
                &mut m.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        m.scene.rebuild();
        m.scene.selected = vec![0];
        typed(&mut m, "ArrayHole\n5,5,4\n");
        assert!(
            has(&m, "has an analytic master and no recipe"),
            "{:?}",
            m.hud.cmd.transcript()
        );
    }

    /// More holes than the nesting limit of recipes (64) holds in a chain; a copy is a
    /// hole like any other afterwards.
    #[test]
    fn seventy_two_holes_and_one_of_them_moved() {
        let mut a = plate("Through=Yes", &["1.5,1.5"]);
        typed(&mut a, "ArrayHole\n1.5,1.5,4\n8\n9,1.5,4\n2.4\n9\n2.1\n");
        assert_eq!(
            summary(&a)["face_types"],
            json!({"PLANE": 6, "CYLINDER": 72}),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!((volume(&a) - (1600.0 - 288.0 * PI)).abs() < 1e-5);
        a.scene.selected = vec![0];
        typed(&mut a, "MoveHole\n18.3,18.3,4\n18.3,18.3,4\n18.4,18.4,4\n");
        assert!(
            said(&a, "MoveHole: 1 hole moved"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(floors(&a).contains(&[1840, 1840, 0]));
        assert_eq!(floors(&a).len(), 72);
    }
}
