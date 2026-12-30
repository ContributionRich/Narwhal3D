//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Split` of curves: by cutting curves, or at picked points (`Point`). MEASURED from the
//! retired `commands.py` `SplitCmd` and the reference (prompts "Select objects to split" ->
//! "Select cutting objects ( Point )"; a curve touched by a circle splits in two, "One curve
//! split into 2 pieces."; a collinear cutter overlapping part of a line cuts it at both ends of
//! the overlap, 3 pieces; every piece is a new object).
//!
//! The host feeds the exact NURBS form of every object to split once the objects are chosen
//! (`nc_session_feed_curve`; a surface as `NC_CURVE_NOT_A_CURVE`, with
//! `NC_CURVE_SINGLE_SURFACE` when it is one single surface), and of every cutting object after
//! the cutters are chosen. Rust solves every cut parameter on that exact data: the crossings
//! (`curvex::curve_curve_hits`), a cutter end lying on the curve (exact snap), a collinear
//! overlap (both ends cut, `curvex_cut_policy::overlap_cut_params`), and closest points for
//! `Point`. Rust plans final intervals and seam wrapping; the host only cuts them and
//! replaces it, in one Undo record. Surfaces -- cut by curves, or along isocurves
//! (`Isocurve`, `Direction`, `Shrink`) -- are split by the host's exact surface kernel; Rust
//! owns their steps, options, refusals and the message.

use crate::curve_input::{CurveData, CURVE_HOST_SPLITS_EXACT, CURVE_SINGLE_SURFACE};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    Arg, Context, Descriptor, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use narwhal_pure_core::curvex::{curve_curve_hits, NurbsView};
use narwhal_pure_core::curvex_cut_policy::{
    dedupe_params, extend_line_cutter_nurbs_hits, overlap_cut_params, plan_splits,
    snap_to_cutter_ends,
};
use narwhal_pure_core::nearest::{search, Nurbs};
use std::sync::{Arc, OnceLock};

const NAME: &str = "Split";
/// MEASURED (reference): the first prompt has no "Press Enter when done".
pub const SELECT: &str = "Select objects to split:";
pub const CUTTERS: &str = "Select cutting objects:";
/// MEASURED (research_all_13 #167): the `Point` prompt lists no options.
pub const POINT_PROMPT: &str = "Point to split curve. Press Enter when done:";
/// OURS: the Isocurve prompt collects surface points with Direction and Shrink.
pub const ISOCURVE_PROMPT: &str = "Split point on surface. Press Enter when done:";
/// MEASURED `commands._SURFACE_REFUSAL` for splitting.
const SURFACE_REFUSAL: &str = ": splitting POLYSURFACES and solids is not implemented yet -- \
single surfaces, planar or curved, are exact, but the only polysurface splitter available here \
is mesh-derived and would facet it";

/// OURS (the retired `bridge.split_curve` default): the crossing tolerance.
pub const CUT_TOL: f64 = 1e-6;
/// MEASURED `intersect.curve_curve` recursion depth and `_OVERLAP_SAMPLES` / run length.
pub(crate) const HIT_DEPTH: usize = 40;
const OVERLAP_SAMPLES: usize = 120;
const OVERLAP_RUN: usize = 3;

/// `NcDivideState.role` for Split.
pub const ROLE_SELECT: u32 = 0;
/// Point picks on the curves (`Point`).
pub const ROLE_POINTS: u32 = 1;
/// Feed `names[curve_count]` with `nc_session_feed_curve`, in order.
pub const ROLE_CURVES: u32 = 2;
/// Point picks on the one surface (`Isocurve`): the host snaps them to `names[0]`.
pub const ROLE_ISOCURVE: u32 = 3;
/// A value sub-prompt (Direction) is open during the picks: typed text only.
pub const ROLE_OPTION: u32 = 4;

/// `NcDivideState.flags` for Split.
pub const SPLIT_POINT: u32 = 1;
pub const SPLIT_ISOCURVE: u32 = 2;
pub const SPLIT_SHRINK: u32 = 4;
pub const SPLIT_DIRECTION_V: u32 = 8;
pub const SPLIT_DIRECTION_BOTH: u32 = 16;

/// Effect item kinds (`[kind, row count, final curve piece count]` rows).
pub const ITEM_CURVE: u32 = 0;
pub const ITEM_SURFACE: u32 = 1;
pub const ITEM_ISOCURVE: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Cut,
    Point,
    Isocurve,
}

/// One object the host splits.
#[derive(Clone, Debug, PartialEq)]
pub struct SplitItem {
    pub name: String,
    pub kind: u32,
    /// `ITEM_CURVE`: final [start, end, wrap] intervals on the fed NURBS form.
    /// A wrap joins [start, domain end] then [domain start, end]; one row per piece.
    /// `ITEM_ISOCURVE`: the picked points. Else empty.
    pub rows: Vec<[f64; 3]>,
}

/// The report, in the order of the objects to split.
#[derive(Clone, Debug, PartialEq)]
pub enum Slot {
    /// `items[i]`: its outcome comes from the host.
    Item(usize),
    Note(String),
    /// Not crossed by the cutting objects.
    Untouched(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SplitRequest {
    /// The items' names, then (for surface items) the cutting curves.
    pub names: Vec<String>,
    pub items: Vec<SplitItem>,
    pub slots: Vec<Slot>,
    pub mode: Mode,
    pub flags: u32,
}

impl SplitRequest {
    /// `[items, mode, flags]`, then `[kind, rows, curve piece count]` and its rows.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mode = match self.mode {
            Mode::Cut => 0.0,
            Mode::Point => 1.0,
            Mode::Isocurve => 2.0,
        };
        let mut rows = vec![[self.items.len() as f64, mode, f64::from(self.flags)]];
        for item in &self.items {
            rows.push([
                f64::from(item.kind),
                item.rows.len() as f64,
                if item.kind == ITEM_CURVE {
                    item.rows.len() as f64
                } else {
                    0.0
                },
            ]);
            rows.extend_from_slice(&item.rows);
        }
        rows
    }
}

fn descriptor_of(
    steps: Vec<(String, StepKind)>,
    options: Vec<OptionSpec>,
    points: bool,
) -> Descriptor {
    Descriptor {
        name: NAME.into(),
        steps,
        variable_points: points,
        options,
        preselect_names: usize::from(!points),
        cancel_on_empty_set: true,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }
}

fn shrink_option() -> OptionSpec {
    OptionSpec {
        name: "Shrink".into(),
        kind: OptionKind::Toggle,
        default: Some(Value::Bool(false)),
    }
}

pub fn descriptor() -> Arc<Descriptor> {
    static SPLIT: OnceLock<Arc<Descriptor>> = OnceLock::new();
    SPLIT
        .get_or_init(|| {
            let mode = |name: &str| OptionSpec {
                name: name.into(),
                kind: OptionKind::Mode,
                default: None,
            };
            let mut d = descriptor_of(
                vec![
                    (SELECT.into(), StepKind::ObjectsMulti),
                    (CUTTERS.into(), StepKind::ObjectsMulti),
                ],
                vec![
                    mode("Point"),
                    mode("Isocurve"),
                    shrink_option(),
                    mode("EdgeLoop"),
                ],
                false,
            );
            // MEASURED (reference): "Select objects to split ( Point  Isocurve  EdgeLoop )";
            // the cutter step keeps our Point/Isocurve/Shrink list.
            d.step_options = vec![vec![0, 1, 3], vec![0, 1, 2]];
            Arc::new(d)
        })
        .clone()
}

fn point_descriptor() -> Arc<Descriptor> {
    static POINT: OnceLock<Arc<Descriptor>> = OnceLock::new();
    POINT
        .get_or_init(|| {
            Arc::new(descriptor_of(
                vec![(POINT_PROMPT.into(), StepKind::Point)],
                Vec::new(),
                true,
            ))
        })
        .clone()
}

fn isocurve_descriptor() -> Arc<Descriptor> {
    static ISO: OnceLock<Arc<Descriptor>> = OnceLock::new();
    ISO.get_or_init(|| {
        let direction = OptionSpec {
            name: "Direction".into(),
            kind: OptionKind::Enum(vec!["U".into(), "V".into(), "Both".into()]),
            default: Some(Value::Text("U".into())),
        };
        Arc::new(descriptor_of(
            vec![(ISOCURVE_PROMPT.into(), StepKind::Point)],
            vec![direction, shrink_option()],
            true,
        ))
    })
    .clone()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SplitState {
    mode: Mode,
    /// The objects to split, once chosen (step 0 done).
    targets: Option<Vec<String>>,
    target_data: Vec<CurveData>,
    cutters: Option<Vec<String>>,
    cutter_data: Vec<CurveData>,
}

fn names_of(arg: Option<&Arg>) -> Vec<String> {
    match arg {
        Some(Arg::Names(n)) => n.clone(),
        Some(Arg::Text(n)) if !n.is_empty() => vec![n.clone()],
        _ => Vec::new(),
    }
}

impl SplitState {
    fn sync(&mut self, protocol: &Protocol) {
        if self.targets.is_none() && self.mode == Mode::Cut && protocol.step_index >= 1 {
            self.targets = Some(names_of(protocol.args.first()));
        }
    }

    /// The names the host must feed now (empty when it need not feed).
    fn wanted(&self, protocol: &Protocol) -> (Vec<String>, usize) {
        let mut probe = self.clone();
        probe.sync(protocol);
        if let Some(t) = &probe.targets {
            if probe.target_data.len() < t.len() {
                return (t.clone(), probe.target_data.len());
            }
        }
        if let Some(c) = &probe.cutters {
            if probe.cutter_data.len() < c.len() {
                return (c.clone(), probe.cutter_data.len());
            }
        }
        (Vec::new(), 0)
    }

    pub fn role(&self, protocol: &Protocol) -> u32 {
        if !self.wanted(protocol).0.is_empty() {
            return ROLE_CURVES;
        }
        match self.mode {
            Mode::Point | Mode::Isocurve if protocol.has_pending_option() => ROLE_OPTION,
            Mode::Cut => ROLE_SELECT,
            Mode::Point => ROLE_POINTS,
            Mode::Isocurve => ROLE_ISOCURVE,
        }
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        self.sync(protocol);
        if let Input::Cancel = input {
            return Ok(Step::finish(Some(format!("{NAME} cancelled"))));
        }
        if self.role(protocol) == ROLE_CURVES {
            return Err(Error::Unsupported);
        }
        let line = match input {
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
            _ => return Err(Error::Unsupported),
        };
        let (step, event) = protocol.feed_text_with_option_event(line, ctx);
        if self.mode != Mode::Cut {
            if matches!(step.next, crate::protocol::Next::Execute) && protocol.args.is_empty() {
                return Ok(Step::finish(Some(format!("{NAME} cancelled"))));
            }
            return Ok(step);
        }
        if let Some(OptionEvent::Mode(name)) = event {
            return Ok(Step::stay(self.on_mode(protocol, &name)));
        }
        if matches!(step.next, crate::protocol::Next::Execute) {
            // The cutters are chosen: their exact data is asked for next.
            self.cutters = Some(names_of(protocol.args.get(1)));
            return Ok(Step::stay(step.message));
        }
        self.sync(protocol);
        Ok(step)
    }

    /// MEASURED `SplitCmd.on_mode`.
    fn on_mode(&mut self, protocol: &mut Protocol, name: &str) -> Option<String> {
        if name == "EdgeLoop" {
            return Some(format!("{NAME}: EdgeLoop is not implemented yet"));
        }
        let targets = self.targets.clone().unwrap_or_default();
        if name == "Point" {
            if protocol.step_index != 1 {
                return Some(format!("{NAME}: select the curves to split first"));
            }
            if targets.is_empty() || !self.target_data.iter().all(CurveData::is_curve) {
                return Some(format!("{NAME}: Point splits curves only"));
            }
            self.mode = Mode::Point;
            *protocol = Protocol::new(point_descriptor());
            return None;
        }
        if protocol.step_index != 1 || targets.is_empty() {
            return Some(format!("{NAME}: select the surface to split first"));
        }
        if targets.len() != 1 {
            return Some(format!("{NAME}: Isocurve splits one surface at a time"));
        }
        let data = &self.target_data[0];
        if !data.exists() {
            return Some(format!("No object named {}", crate::text::repr(&data.name)));
        }
        if data.is_curve() {
            return Some(format!("{NAME}: Isocurve splits surfaces only"));
        }
        if data.flags & CURVE_SINGLE_SURFACE == 0 {
            return Some(format!("{}{SURFACE_REFUSAL}", data.name));
        }
        let shrink = protocol.option_value("Shrink").cloned();
        self.mode = Mode::Isocurve;
        *protocol = Protocol::new(isocurve_descriptor());
        if let Some(v) = shrink {
            protocol.set_option_value("Shrink", v);
        }
        None
    }

    /// The point-pick prompts (the protocol would number the points).
    pub fn prompt(&self, protocol: &Protocol) -> Option<String> {
        let label = match self.mode {
            Mode::Cut => return None,
            Mode::Point => POINT_PROMPT,
            Mode::Isocurve => ISOCURVE_PROMPT,
        };
        (!protocol.has_pending_option()).then(|| protocol.prompt_with_base(Some(label)))
    }

    /// One fed object, in the order asked; the last cutter runs the command.
    pub fn feed_curve(&mut self, protocol: &Protocol, curve: CurveData) -> Result<Step, Error> {
        self.sync(protocol);
        let (names, at) = self.wanted(protocol);
        if names.get(at) != Some(&curve.name) {
            return Err(if names.is_empty() {
                Error::Unsupported
            } else {
                Error::Malformed
            });
        }
        let targets_done = self.targets.as_ref().map(Vec::len) == Some(self.target_data.len());
        if targets_done {
            self.cutter_data.push(curve);
            if self.cutter_data.len() == names.len() {
                return Ok(Step::execute());
            }
        } else {
            self.target_data.push(curve);
        }
        Ok(Step::stay(None))
    }

    fn flags(&self, protocol: &Protocol) -> u32 {
        let mut flags = match self.mode {
            Mode::Cut => 0,
            Mode::Point => SPLIT_POINT,
            Mode::Isocurve => SPLIT_ISOCURVE,
        };
        if matches!(protocol.option_value("Shrink"), Some(Value::Bool(true))) {
            flags |= SPLIT_SHRINK;
        }
        match protocol.option_value("Direction") {
            Some(Value::Text(d)) if d == "V" => flags |= SPLIT_DIRECTION_V,
            Some(Value::Text(d)) if d == "Both" => flags |= SPLIT_DIRECTION_BOTH,
            _ => {}
        }
        flags
    }

    pub fn snapshot(&self, protocol: &Protocol) -> crate::divide::DivideSnapshot {
        let (wanted, at) = self.wanted(protocol);
        let names = if wanted.is_empty() {
            self.targets
                .clone()
                .unwrap_or_else(|| names_of(protocol.args.first()))
        } else {
            wanted
        };
        crate::divide::DivideSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            role: self.role(protocol),
            flags: self.flags(protocol),
            curve_count: at,
            value: 0.0,
            names,
        }
    }

    fn points(protocol: &Protocol) -> Vec<[f64; 3]> {
        protocol
            .args
            .iter()
            .filter_map(|a| match a {
                Arg::Point(p) => Some(*p),
                _ => None,
            })
            .collect()
    }

    /// MEASURED `SplitCmd.execute` / `_split_at_points` / `_split_at_isocurves`.
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        let flags = self.flags(protocol);
        let mut items = Vec::new();
        let mut slots = Vec::new();
        let mut extra = Vec::new();
        match self.mode {
            Mode::Isocurve => {
                let name = self.target_data[0].name.clone();
                let rows = Self::points(protocol);
                items.push(SplitItem {
                    name,
                    kind: ITEM_ISOCURVE,
                    rows,
                });
                slots.push(Slot::Item(0));
            }
            Mode::Point => {
                let points = Self::points(protocol);
                for data in self.target_data.iter().filter(|d| d.is_curve()) {
                    match point_params(data, &points) {
                        Ok(Some(params)) => {
                            slots.push(Slot::Item(items.len()));
                            items.push(curve_item(data, params));
                        }
                        Ok(None) => slots.push(Slot::Note(format!(
                            "{}: the points are at its ends",
                            data.name
                        ))),
                        Err(why) => slots.push(Slot::Note(format!("{}: {why}", data.name))),
                    }
                }
            }
            Mode::Cut => {
                for c in &self.cutter_data {
                    if !c.exists() {
                        return Err(format!("No object named {}", crate::text::repr(&c.name)));
                    }
                    if !c.is_curve() || c.nurbs().is_none() {
                        return Err(format!(
                            "{NAME}: {} is not a curve -- splitting with a surface is not \
                             implemented yet",
                            c.name
                        ));
                    }
                }
                let mut surfaces = false;
                for data in &self.target_data {
                    if !data.exists() {
                        slots.push(Slot::Note(format!(
                            "no object named {}",
                            crate::text::repr(&data.name)
                        )));
                        continue;
                    }
                    if !data.is_curve() {
                        if data.flags & (CURVE_SINGLE_SURFACE | CURVE_HOST_SPLITS_EXACT) == 0 {
                            slots.push(Slot::Note(format!("{}{SURFACE_REFUSAL}", data.name)));
                            continue;
                        }
                        surfaces = true;
                        slots.push(Slot::Item(items.len()));
                        items.push(SplitItem {
                            name: data.name.clone(),
                            kind: ITEM_SURFACE,
                            rows: Vec::new(),
                        });
                        continue;
                    }
                    let mine: Vec<&CurveData> = self
                        .cutter_data
                        .iter()
                        .filter(|c| c.name.to_lowercase() != data.name.to_lowercase())
                        .collect();
                    match cut_params(data, &mine, CUT_TOL) {
                        Ok(Some(params)) => {
                            slots.push(Slot::Item(items.len()));
                            items.push(curve_item(data, params));
                        }
                        Ok(None) => slots.push(Slot::Untouched(data.name.clone())),
                        Err(why) => slots.push(Slot::Note(format!("{}: {why}", data.name))),
                    }
                }
                if surfaces {
                    extra = self.cutter_data.iter().map(|c| c.name.clone()).collect();
                }
            }
        }
        let request = SplitRequest {
            names: items.iter().map(|i| i.name.clone()).chain(extra).collect(),
            items,
            slots,
            mode: self.mode,
            flags,
        };
        if request.items.is_empty() {
            return Err(compose(&request, &[]).unwrap_or_default());
        }
        Ok(Payload::CreateSplit(request))
    }
}

fn curve_item(data: &CurveData, params: Vec<[f64; 3]>) -> SplitItem {
    SplitItem {
        name: data.name.clone(),
        kind: ITEM_CURVE,
        rows: params,
    }
}

pub(crate) fn view(c: &CurveData) -> NurbsView<'_> {
    NurbsView {
        order: c.degree + 1,
        knots: &c.knots,
        cvs: &c.cvs,
        rational: c.rational,
    }
}

/// Final intervals, including the seam rejoin, or `None` when no cut is interior.
fn planned(
    t0: f64,
    t1: f64,
    closed: bool,
    params: &[f64],
) -> Result<Option<Vec<[f64; 3]>>, String> {
    let bad = |_| "the cut parameters are not finite".to_owned();
    let plan = plan_splits(t0, t1, closed, true, params).map_err(bad)?;
    if plan.interior_cuts.is_empty() {
        return Ok(None);
    }
    let mut ends = vec![t0];
    ends.extend_from_slice(&plan.interior_cuts);
    ends.push(t1);
    let mut rows: Vec<[f64; 3]> = ends.windows(2).map(|w| [w[0], w[1], 0.0]).collect();
    if plan.rejoin_seam {
        let last = rows.pop().expect("interior cut has a tail");
        rows[0] = [last[0], rows[0][1], 1.0];
    }
    Ok(Some(rows))
}

/// MEASURED `SplitCmd._split_at_points`: each point's closest parameter on the curve.
pub fn point_params(
    curve: &CurveData,
    points: &[[f64; 3]],
) -> Result<Option<Vec<[f64; 3]>>, String> {
    let nurbs = curve.nurbs().ok_or("it has no NURBS form")?;
    let (t0, t1) = nurbs.domain();
    let params: Vec<f64> = points
        .iter()
        .map(|p| search(&nurbs, *p, curve.closed()).t)
        .collect();
    planned(t0, t1, curve.closed(), &params)
}

/// MEASURED `intersect._detect_overlap`: the sampled parameter interval of `a` lying on `b`
/// (a run of at least three samples within `tol`), or `None`.
pub(crate) fn detect_overlap(a: &CurveData, b: &CurveData, tol: f64) -> Option<(f64, f64)> {
    let (na, nb) = (a.nurbs()?, b.nurbs()?);
    let (t0, t1) = na.domain();
    let at = |i: usize| t0 + (t1 - t0) * i as f64 / OVERLAP_SAMPLES as f64;
    let (mut best_i, mut best_len, mut cur_i, mut cur_len) = (0, 0, 0, 0);
    for i in 0..=OVERLAP_SAMPLES {
        if search(&nb, na.point(at(i)), b.closed()).distance <= tol {
            if cur_len == 0 {
                cur_i = i;
            }
            cur_len += 1;
            if cur_len > best_len {
                (best_len, best_i) = (cur_len, cur_i);
            }
        } else {
            cur_len = 0;
        }
    }
    (best_len >= OVERLAP_RUN).then(|| (at(best_i), at(best_i + best_len - 1)))
}

/// MEASURED `intersect.split_curve_by`: the cut parameters of `curve` by `cutters`, or `None`
/// when nothing cuts it inside.
pub fn cut_params(
    curve: &CurveData,
    cutters: &[&CurveData],
    tol: f64,
) -> Result<Option<Vec<[f64; 3]>>, String> {
    let (t0, t1, params) = raw_cut_params(curve, cutters, tol)?;
    planned(t0, t1, curve.closed(), &params)
}

/// Cut parameters computed for `Trim`, plus whether any cutter was non-line (not extendable).
pub(crate) struct CutValues {
    pub params: Option<Vec<f64>>,
    pub saw_non_line: bool,
}

/// The deduplicated cut parameters (not intervals), or `None` when no cut is interior
/// (closed-curve seam rule). `Trim` plans its own kept spans from these.
pub fn cut_values(
    curve: &CurveData,
    cutters: &[&CurveData],
    tol: f64,
) -> Result<Option<Vec<f64>>, String> {
    cut_values_with_extend(curve, cutters, tol, false).map(|r| r.params)
}

/// Like [`cut_values`], optionally extending line cutters (`ExtendCuttingLines=Yes`).
pub(crate) fn cut_values_with_extend(
    curve: &CurveData,
    cutters: &[&CurveData],
    tol: f64,
    extend_cutting_lines: bool,
) -> Result<CutValues, String> {
    let (t0, t1, params, saw_non_line) =
        raw_cut_params_with_extend(curve, cutters, tol, extend_cutting_lines)?;
    let bad = |_| "the cut parameters are not finite".to_owned();
    let plan = plan_splits(t0, t1, curve.closed(), true, &params).map_err(bad)?;
    if plan.interior_cuts.is_empty() {
        return Ok(CutValues {
            params: None,
            saw_non_line,
        });
    }
    let deduped = dedupe_params(t0, t1, &params).map_err(bad)?;
    Ok(CutValues {
        params: Some(deduped),
        saw_non_line,
    })
}

/// The curve's domain and every raw cut parameter the cutters make on it.
fn raw_cut_params(
    curve: &CurveData,
    cutters: &[&CurveData],
    tol: f64,
) -> Result<(f64, f64, Vec<f64>), String> {
    let (t0, t1, params, _) = raw_cut_params_with_extend(curve, cutters, tol, false)?;
    Ok((t0, t1, params))
}

/// The curve's domain, raw cut parameters, and whether any cutter was non-line when
/// `extend_cutting_lines` is `true`.
fn raw_cut_params_with_extend(
    curve: &CurveData,
    cutters: &[&CurveData],
    tol: f64,
    extend_cutting_lines: bool,
) -> Result<(f64, f64, Vec<f64>, bool), String> {
    let nurbs = curve.nurbs().ok_or("it has no NURBS form")?;
    let (t0, t1) = nurbs.domain();
    let bad = |_| "the cut parameters are not finite".to_owned();
    let mut params = Vec::new();
    let mut saw_non_line = false;
    for cutter in cutters {
        let Some(cn) = cutter.nurbs() else { continue };
        let hits = if extend_cutting_lines {
            let (ext_hits, extended) =
                extend_line_cutter_nurbs_hits(view(curve), view(cutter), true, tol, HIT_DEPTH)
                    .map_err(|_| {
                        format!("the intersection refuses the pair with {}", cutter.name)
                    })?;
            if extended {
                if ext_hits.is_empty() {
                    continue;
                }
                let (c0, c1) = cn.domain();
                let ends: Vec<(f64, f64)> = [c0, c1]
                    .iter()
                    .map(|&t| {
                        let r = search(&nurbs, cn.point(t), curve.closed());
                        (r.t, r.distance)
                    })
                    .collect();
                let hit_t: Vec<f64> = ext_hits.iter().map(|h| h.t_a).collect();
                params.extend(snap_to_cutter_ends(t0, t1, tol, &hit_t, &ends).map_err(bad)?);
                continue;
            }
            saw_non_line = true;
            ext_hits
        } else {
            curve_curve_hits(view(curve), view(cutter), tol, HIT_DEPTH)
                .ok_or_else(|| format!("the intersection refuses the pair with {}", cutter.name))?
        };
        let overlap = detect_overlap(curve, cutter, tol);
        if overlap.is_none() && hits.is_empty() {
            continue;
        }
        let (c0, c1) = cn.domain();
        let ends: Vec<(f64, f64)> = [c0, c1]
            .iter()
            .map(|&t| {
                let r = search(&nurbs, cn.point(t), curve.closed());
                (r.t, r.distance)
            })
            .collect();
        let hit_t: Vec<f64> = hits
            .iter()
            .map(|h| refine_tangent(&nurbs, &cn, h.t_a, h.t_b, tol))
            .collect();
        params.extend(match overlap {
            None => snap_to_cutter_ends(t0, t1, tol, &hit_t, &ends).map_err(bad)?,
            Some((lo, hi)) => {
                overlap_cut_params(t0, t1, tol, lo, hi, OVERLAP_SAMPLES, &hit_t, &ends)
                    .map_err(bad)?
            }
        });
    }
    Ok((t0, t1, params, saw_non_line))
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// OURS: a tangent touch located exactly. The subdivision answer at a tangency is only good to
/// the span size at the depth limit (~1e-9), where the crossing Newton step is singular. Here
/// the touch is solved as the point where `b`'s foot is reached perpendicularly and the two
/// tangents are parallel -- `(a - b) . b' = 0`, `(a' x b') . w = 0` with `w` the normal of
/// `b`'s osculating plane (or `a`'s when `b` is straight) -- a system that stays regular at a
/// tangency of two curves of different curvature. A transversal hit is returned unchanged, and
/// so is any answer that leaves the curves farther apart than `tol` or moves farther than the
/// subdivision's own uncertainty.
fn refine_tangent(a: &Nurbs<'_>, b: &Nurbs<'_>, t: f64, s: f64, tol: f64) -> f64 {
    let ([_, a1, a2], [_, b1, b2]) = (a.derivatives(t), b.derivatives(s));
    let (la, lb) = (dot(a1, a1).sqrt(), dot(b1, b1).sqrt());
    if la == 0.0 || lb == 0.0 || dot(cross(a1, b1), cross(a1, b1)).sqrt() > TANGENT_SIN * la * lb {
        return t;
    }
    let mut w = cross(b1, b2);
    if dot(w, w).sqrt() <= 1e-12 * lb * lb * lb {
        w = cross(a1, a2);
    }
    let lw = dot(w, w).sqrt();
    if lw == 0.0 {
        return t; // two straight curves: an overlap, not a touch
    }
    let w = [w[0] / lw, w[1] / lw, w[2] / lw];
    let ((ta0, ta1), (tb0, tb1)) = (a.domain(), b.domain());
    let f = |t: f64, s: f64| {
        let ([pa, da, _], [pb, db, _]) = (a.derivatives(t), b.derivatives(s));
        [dot(sub(pa, pb), db), dot(cross(da, db), w)]
    };
    let (ha, hb) = (1e-7 * (ta1 - ta0), 1e-7 * (tb1 - tb0));
    let (mut x, mut y) = (t, s);
    for _ in 0..MAX_REFINE {
        let r = f(x, y);
        let (rx, ry) = (f(x + ha, y), f(x, y + hb));
        let j = [
            [(rx[0] - r[0]) / ha, (ry[0] - r[0]) / hb],
            [(rx[1] - r[1]) / ha, (ry[1] - r[1]) / hb],
        ];
        let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
        if det == 0.0 || !det.is_finite() {
            return t;
        }
        let dx = (r[0] * j[1][1] - r[1] * j[0][1]) / det;
        let dy = (j[0][0] * r[1] - j[1][0] * r[0]) / det;
        x = (x - dx).clamp(ta0, ta1);
        y = (y - dy).clamp(tb0, tb1);
        if dx.abs() <= 1e-16 * (ta1 - ta0) && dy.abs() <= 1e-16 * (tb1 - tb0) {
            break;
        }
    }
    let gap = sub(a.point(x), b.point(y));
    if !x.is_finite() || dot(gap, gap).sqrt() > tol || (x - t).abs() > 1e-6 * (ta1 - ta0) {
        return t;
    }
    x
}

/// OURS: hits with tangents closer than this (sine of the angle) are refined as touches.
const TANGENT_SIN: f64 = 1e-6;
const MAX_REFINE: usize = 40;

/// One host outcome line: the pieces made (0 = unchanged), or `!` and a refusal.
enum Outcome<'a> {
    Pieces(usize),
    Refused(&'a str),
}

fn outcomes<'a>(request: &SplitRequest, text: &'a str) -> Option<Vec<Outcome<'a>>> {
    let lines: Vec<&str> = if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    };
    if lines.len() != request.items.len() {
        return None;
    }
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(why) = line.strip_prefix('!') {
            out.push(Outcome::Refused(why));
            continue;
        }
        let n: usize = line.parse().ok()?;
        if n == 1 || n.to_string() != line {
            return None;
        }
        out.push(Outcome::Pieces(n));
    }
    Some(out)
}

/// The final message from the host's outcome lines (`text`, one per item; see `outcomes`).
fn compose(request: &SplitRequest, results: &[Outcome<'_>]) -> Option<String> {
    let (mut done, mut pieces, mut curves, mut surfaces) = (0usize, 0usize, 0usize, 0usize);
    let mut notes = Vec::new();
    let mut untouched = Vec::new();
    for slot in &request.slots {
        match slot {
            Slot::Note(n) => notes.push(n.clone()),
            Slot::Untouched(n) => untouched.push(n.clone()),
            Slot::Item(i) => {
                let item = request.items.get(*i)?;
                match results.get(*i)? {
                    Outcome::Refused(why) if item.kind == ITEM_ISOCURVE => {
                        return Some((*why).to_owned());
                    }
                    Outcome::Refused(why) => notes.push((*why).to_owned()),
                    Outcome::Pieces(0) if item.kind == ITEM_ISOCURVE => notes.push(format!(
                        "{}: isocurve did not separate the surface",
                        item.name
                    )),
                    Outcome::Pieces(0) => untouched.push(item.name.clone()),
                    Outcome::Pieces(n) => {
                        done += 1;
                        pieces += n;
                        if item.kind == ITEM_CURVE {
                            curves += 1;
                        } else {
                            surfaces += 1;
                        }
                    }
                }
            }
        }
    }
    if !untouched.is_empty() {
        notes.push(format!(
            "not crossed by the cutting objects: {}",
            untouched.join(", ")
        ));
    }
    let notes = if notes.is_empty() {
        String::new()
    } else {
        format!(" ({})", notes.join("; "))
    };
    if done == 0 {
        return Some(format!("{NAME}: nothing was split{notes}"));
    }
    // MEASURED: "One curve split into 2 pieces."; OURS: the plural and the surface nouns.
    let noun = match (curves, surfaces) {
        (_, 0) => "curve",
        (0, _) => "surface",
        _ => "object",
    };
    let head = if done == 1 {
        format!("One {noun}")
    } else {
        format!("{done} {noun}s")
    };
    Some(format!("{head} split into {pieces} pieces{notes}."))
}

/// The APPLIED (or FAILED) message: `text` holds one line per item, `"<pieces>"` (0 when the
/// object was left unchanged) or `"!<refusal>"`.
pub fn applied_message(request: &SplitRequest, text: &str) -> Option<String> {
    let results = outcomes(request, text)?;
    compose(request, &results)
}

/// Whether `text` reports at least one split object (an APPLIED outcome must).
pub fn changed(request: &SplitRequest, text: &str) -> bool {
    outcomes(request, text)
        .is_some_and(|r| r.iter().any(|o| matches!(o, Outcome::Pieces(n) if *n >= 2)))
}

#[cfg(test)]
#[path = "split/parity.rs"]
mod parity;
