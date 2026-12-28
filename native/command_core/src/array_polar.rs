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
use crate::protocol::{
    strip, Arg, Context, Descriptor, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
    Value,
};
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

/// DOCUMENTED (command help, ArrayPolar): the accept step's options. `Items` and `Angle`
/// re-enter the count and the fill angle (OURS names); `StepAngle` is the angle between
/// copies, `Rotate` turns the copies as they are arrayed, `ZOffset` lifts each copy along
/// the axis, `Preview` draws the result before it is accepted.
pub const OPTION_ITEMS: &str = "Items";
pub const OPTION_STEP_ANGLE: &str = "StepAngle";
pub const OPTION_ANGLE: &str = "Angle";
pub const OPTION_ROTATE: &str = "Rotate";
pub const OPTION_Z_OFFSET: &str = "ZOffset";
pub const OPTION_PREVIEW: &str = "Preview";

/// `NcArrayPolarState.flags`.
pub const ARRAY_POLAR_HAS_CENTER: u32 = 1;
pub const ARRAY_POLAR_HAS_COUNT: u32 = 2;
pub const ARRAY_POLAR_HAS_FILL: u32 = 4;

/// Step indices (`NcArrayPolarState.step_index`).
const STEP_CENTER: usize = 1;
const STEP_COUNT: usize = 2;
const STEP_FILL: usize = 3;
const STEP_ACCEPT: usize = 4;

/// A row-major 3x4 rigid transform.
pub type Rows3x4 = [[f64; 4]; 3];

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
                options: vec![
                    OptionSpec {
                        name: OPTION_ITEMS.into(),
                        kind: OptionKind::NumberValue,
                        default: None,
                    },
                    OptionSpec {
                        name: OPTION_STEP_ANGLE.into(),
                        kind: OptionKind::NumberValue,
                        default: None,
                    },
                    OptionSpec {
                        name: OPTION_ANGLE.into(),
                        kind: OptionKind::NumberValue,
                        default: None,
                    },
                    OptionSpec {
                        name: OPTION_ROTATE.into(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(true)),
                    },
                    OptionSpec {
                        name: OPTION_Z_OFFSET.into(),
                        kind: OptionKind::NumberValue,
                        default: Some(Value::Number(0.0)),
                    },
                    OptionSpec {
                        name: OPTION_PREVIEW.into(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(true)),
                    },
                ],
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                // The options belong to the accept step only.
                step_options: vec![
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    vec![0, 1, 2, 3, 4, 5],
                ],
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
pub struct ArrayPolarState {
    /// The selection's bounding-box centre the host reports for `Rotate=No` (the point
    /// each unturned copy orbits; OURS: the help does not name the reference point).
    pivot: Option<[f64; 3]>,
}

/// A count typed for `Items`: whole and at least 2 (the count step's own rules).
fn check_items(v: f64) -> Result<f64, Option<String>> {
    if !v.is_finite() || v != v.trunc() {
        return Err(None);
    }
    if v < 2.0 {
        return Err(Some("Number must be bigger than or equal to 2".into()));
    }
    if v > f64::from(u32::MAX) {
        return Err(Some(refusal(ArrayPolarError::NonFiniteInput)));
    }
    Ok(v)
}

impl ArrayPolarState {
    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let step = match input {
            Input::Cancel => Step::finish(Some(format!("{NAME} cancelled"))),
            Input::Point(p) if protocol.step_index == STEP_CENTER => {
                protocol.advance_arg(Arg::Point(p))
            }
            Input::Point(_) | Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => self.text(protocol, "", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => self.text(protocol, t, ctx),
        };
        Self::sync(protocol);
        Ok(step)
    }

    /// The host's `Rotate=No` reference point (the selection's bounding-box centre).
    pub fn set_pivot(&mut self, pivot: [f64; 3]) {
        self.pivot = Some(pivot);
    }

    /// `Rotate=No` at the accept step still waits for the host's reference point.
    pub fn wants_pivot(&self, protocol: &Protocol) -> bool {
        protocol.step_index == STEP_ACCEPT && !Self::rotate(protocol) && self.pivot.is_none()
    }

    /// Mirror the count and fill into the accept step's `Items`, `StepAngle`, `Angle`.
    fn sync(protocol: &mut Protocol) {
        let (Some(count), Some(fill)) = (
            Self::number(protocol, STEP_COUNT),
            Self::number(protocol, STEP_FILL),
        ) else {
            return;
        };
        protocol.set_option_value(OPTION_ITEMS, Value::Number(count));
        protocol.set_option_value(OPTION_ANGLE, Value::Number(fill));
        if let Ok(step) = narwhal_pure_core::array_polar_spec::step_angle_deg(count as usize, fill)
        {
            protocol.set_option_value(OPTION_STEP_ANGLE, Value::Number(step));
        }
    }

    fn rotate(protocol: &Protocol) -> bool {
        !matches!(
            protocol.option_value(OPTION_ROTATE),
            Some(Value::Bool(false))
        )
    }

    /// `Preview=Yes` (the default) at the accept step.
    pub fn previews(protocol: &Protocol) -> bool {
        protocol.step_index == STEP_ACCEPT
            && !matches!(
                protocol.option_value(OPTION_PREVIEW),
                Some(Value::Bool(false))
            )
    }

    fn z_offset(protocol: &Protocol) -> f64 {
        match protocol.option_value(OPTION_Z_OFFSET) {
            Some(Value::Number(v)) => *v,
            _ => 0.0,
        }
    }

    /// An option typed at the accept step; a refused value restores the option's mirror.
    fn accept_option(protocol: &mut Protocol, line: &str, ctx: &Context<'_>) -> Step {
        let (step, event) = protocol.feed_text_with_option_event(line, ctx);
        let Some(OptionEvent::Set(name, Value::Number(v))) = event else {
            return step;
        };
        let count = Self::number(protocol, STEP_COUNT).unwrap_or(2.0);
        let refused = |why: Option<String>| Step::stay(why);
        match name.as_str() {
            OPTION_ITEMS => match check_items(v) {
                Ok(n) => protocol.args[STEP_COUNT] = Arg::Number(n),
                Err(why) => return refused(why),
            },
            OPTION_ANGLE => {
                if !v.is_finite() || v == 0.0 {
                    return refused(Some(refusal(ArrayPolarError::ZeroFillAngle)));
                }
                protocol.args[STEP_FILL] = Arg::Number(v);
            }
            OPTION_STEP_ANGLE => {
                if !v.is_finite() || v == 0.0 {
                    return refused(Some(refusal(ArrayPolarError::ZeroFillAngle)));
                }
                // OURS: a step that closes the circle keeps the full turn (n copies over
                // 360); any other step spans (n - 1) steps.
                let full = (v.abs() * count - DEFAULT_FILL).abs() <= 1e-9;
                let fill = if full {
                    DEFAULT_FILL.copysign(v)
                } else {
                    v * (count - 1.0)
                };
                protocol.args[STEP_FILL] = Arg::Number(fill);
            }
            OPTION_Z_OFFSET if !v.is_finite() => {
                protocol.set_option_value(OPTION_Z_OFFSET, Value::Number(0.0));
                return refused(Some(format!("{} is not a number", text::format_g(v))));
            }
            _ => {}
        }
        step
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
            STEP_ACCEPT if raw.is_empty() && !protocol.has_pending_option() => Step::execute(),
            STEP_ACCEPT if protocol.has_pending_option() || protocol.matches_any_option(raw) => {
                let step = Self::accept_option(protocol, line, ctx);
                // A refused value: the mirrors return to the count and fill in force.
                Self::sync(protocol);
                step
            }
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
        let rotate = if Self::rotate(protocol) {
            RotateMode::Yes
        } else {
            match self.pivot {
                Some(pivot) => RotateMode::No { pivot },
                None => {
                    return Err(format!(
                        "{NAME}: Rotate=No needs the selection's centre, which this host does \
                         not report. Nothing was created."
                    ))
                }
            }
        };
        let steps = compute_polar_steps(&ArrayPolarSpec {
            center,
            axis: normal,
            count: count as usize,
            fill_deg: fill,
            rotate,
        })
        .map_err(refusal)?;
        // DOCUMENTED ZOffset: copy `i` moves `i * ZOffset` along the (unit) axis.
        let z = Self::z_offset(protocol);
        let len = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        let lift = if z != 0.0 && len > 0.0 {
            normal.map(|c| c / len * z)
        } else {
            [0.0; 3]
        };
        let transforms = steps
            .iter()
            .skip(1)
            .map(|s| {
                let mut m = [s.matrix[0], s.matrix[1], s.matrix[2]];
                let i = s.index as f64;
                for (row, l) in m.iter_mut().zip(lift) {
                    row[3] += i * l;
                }
                m
            })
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
