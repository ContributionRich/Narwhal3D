//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Revolve` (#52): the profile, the two axis points (Enter at the second = the CPlane Z
//! direction), the start and revolution angles with their Enter defaults, `FullCircle`,
//! `DeleteInput`, `SplitAtTangents` and the refused `Output=SubD` / `Deformable=Yes`.
//! MEASURED from the retired `commands.py` `RevolveCmd`; option policy and angle bounds are
//! `narwhal_pure_core::revolve_options`.
//!
//! The host answers one geometry query: a picked or typed point at an angle step is fed as
//! `Input::CurvePoint(point, zero)`, where `zero` is the angle's zero direction about the
//! axis (from the axis toward the profile, which only the host can evaluate). The angle
//! itself is measured here. The host then builds the effect's exact surface of revolution
//! with OCCT; a faceted fallback is never offered.

use crate::engine::{Error, Input, Payload};
use crate::protocol::{strip, Arg, Context, OptionEvent, Protocol, Step, StepKind, Value};
use crate::protocol::{Descriptor, OptionKind, OptionSpec};
use crate::text;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::revolve_options::{
    resolve_revolve_angles, validate_revolve_options, RevolveAngles, RevolveOptionError,
};
use std::sync::{Arc, OnceLock};

const NAME: &str = "Revolve";

/// Step indices (MEASURED `RevolveCmd.steps`).
pub const STEP_CURVE: usize = 0;
pub const STEP_AXIS_START: usize = 1;
pub const STEP_AXIS_END: usize = 2;
pub const STEP_START_ANGLE: usize = 3;
pub const STEP_REVOLUTION: usize = 4;

/// `RevolveSnapshot::flags` and `NcRevolveState.flags`.
pub const REVOLVE_FULL_CIRCLE: u32 = 1;
pub const REVOLVE_DELETE_INPUT: u32 = 2;
pub const REVOLVE_SPLIT_AT_TANGENTS: u32 = 4;
pub const REVOLVE_HAS_AXIS_START: u32 = 8;
pub const REVOLVE_HAS_AXIS_END: u32 = 16;
pub const REVOLVE_HAS_START_ANGLE: u32 = 32;

/// Effect row 3 flags (`[flags, 0, 0]`).
pub const REVOLVE_EFFECT_SPLIT_AT_TANGENTS: u32 = 1;
pub const REVOLVE_EFFECT_DELETE_INPUT: u32 = 2;

const ON_AXIS: &str = "Revolve: that point is on the axis -- pick off it";
const ZERO_REVOLUTION: &str = "Revolve: the revolution angle must not be 0";
const RANGE: &str = "Revolve: revolution angle must be in (0, 360] degrees (non-zero)";
const NOT_FINITE: &str = "Revolve: angles must be finite numbers";

/// One validated build: the profile, the axis, the normalized angles and the flags.
#[derive(Clone, Debug, PartialEq)]
pub struct RevolveRequest {
    pub name: String,
    pub axis: [[f64; 3]; 2],
    pub angles: RevolveAngles,
    pub split_at_tangents: bool,
    pub delete_input: bool,
}

impl RevolveRequest {
    /// `nc_session_effect_points` rows: axis start, axis end, `[start, end, revolution]`
    /// in degrees, `[flags, 0, 0]`.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut flags = 0;
        if self.split_at_tangents {
            flags |= REVOLVE_EFFECT_SPLIT_AT_TANGENTS;
        }
        if self.delete_input {
            flags |= REVOLVE_EFFECT_DELETE_INPUT;
        }
        let a = &self.angles;
        vec![
            self.axis[0],
            self.axis[1],
            [a.start_deg, a.end_deg, a.revolution_deg],
            [f64::from(flags), 0.0, 0.0],
        ]
    }
}

/// Read-only state for the host's prompt, option display, angle query and preview.
#[derive(Clone, Debug, PartialEq)]
pub struct RevolveSnapshot {
    pub step_index: usize,
    pub step_count: usize,
    pub pending_option: Option<usize>,
    pub flags: u32,
    pub axis_start: [f64; 3],
    pub axis_end: [f64; 3],
    pub start_angle: f64,
    pub names: Vec<String>,
}

/// MEASURED `RevolveCmd.steps` and `RevolveCmd.options`, in declaration order.
pub fn descriptor() -> Arc<Descriptor> {
    static REVOLVE: OnceLock<Arc<Descriptor>> = OnceLock::new();
    REVOLVE
        .get_or_init(|| {
            let toggle = |name: &str| OptionSpec {
                name: name.into(),
                kind: OptionKind::Toggle,
                default: Some(Value::Bool(false)),
            };
            Arc::new(Descriptor {
                name: NAME.into(),
                steps: vec![
                    ("Curve:".into(), StepKind::Name),
                    ("Start of revolve axis:".into(), StepKind::Point),
                    (
                        "End of revolve axis (Press Enter to use CPlane z-axis direction):".into(),
                        StepKind::Point,
                    ),
                    ("Start angle <0>:".into(), StepKind::Distance),
                    ("Revolution angle <360>:".into(), StepKind::Distance),
                ],
                variable_points: false,
                options: vec![
                    OptionSpec {
                        name: "Output".into(),
                        kind: OptionKind::Enum(vec!["Surface".into(), "SubD".into()]),
                        default: Some(Value::Text("Surface".into())),
                    },
                    toggle("DeleteInput"),
                    OptionSpec {
                        name: "FullCircle".into(),
                        kind: OptionKind::Mode,
                        default: None,
                    },
                    toggle("SplitAtTangents"),
                    toggle("Deformable"),
                    // MEASURED (help): No starts the revolve at the profile (0 degrees)
                    // without asking; Yes (OURS default, the earlier behaviour) asks.
                    OptionSpec {
                        name: "AskForStartAngle".into(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(true)),
                    },
                ],
                preselect_names: 1,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                // MEASURED (live): the start-angle prompt lists AskForStartAngle right after
                // FullCircle; the revolution-angle prompt no longer offers it.
                step_options: vec![
                    vec![0, 1, 2, 3, 4, 5],
                    vec![0, 1, 2, 3, 4, 5],
                    vec![0, 1, 2, 3, 4, 5],
                    vec![0, 1, 2, 5, 3, 4],
                    vec![0, 1, 2, 3, 4],
                ],
            })
        })
        .clone()
}

fn number(arg: Option<&Arg>) -> Option<f64> {
    match arg {
        Some(Arg::Number(v)) => Some(*v),
        _ => None,
    }
}

fn point(arg: Option<&Arg>) -> Option<[f64; 3]> {
    match arg {
        Some(Arg::Point(p)) => Some(*p),
        _ => None,
    }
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

/// `v` with its component along the unit `axis` removed.
fn flatten(v: [f64; 3], axis: [f64; 3]) -> [f64; 3] {
    let k = dot(v, axis);
    [v[0] - k * axis[0], v[1] - k * axis[1], v[2] - k * axis[2]]
}

/// The angle (degrees, right-handed about the axis `start -> end`) of `point` from the zero
/// direction `zero`. `Err(Malformed)` for a degenerate axis or zero direction (the host
/// must not send one); `Ok(None)` when `point` lies on the axis.
pub fn pick_angle(
    start: [f64; 3],
    end: [f64; 3],
    zero: [f64; 3],
    point: [f64; 3],
) -> Result<Option<f64>, Error> {
    let axis = sub(end, start);
    let n = dot(axis, axis).sqrt();
    if n <= 1e-12 {
        return Err(Error::Malformed);
    }
    let axis = [axis[0] / n, axis[1] / n, axis[2] / n];
    let r = flatten(zero, axis);
    let m = dot(r, r).sqrt();
    if m <= 1e-9 {
        return Err(Error::Malformed);
    }
    let r = [r[0] / m, r[1] / m, r[2] / m];
    let v = flatten(sub(point, start), axis);
    if dot(v, v) <= 1e-18 {
        return Ok(None);
    }
    Ok(Some(dot(cross(r, v), axis).datan2(dot(r, v)).to_degrees()))
}

fn option_refusal(error: RevolveOptionError) -> String {
    match error {
        RevolveOptionError::OutputSubDUnsupported => "Revolve: Output=SubD is not implemented yet",
        RevolveOptionError::SplitAtTangentsUnsupported => {
            "Revolve: the SplitAtTangents option is not implemented yet"
        }
        RevolveOptionError::DeformableUnsupported => {
            "Revolve: the Deformable option is not implemented yet"
        }
        RevolveOptionError::InvalidOutputMode => {
            "Revolve: Output is not supported (expected Surface)"
        }
    }
    .into()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RevolveState {
    /// `FullCircle` was chosen before the axis was complete: commit once it is.
    full_circle: bool,
}

impl RevolveState {
    fn toggle(protocol: &Protocol, name: &str) -> bool {
        matches!(protocol.option_value(name), Some(Value::Bool(true)))
    }

    fn output(protocol: &Protocol) -> String {
        match protocol.option_value("Output") {
            Some(Value::Text(v)) => v.clone(),
            _ => "Surface".into(),
        }
    }

    fn check_options(protocol: &Protocol) -> Result<(), String> {
        validate_revolve_options(
            &Self::output(protocol),
            Self::toggle(protocol, "SplitAtTangents"),
            Self::toggle(protocol, "Deformable"),
        )
        .map_err(option_refusal)
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let step = match input {
            Input::Cancel => Step::finish(Some(format!("{NAME} cancelled"))),
            Input::CurvePoint(p, zero) => self.picked_angle(protocol, p, zero)?,
            Input::Point(p) => {
                let i = protocol.step_index;
                if protocol.has_pending_option() || !(STEP_AXIS_START..=STEP_AXIS_END).contains(&i)
                {
                    // An angle pick is measured from the profile, which only the host reaches.
                    return Err(if i >= STEP_START_ANGLE {
                        Error::Unsupported
                    } else {
                        Error::Malformed
                    });
                }
                protocol.advance_arg(Arg::Point(p))
            }
            Input::Enter => self.text(protocol, "", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => self.text(protocol, t, ctx),
        };
        let step = self.commit_full_circle(protocol, step);
        Ok(Self::skip_start_angle(protocol, step))
    }

    /// AskForStartAngle=No: the start angle is 0 and its prompt is never shown.
    fn skip_start_angle(protocol: &mut Protocol, step: Step) -> Step {
        if !matches!(
            protocol.option_value("AskForStartAngle"),
            Some(Value::Bool(false))
        ) || protocol.has_pending_option()
            || step.next != crate::protocol::Next::Continue
            || protocol.step_index != STEP_START_ANGLE
            || protocol.args.len() != STEP_START_ANGLE
        {
            return step;
        }
        let mut next = protocol.advance_arg(Arg::Number(0.0));
        if next.message.is_none() {
            next.message = step.message;
        }
        next
    }

    /// MEASURED `RevolveCmd._feed`: with FullCircle chosen, the axis completing commits.
    fn commit_full_circle(&self, protocol: &mut Protocol, step: Step) -> Step {
        if self.full_circle
            && step.next == crate::protocol::Next::Continue
            && protocol.step_index == STEP_START_ANGLE
            && protocol.args.len() == STEP_START_ANGLE
        {
            protocol.args.push(Arg::Number(0.0));
            protocol.step_index += 1;
            return protocol.advance_arg(Arg::Number(360.0));
        }
        step
    }

    fn picked_angle(
        &mut self,
        protocol: &mut Protocol,
        p: [f64; 3],
        zero: [f64; 3],
    ) -> Result<Step, Error> {
        let i = protocol.step_index;
        if protocol.has_pending_option() || !(STEP_START_ANGLE..=STEP_REVOLUTION).contains(&i) {
            return Err(Error::Malformed);
        }
        let (Some(a1), Some(a2)) = (point(protocol.args.get(1)), point(protocol.args.get(2)))
        else {
            return Err(Error::Malformed);
        };
        let Some(mut angle) = pick_angle(a1, a2, zero, p)? else {
            return Ok(Step::stay(Some(ON_AXIS.into())));
        };
        if i == STEP_REVOLUTION {
            // MEASURED (research_preview_14 P54): a picked revolution is from the start angle.
            angle -= number(protocol.args.get(STEP_START_ANGLE)).unwrap_or(0.0);
            if angle.abs() < 1e-9 {
                return Ok(Step::stay(Some(ZERO_REVOLUTION.into())));
            }
        }
        Ok(self.angle(protocol, angle))
    }

    /// Validate a start or revolution angle and advance (MEASURED `_parse_distance`).
    fn angle(&self, protocol: &mut Protocol, value: f64) -> Step {
        if !value.is_finite() {
            return Step::stay(Some(NOT_FINITE.into()));
        }
        if protocol.step_index == STEP_REVOLUTION
            && resolve_revolve_angles(false, None, Some(value)).is_err()
        {
            return Step::stay(Some(RANGE.into()));
        }
        protocol.advance_arg(Arg::Number(value))
    }

    fn text(&mut self, protocol: &mut Protocol, line: &str, ctx: &Context<'_>) -> Step {
        let stripped = strip(line);
        let i = protocol.step_index;
        let angle_step = i >= STEP_START_ANGLE;
        let numeric = text::parse_number(stripped, ctx.model_unit).ok();
        // A number at an angle step is the angle (`matches_option` lets a value win).
        if protocol.has_pending_option() || protocol.matches_option(stripped, ctx) {
            let (step, event) = protocol.feed_text_with_option_event(line, ctx);
            return self.option_event(protocol, step, event);
        }
        match i {
            STEP_AXIS_END if stripped.is_empty() => match point(protocol.args.get(1)) {
                // MEASURED: Enter uses the CPlane z-axis direction from the axis start.
                Some(a1) => {
                    let z = ctx.cplane.z;
                    protocol.advance_arg(Arg::Point([a1[0] + z[0], a1[1] + z[1], a1[2] + z[2]]))
                }
                None => Step::finish(Some(format!("{NAME} cancelled"))),
            },
            STEP_START_ANGLE if stripped.is_empty() => self.angle(protocol, 0.0),
            STEP_REVOLUTION if stripped.is_empty() => self.angle(protocol, 360.0),
            _ if angle_step => match numeric {
                Some(v) => self.angle(protocol, v),
                None => match text::parse_point(stripped, &ctx.cplane, None, ctx.model_unit) {
                    Err(e) => Step::stay(Some(e)),
                    // A typed point is measured from the profile: the host resolves it.
                    Ok(_) => Step::stay(Some(format!(
                        "{NAME}: there is no profile to measure the angle from"
                    ))),
                },
            },
            _ => protocol.feed_text(line, ctx),
        }
    }

    /// MEASURED `RevolveCmd.on_option_set` and `RevolveCmd.on_mode`.
    fn option_event(
        &mut self,
        protocol: &mut Protocol,
        mut step: Step,
        event: Option<OptionEvent>,
    ) -> Step {
        match event {
            Some(OptionEvent::Mode(name)) if name == "FullCircle" => {
                let i = protocol.step_index;
                if i >= STEP_REVOLUTION && protocol.args.len() == STEP_REVOLUTION {
                    self.full_circle = true;
                    return protocol.advance_arg(Arg::Number(360.0));
                }
                if i == STEP_START_ANGLE && protocol.args.len() == STEP_START_ANGLE {
                    self.full_circle = true;
                    protocol.args.push(Arg::Number(0.0));
                    protocol.step_index += 1;
                    return protocol.advance_arg(Arg::Number(360.0));
                }
                self.full_circle = true;
                step.message = Some(format!(
                    "{NAME}: FullCircle mode (360 deg once axis is defined)"
                ));
            }
            Some(OptionEvent::Set(name, _))
                if matches!(name.as_str(), "Output" | "SplitAtTangents" | "Deformable") =>
            {
                if let Err(refusal) = Self::check_options(protocol) {
                    let reset = match name.as_str() {
                        "Output" => Value::Text("Surface".into()),
                        _ => Value::Bool(false),
                    };
                    protocol.set_option_value(&name, reset);
                    step.message = Some(refusal);
                }
            }
            _ => {}
        }
        step
    }

    /// MEASURED `RevolveCmd.execute`: option refusals first, then the normalized angles.
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        Self::check_options(protocol)?;
        let args = &protocol.args;
        let name = match args.first() {
            Some(Arg::Text(n)) if !n.is_empty() => n.clone(),
            _ => return Err(format!("{NAME}: no curve selected")),
        };
        let (Some(a1), Some(a2)) = (point(args.get(1)), point(args.get(2))) else {
            return Err(format!("{NAME}: the revolve axis is incomplete"));
        };
        let angles = resolve_revolve_angles(
            self.full_circle,
            number(args.get(STEP_START_ANGLE)),
            number(args.get(STEP_REVOLUTION)),
        )
        .map_err(|_| RANGE.to_owned())?;
        Ok(Payload::CreateRevolve(RevolveRequest {
            name,
            axis: [a1, a2],
            angles,
            split_at_tangents: Self::toggle(protocol, "SplitAtTangents"),
            delete_input: Self::toggle(protocol, "DeleteInput"),
        }))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> RevolveSnapshot {
        let args = &protocol.args;
        let a1 = point(args.get(1));
        let a2 = point(args.get(2));
        let start = number(args.get(STEP_START_ANGLE));
        let mut flags = 0;
        for (on, bit) in [
            (self.full_circle, REVOLVE_FULL_CIRCLE),
            (Self::toggle(protocol, "DeleteInput"), REVOLVE_DELETE_INPUT),
            (
                Self::toggle(protocol, "SplitAtTangents"),
                REVOLVE_SPLIT_AT_TANGENTS,
            ),
            (a1.is_some(), REVOLVE_HAS_AXIS_START),
            (a2.is_some(), REVOLVE_HAS_AXIS_END),
            (start.is_some(), REVOLVE_HAS_START_ANGLE),
        ] {
            if on {
                flags |= bit;
            }
        }
        RevolveSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            pending_option: protocol.pending_option(),
            flags,
            axis_start: a1.unwrap_or([0.0; 3]),
            axis_end: a2.unwrap_or([0.0; 3]),
            start_angle: start.unwrap_or(0.0),
            names: match args.first() {
                Some(Arg::Text(n)) => vec![n.clone()],
                _ => Vec::new(),
            },
        }
    }
}

/// MEASURED `RevolveCmd.execute` result text; `name` is the published display name.
pub fn applied_message(request: &RevolveRequest, name: &str) -> Option<String> {
    if name.is_empty() || name.contains(", ") {
        return None;
    }
    Some(format!(
        "Created {name} ({} deg)",
        text::format_g(request.angles.revolution_deg)
    ))
}
