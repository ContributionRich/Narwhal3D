//! Bounded `HandleCurve` `PersistentClose` and `Sharp` state, prompt-transition,
//! control-net, and seam-continuity specification fixtures (#198, parent #42).
//!
//! This module does not alter `narwhal3d/handlecurve.py` or `narwhal3d/commands.py`.
//! It captures the bounded state machine, prompt transitions, exact cubic Bezier
//! control-net/knot layout, and independent hand-computed test fixtures prior to
//! runtime wiring. Its `Open` and `SmoothClosed` control nets and knots must stay
//! bit-identical to the R4 (`#183`) numeric port
//! [`crate::handlecurve::plan_handle_curve`] (the measured Python baseline), which
//! a test enforces; only the `Sharp` seam rule is new here.
use crate::detmath::DetMath;

use std::fmt;

/// Bounded interactive session capacity, shared with
/// [`crate::handlecurve::plan_handle_curve`] so the two limits cannot diverge.
pub const MAX_ANCHOR_PAIRS: usize = crate::handlecurve::MAX_ANCHOR_PAIRS;

/// OURS: geometric degeneracy threshold for handle and anchor coincidence.
pub const DEGENERATE_TOL: f64 = 1e-12;

/// Default `AutoClose` proximity tolerance matching `_document_tolerance` fallback.
pub const DEFAULT_AUTO_CLOSE_TOL: f64 = 0.01;

/// Closure / seam mode for a `HandleCurve` control net.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeamMode {
    /// Open `n - 1`-span chained cubic Bezier curve.
    Open,
    /// Closed `n`-span non-periodic clamped curve with parametric `C1` seam (`I_0 = 2 * A_0 - H_0`).
    SmoothClosed,
    /// Closed `n`-span non-periodic clamped curve whose seam permits a `G0` kink at `A_0` (and permits zero kink angle when handles align).
    SharpClosed,
}

/// One `(anchor, outgoing_handle)` pair in a `HandleCurve` sequence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorHandle {
    pub anchor: [f64; 3],
    pub handle: [f64; 3],
}

/// Complete non-rational cubic NURBS control-net and openNURBS knot layout.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlNetSpec {
    pub degree: u32,
    pub is_closed: bool,
    pub is_periodic: bool,
    pub seam_mode: SeamMode,
    pub span_count: usize,
    pub controls: Vec<[f64; 3]>,
    pub knots: Vec<f64>,
}

/// Explicit specification error / refusal reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecError {
    NonFiniteCoordinate,
    InvalidTolerance,
    TooManyPairs,
    MissingHandleForAnchor,
    TooFewPairs,
    DegenerateClosingSpan,
    SessionAlreadyFinished,
}

impl fmt::Display for SpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::NonFiniteCoordinate => "non-finite coordinate",
            Self::InvalidTolerance => "tolerance must be finite and positive",
            Self::TooManyPairs => "anchor pair limit exceeded",
            Self::MissingHandleForAnchor => "pick a handle for every curve point",
            Self::TooFewPairs => "at least two curve points are required",
            Self::DegenerateClosingSpan => "closing span is degenerate",
            Self::SessionAlreadyFinished => "session is already finished",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for SpecError {}

/// Terminal or active status of a `HandleCurve` session.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionStatus {
    Active,
    Committed(ControlNetSpec),
    Refused(SpecError),
    Cancelled,
}

/// Bounded interactive inputs driving the `HandleCurve` state machine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CommandEvent {
    PickPoint([f64; 3]),
    /// `None` flips the toggle (bare `AutoClose`); `Some(v)` sets `AutoClose=Yes/No`.
    ToggleAutoClose(Option<bool>),
    /// `None` flips the toggle (bare `PersistentClose`); `Some(v)` sets `Yes/No`.
    TogglePersistentClose(Option<bool>),
    Close,
    Sharp,
    Undo,
    Enter,
    Cancel,
}

/// Message and completion state returned by [`HandleCurveSpecSession::apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepOutcome {
    pub message: String,
    pub done: bool,
}

fn is_finite_pt(p: [f64; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn norm(v: [f64; 3]) -> f64 {
    v[0].dhypot(v[1]).dhypot(v[2])
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm(sub(a, b))
}

/// `2.0 * anchor - outgoing` with a separate multiply and subtract (never FMA,
/// never `anchor + (anchor - outgoing)`), bit-identical to the measured Python
/// baseline and [`crate::handlecurve::plan_handle_curve`]; a non-finite
/// (overflowing) reflection is refused.
fn reflect_handle(anchor: [f64; 3], outgoing: [f64; 3]) -> Result<[f64; 3], SpecError> {
    let reflected = [
        2.0 * anchor[0] - outgoing[0],
        2.0 * anchor[1] - outgoing[1],
        2.0 * anchor[2] - outgoing[2],
    ];
    if !is_finite_pt(reflected) {
        return Err(SpecError::NonFiniteCoordinate);
    }
    Ok(reflected)
}

/// Compute `(2/3) * first_anchor + (1/3) * source`, preserving equal coordinates
/// exactly and avoiding unnecessary precision loss or overflow, returning `None`
/// if the result is non-finite or rounds back to `first_anchor`.
fn try_sharp_control(first_anchor: [f64; 3], source: [f64; 3]) -> Option<[f64; 3]> {
    if dist(first_anchor, source) <= DEGENERATE_TOL {
        return None;
    }
    let ctrl = std::array::from_fn(|k| {
        if first_anchor[k] == source[k] {
            first_anchor[k]
        } else {
            let diff = source[k] - first_anchor[k];
            if diff.is_finite() {
                first_anchor[k] + diff / 3.0
            } else {
                first_anchor[k] * (2.0 / 3.0) + source[k] / 3.0
            }
        }
    });
    if !is_finite_pt(ctrl) || ctrl == first_anchor {
        return None;
    }
    Some(ctrl)
}

/// OURS: regular non-singular incoming handle for the `Sharp` closing span.
///
/// Uses `(2 / 3) * A_0 + (1 / 3) * H_{n-1}` when `||A_0 - H_{n-1}|| > DEGENERATE_TOL`
/// and the computed point remains distinct from `A_0`, falling back to
/// `(2 / 3) * A_0 + (1 / 3) * A_{n-1}` otherwise.
fn sharp_closing_incoming_handle(
    first_anchor: [f64; 3],
    last_pair: AnchorHandle,
) -> Result<[f64; 3], SpecError> {
    if let Some(ctrl) = try_sharp_control(first_anchor, last_pair.handle) {
        return Ok(ctrl);
    }
    if let Some(ctrl) = try_sharp_control(first_anchor, last_pair.anchor) {
        return Ok(ctrl);
    }
    Err(SpecError::DegenerateClosingSpan)
}

/// Build the cubic Bezier control net and openNURBS clamped knot vector.
pub fn build_control_net(
    pairs: &[AnchorHandle],
    seam_mode: SeamMode,
) -> Result<ControlNetSpec, SpecError> {
    if pairs.len() < 2 {
        return Err(SpecError::TooFewPairs);
    }
    if pairs.len() > MAX_ANCHOR_PAIRS {
        return Err(SpecError::TooManyPairs);
    }
    for pair in pairs {
        if !is_finite_pt(pair.anchor) || !is_finite_pt(pair.handle) {
            return Err(SpecError::NonFiniteCoordinate);
        }
    }

    let n = pairs.len();
    let closed = !matches!(seam_mode, SeamMode::Open);
    let span_count = if closed { n } else { n - 1 };
    let mut controls = Vec::with_capacity(3 * span_count + 1);

    for i in 0..span_count {
        let j = (i + 1) % n;
        let a0 = pairs[i].anchor;
        let h0 = pairs[i].handle;
        let a1 = pairs[j].anchor;
        let incoming =
            if closed && i + 1 == span_count && matches!(seam_mode, SeamMode::SharpClosed) {
                sharp_closing_incoming_handle(a1, pairs[i])?
            } else {
                reflect_handle(a1, pairs[j].handle)?
            };
        if i == 0 {
            controls.push(a0);
        }
        controls.push(h0);
        controls.push(incoming);
        controls.push(a1);
    }

    if controls.iter().any(|&p| !is_finite_pt(p)) {
        return Err(SpecError::NonFiniteCoordinate);
    }

    let mut knots = Vec::with_capacity(3 * span_count + 3);
    knots.extend([0.0, 0.0, 0.0]);
    for boundary in 1..span_count {
        let knot = boundary as f64 / span_count as f64;
        knots.extend([knot, knot, knot]);
    }
    knots.extend([1.0, 1.0, 1.0]);

    Ok(ControlNetSpec {
        degree: 3,
        is_closed: closed,
        is_periodic: false,
        seam_mode,
        span_count,
        controls,
        knots,
    })
}

/// Evaluate a span `span_idx` at local parameter `local_t in [0.0, 1.0]`.
pub fn eval_span_point(spec: &ControlNetSpec, span_idx: usize, local_t: f64) -> Option<[f64; 3]> {
    if span_idx >= spec.span_count || !local_t.is_finite() {
        return None;
    }
    let base = span_idx * 3;
    let b0 = *spec.controls.get(base)?;
    let b1 = *spec.controls.get(base + 1)?;
    let b2 = *spec.controls.get(base + 2)?;
    let b3 = *spec.controls.get(base + 3)?;
    let s = 1.0 - local_t;
    Some(add(
        add(scale(b0, s * s * s), scale(b1, 3.0 * s * s * local_t)),
        add(
            scale(b2, 3.0 * s * local_t * local_t),
            scale(b3, local_t * local_t * local_t),
        ),
    ))
}

/// Exact power-of-two downscale per coordinate when magnitudes risk difference overflow.
fn span_downscale_axes(controls: &[[f64; 3]; 4]) -> [f64; 3] {
    std::array::from_fn(|k| {
        let max_abs = controls.iter().fold(0.0_f64, |acc, p| acc.max(p[k].abs()));
        if max_abs > 1e290 {
            2.0_f64.dpowi(-10)
        } else {
            1.0
        }
    })
}

/// Evaluate global first derivative `dP/du` on `span_idx` (`u` in `[0, 1]`).
pub fn eval_span_deriv(spec: &ControlNetSpec, span_idx: usize, local_t: f64) -> Option<[f64; 3]> {
    if span_idx >= spec.span_count || !local_t.is_finite() {
        return None;
    }
    let base = span_idx * 3;
    let b0 = *spec.controls.get(base)?;
    let b1 = *spec.controls.get(base + 1)?;
    let b2 = *spec.controls.get(base + 2)?;
    let b3 = *spec.controls.get(base + 3)?;
    let scale_u = 3.0 * spec.span_count as f64;
    if local_t == 0.0 {
        return Some(scale(sub(b1, b0), scale_u));
    }
    if local_t == 1.0 {
        return Some(scale(sub(b3, b2), scale_u));
    }
    let down = span_downscale_axes(&[b0, b1, b2, b3]);
    let s = 1.0 - local_t;
    Some(std::array::from_fn(|k| {
        let d = down[k];
        let (sb0, sb1, sb2, sb3) = (b0[k] * d, b1[k] * d, b2[k] * d, b3[k] * d);
        let (d0, d1, d2) = (sb1 - sb0, sb2 - sb1, sb3 - sb2);
        (d0 * s * s + d1 * 2.0 * s * local_t + d2 * local_t * local_t) * (scale_u / d)
    }))
}

/// Evaluate global second derivative `d^2P/du^2` on `span_idx` (`u` in `[0, 1]`).
pub fn eval_span_d2(spec: &ControlNetSpec, span_idx: usize, local_t: f64) -> Option<[f64; 3]> {
    if span_idx >= spec.span_count || !local_t.is_finite() {
        return None;
    }
    let base = span_idx * 3;
    let b0 = *spec.controls.get(base)?;
    let b1 = *spec.controls.get(base + 1)?;
    let b2 = *spec.controls.get(base + 2)?;
    let b3 = *spec.controls.get(base + 3)?;
    let down = span_downscale_axes(&[b0, b1, b2, b3]);
    let s = 1.0 - local_t;
    let scale_u2 = 6.0 * (spec.span_count as f64) * (spec.span_count as f64);
    Some(std::array::from_fn(|k| {
        let d = down[k];
        let (sb0, sb1, sb2, sb3) = (b0[k] * d, b1[k] * d, b2[k] * d, b3[k] * d);
        let (d0, d1, d2) = (sb1 - sb0, sb2 - sb1, sb3 - sb2);
        let (dd0, dd1) = (d1 - d0, d2 - d1);
        (dd0 * s + dd1 * local_t) * (scale_u2 / d)
    }))
}

/// Bounded `HandleCurve` command session specifying `PersistentClose` and `Sharp`.
#[derive(Debug, Clone, PartialEq)]
pub struct HandleCurveSpecSession {
    pub pairs: Vec<AnchorHandle>,
    pub pending_anchor: Option<[f64; 3]>,
    pub auto_close: bool,
    pub persistent_close: bool,
    pub auto_close_tol: f64,
    pub status: SessionStatus,
}

impl HandleCurveSpecSession {
    /// Create a fresh session with `AutoClose=No` and `PersistentClose=No`.
    pub fn new(auto_close_tol: f64) -> Result<Self, SpecError> {
        if !auto_close_tol.is_finite() || auto_close_tol <= 0.0 {
            return Err(SpecError::InvalidTolerance);
        }
        Ok(Self {
            pairs: Vec::new(),
            pending_anchor: None,
            auto_close: false,
            persistent_close: false,
            auto_close_tol,
            status: SessionStatus::Active,
        })
    }

    /// True iff `Close` / `Sharp` are valid right now (`>= 2` complete pairs).
    pub fn can_close(&self) -> bool {
        matches!(self.status, SessionStatus::Active)
            && self.pending_anchor.is_none()
            && self.pairs.len() >= 2
    }

    /// Current committed-pair preview seam mode, or `None` when `< 2` pairs exist.
    pub fn preview_seam_mode(&self) -> Option<SeamMode> {
        if self.pairs.len() < 2 {
            return None;
        }
        if self.persistent_close {
            Some(SeamMode::SmoothClosed)
        } else {
            Some(SeamMode::Open)
        }
    }

    /// Build the live preview control net given an optional cursor position.
    ///
    /// - At `"Next curve point:"` (`pending_anchor == None`): renders the `n`
    ///   committed pairs in `SmoothClosed` mode when `persistent_close == true`,
    ///   otherwise `Open`.
    /// - At `"Handle location:"` (`pending_anchor == Some(a_k)`): when `cursor`
    ///   is provided and at least one pair is already committed, previews `pairs`
    ///   extended by `(a_k, cursor)`. The preview switches to `SmoothClosed` only
    ///   once two complete pairs exist (`self.pairs.len() >= 2`); while `H_1` is
    ///   still pending, it remains `Open`.
    pub fn preview_control_net(
        &self,
        cursor: Option<[f64; 3]>,
    ) -> Result<Option<ControlNetSpec>, SpecError> {
        if let Some(anchor) = self.pending_anchor {
            if let Some(handle) = cursor {
                if !is_finite_pt(handle) {
                    return Err(SpecError::NonFiniteCoordinate);
                }
                if self.pairs.is_empty() {
                    return Ok(None);
                }
                let mut tmp = self.pairs.clone();
                tmp.push(AnchorHandle { anchor, handle });
                let mode = if self.persistent_close && self.pairs.len() >= 2 {
                    SeamMode::SmoothClosed
                } else {
                    SeamMode::Open
                };
                return Ok(Some(build_control_net(&tmp, mode)?));
            }
        }
        let Some(mode) = self.preview_seam_mode() else {
            return Ok(None);
        };
        Ok(Some(build_control_net(&self.pairs, mode)?))
    }

    /// Current command-line prompt with closable gating for `Close` and `Sharp`.
    pub fn prompt(&self) -> String {
        let base = if self.pending_anchor.is_some() {
            "Handle location"
        } else if self.pairs.is_empty() {
            "Curve point"
        } else {
            "Next curve point"
        };
        let yes_no = |v: bool| if v { "Yes" } else { "No" };
        let mut fields = vec![
            format!("AutoClose={}", yes_no(self.auto_close)),
            format!("PersistentClose={}", yes_no(self.persistent_close)),
        ];
        if self.can_close() {
            fields.push("Close".to_string());
            fields.push("Sharp".to_string());
        }
        fields.push("Undo".to_string());
        format!("{base} ( {} ):", fields.join("  "))
    }

    /// Apply one input event to the bounded state machine.
    pub fn apply(&mut self, event: CommandEvent) -> Result<StepOutcome, SpecError> {
        if !matches!(self.status, SessionStatus::Active) {
            return Err(SpecError::SessionAlreadyFinished);
        }
        match event {
            CommandEvent::ToggleAutoClose(value) => {
                self.auto_close = value.unwrap_or(!self.auto_close);
                Ok(StepOutcome {
                    message: format!(
                        "HandleCurve: AutoClose={}",
                        if self.auto_close { "Yes" } else { "No" }
                    ),
                    done: false,
                })
            }
            CommandEvent::TogglePersistentClose(value) => {
                let next = value.unwrap_or(!self.persistent_close);
                if next {
                    if let Some(first) = self.pairs.first() {
                        reflect_handle(first.anchor, first.handle)?;
                    }
                }
                self.persistent_close = next;
                Ok(StepOutcome {
                    message: format!(
                        "HandleCurve: PersistentClose={}",
                        if self.persistent_close { "Yes" } else { "No" }
                    ),
                    done: false,
                })
            }
            CommandEvent::PickPoint(pt) => self.on_pick_point(pt),
            CommandEvent::Close => self.on_close(SeamMode::SmoothClosed, "Close"),
            CommandEvent::Sharp => self.on_close(SeamMode::SharpClosed, "Sharp"),
            CommandEvent::Undo => Ok(self.on_undo()),
            CommandEvent::Enter => self.on_enter(),
            CommandEvent::Cancel => {
                self.status = SessionStatus::Cancelled;
                Ok(StepOutcome {
                    message: "HandleCurve cancelled".to_string(),
                    done: true,
                })
            }
        }
    }

    fn on_pick_point(&mut self, pt: [f64; 3]) -> Result<StepOutcome, SpecError> {
        if !is_finite_pt(pt) {
            return Err(SpecError::NonFiniteCoordinate);
        }
        if let Some(anchor) = self.pending_anchor {
            if self.pairs.len() >= MAX_ANCHOR_PAIRS {
                return Err(SpecError::TooManyPairs);
            }
            if !self.pairs.is_empty() || self.persistent_close {
                reflect_handle(anchor, pt)?;
            }
            self.pending_anchor = None;
            self.pairs.push(AnchorHandle { anchor, handle: pt });
            let suffix = if self.persistent_close && self.pairs.len() >= 2 {
                " (persistent closed)"
            } else {
                ""
            };
            return Ok(StepOutcome {
                message: format!("HandleCurve: recorded pair {}{suffix}", self.pairs.len()),
                done: false,
            });
        }

        // AutoClose triggers only on a new anchor pick once >= 2 pairs exist.
        if self.auto_close
            && self.pairs.len() >= 2
            && dist(pt, self.pairs[0].anchor) <= self.auto_close_tol
        {
            let net = build_control_net(&self.pairs, SeamMode::SmoothClosed)?;
            self.status = SessionStatus::Committed(net);
            return Ok(StepOutcome {
                message: "Created HandleCurve (C1 cubic NURBS)".to_string(),
                done: true,
            });
        }

        if self.pairs.len() >= MAX_ANCHOR_PAIRS {
            return Err(SpecError::TooManyPairs);
        }
        self.pending_anchor = Some(pt);
        Ok(StepOutcome {
            message: format!("HandleCurve: picked anchor {}", self.pairs.len() + 1),
            done: false,
        })
    }

    fn on_close(&mut self, mode: SeamMode, label: &str) -> Result<StepOutcome, SpecError> {
        if self.pending_anchor.is_some() {
            return Ok(StepOutcome {
                message: "HandleCurve: pick a handle for every curve point before closing"
                    .to_string(),
                done: false,
            });
        }
        if self.pairs.len() < 2 {
            return Ok(StepOutcome {
                message: format!("HandleCurve: {label} needs at least 2 curve point/handle pairs"),
                done: false,
            });
        }
        let net = build_control_net(&self.pairs, mode)?;
        let desc = match mode {
            SeamMode::SharpClosed => "Created HandleCurve (sharp closed cubic NURBS)",
            SeamMode::SmoothClosed | SeamMode::Open => "Created HandleCurve (C1 cubic NURBS)",
        };
        self.status = SessionStatus::Committed(net);
        Ok(StepOutcome {
            message: desc.to_string(),
            done: true,
        })
    }

    fn on_undo(&mut self) -> StepOutcome {
        if self.pending_anchor.take().is_some() {
            return StepOutcome {
                message: "HandleCurve: reversed last pick".to_string(),
                done: false,
            };
        }
        if let Some(pair) = self.pairs.pop() {
            self.pending_anchor = Some(pair.anchor);
            return StepOutcome {
                message: "HandleCurve: reversed last pick".to_string(),
                done: false,
            };
        }
        StepOutcome {
            message: "HandleCurve: nothing to undo".to_string(),
            done: false,
        }
    }

    fn on_enter(&mut self) -> Result<StepOutcome, SpecError> {
        if self.pending_anchor.is_some() {
            self.status = SessionStatus::Refused(SpecError::MissingHandleForAnchor);
            return Err(SpecError::MissingHandleForAnchor);
        }
        if self.pairs.len() < 2 {
            self.status = SessionStatus::Refused(SpecError::TooFewPairs);
            return Err(SpecError::TooFewPairs);
        }
        let mode = if self.persistent_close {
            SeamMode::SmoothClosed
        } else {
            SeamMode::Open
        };
        let net = match build_control_net(&self.pairs, mode) {
            Ok(net) => net,
            Err(err) => {
                self.status = SessionStatus::Refused(err);
                return Err(err);
            }
        };
        self.status = SessionStatus::Committed(net);
        Ok(StepOutcome {
            message: "Created HandleCurve (C1 cubic NURBS)".to_string(),
            done: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_pt(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        dist(a, b) <= tol
    }

    fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn angle_rad(a: [f64; 3], b: [f64; 3]) -> f64 {
        let la = norm(a);
        let lb = norm(b);
        assert!(la > 1e-12 && lb > 1e-12, "zero derivative vector");
        let cos_theta = (dot(a, b) / (la * lb)).clamp(-1.0, 1.0);
        cos_theta.dacos()
    }

    #[test]
    fn open_and_smooth_closed_baselines_match_existing_formulas() {
        let pairs3 = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 0.0, 0.0],
            },
            AnchorHandle {
                anchor: [3.0, 2.0, 0.0],
                handle: [4.0, 2.0, 0.0],
            },
            AnchorHandle {
                anchor: [6.0, 0.0, 0.0],
                handle: [7.0, 0.0, 0.0],
            },
        ];
        let open = build_control_net(&pairs3, SeamMode::Open).unwrap();
        assert_eq!(open.span_count, 2);
        assert!(!open.is_closed);
        assert_eq!(
            open.controls,
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [3.0, 2.0, 0.0],
                [4.0, 2.0, 0.0],
                [5.0, 0.0, 0.0],
                [6.0, 0.0, 0.0],
            ]
        );
        assert_eq!(
            open.knots,
            vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0]
        );

        let smooth2 = build_control_net(&pairs3[..2], SeamMode::SmoothClosed).unwrap();
        assert_eq!(smooth2.span_count, 2);
        assert!(smooth2.is_closed);
        assert!(!smooth2.is_periodic);
        assert_eq!(
            smooth2.controls,
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [3.0, 2.0, 0.0],
                [4.0, 2.0, 0.0],
                [-1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
            ]
        );
        assert_eq!(
            smooth2.knots,
            vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0]
        );
        let d_start = eval_span_deriv(&smooth2, 0, 0.0).unwrap();
        let d_end = eval_span_deriv(&smooth2, 1, 1.0).unwrap();
        assert!(approx_pt(d_start, d_end, 1e-12));

        let smooth3 = build_control_net(&pairs3, SeamMode::SmoothClosed).unwrap();
        assert_eq!(smooth3.span_count, 3);
        assert_eq!(smooth3.controls.len(), 10);
        assert_eq!(smooth3.controls[8], [-1.0, 0.0, 0.0]);
        assert_eq!(
            smooth3.knots,
            vec![
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
                1.0 / 3.0,
                1.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                1.0,
                1.0,
                1.0
            ]
        );
        assert!(approx_pt(
            eval_span_deriv(&smooth3, 0, 0.0).unwrap(),
            eval_span_deriv(&smooth3, 2, 1.0).unwrap(),
            1e-12
        ));
    }

    #[test]
    fn sharp_two_anchor_teardrop_has_exact_g0_seam_and_interior_c1() {
        // Teardrop: A0=(0,0,0) outgoing H0=(1,2,0), A1=(4,0,0) outgoing H1=(4,-2,0).
        let pairs = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 2.0, 0.0],
            },
            AnchorHandle {
                anchor: [4.0, 0.0, 0.0],
                handle: [4.0, -2.0, 0.0],
            },
        ];
        let sharp = build_control_net(&pairs, SeamMode::SharpClosed).unwrap();
        assert_eq!(sharp.degree, 3);
        assert!(sharp.is_closed);
        assert!(!sharp.is_periodic);
        assert_eq!(sharp.span_count, 2);
        // C5 = (2*A0 + H1)/3 = (4/3, -2/3, 0).
        let expected_c5 = [4.0 / 3.0, -2.0 / 3.0, 0.0];
        assert_eq!(sharp.controls.len(), 7);
        assert_eq!(sharp.controls[0], [0.0, 0.0, 0.0]);
        assert_eq!(sharp.controls[1], [1.0, 2.0, 0.0]);
        assert_eq!(sharp.controls[2], [4.0, 2.0, 0.0]); // 2*A1 - H1
        assert_eq!(sharp.controls[3], [4.0, 0.0, 0.0]);
        assert_eq!(sharp.controls[4], [4.0, -2.0, 0.0]);
        assert!(approx_pt(sharp.controls[5], expected_c5, 1e-12));
        assert_eq!(sharp.controls[6], [0.0, 0.0, 0.0]);
        assert_eq!(
            sharp.knots,
            vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0]
        );

        // Position closed at A0.
        assert!(approx_pt(
            eval_span_point(&sharp, 0, 0.0).unwrap(),
            [0.0, 0.0, 0.0],
            1e-12
        ));
        assert!(approx_pt(
            eval_span_point(&sharp, 1, 1.0).unwrap(),
            [0.0, 0.0, 0.0],
            1e-12
        ));

        // Interior joint at A1 stays exact C1.
        let j_left = eval_span_deriv(&sharp, 0, 1.0).unwrap();
        let j_right = eval_span_deriv(&sharp, 1, 0.0).unwrap();
        assert!(approx_pt(j_left, [0.0, -12.0, 0.0], 1e-12));
        assert!(approx_pt(j_left, j_right, 1e-12));

        // Seam derivatives: P'(0+) = 6*(1, 2, 0) = (6, 12, 0),
        // P'(1-) = 2*(A0 - H1) = (-8, 4, 0). Exact orthogonal kink (pi/2 rad)!
        let d_out = eval_span_deriv(&sharp, 0, 0.0).unwrap();
        let d_in = eval_span_deriv(&sharp, 1, 1.0).unwrap();
        assert!(approx_pt(d_out, [6.0, 12.0, 0.0], 1e-12));
        assert!(approx_pt(d_in, [-8.0, 4.0, 0.0], 1e-12));
        let theta = angle_rad(d_in, d_out);
        assert!((theta - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        assert!(theta > 1e-6);

        // Regular branch zero arrival curvature at t = 1-: P'(1-) x P''(1-) == 0.
        let d2_in = eval_span_d2(&sharp, 1, 1.0).unwrap();
        assert!(norm(cross(d_in, d2_in)) < 1e-12);
    }

    #[test]
    fn sharp_three_anchor_loop_and_degenerate_handle_fallback() {
        let pairs = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 0.0, 0.0],
            },
            AnchorHandle {
                anchor: [3.0, 2.0, 0.0],
                handle: [4.0, 2.0, 0.0],
            },
            AnchorHandle {
                anchor: [2.0, -3.0, 0.0],
                handle: [0.0, -3.0, 0.0],
            },
        ];
        let sharp = build_control_net(&pairs, SeamMode::SharpClosed).unwrap();
        assert_eq!(sharp.span_count, 3);
        assert_eq!(sharp.controls.len(), 10);
        // C8 = (2*A0 + H2)/3 = (0, -1, 0)
        assert!(approx_pt(sharp.controls[8], [0.0, -1.0, 0.0], 1e-12));
        assert_eq!(
            sharp.knots,
            vec![
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
                1.0 / 3.0,
                1.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                1.0,
                1.0,
                1.0
            ]
        );
        // Both interior joints stay C1.
        for s in 0..2 {
            let l = eval_span_deriv(&sharp, s, 1.0).unwrap();
            let r = eval_span_deriv(&sharp, s + 1, 0.0).unwrap();
            assert!(approx_pt(l, r, 1e-12));
        }
        // P'(0+) = (9, 0, 0), P'(1-) = 3*(A0 - H2) = (0, 9, 0) -> pi/2 kink.
        let d_out = eval_span_deriv(&sharp, 0, 0.0).unwrap();
        let d_in = eval_span_deriv(&sharp, 2, 1.0).unwrap();
        assert!(approx_pt(d_out, [9.0, 0.0, 0.0], 1e-12));
        assert!(approx_pt(d_in, [0.0, 9.0, 0.0], 1e-12));
        assert!((angle_rad(d_in, d_out) - std::f64::consts::FRAC_PI_2).abs() < 1e-12);

        // Degenerate last handle coinciding with A0 falls back to A_{n-1}.
        let deg_handle = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 0.0, 0.0],
            },
            AnchorHandle {
                anchor: [3.0, 3.0, 0.0],
                handle: [0.0, 0.0, 0.0],
            },
        ];
        let fb = build_control_net(&deg_handle, SeamMode::SharpClosed).unwrap();
        assert!(approx_pt(fb.controls[5], [1.0, 1.0, 0.0], 1e-12));
        let fb_in = eval_span_deriv(&fb, 1, 1.0).unwrap();
        assert!(approx_pt(fb_in, [-6.0, -6.0, 0.0], 1e-12));

        // Double-degenerate closing span is refused explicitly.
        let both_deg = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 0.0, 0.0],
            },
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [0.0, 0.0, 0.0],
            },
        ];
        assert_eq!(
            build_control_net(&both_deg, SeamMode::SharpClosed),
            Err(SpecError::DegenerateClosingSpan)
        );
    }

    #[test]
    fn sharp_rounding_and_reflection_overflow_are_handled_safely() {
        // Rounding-back case: distance > DEGENERATE_TOL, yet 2/3*A0 + 1/3*H rounds back to A0.
        let rounded_to_seam = [
            AnchorHandle {
                anchor: [8192.0, 0.0, 0.0],
                handle: [8193.0, 1.0, 0.0],
            },
            AnchorHandle {
                anchor: [8192.0, 4.0, 0.0],
                handle: [8192.0 + 2.0_f64.dpowi(-39), 0.0, 0.0],
            },
        ];
        // Falls back to A1=(8192,4,0), producing a non-zero arrival derivative along -Y.
        let net = build_control_net(&rounded_to_seam, SeamMode::SharpClosed).unwrap();
        assert_ne!(net.controls[5], net.controls[6]);
        let d_in = eval_span_deriv(&net, 1, 1.0).unwrap();
        assert!(norm(d_in) > 1.0);

        // When A1 also coincides/rounds to A0, Sharp refuses instead of zeroing the derivative.
        let rounded_both = [
            AnchorHandle {
                anchor: [8192.0, 0.0, 0.0],
                handle: [8193.0, 1.0, 0.0],
            },
            AnchorHandle {
                anchor: [8192.0 + 2.0_f64.dpowi(-39), 0.0, 0.0],
                handle: [8192.0 + 2.0_f64.dpowi(-39), 0.0, 0.0],
            },
        ];
        assert_eq!(
            build_control_net(&rounded_both, SeamMode::SharpClosed),
            Err(SpecError::DegenerateClosingSpan)
        );

        // Large finite same-sign coordinates whose baseline reflection `2.0 * A - H`
        // stays representable (2 * 8e307 < f64::MAX) do not overflow reflect_handle
        // or sharp control.
        let large_same_sign = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 0.0, 0.0],
            },
            AnchorHandle {
                anchor: [8e307, 0.0, 0.0],
                handle: [8e307, 1.0, 0.0],
            },
        ];
        let large_open = build_control_net(&large_same_sign, SeamMode::Open).unwrap();
        assert!(large_open.controls.iter().all(|&p| is_finite_pt(p)));
        let large_sharp = build_control_net(&large_same_sign, SeamMode::SharpClosed).unwrap();
        assert!(large_sharp.controls.iter().all(|&p| is_finite_pt(p)));

        // Baseline parity (#250, narwhal3d/handlecurve.py): `2.0 * 1e308` overflows,
        // so the same pairs at 1e308 are refused as non-finite, never silently
        // re-associated into `A + (A - H)`.
        let overflowing_reflection = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 0.0, 0.0],
            },
            AnchorHandle {
                anchor: [1e308, 0.0, 0.0],
                handle: [1e308, 1.0, 0.0],
            },
        ];
        for mode in [
            SeamMode::Open,
            SeamMode::SmoothClosed,
            SeamMode::SharpClosed,
        ] {
            assert_eq!(
                build_control_net(&overflowing_reflection, mode),
                Err(SpecError::NonFiniteCoordinate)
            );
        }
        let flat: Vec<[f64; 3]> = overflowing_reflection
            .iter()
            .flat_map(|p| [p.anchor, p.handle])
            .collect();
        assert_eq!(
            crate::handlecurve::plan_handle_curve(&flat, false),
            Err(crate::handlecurve::HandleCurveError::NonFinite)
        );

        // Unrepresentable reflected coordinate (anchor=1e308, outgoing=-1e308) is refused.
        let unrepresentable = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 0.0, 0.0],
            },
            AnchorHandle {
                anchor: [1e308, 0.0, 0.0],
                handle: [-1e308, 0.0, 0.0],
            },
        ];
        assert_eq!(
            build_control_net(&unrepresentable, SeamMode::Open),
            Err(SpecError::NonFiniteCoordinate)
        );

        // Endpoint derivative & constant-span second derivative avoid intermediate overflow/NaN
        // (control differences reach 1.6e308, so 3 * difference would overflow unscaled).
        let extreme_open = build_control_net(
            &[
                AnchorHandle {
                    anchor: [-8e307, 0.0, 0.0],
                    handle: [-8e307, 0.0, 0.0],
                },
                AnchorHandle {
                    anchor: [8e307, 0.0, 0.0],
                    handle: [8e307, 0.0, 0.0],
                },
            ],
            SeamMode::Open,
        )
        .unwrap();
        assert_eq!(
            eval_span_deriv(&extreme_open, 0, 0.0),
            Some([0.0, 0.0, 0.0])
        );
        assert_eq!(
            eval_span_deriv(&extreme_open, 0, 1.0),
            Some([0.0, 0.0, 0.0])
        );
        let d_mid = eval_span_deriv(&extreme_open, 0, 0.01).unwrap();
        // 12 * t * (1 - t) * X at t = 0.01, X = 8e307.
        assert!((d_mid[0] - 9.504e306).abs() / 9.504e306 < 1e-12);
        assert_eq!(d_mid[1], 0.0);
        assert_eq!(d_mid[2], 0.0);
        assert_eq!(eval_span_d2(&extreme_open, 0, 0.5), Some([0.0, 0.0, 0.0]));

        // Equal coordinates in Sharp seam interpolation remain exact at large offsets.
        let x_const = 2.0_f64.dpowi(43) - 2.0_f64.dpowi(-10);
        let sharp_exact_x = build_control_net(
            &[
                AnchorHandle {
                    anchor: [x_const, 0.0, 0.0],
                    handle: [x_const, 0.001, 0.0],
                },
                AnchorHandle {
                    anchor: [x_const, -0.004, 0.0],
                    handle: [x_const, -0.003, 0.0],
                },
            ],
            SeamMode::SharpClosed,
        )
        .unwrap();
        assert_eq!(sharp_exact_x.controls[5][0], x_const);

        // Armed PersistentClose validates H0 reflection before clearing A0 pending.
        let mut s_armed_bad_h0 = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        s_armed_bad_h0
            .apply(CommandEvent::TogglePersistentClose(Some(true)))
            .unwrap();
        s_armed_bad_h0
            .apply(CommandEvent::PickPoint([8e307, 0.0, 0.0]))
            .unwrap();
        assert_eq!(
            s_armed_bad_h0.apply(CommandEvent::PickPoint([-8e307, 0.0, 0.0])),
            Err(SpecError::NonFiniteCoordinate)
        );
        assert_eq!(s_armed_bad_h0.pairs.len(), 0);
        assert_eq!(s_armed_bad_h0.pending_anchor, Some([8e307, 0.0, 0.0]));
        assert!(
            !s_armed_bad_h0
                .apply(CommandEvent::PickPoint([8e307, 1.0, 0.0]))
                .unwrap()
                .done
        );
        assert_eq!(s_armed_bad_h0.pairs.len(), 1);
        let const_huge = ControlNetSpec {
            degree: 3,
            is_closed: false,
            is_periodic: false,
            seam_mode: SeamMode::Open,
            span_count: 1,
            controls: vec![[1e308, 0.0, 0.0]; 4],
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        };
        assert_eq!(eval_span_d2(&const_huge, 0, 0.5), Some([0.0, 0.0, 0.0]));

        // Per-axis scaling preserves subnormal Y derivatives when X is 1e308.
        let eps = f64::from_bits(1);
        let mixed_scale = ControlNetSpec {
            degree: 3,
            is_closed: false,
            is_periodic: false,
            seam_mode: SeamMode::Open,
            span_count: 1,
            controls: vec![
                [1e308, 0.0, 0.0],
                [1e308, 16.0 * eps, 0.0],
                [1e308, 0.0, 0.0],
                [1e308, 0.0, 0.0],
            ],
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        };
        assert_eq!(
            eval_span_deriv(&mixed_scale, 0, 0.5),
            Some([0.0, -12.0 * eps, 0.0])
        );
        assert_eq!(
            eval_span_d2(&mixed_scale, 0, 0.0),
            Some([0.0, -192.0 * eps, 0.0])
        );

        // Prospective handle generating non-finite reflection leaves anchor pending.
        let mut s_refuse_h = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        s_refuse_h
            .apply(CommandEvent::PickPoint([0.0, 0.0, 0.0]))
            .unwrap();
        s_refuse_h
            .apply(CommandEvent::PickPoint([1.0, 0.0, 0.0]))
            .unwrap();
        s_refuse_h
            .apply(CommandEvent::PickPoint([8e307, 0.0, 0.0]))
            .unwrap();
        assert_eq!(
            s_refuse_h.apply(CommandEvent::PickPoint([-8e307, 0.0, 0.0])),
            Err(SpecError::NonFiniteCoordinate)
        );
        assert_eq!(s_refuse_h.pairs.len(), 1);
        assert_eq!(s_refuse_h.pending_anchor, Some([8e307, 0.0, 0.0]));
        assert!(
            !s_refuse_h
                .apply(CommandEvent::PickPoint([8e307, 0.0, 0.0]))
                .unwrap()
                .done
        );
        assert_eq!(s_refuse_h.pairs.len(), 2);

        // Enabling PersistentClose with an unrepresentable first-handle seam refuses cleanly.
        let mut s_bad_seam = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        s_bad_seam
            .apply(CommandEvent::PickPoint([1e308, 0.0, 0.0]))
            .unwrap();
        s_bad_seam
            .apply(CommandEvent::PickPoint([-1e308, 0.0, 0.0]))
            .unwrap();
        s_bad_seam
            .apply(CommandEvent::PickPoint([0.0, 0.0, 0.0]))
            .unwrap();
        s_bad_seam
            .apply(CommandEvent::PickPoint([1.0, 0.0, 0.0]))
            .unwrap();
        assert_eq!(
            s_bad_seam.apply(CommandEvent::TogglePersistentClose(Some(true))),
            Err(SpecError::NonFiniteCoordinate)
        );
        assert!(!s_bad_seam.persistent_close);
        assert_eq!(s_bad_seam.preview_seam_mode(), Some(SeamMode::Open));
    }

    #[test]
    fn persistent_close_activation_continuation_preview_and_prompt_transitions() {
        let mut s = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        assert_eq!(
            s.prompt(),
            "Curve point ( AutoClose=No  PersistentClose=No  Undo ):"
        );
        assert_eq!(s.preview_control_net(None).unwrap(), None);

        // Bare PersistentClose flips No -> Yes without ending the session.
        let out = s.apply(CommandEvent::TogglePersistentClose(None)).unwrap();
        assert!(!out.done);
        assert!(s.persistent_close);
        assert_eq!(
            s.prompt(),
            "Curve point ( AutoClose=No  PersistentClose=Yes  Undo ):"
        );

        // Pair 0: (A0, H0)
        assert!(
            !s.apply(CommandEvent::PickPoint([0.0, 0.0, 0.0]))
                .unwrap()
                .done
        );
        assert_eq!(
            s.prompt(),
            "Handle location ( AutoClose=No  PersistentClose=Yes  Undo ):"
        );
        assert!(
            !s.apply(CommandEvent::PickPoint([1.0, 0.0, 0.0]))
                .unwrap()
                .done
        );
        assert_eq!(
            s.prompt(),
            "Next curve point ( AutoClose=No  PersistentClose=Yes  Undo ):"
        );
        assert_eq!(s.preview_control_net(None).unwrap(), None);

        // Anchor A1: still not closable until H1 is picked; live cursor preview stays Open.
        assert!(
            !s.apply(CommandEvent::PickPoint([3.0, 2.0, 0.0]))
                .unwrap()
                .done
        );
        assert_eq!(
            s.prompt(),
            "Handle location ( AutoClose=No  PersistentClose=Yes  Undo ):"
        );
        let live2 = s
            .preview_control_net(Some([4.0, 2.0, 0.0]))
            .unwrap()
            .unwrap();
        assert!(!live2.is_closed);
        assert_eq!(live2.seam_mode, SeamMode::Open);
        assert_eq!(live2.span_count, 1);

        // Complete H1 -> Close and Sharp now appear; preview switches to SmoothClosed (2 spans).
        assert!(
            !s.apply(CommandEvent::PickPoint([4.0, 2.0, 0.0]))
                .unwrap()
                .done
        );
        assert_eq!(
            s.prompt(),
            "Next curve point ( AutoClose=No  PersistentClose=Yes  Close  Sharp  Undo ):"
        );
        let p2 = s.preview_control_net(None).unwrap().unwrap();
        assert_eq!(p2.seam_mode, SeamMode::SmoothClosed);
        assert_eq!(p2.span_count, 2);

        // Continue with A2 and live cursor H2 -> stays active and previews 3-span closed loop!
        assert!(
            !s.apply(CommandEvent::PickPoint([6.0, 0.0, 0.0]))
                .unwrap()
                .done
        );
        assert_eq!(
            s.prompt(),
            "Handle location ( AutoClose=No  PersistentClose=Yes  Undo ):"
        );
        let live3 = s
            .preview_control_net(Some([7.0, 0.0, 0.0]))
            .unwrap()
            .unwrap();
        assert_eq!(live3.seam_mode, SeamMode::SmoothClosed);
        assert_eq!(live3.span_count, 3);
        assert_eq!(live3.controls.len(), 10);

        assert!(
            !s.apply(CommandEvent::PickPoint([7.0, 0.0, 0.0]))
                .unwrap()
                .done
        );
        let p3 = s.preview_control_net(None).unwrap().unwrap();
        assert_eq!(p3.seam_mode, SeamMode::SmoothClosed);
        assert_eq!(p3.span_count, 3);

        // Enter commits SmoothClosed when PersistentClose=Yes.
        let commit = s.apply(CommandEvent::Enter).unwrap();
        assert!(commit.done);
        match &s.status {
            SessionStatus::Committed(net) => {
                assert!(net.is_closed);
                assert!(!net.is_periodic);
                assert_eq!(net.seam_mode, SeamMode::SmoothClosed);
                assert_eq!(net.span_count, 3);
            }
            other => panic!("expected Committed, got {other:?}"),
        }
    }

    #[test]
    fn persistent_close_disarm_and_sharp_override_and_undo_and_autoclose() {
        // 1. Disarming PersistentClose reverts preview to Open and Enter commits Open.
        let mut s = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        for pt in [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [3.0, 2.0, 0.0],
            [4.0, 2.0, 0.0],
        ] {
            s.apply(CommandEvent::PickPoint(pt)).unwrap();
        }
        s.apply(CommandEvent::TogglePersistentClose(Some(true)))
            .unwrap();
        assert_eq!(s.preview_seam_mode(), Some(SeamMode::SmoothClosed));
        s.apply(CommandEvent::TogglePersistentClose(Some(false)))
            .unwrap();
        assert_eq!(s.preview_seam_mode(), Some(SeamMode::Open));
        assert!(s.apply(CommandEvent::Enter).unwrap().done);
        assert!(matches!(
            &s.status,
            SessionStatus::Committed(net) if !net.is_closed && net.seam_mode == SeamMode::Open
        ));

        // 2. Sharp commits SharpClosed even while PersistentClose=Yes.
        let mut s2 = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        s2.apply(CommandEvent::TogglePersistentClose(Some(true)))
            .unwrap();
        for pt in [
            [0.0, 0.0, 0.0],
            [1.0, 2.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, -2.0, 0.0],
        ] {
            s2.apply(CommandEvent::PickPoint(pt)).unwrap();
        }
        let sharp_out = s2.apply(CommandEvent::Sharp).unwrap();
        assert!(sharp_out.done);
        assert!(matches!(
            &s2.status,
            SessionStatus::Committed(net)
                if net.is_closed && !net.is_periodic && net.seam_mode == SeamMode::SharpClosed
        ));

        // 3. Undo below 2 pairs drops closed preview (including cursor candidate) while keeping PersistentClose armed.
        let mut s3 = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        s3.apply(CommandEvent::TogglePersistentClose(Some(true)))
            .unwrap();
        for pt in [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [3.0, 2.0, 0.0],
            [4.0, 2.0, 0.0],
        ] {
            s3.apply(CommandEvent::PickPoint(pt)).unwrap();
        }
        assert!(s3.can_close());
        assert!(!s3.apply(CommandEvent::Undo).unwrap().done);
        assert!(!s3.can_close());
        assert!(s3.persistent_close);
        assert_eq!(s3.pending_anchor, Some([3.0, 2.0, 0.0]));
        assert_eq!(s3.preview_seam_mode(), None);
        let undone_cursor = s3
            .preview_control_net(Some([4.0, 2.0, 0.0]))
            .unwrap()
            .unwrap();
        assert_eq!(undone_cursor.seam_mode, SeamMode::Open);

        // 3b. Undo removing the only pick (A0) restores the initial "Curve point" prompt.
        let mut s3_first = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        s3_first
            .apply(CommandEvent::PickPoint([0.0, 0.0, 0.0]))
            .unwrap();
        assert!(s3_first.prompt().starts_with("Handle location ("));
        assert!(!s3_first.apply(CommandEvent::Undo).unwrap().done);
        assert!(s3_first.prompt().starts_with("Curve point ("));

        // 3c. Aligned handles under Sharp commit a clamped non-periodic curve with theta == 0.
        let aligned = build_control_net(
            &[
                AnchorHandle {
                    anchor: [0.0, 0.0, 0.0],
                    handle: [1.0, 0.0, 0.0],
                },
                AnchorHandle {
                    anchor: [-4.0, 0.0, 0.0],
                    handle: [-3.0, 0.0, 0.0],
                },
            ],
            SeamMode::SharpClosed,
        )
        .unwrap();
        assert!(aligned.is_closed && !aligned.is_periodic);
        assert!(
            angle_rad(
                eval_span_deriv(&aligned, 1, 1.0).unwrap(),
                eval_span_deriv(&aligned, 0, 0.0).unwrap()
            ) < 1e-12
        );

        // 4. AutoClose=Yes closes smoothly on anchor proximity (including default 0.01 fallback),
        // never on handle pick, and without underflow on sub-1e-162 scales.
        let mut s4 = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        s4.apply(CommandEvent::ToggleAutoClose(Some(true))).unwrap();
        s4.apply(CommandEvent::PickPoint([0.0, 0.0, 0.0])).unwrap();
        assert!(
            !s4.apply(CommandEvent::PickPoint([0.0, 0.0, 0.0]))
                .unwrap()
                .done
        );
        s4.apply(CommandEvent::PickPoint([3.0, 2.0, 0.0])).unwrap();
        s4.apply(CommandEvent::PickPoint([4.0, 2.0, 0.0])).unwrap();
        let auto_out = s4
            .apply(CommandEvent::PickPoint([0.005, 0.0, 0.0]))
            .unwrap();
        assert!(auto_out.done);
        assert!(matches!(
            &s4.status,
            SessionStatus::Committed(net)
                if net.is_closed && net.seam_mode == SeamMode::SmoothClosed && net.span_count == 2
        ));

        let mut tiny = HandleCurveSpecSession::new(1e-200).unwrap();
        tiny.apply(CommandEvent::ToggleAutoClose(Some(true)))
            .unwrap();
        for pt in [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [3.0, 2.0, 0.0],
            [4.0, 2.0, 0.0],
        ] {
            tiny.apply(CommandEvent::PickPoint(pt)).unwrap();
        }
        // 1e-180 is outside tol=1e-200; must NOT underflow to zero and close.
        assert!(
            !tiny
                .apply(CommandEvent::PickPoint([1e-180, 0.0, 0.0]))
                .unwrap()
                .done
        );
        assert!(matches!(tiny.status, SessionStatus::Active));
    }

    #[test]
    fn early_close_sharp_and_invalid_inputs_refuse_without_corrupting_state() {
        let mut s = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        // 0 pairs: both Sharp and Close refuse with done=false and keep session Active.
        for event in [CommandEvent::Sharp, CommandEvent::Close] {
            let r = s.apply(event).unwrap();
            assert!(!r.done);
            assert!(r.message.contains("at least 2"));
            assert!(matches!(s.status, SessionStatus::Active));
        }

        // 1 pair + pending anchor: both Sharp and Close refuse without dropping picks.
        s.apply(CommandEvent::PickPoint([0.0, 0.0, 0.0])).unwrap();
        s.apply(CommandEvent::PickPoint([1.0, 0.0, 0.0])).unwrap();
        s.apply(CommandEvent::PickPoint([3.0, 2.0, 0.0])).unwrap();
        for event in [CommandEvent::Sharp, CommandEvent::Close] {
            let r = s.apply(event).unwrap();
            assert!(!r.done);
            assert!(r.message.contains("pick a handle"));
            assert_eq!(s.pairs.len(), 1);
            assert_eq!(s.pending_anchor, Some([3.0, 2.0, 0.0]));
            assert!(matches!(s.status, SessionStatus::Active));
        }

        // Non-finite coordinate refused cleanly while Active.
        assert_eq!(
            s.apply(CommandEvent::PickPoint([f64::NAN, 0.0, 0.0])),
            Err(SpecError::NonFiniteCoordinate)
        );
        assert_eq!(
            HandleCurveSpecSession::new(0.0),
            Err(SpecError::InvalidTolerance)
        );

        // Enter with pending anchor is a terminal refusal (subsequent events reject).
        assert_eq!(
            s.apply(CommandEvent::Enter),
            Err(SpecError::MissingHandleForAnchor)
        );
        assert_eq!(
            s.status,
            SessionStatus::Refused(SpecError::MissingHandleForAnchor)
        );
        assert_eq!(
            s.apply(CommandEvent::PickPoint([4.0, 2.0, 0.0])),
            Err(SpecError::SessionAlreadyFinished)
        );

        // Enter with < 2 pairs (even with PersistentClose=Yes) is also a terminal refusal.
        let mut s_few = HandleCurveSpecSession::new(DEFAULT_AUTO_CLOSE_TOL).unwrap();
        s_few
            .apply(CommandEvent::TogglePersistentClose(Some(true)))
            .unwrap();
        s_few
            .apply(CommandEvent::PickPoint([0.0, 0.0, 0.0]))
            .unwrap();
        s_few
            .apply(CommandEvent::PickPoint([1.0, 0.0, 0.0]))
            .unwrap();
        assert_eq!(
            s_few.apply(CommandEvent::Enter),
            Err(SpecError::TooFewPairs)
        );
        assert_eq!(s_few.status, SessionStatus::Refused(SpecError::TooFewPairs));

        // Over-capacity pair slice refused cleanly.
        let too_many = vec![
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [1.0, 0.0, 0.0],
            };
            MAX_ANCHOR_PAIRS + 1
        ];
        assert_eq!(
            build_control_net(&too_many, SeamMode::SharpClosed),
            Err(SpecError::TooManyPairs)
        );
    }

    fn flatten(pairs: &[AnchorHandle]) -> Vec<[f64; 3]> {
        pairs.iter().flat_map(|p| [p.anchor, p.handle]).collect()
    }

    /// Assert spec `build_control_net` equals `plan_handle_curve_with_mode` bit for bit.
    fn assert_matches_plan(pairs: &[AnchorHandle], mode: SeamMode) {
        let plan_mode = match mode {
            SeamMode::Open => crate::handlecurve::HandleCurveSeamMode::Open,
            SeamMode::SmoothClosed => crate::handlecurve::HandleCurveSeamMode::SmoothClosed,
            SeamMode::SharpClosed => crate::handlecurve::HandleCurveSeamMode::SharpClosed,
        };
        let spec = build_control_net(pairs, mode).expect("spec builds");
        let plan = crate::handlecurve::plan_handle_curve_with_mode(&flatten(pairs), plan_mode)
            .expect("plan builds");
        assert_eq!(spec.span_count, plan.segments);
        let spec_controls: Vec<u64> = spec
            .controls
            .iter()
            .flatten()
            .map(|v| v.to_bits())
            .collect();
        let plan_controls: Vec<u64> = plan.controls.iter().map(|v| v.to_bits()).collect();
        assert_eq!(
            spec_controls, plan_controls,
            "{mode:?} controls drifted: {pairs:?}"
        );
        let spec_knots: Vec<u64> = spec.knots.iter().map(|v| v.to_bits()).collect();
        let plan_knots: Vec<u64> = plan.knots.iter().map(|v| v.to_bits()).collect();
        assert_eq!(spec_knots, plan_knots, "{mode:?} knots drifted: {pairs:?}");
    }

    #[test]
    fn open_and_smooth_closed_are_bit_identical_to_handlecurve_plan() {
        // The 1-ULP case: `A + (A - H)` and `2.0 * A - H` round differently, so
        // this input exposes any drift away from the measured baseline formula.
        let (a, h) = (0.1_f64, 0.7_f64);
        assert_ne!((a + (a - h)).to_bits(), (2.0 * a - h).to_bits());
        let ulp_case = [
            AnchorHandle {
                anchor: [0.0, 0.0, 0.0],
                handle: [0.3, 0.2, 0.0],
            },
            AnchorHandle {
                anchor: [a, a, a],
                handle: [h, h, h],
            },
            AnchorHandle {
                anchor: [1.0, 0.5, 0.25],
                handle: [1.3, 0.9, 0.1],
            },
        ];
        for mode in [
            SeamMode::Open,
            SeamMode::SmoothClosed,
            SeamMode::SharpClosed,
        ] {
            assert_matches_plan(&ulp_case, mode);
        }

        // Deterministic pseudo-random inputs (xorshift64*) spanning several scales.
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545_F491_4F6C_DD1D)
        };
        for case in 0..400 {
            let n = 2 + (next() % 9) as usize;
            let scale = [1e-6, 1e-3, 0.1, 1.0, 37.0, 1e3, 1e6, 1e12][case % 8];
            let mut coord = || {
                let unit = (next() >> 11) as f64 / (1u64 << 53) as f64;
                (unit * 2.0 - 1.0) * scale
            };
            let pairs: Vec<AnchorHandle> = (0..n)
                .map(|_| AnchorHandle {
                    anchor: [coord(), coord(), coord()],
                    handle: [coord(), coord(), coord()],
                })
                .collect();
            for mode in [
                SeamMode::Open,
                SeamMode::SmoothClosed,
                SeamMode::SharpClosed,
            ] {
                assert_matches_plan(&pairs, mode);
            }
        }
    }

    #[test]
    fn pair_limit_is_shared_with_handlecurve_plan() {
        let pair = AnchorHandle {
            anchor: [0.0, 0.0, 0.0],
            handle: [1.0, 0.0, 0.0],
        };
        // Exactly at the limit both builders accept, bit-identically.
        let at_limit = vec![pair; MAX_ANCHOR_PAIRS];
        assert_matches_plan(&at_limit, SeamMode::Open);
        assert!(build_control_net(&at_limit, SeamMode::SharpClosed).is_ok());
        // One pair over, both refuse.
        let over = vec![pair; MAX_ANCHOR_PAIRS + 1];
        assert_eq!(
            build_control_net(&over, SeamMode::Open),
            Err(SpecError::TooManyPairs)
        );
        assert_eq!(
            crate::handlecurve::plan_handle_curve(&flatten(&over), false),
            Err(crate::handlecurve::HandleCurveError::InvalidCount)
        );
    }
}
