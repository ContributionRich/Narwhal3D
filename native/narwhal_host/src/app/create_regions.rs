//! SPDX-License-Identifier: GPL-3.0-or-later
//! CreateRegions (#1876): each selected polysurface replaced by the closed solid regions its
//! faces bound.
//!
//! MEASURED (reference help): the polysurface whose surfaces bound one or more solid regions
//! is replaced by the solid polysurfaces of those regions; `DeleteInput` deletes (Yes) or
//! keeps (No) the input; `OutputLayer` puts the results on the Current layer or the Input's.
//!
//! OURS: every face of the polysurface is one argument of the exact OCCT
//! `BOPAlgo_MakerVolume` (geometry_core `make_volume_v1`, as CreateSolid), so faces that
//! cross are cut at each other and every region is a closed, valid solid whose faces are
//! trimmed pieces of the input's own surfaces -- exact, never facets. Each region is
//! asserted airtight. A polysurface that bounds no region is named and left as it is.
//! DeleteInput starts at Yes and OutputLayer at Input; all of one run is ONE Undo step.
use super::*;

const NAME: &str = "CreateRegions";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    pub delete_input: bool,
    /// `OutputLayer=Current`.
    pub current_layer: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            delete_input: true,
            current_layer: false,
        }
    }
}

impl Session {
    pub fn options(&self) -> Vec<String> {
        let yn = if self.delete_input { "Yes" } else { "No" };
        let layer = if self.current_layer {
            "Current"
        } else {
            "Input"
        };
        vec![format!("DeleteInput={yn}"), format!("OutputLayer={layer}")]
    }

    pub fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        let v = value.as_deref().map(str::to_ascii_lowercase);
        if opt.eq_ignore_ascii_case("DeleteInput") {
            return match yes(value, self.delete_input) {
                Some(b) => {
                    self.delete_input = b;
                    Ok(())
                }
                None => Err(format!("{NAME}: DeleteInput must be Yes or No")),
            };
        }
        if opt.eq_ignore_ascii_case("OutputLayer") {
            let is = |w: &str| {
                v.as_deref()
                    .is_some_and(|v| !v.is_empty() && w.starts_with(v))
            };
            self.current_layer = match v {
                None => !self.current_layer,
                Some(_) if is("current") => true,
                Some(_) if is("input") => false,
                Some(_) => return Err(format!("{NAME}: OutputLayer must be Current or Input")),
            };
            return Ok(());
        }
        Err(format!("{NAME}: unknown option {opt}"))
    }
}

#[cfg(feature = "exact")]
extern "C" {
    fn narwhal_geometry_core_exact_face_part_v1(
        input: *const u8,
        length: usize,
        index: u32,
        output: *mut u8,
        capacity: usize,
        face_count: *mut u32,
    ) -> i64;
}

/// Each face of the exact shape `bytes` (in the kernel's unique face map) as its own
/// BinTools shape.
#[cfg(feature = "exact")]
fn faces_of(bytes: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut count = 0u32;
    let part = |index: u32, out: *mut u8, cap: usize, count: &mut u32| unsafe {
        narwhal_geometry_core_exact_face_part_v1(
            bytes.as_ptr(),
            bytes.len(),
            index,
            out,
            cap,
            count,
        )
    };
    if part(0, std::ptr::null_mut(), 0, &mut count) < 0 {
        return Err("its faces could not be read".into());
    }
    let mut faces = Vec::new();
    let mut again = 0u32;
    // 1-based: index 0 only reports the count.
    for index in 1..=count {
        let n = part(index, std::ptr::null_mut(), 0, &mut again);
        if n <= 0 {
            return Err(format!("face {index} could not be read ({n})"));
        }
        let mut out = vec![0u8; n as usize];
        if part(index, out.as_mut_ptr(), out.len(), &mut again) != n {
            return Err(format!("face {index} could not be read"));
        }
        faces.push(out);
    }
    Ok(faces)
}

#[cfg(not(feature = "exact"))]
fn faces_of(_: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

impl App {
    pub(super) fn create_regions(&mut self, ids: &[hd::Id], s: Session) -> Changed {
        match self.create_regions_of(ids, s) {
            Ok((lines, changed)) => {
                let text: Vec<_> = lines.into_iter().map(|l| format!("{NAME}: {l}")).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn create_regions_of(
        &mut self,
        ids: &[hd::Id],
        s: Session,
    ) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let (mut lines, mut skipped) = (Vec::new(), 0);
        let (mut made, mut layers, mut used) = (Vec::new(), Vec::new(), Vec::new());
        let mut color = None;
        for &id in ids {
            if !matches!(
                self.geometry_of(id),
                Some(Geometry::Brep { .. } | Geometry::Solid(_))
            ) {
                skipped += 1;
                continue;
            }
            let name = self.label_of(id);
            let shape = self.exact_shape(id).map_err(|e| format!("'{name}': {e}"))?;
            let faces = faces_of(&shape).map_err(|e| format!("'{name}': {e}"))?;
            let cells = if faces.len() < 2 {
                None
            } else {
                super::super::solid_cmds::make_volume(&faces)
                    .map_err(|e| format!("'{name}': {e}"))?
            };
            let regions = match cells {
                Some(c) => super::super::solid_cmds::pieces_of(&c)?,
                None => Vec::new(),
            };
            if regions.is_empty() {
                lines.push(format!("'{name}' bounds no closed region; left as it is"));
                continue;
            }
            for r in &regions {
                super::super::solid_cmds::closed(NAME, "a region", r).map_err(|e| {
                    e.trim_start_matches(&format!("{NAME}: "))
                        .trim_end_matches(" -- nothing changed")
                        .to_string()
                })?;
            }
            let obj = self.scene.doc.objects.iter().find(|o| o.id == id.0);
            color.get_or_insert(obj.map_or(crate::edit::DEFAULT_COLOR, |o| o.color));
            let layer = if s.current_layer {
                None
            } else {
                self.layer_id_of(id)
            };
            let n = regions.len();
            lines.push(format!(
                "'{name}' gives {n} region{}",
                if n == 1 { "" } else { "s" }
            ));
            layers.extend(std::iter::repeat_n(layer, n));
            made.extend(
                (regions.into_iter()).map(|b| Geometry::Solid(crate::exact::Source::Master(b))),
            );
            used.push(id.0);
        }
        if skipped > 0 {
            let what = if skipped == 1 {
                "object that is not a polysurface"
            } else {
                "objects that are not polysurfaces"
            };
            lines.push(format!("skipped {skipped} {what}"));
        }
        if made.is_empty() {
            lines.push("nothing changed".into());
            return Ok((lines, false));
        }
        let remove: Vec<String> = if s.delete_input {
            (self.scene.doc.objects.iter())
                .filter(|o| used.contains(&o.id))
                .map(|o| o.id_string())
                .collect()
        } else {
            Vec::new()
        };
        let n = made.len();
        let attrs = self.history.named(NAME, layers);
        self.history.set_new_attrs(attrs, Vec::new());
        let color = color.unwrap_or(crate::edit::DEFAULT_COLOR);
        let done = (self.history).replace(&mut self.scene.doc, &remove, made, color);
        self.scene.rebuild();
        done?;
        let kept = if s.delete_input { "" } else { "; inputs kept" };
        lines.push(format!(
            "added {n} solid{}{kept}",
            if n == 1 { "" } else { "s" }
        ));
        Ok((lines, true))
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::exact::{inspect_brep, Inspection};

    extern "C" {
        fn narwhal_geometry_core_compound_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn inspect(a: &App) -> Vec<Inspection> {
        (a.scene.doc.objects.iter())
            .map(|o| {
                let Geometry::Solid(s) = &o.geometry else {
                    panic!("{:?}", o.geometry)
                };
                inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
            })
            .collect()
    }

    fn close(x: f64, y: f64) -> bool {
        (x - y).abs() <= 1e-6 * y.abs().max(1.0)
    }

    /// One object: the compound of two overlapping 10-unit boxes (the second at x = 4),
    /// whose faces cross -- a polysurface bounding three regions.
    fn overlapping(a: &mut App) -> String {
        let one = crate::exact::replay(r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#).unwrap();
        let two = crate::exact::replay(
            r#"{"kind":"box","dx":10,"dy":10,"dz":10,"xform":[1,0,0,4,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        )
        .unwrap();
        let mut input = Vec::new();
        for p in [&one, &two] {
            input.extend_from_slice(&(p.len() as u64).to_le_bytes());
            input.extend_from_slice(p);
        }
        let call = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_compound_v1(input.as_ptr(), input.len(), o, c)
        };
        let n = call(std::ptr::null_mut(), 0);
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        a.ensure_authority().unwrap();
        let g = Geometry::Solid(crate::exact::Source::Master(out));
        let name = a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.sync();
        name
    }

    /// Two crossing boxes in one polysurface: three exact airtight regions of 400, 600
    /// and 400, all planar (6 faces each), replacing the input as ONE Undo step.
    #[test]
    fn crossing_boxes_give_three_exact_regions_in_one_undo() {
        let mut a = app();
        let id = overlapping(&mut a);
        let before = a.scene.doc.objects.clone();
        let n = steps(&a);
        typed(&mut a, &format!("CreateRegions\n{id}\n"));
        assert!(said(&a).contains("gives 3 regions"), "{}", said(&a));
        assert_eq!(steps(&a), n + 1);
        let r = inspect(&a);
        assert_eq!(r.len(), 3, "the input is replaced");
        let mut v: Vec<f64> = r.iter().map(|i| i.volume).collect();
        v.sort_by(f64::total_cmp);
        assert!(
            close(v[0], 400.0) && close(v[1], 400.0) && close(v[2], 600.0),
            "{v:?}"
        );
        for i in &r {
            assert_eq!(
                (i.valid, i.airtight, i.face_count, i.kinds[0]),
                (1, 1, 6, 6),
                "{i:?}"
            );
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "ONE Undo step");
    }

    /// A cylinder keeps its CYLINDER face; DeleteInput=No keeps the input; an open
    /// surface bounds nothing and nothing changes.
    #[test]
    fn a_cylinder_stays_exact_and_an_open_surface_is_refused() {
        let mut a = app();
        let cyl = crate::app::tests::solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":4}"#);
        typed(
            &mut a,
            &format!("CreateRegions\nDeleteInput=No\nOutputLayer=Current\n{cyl}\n"),
        );
        assert!(
            said(&a).contains("gives 1 region\n") && said(&a).contains("inputs kept"),
            "{}",
            said(&a)
        );
        let r = inspect(&a);
        assert_eq!(r.len(), 2);
        let disc = std::f64::consts::PI * 4.0 * 4.0;
        assert!(
            close(r[1].volume, disc) && r[1].kinds[1] == 1 && r[1].airtight == 1,
            "{:?}",
            r[1]
        );
        let mut b = app();
        typed(&mut b, "Plane\n0,0,0\n3,2,0\n");
        let plane = b.scene.doc.objects[0].id_string();
        let n = steps(&b);
        typed(&mut b, &format!("CreateRegions\n{plane}\n"));
        assert!(
            said(&b).contains("bounds no closed region; left as it is"),
            "{}",
            said(&b)
        );
        assert_eq!((steps(&b), b.scene.doc.objects.len()), (n, 1));
        typed(&mut b, "CreateRegions\nOutputLayer=Nowhere\n");
        assert!(said(&b).contains("OutputLayer must be Current or Input"));
    }
}
