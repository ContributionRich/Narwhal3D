//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ExtrudeCrv` (#229): the dynamic steps (`Direction`, `SetBasePoint`, `ToBoundary`), the
//! extrusion axis, the signed distance and the remembered default. MEASURED from `commands.py`
//! `ExtrudeCmd`. The host answers one geometry query, the reference curve's start point and
//! plane normal (`Input::CurvePoint`), and builds exactly the effect's rows.

use crate::engine::{Error, Input, Payload};
use crate::protocol::{strip, Arg, Context, Next, Protocol, Step, StepKind, Value};
use narwhal_pure_core::extrude_plan;

/// Bits of `points[0][1]` of `EffectKind::ExtrudeCrv` and of `ExtrudeSnapshot::flags`.
pub const EXTRUDE_BOTH_SIDES: u32 = 1;
pub const EXTRUDE_SOLID: u32 = 2;
pub const EXTRUDE_DELETE_INPUT: u32 = 4;
pub const EXTRUDE_SPLIT_AT_TANGENTS: u32 = 8;
/// The last effect name is the boundary object and there is no distance.
pub const EXTRUDE_TO_BOUNDARY: u32 = 16;

const NAME: &str = "ExtrudeCrv";
const DISTANCE_STEP: &str = "Extrusion distance:";
const BOUNDARY_STEP: &str = "Select boundary surface:";
/// MEASURED `ExtrudeCmd.update_extrusion_hover`: a smaller projection has no side.
const HOVER_EPS: f64 = 1e-9;

/// One exact build: the curves, where they go and how the result is published.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtrudeRequest {
    /// The curves in selection order, then the boundary object when `flags` says so.
    pub names: Vec<String>,
    pub distance: f64,
    pub flags: u32,
    pub direction: [f64; 3],
}

impl ExtrudeRequest {
    pub fn to_boundary(&self) -> bool {
        self.flags & EXTRUDE_TO_BOUNDARY != 0
    }
}

/// Read-only state for the host's preview, pick constraint and prompts.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtrudeSnapshot {
    pub step_index: usize,
    pub step_count: usize,
    pub pending_option: Option<usize>,
    pub flags: u32,
    pub direction_index: Option<usize>,
    pub base_index: Option<usize>,
    pub default_distance: f64,
    pub names: Vec<String>,
    /// Every point collected so far, in step order (step 1 onward).
    pub points: Vec<[f64; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtrudeState {
    direction_index: Option<usize>,
    base_index: Option<usize>,
    boundary: bool,
    /// The reference curve's start point and, when it is closed, its plane normal.
    frame: Option<([f64; 3], Option<[f64; 3]>)>,
    default_distance: f64,
    remembered: Option<f64>,
}

impl ExtrudeState {
    pub fn new(default_distance: f64) -> Self {
        Self {
            default_distance,
            ..Self::default()
        }
    }

    /// The distance of an acknowledged extrusion, for the next session's default.
    pub fn remembered(&self) -> Option<f64> {
        self.remembered
    }

    pub fn acknowledge(&mut self, request: &ExtrudeRequest) {
        if !request.to_boundary() {
            self.remembered = Some(request.distance);
        }
    }

    fn at_distance(&self, protocol: &Protocol) -> bool {
        !self.boundary && protocol.step_index + 1 == protocol.active_steps().len()
    }

    pub fn prompt(&self, protocol: &Protocol) -> Option<String> {
        self.at_distance(protocol).then(|| {
            format!(
                "Extrusion distance <{}>:",
                crate::text::format_num(self.default_distance)
            )
        })
    }

    fn direction_pending(&self, protocol: &Protocol) -> bool {
        self.direction_index
            .is_some_and(|i| protocol.args.len() < i + 2)
    }

    fn base_pending(&self, protocol: &Protocol) -> bool {
        self.base_index.is_some_and(|i| protocol.args.len() <= i)
    }

    fn set_last_step(&mut self, protocol: &mut Protocol, boundary: bool) {
        let mut steps = protocol.active_steps().to_vec();
        if let Some(last) = steps.last_mut() {
            *last = if boundary {
                (BOUNDARY_STEP.into(), StepKind::Objects)
            } else {
                (DISTANCE_STEP.into(), StepKind::DistanceOrPoint)
            };
        }
        protocol.set_steps(steps);
        self.boundary = boundary;
    }

    /// MEASURED `ExtrudeCmd.on_mode`, its refusals and their order included.
    fn mode(&mut self, name: &str, protocol: &mut Protocol) -> Step {
        let at = protocol.step_index;
        let insert = |protocol: &mut Protocol, labels: &[&str]| {
            let mut steps = protocol.active_steps().to_vec();
            for (i, label) in labels.iter().enumerate() {
                steps.insert(at + i, ((*label).into(), StepKind::Point));
            }
            protocol.set_steps(steps);
        };
        let message = match name {
            _ if at < 1 => "choose the curve first",
            "Direction" if self.direction_index.is_some() => "choose the curve first",
            "Direction" if self.base_pending(protocol) => {
                "finish picking SetBasePoint before Direction"
            }
            "Direction" => {
                self.direction_index = Some(at);
                insert(
                    protocol,
                    &["Base point for direction:", "Second point for direction:"],
                );
                "pick the extrusion direction"
            }
            "SetBasePoint" if self.boundary => "SetBasePoint does not apply in ToBoundary mode",
            "SetBasePoint" if self.direction_pending(protocol) => {
                "finish picking Direction before SetBasePoint"
            }
            "SetBasePoint" if self.base_pending(protocol) => "pick the base point first",
            "SetBasePoint" => {
                self.base_index = Some(at);
                insert(protocol, &["Extrusion base point:"]);
                "pick the base point for extrusion distance"
            }
            _ => {
                if !self.boundary {
                    if self.base_pending(protocol) {
                        if let Some(index) = self.base_index.take() {
                            let mut steps = protocol.active_steps().to_vec();
                            steps.remove(index);
                            protocol.set_steps(steps);
                        }
                    }
                    self.set_last_step(protocol, true);
                }
                "select a boundary surface"
            }
        };
        Step::stay(Some(format!("{NAME}: {message}")))
    }

    fn arg_point(protocol: &Protocol, index: usize) -> Option<[f64; 3]> {
        match protocol.args.get(index) {
            Some(Arg::Point(p)) => Some(*p),
            _ => None,
        }
    }

    /// The unit axis the distance is measured and the curve extruded along.
    fn axis(&self, protocol: &Protocol, cplane_z: [f64; 3]) -> Result<[f64; 3], String> {
        let picked = self.direction_index.and_then(|i| {
            Some((
                Self::arg_point(protocol, i)?,
                Self::arg_point(protocol, i + 1)?,
            ))
        });
        match picked {
            Some((from, to)) => {
                extrude_plan::direction_from_points(from, to).map_err(|code| match code {
                    extrude_plan::ERR_DEGENERATE => {
                        format!("{NAME}: the two direction points coincide")
                    }
                    _ => format!("{NAME}: the extrusion direction is not finite"),
                })
            }
            None => {
                let normal = self.frame.and_then(|(_, normal)| normal);
                extrude_plan::default_direction(normal, cplane_z)
                    .map_err(|_| format!("{NAME}: the extrusion direction is not finite"))
            }
        }
    }

    /// Where a picked distance is measured from: SetBasePoint, else the curve's start.
    fn origin(&self, protocol: &Protocol) -> Option<[f64; 3]> {
        self.base_index
            .and_then(|i| Self::arg_point(protocol, i))
            .or(self.frame.map(|(start, _)| start))
    }

    /// MEASURED `extrusion_typed_distance`: a positive typed distance goes to the side the
    /// cursor last previewed; a negative one keeps its sign.
    fn hovers_behind(&self, protocol: &Protocol, cursor: [f64; 3], z: [f64; 3]) -> bool {
        let (Some(origin), Ok(axis)) = (self.origin(protocol), self.axis(protocol, z)) else {
            return false;
        };
        extrude_plan::signed_distance_from_base(origin, cursor, axis)
            .is_ok_and(|side| side < -HOVER_EPS)
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let (line, cursor) = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{NAME} cancelled")))),
            Input::CurvePoint(start, normal) => {
                if protocol.args.is_empty() {
                    return Err(Error::Malformed); // no curve was chosen yet
                }
                self.frame = Some((start, (normal != [0.0; 3]).then_some(normal)));
                return Ok(Step::stay(None));
            }
            Input::Point(p) => {
                let step = protocol.feed_point(p).ok_or(Error::Unsupported)?;
                return Ok(self.need_curve(protocol, step));
            }
            Input::Enter => ("", None),
            Input::Text(t) => (t, None),
            Input::TextWithCursor(t, cursor) => (t, Some(cursor)),
        };
        match to_boundary_assignment(line) {
            Some(true) => return Ok(self.mode("ToBoundary", protocol)),
            Some(false) => {
                if self.boundary {
                    self.set_last_step(protocol, false);
                }
                return Ok(Step::stay(Some(format!("{NAME}: ToBoundary=No"))));
            }
            None => {}
        }
        if let Some(mode) = protocol.peek_mode(line, ctx).map(str::to_owned) {
            return Ok(self.mode(&mode, protocol));
        }
        let distance_step = self.at_distance(protocol) && !protocol.has_pending_option();
        if distance_step && strip(line).is_empty() && self.default_distance != 0.0 {
            return Ok(protocol.advance_arg(Arg::Number(self.default_distance)));
        }
        let mut step = protocol.feed_text_with(line, ctx, true);
        // MEASURED `ExtrudeCmd.on_option_set`.
        if protocol.option_value("Output") == Some(&Value::Text("SubD".into())) {
            protocol.set_option_value("Output", Value::Text("Surface".into()));
            step.message = Some(format!("{NAME}: Output=SubD is not implemented yet"));
        }
        if distance_step && step.next == Next::Execute {
            if let (Some(Arg::Number(v)), Some(cursor)) = (protocol.args.last(), cursor) {
                let v = *v;
                if v > 0.0 {
                    protocol.retract();
                    let behind = self.hovers_behind(protocol, cursor, ctx.cplane.z);
                    step = protocol.advance_arg(Arg::Number(if behind { -v } else { v }));
                }
            }
        }
        Ok(self.need_curve(protocol, step))
    }

    /// A point distance is measured from the reference curve, so without one it is asked again.
    fn need_curve(&self, protocol: &mut Protocol, step: Step) -> Step {
        if step.next == Next::Execute
            && matches!(protocol.args.last(), Some(Arg::Point(_)))
            && self.frame.is_none()
        {
            protocol.retract();
            return Step::stay(Some("there is no curve to extrude to that point".into()));
        }
        step
    }

    fn flags(&self, protocol: &Protocol) -> u32 {
        let bit = |name: &str, bit: u32| match protocol.option_value(name) {
            Some(Value::Bool(true)) => bit,
            _ => 0,
        };
        let boundary = if self.boundary {
            EXTRUDE_TO_BOUNDARY
        } else {
            0
        };
        bit("BothSides", EXTRUDE_BOTH_SIDES)
            | bit("Solid", EXTRUDE_SOLID)
            | bit("DeleteInput", EXTRUDE_DELETE_INPUT)
            | bit("SplitAtTangents", EXTRUDE_SPLIT_AT_TANGENTS)
            | boundary
    }

    pub fn payload(&self, protocol: &Protocol, cplane_z: [f64; 3]) -> Result<Payload, String> {
        let mut names = match protocol.args.first() {
            Some(Arg::Names(names)) if !names.is_empty() => names.clone(),
            _ => return Err(format!("{NAME}: select curves to extrude")),
        };
        let flags = self.flags(protocol);
        let direction = self.axis(protocol, cplane_z)?;
        let distance = match protocol.args.last() {
            Some(Arg::Text(boundary)) if self.boundary => {
                if flags & EXTRUDE_BOTH_SIDES != 0 {
                    return Err(format!(
                        "{NAME}: ToBoundary cannot be combined with BothSides"
                    ));
                }
                names.push(boundary.clone());
                0.0
            }
            Some(Arg::Number(d)) if d.is_finite() => *d,
            Some(Arg::Point(p)) => self
                .origin(protocol)
                .and_then(|o| extrude_plan::signed_distance_from_base(o, *p, direction).ok())
                .ok_or_else(|| format!("{NAME}: the extrusion distance is not finite"))?,
            _ => return Err(format!("{NAME}: the extrusion distance is not finite")),
        };
        if distance == 0.0 && !self.boundary {
            return Err(format!("{NAME}: the extrusion distance must not be zero"));
        }
        Ok(Payload::ExtrudeCrv(ExtrudeRequest {
            names,
            distance,
            flags,
            direction,
        }))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> ExtrudeSnapshot {
        ExtrudeSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            pending_option: protocol.pending_option(),
            flags: self.flags(protocol),
            direction_index: self.direction_index,
            base_index: self.base_index,
            default_distance: self.default_distance,
            names: match protocol.args.first() {
                Some(Arg::Names(names)) => names.clone(),
                _ => Vec::new(),
            },
            points: protocol
                .args
                .iter()
                .filter_map(|a| match a {
                    Arg::Point(p) => Some(*p),
                    _ => None,
                })
                .collect(),
        }
    }
}

/// MEASURED `ExtrudeCmd` messages: "Created X (h=5)", "Created 2 extrusions: X, Y (ToBoundary)".
pub fn applied_message(request: &ExtrudeRequest, names: &str) -> Option<String> {
    if names.is_empty() || names.split(", ").any(str::is_empty) {
        return None;
    }
    let how = if request.to_boundary() {
        "ToBoundary".to_owned()
    } else {
        format!("h={}", crate::text::format_g(request.distance))
    };
    Some(match names.split(", ").count() {
        1 => format!("Created {names} ({how})"),
        made => format!("Created {made} extrusions: {names} ({how})"),
    })
}

/// MEASURED `commands._parse_to_boundary_assignment`: toolbar macros such as
/// `_ToBoundary=_Yes` and `ToBoundary=No`.
fn to_boundary_assignment(text: &str) -> Option<bool> {
    let (key, value) = strip(text).split_once('=')?;
    if !strip(key)
        .trim_start_matches('_')
        .eq_ignore_ascii_case("toboundary")
    {
        return None;
    }
    let value = strip(value).trim_start_matches('_').to_ascii_lowercase();
    match value.as_str() {
        "yes" | "y" | "on" | "true" | "1" => Some(true),
        "no" | "n" | "off" | "false" | "0" => Some(false),
        _ => None,
    }
}
