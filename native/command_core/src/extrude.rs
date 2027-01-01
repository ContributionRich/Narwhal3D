//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ExtrudeCrv` (#229): the dynamic steps (`Direction`, `SetBasePoint`, `ToBoundary`), the
//! extrusion axis, the signed distance and the remembered default. MEASURED from `commands.py`
//! `ExtrudeCmd`. The host answers one geometry query, the reference curve's start point and
//! plane normal (`Input::CurvePoint`), and builds exactly the effect's rows.

use crate::engine::{Error, Input, Payload};
use crate::protocol::{strip, Arg, Context, Next, Protocol, Step, StepKind, Value};
use narwhal_pure_core::extrude_plan::{
    self, DirectionContext, DirectionMode, ExtrudeMode, ExtrudeParams,
};

/// Bits of `points[0][1]` of `EffectKind::ExtrudeCrv` and of `ExtrudeSnapshot::flags`.
pub const EXTRUDE_BOTH_SIDES: u32 = 1;
pub const EXTRUDE_SOLID: u32 = 2;
pub const EXTRUDE_DELETE_INPUT: u32 = 4;
pub const EXTRUDE_SPLIT_AT_TANGENTS: u32 = 8;
/// The last effect name is the boundary object and there is no distance.
pub const EXTRUDE_TO_BOUNDARY: u32 = 16;
/// With `EXTRUDE_TO_BOUNDARY`: the direction was picked, so the host follows it as it is;
/// without it the host turns the default one to the side where the boundary is.
pub const EXTRUDE_DIRECTION: u32 = 32;

/// Bits of the unified `Extrude` command's request flags (`EffectKind::Extrude`).
pub const EXTRUDE_CMD_BOTH_SIDES: u32 = 1;
pub const EXTRUDE_CMD_SOLID: u32 = 2;
pub const EXTRUDE_CMD_DELETE_INPUT: u32 = 4;
pub const EXTRUDE_CMD_KEEP_ORIGINAL: u32 = 8;
/// The taper was clamped into the safe range (the popup shows a warning).
pub const EXTRUDE_CMD_CLAMPED: u32 = 16;
/// Tapered BothSides must be built as two halves and joined.
pub const EXTRUDE_CMD_SPLIT_HALVES: u32 = 32;
/// `flags >> EXTRUDE_CMD_CORNERS_SHIFT & 3`: 0 Sharp, 1 Round, 2 Smooth.
pub const EXTRUDE_CMD_CORNERS_SHIFT: u32 = 8;

const NAME: &str = "ExtrudeCrv";
const UNIFIED_NAME: &str = "Extrude";
const SRF_NAME: &str = "ExtrudeSrf";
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

/// One unified `Extrude` build: what to extrude, along which unit direction, and
/// the exact plan the popup's parameters produced.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtrudeCommandRequest {
    /// The curves and/or surfaces in selection order.
    pub names: Vec<String>,
    pub direction: [f64; 3],
    /// Signed distance along `direction`; BothSides runs `±distance` when positive.
    pub distance: f64,
    /// Effective taper in degrees, positive growing outward (the popup's sign).
    pub taper_deg: f64,
    /// `EXTRUDE_CMD_*` bits; corners are in `flags >> EXTRUDE_CMD_CORNERS_SHIFT & 3`.
    pub flags: u32,
}

impl ExtrudeCommandRequest {
    pub fn corners(&self) -> u32 {
        (self.flags >> EXTRUDE_CMD_CORNERS_SHIFT) & 3
    }

    pub fn both_sides(&self) -> bool {
        self.flags & EXTRUDE_CMD_BOTH_SIDES != 0
    }

    pub fn solid(&self) -> bool {
        self.flags & EXTRUDE_CMD_SOLID != 0
    }

    pub fn delete_input(&self) -> bool {
        self.flags & EXTRUDE_CMD_DELETE_INPUT != 0
    }

    pub fn keep_original(&self) -> bool {
        self.flags & EXTRUDE_CMD_KEEP_ORIGINAL != 0
    }

    /// Whether the inputs leave the document. OURS: KeepOriginal (not a reference
    /// option) wins over DeleteInput, so only DeleteInput=Yes without it removes them.
    pub fn removes_input(&self) -> bool {
        self.delete_input() && !self.keep_original()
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
    /// The unified `Extrude` popup's live parameters (CommandId::Extrude).
    unified: ExtrudeParams,
    /// The session is the unified `Extrude`, not `ExtrudeCrv`.
    unified_active: bool,
    /// The session is `ExtrudeSrf`: the same distance step, a surface instead of curves.
    srf_active: bool,
}

impl ExtrudeState {
    pub fn new(default_distance: f64) -> Self {
        Self {
            default_distance,
            ..Self::default()
        }
    }

    /// The unified popup's parameters.
    pub fn unified_params(&self) -> &ExtrudeParams {
        &self.unified
    }

    /// Mark this session as the unified `Extrude` (its messages use its own name).
    pub fn set_unified_active(&mut self, on: bool) {
        self.unified_active = on;
    }

    /// Mark this session as `ExtrudeSrf` (its messages use its own name).
    pub fn set_srf_active(&mut self, on: bool) {
        self.srf_active = on;
    }

    fn name(&self) -> &'static str {
        if self.unified_active {
            UNIFIED_NAME
        } else if self.srf_active {
            SRF_NAME
        } else {
            NAME
        }
    }

    /// Read the popup's option values back from the protocol after every feed.
    pub fn sync_unified(&mut self, protocol: &Protocol) {
        let toggle = |name: &str, fallback: bool| match protocol.option_value(name) {
            Some(Value::Bool(b)) => *b,
            _ => fallback,
        };
        self.unified.mode = match protocol.option_value("Mode") {
            Some(Value::Text(m)) if m == "Tapered" => ExtrudeMode::Tapered,
            _ => ExtrudeMode::Straight,
        };
        if let Some(value) = protocol.option_value("DraftAngle") {
            let deg = match value {
                Value::Number(v) => Some(*v),
                Value::Text(t) => t.trim().parse().ok(),
                _ => None,
            };
            if let Some(deg) = deg {
                self.unified.taper_deg = deg;
            }
        }
        self.unified.both_sides = toggle("BothSides", false);
        self.unified.flip = toggle("FlipAngle", false);
        self.unified.cap_ends = toggle("Solid", false);
        self.unified.keep_original = toggle("KeepOriginal", false);
        self.unified.direction_mode = if self.direction_index.is_some() {
            DirectionMode::PickAxis
        } else {
            DirectionMode::Normal
        };
    }

    /// The corners style code (0 Sharp, 1 Round, 2 Smooth) the popup selected.
    pub fn corners(&self, protocol: &Protocol) -> u32 {
        match protocol.option_value("Corners") {
            Some(Value::Text(c)) if c == "Round" => 1,
            Some(Value::Text(c)) if c == "Smooth" => 2,
            _ => 0,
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

    /// Remember a distance the unified `Extrude` acknowledged (the next Enter default).
    pub fn remember_distance(&mut self, distance: f64) {
        if distance.is_finite() {
            self.remembered = Some(distance);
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
            _ if at < 1 && self.srf_active => "choose the surface first",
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
        Step::stay(Some(format!("{}: {message}", self.name())))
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
                        format!("{}: the two direction points coincide", self.name())
                    }
                    _ => format!("{}: the extrusion direction is not finite", self.name()),
                })
            }
            None => {
                let normal = self.frame.and_then(|(_, normal)| normal);
                extrude_plan::default_direction(normal, cplane_z)
                    .map_err(|_| format!("{}: the extrusion direction is not finite", self.name()))
            }
        }
    }

    /// The axis a picked distance is constrained to (`ExtrudeCmd.axis_constraint`): the
    /// distance origin and unit extrusion direction, once the host answered the frame.
    pub fn distance_axis(
        &self,
        protocol: &Protocol,
        cplane_z: [f64; 3],
    ) -> Option<([f64; 3], [f64; 3])> {
        self.frame?;
        Some((self.origin(protocol)?, self.axis(protocol, cplane_z).ok()?))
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
            Input::Cancel => return Ok(Step::finish(Some(format!("{} cancelled", self.name())))),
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
                return Ok(Step::stay(Some(format!("{}: ToBoundary=No", self.name()))));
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
            let what = if self.srf_active { "surface" } else { "curve" };
            return Step::stay(Some(format!("there is no {what} to extrude to that point")));
        }
        step
    }

    fn flags(&self, protocol: &Protocol) -> u32 {
        let bit = |name: &str, bit: u32| match protocol.option_value(name) {
            Some(Value::Bool(true)) => bit,
            _ => 0,
        };
        let boundary = match (self.boundary, self.direction_index) {
            (false, _) => 0,
            (true, None) => EXTRUDE_TO_BOUNDARY,
            (true, Some(_)) => EXTRUDE_TO_BOUNDARY | EXTRUDE_DIRECTION,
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
                if flags & EXTRUDE_SPLIT_AT_TANGENTS != 0 {
                    return Err(format!(
                        "{NAME}: SplitAtTangents is not implemented yet with ToBoundary"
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

    /// The unified `Extrude` request: names, resolved direction, distance and the
    /// popup's parameters planned by `narwhal_pure_core::extrude_plan`.
    pub fn unified_payload(
        &self,
        protocol: &Protocol,
        cplane_z: [f64; 3],
    ) -> Result<Payload, String> {
        let names = match protocol.args.first() {
            Some(Arg::Names(names)) if !names.is_empty() && names.iter().all(|n| !n.is_empty()) => {
                names.clone()
            }
            _ => {
                return Err(format!(
                    "{UNIFIED_NAME}: select curves or surfaces to Extrude"
                ))
            }
        };
        let mut direction = self.axis(protocol, cplane_z)?;
        if self.unified.flip {
            direction = [-direction[0], -direction[1], -direction[2]];
        }
        let distance = match protocol.args.last() {
            Some(Arg::Number(d)) if d.is_finite() => *d,
            Some(Arg::Point(p)) => self
                .origin(protocol)
                .and_then(|o| extrude_plan::signed_distance_from_base(o, *p, direction).ok())
                .ok_or_else(|| format!("{UNIFIED_NAME}: the extrusion distance is not finite"))?,
            _ => {
                return Err(format!(
                    "{UNIFIED_NAME}: the extrusion distance is not finite"
                ))
            }
        };
        if distance == 0.0 {
            return Err(format!(
                "{UNIFIED_NAME}: the extrusion distance must not be zero"
            ));
        }
        let params = ExtrudeParams {
            direction_mode: DirectionMode::Normal,
            flip: false,
            distance,
            ..self.unified
        };
        let ctx = DirectionContext {
            face_normal: Some(direction),
            camera_forward: [0.0, 1.0, 0.0],
            picked_axis: None,
        };
        // The exact kernel measures the profile; here the plan only omits its
        // early collapse refusal (an infinite extent) and the kernel decides.
        let plan =
            extrude_plan::plan_extrusion(&params, &ctx, f64::INFINITY).map_err(unified_refusal)?;
        let mut flags = self.corners(protocol) << EXTRUDE_CMD_CORNERS_SHIFT;
        if plan.clamped() {
            flags |= EXTRUDE_CMD_CLAMPED;
        }
        if plan.split_halves() {
            flags |= EXTRUDE_CMD_SPLIT_HALVES;
        }
        if self.unified.both_sides {
            flags |= EXTRUDE_CMD_BOTH_SIDES;
        }
        if self.unified.cap_ends {
            flags |= EXTRUDE_CMD_SOLID;
        }
        if self.unified.keep_original {
            flags |= EXTRUDE_CMD_KEEP_ORIGINAL;
        }
        if matches!(
            protocol.option_value("DeleteInput"),
            Some(Value::Bool(true))
        ) {
            flags |= EXTRUDE_CMD_DELETE_INPUT;
        }
        Ok(Payload::Extrude(ExtrudeCommandRequest {
            names,
            direction,
            distance,
            taper_deg: plan.taper_deg,
            flags,
        }))
    }

    /// The signed distance of the answered distance step and the unit axis it runs
    /// along (a typed number, or a picked point measured from the origin).
    fn signed_distance(
        &self,
        protocol: &Protocol,
        cplane_z: [f64; 3],
    ) -> Result<(f64, [f64; 3]), String> {
        let name = self.name();
        let direction = self.axis(protocol, cplane_z)?;
        let distance = match protocol.args.last() {
            Some(Arg::Number(d)) if d.is_finite() => *d,
            Some(Arg::Point(p)) => self
                .origin(protocol)
                .and_then(|o| extrude_plan::signed_distance_from_base(o, *p, direction).ok())
                .ok_or_else(|| format!("{name}: the extrusion distance is not finite"))?,
            _ => return Err(format!("{name}: the extrusion distance is not finite")),
        };
        if distance == 0.0 {
            return Err(format!("{name}: the extrusion distance must not be zero"));
        }
        Ok((distance, direction))
    }

    /// `ExtrudeSrf`'s exact request: the surfaces, the signed distance and, when a
    /// Direction was picked, its unit axis in `point` (`SURFACE_DIRECTION`); otherwise the
    /// host extrudes along the surface's plane normal or the CPlane Z, as before.
    /// ToBoundary (#51): the last step answered the boundary object instead of a distance;
    /// it goes in `boundary` with `SURFACE_TO_BOUNDARY` and distance 0.
    pub fn srf_payload(&self, protocol: &Protocol, cplane_z: [f64; 3]) -> Result<Payload, String> {
        use crate::surface_cmds as sc;
        let names = sc::names_at(protocol, 0);
        if names.is_empty() {
            return Err(format!("{SRF_NAME}: nothing selected -- nothing changed"));
        }
        let bit = |name: &str, bit: u32| match protocol.option_value(name) {
            Some(Value::Bool(true)) => bit,
            _ => 0,
        };
        let picked = self.direction_index.is_some();
        let mut flags = bit("Solid", sc::SURFACE_SOLID)
            | bit("BothSides", sc::SURFACE_BOTH_SIDES)
            | bit("DeleteInput", sc::SURFACE_DELETE_INPUT)
            | if picked { sc::SURFACE_DIRECTION } else { 0 };
        let mut boundary = None;
        let (distance, direction) = if self.boundary {
            // MATCH ExtrudeCrv's ToBoundary: one side only.
            if flags & sc::SURFACE_BOTH_SIDES != 0 {
                return Err(format!(
                    "{SRF_NAME}: ToBoundary cannot be combined with BothSides"
                ));
            }
            let last = protocol.active_steps().len() - 1;
            let name = (sc::names_at(protocol, last).into_iter().next())
                .ok_or_else(|| format!("{SRF_NAME}: no boundary surface selected"))?;
            boundary = Some(name);
            flags |= sc::SURFACE_TO_BOUNDARY;
            (0.0, self.axis(protocol, cplane_z)?)
        } else {
            self.signed_distance(protocol, cplane_z)?
        };
        Ok(Payload::Surface(Box::new(sc::SurfaceRequest {
            command: crate::engine::CommandId::ExtrudeSrf,
            names,
            sections: Vec::new(),
            point: picked.then_some(direction),
            distance,
            draft_deg: 0.0,
            corners: String::new(),
            flags,
            faces: Vec::new(),
            picks: Vec::new(),
            boundary,
            cplane_z,
        })))
    }

    /// The live extrusion vector with the cursor answering the distance step: the
    /// ExtrudeSrf ghost's translation. `None` off the distance step or before the frame.
    pub fn preview_vector(
        &self,
        protocol: &Protocol,
        cursor: [f64; 3],
        cplane_z: [f64; 3],
    ) -> Option<[f64; 3]> {
        if !self.at_distance(protocol)
            || protocol.has_pending_option()
            || protocol.args.len() != protocol.step_index
            || self.direction_pending(protocol)
            || self.base_pending(protocol)
        {
            return None;
        }
        let (origin, axis) = self.distance_axis(protocol, cplane_z)?;
        let d = extrude_plan::signed_distance_from_base(origin, cursor, axis).ok()?;
        Some(axis.map(|v| v * d))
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
            // ExtrudeSrf's single-object step answers one name as text.
            names: match protocol.args.first() {
                Some(Arg::Names(names)) => names.clone(),
                Some(Arg::Text(name)) if self.srf_active && !name.is_empty() => {
                    vec![name.clone()]
                }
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

/// The unified `Extrude` APPLIED message, with the draft angle when one was used.
pub fn unified_applied_message(request: &ExtrudeCommandRequest, names: &str) -> Option<String> {
    if names.is_empty() || names.split(", ").any(str::is_empty) {
        return None;
    }
    let draft = if request.taper_deg != 0.0 {
        format!(", draft={}°", crate::text::format_g(request.taper_deg))
    } else {
        String::new()
    };
    let height = format!("h={}{draft}", crate::text::format_g(request.distance));
    Some(match names.split(", ").count() {
        1 => format!("Created {names} ({height})"),
        made => format!("Created {made} extrusions: {names} ({height})"),
    })
}

/// The unified plan's refusal codes as the popup's warning text.
fn unified_refusal(code: i32) -> String {
    match code {
        extrude_plan::ERR_TAPER_COLLAPSE => {
            format!("{UNIFIED_NAME}: the draft angle collapses the profile")
        }
        extrude_plan::ERR_MISSING_AXIS => {
            format!("{UNIFIED_NAME}: no axis picked yet: pick an edge, axis or two points")
        }
        extrude_plan::ERR_DEGENERATE => {
            format!("{UNIFIED_NAME}: the extrusion distance must not be zero")
        }
        _ => format!("{UNIFIED_NAME}: the extrusion direction is not finite"),
    }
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
