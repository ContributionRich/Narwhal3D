// SPDX-License-Identifier: GPL-3.0-or-later
use super::{App, Changed};
use crate::file_entry::{classify, Kind};
use std::path::PathBuf;
impl App {
    /// The actual winit drop event goes through precisely the same typed entry API.
    pub fn file_event(&mut self, event: &winit::event::WindowEvent) -> Option<Changed> {
        match event {
            winit::event::WindowEvent::DroppedFile(path) => Some(self.request_file(path.clone())),
            _ => None,
        }
    }

    /// An external path is data, never command text. A pending save question must
    /// retain its original action/path when another drop or instance arrives.
    pub fn file_entry_busy(&self) -> bool {
        self.doc_prompt.is_some()
            || self.loading.is_some()
            || self.dialog_purpose.is_some()
            || self.runner.active_name().is_some()
    }
    pub fn request_file(&mut self, path: PathBuf) -> Changed {
        let result = if self.file_entry_busy() {
            Err("Open: finish or cancel the current command or save question first".into())
        } else {
            match classify(&path) {
                Ok(Kind::Open) => self.guard(super::unsaved::Replace::Open(Some(path))),
                Ok(Kind::Import) => self.exchange("import", Some(path)),
                Err(e) => Err(e),
            }
        };
        match result {
            Ok(s) | Err(s) if !s.is_empty() => self.hud.cmd.message(s),
            _ => {}
        }
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            geometry: true,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, last, typed};
    use crate::document::Geometry;
    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nw-entry-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    #[test]
    fn b6_open_spaces_unicode_missing_and_unsupported() {
        let d = scratch("paths");
        let file = d.join("曲面 space é.3dm");
        let mut source = app();
        typed(&mut source, "Point\n1,2,3\n");
        source.save_file(Some(file.clone()), false).unwrap();
        let mut a = app();
        a.file_event(&winit::event::WindowEvent::DroppedFile(file))
            .expect("drop dispatched");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Point([1.0, 2.0, 3.0])
        ));
        assert!(!a.is_dirty());
        let mut empty = app();
        empty.request_file(d.join("missing file.3dm"));
        assert!(empty.scene.doc.objects.is_empty());
        assert!(!last(&empty).is_empty());
        a.file_event(&winit::event::WindowEvent::DroppedFile(d.join("bad.exe")))
            .expect("drop dispatched");
        assert!(last(&a).contains("unsupported file type"));
        assert_eq!(a.scene.doc.objects.len(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn b6_drop_cancel_preserves_dirty_document_and_original_target() {
        let d = scratch("cancel");
        let file = d.join("target.3dm");
        let mut source = app();
        typed(&mut source, "Point\n9,8,7\n");
        source.save_file(Some(file.clone()), false).unwrap();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,4,0\n");
        let before = a.scene.doc.objects.clone();
        let generation = a.generation;
        a.file_event(&winit::event::WindowEvent::DroppedFile(file.clone()))
            .expect("drop dispatched");
        assert!(a.file_entry_busy());
        assert!(last(&a).starts_with("Save changes"));
        a.request_file(d.join("different.3dm"));
        typed(&mut a, "Cancel\n");
        assert_eq!(a.scene.doc.objects, before);
        assert_eq!(a.generation, generation);
        assert!(a.is_dirty());
        a.file_event(&winit::event::WindowEvent::DroppedFile(file))
            .expect("drop dispatched");
        typed(&mut a, "No\n");
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Point([9.0, 8.0, 7.0])
        ));
        assert!(!a.is_dirty());
        std::fs::remove_dir_all(d).unwrap();
    }
    #[cfg(feature = "exact")]
    #[test]
    fn b6_step_drop_imports_exact_solid_one_undo() {
        let d = scratch("step");
        let step = d.join("圆 柱.step");
        let mut source = app();
        source
            .history
            .add(
                &mut source.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"cylinder","radius":2,"height":4}"#.into(),
                )),
            )
            .unwrap();
        source.scene.rebuild();
        source.scene.selected = vec![0];
        source.exchange("export", Some(step.clone())).unwrap();
        let mut a = app();
        a.file_event(&winit::event::WindowEvent::DroppedFile(step))
            .expect("drop dispatched");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        let authority = a.history.authority.as_ref().unwrap();
        let ids = authority.doc.object_ids();
        let o = authority.doc.object(ids[0]).unwrap();
        let m = o.master.as_ref().expect("exact master required");
        assert_eq!(
            m.summary["face_types"],
            serde_json::json!({"PLANE":2,"CYLINDER":1})
        );
        assert_eq!(m.summary["airtight"], serde_json::Value::Bool(true));
        let volume = m.summary["volume"].as_f64().unwrap();
        assert!((volume - std::f64::consts::PI * 16.0).abs() < 1e-9);
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }
}
