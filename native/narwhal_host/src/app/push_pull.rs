// SPDX-License-Identifier: GPL-3.0-or-later
//! PushPull (#1721), NEW in the native host: planar faces of closed polysurfaces moved along
//! their own outward normals, the faces around them extended or trimmed on their own surfaces
//! (geometry_core `push_pull_v1`), the solid kept closed. It runs in the `exactcmds` session
//! and commits through the face edit path (`facecmds`): ONE Undo record per run.
//!
//! The faces are picked (preselected faces answer the pick), then the distance: a typed
//! number or a clicked point, which gives its signed distance from the plane of the first
//! picked face. As in the reference help, a typed number goes toward the side of the face
//! the cursor is on (positive outward when the cursor is in front of the face, or when the
//! cursor says nothing, e.g. looking straight along the normal); `-PushPull` takes a typed
//! number along the outward normal always. The volume before and after is reported.
//!
//! OURS (reported): Enter at the distance takes 1. `DeleteInput=No` keeps the picked solids
//! and adds the results on their layers. `BothSides=Yes`, curved faces and surrounding faces
//! that cannot be extended exactly say "not implemented yet"; meshes, objects without an
//! exact master and open polysurfaces are refused by name. One refused object stops the whole
//! run, so nothing is half done. The result keeps no recipe, as with the other face edits.
use super::exactcmds::{quiet, Kind, Running, Step};
use super::facecmds::FaceEditMade;
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use std::sync::Arc;

pub(super) const FACES_PROMPT: &str =
    "Select faces of a closed polysurface to push or pull. Press Enter when done:";

const DEFAULT_DISTANCE: f64 = 1.0;

pub(super) fn distance_prompt(r: &Running) -> String {
    format!(
        "Distance to push, toward the cursor side ( BothSides=No  DeleteInput={} ) <{DEFAULT_DISTANCE}>:",
        if r.delete_input { "Yes" } else { "No" }
    )
}

/// One solid's part of the run, read from the document before the exact work.
struct PushIn {
    id: hd::Id,
    label: String,
    bytes: Arc<[u8]>,
    format: u32,
    faces: Vec<u32>,
    volume: f64,
}

fn volume_of(m: &hd::Master) -> Option<f64> {
    m.summary.get("volume").and_then(serde_json::Value::as_f64)
}

/// `v` to 12 significant digits, without trailing zeros.
pub(super) fn short(v: f64) -> String {
    let digits = 11 - v.abs().max(1e-300).log10().floor() as i32;
    let text = format!("{v:.*}", digits.clamp(0, 15) as usize);
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        text
    }
}

fn yes_no(v: Option<&str>, now: bool) -> Option<bool> {
    match v {
        Some("yes") => Some(true),
        Some("no") => Some(false),
        None => Some(!now),
        Some(_) => None,
    }
}

impl App {
    /// Preselected faces go straight to the distance.
    pub(super) fn push_pull_start(&mut self, mut r: Running) -> Changed {
        r.faces = self
            .sel_parts
            .iter()
            .filter(|p| p.1 == narwhal_host_select::PartKind::Face)
            .map(|p| (hd::Id(p.0.to_le_bytes()), p.2))
            .collect();
        r.step = Step::Faces;
        let picked = !r.faces.is_empty();
        self.exc = Some(r);
        if picked {
            return self.push_pull_picked();
        }
        self.sync();
        quiet()
    }

    pub(super) fn push_pull_faces_input(&mut self, text: &str) -> Changed {
        if !text.is_empty() {
            return self.exc_say(format!(
                "PushPull: {text} -- pick the faces, then press Enter (typed faces are not \
                 implemented yet)"
            ));
        }
        if self.exc.as_ref().is_none_or(|r| r.faces.is_empty()) {
            return self.exc_cancel();
        }
        self.push_pull_picked()
    }

    /// The picked faces are complete: what cannot be pushed is refused before the distance.
    fn push_pull_picked(&mut self) -> Changed {
        if let Err(e) = self.push_pull_inputs() {
            return self.exc_end(format!("PushPull: {e}"), false);
        }
        if let Some(r) = self.exc.as_mut() {
            r.step = Step::Push;
        }
        self.sync();
        quiet()
    }

    /// The picked faces by solid. No OCCT work: the document's own summaries answer.
    fn push_pull_inputs(&self) -> Result<Vec<PushIn>, String> {
        let r = self.exc.as_ref().ok_or("not running")?;
        let a = (self.history.authority.as_ref())
            .ok_or("no document: edits need the native document")?;
        let mut out: Vec<PushIn> = Vec::new();
        for &(id, face) in &r.faces {
            if let Some(p) = out.iter_mut().find(|p| p.id == id) {
                if !p.faces.contains(&face) {
                    p.faces.push(face);
                }
                continue;
            }
            let label = self.label_of(id);
            if let Some(Geometry::Mesh { .. }) = self.geometry_of(id) {
                return Err(format!("{label}: meshes are not implemented yet"));
            }
            let master = (a.doc.object(id))
                .and_then(|o| o.master.as_ref())
                .ok_or_else(|| format!("{label} is not a polysurface with an exact master"))?;
            let volume = volume_of(master)
                .filter(|_| master.summary.get("airtight") == Some(&true.into()))
                .ok_or_else(|| format!("{label} is open: a closed polysurface is needed"))?;
            let (bytes, format) = (a.doc.master_source(id, "PushPull"))
                .map_err(|e| format!("{label}: {}", e.message()))?;
            out.push(PushIn {
                id,
                label,
                bytes,
                format,
                faces: vec![face],
                volume,
            });
        }
        Ok(out)
    }

    /// A click at the distance: how far the point lies in front of the first picked face.
    pub(super) fn push_pull_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(p) = self.snapped(x, y).map(|s| s.point) else {
            return Changed::default();
        };
        let Some(&(id, face)) = self.exc.as_ref().and_then(|r| r.faces.first()) else {
            return Changed::default();
        };
        let plane = match self.geometry_of(id) {
            Some(Geometry::Solid(s)) => crate::exact::face_plane(&s, face),
            _ => Ok(None),
        };
        match plane {
            Ok(Some([o, _, _, n])) => {
                self.push_pull_run((0..3).map(|i| (p[i] - o[i]) * n[i]).sum::<f64>())
            }
            Ok(None) => self.exc_say(
                "PushPull: not implemented yet: only planar faces can be pushed or pulled so far"
                    .into(),
            ),
            Err(e) => self.exc_say(format!("PushPull: {e}")),
        }
    }

    pub(super) fn push_pull_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.push_pull_run(DEFAULT_DISTANCE);
        }
        let (word, value) = match text.split_once('=') {
            Some((o, v)) => (o.trim(), Some(v.trim().to_ascii_lowercase())),
            None => (text, None),
        };
        if word.eq_ignore_ascii_case("BothSides") {
            return match yes_no(value.as_deref(), false) {
                Some(false) => quiet(),
                Some(true) => self.exc_say("PushPull: BothSides=Yes is not implemented yet".into()),
                None => self.exc_say("PushPull: BothSides is Yes or No".into()),
            };
        }
        if word.eq_ignore_ascii_case("DeleteInput") {
            let now = self.exc.as_ref().is_some_and(|r| r.delete_input);
            let Some(v) = yes_no(value.as_deref(), now) else {
                return self.exc_say("PushPull: DeleteInput is Yes or No".into());
            };
            if let Some(r) = self.exc.as_mut() {
                r.delete_input = v;
            }
            self.sync();
            return quiet();
        }
        let number = if word.eq_ignore_ascii_case("Distance") {
            value.as_deref().unwrap_or("")
        } else {
            text
        };
        match number.parse::<f64>() {
            Ok(v) => {
                let side = self.push_pull_cursor_side();
                self.push_pull_run(v * side)
            }
            Err(_) => self.exc_say(format!("PushPull: {text} is not a distance")),
        }
    }

    /// -1 when the cursor is behind the first picked face (the point of its normal line
    /// nearest the cursor's view ray is inside), else 1. `-PushPull`, no cursor, a curved
    /// face or a view along the normal: 1.
    fn push_pull_cursor_side(&self) -> f64 {
        let Some(r) = self.exc.as_ref().filter(|r| !r.dashed) else {
            return 1.0;
        };
        let (Some((x, y)), Some(&(id, face))) = (self.cursor, r.faces.first()) else {
            return 1.0;
        };
        let Some(Geometry::Solid(s)) = self.geometry_of(id) else {
            return 1.0;
        };
        let Ok(Some([o, _, _, n])) = crate::exact::face_plane(&s, face) else {
            return 1.0;
        };
        let (ro, rd) = self.scene.camera().ray(x, y);
        match crate::snap::ray_axis_point(ro, rd, o, n) {
            Some(p) if (0..3).map(|i| (p[i] - o[i]) * n[i]).sum::<f64>() < 0.0 => -1.0,
            _ => 1.0,
        }
    }

    /// The exact work on the worker (inline outside a live session), committed as ONE Undo
    /// record.
    fn push_pull_run(&mut self, distance: f64) -> Changed {
        // Closer than the document can tell apart is no push at all.
        if !distance.is_finite() || distance.abs() < crate::commands::DOCUMENT_TOLERANCE {
            return self.exc_say("PushPull: the distance must not be 0 -- nothing changed".into());
        }
        let inputs = match self.push_pull_inputs() {
            Ok(v) => v,
            Err(e) => return self.exc_end(format!("PushPull: {e}"), false),
        };
        let delete_input = self.exc.as_ref().is_some_and(|r| r.delete_input);
        self.face_edit_spawn(Kind::PushPull, move || {
            push_pull_made(inputs, distance, delete_input)
        })
    }
}

/// The whole exact work (the worker's in a live session).
fn push_pull_made(
    inputs: Vec<PushIn>,
    distance: f64,
    delete_input: bool,
) -> Result<FaceEditMade, String> {
    let mut made = FaceEditMade::default();
    let (mut faces, mut volumes) = (0, Vec::new());
    for p in inputs {
        let named = |e: hd::Error| format!("{}: {}", p.label, e.message());
        let bytes = hd::Document::faces_pushed(&p.bytes, &p.faces, distance, p.format);
        let master = hd::Master::measure(bytes.map_err(named)?.into()).map_err(named)?;
        let after =
            volume_of(&master).ok_or_else(|| format!("{}: the result has no volume", p.label))?;
        let object = hd::Document::prepare_master_object(master, None).map_err(named)?;
        faces += p.faces.len();
        volumes.push(format!("{} to {}", short(p.volume), short(after)));
        if delete_input {
            made.replace.push((p.id, object));
        } else {
            made.add.push((p.id, object));
        }
    }
    made.report = format!(
        "PushPull: {faces} face(s) by {}, volume {}",
        short(distance),
        volumes.join(", ")
    );
    Ok(made)
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::boolean_bg_tests::{counters, doc, wait};
    use super::super::facecmds::tests::{at_z, face_where, last, select, summary};
    use super::super::tests::{app, typed};
    use super::*;
    use crate::app::Key;
    use crate::exact::Source;
    use serde_json::{json, Value};

    type Summary = serde_json::Map<String, Value>;

    fn add(a: &mut App, g: Geometry) -> hd::Id {
        a.ensure_authority().unwrap();
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.sync();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    /// An app with one 10 x 10 x 10 box from the origin.
    fn cube() -> (App, hd::Id) {
        let mut a = app();
        let id = add(&mut a, cube_solid());
        (a, id)
    }

    fn cube_solid() -> Geometry {
        Geometry::Solid(Source::Recipe(
            r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#.into(),
        ))
    }

    fn preselect(a: &mut App, faces: &[(hd::Id, u32)]) {
        a.sel_parts = faces
            .iter()
            .map(|(id, f)| {
                (
                    u128::from_le_bytes(id.0),
                    narwhal_host_select::PartKind::Face,
                    *f,
                )
            })
            .collect();
    }

    fn at_x(s: &Summary, x: f64) -> bool {
        let b = &s["bounds"];
        [0, 3]
            .iter()
            .all(|k| (b[*k].as_f64().unwrap() - x).abs() < 1e-9)
    }

    fn top(a: &App, id: hd::Id) -> u32 {
        face_where(a, id, |s| at_z(s, 10.0))
    }

    fn click(a: &mut App, p: [f64; 3]) {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.click_with(x, y, false, false);
    }

    /// Closed, six planes, and exactly this volume.
    fn check_box(s: &Summary, volume: f64) {
        assert_eq!(s["airtight"], json!(true));
        assert_eq!(s["face_types"], json!({"PLANE": 6}));
        let v = s["volume"].as_f64().unwrap();
        assert!((v - volume).abs() <= 1e-9 * volume, "{v}, not {volume}");
    }

    #[test]
    fn a_box_top_pushed_by_two_is_1200_in_one_undo_step() {
        let (mut a, id) = cube();
        let face = top(&a, id);
        let undos = doc(&a).undo_count();
        typed(&mut a, "PushPull\n");
        assert_eq!(a.prompt(), FACES_PROMPT);
        a.exc_pick_face(id, face + 1);
        typed(&mut a, "\n");
        assert!(a.prompt().starts_with("Distance to push"), "{}", a.prompt());
        typed(&mut a, "2\n");
        assert_eq!(last(&a), "PushPull: 1 face(s) by 2, volume 1000 to 1200");
        check_box(&summary(&a, id), 1200.0);
        let z = summary(&a, id)["bounds"][5].as_f64().unwrap();
        assert!((z - 12.0).abs() < 1e-6, "{z}");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(doc(&a).undo_count(), undos + 1);
        typed(&mut a, "Undo\n");
        check_box(&summary(&a, id), 1000.0);
        assert_eq!(doc(&a).undo_count(), undos);
        typed(&mut a, "Redo\n");
        check_box(&summary(&a, id), 1200.0);
    }

    #[test]
    fn a_pushed_solid_is_saved_and_reopened_exactly() {
        let (mut a, id) = cube();
        let face = top(&a, id);
        preselect(&mut a, &[(id, face)]);
        typed(&mut a, "PushPull\n2\n");
        let dir = std::env::temp_dir().join(format!("nw-push-pull-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["pushed.narwhal", "pushed.3dm"] {
            let path = dir.join(file);
            typed(&mut a, &format!("SaveAs {}\n", path.display()));
            let mut b = app();
            b.request_file(path);
            assert_eq!(b.scene.doc.objects.len(), 1, "{file}: {}", last(&b));
            b.ensure_authority().unwrap();
            let read = hd::Id(b.scene.doc.objects[0].id);
            check_box(&summary(&b, read), 1200.0);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_picked_and_a_preselected_face_give_the_same() {
        let (mut a, id) = cube();
        a.scene.active = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
        typed(&mut a, "PushPull\n");
        click(&mut a, [4.0, 6.0, 10.0]);
        typed(&mut a, "\nDistance=-2.5\n");
        check_box(&summary(&a, id), 750.0);

        let (mut b, id) = cube();
        let face = top(&b, id);
        preselect(&mut b, &[(id, face)]);
        typed(&mut b, "PushPull\n-2.5\n");
        check_box(&summary(&b, id), 750.0);
        assert_eq!(last(&a), last(&b));
        // Enter alone takes the shown default.
        let face = face_where(&b, id, |s| at_z(s, 7.5));
        preselect(&mut b, &[(id, face)]);
        typed(&mut b, "PushPull\n\n");
        check_box(&summary(&b, id), 850.0);
    }

    #[test]
    fn a_clicked_point_gives_the_signed_distance_from_the_face() {
        for (x, volume) in [(13.0, 1300.0), (8.0, 800.0)] {
            let (mut a, id) = cube();
            a.scene.active = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
            let side = face_where(&a, id, |s| at_x(s, 10.0));
            preselect(&mut a, &[(id, side)]);
            typed(&mut a, "PushPull\n");
            click(&mut a, [x, 5.0, 0.0]);
            // The screen point is rounded: compare with the solid's own reach.
            let s = summary(&a, id);
            let v = s["volume"].as_f64().unwrap();
            assert!(
                (v - volume).abs() < 5.0,
                "{v}, not about {volume}: {}",
                last(&a)
            );
            check_box(&s, v);
        }
    }

    /// Reference help: a typed distance goes toward the cursor side of the face;
    /// `-PushPull` takes it along the outward normal whatever the cursor.
    #[test]
    fn a_typed_distance_follows_the_cursor_side() {
        for (cmd, cursor_z, volume) in [
            ("PushPull", 5.0, 800.0),
            ("PushPull", 15.0, 1200.0),
            ("-PushPull", 5.0, 1200.0),
        ] {
            let (mut a, id) = cube();
            a.scene.active = a
                .scene
                .views
                .iter()
                .position(|v| v.name == "Front")
                .unwrap();
            let face = top(&a, id);
            preselect(&mut a, &[(id, face)]);
            typed(&mut a, &format!("{cmd}\n"));
            let (x, y) = crate::snap::project(a.scene.camera(), [5.0, 0.0, cursor_z]).unwrap();
            a.cursor_moved(x, y);
            typed(&mut a, "2\n");
            check_box(&summary(&a, id), volume);
            assert!(
                last(&a).contains(&format!("volume 1000 to {volume}")),
                "{cmd}: {}",
                last(&a)
            );
        }
    }

    #[test]
    fn faces_of_two_solids_move_in_one_undo_step() {
        let (mut a, one) = cube();
        let two = add(&mut a, cube_solid());
        let picks = [(one, top(&a, one)), (two, top(&a, two))];
        let undos = doc(&a).undo_count();
        preselect(&mut a, &picks);
        typed(&mut a, "PushPull\n3\n");
        check_box(&summary(&a, one), 1300.0);
        check_box(&summary(&a, two), 1300.0);
        assert_eq!(doc(&a).undo_count(), undos + 1);
    }

    #[test]
    fn delete_input_no_keeps_the_picked_solid() {
        let (mut a, id) = cube();
        let face = top(&a, id);
        let undos = doc(&a).undo_count();
        preselect(&mut a, &[(id, face)]);
        typed(&mut a, "PushPull\nDeleteInput=No\n");
        assert!(a.prompt().contains("DeleteInput=No"), "{}", a.prompt());
        typed(&mut a, "2\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        check_box(&summary(&a, id), 1000.0);
        let new = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id != id.0)
            .unwrap()
            .id;
        check_box(&summary(&a, hd::Id(new)), 1200.0);
        assert_eq!(doc(&a).undo_count(), undos + 1);
    }

    /// Runs `keys` on the cube's top; the document stays as it was and nothing is recorded.
    fn unchanged(keys: &str) -> App {
        let (mut a, id) = cube();
        let face = top(&a, id);
        let undos = doc(&a).undo_count();
        preselect(&mut a, &[(id, face)]);
        typed(&mut a, keys);
        assert_eq!(a.scene.doc.objects.len(), 1, "{keys:?}");
        check_box(&summary(&a, id), 1000.0);
        assert_eq!(doc(&a).undo_count(), undos, "{keys:?}");
        a
    }

    #[test]
    fn cancel_and_no_distance_change_nothing() {
        let mut a = unchanged("PushPull\n");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "PushPull cancelled");
        assert!(a.exc.is_none());
        let a = unchanged("PushPull\n0\n");
        assert!(last(&a).contains("must not be 0"), "{}", last(&a));
        assert!(a.exc.is_some(), "the prompt repeats");
        let (mut a, _) = cube();
        let undos = doc(&a).undo_count();
        typed(&mut a, "PushPull\n\n");
        assert_eq!(last(&a), "PushPull cancelled");
        assert_eq!(doc(&a).undo_count(), undos);
    }

    #[test]
    fn what_is_not_there_yet_is_refused_by_name() {
        let a = unchanged("PushPull\nBothSides=Yes\n");
        assert_eq!(last(&a), "PushPull: BothSides=Yes is not implemented yet");
        assert!(a.exc.is_some(), "the prompt repeats");
        // Right through the box: nothing would be left.
        let a = unchanged("PushPull\n-10\n");
        assert!(
            last(&a).contains("run into, or right through"),
            "{}",
            last(&a)
        );
        // A cylinder's side is curved.
        let mut a = app();
        let round = r#"{"kind":"cylinder","radius":2,"height":4}"#;
        let id = add(&mut a, Geometry::Solid(Source::Recipe(round.into())));
        let side = face_where(&a, id, |s| s["face_types"]["CYLINDER"] == json!(1));
        let undos = doc(&a).undo_count();
        preselect(&mut a, &[(id, side)]);
        typed(&mut a, "PushPull\n1\n");
        assert!(last(&a).contains("only planar faces"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos);
    }

    #[test]
    fn an_open_polysurface_is_refused_before_the_distance() {
        let (mut a, id) = cube();
        let lid = top(&a, id);
        preselect(&mut a, &[(id, lid)]);
        typed(&mut a, "ExtractSrf\n");
        assert_eq!(summary(&a, id)["airtight"], json!(false));
        let before = summary(&a, id);
        let undos = doc(&a).undo_count();
        let bottom = face_where(&a, id, |s| at_z(s, 0.0));
        preselect(&mut a, &[(id, bottom)]);
        typed(&mut a, "PushPull\n");
        assert!(last(&a).contains("is open"), "{}", last(&a));
        assert!(a.exc.is_none(), "no distance is asked for");
        assert_eq!(summary(&a, id), before);
        assert_eq!(doc(&a).undo_count(), undos);
    }

    #[test]
    fn one_refused_solid_leaves_the_other_unchanged_too() {
        let (mut a, one) = cube();
        let thin = r#"{"kind":"box","dx":10,"dy":10,"dz":1}"#;
        let two = add(&mut a, Geometry::Solid(Source::Recipe(thin.into())));
        let lid = face_where(&a, two, |s| at_z(s, 1.0));
        let picks = [(one, top(&a, one)), (two, lid)];
        let undos = doc(&a).undo_count();
        preselect(&mut a, &picks);
        typed(&mut a, "PushPull\n-2\n");
        check_box(&summary(&a, one), 1000.0);
        check_box(&summary(&a, two), 100.0);
        assert_eq!(doc(&a).undo_count(), undos);
    }

    #[test]
    fn a_live_push_runs_on_the_worker() {
        let run = |background: bool| {
            let (mut a, id) = cube();
            let face = top(&a, id);
            a.background_exact = background;
            preselect(&mut a, &[(id, face)]);
            let before = counters();
            typed(&mut a, "PushPull\n2\n");
            if background {
                assert!(a.exact_job_running());
                assert_eq!(counters(), before, "no OCCT work on the UI thread");
                wait(&mut a);
            }
            (summary(&a, id), last(&a), doc(&a).undo_count())
        };
        assert_eq!(run(true), run(false));
    }

    #[test]
    fn the_command_is_on_the_command_line_the_help_line_and_the_menu() {
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&"PushPull"));
        assert!(crate::app::HOST_DISPATCH_KEYS.contains(&"pushpull"));
        assert!(crate::help_lines::help_line("PushPull").is_some());
        // Its row on Solid > Create and Edit is enabled, and the row's key starts it.
        use narwhal_host_chrome::content::MenuRow;
        fn runs(rows: &[MenuRow]) -> bool {
            rows.iter().any(|r| match r {
                MenuRow::Item {
                    label,
                    command,
                    enabled,
                } => {
                    *enabled && label == "Push/Pull Faces" && command.as_deref() == Some("pushpull")
                }
                MenuRow::Submenu { label, rows, .. } => label == "Create and Edit" && runs(rows),
                _ => false,
            })
        }
        let mut a = app();
        a.enable_chrome().unwrap();
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        assert!(runs(&menus.iter().find(|(n, _)| n == "Solid").unwrap().1));
        let (mut a, id) = cube();
        select(&mut a, id);
        a.run_chrome_command("pushpull");
        assert_eq!(a.prompt(), FACES_PROMPT);
    }

    #[test]
    fn volumes_read_short() {
        assert_eq!(short(1200.0000000000002), "1200");
        assert_eq!(short(0.0), "0");
        assert_eq!(short(-2.5), "-2.5");
        assert_eq!(short(1.0 / 3.0), "0.333333333333");
    }
}
