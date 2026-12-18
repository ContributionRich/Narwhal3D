//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ArrayPolar` (#705): copies of the selected objects about the active CPlane normal.
//! MEASURED from the retired `commands.py` `ArrayPolarCmd` (research_all_13 #007, the
//! partial-fill spec #465): Enter at the centre takes the CPlane origin, a count below 2
//! prints "Number must be bigger than or equal to 2" and asks again, a non-whole count is
//! asked again silently, Enter at the fill angle is 360, and only Enter at "Press Enter to
//! accept" creates. The axis is the CPlane normal through the centre; the step angles and
//! the exact rigid transform of every copy come from `narwhal_pure_core::array_polar_spec`.
//! The host only copies the objects.

use crate::engine::{Error, Input, Payload};
use crate::protocol::{strip, Arg, Context, Descriptor, Protocol, Step, StepKind};
use crate::text;
use narwhal_pure_core::array_polar_spec::{
    compute_polar_steps, ArrayPolarError, ArrayPolarSpec, RotateMode,
};
use std::sync::{Arc, OnceLock};

const NAME: &str = "ArrayPolar";
pub const SELECT: &str = "Select objects to array:";
pub const CENTER: &str = "Center of polar array. Press Enter to use the CPlane origin:";
pub const COUNT: &str = "Number of items:";
pub const FILL: &str = "Angle to fill or first reference point <360>:";
pub const ACCEPT: &str = "Press Enter to accept:";
/// MEASURED: Enter at the fill angle is a full turn.
pub const DEFAULT_FILL: f64 = 360.0;

/// `NcArrayPolarState.flags`.
pub const ARRAY_POLAR_HAS_CENTER: u32 = 1;
pub const ARRAY_POLAR_HAS_COUNT: u32 = 2;
pub const ARRAY_POLAR_HAS_FILL: u32 = 4;

/// Step indices (`NcArrayPolarState.step_index`).
const STEP_CENTER: usize = 1;
const STEP_COUNT: usize = 2;
const STEP_FILL: usize = 3;
const STEP_ACCEPT: usize = 4;

/// One validated polar array: the objects and the row-major 3x4 rigid transform of every
/// copy (the original excluded).
#[derive(Clone, Debug, PartialEq)]
pub struct ArrayPolarRequest {
    pub names: Vec<String>,
    pub transforms: Vec<[[f64; 4]; 3]>,
}

impl ArrayPolarRequest {
    /// Four rows per copy: the three rotation rows, then the translation column.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        self.transforms
            .iter()
            .flat_map(|m| {
                [
                    [m[0][0], m[0][1], m[0][2]],
                    [m[1][0], m[1][1], m[1][2]],
                    [m[2][0], m[2][1], m[2][2]],
                    [m[0][3], m[1][3], m[2][3]],
                ]
            })
            .collect()
    }
}

/// Read-only state for the host's prompt mirror and the live preview.
#[derive(Clone, Debug, PartialEq)]
pub struct ArrayPolarSnapshot {
    pub step_index: usize,
    pub step_count: usize,
    pub flags: u32,
    pub count: u32,
    pub center: [f64; 3],
    pub fill: f64,
    pub names: Vec<String>,
}

pub fn descriptor() -> Arc<Descriptor> {
    static POLAR: OnceLock<Arc<Descriptor>> = OnceLock::new();
    POLAR
        .get_or_init(|| {
            Arc::new(Descriptor {
                name: NAME.into(),
                steps: vec![
                    (SELECT.into(), StepKind::ObjectsMulti),
                    (CENTER.into(), StepKind::Point),
                    (COUNT.into(), StepKind::Number),
                    (FILL.into(), StepKind::Number),
                    (ACCEPT.into(), StepKind::Text),
                ],
                variable_points: false,
                options: Vec::new(),
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            })
        })
        .clone()
}

/// MEASURED `native_array_polar._raise_rc` wording, "ArrayPolar: <why>. Nothing was created."
fn refusal(error: ArrayPolarError) -> String {
    let why = match error {
        ArrayPolarError::ZeroFillAngle => "fill angle cannot be 0",
        ArrayPolarError::InvalidCount => "item count must be at least 2",
        _ => "invalid polar array parameters",
    };
    format!("{NAME}: {why}. Nothing was created.")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrayPolarState;

impl ArrayPolarState {
    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        Ok(match input {
            Input::Cancel => Step::finish(Some(format!("{NAME} cancelled"))),
            Input::Point(p) if protocol.step_index == STEP_CENTER => {
                protocol.advance_arg(Arg::Point(p))
            }
            Input::Point(_) | Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => self.text(protocol, "", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => self.text(protocol, t, ctx),
        })
    }

    fn text(&mut self, protocol: &mut Protocol, line: &str, ctx: &Context<'_>) -> Step {
        let raw = strip(line);
        match protocol.step_index {
            STEP_CENTER if raw.is_empty() => protocol.advance_arg(Arg::Point(ctx.cplane.origin)),
            STEP_CENTER => match text::parse_point(raw, &ctx.cplane, None, ctx.model_unit) {
                Ok(p) => protocol.advance_arg(Arg::Point(p)),
                Err(e) => Step::stay(Some(e)),
            },
            STEP_COUNT => match text::parse_number(raw, ctx.model_unit) {
                // MEASURED: Enter at the count (no default) cancels, as every default-less step.
                _ if raw.is_empty() => Step::finish(Some(format!("{NAME} cancelled"))),
                Err(_) => Step::stay(Some(format!("{} is not a number", text::repr(raw)))),
                // MEASURED: a non-whole count is asked again with no message.
                Ok(v) if v != v.trunc() => Step::stay(None),
                Ok(v) if v < 2.0 => {
                    Step::stay(Some("Number must be bigger than or equal to 2".into()))
                }
                Ok(v) if v > f64::from(u32::MAX) => {
                    Step::stay(Some(refusal(ArrayPolarError::NonFiniteInput)))
                }
                Ok(v) => protocol.advance_arg(Arg::Number(v)),
            },
            STEP_FILL if raw.is_empty() => protocol.advance_arg(Arg::Number(DEFAULT_FILL)),
            STEP_FILL => match text::parse_number(raw, ctx.model_unit) {
                Ok(v) if v.is_finite() => protocol.advance_arg(Arg::Number(v)),
                _ => Step::stay(Some(format!("{} is not a number", text::repr(raw)))),
            },
            STEP_ACCEPT if raw.is_empty() => Step::execute(),
            STEP_ACCEPT => Step::stay(Some(format!("{NAME}: press Enter to accept"))),
            _ => protocol.feed_text(line, ctx),
        }
    }

    fn center(protocol: &Protocol) -> Option<[f64; 3]> {
        match protocol.args.get(STEP_CENTER) {
            Some(Arg::Point(p)) => Some(*p),
            _ => None,
        }
    }

    fn number(protocol: &Protocol, at: usize) -> Option<f64> {
        match protocol.args.get(at) {
            Some(Arg::Number(v)) => Some(*v),
            _ => None,
        }
    }

    fn names(protocol: &Protocol) -> Vec<String> {
        match protocol.args.first() {
            Some(Arg::Names(n)) => n.clone(),
            Some(Arg::Text(n)) if !n.is_empty() => vec![n.clone()],
            _ => Vec::new(),
        }
    }

    /// MEASURED `ArrayPolarCmd.execute`: rotate copies 1..count about the CPlane normal.
    pub fn payload(&self, protocol: &Protocol, normal: [f64; 3]) -> Result<Payload, String> {
        let names = Self::names(protocol);
        if names.is_empty() {
            return Err("Nothing selected".into());
        }
        let (Some(center), Some(count), Some(fill)) = (
            Self::center(protocol),
            Self::number(protocol, STEP_COUNT),
            Self::number(protocol, STEP_FILL),
        ) else {
            return Err(refusal(ArrayPolarError::NonFiniteInput));
        };
        let steps = compute_polar_steps(&ArrayPolarSpec {
            center,
            axis: normal,
            count: count as usize,
            fill_deg: fill,
            rotate: RotateMode::Yes,
        })
        .map_err(refusal)?;
        let transforms = steps
            .iter()
            .skip(1)
            .map(|s| [s.matrix[0], s.matrix[1], s.matrix[2]])
            .collect();
        Ok(Payload::CreateArrayPolar(ArrayPolarRequest {
            names,
            transforms,
        }))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> ArrayPolarSnapshot {
        let center = Self::center(protocol);
        let count = Self::number(protocol, STEP_COUNT);
        let fill = Self::number(protocol, STEP_FILL);
        let mut flags = 0;
        for (on, bit) in [
            (center.is_some(), ARRAY_POLAR_HAS_CENTER),
            (count.is_some(), ARRAY_POLAR_HAS_COUNT),
            (fill.is_some(), ARRAY_POLAR_HAS_FILL),
        ] {
            if on {
                flags |= bit;
            }
        }
        ArrayPolarSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            flags,
            count: count.map_or(0, |v| v as u32),
            center: center.unwrap_or([0.0; 3]),
            fill: fill.unwrap_or(0.0),
            names: Self::names(protocol),
        }
    }
}

/// MEASURED `ArrayPolarCmd.execute` result; `text` is the created copy count in decimal.
pub fn applied_message(request: &ArrayPolarRequest, text: &str) -> Option<String> {
    let made: usize = text.parse().ok()?;
    if made == 0
        || text != made.to_string()
        || made > request.transforms.len() * request.names.len()
    {
        return None;
    }
    Some(format!("Created {made} array element(s)"))
}
