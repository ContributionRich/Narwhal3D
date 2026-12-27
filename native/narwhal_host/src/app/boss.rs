// SPDX-License-Identifier: GPL-3.0-or-later
//! Boss (#1461), run by the host itself in the `shape_cmds` session: closed planar
//! curves extruded normal to their plane up to a boundary solid and joined to it.
//!
//! * A curve OUTSIDE the boundary: its exact extrusion toward the boundary, through it,
//!   minus the boundary leaves the stub between the curve and the boundary (OCCT
//!   Boolean, exact). That stub's depth along the extrusion sets the boss length, and the
//!   boss -- the curve extruded exactly that far -- is UNIONED with the boundary. The
//!   result is a recipe tree (`boolean` of `extrusion` nodes), so a circle boss on a box
//!   is a CYLINDER face, never facets.
//! * A curve INSIDE the boundary (its plane cuts the solid at the curve): a blind hole
//!   from the curve plane out along the curve normal oriented with the CPlane Z
//!   (DERIVED from the documented "curve inside the target makes a hole").
//! * Mode=Tapered: the same extrusions with a draft angle (geometry_core extrusion
//!   `draft`, exact: a tapered circle is a CONE face).
//!
//! OURS (flagged): the boundary must be an exact solid; InfinitePlane is not implemented
//! yet and says so; a boss widens toward the boundary and a tapered hole narrows as it
//! goes deeper; the stub's depth is measured on its exact bounding box, so a boss whose
//! extrusion direction is not along a world axis reaches slightly deeper into the
//! boundary than its deepest contact (it stays inside the union); a curve whose plane
//! touches the boundary counts as inside.
use crate::document::{Geometry, NurbsCurve};
use crate::exact::Source;
use crate::tess::P3;

/// Boss's sticky options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub(super) tapered: bool,
    /// Degrees.
    pub(super) draft: f64,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: Straight, a 5 degree draft offered for Tapered.
        Self {
            tapered: false,
            draft: 5.0,
        }
    }
}

pub(super) fn options(s: &Sticky) -> String {
    let mode = if s.tapered { "Tapered" } else { "Straight" };
    if s.tapered {
        format!("( Mode={mode}  DraftAngle={}  InfinitePlane )", s.draft)
    } else {
        format!("( Mode={mode}  InfinitePlane )")
    }
}

/// One typed option word.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<(), String> {
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word.trim(), None),
    };
    let is = |n: &str| key.eq_ignore_ascii_case(n);
    if is("Mode") {
        s.tapered = match value {
            None => !s.tapered,
            Some(v) if v.eq_ignore_ascii_case("Tapered") => true,
            Some(v) if v.eq_ignore_ascii_case("Straight") => false,
            Some(v) => return Err(format!("Boss: Mode={v}: Straight or Tapered")),
        };
        return Ok(());
    }
    if is("Straight") || is("Tapered") {
        s.tapered = is("Tapered");
        return Ok(());
    }
    if is("DraftAngle") {
        let v = value.ok_or("Boss: type DraftAngle=<degrees>")?;
        return match v.parse::<f64>() {
            Ok(a) if a.is_finite() && a.abs() < 89.0 => {
                s.draft = a;
                Ok(())
            }
            _ => Err(format!(
                "Boss: DraftAngle={v}: a number of degrees below 89"
            )),
        };
    }
    if is("InfinitePlane") {
        return Err("Boss: InfinitePlane is not implemented yet".into());
    }
    Err(format!("Boss: {word}: not implemented yet"))
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// The extrusion recipe of `c` along `dir` as an exact solid (draft in degrees, 0: none).
fn tool(c: &NurbsCurve, dir: P3, draft: f64) -> Result<Source, String> {
    let mut recipe = serde_json::json!({"kind": "extrusion",
        "profile": super::extrusion_profile(c), "dir": dir, "both": false, "solid": true});
    if draft != 0.0 {
        recipe["draft"] = serde_json::json!(draft);
    }
    match super::exact_solid("Boss", recipe)? {
        Geometry::Solid(s) => Ok(s),
        _ => Err("the boss tool is not a solid".into()),
    }
}

/// Whether the exact solid `s` has any face (an empty Boolean has none).
fn nonempty(s: &Source) -> bool {
    crate::exact::tessellate("Boss", s, 1.0).is_ok_and(|d| !d.faces.is_empty())
}

/// The projection interval along unit `d` from `o` of the exact bounds of `s`.
fn reach_along(s: &Source, o: P3, d: P3) -> Result<(f64, f64), String> {
    let (lo, hi) = crate::exact::tight_bounds(s)?;
    let (mut a, mut b) = (f64::INFINITY, f64::NEG_INFINITY);
    for k in 0..8 {
        let p = [
            if k & 1 == 0 { lo[0] } else { hi[0] },
            if k & 2 == 0 { lo[1] } else { hi[1] },
            if k & 4 == 0 { lo[2] } else { hi[2] },
        ];
        let t = dot(sub(p, o), d);
        a = a.min(t);
        b = b.max(t);
    }
    Ok((a, b))
}

/// Boss's exact result (OCCT; runs on a worker in a live session): `(solid, bosses,
/// holes)`. `z`: the CPlane Z a hole's normal follows.
pub(super) fn boss_result(
    target: &Source,
    curves: &[(String, NurbsCurve)],
    z: P3,
    s: Sticky,
) -> Result<(Geometry, usize, usize), String> {
    let (lo, hi) = crate::exact::tight_bounds(target)?;
    let diag = len(sub(hi, lo));
    let centre = mul([lo[0] + hi[0], lo[1] + hi[1], lo[2] + hi[2]], 0.5);
    let tol = 1e-7 * diag.max(1.0);
    let draft = if s.tapered { s.draft } else { 0.0 };
    let (mut adds, mut cuts) = (Vec::new(), Vec::new());
    for (n, c) in curves {
        let (o, nrm) = super::shape_cmds::curve_plane(c).map_err(|e| format!("{n}: {e}"))?;
        let reach = 2.0 * (diag + len(sub(centre, o))) + 1.0;
        // Inside: a thin slab of the profile about its plane meets the boundary.
        let eps = 1e-4 * diag.max(1.0);
        let slab_recipe = serde_json::json!({"kind": "extrusion",
            "profile": super::extrusion_profile(c), "dir": mul(nrm, eps), "both": true,
            "solid": true});
        let slab = match super::exact_solid("Boss", slab_recipe)? {
            Geometry::Solid(s) => s,
            _ => return Err("the boss probe is not a solid".into()),
        };
        let meets = crate::exact::boolean("INTERSECTION", &[target, &slab])?;
        if nonempty(&meets) {
            let up = if dot(nrm, z) < 0.0 {
                mul(nrm, -1.0)
            } else {
                nrm
            };
            cuts.push(tool(c, mul(up, reach), draft)?);
            continue;
        }
        // Outside: toward the boundary, as far as the stub between curve and boundary.
        let d = if dot(sub(centre, o), nrm) < 0.0 {
            mul(nrm, -1.0)
        } else {
            nrm
        };
        let through = tool(c, mul(d, reach), 0.0)?;
        let stub = crate::exact::boolean("DIFFERENCE", &[&through, target])?;
        let bytes = crate::exact::brep_bytes(&stub)?;
        let mut parts: Vec<Source> = narwhal_host_document::Document::compound_children(&bytes)
            .map_err(|e| e.message().to_string())?
            .into_iter()
            .map(Source::Master)
            .collect();
        if parts.is_empty() {
            parts.push(Source::Master(bytes));
        }
        let mut depth = None;
        for p in &parts {
            if !nonempty(p) {
                continue;
            }
            let (a, b) = reach_along(p, o, d)?;
            if a.abs() <= 1e3 * tol {
                depth = Some(b);
            }
        }
        let h = match depth {
            Some(h) if h < reach - 1e3 * tol => h,
            _ => {
                return Err(format!(
                    "{n}: the boss misses the boundary; nothing was built"
                ))
            }
        };
        adds.push(tool(c, mul(d, h), -draft)?);
    }
    if adds.is_empty() && cuts.is_empty() {
        return Err("no boss curves".into());
    }
    let mut out = target.clone();
    if !adds.is_empty() {
        let mut ops = vec![&out];
        ops.extend(adds.iter());
        out = crate::exact::boolean("UNION", &ops)?;
    }
    if !cuts.is_empty() {
        let mut ops = vec![&out];
        ops.extend(cuts.iter());
        out = crate::exact::boolean("DIFFERENCE", &ops)?;
    }
    if !nonempty(&out) {
        return Err("the result is empty".into());
    }
    Ok((Geometry::Solid(out), adds.len(), cuts.len()))
}

/// The report line.
pub(super) fn report(bosses: usize, holes: usize) -> String {
    let s = |k: usize| if k == 1 { "" } else { "s" };
    match (bosses, holes) {
        (b, 0) => format!("Boss: {b} boss{} built", if b == 1 { "" } else { "es" }),
        (0, h) => format!("Boss: {h} hole{} cut", s(h)),
        (b, h) => format!(
            "Boss: {b} boss{} built, {h} hole{} cut",
            if b == 1 { "" } else { "es" },
            s(h)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_toggle_and_refuse_by_name() {
        let mut s = Sticky::default();
        option("Mode", &mut s).unwrap();
        assert!(s.tapered);
        option("DraftAngle=7.5", &mut s).unwrap();
        assert_eq!(s.draft, 7.5);
        assert_eq!(
            options(&s),
            "( Mode=Tapered  DraftAngle=7.5  InfinitePlane )"
        );
        option("Mode=Straight", &mut s).unwrap();
        assert!(!s.tapered);
        let e = option("InfinitePlane", &mut s).unwrap_err();
        assert!(e.contains("not implemented yet"), "{e}");
        assert!(option("DraftAngle=95", &mut s).is_err());
        assert_eq!(report(1, 0), "Boss: 1 boss built");
        assert_eq!(report(0, 2), "Boss: 2 holes cut");
    }
}
