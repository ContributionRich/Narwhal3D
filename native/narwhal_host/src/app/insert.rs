//! Insert's prompts: insertion point, scale and rotation, previewed live.
//!
//! MEASURED (help: Insert) a block is inserted at a picked point, then scaled and rotated.
//! Typed answers or clicks: the scale by a number or by a point's distance from the
//! insertion point; the rotation by an angle in degrees or a point. Enter takes the
//! default (scale 1, angle 0). Rotation is about the active CPlane's normal through the
//! insertion point (OURS). The preview draws the file's own wires (exact display
//! tessellation) under the transform at the cursor.
//!
//! MEASURED (help: Insert) a file or an existing block definition (by name) is inserted
//! as a block instance, a group or individual objects. Here that choice is the
//! insertion-point prompt's InsertAs option (OURS: the option name; the reference sets
//! it in a dialog). Block of a file makes the definition named after it; Group and
//! Individual place the objects themselves, moved exactly, with no definition left
//! behind (an existing definition is placed and exploded one level).
use super::{App, Changed};
use crate::tess::P3;

/// How Insert places what it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InsertAs {
    Block,
    Group,
    Individual,
}

impl InsertAs {
    const ALL: [InsertAs; 3] = [InsertAs::Block, InsertAs::Group, InsertAs::Individual];
    fn name(self) -> &'static str {
        match self {
            InsertAs::Block => "Block",
            InsertAs::Group => "Group",
            InsertAs::Individual => "Individual",
        }
    }
}

/// A running Insert.
pub(super) struct Pending {
    path: std::path::PathBuf,
    /// An existing block definition inserted by name (then `path` is only its name).
    block: Option<(narwhal_host_document::Id, String)>,
    pub(crate) insert_as: InsertAs,
    /// The file's wires (its display), polylines in file coordinates.
    wires: Vec<Vec<P3>>,
    point: Option<P3>,
    scale: Option<f64>,
    normal: P3,
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Row-major `T(p) R(n, angle) S(s)`.
pub(crate) fn insert_xform(p: P3, s: f64, n: P3, degrees: f64) -> [f64; 16] {
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    let [x, y, z] = if len > 0.0 {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 0.0, 1.0]
    };
    let (sn, c) = degrees.to_radians().sin_cos();
    let t = 1.0 - c;
    let r = [
        [t * x * x + c, t * x * y - sn * z, t * x * z + sn * y],
        [t * x * y + sn * z, t * y * y + c, t * y * z - sn * x],
        [t * x * z - sn * y, t * y * z + sn * x, t * z * z + c],
    ];
    let mut m = [0.0; 16];
    for i in 0..3 {
        for j in 0..3 {
            m[i * 4 + j] = r[i][j] * s;
        }
        m[i * 4 + 3] = p[i];
    }
    m[15] = 1.0;
    m
}

fn apply(m: &[f64; 16], q: P3) -> P3 {
    let row = |i: usize| m[i * 4] * q[0] + m[i * 4 + 1] * q[1] + m[i * 4 + 2] * q[2] + m[i * 4 + 3];
    [row(0), row(1), row(2)]
}

/// The angle of `q` about `p` in the plane of normal `n` (degrees, from the world X axis
/// projected, or Y when X is along the normal).
fn angle_in_plane(p: P3, q: P3, n: P3) -> f64 {
    let d = sub(q, p);
    let ax = if n[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = |a: P3, b: P3| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let u = sub(ax, n.map(|c| c * dot(ax, n)));
    let v = cross(n, u);
    dot(d, v).atan2(dot(d, u)).to_degrees()
}

impl App {
    /// `Insert <path>`: read the file and ask for the insertion point.
    pub(super) fn begin_insert(&mut self, path: std::path::PathBuf) -> Result<String, String> {
        // A name that is no file but an existing block definition inserts that block.
        let named = (!path.exists())
            .then(|| path.to_str())
            .flatten()
            .and_then(|n| {
                let a = self.history.authority.as_ref()?;
                a.doc
                    .blocks()
                    .iter()
                    .find(|b| b.name.eq_ignore_ascii_case(n.trim()))
                    .map(|b| (b.id, b.name.clone()))
            });
        if let Some(block) = named {
            let normal = self.scene.views[self.scene.active].camera.cplane[3];
            self.inserting = Some(Pending {
                path,
                block: Some(block),
                insert_as: InsertAs::Block,
                wires: Vec::new(),
                point: None,
                scale: None,
                normal,
            });
            self.hud.cmd.set_last("Insert");
            return Ok(self.insert_point_prompt());
        }
        let (_, shown) =
            crate::authority::Authority::open(&path).map_err(|e| format!("Insert: {e}"))?;
        let scene = crate::Scene::new(shown, 1.0, 1.0);
        let w = &scene.wires;
        let wires = (0..w.offsets.len())
            .map(|k| {
                let a = w.offsets[k] as usize;
                let b = w.offsets.get(k + 1).map_or(w.points.len(), |&e| e as usize);
                w.points[a..b].to_vec()
            })
            .collect();
        let normal = self.scene.views[self.scene.active].camera.cplane[3];
        self.inserting = Some(Pending {
            path,
            block: None,
            insert_as: InsertAs::Block,
            wires,
            point: None,
            scale: None,
            normal,
        });
        self.hud.cmd.set_last("Insert");
        Ok(self.insert_point_prompt())
    }

    fn insert_point_prompt(&self) -> String {
        let a = self
            .inserting
            .as_ref()
            .map_or(InsertAs::Block, |i| i.insert_as);
        format!("Insertion point ( InsertAs={} ):", a.name())
    }

    /// The InsertAs option typed at the insertion point: "InsertAs" steps to the next
    /// choice, "InsertAs=<choice>" or the choice's name (any case, a prefix) sets it.
    fn insert_as_option(&mut self, line: &str) -> Option<Changed> {
        let i = self.inserting.as_mut()?;
        if i.point.is_some() || line.is_empty() {
            return None;
        }
        let low = line.to_ascii_lowercase();
        let value = match low.split_once('=') {
            Some((k, v)) if "insertas".starts_with(k.trim()) && !k.trim().is_empty() => {
                v.trim().to_string()
            }
            None if "insertas".starts_with(&low) && low.len() >= 2 => {
                let k = InsertAs::ALL
                    .iter()
                    .position(|a| *a == i.insert_as)
                    .unwrap_or(0);
                i.insert_as = InsertAs::ALL[(k + 1) % 3];
                let p = self.insert_point_prompt();
                self.hud.cmd.message(p);
                return Some(quiet());
            }
            None => low.clone(),
            _ => return None,
        };
        let pick = InsertAs::ALL
            .into_iter()
            .find(|a| !value.is_empty() && a.name().to_ascii_lowercase().starts_with(&value))?;
        i.insert_as = pick;
        let p = self.insert_point_prompt();
        self.hud.cmd.message(p);
        Some(quiet())
    }

    /// The transform the running Insert would apply with the cursor at `at`.
    fn insert_preview_xform(&self, at: P3) -> Option<[f64; 16]> {
        let i = self.inserting.as_ref()?;
        Some(match (i.point, i.scale) {
            (None, _) => insert_xform(at, 1.0, i.normal, 0.0),
            (Some(p), None) => {
                let d = sub(at, p);
                let s = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                insert_xform(p, if s > 0.0 { s } else { 1.0 }, i.normal, 0.0)
            }
            (Some(p), Some(s)) => insert_xform(p, s, i.normal, angle_in_plane(p, at, i.normal)),
        })
    }

    /// The preview: the file's wires under the transform at the cursor, in world space.
    pub(super) fn insert_preview(&self, at: P3) -> Vec<Vec<P3>> {
        let (Some(i), Some(m)) = (self.inserting.as_ref(), self.insert_preview_xform(at)) else {
            return Vec::new();
        };
        i.wires
            .iter()
            .map(|l| l.iter().map(|q| apply(&m, *q)).collect())
            .collect()
    }

    /// A picked point for the running Insert.
    pub(super) fn insert_point(&mut self, q: P3) -> Changed {
        let Some(i) = self.inserting.as_mut() else {
            return Changed::default();
        };
        match (i.point, i.scale) {
            (None, _) => {
                i.point = Some(q);
                self.hud.cmd.message("Scale <1>:".to_string());
                quiet()
            }
            (Some(p), None) => {
                let d = sub(q, p);
                let s = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                self.insert_scale(s)
            }
            (Some(p), Some(_)) => {
                let n = i.normal;
                self.insert_finish(angle_in_plane(p, q, n))
            }
        }
    }

    fn insert_scale(&mut self, s: f64) -> Changed {
        if !(s.is_finite() && s > 0.0) {
            self.hud
                .cmd
                .message("Scale must be a positive number".to_string());
            return quiet();
        }
        if let Some(i) = self.inserting.as_mut() {
            i.scale = Some(s);
        }
        self.hud.cmd.message("Rotation angle <0>:".to_string());
        quiet()
    }

    /// A typed answer: a point (x,y[,z]) or a number; Enter takes the default.
    pub(super) fn insert_input(&mut self, line: &str) -> Changed {
        let line = line.trim();
        if let Some(c) = self.insert_as_option(line) {
            return c;
        }
        let Some(i) = self.inserting.as_ref() else {
            return Changed::default();
        };
        let v: Vec<f64> = line
            .split(',')
            .filter_map(|t| t.trim().parse().ok())
            .collect();
        let n = line.split(',').count();
        if v.len() == n && (n == 2 || n == 3) {
            return self.insert_point([v[0], v[1], v.get(2).copied().unwrap_or(0.0)]);
        }
        let number = (v.len() == 1 && n == 1).then(|| v[0]);
        match (i.point, i.scale, number) {
            (None, _, _) => {
                self.hud
                    .cmd
                    .message("Insertion point: type x,y,z, click or InsertAs".to_string());
                quiet()
            }
            (Some(_), None, Some(s)) => self.insert_scale(s),
            (Some(_), None, None) if line.is_empty() => self.insert_scale(1.0),
            (Some(_), Some(_), Some(a)) => self.insert_finish(a),
            (Some(_), Some(_), None) if line.is_empty() => self.insert_finish(0.0),
            _ => {
                self.hud.cmd.message(format!("Unknown answer \"{line}\""));
                quiet()
            }
        }
    }

    pub(super) fn insert_cancel(&mut self) -> Changed {
        self.inserting = None;
        self.hud.cmd.message("Insert: cancelled".to_string());
        self.sync();
        quiet()
    }

    fn insert_finish(&mut self, degrees: f64) -> Changed {
        let Some(i) = self.inserting.take() else {
            return Changed::default();
        };
        let (Some(p), Some(s)) = (i.point, i.scale) else {
            return Changed::default();
        };
        let xform = insert_xform(p, s, i.normal, degrees);
        let done = self.ensure_authority().and_then(|()| {
            let a = self.history.authority.as_mut().expect("set above");
            let group = i.insert_as == InsertAs::Group;
            let what = if group { "group" } else { "objects" };
            match (&i.block, i.insert_as) {
                (None, InsertAs::Block) => a
                    .insert(&i.path, xform)
                    .map(|n| format!("Inserted block \"{n}\" from {}", i.path.display())),
                (Some((id, n)), InsertAs::Block) => a
                    .insert_block(*id, xform)
                    .map(|()| format!("Inserted block \"{n}\"")),
                (None, _) => a
                    .insert_loose(Some(&i.path), None, xform, group)
                    .map(|k| format!("Inserted {k} object(s) as {what} from {}", i.path.display())),
                (Some((id, n)), _) => a
                    .insert_loose(None, Some(*id), xform, group)
                    .map(|k| format!("Inserted {k} object(s) of block \"{n}\" as {what}")),
            }
        });
        let done = done.and_then(|m| self.history.refresh_all(&mut self.scene.doc).map(|_| m));
        self.scene.selected.clear();
        self.scene.rebuild();
        self.hud
            .cmd
            .message(done.unwrap_or_else(|e| format!("Insert: {e}")));
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::document::Geometry;

    fn two_lines_file() -> std::path::PathBuf {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,3,0\n4,3,0\n");
        let dir = std::env::temp_dir().join(format!("nw-host-insert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("part.3dm");
        typed(&mut a, &format!("Save {}\n", path.display()));
        path
    }

    fn lines(a: &App) -> Vec<(P3, P3)> {
        let Geometry::Instance(members) = &a.scene.doc.objects[0].geometry else {
            panic!("not an instance")
        };
        let mut lines: Vec<(P3, P3)> = members
            .iter()
            .filter_map(|(g, _)| match g {
                Geometry::Curve(c) => {
                    let p = |k: usize| {
                        [
                            c.cvs[k] / c.cvs[k + 3],
                            c.cvs[k + 1] / c.cvs[k + 3],
                            c.cvs[k + 2] / c.cvs[k + 3],
                        ]
                    };
                    Some((p(0), p(4)))
                }
                _ => None,
            })
            .collect();
        lines.sort_by(|x, y| x.0[0].partial_cmp(&y.0[0]).unwrap());
        lines
    }
    fn has(a: &App, p: P3, q: P3) -> bool {
        lines(a).iter().any(|(x, y)| near(*x, p) && near(*y, q))
    }

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
    }

    /// Insert asks for the point, scale and rotation; the instance carries exactly that
    /// transform; ONE Undo step; the preview follows the cursor; Esc inserts nothing.
    #[test]
    fn insert_point_scale_rotation() {
        let src = two_lines_file();
        let mut a = app();
        typed(&mut a, &format!("Insert {}\n", src.display()));
        assert_eq!(last(&a), "Insertion point ( InsertAs=Block ):");
        // The preview is the file's wires at the cursor.
        let (x, y) = crate::snap::project(a.scene.camera(), [2.0, 2.0, 0.0]).unwrap();
        a.cursor(x, y);
        assert!(!a.hud.marks.preview.is_empty(), "previewed");
        let at = a.insert_preview([5.0, 0.0, 0.0]);
        assert!(
            at.iter().flatten().any(|p| near(*p, [9.0, 0.0, 0.0])),
            "moved to the cursor"
        );
        typed(&mut a, "10,0,0\n");
        assert_eq!(last(&a), "Scale <1>:");
        typed(&mut a, "2\n");
        assert_eq!(last(&a), "Rotation angle <0>:");
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "90\n");
        assert!(
            last(&a).starts_with("Inserted block \"part\""),
            "{}",
            last(&a)
        );
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        // Scaled 2, turned 90 degrees, moved to (10,0): (0,0)-(4,0) is (10,0)-(10,8) and
        // (0,3)-(4,3) is (4,0)-(4,8).
        assert!(
            has(&a, [10.0, 0.0, 0.0], [10.0, 8.0, 0.0]),
            "{:?}",
            lines(&a)
        );
        assert!(has(&a, [4.0, 0.0, 0.0], [4.0, 8.0, 0.0]), "{:?}", lines(&a));
        // Object snaps reach the placed members: End at a transformed end point, Mid at
        // a transformed midpoint (exact, not the untransformed definition's).
        for (mode, want) in [
            (narwhal_host_snaps::Mode::End, [10.0, 8.0, 0.0]),
            (narwhal_host_snaps::Mode::Mid, [4.0, 4.0, 0.0]),
        ] {
            let mut s = narwhal_host_snaps::Settings::default();
            s.only(mode);
            let (x, y) = crate::snap::project(a.scene.camera(), want).unwrap();
            let modes = crate::snap::Modes {
                osnap: true,
                suspend: false,
                first_point: true,
                grid: false,
                ortho: false,
                grid_spacing: 1.0,
                ortho_angle: 90.0,
            };
            let got = crate::snap::snap(
                a.scene.camera(),
                &a.scene.doc,
                &a.scene.exact,
                None,
                x + 2.0,
                y + 1.0,
                modes,
                (None, None),
                &s,
            )
            .filter(|s| matches!(s.kind, Some(crate::snap::SnapKind::Osnap(_))))
            .map(|s| s.point);
            assert!(got.is_some_and(|p| near(p, want)), "{mode:?}: {got:?}");
        }
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
        // Defaults: Enter keeps scale 1 and angle 0.
        typed(&mut a, &format!("Insert {}\n1,2,3\n\n\n", src.display()));
        assert!(has(&a, [1.0, 5.0, 3.0], [5.0, 5.0, 3.0]), "{:?}", lines(&a));
        // Esc cancels.
        let k = a.scene.doc.objects.len();
        typed(&mut a, &format!("Insert {}\n5,5,0\n", src.display()));
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.inserting.is_none());
        assert_eq!(a.scene.doc.objects.len(), k);
        typed(&mut a, "Insert /nonexistent/x.3dm\n");
        assert!(last(&a).starts_with("Insert: "), "{}", last(&a));
    }

    fn doc(a: &App) -> &narwhal_host_document::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn curve_ends(a: &App) -> Vec<(P3, P3)> {
        let mut v: Vec<(P3, P3)> = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => {
                    let p = |k: usize| {
                        [
                            c.cvs[k] / c.cvs[k + 3],
                            c.cvs[k + 1] / c.cvs[k + 3],
                            c.cvs[k + 2] / c.cvs[k + 3],
                        ]
                    };
                    Some((p(0), p(4)))
                }
                _ => None,
            })
            .collect();
        v.sort_by(|x, y| x.0[0].partial_cmp(&y.0[0]).unwrap());
        v
    }

    /// InsertAs=Group / Individual place the file's objects themselves, moved exactly,
    /// with no block definition; Group puts them in one group. ONE Undo step each.
    /// An existing block definition is inserted by name.
    #[test]
    fn insert_as_group_individual_and_by_name() {
        let src = two_lines_file();
        let mut a = app();
        typed(&mut a, &format!("Insert {}\n", src.display()));
        typed(&mut a, "InsertAs\n");
        assert_eq!(last(&a), "Insertion point ( InsertAs=Group ):");
        typed(&mut a, "InsertAs\n");
        assert_eq!(last(&a), "Insertion point ( InsertAs=Individual ):");
        typed(&mut a, "InsertAs=g\n");
        assert_eq!(last(&a), "Insertion point ( InsertAs=Group ):");
        let n = doc(&a).undo_count();
        typed(&mut a, "10,0,0\n2\n90\n");
        assert!(
            last(&a).starts_with("Inserted 2 object(s) as group"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), n + 1);
        assert!(doc(&a).blocks().is_empty(), "no definition left behind");
        let ends = curve_ends(&a);
        assert_eq!(ends.len(), 2, "{ends:?}");
        assert!(
            near(ends[0].0, [4.0, 0.0, 0.0]) && near(ends[0].1, [4.0, 8.0, 0.0]),
            "{ends:?}"
        );
        assert!(
            near(ends[1].0, [10.0, 0.0, 0.0]) && near(ends[1].1, [10.0, 8.0, 0.0]),
            "{ends:?}"
        );
        assert_eq!(doc(&a).groups().len(), 1);
        let g = doc(&a).groups()[0].id;
        for id in doc(&a).object_ids() {
            assert_eq!(doc(&a).object(*id).unwrap().attributes.groups, vec![g]);
        }
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
        typed(
            &mut a,
            &format!("Insert {}\nIndividual\n0,0,5\n\n\n", src.display()),
        );
        assert!(
            last(&a).starts_with("Inserted 2 object(s) as objects"),
            "{}",
            last(&a)
        );
        let ends = curve_ends(&a);
        assert!(near(ends[0].0, [0.0, 0.0, 5.0]), "{ends:?}");
        assert!(doc(&a).groups().is_empty() && doc(&a).blocks().is_empty());
        // Block by name: insert the file as a block once, then the definition by name.
        typed(&mut a, "SelAll\nDelete\n");
        typed(&mut a, &format!("Insert {}\n0,0,0\n\n\n", src.display()));
        assert_eq!(doc(&a).blocks().len(), 1);
        let n = doc(&a).undo_count();
        typed(&mut a, "Insert part\n");
        assert_eq!(last(&a), "Insertion point ( InsertAs=Block ):");
        typed(&mut a, "0,10,0\n\n\n");
        assert_eq!(last(&a), "Inserted block \"part\"");
        assert_eq!(doc(&a).undo_count(), n + 1);
        assert_eq!(doc(&a).blocks().len(), 1, "the same definition");
        let instances = a
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| matches!(o.geometry, Geometry::Instance(_)))
            .count();
        assert_eq!(instances, 2);
        // ...and exploded one level as individual objects.
        typed(&mut a, "Insert part\nIndividual\n0,20,0\n\n\n");
        assert!(
            last(&a).contains("of block \"part\" as objects"),
            "{}",
            last(&a)
        );
        assert!(
            curve_ends(&a).iter().any(|e| near(e.0, [0.0, 23.0, 0.0])),
            "{:?}",
            curve_ends(&a)
        );
    }
}
