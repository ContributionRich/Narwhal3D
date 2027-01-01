//! SPDX-License-Identifier: GPL-3.0-or-later
//! PointCloud: one point cloud (openNURBS ON_PointCloud) from the selected point objects,
//! mesh objects (their vertices) and point clouds. Every point is kept exactly, in
//! selection order, as ONE Undo step.
//!
//! MEASURED (help pointcloud.htm): "Select point objects, mesh objects, and point clouds";
//! options Add, Remove, Output (Points/PointCloud), UsePointColors ("The cloud points
//! inherit the display colors of the input points or meshes. Vertex colors will be used if
//! the input mesh has them." / No: "ignores the colors"); "When a single PointCloud is
//! pre-selected, the command proceeds with the Add and Remove options."
//!
//! OURS: the inputs stay (the help names no DeleteInput, so the old option is gone);
//! UsePointColors=Yes by default; a cloud input without colours uses its display colour;
//! normals are kept only when every input has them; other objects are skipped and
//! counted; Remove picks a cloud point within 6 px (or a typed point exactly on one);
//! removing every point deletes the cloud; the wording.
use super::*;

const NAME: &str = "PointCloud";

/// The step of a run on ONE pre-selected cloud (MEASURED: Add and Remove).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Edit {
    /// No pre-selected cloud: a new cloud from the selection.
    #[default]
    New,
    /// One cloud pre-selected: choose Add or Remove.
    Choose,
    Add,
    Remove,
}

/// PointCloud's options and, on one pre-selected cloud, its edit.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Session {
    pub(super) use_colors: bool,
    /// Output of Remove: the removed points as a new cloud (else point objects).
    pub(super) output_cloud: bool,
    pub(super) edit: Edit,
    /// The pre-selected cloud being edited.
    pub(super) target: Option<hd::Id>,
    /// Remove: indices (into the target's points) picked so far, in pick order.
    pub(super) removing: Vec<usize>,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            use_colors: true,
            output_cloud: false,
            edit: Edit::New,
            target: None,
            removing: Vec::new(),
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let yn = if self.use_colors { "Yes" } else { "No" };
        let out = if self.output_cloud {
            "PointCloud"
        } else {
            "Points"
        };
        match self.edit {
            Edit::Choose => vec![
                "Add".into(),
                "Remove".into(),
                format!("Output={out}"),
                format!("UsePointColors={yn}"),
            ],
            Edit::Remove => vec![format!("Output={out}")],
            Edit::New | Edit::Add => vec![format!("UsePointColors={yn}")],
        }
    }

    pub(super) fn wants_points(&self) -> bool {
        self.edit == Edit::Remove
    }

    pub(super) fn prompt(&self) -> &'static str {
        match self.edit {
            // MEASURED (help steps).
            Edit::New => "Select point objects, mesh objects, and point clouds:",
            // OURS wording.
            Edit::Choose => "Choose Add or Remove for the selected point cloud",
            Edit::Add => "Select points, meshes and point clouds to add:",
            Edit::Remove => "Select points to remove from the point cloud. Press Enter when done",
        }
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        match option {
            "UsePointColors" => match yes(value, self.use_colors) {
                Some(b) => self.use_colors = b,
                None => return Err("UsePointColors must be Yes or No".into()),
            },
            "Output" => match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("points") => self.output_cloud = false,
                Some("pointcloud") => self.output_cloud = true,
                None => self.output_cloud = !self.output_cloud,
                Some(_) => return Err("Output must be Points or PointCloud".into()),
            },
            "Add" if self.edit == Edit::Choose => self.edit = Edit::Add,
            "Remove" if self.edit == Edit::Choose => self.edit = Edit::Remove,
            _ => {
                return Err(format!(
                    "{NAME}: the {option} option is not implemented yet"
                ))
            }
        }
        Ok(())
    }
}

/// Points with colours / normals while every input has them.
struct Gathered {
    points: Vec<P3>,
    colors: Option<Vec<[u8; 3]>>,
    normals: Option<Vec<P3>>,
}

impl Gathered {
    fn new() -> Self {
        Gathered {
            points: Vec::new(),
            colors: Some(Vec::new()),
            normals: Some(Vec::new()),
        }
    }

    /// Appends `parts`; `fallback`: the colour of every point when `parts` has none.
    fn push(&mut self, parts: hd::build::PointCloudParts, fallback: Option<[u8; 3]>) {
        let n = parts.points.len();
        match (
            &mut self.colors,
            parts.colors.or_else(|| fallback.map(|c| vec![c; n])),
        ) {
            (Some(all), Some(more)) => all.extend(more),
            _ => self.colors = None,
        }
        match (&mut self.normals, parts.normals) {
            (Some(all), Some(more)) => all.extend(more),
            _ => self.normals = None,
        }
        self.points.extend(parts.points);
    }
}

impl App {
    /// Starts on the selection: one pre-selected cloud goes to Add/Remove (MEASURED),
    /// anything else makes a new cloud at once.
    pub(super) fn point_cloud_start(&mut self, ids: &[hd::Id], s: &mut Session) -> Option<Changed> {
        if let [id] = ids {
            if matches!(self.geometry_of(*id), Some(Geometry::Points(_))) {
                s.edit = Edit::Choose;
                s.target = Some(*id);
                return None;
            }
        }
        Some(self.point_cloud_make(ids, s.clone()))
    }

    pub(super) fn point_cloud_make(&mut self, ids: &[hd::Id], s: Session) -> Changed {
        match self.point_cloud_of(ids, &s) {
            Ok((lines, changed)) => {
                let named = |l: String| format!("{NAME}: {l}");
                let text: Vec<_> = lines.into_iter().map(named).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    fn cloud_session(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").point_cloud
    }

    /// The colour an input draws in (UsePointColors: "the display colors").
    fn display_rgb(&self, id: hd::Id) -> Option<[u8; 3]> {
        let a = self.history.authority.as_ref()?;
        let c = a.doc.object_color(id, None).ok()?;
        Some([c[0], c[1], c[2]])
    }

    fn archive_of(&self, id: hd::Id) -> Result<std::sync::Arc<[u8]>, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        a.doc
            .geometry_archive(id)
            .map(Into::into)
            .map_err(|e| e.message().to_string())
    }

    /// The points of `ids` (and how many were skipped); `skip`: an object not to take.
    fn gather(&self, ids: &[hd::Id], skip: Option<hd::Id>) -> Result<(Gathered, usize), String> {
        let mut g = Gathered::new();
        let mut other = 0;
        for &id in ids.iter().filter(|i| Some(**i) != skip) {
            let parts = match self.geometry_of(id) {
                Some(Geometry::Point(p)) => hd::build::PointCloudParts {
                    points: vec![p],
                    colors: None,
                    normals: None,
                },
                Some(Geometry::Points(_)) => hd::build::point_cloud_parts(&self.archive_of(id)?)
                    .map_err(|e| e.message().to_string())?,
                // MEASURED: mesh objects -- every vertex, exactly, with its vertex colours.
                Some(Geometry::Mesh { .. }) => hd::build::mesh_point_parts(&self.archive_of(id)?)
                    .map_err(|e| e.message().to_string())?,
                _ => {
                    other += 1;
                    continue;
                }
            };
            g.push(parts, self.display_rgb(id));
        }
        Ok((g, other))
    }

    fn point_cloud_of(
        &mut self,
        ids: &[hd::Id],
        s: &Session,
    ) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let mut lines = Vec::new();
        let target = s.target.filter(|_| s.edit == Edit::Add);
        let mut g = Gathered::new();
        if let Some(t) = target {
            let parts = hd::build::point_cloud_parts(&self.archive_of(t)?)
                .map_err(|e| e.message().to_string())?;
            g.push(parts, self.display_rgb(t));
        }
        let had = g.points.len();
        let (more, other) = self.gather(ids, target)?;
        g.push(
            hd::build::PointCloudParts {
                points: more.points,
                colors: more.colors,
                normals: more.normals,
            },
            None,
        );
        if other > 0 {
            let are = if other == 1 {
                "object that is not a point, mesh or point cloud"
            } else {
                "objects that are not points, meshes or point clouds"
            };
            lines.push(format!("skipped {other} {are}"));
        }
        if g.points.len() == had {
            lines.push("no points selected; nothing added".into());
            return Ok((lines, false));
        }
        let colors = g.colors.filter(|_| s.use_colors);
        let archive = hd::build::point_cloud(&g.points, colors.as_deref(), g.normals.as_deref())
            .map_err(|e| e.message().to_string())?;
        let n = g.points.len();
        let done = match target {
            Some(t) => {
                let name = self.display_name(t).ok_or("the point cloud is gone")?;
                if let Some(a) = self.history.authority.as_mut() {
                    a.pending_edits = vec![(t.0, archive)];
                }
                let pts = g.points.clone();
                let r = self
                    .history
                    .modify(&mut self.scene.doc, &[name], move |geo| {
                        *geo = Geometry::Points(pts.clone());
                        Ok(())
                    });
                r.map(|_| format!("added {} points to the point cloud ({n} points)", n - had))
            }
            None => {
                let attrs = self.history.named(NAME, vec![None]);
                self.history.set_new_attrs(attrs, Vec::new());
                if let Some(a) = self.history.authority.as_mut() {
                    a.pending_archives = vec![archive].into();
                }
                let r = self.history.replace(
                    &mut self.scene.doc,
                    &[],
                    vec![Geometry::Points(g.points)],
                    crate::edit::DEFAULT_COLOR,
                );
                r.map(|_| format!("added 1 point cloud of {n} points"))
            }
        };
        self.clear_pending();
        self.scene.rebuild();
        lines.push(done?);
        Ok((lines, true))
    }

    fn clear_pending(&mut self) {
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
            a.pending_attrs.clear();
            a.pending_edits.clear();
        }
    }

    /// The target cloud's points not yet picked for removal, with their indices.
    fn cloud_left(&self) -> Vec<(usize, P3)> {
        let Some(r) = self.crv_tool.as_ref() else {
            return Vec::new();
        };
        let s = &r.point_cloud;
        let Some(Geometry::Points(p)) = s.target.and_then(|t| self.geometry_of(t)) else {
            return Vec::new();
        };
        (p.into_iter().enumerate())
            .filter(|(k, _)| !s.removing.contains(k))
            .collect()
    }

    fn cloud_remove_pick(&mut self, k: Option<usize>) -> Changed {
        match k {
            Some(k) => {
                self.cloud_session().removing.push(k);
                let n = self.cloud_session().removing.len();
                self.curve_tool_say(format!("{NAME}: {n} point(s) to remove"), false)
            }
            None => self.curve_tool_say(format!("{NAME}: no point of the cloud there"), false),
        }
    }

    /// Remove: a click picks the nearest remaining cloud point within 6 px.
    pub(super) fn point_cloud_click(&mut self, x: f64, y: f64) -> Changed {
        let cam = *self.scene.camera();
        let best = (self.cloud_left().into_iter())
            .filter_map(|(k, p)| {
                let (px, py) = crate::snap::project(&cam, p)?;
                Some((k, (px - x).hypot(py - y)))
            })
            .filter(|(_, d)| *d <= crate::pick::CURVE_PICK_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| k);
        self.cloud_remove_pick(best)
    }

    /// Remove: a typed (or snapped) point picks the cloud point exactly there.
    pub(super) fn point_cloud_point(&mut self, q: P3) -> Changed {
        let k = (self.cloud_left().into_iter())
            .find(|(_, p)| *p == q)
            .map(|(k, _)| k);
        self.cloud_remove_pick(k)
    }

    /// Remove, Enter: the cloud loses the picked points and they are output as point
    /// objects or one new cloud, as ONE Undo step.
    pub(super) fn point_cloud_remove_finish(&mut self) -> Changed {
        let s = self.cloud_session().clone();
        match self.cloud_remove(&s) {
            Ok(Some(msg)) => self.curve_tool_end(format!("{NAME}: {msg}"), true),
            Ok(None) => self.curve_tool_end(format!("{NAME}: no points removed"), false),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing removed"), false),
        }
    }

    fn cloud_remove(&mut self, s: &Session) -> Result<Option<String>, String> {
        if s.removing.is_empty() {
            return Ok(None);
        }
        let t = s.target.ok_or("no point cloud")?;
        let name = self.display_name(t).ok_or("the point cloud is gone")?;
        let parts = hd::build::point_cloud_parts(&self.archive_of(t)?)
            .map_err(|e| e.message().to_string())?;
        let keep: Vec<usize> = (0..parts.points.len())
            .filter(|k| !s.removing.contains(k))
            .collect();
        let pick = |ks: &[usize]| hd::build::PointCloudParts {
            points: ks.iter().map(|&k| parts.points[k]).collect(),
            colors: (parts.colors.as_ref()).map(|c| ks.iter().map(|&k| c[k]).collect()),
            normals: (parts.normals.as_ref()).map(|c| ks.iter().map(|&k| c[k]).collect()),
        };
        let (kept, gone) = (pick(&keep), pick(&s.removing));
        let removed = gone.points.len();
        let out: Vec<Geometry> = if s.output_cloud {
            let a = hd::build::point_cloud(
                &gone.points,
                gone.colors.as_deref(),
                gone.normals.as_deref(),
            )
            .map_err(|e| e.message().to_string())?;
            if let Some(au) = self.history.authority.as_mut() {
                au.pending_archives = vec![a].into();
            }
            vec![Geometry::Points(gone.points.clone())]
        } else {
            gone.points.iter().map(|p| Geometry::Point(*p)).collect()
        };
        let attrs = self.history.named(NAME, vec![None; out.len()]);
        self.history.set_new_attrs(attrs, Vec::new());
        let r = if kept.points.is_empty() {
            // OURS: a cloud with no point left is deleted.
            self.history
                .replace(
                    &mut self.scene.doc,
                    &[name],
                    out,
                    crate::edit::DEFAULT_COLOR,
                )
                .map(|_| ())
        } else {
            let a = hd::build::point_cloud(
                &kept.points,
                kept.colors.as_deref(),
                kept.normals.as_deref(),
            )
            .map_err(|e| e.message().to_string())?;
            if let Some(au) = self.history.authority.as_mut() {
                au.pending_edits = vec![(t.0, a)];
            }
            let pts = kept.points.clone();
            self.history
                .modify_and_add(
                    &mut self.scene.doc,
                    &[name],
                    move |_, g| {
                        *g = Geometry::Points(pts.clone());
                        Ok(())
                    },
                    out,
                    crate::edit::DEFAULT_COLOR,
                )
                .map(|_| ())
        };
        self.clear_pending();
        self.scene.rebuild();
        r?;
        let what = if s.output_cloud {
            "1 new point cloud".to_string()
        } else {
            format!("{removed} point object(s)")
        };
        Ok(Some(format!(
            "removed {removed} point(s) from the cloud as {what}"
        )))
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

    /// Makes one cloud of the `n` points (objects 0..n) and deletes the points, leaving
    /// the cloud as object 0.
    fn cloud_only(a: &mut App, n: u32) {
        run_with(a, "", (0..n).collect());
        a.scene.selected = (0..n).collect();
        typed(a, "Delete\n");
    }

    /// The app with one cloud of PTS (and nothing else), selected nothing.
    pub(in crate::app) fn with_cloud() -> App {
        let mut a = with_points(&PTS);
        cloud_only(&mut a, 3);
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
            t.contains("PointCloud: skipped 1 object that is not a point, mesh or point cloud"),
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

    /// The help names no DeleteInput option (MEASURED): it is not an option.
    #[test]
    fn delete_input_is_not_an_option() {
        let mut a = with_points(&PTS);
        run_with(&mut a, "DeleteInput=Yes\n", vec![0, 1, 2]);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("No object named 'DeleteInput=Yes'"), "{t}");
        assert_eq!(
            a.scene.doc.objects.len(),
            4,
            "a cloud is added, the points stay: {t}"
        );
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
        let cam = *a.scene.camera();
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
        cloud_only(&mut a, 9);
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
    fn parts_of(a: &App, k: usize) -> hd::build::PointCloudParts {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        hd::build::point_cloud_parts(&doc.geometry_archive(id_of(a, k)).unwrap()).unwrap()
    }

    /// The app with one mesh of 4 vertices whose vertex i has colour (i, 0, 0).
    fn with_painted_mesh() -> (App, Vec<P3>) {
        let mut a = app();
        a.ensure_authority().unwrap();
        let v: Vec<P3> = vec![
            [0.0, 0.0, 0.0],
            [1.0 / 3.0, 0.0, 0.1],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, -2.5],
        ];
        let base = hd::build::mesh(&v, &[[0, 1, 2, 2], [0, 2, 3, 3]]).unwrap();
        let painted = hd::testing::mesh_painted(&base).unwrap();
        let attrs = a.history.named("Mesh", vec![None]);
        a.history.set_new_attrs(attrs, Vec::new());
        a.history.authority.as_mut().unwrap().pending_archives = vec![painted].into();
        let tri = vec![[0, 1, 2], [0, 2, 3]];
        let mesh = Geometry::Mesh {
            vertices: v.clone(),
            triangles: tri,
        };
        a.history
            .replace(&mut a.scene.doc, &[], vec![mesh], [0; 4])
            .unwrap();
        a.history
            .authority
            .as_mut()
            .unwrap()
            .pending_archives
            .clear();
        a.scene.rebuild();
        a.scene.selected.clear();
        (a, v)
    }

    /// MEASURED "Select point objects, mesh objects, and point clouds": a mesh gives its
    /// vertices exactly, and (UsePointColors=Yes) its vertex colours.
    #[test]
    fn a_mesh_gives_its_vertices_and_vertex_colours() {
        let (mut a, v) = with_painted_mesh();
        run_with(&mut a, "", vec![0]);
        let c = clouds(&a);
        assert_eq!(c.len(), 1, "{}", last(&a));
        assert_eq!(c[0].1, v, "every vertex, exactly");
        let parts = parts_of(&a, c[0].0);
        assert_eq!(parts.points, v);
        let red: Vec<[u8; 3]> = (0..4).map(|i| [i as u8, 0, 0]).collect();
        assert_eq!(parts.colors, Some(red), "the mesh's vertex colours");
    }

    /// UsePointColors=No ignores the colours (MEASURED).
    #[test]
    fn use_point_colors_no_ignores_them() {
        let (mut a, _) = with_painted_mesh();
        run_with(&mut a, "UsePointColors=No\n", vec![0]);
        let c = clouds(&a);
        assert_eq!(c.len(), 1, "{}", last(&a));
        assert_eq!(parts_of(&a, c[0].0).colors, None);
    }

    /// UsePointColors=Yes: point objects give their display colours (MEASURED).
    #[test]
    fn points_give_their_display_colours() {
        let mut a = with_points(&PTS);
        run_with(&mut a, "", vec![0, 1, 2]);
        let c = clouds(&a);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let want: Vec<[u8; 3]> = (0..3)
            .map(|k| {
                let c = doc.object_color(id_of(&a, k), None).unwrap();
                [c[0], c[1], c[2]]
            })
            .collect();
        assert_eq!(parts_of(&a, c[0].0).colors, Some(want));
    }

    /// One pre-selected cloud: Add puts the selected points into THAT cloud (same
    /// object), as one Undo step (MEASURED "Adds points and point clouds to an existing
    /// point cloud").
    #[test]
    fn add_to_one_preselected_cloud() {
        let mut a = cloud_and_point();
        let id = id_of(&a, 0);
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "PointCloud\n");
        let p = a.curve_tool_prompt().unwrap_or_default();
        assert!(p.contains("Add") && p.contains("Remove"), "{p}");
        typed(&mut a, "Add\n");
        a.scene.selected = vec![1];
        typed(&mut a, "\n");
        let c = clouds(&a);
        assert_eq!(c.len(), 1, "{}", last(&a));
        assert_eq!(id_of(&a, c[0].0), id, "the same cloud");
        let mut want = PTS.to_vec();
        want.push([50.0, 50.0, 50.0]);
        assert_eq!(c[0].1, want, "{}", last(&a));
        assert_eq!(parts_of(&a, c[0].0).points, want, "the archive too");
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(clouds(&a)[0].1, PTS.to_vec());
    }

    fn remove_middle(a: &mut App, output: &str) {
        a.scene.selected = vec![0];
        typed(a, "PointCloud\n");
        typed(a, "Remove\n");
        if !output.is_empty() {
            typed(a, output);
        }
        let cam = *a.scene.camera();
        let (x, y) = crate::snap::project(&cam, PTS[1]).unwrap();
        a.curve_tool_click(x + 2.0, y);
        typed(a, "\n");
    }

    /// Remove (MEASURED "Removes selected points from a point cloud", Output=Points):
    /// the cloud loses the picked point, which becomes a point object; one Undo step.
    #[test]
    fn remove_from_one_preselected_cloud_as_points() {
        let mut a = with_cloud();
        let id = id_of(&a, 0);
        let n = undos(&a);
        remove_middle(&mut a, "");
        let c = clouds(&a);
        assert_eq!(c.len(), 1, "{}", last(&a));
        assert_eq!(id_of(&a, c[0].0), id);
        assert_eq!(c[0].1, vec![PTS[0], PTS[2]], "{}", last(&a));
        assert_eq!(parts_of(&a, c[0].0).points, vec![PTS[0], PTS[2]]);
        let points: Vec<P3> = (a.scene.doc.objects.iter())
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(points, vec![PTS[1]]);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(clouds(&a)[0].1, PTS.to_vec());
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Remove with Output=PointCloud: the removed points are one new cloud.
    #[test]
    fn remove_as_a_new_cloud() {
        let mut a = with_cloud();
        remove_middle(&mut a, "Output=PointCloud\n");
        let c = clouds(&a);
        assert_eq!(c.len(), 2, "{}", last(&a));
        assert_eq!(c[0].1, vec![PTS[0], PTS[2]]);
        assert_eq!(c[1].1, vec![PTS[1]]);
    }
}
