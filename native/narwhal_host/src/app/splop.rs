// SPDX-License-Identifier: GPL-3.0-or-later
//! Splop (#1880), a stepped command (`step_cmds`): objects placed at a point on a surface,
//! scaled and turned to the surface's frame there. MEASURED (reference help): "copies,
//! rotates, scales, and wraps objects on a surface"; steps "Select objects. Draw a sphere
//! around the input object(s). This is the reference sphere that determines the size and
//! orientation. Select a surface to wrap the objects onto. Pick a point on the selected
//! surface. Drag out a sphere."; options Copy, Rigid ("Yes: Individual objects will not
//! change, only their positions will change"), Flip ("Reverses the direction").
//!
//! The placement is ONE exact affine map applied through the host's exact transform path
//! (`Effect::Transform`): the reference sphere's centre goes to the exact surface point
//! nearest the pick (geometry_core's trim-aware nearest face query, never a display mesh),
//! the CPlane's Z to the surface's outward normal there (reversed by Flip), its X to the
//! surface's U direction, and sizes scale by the ratio of the two radii. Exact solids keep
//! their recipes and masters. ONE Undo step.
//!
//! OURS (flagged): Rigid starts at Yes, the objects placed on the tangent plane without
//! bending; Rigid=No (bending the objects along the surface) is not implemented yet and
//! says so. Copy starts at Yes. A radius is a picked point's distance from the centre or a
//! typed number. A pick farther than the model tolerance from the surface -- off it, or on
//! a trimmed-away part -- is refused by name.

use super::step_cmds::{Ask, State};
use super::{App, Changed};
use crate::commands::Effect;
use crate::tess::P3;

pub(super) const CMD: &str = "Splop";

/// Sticky options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub(super) copy: bool,
    pub(super) flip: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            copy: true,
            flip: false,
        }
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

pub(super) fn objects_prompt() -> String {
    "Select objects to splop. Press Enter when done".into()
}

pub(super) fn prompt(st: &State, s: &Sticky) -> String {
    let opts = format!("( Copy={}  Rigid=Yes  Flip={} )", yes(s.copy), yes(s.flip));
    match st.ask {
        Ask::Base => format!("Centre of the reference sphere {opts}"),
        Ask::Up => format!("Radius of the reference sphere {opts}"),
        Ask::Surface => format!("Select the surface to splop onto {opts}"),
        Ask::To => format!("Point on the surface {opts}"),
        _ => format!("Radius of the sphere on the surface {opts}"),
    }
}

/// A typed option (`Ok(true)`: taken); Err is the message.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((a, b)) => (a.trim(), Some(b.trim().to_ascii_lowercase())),
        None => (word.trim(), None),
    };
    let flag = |cur: bool| match value.as_deref() {
        None => Ok(!cur),
        Some("yes") => Ok(true),
        Some("no") => Ok(false),
        Some(_) => Err(format!("{CMD}: {key} is Yes or No")),
    };
    if key.eq_ignore_ascii_case("Copy") {
        s.copy = flag(s.copy)?;
        return Ok(true);
    }
    if key.eq_ignore_ascii_case("Flip") {
        s.flip = flag(s.flip)?;
        return Ok(true);
    }
    if key.eq_ignore_ascii_case("Rigid") {
        return match flag(true)? {
            true => Ok(true),
            false => Err(format!(
                "{CMD}: Rigid=No (bending the objects along the surface) is not implemented yet"
            )),
        };
    }
    Ok(false)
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

fn dist(a: P3, b: P3) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// The row-major map taking the frame (`o_s`; `s`) onto (`o_t`; `t`), sizes times `k`;
/// both frames orthonormal.
pub(super) fn placement(o_s: P3, s: [P3; 3], o_t: P3, t: [P3; 3], k: f64) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        for c in 0..3 {
            m[r * 4 + c] = k * (0..3).map(|i| t[i][r] * s[i][c]).sum::<f64>();
        }
    }
    for r in 0..3 {
        m[r * 4 + 3] = o_t[r] - (0..3).map(|c| m[r * 4 + c] * o_s[c]).sum::<f64>();
    }
    m[15] = 1.0;
    m
}

impl App {
    /// A radius typed as a number, or a point's distance from `centre`.
    fn splop_radius(word: &str, centre: P3) -> Option<f64> {
        let r = match word.trim().parse::<f64>() {
            Ok(r) => r,
            Err(_) => dist(super::round_hole::typed_point(word)?, centre),
        };
        (r.is_finite() && r > 0.0).then_some(r)
    }

    /// Typed text at a Splop step that is not an option: a point or a radius.
    pub(super) fn splop_input(&mut self, word: &str) -> Option<Changed> {
        let st = self.step_state().expect("running").1;
        let centre = match st.ask {
            Ask::Up => st.points.first().copied()?,
            Ask::Next => *st.points.get(1)?,
            _ => return None,
        };
        let Some(r) = Self::splop_radius(word, centre) else {
            return Some(self.step_say(format!("{CMD}: type a radius above 0, or pick a point")));
        };
        Some(self.splop_radius_given(r))
    }

    /// A point at a Splop step.
    pub(super) fn splop_point(&mut self, p: P3) -> Changed {
        let st = self.step_state().expect("running").1;
        match st.ask {
            Ask::Base => {
                st.points = vec![p];
                st.ask = Ask::Up;
                self.step_say(String::new())
            }
            Ask::Up | Ask::Next => {
                let centre = st.points[if st.ask == Ask::Up { 0 } else { 1 }];
                match Self::splop_radius(&format!("{},{},{}", p[0], p[1], p[2]), centre) {
                    Some(r) => self.splop_radius_given(r),
                    None => self.step_say(format!("{CMD}: the radius must be above 0")),
                }
            }
            Ask::To => {
                let surface = st.surface.clone().expect("the surface");
                match self.splop_frame(&surface, p) {
                    Ok(_) => {
                        let st = self.step_state().expect("running").1;
                        st.points.truncate(1);
                        st.points.push(p);
                        st.ask = Ask::Next;
                        self.step_say(String::new())
                    }
                    Err(e) => self.step_say(format!("{CMD}: {e}")),
                }
            }
            _ => Changed::default(),
        }
    }

    fn splop_radius_given(&mut self, r: f64) -> Changed {
        let st = self.step_state().expect("running").1;
        if st.ask == Ask::Up {
            st.reference = r;
            st.ask = Ask::Surface;
            self.scene.selected.clear();
            return self.step_say(String::new());
        }
        let made = self.splop_run(r);
        self.step_finish(made)
    }

    /// The target surface picked.
    pub(super) fn splop_surface(&mut self, id: String) -> Changed {
        let o = self.scene.doc.objects.iter().find(|o| o.id_string() == id);
        let Some(o) = o else {
            return self.step_say(format!("{CMD}: the object is no longer in the document"));
        };
        let hid = narwhal_host_document::Id(o.id);
        if !matches!(o.geometry, crate::document::Geometry::Solid(_))
            && self.exact_shape(hid).is_err()
        {
            let label = self.label_of(hid);
            return self.step_say(format!(
                "{CMD}: '{label}' is not a surface with an exact form; select a surface"
            ));
        }
        let st = self.step_state().expect("running").1;
        st.surface = Some(id);
        st.ask = Ask::To;
        self.step_say(String::new())
    }

    /// The exact surface frame at `p`: the foot, the U direction and the outward normal.
    fn splop_frame(&self, surface: &str, p: P3) -> Result<[P3; 3], String> {
        let o = (self.scene.doc.objects.iter())
            .find(|o| o.id_string() == surface)
            .ok_or("the surface is no longer in the document")?;
        let bytes = self.exact_shape(narwhal_host_document::Id(o.id))?;
        let [foot, du, _, normal] = crate::exact::nearest_face_frame(&bytes, p)?
            .ok_or("the surface has no face near that point")?;
        if dist(foot, p) > self.model_tolerance() {
            return Err(
                "that point is not on the surface (off it, or on a trimmed-away part); pick \
                 a point on the surface"
                    .into(),
            );
        }
        Ok([foot, du, normal])
    }

    fn splop_run(&mut self, radius: f64) -> Result<String, String> {
        let say = |e: String| format!("{CMD}: {e}");
        let names = self.shapec.as_ref().expect("running").picked.clone();
        let st = &self.shapec.as_ref().expect("running").step;
        let (centre, pick, reference) = (st.points[0], st.points[1], st.reference);
        let surface = st.surface.clone().expect("the surface");
        let sticky = self.shapec_sticky.step.splop;
        let [foot, du, normal] = self.splop_frame(&surface, pick).map_err(say)?;
        let mut z_t = super::step_geom::unit(normal)
            .ok_or_else(|| say("the surface normal there is degenerate".into()))?;
        if sticky.flip {
            z_t = z_t.map(|x| -x);
        }
        let x_t = super::step_geom::unit_across(du, z_t)
            .ok_or_else(|| say("the surface has no direction there".into()))?;
        let cplane = self.scene.camera().cplane;
        let z_s = super::step_geom::unit(cplane[3])
            .ok_or_else(|| say("the CPlane has no normal".into()))?;
        let x_s = super::step_geom::unit_across(cplane[1], z_s)
            .ok_or_else(|| say("the CPlane has no X direction".into()))?;
        let k = radius / reference;
        let m = placement(
            centre,
            [x_s, cross(z_s, x_s), z_s],
            foot,
            [x_t, cross(z_t, x_t), z_t],
            k,
        );
        debug_assert!(dot(x_t, z_t).abs() < 1e-9);
        self.perform(Effect::Transform {
            names: names.clone(),
            m,
            copy: sticky.copy,
        })
        .map_err(say)?;
        Ok(format!(
            "{CMD}: {} object(s) placed at {}, scaled by {}",
            names.len(),
            foot.map(super::split_refit::number).join(","),
            super::split_refit::number(k)
        ))
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    /// The whole transcript (messages come before the next prompt).
    fn last(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn volume(a: &App, k: usize) -> f64 {
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        let bytes = a.exact_shape(id).unwrap();
        crate::exact::inspect_brep(&bytes).unwrap().volume
    }

    fn centre(a: &App, k: usize) -> P3 {
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        let bytes = a.exact_shape(id).unwrap();
        let (lo, hi) =
            crate::exact::tight_bounds(&crate::exact::Source::Master(bytes.to_vec())).unwrap();
        std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0)
    }

    fn select(a: &mut App, k: usize) {
        a.scene.selected = vec![k as u32];
    }

    /// A unit box placed rigidly on a cylinder of radius 5: it keeps its volume, and its
    /// centre sits on the exact outward normal at the picked point (here +X), ONE Undo.
    #[test]
    fn a_box_on_a_cylinder_sits_on_the_exact_normal() {
        let mut a = app();
        typed(&mut a, "Box\n-0.5,-0.5,0\n0.5,0.5,0\n1\n");
        typed(&mut a, "Cylinder\n20,0,0\n5\n10\n");
        let cyl = a.scene.doc.objects[1].id_string();
        let v0 = volume(&a, 0);
        select(&mut a, 0);
        let before = undos(&a);
        // Reference sphere about the box's base centre, radius 1; the same on the target.
        typed(
            &mut a,
            &format!("{CMD}\nCopy=No\n0,0,0\n1\n{cyl}\n25,0,5\n1\n"),
        );
        assert!(
            last(&a).contains("placed at 25,0,5"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), before + 1, "ONE Undo step");
        assert_eq!(a.scene.doc.objects.len(), 2, "moved, not copied");
        let k = (a.scene.doc.objects.iter())
            .position(|o| o.id_string() != cyl)
            .unwrap();
        assert!((volume(&a, k) - v0).abs() < 1e-9, "the volume is kept");
        // The box stood on its base along +Z; now it stands on the surface along +X.
        let c = centre(&a, k);
        assert!(dist(c, [25.5, 0.0, 5.0]) < 1e-9, "{c:?}");
    }

    /// The sphere radii scale the copy; Flip puts it on the other side.
    #[test]
    fn radii_scale_and_flip_reverses() {
        let mut a = app();
        typed(&mut a, "Box\n-0.5,-0.5,0\n0.5,0.5,0\n1\n");
        typed(&mut a, "Plane\n-10,-10,5\n10,10,5\n");
        let p = a.scene.doc.objects[1].id_string();
        select(&mut a, 0);
        typed(
            &mut a,
            &format!("{CMD}\nFlip=Yes\n0,0,0\n1\n{p}\n3,3,5\n2\n"),
        );
        assert!(
            last(&a).contains("scaled by 2"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 3, "Copy=Yes keeps the original");
        assert!((volume(&a, 2) - 8.0).abs() < 1e-9);
        let c = centre(&a, 2);
        assert!(dist(c, [3.0, 3.0, 4.0]) < 1e-9, "below the plane: {c:?}");
    }

    /// A pick off the surface is refused by name; Rigid=No says it is not implemented.
    #[test]
    fn off_surface_picks_and_rigid_no_are_refused() {
        let mut a = app();
        typed(&mut a, "Box\n-0.5,-0.5,0\n0.5,0.5,0\n1\n");
        typed(&mut a, "Cylinder\n20,0,0\n5\n10\n");
        let cyl = a.scene.doc.objects[1].id_string();
        let before = undos(&a);
        select(&mut a, 0);
        typed(&mut a, &format!("{CMD}\nRigid=No\n"));
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        typed(&mut a, &format!("0,0,0\n1\n{cyl}\n40,0,5\n"));
        assert!(last(&a).contains("not on the surface"), "{}", last(&a));
        assert_eq!(undos(&a), before);
    }
}
