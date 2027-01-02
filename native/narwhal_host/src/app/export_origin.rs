// SPDX-License-Identifier: GPL-3.0-or-later
//! ExportWithOrigin: `Export` with a picked base point as the origin of the written file and
//! the construction plane's axes as its X, Y and Z (the frame is #968's `export_with_origin`).
//! The objects are moved exactly inside a document transaction that is always taken back, and
//! `Export`'s own writers write them: the same formats, options and refusals, the document,
//! its Undo steps and its unsaved mark unchanged.
//!
//! OURS: the prompt texts; a 2-D page (PDF, AI, SVG, CDR) is as large as the drawing and has
//! no origin, so it shows the objects looking straight down on the construction plane, which
//! is what the Top view of the moved objects shows.
use super::file_dialogs::FileRequest;
use super::nzcmds::user_path;
use super::{iges_export, App, Chosen};
use crate::tess::P3;
use narwhal_command_core::protocol::{OptionKind, OptionSpec, Value};
use narwhal_host_document as hd;
use narwhal_pure_core::export_with_origin::{CPlaneOrientation, OriginFrameTransform};
use std::path::{Path, PathBuf};

pub(super) const NAME: &str = "ExportWithOrigin";
pub(super) const POINT_PROMPT: &str = "Base point, the origin of the exported file:";
pub(super) const FILE_PROMPT: &str = "Export file name, or Enter to choose:";
const CDR: &str = "CDRVersion";

/// `Export`'s one option, shown at the file prompt.
pub(super) fn option_specs() -> Vec<OptionSpec> {
    vec![OptionSpec {
        name: CDR.into(),
        kind: OptionKind::Enum(vec!["15".into(), "17".into()]),
        default: Some(Value::Text("15".into())),
    }]
}

pub(super) fn cdr_version(value: Option<&Value>) -> String {
    match value {
        Some(Value::Text(v)) => v.clone(),
        _ => "15".into(),
    }
}

fn has_ext(path: &Path, of: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| of.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

impl App {
    /// Enter at the file prompt: `Export`'s chooser (`None`: cancelled).
    pub(super) fn export_origin_choose(&mut self) -> Result<Option<PathBuf>, String> {
        if !self.dialogs {
            return Err("type the file name".into());
        }
        let export = self
            .command_request("export")
            .expect("Export has a chooser");
        let request = FileRequest {
            title: "Export With Origin".into(),
            ..export
        };
        match self.choose_full(request) {
            Chosen::Path(p) => Ok(Some(p)),
            Chosen::Cancelled => Ok(None),
            Chosen::Unavailable => Err("type the file name".into()),
        }
    }

    pub(super) fn export_origin_typed(
        &mut self,
        base: P3,
        text: &str,
        cdr: &str,
    ) -> Result<String, String> {
        self.export_origin_write(base, &user_path(text), cdr)
    }

    /// Writes the selected objects with `base` at the file's 0,0,0.
    pub(super) fn export_origin_write(
        &mut self,
        base: P3,
        path: &Path,
        cdr: &str,
    ) -> Result<String, String> {
        let ids: Vec<hd::Id> = (self.scene.selected.iter())
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| hd::Id(o.id))
            .collect();
        if ids.is_empty() {
            return Err("select objects first".into());
        }
        let [origin, x_axis, y_axis, z_axis] = self.scene.camera().cplane;
        let frame = OriginFrameTransform::build(
            base,
            CPlaneOrientation {
                origin,
                x_axis,
                y_axis,
                z_axis,
            },
        )
        .map_err(|e| format!("the construction plane cannot be used ({e:?})"))?;
        if has_ext(path, &["svg", "pdf", "ai", "cdr"]) {
            // The page finds its view by name, and two panes can have the same one.
            let active = self.scene.views[self.scene.active].name.clone();
            let down =
                super::viewport_cmds::frame_rotation(frame.x_axis, frame.y_axis, frame.z_axis);
            let was: Vec<[f64; 4]> = self.scene.views.iter().map(|v| v.camera.rotation).collect();
            for v in self.scene.views.iter_mut().filter(|v| v.name == active) {
                v.camera.rotation = down;
            }
            let said = self.export_2d(path, cdr);
            for (v, rotation) in self.scene.views.iter_mut().zip(was) {
                v.camera.rotation = rotation;
            }
            return said.map(|m| format!("{m}. Seen looking down on the construction plane"));
        }
        let iges = self.iges.clone();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let said = a.with_moved(&ids, &frame.matrix, |doc| {
            if iges_export::is_iges(path) {
                return doc
                    .export_iges(&ids, path, &iges)
                    .map_err(|e| e.message().to_string());
            }
            let said = crate::authority::export_from(doc, &ids, path)?;
            Ok(said.unwrap_or_else(|| {
                format!("Exported {} object(s) to {}", ids.len(), path.display())
            }))
        })?;
        let shown = base
            .map(narwhal_pure_core::coords_message::py_format_g)
            .join(",");
        Ok(format!("{said}. The file's origin is {shown}"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::file_dialogs::tests::{chooser_app, scratch};
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::app::Key;
    use crate::document::Geometry;

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn linked() -> bool {
        let required = std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_some();
        assert!(hd::geometry_core_available() || !required);
        hd::geometry_core_available()
    }

    type State = (usize, bool, u64, Vec<u32>, Vec<std::sync::Arc<[u8]>>);

    /// Everything of the document an export must leave alone.
    fn state(a: &App) -> State {
        let d = doc(a);
        let bytes = d.objects().map(|o| d.geometry_archive(o.id).unwrap());
        (
            d.undo_count(),
            d.is_modified(),
            d.edit_state(),
            a.scene.selected.clone(),
            bytes.collect(),
        )
    }

    /// The construction plane turned a quarter about Z, its origin elsewhere.
    fn turned(a: &mut App) {
        a.scene.camera_mut().cplane = [
            [10.0, 20.0, 0.0],
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
    }

    /// The corner points of what `file` holds, read into a new document.
    fn read_back(file: &Path) -> Vec<P3> {
        let mut b = app();
        typed(&mut b, &format!("Import {}\n", file.display()));
        let mut out = Vec::new();
        for o in &b.scene.doc.objects {
            match &o.geometry {
                Geometry::Point(p) => out.push(*p),
                Geometry::Curve(c) => {
                    let n = c.cvs.len() / c.cvs.len().min(4);
                    let p = |i: usize| [0, 1, 2].map(|k| c.cvs[4 * i + k] / c.cvs[4 * i + 3]);
                    out.extend([p(0), p(n - 1)]);
                }
                Geometry::Mesh { vertices, .. } => out.extend(vertices.iter().copied()),
                g => panic!("{}: {g:?}", file.display()),
            }
        }
        assert!(!out.is_empty(), "{}: {}", file.display(), last(&b));
        out
    }

    fn bounds(p: &[P3]) -> [P3; 2] {
        let of =
            |f: fn(f64, f64) -> f64| [0, 1, 2].map(|k| p.iter().map(|q| q[k]).reduce(f).unwrap());
        [of(f64::min), of(f64::max)]
    }

    fn near(a: [P3; 2], b: [P3; 2], what: &str) {
        let ok = (0..2).all(|i| (0..3).all(|k| (a[i][k] - b[i][k]).abs() < 1e-6));
        assert!(ok, "{what}: {a:?}, not {b:?}");
    }

    #[test]
    fn it_is_in_the_tables_and_enabled_on_the_file_menu() {
        use narwhal_host_chrome::content::MenuRow;
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
        assert!(crate::help_lines::help_line(NAME).is_some());
        let mut a = app();
        a.enable_chrome().unwrap();
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let (_, rows) = menus
            .iter()
            .find(|(n, _)| n.trim_start_matches('&') == "File")
            .unwrap();
        let found: Vec<_> = (rows.iter())
            .filter_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    label,
                    ..
                } if c == "exportwithorigin" => Some((*enabled, label.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(found, [(true, "Export with Origin...".to_string())]);
    }

    /// Line (-15,23,1) to (-15,28,1), base point typed as 1,2 on the turned plane, which is
    /// (8,21,0): in the plane's directions the ends are (2,23,1) and (7,23,1).
    #[test]
    fn the_base_point_is_the_origin_and_the_plane_gives_the_axes() {
        let d = scratch("origin");
        let mut a = app();
        typed(&mut a, "Line\n-15,23,1\n-15,28,1\nPoint\n8,21,0\nSelAll\n");
        turned(&mut a);
        typed(&mut a, "Undo\nRedo\nSelAll\n");
        let before = state(&a);
        for name in ["a.3dm", "a.dxf"] {
            // DXF takes curves only: the line alone.
            let (n, low) = match name {
                "a.dxf" => (1, [2.0, 23.0, 1.0]),
                _ => (2, [0.0; 3]),
            };
            a.scene.selected = (0..n).collect();
            let file = d.join(name);
            typed(&mut a, "ExportWithOrigin\n");
            assert_eq!(a.prompt(), POINT_PROMPT);
            typed(&mut a, "1,2\n");
            assert_eq!(
                a.prompt(),
                "Export file name, or Enter to choose ( CDRVersion=15 ):"
            );
            typed(&mut a, &format!("{}\n", file.display()));
            assert!(last(&a).starts_with("Exported "), "{}", last(&a));
            assert!(
                last(&a).ends_with(". The file's origin is 8,21,0"),
                "{}",
                last(&a)
            );
            near(bounds(&read_back(&file)), [low, [7.0, 23.0, 1.0]], name);
            let ends = read_back(&file);
            assert!(ends
                .iter()
                .any(|p| (p[0] - 2.0).abs() < 1e-6 && (p[1] - 23.0).abs() < 1e-6));
        }
        a.scene.selected = vec![0, 1];
        assert_eq!(state(&a), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A mesh box 2 x 3 x 4 from (5,5,5), base (5,5,5): STL and OBJ start at 0,0,0.
    #[test]
    fn meshes_are_written_from_the_base_point() {
        let d = scratch("origin-mesh");
        let mut a = app();
        typed(&mut a, "MeshBox\n5,5,5\n7,8,5\n4\n1\n1\n1\nSelAll\n");
        let before = state(&a);
        for name in ["m.stl", "m.obj", "m.3dm"] {
            let file = d.join(name);
            typed(
                &mut a,
                &format!("ExportWithOrigin\n5,5,5\n{}\n", file.display()),
            );
            near(
                bounds(&read_back(&file)),
                [[0.0; 3], [2.0, 3.0, 4.0]],
                &format!("{name}: {}", last(&a)),
            );
        }
        // STEP refuses a mesh by name, as Export does, and everything stays.
        let file = d.join("m.step");
        typed(&mut a, &format!("Export {}\n", file.display()));
        let export = last(&a).to_string();
        assert!(export.contains("is a mesh"), "{export}");
        typed(
            &mut a,
            &format!("ExportWithOrigin\n5,5,5\n{}\n", file.display()),
        );
        let reason = export.trim_start_matches("Export: ");
        assert_eq!(last(&a), format!("ExportWithOrigin: {reason}"));
        typed(
            &mut a,
            &format!("ExportWithOrigin\n5,5,5\n{}\n", d.join("m.xyz").display()),
        );
        assert!(last(&a).contains("is not implemented yet"), "{}", last(&a));
        assert!(!file.exists());
        assert_eq!(state(&a), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The corners of the one box in a STEP file: its VERTEX_POINTs.
    fn step_corners(file: &Path) -> Vec<P3> {
        let text = std::fs::read_to_string(file).unwrap();
        let text: String = text.split_whitespace().collect();
        let of = |id: &str| {
            let at = format!(";{id}=CARTESIAN_POINT('',(");
            let from = &text[text.find(&at).unwrap() + at.len()..];
            let v: Vec<f64> = (from[..from.find(')').unwrap()].split(','))
                .map(|n| n.parse().unwrap())
                .collect();
            [v[0], v[1], v[2]]
        };
        let out: Vec<P3> = (text.split("VERTEX_POINT('',").skip(1))
            .map(|v| of(&v[..v.find(')').unwrap()]))
            .collect();
        assert_eq!(out.len(), 8);
        out
    }

    /// The corners of the one box in an IGES file: its vertex list (type 502).
    fn iges_corners(file: &Path) -> Vec<P3> {
        let text = std::fs::read_to_string(file).unwrap();
        let data: String = (text.lines())
            .filter(|l| l.as_bytes().get(72) == Some(&b'P'))
            .map(|l| l[..64].trim_end())
            .collect();
        let list = data.split(';').find(|e| e.starts_with("502,"));
        let v: Vec<f64> = (list.expect("vertices").split(',').skip(2))
            .filter_map(|n| n.trim().replace('D', "E").parse().ok())
            .collect();
        v.chunks_exact(3)
            .take(8)
            .map(|c| [c[0], c[1], c[2]])
            .collect()
    }

    /// An exact box 4 x 2 x 3 from (1,1,1) on the turned plane, as STEP and IGES.
    #[test]
    fn solids_are_written_exactly_from_the_base_point() {
        if !linked() {
            return;
        }
        let d = scratch("origin-solid");
        let mut a = app();
        typed(&mut a, "Box\n1,1,1\n5,3,1\n3\nSelAll\n");
        turned(&mut a);
        let before = state(&a);
        // World (1,1,1) on the plane: x' = 1 - 20, y' = -(1 - 10), z' = 1.
        for name in ["s.step", "s.igs", "s.3dm"] {
            let file = d.join(name);
            typed(
                &mut a,
                &format!("ExportWithOrigin\n-19,9,1\n{}\n", file.display()),
            );
            assert!(
                last(&a).ends_with("origin is 1,1,1"),
                "{name}: {}",
                last(&a)
            );
        }
        assert_eq!(state(&a), before);
        let want = [[0.0, -4.0, 0.0], [2.0, 0.0, 3.0]];
        near(bounds(&step_corners(&d.join("s.step"))), want, "STEP");
        near(bounds(&iges_corners(&d.join("s.igs"))), want, "IGES");
        // The .3dm file's solid is exact too: read in again, it goes out as IGES.
        let mut b = app();
        typed(
            &mut b,
            &format!("Import {}\nSelAll\n", d.join("s.3dm").display()),
        );
        typed(&mut b, &format!("Export {}\n", d.join("t.igs").display()));
        near(bounds(&iges_corners(&d.join("t.igs"))), want, "3DM");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_page_looks_straight_down_on_the_construction_plane() {
        let d = scratch("origin-page");
        let mut a = app();
        typed(
            &mut a,
            "SetView World Top\nRectangle\n1,1,0\n5,3,0\nSelAll\n",
        );
        let svg = |a: &mut App, line: &str, name: &str| {
            let file = d.join(name);
            typed(a, &format!("{line}{}\n", file.display()));
            let said = last(a).to_string();
            (said, std::fs::read(&file).unwrap_or_default())
        };
        let (said, plain) = svg(&mut a, "Export ", "p.svg");
        assert!(said.contains("(4.00 x 2.00 mm)"), "{said}");
        let (said, same) = svg(&mut a, "ExportWithOrigin\n1,1,0\n", "p.svg");
        assert!(
            said.ends_with(". Seen looking down on the construction plane"),
            "{said}"
        );
        assert!(
            !plain.is_empty() && same == plain,
            "the plane is the Top view's own"
        );
        let (c, h) = (0.75f64.sqrt(), 0.5);
        a.scene.camera_mut().cplane = [[9.0; 3], [c, h, 0.0], [-h, c, 0.0], [0.0, 0.0, 1.0]];
        let cameras = |a: &App| -> Vec<[f64; 4]> {
            a.scene.views.iter().map(|v| v.camera.rotation).collect()
        };
        let camera = cameras(&a);
        let before = state(&a);
        let (said, _) = svg(&mut a, "ExportWithOrigin\n0,0\n", "q.svg");
        // 4 cos 30 + 2 sin 30 by 4 sin 30 + 2 cos 30.
        assert!(said.contains("(4.46 x 3.73 mm)"), "{said}");
        let (said, _) = svg(&mut a, "ExportWithOrigin\n0,0\nCDRVersion=17\n", "q.cdr");
        assert!(said.contains("CorelDRAW v17"), "{said}");
        assert_eq!(cameras(&a), camera);
        assert_eq!(state(&a), before);
        // A refusal puts the view back too.
        a.scene.camera_mut().parallel = false;
        let (said, _) = svg(&mut a, "ExportWithOrigin\n0,0\n", "r.pdf");
        assert!(said.contains("PERSPECTIVE"), "{said}");
        assert_eq!(cameras(&a), camera);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_click_gives_the_base_point_and_enter_opens_the_chooser() {
        let d = scratch("origin-click");
        let file = d.join("c.3dm");
        let (mut a, asked) = chooser_app(vec![Some(file.clone()), None]);
        typed(&mut a, "Line\n3,2,0\n9,2,0\nSelNone\n");
        typed(&mut a, "ExportWithOrigin\n");
        assert_eq!(a.prompt(), "Select objects to export:");
        typed(&mut a, "SelAll\n");
        a.key(Key::Esc, 0, "");
        typed(&mut a, "SelAll\nExportWithOrigin\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [3.0, 2.0, 0.0]).unwrap();
        let _ = a.nzc_click(x, y);
        assert!(a.prompt().starts_with("Export file name"), "{}", a.prompt());
        typed(&mut a, "\n");
        near(
            bounds(&read_back(&file)),
            [[0.0; 3], [6.0, 0.0, 0.0]],
            "click",
        );
        typed(&mut a, "ExportWithOrigin\n0,0,0\n\n");
        assert_eq!(last(&a), "ExportWithOrigin cancelled");
        typed(&mut a, "ExportWithOrigin\n0,0,0\n");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "ExportWithOrigin cancelled");
        let r = asked.borrow();
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].title.as_str(), r[0].open),
            ("Export With Origin", false)
        );
        assert_eq!(r[0].filters, super::super::file_dialogs::export_filters());
        assert_eq!(r[0].file_name.as_deref(), Some("Untitled.3dm"));
        drop(r);
        // Enter at the point prompt opens nothing.
        typed(&mut a, "ExportWithOrigin\n\n");
        assert_eq!(asked.borrow().len(), 2);
        a.key(Key::Esc, 0, "");
        // A run without dialogs never opens one, and an empty selection writes nothing.
        a.dialogs = false;
        typed(&mut a, "ExportWithOrigin\n0,0,0\n\n");
        assert_eq!(last(&a), "ExportWithOrigin: type the file name");
        assert_eq!(asked.borrow().len(), 2);
        a.key(Key::Esc, 0, "");
        a.scene.selected.clear();
        let said = a.export_origin_write([0.0; 3], &d.join("none.3dm"), "15");
        assert_eq!(said.unwrap_err(), "select objects first");
        // Without a chooser the prompt stays.
        let mut b = app();
        typed(&mut b, "Point\n1,1,1\nSelAll\nExportWithOrigin\n0,0,0\n\n");
        assert_eq!(last(&b), "ExportWithOrigin: type the file name");
        assert!(b.prompt().starts_with("Export file name"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
