//! UI-independent state machine for the Smart Patch popup.
//!
//! Every control in the popup is expressed as a [`Command`]; the controller
//! owns the spec, undo/redo history, the last solve and (optionally) a worker
//! thread.  It has no egui dependency, so its behaviour is unit-testable
//! headlessly.

use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use patch_core::demo;
use patch_core::math::Vec3;
use patch_core::solver::solve;
use patch_core::spec::*;

/// One user action.  `key()` identifies commands that coalesce while a
/// slider is dragged.
#[derive(Clone, Debug)]
pub enum Command {
    LoadDemo(String),
    SetAuto(bool),
    SetDegree {
        u: usize,
        v: usize,
    },
    SetSpans {
        u: usize,
        v: usize,
    },
    AddSpan,
    RemoveSpan,
    RebuildKnots,
    SetFairness(f64),
    SetFitTolerance(f64),
    SetAngleTolerance(f64),
    SetCurvatureTolerance(f64),
    SetContinuity {
        edge: usize,
        continuity: Continuity,
    },
    ToggleNaturalEdge {
        edge: usize,
    },
    AddInteriorPoint {
        point: Vec3,
        hard: bool,
    },
    ClearInterior,
    AddNeighbourFromEdge {
        edge: usize,
    },
    ClearNeighbours,
    SetReferenceCloud(Option<ReferenceCloud>),
    LockSelected,
    LockRow,
    LockColumn,
    RelaxAll,
    MoveSelectedCv(Vec3),
    SetProjectionMode(ProjectionMode),
    SetProjectionFlags {
        apply_to_interior: bool,
        use_as_trim: bool,
    },
    SetAnalysis(AnalysisOptions),
    AddTrimRectangle,
    ClearTrim,
    Undo,
    Redo,
    Reset,
    Apply,
    Cancel,
}

impl Command {
    /// Coalescing key: repeated commands with the same key inside the
    /// coalescing window collapse into one undo step.
    pub fn key(&self) -> String {
        match self {
            Command::SetFairness(_) => "fairness".into(),
            Command::SetFitTolerance(_) => "fit_tolerance".into(),
            Command::SetAngleTolerance(_) => "angle_tolerance".into(),
            Command::SetCurvatureTolerance(_) => "curvature_tolerance".into(),
            Command::SetSpans { .. } => "spans".into(),
            Command::SetDegree { .. } => "degree".into(),
            Command::SetAnalysis(_) => "analysis".into(),
            Command::MoveSelectedCv(_) => "move_cv".into(),
            other => format!("{other:?}"),
        }
    }
}

#[derive(Clone)]
struct HistoryEntry {
    spec: PatchSpec,
    key: String,
    at: Instant,
}

/// Bounded undo/redo stack with time-window coalescing.
pub struct History {
    undo: VecDeque<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    cap: usize,
    window: Duration,
}

impl History {
    pub fn new(window: Duration) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            cap: 128,
            window,
        }
    }
    pub fn record(&mut self, spec: &PatchSpec, key: &str) {
        let now = Instant::now();
        if let Some(last) = self.undo.back() {
            if last.key == key && now.duration_since(last.at) < self.window {
                // Coalesce: keep the oldest snapshot of the drag.
                self.redo.clear();
                return;
            }
        }
        self.undo.push_back(HistoryEntry {
            spec: spec.clone(),
            key: key.to_string(),
            at: now,
        });
        while self.undo.len() > self.cap {
            self.undo.pop_front();
        }
        self.redo.clear();
    }
    pub fn undo(&mut self, current: &PatchSpec) -> Option<PatchSpec> {
        let e = self.undo.pop_back()?;
        self.redo.push(HistoryEntry {
            spec: current.clone(),
            key: e.key.clone(),
            at: Instant::now(),
        });
        Some(e.spec)
    }
    pub fn redo(&mut self, current: &PatchSpec) -> Option<PatchSpec> {
        let e = self.redo.pop()?;
        self.undo.push_back(HistoryEntry {
            spec: current.clone(),
            key: e.key.clone(),
            at: Instant::now(),
        });
        Some(e.spec)
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

struct SolveRequest {
    id: u64,
    spec: PatchSpec,
}

struct SolveResponse {
    id: u64,
    outcome: Result<PatchResult, PatchError>,
}

/// Background solve thread.  Only the newest request matters: queued stale
/// requests are skipped, and responses for superseded ids are dropped.
pub struct SolveWorker {
    tx: Sender<SolveRequest>,
    rx: Receiver<SolveResponse>,
    next_id: u64,
    latest: u64,
}

impl SolveWorker {
    pub fn spawn() -> Self {
        let (tx, req_rx) = channel::<SolveRequest>();
        let (resp_tx, rx) = channel::<SolveResponse>();
        std::thread::Builder::new()
            .name("smart-patch-solve".into())
            .spawn(move || {
                let mut newest: Option<SolveRequest> = None;
                loop {
                    if newest.is_none() {
                        match req_rx.recv() {
                            Ok(r) => newest = Some(r),
                            Err(_) => break,
                        }
                    }
                    while let Ok(r) = req_rx.try_recv() {
                        newest = Some(r);
                    }
                    let Some(req) = newest.take() else { continue };
                    let outcome = solve(&req.spec);
                    if resp_tx
                        .send(SolveResponse {
                            id: req.id,
                            outcome,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        Self {
            tx,
            rx,
            next_id: 1,
            latest: 0,
        }
    }

    pub fn submit(&mut self, spec: PatchSpec) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.latest = id;
        let _ = self.tx.send(SolveRequest { id, spec });
        id
    }

    pub fn try_latest(&mut self) -> Option<(u64, Result<PatchResult, PatchError>)> {
        loop {
            match self.rx.try_recv() {
                Ok(r) => {
                    if r.id == self.latest {
                        return Some((r.id, r.outcome));
                    }
                }
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return None,
            }
        }
    }
}

/// Aggregated state shown by the status bar.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub solving: bool,
    pub solve_ms: f64,
    pub max_deviation: f64,
    pub rms_deviation: f64,
    pub spans_u: usize,
    pub spans_v: usize,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub pass: bool,
}

/// The popup's state machine.
pub struct PatchController {
    pub spec: PatchSpec,
    baseline: PatchSpec,
    applied: Option<PatchResult>,
    pub result: Option<PatchResult>,
    pub last_error: Option<String>,
    history: History,
    worker: Option<SolveWorker>,
    pending: Option<u64>,
    pub selected_cv: Option<(usize, usize)>,
    pub selected_edge: Option<usize>,
    revision: u64,
    preview_revision: u64,
}

impl PatchController {
    /// Inline controller (solves synchronously; used by tests and the CLI).
    pub fn new(spec: PatchSpec) -> Self {
        Self {
            baseline: spec.clone(),
            spec,
            applied: None,
            result: None,
            last_error: None,
            history: History::new(Duration::from_millis(350)),
            worker: None,
            pending: None,
            selected_cv: None,
            selected_edge: None,
            revision: 0,
            preview_revision: 0,
        }
    }

    /// Controller backed by the background solve thread (used by the popup).
    pub fn with_worker(spec: PatchSpec) -> Self {
        let mut c = Self::new(spec);
        c.worker = Some(SolveWorker::spawn());
        c.request_solve();
        c
    }

    /// Solve the current spec immediately (inline) or enqueue it on the
    /// worker.
    pub fn solve_now(&mut self) {
        self.request_solve();
    }

    /// Disable time-based coalescing (deterministic tests).
    pub fn deterministic_history(&mut self) {
        self.history.window = Duration::ZERO;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn preview_revision(&self) -> u64 {
        self.preview_revision
    }
    pub fn mark_preview_rendered(&mut self) {
        self.preview_revision = self.revision;
    }
    pub fn needs_preview(&self) -> bool {
        self.preview_revision != self.revision
    }
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }
    pub fn is_solving(&self) -> bool {
        self.pending.is_some()
    }

    pub fn status(&self) -> Status {
        let mut st = Status {
            solving: self.is_solving(),
            error: self.last_error.clone(),
            ..Default::default()
        };
        if let Some(r) = &self.result {
            st.solve_ms = r.metrics.solve_ms;
            st.max_deviation = r.metrics.max_deviation;
            st.rms_deviation = r.metrics.rms_deviation;
            st.spans_u = r.metrics.spans_u;
            st.spans_v = r.metrics.spans_v;
            st.pass = r.metrics.pass;
            st.warnings = r.warnings.iter().map(|w| w.to_string()).collect();
        }
        st
    }

    fn bump(&mut self) {
        self.revision += 1;
    }

    fn request_solve(&mut self) {
        if let Some(w) = &mut self.worker {
            let id = w.submit(self.spec.clone());
            self.pending = Some(id);
        } else {
            match solve(&self.spec) {
                Ok(r) => {
                    self.result = Some(r);
                    self.last_error = None;
                }
                Err(e) => {
                    self.last_error = Some(e.to_string());
                }
            }
            self.pending = None;
        }
        self.bump();
    }

    /// Poll the worker; returns true when a new result arrived.
    pub fn poll(&mut self) -> bool {
        let Some(w) = &mut self.worker else {
            return false;
        };
        if let Some((id, outcome)) = w.try_latest() {
            if self.pending == Some(id) {
                self.pending = None;
                match outcome {
                    Ok(r) => {
                        self.result = Some(r);
                        self.last_error = None;
                    }
                    Err(e) => self.last_error = Some(e.to_string()),
                }
                self.bump();
                return true;
            }
        }
        false
    }

    /// Execute a command.  Returns true when the spec changed.
    pub fn apply(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::Undo => {
                if let Some(prev) = self.history.undo(&self.spec) {
                    self.spec = prev;
                    self.request_solve();
                    return true;
                }
                return false;
            }
            Command::Redo => {
                if let Some(next) = self.history.redo(&self.spec) {
                    self.spec = next;
                    self.request_solve();
                    return true;
                }
                return false;
            }
            Command::Reset => {
                self.history.record(&self.spec, "reset");
                self.spec = self.baseline.clone();
                self.request_solve();
                return true;
            }
            Command::Apply => {
                if let Some(r) = &self.result {
                    self.applied = Some(r.clone());
                    self.baseline = self.spec.clone();
                    self.history.clear();
                }
                return false;
            }
            Command::Cancel => {
                // Discard the running request and restore the last applied
                // spec.
                if let Some(w) = &mut self.worker {
                    let id = w.submit(self.baseline.clone());
                    let _ = id;
                }
                self.pending = None;
                if self.baseline != self.spec {
                    self.spec = self.baseline.clone();
                    self.request_solve();
                }
                return true;
            }
            other => {
                let key = other.key();
                let needs_solve = !matches!(other, Command::SetAnalysis(_));
                let before = self.spec.clone();
                self.mutate(other);
                if self.spec != before {
                    self.history.record(&before, &key);
                    if needs_solve {
                        self.request_solve();
                    }
                    return true;
                }
            }
        }
        false
    }

    fn current_cv(&self, i: usize, j: usize) -> Vec3 {
        self.result
            .as_ref()
            .and_then(|r| r.surface.control.get(i).and_then(|row| row.get(j)).copied())
            .unwrap_or(Vec3::zero())
    }

    fn mutate(&mut self, cmd: Command) {
        let (n_ctrl_u, n_ctrl_v) = self
            .result
            .as_ref()
            .map(|r| (r.surface.nu(), r.surface.nv()))
            .unwrap_or((
                self.spec.settings.spans_u + self.spec.settings.degree_u,
                self.spec.settings.spans_v + self.spec.settings.degree_v,
            ));
        let current_cv = self
            .selected_cv
            .map(|(i, j)| self.current_cv(i, j))
            .unwrap_or(Vec3::zero());
        let row_cv = |i: usize, j: usize| {
            self.result
                .as_ref()
                .and_then(|r| r.surface.control.get(i).and_then(|row| row.get(j)).copied())
                .unwrap_or(Vec3::zero())
        };
        let s = &mut self.spec;
        match cmd {
            Command::LoadDemo(name) => {
                if let Some(d) = demo::by_name(&name) {
                    *s = d;
                }
            }
            Command::SetAuto(v) => s.settings.auto_fit = v,
            Command::SetDegree { u, v } => {
                s.settings.degree_u = u.clamp(1, 5);
                s.settings.degree_v = v.clamp(1, 5);
            }
            Command::SetSpans { u, v } => {
                s.settings.spans_u = u.clamp(1, 64);
                s.settings.spans_v = v.clamp(1, 64);
                s.settings.fixed_knots_u = None;
                s.settings.fixed_knots_v = None;
            }
            Command::AddSpan => {
                s.settings.spans_u = (s.settings.spans_u + 1).min(64);
                s.settings.spans_v = (s.settings.spans_v + 1).min(64);
                s.settings.fixed_knots_u = None;
                s.settings.fixed_knots_v = None;
            }
            Command::RemoveSpan => {
                s.settings.spans_u = s.settings.spans_u.saturating_sub(1).max(1);
                s.settings.spans_v = s.settings.spans_v.saturating_sub(1).max(1);
                s.settings.fixed_knots_u = None;
                s.settings.fixed_knots_v = None;
            }
            Command::RebuildKnots => {
                s.settings.fixed_knots_u = None;
                s.settings.fixed_knots_v = None;
            }
            Command::SetFairness(v) => s.settings.fairness = v.clamp(0.0, 1.0),
            Command::SetFitTolerance(v) => s.settings.fit_tolerance = v.max(1e-12),
            Command::SetAngleTolerance(v) => s.settings.angle_tolerance_deg = v.max(1e-9),
            Command::SetCurvatureTolerance(v) => s.settings.curvature_tolerance = v.max(1e-12),
            Command::SetContinuity { edge, continuity } => {
                if let Some(e) = s.edges.get_mut(edge) {
                    e.continuity = continuity;
                }
            }
            Command::ToggleNaturalEdge { edge } => {
                if let Some(e) = s.edges.get_mut(edge) {
                    e.natural = !e.natural;
                }
            }
            Command::AddInteriorPoint { point, hard } => {
                if hard {
                    s.interior_points.push(InteriorPoint::hard(point));
                } else {
                    s.interior_points.push(InteriorPoint::soft(point, 1.0));
                }
            }
            Command::ClearInterior => {
                s.interior_points.clear();
                s.interior_curves.clear();
            }
            Command::AddNeighbourFromEdge { edge } => {
                if let Some(e) = s.edges.get(edge) {
                    let p = e.curve.eval(e.curve.t_max());
                    let q = e.curve.eval(e.curve.t_min());
                    let ku = vec![0.0, 0.0, 1.0, 1.0];
                    let kv = vec![0.0, 0.0, 1.0, 1.0];
                    let off = Vec3::new(0.0, 0.0, 0.4 * q.distance(p).max(1.0));
                    let surface = patch_core::nurbs::NurbsSurface::new(
                        1,
                        1,
                        ku,
                        kv,
                        vec![vec![q, q + off], vec![p, p + off]],
                    );
                    let idx = s.neighbours.len();
                    s.neighbours.push(NeighbourSurface {
                        name: format!("neighbour_{idx}"),
                        surface,
                    });
                    if let Some(e) = s.edges.get_mut(edge) {
                        e.neighbour = Some(idx);
                        if e.continuity == Continuity::G0 {
                            e.continuity = Continuity::G1;
                        }
                    }
                }
            }
            Command::ClearNeighbours => {
                s.neighbours.clear();
                for e in &mut s.edges {
                    e.neighbour = None;
                    e.continuity = Continuity::G0;
                }
            }
            Command::SetReferenceCloud(cloud) => s.settings.reference = cloud,
            Command::LockSelected => {
                if let Some((i, j)) = self.selected_cv {
                    let value = current_cv;
                    s.settings.locks.retain(|l| !(l.i == i && l.j == j));
                    s.settings.locks.push(CvLock { i, j, value });
                }
            }
            Command::LockRow => {
                if let Some((_, j)) = self.selected_cv {
                    for i in 0..n_ctrl_u {
                        let value = row_cv(i, j);
                        s.settings.locks.retain(|l| !(l.i == i && l.j == j));
                        s.settings.locks.push(CvLock { i, j, value });
                    }
                }
            }
            Command::LockColumn => {
                if let Some((i, _)) = self.selected_cv {
                    for j in 0..n_ctrl_v {
                        let value = row_cv(i, j);
                        s.settings.locks.retain(|l| !(l.i == i && l.j == j));
                        s.settings.locks.push(CvLock { i, j, value });
                    }
                }
            }
            Command::RelaxAll => s.settings.locks.clear(),
            Command::MoveSelectedCv(value) => {
                if let Some((i, j)) = self.selected_cv {
                    s.settings.locks.retain(|l| !(l.i == i && l.j == j));
                    s.settings.locks.push(CvLock { i, j, value });
                }
            }
            Command::SetProjectionMode(m) => s.settings.projection.mode = m,
            Command::SetProjectionFlags {
                apply_to_interior,
                use_as_trim,
            } => {
                s.settings.projection.apply_to_interior = apply_to_interior;
                s.settings.projection.use_as_trim = use_as_trim;
            }
            Command::SetAnalysis(a) => s.settings.analysis = a,
            Command::AddTrimRectangle => {
                s.settings.trim_loops.push(TrimLoop {
                    points: vec![(0.25, 0.25), (0.75, 0.25), (0.75, 0.75), (0.25, 0.75)],
                });
            }
            Command::ClearTrim => s.settings.trim_loops.clear(),
            Command::Undo | Command::Redo | Command::Reset | Command::Apply | Command::Cancel => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl() -> PatchController {
        let mut c = PatchController::new(demo::four_sided());
        c.deterministic_history();
        c
    }

    #[test]
    fn command_updates_spec_and_result() {
        let mut c = ctrl();
        assert!(c.apply(Command::SetSpans { u: 2, v: 3 }));
        assert_eq!(c.spec.settings.spans_u, 2);
        assert!(c.result.is_some());
        assert_eq!(c.result.as_ref().unwrap().metrics.spans_u, 2);
    }

    #[test]
    fn undo_redo_roundtrip() {
        let mut c = ctrl();
        let before = c.spec.settings.spans_u;
        c.apply(Command::SetSpans { u: 7, v: 7 });
        assert_eq!(c.spec.settings.spans_u, 7);
        assert!(c.can_undo());
        c.apply(Command::Undo);
        assert_eq!(c.spec.settings.spans_u, before);
        assert!(c.can_redo());
        c.apply(Command::Redo);
        assert_eq!(c.spec.settings.spans_u, 7);
    }

    #[test]
    fn reset_restores_baseline() {
        let mut c = ctrl();
        let base = c.spec.clone();
        c.apply(Command::SetFairness(0.9));
        c.apply(Command::Reset);
        assert_eq!(c.spec.settings.fairness, base.settings.fairness);
    }

    #[test]
    fn apply_moves_baseline_and_clears_history() {
        let mut c = ctrl();
        c.apply(Command::SetSpans { u: 3, v: 3 });
        c.apply(Command::Apply);
        assert!(!c.can_undo());
        c.apply(Command::Cancel);
        assert_eq!(c.spec.settings.spans_u, 3);
    }

    #[test]
    fn coalescing_collapses_slider_drag() {
        let mut c = PatchController::new(demo::four_sided());
        // Default window: repeated fairness edits share one undo step.
        for k in 1..=5 {
            c.apply(Command::SetFairness(k as f64 / 10.0));
        }
        c.apply(Command::Undo);
        assert!(
            (c.spec.settings.fairness - 0.5).abs() < 1e-12,
            "{}",
            c.spec.settings.fairness
        );
    }

    #[test]
    fn history_is_bounded() {
        let mut c = ctrl();
        for k in 0..300 {
            c.apply(Command::SetSpans {
                u: 1 + (k % 8),
                v: 1 + (k % 7),
            });
        }
        // 128-entry cap: cannot undo back to the original 4x4 after 300 edits.
        let mut n = 0;
        while c.can_undo() {
            c.apply(Command::Undo);
            n += 1;
        }
        assert!(n <= 128, "{n}");
    }

    #[test]
    fn analysis_command_does_not_resolve() {
        let mut c = ctrl();
        let rev = c.revision();
        let mut a = AnalysisOptions::default();
        a.zebra = true;
        c.apply(Command::SetAnalysis(a));
        assert_eq!(c.revision(), rev);
        assert!(c.spec.settings.analysis.zebra);
    }

    #[test]
    fn load_demo_replaces_spec() {
        let mut c = ctrl();
        c.apply(Command::LoadDemo("three".into()));
        assert_eq!(c.spec.edges.len(), 3);
    }

    #[test]
    fn worker_thread_delivers_latest_result() {
        let mut c = PatchController::with_worker(demo::four_sided());
        // Supersede with a new request before polling.
        c.apply(Command::SetSpans { u: 2, v: 2 });
        let t0 = Instant::now();
        let mut got = false;
        while t0.elapsed() < Duration::from_secs(10) {
            if c.poll() {
                got = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(got, "worker never delivered");
        assert_eq!(c.result.as_ref().unwrap().metrics.spans_u, 2);
        assert!(!c.is_solving());
    }

    #[test]
    fn cancel_restores_baseline() {
        let mut c = ctrl();
        let base = c.spec.clone();
        c.apply(Command::SetSpans { u: 9, v: 9 });
        c.apply(Command::Cancel);
        assert_eq!(c.spec.settings.spans_u, base.settings.spans_u);
    }

    #[test]
    fn selected_cv_lock_and_relax() {
        let mut c = ctrl();
        c.selected_cv = Some((1, 1));
        c.apply(Command::LockSelected);
        assert_eq!(c.spec.settings.locks.len(), 1);
        c.apply(Command::RelaxAll);
        assert!(c.spec.settings.locks.is_empty());
    }

    #[test]
    fn every_command_is_constructible_and_safe() {
        let mut c = ctrl();
        c.selected_cv = Some((1, 1));
        let cmds = vec![
            Command::LoadDemo("four".into()),
            Command::SetAuto(true),
            Command::SetDegree { u: 2, v: 2 },
            Command::SetSpans { u: 2, v: 2 },
            Command::AddSpan,
            Command::RemoveSpan,
            Command::RebuildKnots,
            Command::SetFairness(0.7),
            Command::SetFitTolerance(1e-2),
            Command::SetAngleTolerance(1.0),
            Command::SetCurvatureTolerance(1e-1),
            Command::SetContinuity {
                edge: 0,
                continuity: Continuity::G1,
            },
            Command::ToggleNaturalEdge { edge: 0 },
            Command::AddInteriorPoint {
                point: Vec3::new(1.0, 1.0, 0.5),
                hard: true,
            },
            Command::AddNeighbourFromEdge { edge: 0 },
            Command::SetReferenceCloud(Some(ReferenceCloud {
                points: vec![Vec3::new(1.0, 1.0, 0.5)],
                weight: 1.0,
            })),
            Command::LockSelected,
            Command::LockRow,
            Command::LockColumn,
            Command::RelaxAll,
            Command::SetProjectionMode(ProjectionMode::Normal),
            Command::SetProjectionFlags {
                apply_to_interior: true,
                use_as_trim: false,
            },
            Command::SetAnalysis(AnalysisOptions::default()),
            Command::AddTrimRectangle,
            Command::ClearTrim,
            Command::ClearInterior,
            Command::ClearNeighbours,
            Command::Undo,
            Command::Redo,
            Command::Reset,
            Command::Apply,
            Command::Cancel,
        ];
        for cmd in cmds {
            c.apply(cmd);
            // Result may be an error for hostile edits, but must be typed.
            if let Some(e) = &c.last_error {
                assert!(!e.is_empty());
            }
        }
    }
}
