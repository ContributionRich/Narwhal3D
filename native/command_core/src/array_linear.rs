//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ArrayLinear`: copies of the selected objects spaced along one reference vector.
//!
//! MEASURED (research R29, `docs/measured/COMMAND_RESEARCH_LIVE_GEN21.md`): select the
//! objects and Enter, `Number of items <2>:`, `First reference point ( Number=4 Preview=Yes ):`,
//! `Second reference point ( Number=4 Preview=Yes ):`; the second click creates at once
//! (there is no accept step). The count includes the original, so `Number=4` makes three
//! copies at 1x, 2x and 3x the reference vector (second point minus first). One Undo removes
//! every copy.
//! DOCUMENTED (command help, ArrayLinear): `Number` is the total object count and `Preview`
//! toggles the dynamic preview; the second pick sets both direction and spacing.
//! DERIVED from the measured ArrayPolar count step (research_all_13 #007): a count below 2 is
//! refused with "Number must be bigger than or equal to 2" and a non-whole count is asked
//! again silently; ArrayLinear's own count retries were not measured.
//! OURS: Enter at a reference point cancels (as every default-less step), a second point equal
//! to the first is refused by message, and `Number`/`Preview` become the next session's
//! defaults only when an array is actually created.
//!
//! The copy offsets come from `narwhal_pure_core::array_linear::compute_linear_offsets`; the
//! host only copies the objects (exact geometry, masters and recipes follow the transform).

use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    strip, Arg, Context, Descriptor, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
    Value,
};
use crate::text;
use narwhal_pure_core::array_linear::{compute_linear_offsets, ArrayLinearError, MAX_ARRAY_COPIES};
use std::sync::{Arc, OnceLock};

const NAME: &str = "ArrayLinear";
pub const SELECT: &str = "Select objects to array:";
pub const FIRST: &str = "First reference point:";
pub const SECOND: &str = "Second reference point:";
/// MEASURED: the first session's `Number of items <2>:`.
pub const DEFAULT_COUNT: u32 = 2;
/// MEASURED: `Preview=Yes` at the first session.
pub const DEFAULT_PREVIEW: bool = true;
pub const OPTION_NUMBER: &str = "Number";
pub const OPTION_PREVIEW: &str = "Preview";
pub const COUNT_TOO_SMALL: &str = "Number must be bigger than or equal to 2";

/// `NcArrayLinearState.flags`.
pub const ARRAY_LINEAR_HAS_COUNT: u32 = 1;
pub const ARRAY_LINEAR_HAS_FIRST: u32 = 2;
pub const ARRAY_LINEAR_PREVIEW: u32 = 4;

/// Step indices (`NcArrayLinearState.step_index`).
pub const STEP_SELECT: usize = 0;
pub const STEP_COUNT: usize = 1;
pub const STEP_FIRST: usize = 2;
pub const STEP_SECOND: usize = 3;

/// One validated linear array: the objects and the translation of every copy (the original
/// excluded).
#[derive(Clone, Debug, PartialEq)]
pub struct ArrayLinearRequest {
    pub names: Vec<String>,
    pub offsets: Vec<[f64; 3]>,
}

/// Read-only state for the host's prompt mirror and the live preview.
#[derive(Clone, Debug, PartialEq)]
pub struct ArrayLinearSnapshot {
    pub step_index: usize,
    pub step_count: usize,
    pub flags: u32,
    pub count: u32,
    pub first: [f64; 3],
    pub names: Vec<String>,
}

pub fn descriptor() -> Arc<Descriptor> {
    static LINEAR: OnceLock<Arc<Descriptor>> = OnceLock::new();
    LINEAR
        .get_or_init(|| {
            Arc::new(Descriptor {
                name: NAME.into(),
                steps: vec![
                    (SELECT.into(), StepKind::ObjectsMulti),
                    ("Number of items:".into(), StepKind::Number),
                    (FIRST.into(), StepKind::Point),
                    (SECOND.into(), StepKind::Point),
                ],
                variable_points: false,
                options: vec![
                    OptionSpec {
                        name: OPTION_NUMBER.into(),
                        kind: OptionKind::NumberValue,
                        default: Some(Value::Number(f64::from(DEFAULT_COUNT))),
                    },
                    OptionSpec {
                        name: OPTION_PREVIEW.into(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(DEFAULT_PREVIEW)),
                    },
                ],
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                // MEASURED: no options at the selection or count prompts; both at the points.
                step_options: vec![Vec::new(), Vec::new(), vec![0, 1], vec![0, 1]],
            })
        })
        .clone()
}

fn refusal(error: ArrayLinearError) -> String {
    let why = match error {
        ArrayLinearError::DegenerateAxis => "the two reference points are the same",
        ArrayLinearError::InvalidCount => "too many items",
        _ => "invalid linear array parameters",
    };
    format!("{NAME}: {why}. Nothing was created.")
}

/// A typed count: `Ok(n)`, `Err(None)` for a silent retry, `Err(Some(msg))` for a refusal.
fn check_count(v: f64) -> Result<u32, Option<String>> {
    if !v.is_finite() || v != v.trunc() {
        return Err(None);
    }
    if v < 2.0 {
        return Err(Some(COUNT_TOO_SMALL.into()));
    }
    if v > (MAX_ARRAY_COPIES + 1) as f64 {
        return Err(Some(refusal(ArrayLinearError::InvalidCount)));
    }
    Ok(v as u32)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArrayLinearState {
    /// The `<n>` Enter default at the count step (the last created array's count).
    default_count: u32,
    /// Set once the host acknowledged a created array: only then are the options sticky.
    committed: bool,
}

impl Default for ArrayLinearState {
    fn default() -> Self {
        Self::new(DEFAULT_COUNT)
    }
}

impl ArrayLinearState {
    /// A session whose count step defaults to `count` (the registry's sticky value).
    pub fn new(count: u32) -> Self {
        Self {
            default_count: count.max(DEFAULT_COUNT),
            committed: false,
        }
    }

    /// Seed the options with the registry's sticky `(count, preview)`.
    pub fn seed(&self, protocol: &mut Protocol, preview: bool) {
        protocol.set_option_value(OPTION_NUMBER, Value::Number(f64::from(self.default_count)));
        protocol.set_option_value(OPTION_PREVIEW, Value::Bool(preview));
    }

    /// The count prompt carries the Enter default; the other steps use their labels.
    pub fn prompt(&self, protocol: &Protocol) -> Option<String> {
        (protocol.step_index == STEP_COUNT && !protocol.has_pending_option())
            .then(|| format!("Number of items <{}>:", self.default_count))
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        Ok(match input {
            Input::Cancel => Step::finish(Some(format!("{NAME} cancelled"))),
            Input::Point(p)
                if !protocol.has_pending_option()
                    && matches!(protocol.step_index, STEP_FIRST | STEP_SECOND) =>
            {
                self.point(protocol, p)
            }
            Input::Point(_) | Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => self.text(protocol, "", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => self.text(protocol, t, ctx),
        })
    }

    fn point(&mut self, protocol: &mut Protocol, p: [f64; 3]) -> Step {
        if protocol.step_index == STEP_SECOND {
            if let Some(first) = Self::first(protocol) {
                let d = [p[0] - first[0], p[1] - first[1], p[2] - first[2]];
                if (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() <= 1.0e-12 {
                    return Step::stay(Some(refusal(ArrayLinearError::DegenerateAxis)));
                }
            }
        }
        protocol.advance_arg(Arg::Point(p))
    }

    fn text(&mut self, protocol: &mut Protocol, line: &str, ctx: &Context<'_>) -> Step {
        let raw = strip(line);
        match protocol.step_index {
            STEP_COUNT => {
                let v = if raw.is_empty() {
                    Ok(f64::from(self.default_count))
                } else {
                    text::parse_number(raw, ctx.model_unit)
                };
                match v {
                    Err(_) => Step::stay(Some(format!("{} is not a number", text::repr(raw)))),
                    Ok(v) => match check_count(v) {
                        Ok(n) => {
                            protocol.set_option_value(OPTION_NUMBER, Value::Number(f64::from(n)));
                            protocol.advance_arg(Arg::Number(f64::from(n)))
                        }
                        Err(why) => Step::stay(why),
                    },
                }
            }
            STEP_FIRST | STEP_SECOND => {
                let before = self.count(protocol);
                let pending = protocol.has_pending_option();
                if !pending && !raw.is_empty() && !protocol.matches_any_option(raw) {
                    let last = Self::first(protocol);
                    return match text::parse_point(raw, &ctx.cplane, last, ctx.model_unit) {
                        Ok(p) => self.point(protocol, p),
                        Err(e) => Step::stay(Some(e)),
                    };
                }
                let (step, event) = protocol.feed_text_with_option_event(line, ctx);
                match event {
                    Some(OptionEvent::Set(name, Value::Number(v))) if name == OPTION_NUMBER => {
                        match check_count(v) {
                            Ok(n) => {
                                protocol.args[STEP_COUNT] = Arg::Number(f64::from(n));
                                step
                            }
                            Err(why) => {
                                protocol.set_option_value(
                                    OPTION_NUMBER,
                                    Value::Number(f64::from(before)),
                                );
                                Step::stay(why)
                            }
                        }
                    }
                    _ => step,
                }
            }
            _ => protocol.feed_text(line, ctx),
        }
    }

    fn first(protocol: &Protocol) -> Option<[f64; 3]> {
        match protocol.args.get(STEP_FIRST) {
            Some(Arg::Point(p)) => Some(*p),
            _ => None,
        }
    }

    fn count(&self, protocol: &Protocol) -> u32 {
        match protocol.option_value(OPTION_NUMBER) {
            Some(Value::Number(v)) => *v as u32,
            _ => self.default_count,
        }
    }

    fn preview(protocol: &Protocol) -> bool {
        !matches!(
            protocol.option_value(OPTION_PREVIEW),
            Some(Value::Bool(false))
        )
    }

    pub(crate) fn names(protocol: &Protocol) -> Vec<String> {
        match protocol.args.first() {
            Some(Arg::Names(n)) => n.clone(),
            Some(Arg::Text(n)) if !n.is_empty() => vec![n.clone()],
            _ => Vec::new(),
        }
    }

    /// The translation of every copy for the vector `first -> second` (original excluded).
    pub fn offsets(
        &self,
        protocol: &Protocol,
        second: [f64; 3],
    ) -> Result<Vec<[f64; 3]>, ArrayLinearError> {
        let first = Self::first(protocol).ok_or(ArrayLinearError::NonFiniteInput)?;
        let d = [
            second[0] - first[0],
            second[1] - first[1],
            second[2] - first[2],
        ];
        let unused = [0.0, 0.0, 1.0];
        compute_linear_offsets(
            [self.count(protocol), 1, 1],
            [1.0, 1.0, 1.0],
            [d, unused, unused],
        )
    }

    /// The copies the live preview draws for the cursor at the second reference point; empty
    /// at every other step, with `Preview=No`, or for a degenerate vector.
    pub fn preview_offsets(&self, protocol: &Protocol, cursor: [f64; 3]) -> Vec<[f64; 3]> {
        if protocol.step_index != STEP_SECOND || !Self::preview(protocol) {
            return Vec::new();
        }
        self.offsets(protocol, cursor).unwrap_or_default()
    }

    /// The created array: copies 1..count along the reference vector.
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        let names = Self::names(protocol);
        if names.is_empty() {
            return Err("Nothing selected".into());
        }
        let second = match protocol.args.get(STEP_SECOND) {
            Some(Arg::Point(p)) => *p,
            _ => return Err(refusal(ArrayLinearError::NonFiniteInput)),
        };
        let offsets = self.offsets(protocol, second).map_err(refusal)?;
        Ok(Payload::CreateArrayLinear(ArrayLinearRequest {
            names,
            offsets,
        }))
    }

    /// Called when the host acknowledged the created copies.
    pub fn commit(&mut self) {
        self.committed = true;
    }

    /// The next session's `(count, preview)`, only after a created array.
    pub fn remembered(&self, protocol: &Protocol) -> Option<(u32, bool)> {
        self.committed
            .then(|| (self.count(protocol), Self::preview(protocol)))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> ArrayLinearSnapshot {
        let first = Self::first(protocol);
        let mut flags = 0;
        if protocol.args.len() > STEP_COUNT {
            flags |= ARRAY_LINEAR_HAS_COUNT;
        }
        if first.is_some() {
            flags |= ARRAY_LINEAR_HAS_FIRST;
        }
        if Self::preview(protocol) {
            flags |= ARRAY_LINEAR_PREVIEW;
        }
        ArrayLinearSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            flags,
            count: self.count(protocol),
            first: first.unwrap_or([0.0; 3]),
            names: Self::names(protocol),
        }
    }
}

/// The host's result text is the created copy count in canonical decimal.
pub fn applied_message(request: &ArrayLinearRequest, text: &str) -> Option<String> {
    let made: usize = text.parse().ok()?;
    if made == 0 || text != made.to_string() || made > request.offsets.len() * request.names.len() {
        return None;
    }
    Some(format!("Created {made} array element(s)"))
}
