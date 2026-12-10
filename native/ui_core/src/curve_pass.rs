//! Viewport curve-pass fold/dirty policy and zoom re-tessellation scheduler (#387).
//!
//! Pure Rust state machines with an injected monotonic clock (`now: f64`).
//! The host keeps Blender/GPU batch building and display tessellation calls;
//! all fold thresholds, reconciliation, dirty-span subtraction, navigation quiet
//! windows, zoom arming, hysteresis, priority ordering, and density validation
//! live here.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;

/// More than this many objects changed since the last fold triggers a settled/periodic fold.
pub const CURVE_DIRTY_FOLD: usize = 64;
/// Settle window (seconds) after the latest display/depsgraph change before folding.
pub const CURVE_SETTLE_S: f64 = 0.3;
/// Maximum interval (seconds) a stream of >64 changes may run without folding.
pub const CURVE_FOLD_EVERY_S: f64 = 1.0;

/// Line widths (px) for normal layer-colored and fallback wire-colored curves.
pub const CURVE_WIRE_WIDTH: f64 = 1.0;
pub const CURVE_LAYER_WIDTH: f64 = 1.0;

/// Zoom ratio threshold required to arm a new re-tessellation pass.
pub const RETESS_PPU_STEP: f64 = 1.1;
/// Slice duration budget (seconds) for incremental zoom re-tessellation.
pub const RETESS_SLICE_S: f64 = 0.012;
/// Gap between incremental re-tessellation slices (seconds).
pub const RETESS_SLICE_GAP_S: f64 = 0.03;
/// Quiet window (seconds) after viewport motion or user interaction.
pub const NAV_QUIET_S: f64 = 0.25;

/// Screen-space chord tolerance in pixels (matches `narwhal3d/tessellate.py`).
pub const SCREEN_PIXEL_TOL: f64 = 0.5;
/// Hysteresis ratio for re-tessellation (matches `narwhal3d/tessellate.py`).
pub const RETESSELLATE_FACTOR: f64 = 1.5;

pub const SCREEN_SEGMENTS_MIN: u32 = 1;
pub const SCREEN_SEGMENTS_MAX: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StyleKey {
    rgba_bits: [u64; 4],
    width_bits: u64,
}

impl StyleKey {
    pub fn new(rgba: [f64; 4], width: f64) -> Self {
        Self {
            rgba_bits: [
                canon_f64_bits(rgba[0]),
                canon_f64_bits(rgba[1]),
                canon_f64_bits(rgba[2]),
                canon_f64_bits(rgba[3]),
            ],
            width_bits: canon_f64_bits(width),
        }
    }

    pub fn rgba(self) -> [f64; 4] {
        [
            f64::from_bits(self.rgba_bits[0]),
            f64::from_bits(self.rgba_bits[1]),
            f64::from_bits(self.rgba_bits[2]),
            f64::from_bits(self.rgba_bits[3]),
        ]
    }

    pub fn width(self) -> f64 {
        f64::from_bits(self.width_bits)
    }
}

#[inline]
fn canon_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshDensityState {
    pub obj_uid: i64,
    pub mesh_uid: i64,
    pub vertex_count: u64,
    pub tol_bits: Option<u64>,
}

impl MeshDensityState {
    pub fn new(obj_uid: i64, mesh_uid: i64, vertex_count: u64, tol: Option<f64>) -> Option<Self> {
        let tol_bits = match tol {
            None => None,
            Some(v) if v.is_finite() => Some(canon_f64_bits(v)),
            Some(_) => return None,
        };
        Some(Self {
            obj_uid,
            mesh_uid,
            vertex_count,
            tol_bits,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FoldCurveInput {
    pub name: String,
    pub count: usize,
    pub layer_rgba: Option<[f64; 4]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FoldGroupOutput {
    pub rgba: [f64; 4],
    pub width: f64,
    pub total: usize,
    pub members: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FoldOutput {
    pub groups: Vec<FoldGroupOutput>,
    pub ranges: BTreeMap<String, (usize, usize, usize)>,
    pub folds: u64,
    pub serial: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanCandidate {
    pub name: String,
    pub exists: bool,
    pub app_drawn: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanOutput {
    pub dirty: Vec<String>,
    pub plan: BTreeMap<usize, Vec<(usize, usize)>>,
    pub dirty_serial: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SyncPreflight {
    pub need_hidden: bool,
    pub doc_moved: bool,
    pub vis: u64,
    pub scene: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SyncDecision {
    pub should_fold: bool,
    pub needs_plan: bool,
    pub stale_changed: Vec<(String, u64)>,
    pub changed_names: Vec<String>,
    pub serial: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CurvePassStats {
    pub folds: u64,
    pub builds: u64,
    pub dirty: usize,
    pub static_count: usize,
    pub groups: usize,
    pub hidden: usize,
    pub errors: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RetessCandidate {
    pub name: String,
    pub length: f64,
    pub visible: bool,
    pub display_tol: f64,
    pub mesh_state: Option<MeshDensityState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetessQueueItem {
    pub prio: u32,
    pub name: String,
    pub want: u32,
    pub candidate_index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetessQueueOutput {
    pub queue: Vec<RetessQueueItem>,
    pub deferred: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TickAction {
    DeferNav(f64),
    Done,
    Replan(f64),
    RunSlice(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewFingerprint {
    matrix: [i64; 16],
    distance: i64,
    is_perspective: bool,
}

impl ViewFingerprint {
    fn from_raw(matrix: [f64; 16], distance: f64, is_perspective: bool) -> Option<Self> {
        if !distance.is_finite() || matrix.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let mut q = [0i64; 16];
        for (dst, &src) in q.iter_mut().zip(matrix.iter()) {
            *dst = quantize_9(src)?;
        }
        Some(Self {
            matrix: q,
            distance: quantize_9(distance)?,
            is_perspective,
        })
    }
}

#[inline]
fn quantize_9(v: f64) -> Option<i64> {
    let scaled = (v * 1e9).round();
    if !scaled.is_finite() || scaled < (i64::MIN as f64) || scaled > (i64::MAX as f64) {
        return None;
    }
    Some(scaled as i64)
}

/// Pure chord-count hysteresis signal matching `tessellate.screen_segments_for`.
pub fn screen_segments_for(length: f64, pixels_per_unit: f64) -> u32 {
    if !length.is_finite()
        || !pixels_per_unit.is_finite()
        || length <= 0.0
        || pixels_per_unit <= 0.0
    {
        return SCREEN_SEGMENTS_MIN;
    }
    let world_tol = SCREEN_PIXEL_TOL / pixels_per_unit;
    if world_tol <= 0.0 || !world_tol.is_finite() {
        return SCREEN_SEGMENTS_MIN;
    }
    let radius = length / (2.0 * PI);
    let ratio = if radius > 0.0 {
        1.0 - world_tol / radius
    } else {
        -2.0
    };
    let chord_count = if ratio <= -1.0 {
        SCREEN_SEGMENTS_MIN
    } else {
        let theta = 2.0 * ratio.acos();
        if theta <= 0.0 || !theta.is_finite() {
            SCREEN_SEGMENTS_MAX
        } else {
            let n = (2.0 * PI / theta).ceil();
            if !n.is_finite() || n >= SCREEN_SEGMENTS_MAX as f64 {
                SCREEN_SEGMENTS_MAX
            } else {
                n as u32
            }
        }
    };
    chord_count.clamp(SCREEN_SEGMENTS_MIN, SCREEN_SEGMENTS_MAX)
}

/// Pure hysteresis check matching `tessellate.should_retessellate`.
pub fn should_retessellate(current_count: u32, new_count: u32) -> bool {
    if current_count == 0 {
        return true;
    }
    let ratio = (new_count as f64) / (current_count as f64);
    ratio >= RETESSELLATE_FACTOR || ratio <= 1.0 / RETESSELLATE_FACTOR
}

/// Pure curve style lookup matching `ui._curve_style`.
pub fn curve_style(layer_rgba: Option<[f64; 4]>, wire_rgb: [f64; 3]) -> ([f64; 4], f64) {
    if let Some(c) = layer_rgba {
        (c, CURVE_LAYER_WIDTH)
    } else {
        (
            [wire_rgb[0], wire_rgb[1], wire_rgb[2], 1.0],
            CURVE_WIRE_WIDTH,
        )
    }
}

#[derive(Clone, Debug)]
pub struct CurvePassEngine {
    // Depsgraph / display change state (_curve_dg)
    pub serial: u64,
    pub vis: u64,
    pub scene: u64,
    pub changed: BTreeMap<String, u64>,
    pub dg_t: f64,

    // Curve pass fold/plan state (_curve_pass)
    pub fold_key: Option<(u64, BTreeSet<String>)>,
    pub fold_doc: Option<String>,
    pub present: BTreeSet<String>,
    pub hidden: BTreeSet<String>,
    pub hidden_vis: Option<(u64, u64)>,
    pub totals: Vec<usize>,
    pub ranges: BTreeMap<String, (usize, usize, usize)>,
    pub dirty: BTreeSet<String>,
    pub dirty_serial: i64,
    pub plan: BTreeMap<usize, Vec<(usize, usize)>>,
    pub folds: u64,
    pub fold_t: f64,

    // View motion & interaction state (_view_motion)
    views: BTreeMap<u64, ViewFingerprint>,
    pub motion_t: f64,
    pub input_t: f64,

    // Zoom re-tessellation scheduler state
    pub pane_ppu: BTreeMap<u64, f64>,
    pub armed: bool,
    pub pending_ppu: Option<f64>,
    pub done_doc: Option<String>,
    pub done_ppu: Option<f64>,
    pub done_deferred: usize,
    pub done_moved: Option<f64>,

    pub job_ppu: Option<f64>,
    pub job_doc: Option<String>,
    pub job_moved: Option<f64>,
    pub job_deferred: usize,
    pub job_remaining: usize,

    // Per-curve recorded density: name -> (segment_count, mesh_state)
    pub density: BTreeMap<String, (u32, Option<MeshDensityState>)>,
}

impl Default for CurvePassEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl CurvePassEngine {
    pub fn new() -> Self {
        Self {
            serial: 0,
            vis: 0,
            scene: 0,
            changed: BTreeMap::new(),
            dg_t: 0.0,
            fold_key: None,
            fold_doc: None,
            present: BTreeSet::new(),
            hidden: BTreeSet::new(),
            hidden_vis: None,
            totals: Vec::new(),
            ranges: BTreeMap::new(),
            dirty: BTreeSet::new(),
            dirty_serial: -1,
            plan: BTreeMap::new(),
            folds: 0,
            fold_t: 0.0,
            views: BTreeMap::new(),
            motion_t: 0.0,
            input_t: 0.0,
            pane_ppu: BTreeMap::new(),
            armed: false,
            pending_ppu: None,
            done_doc: None,
            done_ppu: None,
            done_deferred: 0,
            done_moved: None,
            job_ppu: None,
            job_doc: None,
            job_moved: None,
            job_deferred: 0,
            job_remaining: 0,
            density: BTreeMap::new(),
        }
    }

    pub fn display_changed(&mut self, names: &[String], removed: bool, now: f64) -> bool {
        if !now.is_finite() {
            return false;
        }
        self.serial = self.serial.saturating_add(1);
        let s = self.serial;
        for n in names {
            self.changed.insert(n.clone(), s);
        }
        if removed {
            self.vis = s;
        }
        self.dg_t = now;
        true
    }

    pub fn depsgraph_update(
        &mut self,
        changed_names: &[String],
        vis_changed: bool,
        scene_changed: bool,
        now: f64,
    ) -> bool {
        if !now.is_finite() {
            return false;
        }
        self.serial = self.serial.saturating_add(1);
        let s = self.serial;
        for n in changed_names {
            self.changed.insert(n.clone(), s);
        }
        if vis_changed {
            self.vis = s;
        }
        if scene_changed {
            self.scene = s;
        }
        self.dg_t = now;
        true
    }

    pub fn bump_vis(&mut self) -> u64 {
        self.vis = self.vis.saturating_add(1);
        self.vis
    }

    pub fn sync_preflight(
        &mut self,
        doc_key: Option<&str>,
        vis_override: Option<u64>,
        scene_override: Option<u64>,
    ) -> SyncPreflight {
        if let Some(v) = vis_override {
            self.vis = v;
        }
        if let Some(s) = scene_override {
            self.scene = s;
        }
        let vis_key = (self.vis, self.scene);
        let need_hidden = self.hidden_vis != Some(vis_key);
        let doc_moved = match (doc_key, self.fold_doc.as_deref()) {
            (None, _) => true,
            (Some(d), Some(fd)) => d != fd,
            (Some(_), None) => true,
        };
        SyncPreflight {
            need_hidden,
            doc_moved,
            vis: self.vis,
            scene: self.scene,
        }
    }

    pub fn set_hidden(&mut self, hidden_names: &[String]) {
        let next: BTreeSet<String> = hidden_names.iter().cloned().collect();
        if next != self.hidden {
            self.hidden = next;
        }
        self.hidden_vis = Some((self.vis, self.scene));
    }

    pub fn reconcile(&mut self, present_names: &[String], doc_key: Option<String>) -> usize {
        let present_set: BTreeSet<&str> = present_names.iter().map(String::as_str).collect();
        let mut odd: Vec<String> = Vec::new();
        for &n in &present_set {
            if !self.present.contains(n) && !self.changed.contains_key(n) {
                odd.push(n.to_owned());
            }
        }
        for n in &self.present {
            if !present_set.contains(n.as_str()) && !self.changed.contains_key(n.as_str()) {
                odd.push(n.clone());
            }
        }
        let count = odd.len();
        if !odd.is_empty() {
            self.serial = self.serial.saturating_add(1);
            let s = self.serial;
            for n in odd {
                self.changed.insert(n, s);
            }
        }
        self.fold_doc = doc_key;
        count
    }

    pub fn sync_decide(
        &self,
        items_ver: u64,
        doc_moved: bool,
        now: f64,
        navigating_override: Option<bool>,
    ) -> Option<SyncDecision> {
        if !now.is_finite() {
            return None;
        }
        let key_changed = match &self.fold_key {
            None => true,
            Some((fv, fh)) => *fv != items_ver || *fh != self.hidden,
        };
        let many = self.changed.len() > CURVE_DIRTY_FOLD;
        let is_nav = navigating_override.unwrap_or_else(|| self.navigating(now));
        let settled = many
            && !is_nav
            && ((now - self.dg_t) > CURVE_SETTLE_S || (now - self.fold_t) > CURVE_FOLD_EVERY_S);
        let should_fold = key_changed || settled || (doc_moved && many);
        let needs_plan = should_fold || (self.dirty_serial != self.serial as i64);
        let stale_changed = if should_fold {
            self.changed.iter().map(|(k, &v)| (k.clone(), v)).collect()
        } else {
            Vec::new()
        };
        let changed_names = if !should_fold && needs_plan {
            self.changed.keys().cloned().collect()
        } else {
            Vec::new()
        };
        Some(SyncDecision {
            should_fold,
            needs_plan,
            stale_changed,
            changed_names,
            serial: self.serial,
        })
    }

    pub fn commit_fold(
        &mut self,
        items_ver: u64,
        present_names: &[String],
        curves: &[FoldCurveInput],
        wire_rgb: [f64; 3],
        now: f64,
    ) -> Option<FoldOutput> {
        if !now.is_finite() || wire_rgb.iter().any(|v| !v.is_finite()) {
            return None;
        }
        for c in curves {
            if let Some(rgba) = c.layer_rgba {
                if rgba.iter().any(|v| !v.is_finite()) {
                    return None;
                }
            }
        }
        self.changed.clear();
        let present_set: BTreeSet<String> = present_names.iter().cloned().collect();

        // Preserve first-seen style insertion order matching Python dict order.
        let mut style_to_group: BTreeMap<StyleKey, usize> = BTreeMap::new();
        let mut groups: Vec<FoldGroupOutput> = Vec::new();
        for c in curves {
            if self.hidden.contains(&c.name) || c.count == 0 {
                continue;
            }
            let (rgba, width) = curve_style(c.layer_rgba, wire_rgb);
            let skey = StyleKey::new(rgba, width);
            let gi = if let Some(&idx) = style_to_group.get(&skey) {
                idx
            } else {
                let idx = groups.len();
                style_to_group.insert(skey, idx);
                groups.push(FoldGroupOutput {
                    rgba: skey.rgba(),
                    width: skey.width(),
                    total: 0,
                    members: Vec::new(),
                });
                idx
            };
            groups[gi].members.push(c.name.clone());
        }

        // Build per-name ranges (gi, offset, count) and per-group totals.
        let mut counts_by_name: BTreeMap<&str, usize> = BTreeMap::new();
        for c in curves {
            if !self.hidden.contains(&c.name) && c.count > 0 {
                counts_by_name.insert(c.name.as_str(), c.count);
            }
        }
        let mut ranges: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
        let mut totals: Vec<usize> = Vec::with_capacity(groups.len());
        for (gi, g) in groups.iter_mut().enumerate() {
            let mut off = 0usize;
            for name in &g.members {
                let k = counts_by_name.get(name.as_str()).copied().unwrap_or(0);
                ranges.insert(name.clone(), (gi, off, k));
                off += k;
            }
            g.total = off;
            totals.push(off);
        }

        self.fold_key = Some((items_ver, self.hidden.clone()));
        self.present = present_set;
        self.totals = totals;
        self.ranges = ranges.clone();
        self.dirty.clear();
        self.dirty_serial = -1;
        self.plan.clear();
        self.folds = self.folds.saturating_add(1);
        self.fold_t = now;

        Some(FoldOutput {
            groups,
            ranges,
            folds: self.folds,
            serial: self.serial,
        })
    }

    pub fn invalidate_fold(&mut self) {
        self.fold_key = None;
    }

    pub fn commit_plan(&mut self, candidates: &[PlanCandidate]) -> PlanOutput {
        let mut dirty: BTreeSet<String> = BTreeSet::new();
        for c in candidates {
            if !c.exists {
                if self.ranges.contains_key(&c.name) {
                    dirty.insert(c.name.clone());
                }
            } else if c.app_drawn {
                dirty.insert(c.name.clone());
            }
        }

        let mut excl: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
        for n in &dirty {
            if let Some(&(gi, off, count)) = self.ranges.get(n) {
                excl.entry(gi).or_default().push((off, count));
            }
        }

        let mut plan: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
        for (gi, mut spans) in excl {
            spans.sort_unstable();
            let mut segs: Vec<(usize, usize)> = Vec::new();
            let mut pos = 0usize;
            for (a, c) in spans {
                if a > pos {
                    segs.push((pos, a - pos));
                }
                pos = pos.max(a.saturating_add(c));
            }
            let total = self.totals.get(gi).copied().unwrap_or(0);
            if total > pos {
                segs.push((pos, total - pos));
            }
            plan.insert(gi, segs);
        }

        self.dirty = dirty;
        self.plan = plan.clone();
        self.dirty_serial = self.serial as i64;

        PlanOutput {
            dirty: self.dirty.iter().cloned().collect(),
            plan,
            dirty_serial: self.serial,
        }
    }

    pub fn record_stale(&self, name: &str, key_matches: bool, rec_serial: u64) -> (bool, u64) {
        let changed_s = self.changed.get(name).copied().unwrap_or(0);
        let stale = !key_matches || rec_serial < changed_s;
        (stale, self.serial)
    }

    pub fn stats(&self, builds: u64, errors: u64) -> CurvePassStats {
        CurvePassStats {
            folds: self.folds,
            builds,
            dirty: self.dirty.len(),
            static_count: self.ranges.len(),
            groups: self.totals.len(),
            hidden: self.hidden.len(),
            errors,
        }
    }

    pub fn pass_names(&self, present_names: &[String]) -> Vec<String> {
        let present: BTreeSet<&str> = present_names.iter().map(String::as_str).collect();
        let mut out: BTreeSet<String> = BTreeSet::new();
        for name in self.ranges.keys() {
            if !self.dirty.contains(name) {
                out.insert(name.clone());
            }
        }
        for name in &self.dirty {
            if !self.hidden.contains(name) && present.contains(name.as_str()) {
                out.insert(name.clone());
            }
        }
        out.into_iter().collect()
    }

    // -----------------------------------------------------------------------
    // View motion, navigation & zoom re-tessellation scheduling
    // -----------------------------------------------------------------------

    pub fn note_view_motion(
        &mut self,
        region_ptr: u64,
        view_matrix: [f64; 16],
        view_distance: f64,
        is_perspective: bool,
        now: f64,
    ) -> Option<bool> {
        if !now.is_finite() {
            return None;
        }
        let fp = ViewFingerprint::from_raw(view_matrix, view_distance, is_perspective)?;
        if self.views.get(&region_ptr) != Some(&fp) {
            self.views.insert(region_ptr, fp);
            self.motion_t = now;
            Some(true)
        } else {
            Some(false)
        }
    }

    pub fn note_user_interaction(&mut self, now: f64) -> bool {
        if !now.is_finite() {
            return false;
        }
        self.input_t = now;
        true
    }

    pub fn note_view_wheel(&mut self, over_tabs: bool, now: f64) -> Option<bool> {
        if !now.is_finite() {
            return None;
        }
        if over_tabs {
            return Some(false);
        }
        self.input_t = now;
        Some(true)
    }

    pub fn navigating(&self, now: f64) -> bool {
        if !now.is_finite() {
            return false;
        }
        (now - self.motion_t.max(self.input_t)) < NAV_QUIET_S
    }

    #[allow(clippy::too_many_arguments)]
    pub fn note_view_zoom(
        &mut self,
        region_ptr: u64,
        ppu: f64,
        view: Option<([f64; 16], f64, bool)>,
        doc_key: Option<&str>,
        now: f64,
    ) -> Option<(bool, Option<f64>)> {
        if !now.is_finite() {
            return None;
        }
        if !ppu.is_finite() || ppu <= 0.0 {
            return Some((false, None));
        }
        if let Some((mat, dist, persp)) = view {
            self.note_view_motion(region_ptr, mat, dist, persp, now)?;
        }
        self.pane_ppu.insert(region_ptr, ppu);
        let target = self.pane_ppu.values().copied().fold(0.0_f64, f64::max);
        self.pending_ppu = Some(target);
        if self.armed {
            return Some((false, Some(target)));
        }
        if let Some(done) = self.done_ppu {
            let same_doc = self.done_doc.as_deref() == doc_key;
            let small_step = (target / done).max(done / target) < RETESS_PPU_STEP;
            let deferred_moved = self.done_deferred > 0 && self.done_moved != Some(self.motion_t);
            if same_doc && small_step && !deferred_moved {
                return Some((false, Some(target)));
            }
        }
        self.armed = true;
        Some((true, Some(target)))
    }

    pub fn disarm_retess(&mut self) {
        self.armed = false;
    }

    pub fn retess_tick_begin(
        &mut self,
        live_regions: Option<&[u64]>,
        doc_key: Option<&str>,
        now: f64,
        navigating_override: Option<bool>,
        override_ppu: Option<f64>,
        force_replan: bool,
    ) -> Option<TickAction> {
        if !now.is_finite() {
            return None;
        }
        if navigating_override.unwrap_or_else(|| self.navigating(now)) {
            return Some(TickAction::DeferNav(NAV_QUIET_S));
        }
        if let Some(live) = live_regions {
            let live_set: BTreeSet<u64> = live.iter().copied().collect();
            self.pane_ppu.retain(|k, _| live_set.contains(k));
        }
        let ppu = if let Some(ov) = override_ppu {
            if ov.is_finite() && ov > 0.0 {
                Some(ov)
            } else {
                None
            }
        } else {
            self.pane_ppu
                .values()
                .copied()
                .reduce(f64::max)
                .or(self.pending_ppu)
        };
        let Some(ppu) = ppu.filter(|&v| v.is_finite() && v > 0.0) else {
            self.armed = false;
            return Some(TickAction::Done);
        };
        let needs_replan = force_replan
            || match self.job_ppu {
                None => true,
                Some(jppu) => {
                    self.job_doc.as_deref() != doc_key
                        || (ppu / jppu).max(jppu / ppu) >= RETESS_PPU_STEP
                        || self.job_moved != Some(self.motion_t)
                        || self.job_remaining == 0
                }
            };
        if needs_replan {
            Some(TickAction::Replan(ppu))
        } else {
            Some(TickAction::RunSlice(self.job_ppu.unwrap_or(ppu)))
        }
    }

    pub fn recorded_density(
        &mut self,
        name: &str,
        live_state: Option<MeshDensityState>,
    ) -> Option<u32> {
        let (count, saved) = *self.density.get(name)?;
        if saved != live_state {
            self.density.remove(name);
            return None;
        }
        Some(count)
    }

    pub fn record_density(
        &mut self,
        name: String,
        want: u32,
        live_state: Option<MeshDensityState>,
    ) {
        self.density.insert(name, (want, live_state));
    }

    pub fn retess_plan_queue(
        &mut self,
        ppu: f64,
        doc_key: Option<String>,
        use_visible: bool,
        deferred_mode: bool,
        commit_job: bool,
        candidates: &[RetessCandidate],
    ) -> Option<RetessQueueOutput> {
        if !ppu.is_finite() || ppu <= 0.0 {
            return None;
        }
        for c in candidates {
            if !c.length.is_finite() || !c.display_tol.is_finite() {
                return None;
            }
        }
        let mut out: Vec<RetessQueueItem> = Vec::new();
        let mut deferred: Vec<String> = Vec::new();
        for (idx, c) in candidates.iter().enumerate() {
            let want = screen_segments_for(c.length, ppu);
            let have = self.recorded_density(&c.name, c.mesh_state);
            let finer = match have {
                None => {
                    if c.display_tol * ppu <= SCREEN_PIXEL_TOL {
                        self.density.insert(c.name.clone(), (want, c.mesh_state));
                        continue;
                    }
                    true
                }
                Some(h) => {
                    if !should_retessellate(h, want) {
                        continue;
                    }
                    want > h
                }
            };
            let on = !use_visible || c.visible;
            if deferred_mode {
                if !finer {
                    continue;
                }
                if !on {
                    deferred.push(c.name.clone());
                    continue;
                }
            }
            let prio = (if on { 0 } else { 2 }) + (if finer { 0 } else { 1 });
            out.push(RetessQueueItem {
                prio,
                name: c.name.clone(),
                want,
                candidate_index: idx,
            });
        }
        // Stable sort descending by priority so priority 0 is at the end (popped first).
        out.sort_by_key(|item| std::cmp::Reverse(item.prio));
        if commit_job {
            self.job_ppu = Some(ppu);
            self.job_doc = doc_key;
            self.job_moved = Some(self.motion_t);
            self.job_deferred = deferred.len();
            self.job_remaining = out.len();
        }
        Some(RetessQueueOutput {
            queue: out,
            deferred,
        })
    }

    pub fn retess_tick_finish(
        &mut self,
        remaining: usize,
        doc_key: Option<String>,
        failed: bool,
    ) -> Option<f64> {
        if failed {
            self.job_ppu = None;
            self.job_remaining = 0;
            self.armed = false;
            self.pending_ppu = None;
            return None;
        }
        self.job_remaining = remaining;
        if remaining > 0 {
            return Some(RETESS_SLICE_GAP_S);
        }
        self.done_doc = doc_key;
        self.done_ppu = self.job_ppu;
        self.done_deferred = self.job_deferred;
        self.done_moved = self.job_moved;
        self.job_ppu = None;
        self.armed = false;
        self.pending_ppu = None;
        None
    }

    pub fn forget_densities(&mut self) {
        self.density.clear();
        self.done_doc = None;
        self.done_ppu = None;
        self.job_ppu = None;
        self.job_doc = None;
        self.job_remaining = 0;
    }
}
