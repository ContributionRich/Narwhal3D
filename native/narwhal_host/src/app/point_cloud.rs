//! SPDX-License-Identifier: GPL-3.0-or-later
//! PointCloud: one point cloud (openNURBS ON_PointCloud) from the selected point objects
//! and point clouds. Every point is kept exactly, in selection order. The cloud is added
//! (and, with `DeleteInput=Yes`, the inputs removed) as ONE Undo step.
//!
//! OURS: DeleteInput=No by default; a cloud's colours (or normals) are kept only when
//! every input cloud has them and no point object is picked -- never invented; other
//! objects are skipped and counted; the wording.
use super::*;

const NAME: &str = "PointCloud";

/// PointCloud's options.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Session {
    pub(super) delete_input: bool,
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let yn = if self.delete_input { "Yes" } else { "No" };
        vec![format!("DeleteInput={yn}")]
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        match option {
            "DeleteInput" => match yes(value, self.delete_input) {
                Some(b) => self.delete_input = b,
                None => return Err("DeleteInput must be Yes or No".into()),
            },
            _ => {
                return Err(format!(
                    "{NAME}: the {option} option is not implemented yet"
                ))
            }
        }
        Ok(())
    }
}

impl App {
    pub(super) fn point_cloud_make(&mut self, ids: &[hd::Id], s: Session) -> Changed {
        match self.point_cloud_of(ids, s) {
            Ok((lines, changed)) => {
                let named = |l: String| format!("{NAME}: {l}");
                let text: Vec<_> = lines.into_iter().map(named).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    fn point_cloud_of(
        &mut self,
        ids: &[hd::Id],
        s: Session,
    ) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let (mut points, mut used, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        // Colours / normals of every input, while all inputs have them.
        let (mut colors, mut normals) = (Some(Vec::new()), Some(Vec::new()));
        let mut other = 0;
        for &id in ids {
            match self.geometry_of(id) {
                Some(Geometry::Point(p)) => {
                    points.push(p);
                    used.push(id);
                    (colors, normals) = (None, None);
                }
                Some(Geometry::Points(_)) => {
                    let a = self.history.authority.as_ref().ok_or("no document")?;
                    let bytes = a
                        .doc
                        .geometry_archive(id)
                        .map_err(|e| e.message().to_string())?;
                    let c = hd::build::point_cloud_parts(&bytes)
                        .map_err(|e| e.message().to_string())?;
                    match (&mut colors, c.colors) {
                        (Some(all), Some(more)) => all.extend(more),
                        _ => colors = None,
                    }
                    match (&mut normals, c.normals) {
                        (Some(all), Some(more)) => all.extend(more),
                        _ => normals = None,
                    }
                    points.extend(c.points);
                    used.push(id);
                }
                _ => other += 1,
            }
        }
        if other > 0 {
            let are = if other == 1 {
                "object that is not a point or point cloud"
            } else {
                "objects that are not points or point clouds"
            };
            lines.push(format!("skipped {other} {are}"));
        }
        if points.is_empty() {
            lines.push("no points selected; nothing added".into());
            return Ok((lines, false));
        }
        let archive = hd::build::point_cloud(&points, colors.as_deref(), normals.as_deref())
            .map_err(|e| e.message().to_string())?;
        let n = points.len();
        let remove: Vec<String> = if s.delete_input {
            used.iter().filter_map(|i| self.display_name(*i)).collect()
        } else {
            Vec::new()
        };
        let attrs = self.history.named(NAME, vec![None]);
        self.history.set_new_attrs(attrs, Vec::new());
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = vec![archive].into();
        }
        let added = self.history.replace(
            &mut self.scene.doc,
            &remove,
            vec![Geometry::Points(points)],
            crate::edit::DEFAULT_COLOR,
        );
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
            a.pending_attrs.clear();
        }
        self.scene.rebuild();
        added?;
        let mut done = format!("added 1 point cloud of {n} points");
        if s.delete_input {
            done += &format!("; deleted {} input object(s)", remove.len());
        }
        lines.push(done);
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// The app with point objects at `points`, nothing selected.
    fn with_points(points: &[P3]) -> App {
        let mut a = app();
        for p in points {
            typed(&mut a, &format!("Point\n{},{},{}\n", p[0], p[1], p[2]));
        }
        a.scene.selected.clear();
        a
    }

    fn clouds(a: &App) -> Vec<(usize, Vec<P3>)> {
        (a.scene.doc.objects.iter().enumerate())
            .filter_map(|(k, o)| match &o.geometry {
                Geometry::Points(p) => Some((k, p.clone())),
                _ => None,
            })
            .collect()
    }

    /// Starts PointCloud with nothing selected, answers `options`, selects `pick` and
    /// presses Enter.
    fn run_with(a: &mut App, options: &str, pick: Vec<u32>) {
        a.scene.selected.clear();
        typed(a, &format!("PointCloud\n{options}"));
        a.scene.selected = pick;
        typed(a, "\n");
    }

    fn id_of(a: &App, k: usize) -> hd::Id {
        hd::Id(a.scene.doc.objects[k].id)
    }

    const PTS: [P3; 3] = [[0.1, 0.2, 0.3], [1.0 / 3.0, -2.0, 5.0], [7.0, 7.0, -1e-9]];

    /// The app with one cloud of PTS (and nothing else), selected nothing.
    pub(in crate::app) fn with_cloud() -> App {
        let mut a = with_points(&PTS);
        run_with(&mut a, "DeleteInput=Yes\n", vec![0, 1, 2]);
        assert_eq!(clouds(&a).len(), 1, "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.scene.selected.clear();
        a
    }

    /// Selected points make one exact cloud in ONE Undo step; the points stay; the
    /// document holds an ON_PointCloud; Undo takes it away again.
    #[test]
    fn point_cloud_from_points_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = with_points(&PTS);
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected = vec![0, 1, 2, 3];
        let n = undos(&a);
        typed(&mut a, "PointCloud\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("PointCloud: skipped 1 object that is not a point or point cloud"),
            "{t}"
        );
        assert!(
            t.contains("PointCloud: added 1 point cloud of 3 points"),
            "{t}"
        );
        assert_eq!(undos(&a), n + 1);
        let c = clouds(&a);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].1, PTS.to_vec(), "exactly the points, in order");
        assert_eq!(a.scene.doc.objects.len(), 5, "the points are kept");
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let id = id_of(&a, c[0].0);
        assert_eq!(doc.object(id).unwrap().geometry.class, "ON_PointCloud");
        typed(&mut a, "Undo\n");
        assert!(clouds(&a).is_empty());
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// DeleteInput=Yes removes the points in the same Undo step.
    #[test]
    fn delete_input_in_the_same_undo() {
        let mut a = with_points(&PTS);
        let n = undos(&a);
        run_with(&mut a, "DeleteInput=Yes\n", vec![0, 1, 2]);
        assert!(
            last(&a).ends_with("deleted 3 input object(s)"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
        assert!(clouds(&a).is_empty());
    }

    /// Nothing usable selected: nothing added, no Undo step.
    #[test]
    fn no_points_adds_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "PointCloud\n");
        assert!(
            last(&a).contains("no points selected; nothing added"),
            "{}",
            last(&a)
        );
        assert_eq!(undos(&a), n);
    }

    /// The cloud and a point object, nothing selected.
    fn cloud_and_point() -> App {
        let mut a = with_cloud();
        typed(&mut a, "Point\n50,50,50\n");
        a.scene.selected.clear();
        a.sync();
        a
    }

    /// Drawn in every display mode: a simple dot per cloud point in each view showing it.
    #[test]
    fn a_cloud_is_drawn_as_dots_in_every_mode() {
        let mut a = cloud_and_point();
        for mode in [
            "Wireframe",
            "Shaded",
            "Rendered",
            "Ghosted",
            "XRay",
            "Technical",
        ] {
            typed(&mut a, &format!("SetDisplayMode {mode} Viewport=All\n"));
            assert_eq!(
                a.mode,
                crate::render::parse_mode(mode).unwrap(),
                "{}",
                last(&a)
            );
            a.sync();
            let dots = (a.hud.marks.points.iter())
                .filter(|m| m.2 == narwhal_pure_core::pointdisplay::Style::RoundSimple as u32)
                .count();
            assert!(dots >= PTS.len(), "{mode}: {dots}");
        }
    }

    /// Picked at a point's pixel.
    #[test]
    fn a_cloud_is_picked_at_its_points() {
        let a = cloud_and_point();
        let cam = a.scene.camera().clone();
        let (x, y) = crate::snap::project(&cam, PTS[2]).unwrap();
        assert_eq!(a.pick_object(x, y), Some(0), "picked at its point");
    }

    /// Every cloud point is a Point snap candidate.
    #[test]
    fn a_cloud_snaps_to_each_point() {
        let a = cloud_and_point();
        let c = crate::snap::candidates(&a.scene.doc);
        for p in PTS {
            assert!(
                c.iter()
                    .any(|(q, k)| *q == p && *k == crate::snap::SnapKind::Point),
                "{p:?}"
            );
        }
    }

    /// SelPtCloud selects the cloud only, as no Undo step; What names it.
    #[test]
    fn sel_pt_cloud_selects_the_cloud_and_what_reports_it() {
        let mut a = cloud_and_point();
        let n = undos(&a);
        typed(&mut a, "SelPtCloud\n");
        assert_eq!(a.scene.selected, vec![0]);
        assert_eq!(last(&a), "1 point cloud added to selection.");
        assert_eq!(undos(&a), n);
        a.hud.cmd.message("before");
        typed(&mut a, "What\n");
        let t = a.hud.cmd.transcript().join("\n");
        let after = t.rsplit("before\n").next().unwrap();
        assert!(after.contains("point cloud"), "{after}");
    }

    /// Move is exact, and the document archive moves with the display; Undo restores.
    #[test]
    fn a_cloud_moves_exactly() {
        let mut a = cloud_and_point();
        a.scene.selected = vec![0];
        typed(&mut a, "Move\n0,0,0\n10,0,0\n");
        let moved: Vec<P3> = PTS.iter().map(|p| [p[0] + 10.0, p[1], p[2]]).collect();
        assert_eq!(clouds(&a)[0].1, moved);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let bytes = doc.geometry_archive(id_of(&a, clouds(&a)[0].0)).unwrap();
        assert_eq!(hd::build::point_cloud_parts(&bytes).unwrap().points, moved);
        typed(&mut a, "Undo\n");
        assert_eq!(clouds(&a)[0].1, PTS.to_vec());
    }

    /// SelPtCloud with no cloud reports none.
    #[test]
    fn sel_pt_cloud_with_none() {
        let mut a = with_points(&PTS);
        typed(&mut a, "SelPtCloud\n");
        assert!(a.scene.selected.is_empty());
        assert_eq!(last(&a), "No objects added to selection.");
    }

    /// ExtractPt makes a point object per cloud point, exactly, in one Undo step.
    #[test]
    fn extract_pt_from_a_cloud() {
        let mut a = with_cloud();
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "ExtractPt\n");
        let pts: Vec<P3> = (a.scene.doc.objects.iter())
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(pts, PTS.to_vec(), "{}", last(&a));
        assert_eq!(undos(&a), n + 1);
    }

    /// MeshFromPoints takes a cloud's points as vertices.
    #[test]
    fn mesh_from_points_takes_a_cloud() {
        let grid: Vec<P3> = (0..3)
            .flat_map(|i| (0..3).map(move |j| [i as f64, j as f64, 0.0]))
            .collect();
        let mut a = with_points(&grid);
        run_with(&mut a, "DeleteInput=Yes\n", (0..9).collect());
        a.scene.selected = vec![0];
        typed(&mut a, "MeshFromPoints\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("MeshFromPoints: added 1 mesh of 8 triangles"),
            "{t}"
        );
        let v = a.scene.doc.objects.iter().find_map(|o| match &o.geometry {
            Geometry::Mesh { vertices, .. } => Some(vertices.clone()),
            _ => None,
        });
        assert_eq!(v, Some(grid));
    }

    /// Save + reopen through .3dm and .narwhal keeps the cloud, its colours and normals
    /// exactly, and it opens as a drawn point cloud (no longer "not drawn").
    #[test]
    fn a_cloud_round_trips_through_both_formats_in_the_app() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let rgb = vec![[255, 0, 0], [0, 255, 0], [9, 8, 7]];
        let nrm = vec![[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]];
        let archive = hd::build::point_cloud(&PTS, Some(&rgb), Some(&nrm)).unwrap();
        let attrs = a.history.named(NAME, vec![None]);
        a.history.set_new_attrs(attrs, Vec::new());
        a.history.authority.as_mut().unwrap().pending_archives = vec![archive].into();
        a.history
            .replace(
                &mut a.scene.doc,
                &[],
                vec![Geometry::Points(PTS.to_vec())],
                [0; 4],
            )
            .unwrap();
        let dir = std::env::temp_dir().join(format!("ptcloud-app-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ext in ["3dm", "narwhal"] {
            let path = dir.join(format!("c.{ext}"));
            typed(&mut a, &format!("SaveAs {}\n", path.display()));
            let mut b = app();
            b.request_file(path);
            let c = clouds(&b);
            assert_eq!(c.len(), 1, "{ext}: {}", b.hud.cmd.transcript().join("\n"));
            assert_eq!(c[0].1, PTS.to_vec(), "{ext}");
            let doc = &b.history.authority.as_ref().unwrap().doc;
            let parts =
                hd::build::point_cloud_parts(&doc.geometry_archive(id_of(&b, 0)).unwrap()).unwrap();
            assert_eq!(parts.colors, Some(rgb.clone()), "{ext}");
            assert_eq!(parts.normals, Some(nrm.clone()), "{ext}");
            let t = b.hud.cmd.transcript().join("\n");
            assert!(!t.contains("Not drawn"), "{ext}: {t}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
