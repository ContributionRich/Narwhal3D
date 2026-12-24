// SPDX-License-Identifier: GPL-3.0-or-later
//! D13: Save of a `.narwhal` in the background, as today's app (narwhal3d/save_queue.py,
//! MEASURED there: a Save froze the UI for 30-45 s on a user's project, so the app stages
//! on the main thread and writes on a worker):
//!
//! 1. STAGE (main thread): [`hd::Document::narwhal_snapshot`] -- the plan, the shared
//!    masters, the manifest and the preview, as of the current edit state. Later edits
//!    can never leak into the file.
//! 2. WRITE (worker thread): serialise, validate and write the container atomically.
//! 3. FINISH (main thread, from the idle loop): the document is saved AS OF THE STAGED
//!    STATE -- edited meanwhile, it stays modified; Undo back to it reads unmodified. One
//!    Undo history throughout (the save records no step).
//!
//! One save runs at a time; another Save, Open, New and Exit first wait for it
//! ([`App::drain_save`]). A `.3dm` (an interchange copy) is written synchronously, as
//! today's `write_document` export route.
use super::App;
use narwhal_host_document as hd;
use std::path::PathBuf;
use std::thread::JoinHandle;

pub(crate) struct SaveJob {
    handle: JoinHandle<Result<Option<String>, String>>,
    path: PathBuf,
    state: u64,
    contract: hd::NarwhalContract,
    generation: u64,
    note: String,
}

impl App {
    /// Whether a background Save is running.
    pub fn save_busy(&self) -> bool {
        self.save_job.is_some()
    }

    /// Stages the document and starts writing `path` on a worker thread.
    pub(super) fn start_background_save(
        &mut self,
        path: PathBuf,
        note: String,
    ) -> Result<String, String> {
        self.drain_save();
        let a = self.history.authority.as_ref().ok_or("Save: no document")?;
        let hint = |e: &str| format!("Save: {}", crate::authority::save_hint(e, &path));
        let (snapshot, contract) = a.doc.narwhal_snapshot().map_err(|e| hint(e.message()))?;
        let state = a.doc.edit_state();
        let target = path.clone();
        let handle = std::thread::Builder::new()
            .name("narwhal-save".into())
            .spawn(move || snapshot.write(&target).map_err(|e| e.message().to_string()))
            .map_err(|e| hint(&e.to_string()))?;
        self.save_job = Some(SaveJob {
            handle,
            path: path.clone(),
            state,
            contract,
            generation: self.generation,
            note,
        });
        // MEASURED (today's save queue): "Saving <file name>…".
        let shown = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        Ok(format!("Saving {shown}\u{2026}"))
    }

    /// The idle loop's check: finishes a background Save whose write is done (message,
    /// saved state). Returns whether one finished (redraw).
    pub fn save_poll(&mut self) -> bool {
        if !self
            .save_job
            .as_ref()
            .is_some_and(|j| j.handle.is_finished())
        {
            return false;
        }
        self.finish_save();
        true
    }

    /// Waits for a running background Save and finishes it.
    pub fn drain_save(&mut self) {
        if self.save_job.is_some() {
            self.finish_save();
        }
    }

    fn finish_save(&mut self) {
        let job = self.save_job.take().expect("a running save");
        let out = job
            .handle
            .join()
            .unwrap_or_else(|_| Err("the save thread stopped unexpectedly".into()));
        let msg = match out {
            Err(e) => format!("Save: {}", crate::authority::save_hint(&e, &job.path)),
            Ok(preview_error) => {
                let note = preview_error
                    .as_ref()
                    .map_or(job.note, |e| format!(" ({e})"));
                // The same document (Open/New drain first; this is a guard only).
                if job.generation == self.generation {
                    if let Some(a) = self.history.authority.as_mut() {
                        a.doc
                            .narwhal_saved(&job.path, job.state, job.contract, preview_error);
                        a.suggested = None;
                    }
                    self.recent_add(&job.path);
                }
                format!("Saved {}{note}", job.path.display())
            }
        };
        self.hud.cmd.message(msg);
        self.sync();
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use crate::document::{Geometry, NurbsCurve};

    fn scratch(name: &str) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nw-d13-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    fn line(k: usize) -> Geometry {
        let x = k as f64;
        Geometry::Curve(NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![x, 0.0, 0.0, 1.0, x, 5.0, 0.0, 1.0],
            rational: false,
        })
    }

    /// Save returns at once ("Saving ..."); the document is saved when the write is done,
    /// AS OF the staged state: an edit made meanwhile keeps it modified, and Undo back to
    /// the staged state reads unmodified (one Undo history; the save records no step).
    #[test]
    fn save_runs_in_the_background_and_marks_the_staged_state() {
        let mut a = app();
        a.background_saves = true;
        a.history.add(&mut a.scene.doc, line(0)).unwrap();
        let file = scratch("bg.narwhal");
        let undo = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, &format!("Save {}\n", file.display()));
        assert!(last(&a).starts_with("Saving "), "{}", last(&a));
        assert!(a.save_busy());
        assert!(a.is_dirty(), "not saved until the write is done");
        // An edit while the file is being written.
        a.history.add(&mut a.scene.doc, line(1)).unwrap();
        a.drain_save();
        assert!(last(&a).starts_with("Saved "), "{}", last(&a));
        assert!(!a.save_busy());
        assert!(a.is_dirty(), "edited after staging: still modified");
        let d = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(d.path(), Some(file.as_path()));
        assert_eq!(d.undo_count(), undo + 1, "the save records no Undo step");
        typed(&mut a, "Undo\n");
        assert!(!a.is_dirty(), "back at the staged state: unmodified");
        // The file holds the staged state (one object), not the later edit.
        let disk = narwhal_host_document::Document::open_narwhal(&file).unwrap();
        assert_eq!(disk.object_ids().len(), 1);
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    /// The idle poll finishes a done save; Open/New/Exit (guard) and another Save wait
    /// for a running one, so two writes never overlap and the unsaved question is right.
    #[test]
    fn poll_finishes_and_guards_wait_for_a_running_save() {
        let mut a = app();
        a.background_saves = true;
        a.history.add(&mut a.scene.doc, line(0)).unwrap();
        let file = scratch("poll.narwhal");
        typed(&mut a, &format!("Save {}\n", file.display()));
        let t = std::time::Instant::now();
        while !a.save_poll() {
            assert!(t.elapsed().as_secs() < 60, "the save finishes");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(last(&a).starts_with("Saved "), "{}", last(&a));
        assert!(!a.is_dirty());
        assert!(!a.save_poll(), "nothing left to finish");
        // A save in flight, then New: it finishes first, so nothing is unsaved to ask.
        a.history.add(&mut a.scene.doc, line(1)).unwrap();
        typed(&mut a, &format!("Save {}\n", file.display()));
        assert!(a.save_busy());
        typed(&mut a, "New\n");
        assert!(!a.save_busy());
        assert_eq!(
            last(&a),
            crate::app::unsaved::NEW_DONE,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let disk = narwhal_host_document::Document::open_narwhal(&file).unwrap();
        assert_eq!(disk.object_ids().len(), 2);
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    /// A refused save (a folder that disappeared) reports by name and leaves the
    /// document modified.
    #[test]
    fn a_failed_background_save_reports_and_stays_modified() {
        let mut a = app();
        a.background_saves = true;
        a.history.add(&mut a.scene.doc, line(0)).unwrap();
        let file = scratch("gone.narwhal");
        typed(&mut a, &format!("Save {}\n", file.display()));
        a.drain_save();
        assert!(!a.is_dirty());
        a.history.add(&mut a.scene.doc, line(1)).unwrap();
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"").unwrap();
        // the target is now a directory where the file should be renamed: refused
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("blocker")).unwrap();
        typed(&mut a, &format!("Save {}\n", file.display()));
        a.drain_save();
        assert!(last(&a).starts_with("Save: "), "{}", last(&a));
        assert!(a.is_dirty());
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    /// D13 measurement (run by hand: `cargo test --release save_bg -- --ignored
    /// --nocapture`): Open and Save time of a large document, and how long the UI thread
    /// is held by a synchronous vs a background Save.
    #[test]
    #[ignore]
    fn measure_open_and_save_of_a_large_document() {
        use std::time::Instant;
        let n = 20_000;
        let mut a = app();
        // the objects become the document in one step (as a host's first edit does)
        a.history.authority = None;
        for k in 0..n {
            a.scene.doc.objects.push(crate::document::Object {
                id: narwhal_host_document::Id::new_random().0,
                color: [0, 0, 0, 255],
                geometry: line(k),
            });
        }
        a.ensure_authority().unwrap();
        let file = scratch("large.narwhal");
        let t = Instant::now();
        typed(&mut a, &format!("Save {}\n", file.display()));
        let sync_save = t.elapsed();
        assert!(last(&a).starts_with("Saved "), "{}", last(&a));
        let size = std::fs::metadata(&file).unwrap().len();
        a.background_saves = true;
        a.history.add(&mut a.scene.doc, line(n)).unwrap();
        let t = Instant::now();
        typed(&mut a, &format!("Save {}\n", file.display()));
        let held = t.elapsed();
        a.drain_save();
        let total = t.elapsed();
        assert!(last(&a).starts_with("Saved "), "{}", last(&a));
        let mut b = app();
        let t = Instant::now();
        typed(&mut b, &format!("Open {}\n", file.display()));
        let open = t.elapsed();
        assert!(last(&b).starts_with("Opened "), "{}", last(&b));
        let as3dm = file.with_extension("3dm");
        let t = Instant::now();
        typed(&mut b, &format!("Save {}\n", as3dm.display()));
        let save_3dm = t.elapsed();
        let mut c = app();
        let t = Instant::now();
        typed(&mut c, &format!("Open {}\n", as3dm.display()));
        let open_3dm = t.elapsed();
        eprintln!(
            "D13 {n} curves, {size} B .narwhal: sync Save {sync_save:?}; background Save \
             holds the UI {held:?} of {total:?}; Open .narwhal {open:?}; Save .3dm \
             {save_3dm:?}; Open .3dm {open_3dm:?}"
        );
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }
}
