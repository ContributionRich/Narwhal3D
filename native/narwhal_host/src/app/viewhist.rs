// SPDX-License-Identifier: GPL-3.0-or-later
//! View commands that are not document edits: SynchronizeViews (#1402), UndoView /
//! RedoView (#1399) and ViewCaptureToClipboard (#1401). None of them touches the
//! document or its Undo history.
//!
//! * `SynchronizeViews` -- every other PARALLEL view takes the active view's target
//!   point and world units per pixel (so views of different pixel sizes show the same
//!   scale, not the same width; OURS); its rotation, pixel rectangle and CPlane stay.
//!   Perspective views are never changed. With one viewport showing (or a maximized
//!   one) nothing changes; a perspective active view changes nothing either (OURS).
//! * `UndoView` / `RedoView` -- a bounded per-view history of camera poses (target,
//!   rotation, distance, projection). OURS: a view change is recorded when the NEXT
//!   operation starts (a command, a key, a press, a navigation press or a wheel burst),
//!   so a whole drag or a burst of wheel notches is one entry. Restoring keeps the
//!   current pixel rectangle and CPlane. A new change clears the redo side; Open/New or
//!   a change of the viewport layout starts a fresh history. Home / End run them on an
//!   idle, empty command line.
//! * `ViewCaptureToClipboard [Width=<pixels>] [Height=<pixels>]` -- the active view is
//!   rendered like ViewCaptureToFile and the RGBA image goes to the system clipboard
//!   (arboard); without one the command says so.
use super::{App, Changed};
use crate::camera::Camera;
use std::time::{Duration, Instant};

/// OURS: the history depth per view.
const DEPTH: usize = 64;
/// OURS: wheel notches closer together than this are one view change.
const WHEEL_BURST: Duration = Duration::from_millis(600);

#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    names_all().to_vec()
}

/// The part of a camera the view history restores.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    target: [f64; 3],
    rotation: [f64; 4],
    distance: f64,
    parallel: bool,
    /// The lens (PerspectiveAngle, #1494).
    lens: f64,
}

impl Pose {
    fn of(c: &Camera) -> Self {
        Self {
            target: c.target,
            rotation: c.rotation,
            distance: c.distance,
            parallel: c.parallel,
            lens: c.lens,
        }
    }

    fn apply(self, c: &mut Camera) {
        c.target = self.target;
        c.rotation = self.rotation;
        c.distance = self.distance;
        c.parallel = self.parallel;
        c.lens = self.lens;
    }
}

#[derive(Clone, Debug, Default)]
struct Track {
    settled: Option<Pose>,
    undo: Vec<Pose>,
    redo: Vec<Pose>,
}

/// Every view's camera history (UndoView / RedoView).
#[derive(Clone, Debug, Default)]
pub(super) struct ViewHistory {
    tracks: Vec<Track>,
    generation: u64,
    last_wheel: Option<Instant>,
}

/// A view as it was, with its history, for a command that gives the view back.
#[derive(Clone, Debug)]
pub(super) struct ViewMark {
    /// The pane ([`crate::View::id`]) and the document generation.
    id: u64,
    generation: u64,
    pose: Pose,
    track: Option<Track>,
}

/// Whether two cameras show the same view (their pixel rectangles and CPlanes aside).
pub(super) fn same_view(a: &Camera, b: &Camera) -> bool {
    Pose::of(a) == Pose::of(b)
}

fn view_changed() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// Records each view's camera change since the last call as one history entry.
    pub(super) fn settle_views(&mut self) {
        let h = &mut self.view_hist;
        h.last_wheel = None;
        let views = &self.scene.views;
        if h.generation != self.generation || h.tracks.len() != views.len() {
            h.generation = self.generation;
            h.tracks = views
                .iter()
                .map(|v| Track {
                    settled: Some(Pose::of(&v.camera)),
                    ..Default::default()
                })
                .collect();
            return;
        }
        for (t, v) in h.tracks.iter_mut().zip(views) {
            let now = Pose::of(&v.camera);
            match t.settled {
                Some(was) if was != now => {
                    t.undo.push(was);
                    if t.undo.len() > DEPTH {
                        t.undo.remove(0);
                    }
                    t.redo.clear();
                    t.settled = Some(now);
                }
                None => t.settled = Some(now),
                _ => {}
            }
        }
    }

    /// View `k` as it is now, for [`App::view_return`].
    pub(super) fn view_mark(&self, k: usize) -> ViewMark {
        ViewMark {
            id: self.scene.views[k].id,
            generation: self.generation,
            pose: Pose::of(&self.scene.views[k].camera),
            track: self.view_hist.tracks.get(k).cloned(),
        }
    }

    /// The marked view, unless it was closed or another document is open.
    pub(super) fn view_of_mark(&self, m: &ViewMark) -> Option<&crate::View> {
        (m.generation == self.generation)
            .then(|| self.scene.views.iter().find(|v| v.id == m.id))
            .flatten()
    }

    /// The marked view goes back; what happened to it in between is in no history.
    pub(super) fn view_return(&mut self, m: &ViewMark) {
        if self.view_of_mark(m).is_none() {
            return;
        }
        let Some(k) = self.scene.views.iter().position(|v| v.id == m.id) else {
            return;
        };
        m.pose.apply(&mut self.scene.views[k].camera);
        let same_panes = self.view_hist.tracks.len() == self.scene.views.len();
        if let (Some(t), Some(was), true) = (
            self.view_hist.tracks.get_mut(k),
            m.track.clone(),
            same_panes,
        ) {
            *t = was;
        }
    }

    /// A wheel notch: settles first unless it continues a burst.
    pub(super) fn settle_views_for_wheel(&mut self) {
        let now = Instant::now();
        let burst = self
            .view_hist
            .last_wheel
            .is_some_and(|t| now.duration_since(t) < WHEEL_BURST);
        if !burst {
            self.settle_views();
        }
        self.view_hist.last_wheel = Some(now);
    }

    /// SynchronizeViews / UndoView / RedoView / ViewCaptureToClipboard typed.
    pub(super) fn viewhist_command(&mut self, line: &str) -> Option<Changed> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let word = word.trim_start_matches(['_', '-', '!', '\'']);
        let name = names_all()
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let msg = match name {
            "SynchronizeViews" => Some(self.synchronize_views()),
            "UndoView" => Some(self.step_view(false)),
            "RedoView" => Some(self.step_view(true)),
            _ => match super::picture::Capture::parse_clipboard(rest) {
                Ok(c) => self.request_capture(c).err(),
                Err(e) => Some(e),
            },
        };
        if let Some(m) = msg {
            self.hud.cmd.message(m);
        }
        self.sync();
        Some(view_changed())
    }

    fn synchronize_views(&mut self) -> String {
        let s = &mut self.scene;
        if s.maximized || s.views.len() < 2 {
            return "SynchronizeViews: only one viewport is showing; nothing to synchronize".into();
        }
        let active = s.views[s.active].camera;
        if !active.parallel {
            return "SynchronizeViews: the active view is a perspective view; views unchanged"
                .into();
        }
        let ppu = active.pixels_per_unit();
        let mut n = 0;
        for (k, v) in s.views.iter_mut().enumerate() {
            if k == s.active || !v.camera.parallel {
                continue;
            }
            v.camera.target = active.target;
            v.camera.distance *= v.camera.pixels_per_unit() / ppu;
            n += 1;
        }
        if n == 0 {
            return "SynchronizeViews: no other parallel views".into();
        }
        format!("Synchronized {n} view(s) to the active view")
    }

    fn step_view(&mut self, redo: bool) -> String {
        self.settle_views();
        let k = self.scene.active;
        let Some(t) = self.view_hist.tracks.get_mut(k) else {
            return "UndoView: no view history".into();
        };
        let (from, to) = if redo {
            (&mut t.redo, &mut t.undo)
        } else {
            (&mut t.undo, &mut t.redo)
        };
        let Some(pose) = from.pop() else {
            return if redo {
                "RedoView: no view changes to redo".into()
            } else {
                "UndoView: no view changes to undo".into()
            };
        };
        if let Some(cur) = t.settled {
            to.push(cur);
        }
        t.settled = Some(pose);
        pose.apply(&mut self.scene.views[k].camera);
        if redo {
            "Redid a view change".into()
        } else {
            "Undid a view change".into()
        }
    }
}

fn names_all() -> [&'static str; 4] {
    [
        "SynchronizeViews",
        "UndoView",
        "RedoView",
        "ViewCaptureToClipboard",
    ]
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;
    use crate::buttons::{Button, Buttons};
    use narwhal_host_chrome::PointerButton;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn pane(a: &App, name: &str) -> (usize, (f64, f64)) {
        let k = a
            .scene
            .views
            .iter()
            .position(|v| v.name == name)
            .expect("pane");
        let c = &a.scene.views[k].camera;
        (k, (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0))
    }

    /// The document's Undo state: next undo / redo names and the object count.
    fn doc_state(a: &App) -> (Option<String>, Option<String>, usize) {
        (
            a.history.next_step_name(false),
            a.history.next_step_name(true),
            a.scene.doc.objects.len(),
        )
    }

    /// A right-button drag of `steps` motion events in the pane at `from`.
    fn rmb_drag(a: &mut App, from: (f64, f64), steps: usize) {
        let mut b = Buttons::default();
        assert!(a.nav_press(from.0, from.1, PointerButton::Right).is_none());
        b.press(Button::Right, from.0, from.1, 0.0);
        for k in 1..=steps {
            let (x, y) = (from.0 + k as f64 * 0.7, from.1 + k as f64 * 0.3);
            for (btn, dx, dy) in b.motion(x, y) {
                a.nav_drag(btn, dx, dy, 0);
            }
        }
        b.release(Button::Right, 10.0);
    }

    #[test]
    fn every_command_is_host_run_and_not_refused() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&n.to_lowercase().as_str()),
                "{n}"
            );
            assert!(crate::commands::refusal(&n.to_lowercase()).is_none(), "{n}");
            assert!(crate::help_lines::help_line(n).is_some(), "{n}");
        }
    }

    #[test]
    fn synchronize_views_matches_target_and_scale_of_parallel_views() {
        let mut a = four_views();
        let (top, _) = pane(&a, "Top");
        let (front, _) = pane(&a, "Front");
        let (persp, _) = pane(&a, "Perspective");
        a.scene.active = top;
        a.scene.views[top].camera.target = [3.0, 4.0, 5.0];
        a.scene.views[top].camera.distance *= 0.37;
        // Unequal pixel sizes: the units per pixel match, not the visible width.
        a.scene.views[front].camera.width *= 0.6;
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        let doc = doc_state(&a);
        typed(&mut a, "SynchronizeViews\n");
        assert!(
            last(&a).starts_with("Synchronized 2 view(s)"),
            "{}",
            last(&a)
        );
        let upp = a.scene.views[top].camera.units_per_pixel_at(1.0);
        for (k, v) in a.scene.views.iter().enumerate() {
            let c = &v.camera;
            assert_eq!(c.rotation, before[k].rotation, "{}", v.name);
            assert_eq!(
                (c.width, c.height, c.cplane),
                (before[k].width, before[k].height, before[k].cplane)
            );
            if k == persp {
                assert_eq!(Pose::of(c), Pose::of(&before[k]), "perspective untouched");
                continue;
            }
            assert_eq!(c.target, [3.0, 4.0, 5.0], "{}", v.name);
            let r = c.units_per_pixel_at(1.0) / upp - 1.0;
            assert!(r.abs() < 1e-12, "{}: {r}", v.name);
        }
        // Ten units along X are as many pixels in Top as in Front.
        let px = |c: &Camera| {
            let p = crate::snap::project(c, [0.0, 0.0, 0.0]).unwrap();
            let q = crate::snap::project(c, [10.0, 0.0, 0.0]).unwrap();
            ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt()
        };
        let (lt, lf) = (
            px(&a.scene.views[top].camera),
            px(&a.scene.views[front].camera),
        );
        assert!((lt - lf).abs() < 1e-9 * lt, "{lt} vs {lf}");
        assert_eq!(doc_state(&a), doc, "no document change, no Undo record");
        // A perspective active view changes nothing.
        let now: Vec<_> = a.scene.views.iter().map(|v| Pose::of(&v.camera)).collect();
        a.scene.views[front].camera.target = [9.0, 9.0, 9.0];
        let now_f = Pose::of(&a.scene.views[front].camera);
        a.scene.active = persp;
        typed(&mut a, "SynchronizeViews\n");
        assert!(last(&a).contains("perspective"), "{}", last(&a));
        assert_eq!(Pose::of(&a.scene.views[front].camera), now_f);
        // A maximized view: every camera unchanged.
        a.scene.active = top;
        a.scene.maximize(true);
        let maxed: Vec<_> = a.scene.views.iter().map(|v| Pose::of(&v.camera)).collect();
        typed(&mut a, "SynchronizeViews\n");
        assert!(last(&a).contains("only one viewport"), "{}", last(&a));
        let after: Vec<_> = a.scene.views.iter().map(|v| Pose::of(&v.camera)).collect();
        assert_eq!(after, maxed);
        assert_eq!(doc_state(&a), doc);
        let _ = now;
    }

    #[test]
    fn undo_view_and_redo_view_step_through_view_changes() {
        let mut a = four_views();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let (top, c) = pane(&a, "Top");
        let (persp, pc) = pane(&a, "Perspective");
        a.scene.active = top;
        let doc = doc_state(&a);
        // A fresh history: the set-up's own view changes are not this test's.
        a.view_hist = ViewHistory::default();
        let c0 = Pose::of(&a.scene.views[top].camera);
        typed(&mut a, "Zoom Extents\n");
        let c1 = Pose::of(&a.scene.views[top].camera);
        assert_ne!(c0, c1);
        // A drag of 100 motion events is ONE entry.
        rmb_drag(&mut a, c, 100);
        let c2 = Pose::of(&a.scene.views[top].camera);
        assert_ne!(c1, c2);
        // The Perspective view's own change does not enter Top's history.
        let p0 = Pose::of(&a.scene.views[persp].camera);
        a.wheel(pc.0, pc.1, 2.0, 0);
        let p1 = Pose::of(&a.scene.views[persp].camera);
        assert_ne!(p0, p1);
        assert_eq!(a.scene.active, top);
        // Resizing between the change and UndoView keeps the new size.
        a.resize(1100, 760);
        let size = |a: &App| {
            let c = &a.scene.views[top].camera;
            (c.width, c.height, c.x0, c.y0)
        };
        let resized = size(&a);
        typed(&mut a, "UndoView\n");
        assert_eq!(
            Pose::of(&a.scene.views[top].camera),
            c1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(size(&a), resized);
        typed(&mut a, "UndoView\n");
        assert_eq!(Pose::of(&a.scene.views[top].camera), c0);
        typed(&mut a, "UndoView\n");
        assert_eq!(last(&a), "UndoView: no view changes to undo");
        assert_eq!(Pose::of(&a.scene.views[top].camera), c0);
        typed(&mut a, "RedoView\n");
        assert_eq!(Pose::of(&a.scene.views[top].camera), c1);
        typed(&mut a, "RedoView\n");
        assert_eq!(Pose::of(&a.scene.views[top].camera), c2);
        assert_eq!(
            Pose::of(&a.scene.views[persp].camera),
            p1,
            "Perspective untouched"
        );
        // Perspective has its own history.
        a.scene.active = persp;
        typed(&mut a, "UndoView\n");
        assert_eq!(Pose::of(&a.scene.views[persp].camera), p0);
        // UndoView then a new change: nothing to redo, the camera stays.
        a.scene.active = top;
        typed(&mut a, "UndoView\n");
        assert_eq!(Pose::of(&a.scene.views[top].camera), c1);
        a.wheel(c.0, c.1, 1.0, 0);
        let c3 = Pose::of(&a.scene.views[top].camera);
        typed(&mut a, "RedoView\n");
        assert_eq!(last(&a), "RedoView: no view changes to redo");
        assert_eq!(Pose::of(&a.scene.views[top].camera), c3);
        // Home on an idle, empty line is UndoView.
        assert!(a.shortcut("HOME", 0).is_some());
        assert_eq!(Pose::of(&a.scene.views[top].camera), c1);
        assert!(a.shortcut("END", 0).is_some());
        assert_eq!(Pose::of(&a.scene.views[top].camera), c3);
        // A burst of wheel notches is ONE entry.
        a.wheel(c.0, c.1, 1.0, 0);
        a.wheel(c.0, c.1, 1.0, 0);
        a.wheel(c.0, c.1, 1.0, 0);
        assert_ne!(Pose::of(&a.scene.views[top].camera), c3);
        typed(&mut a, "UndoView\n");
        assert_eq!(Pose::of(&a.scene.views[top].camera), c3);
        assert_eq!(
            doc_state(&a),
            doc,
            "view history never touches the document Undo"
        );
    }

    /// A clipboard that keeps the image it is given.
    #[derive(Default)]
    struct ImageClip(std::rc::Rc<std::cell::RefCell<Option<Image>>>);

    type Image = (u32, u32, Vec<u8>);

    impl crate::app::Clipboard for ImageClip {
        fn get(&mut self) -> Option<String> {
            None
        }
        fn set(&mut self, _: String) {}
        fn set_image(&mut self, w: u32, h: u32, rgba: Vec<u8>) -> Result<(), String> {
            *self.0.borrow_mut() = Some((w, h, rgba));
            Ok(())
        }
    }

    #[test]
    fn view_capture_to_clipboard_puts_the_rendered_image_on_the_clipboard() {
        let mut a = four_views();
        typed(&mut a, "ViewCaptureToClipboard Width=40 Height=30\n");
        let cap = a.take_capture().expect("a capture is asked for");
        let cam = a.scene.camera();
        assert_eq!(cap.size((cam.width, cam.height)), (40, 30));
        // Without an image clipboard the command says so.
        super::super::picture::finish_capture(&mut a, &cap, Ok((2, 1, vec![7; 8])));
        assert!(last(&a).contains("no system clipboard"), "{}", last(&a));
        let slot = std::rc::Rc::default();
        a.clipboard = Box::new(ImageClip(std::rc::Rc::clone(&slot)));
        super::super::picture::finish_capture(&mut a, &cap, Ok((2, 1, vec![7; 8])));
        assert_eq!(*slot.borrow(), Some((2, 1, vec![7; 8])));
        assert!(last(&a).contains("2 x 1"), "{}", last(&a));
        // Unbuilt options are refused by name; nothing is captured.
        typed(&mut a, "ViewCaptureToClipboard TransparentBackground=Yes\n");
        assert_eq!(
            last(&a),
            "ViewCaptureToClipboard: TransparentBackground is not implemented yet"
        );
        assert!(a.take_capture().is_none());
        typed(&mut a, "ViewCaptureToClipboard Width=0\n");
        assert!(last(&a).contains("whole number of pixels"), "{}", last(&a));
        assert!(a.take_capture().is_none());
    }
}
