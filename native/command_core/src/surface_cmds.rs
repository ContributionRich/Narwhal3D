//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Surface commands for the native host: `PlanarSrf`, `EdgeSrf`, `Cap`, `ExtrudeSrf`,
//! `ExtrudeCrvToPoint`, `ExtrudeCrvTapered`, `Sweep1` and `OffsetSrf`. MEASURED (steps,
//! prompts, options and defaults) from the Python twins: `commands.py` `PlanarSrfCmd`,
//! `EdgeSrfCmd`, `ExtrudeSrfCmd`, `ExtrudeCrvToPointCmd`, `ExtrudeCrvTaperedCmd`,
//! `OffsetSrfCmd` and `solid_commands.py` `CapCmd`, `Sweep1Cmd`.
//!
//! The session only collects the inputs; the host builds each result as an exact OCCT
//! recipe (`planar_face`, `edge_surface`, `cap`, `prism`, `extrude_to_point`, `extrusion`
//! with `draft`, `sweep1`, `offset`) and publishes it in one Undo record. Unported option
//! modes (Direction, ToBoundary, SetBasePoint, ThroughPoint, FlipAll) answer
//! "not implemented yet" through the protocol and never act silently.

use crate::engine::{CommandId, EffectKind, Error, Input, Payload};
use crate::protocol::{
    strip, Arg, Context, Descriptor, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use std::sync::{Arc, OnceLock};

pub const SURFACE_SOLID: u32 = 1;
pub const SURFACE_BOTH_SIDES: u32 = 2;
pub const SURFACE_DELETE_INPUT: u32 = 4;
pub const SURFACE_FLIP_ANGLE: u32 = 8;
/// OffsetSrf ThroughPoint: `point` is the point to offset through (the host signs it).
pub const SURFACE_THROUGH_POINT: u32 = 16;

/// MEASURED `OffsetSrfCmd.FLIP_PROMPT`.
pub const FLIP_PROMPT: &str = "Select object to flip direction. Press Enter when done:";
pub const THROUGH_PROMPT: &str = "Point to offset through:";

/// Every surface command this module runs, in the brief's order.
pub const COMMANDS: [CommandId; 8] = [
    CommandId::PlanarSrf,
    CommandId::EdgeSrf,
    CommandId::Cap,
    CommandId::ExtrudeSrf,
    CommandId::ExtrudeCrvToPoint,
    CommandId::ExtrudeCrvTapered,
    CommandId::Sweep1,
    CommandId::OffsetSrf,
];

pub fn is_surface(c: CommandId) -> bool {
    COMMANDS.contains(&c)
}

/// One exact build request: what to build from and how.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceRequest {
    pub command: CommandId,
    /// Curves / surfaces / the rail, in selection order.
    pub names: Vec<String>,
    /// Sweep1's cross-section curves.
    pub sections: Vec<String>,
    /// ExtrudeCrvToPoint's apex.
    pub point: Option<[f64; 3]>,
    /// Extrusion distance (signed) or offset distance.
    pub distance: f64,
    /// ExtrudeCrvTapered's draft angle in degrees.
    pub draft_deg: f64,
    /// ExtrudeCrvTapered's Corners (Sharp, Round, Smooth).
    pub corners: String,
    pub flags: u32,
    /// The active CPlane normal: the default direction's side (`extrude_plan::default_direction`).
    pub cplane_z: [f64; 3],
}

impl SurfaceRequest {
    pub fn flag(&self, bit: u32) -> bool {
        self.flags & bit != 0
    }

    pub fn kind(&self) -> EffectKind {
        effect_kind(self.command)
    }

    /// `[distance, draft_deg, flags]`, then the apex when there is one.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut out = vec![[self.distance, self.draft_deg, f64::from(self.flags)]];
        out.push(self.cplane_z);
        out.extend(self.point);
        out
    }

    pub fn all_names(&self) -> Vec<String> {
        self.names.iter().chain(&self.sections).cloned().collect()
    }
}

pub fn effect_kind(c: CommandId) -> EffectKind {
    match c {
        CommandId::PlanarSrf => EffectKind::CreatePlanarSrf,
        CommandId::EdgeSrf => EffectKind::CreateEdgeSrf,
        CommandId::Cap => EffectKind::CapObjects,
        CommandId::ExtrudeSrf => EffectKind::ExtrudeSrf,
        CommandId::ExtrudeCrvToPoint => EffectKind::ExtrudeCrvToPoint,
        CommandId::ExtrudeCrvTapered => EffectKind::ExtrudeCrvTapered,
        CommandId::Sweep1 => EffectKind::CreateSweep1,
        _ => EffectKind::OffsetSrf,
    }
}

fn option(name: &str, kind: OptionKind, default: Option<Value>) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind,
        default,
    }
}

fn toggle(name: &str, on: bool) -> OptionSpec {
    option(name, OptionKind::Toggle, Some(Value::Bool(on)))
}

fn mode(name: &str) -> OptionSpec {
    option(name, OptionKind::Mode, None)
}

fn build(name: &str, steps: &[(&str, StepKind)], options: Vec<OptionSpec>) -> Arc<Descriptor> {
    Arc::new(Descriptor {
        name: name.into(),
        steps: steps.iter().map(|(p, k)| ((*p).into(), *k)).collect(),
        variable_points: false,
        options,
        preselect_names: 1,
        cancel_on_empty_set: true,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    })
}

pub fn descriptor(c: CommandId) -> Arc<Descriptor> {
    static ALL: OnceLock<Vec<Arc<Descriptor>>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        use StepKind::*;
        vec![
            build(
                "PlanarSrf",
                &[("Select planar curves to build surface:", ObjectsMulti)],
                Vec::new(),
            ),
            build(
                "EdgeSrf",
                &[("Select 2, 3, or 4 open curves:", ObjectsMulti)],
                Vec::new(),
            ),
            build(
                "Cap",
                &[("Select objects to cap:", ObjectsMulti)],
                Vec::new(),
            ),
            build(
                "ExtrudeSrf",
                &[
                    ("Select surfaces to Extrude:", Objects),
                    ("Extrusion distance:", Distance),
                ],
                vec![
                    mode("Direction"),
                    toggle("BothSides", false),
                    toggle("Solid", false),
                    toggle("DeleteInput", false),
                    mode("ToBoundary"),
                    mode("SetBasePoint"),
                ],
            ),
            build(
                "ExtrudeCrvToPoint",
                &[
                    ("Select curve to extrude:", Objects),
                    ("Point to extrude to:", Point),
                ],
                vec![
                    toggle("Solid", true),
                    toggle("DeleteInput", false),
                    mode("ToBoundary"),
                ],
            ),
            build(
                "ExtrudeCrvTapered",
                &[
                    ("Select curves to extrude:", Objects),
                    ("Extrusion distance:", Distance),
                ],
                vec![
                    mode("Direction"),
                    option(
                        "DraftAngle",
                        OptionKind::NumberValue,
                        Some(Value::Number(5.0)),
                    ),
                    toggle("Solid", true),
                    option(
                        "Corners",
                        OptionKind::Enum(vec!["Sharp".into(), "Round".into(), "Smooth".into()]),
                        Some(Value::Text("Sharp".into())),
                    ),
                    toggle("DeleteInput", false),
                    toggle("FlipAngle", false),
                    mode("ToBoundary"),
                    mode("SetBasePoint"),
                ],
            ),
            build(
                "Sweep1",
                &[
                    ("Select rail:", Objects),
                    (
                        "Select cross-section curves. Press Enter when done:",
                        ObjectsMulti,
                    ),
                ],
                vec![mode("Freeform"), mode("Roadlike")],
            ),
            build(
                "OffsetSrf",
                &[
                    ("Select surfaces or polysurfaces to offset:", Objects),
                    (FLIP_PROMPT, Text),
                ],
                vec![
                    option(
                        "Distance",
                        OptionKind::NumberValue,
                        Some(Value::Number(1.0)),
                    ),
                    toggle("Solid", true),
                    toggle("DeleteInput", true),
                    option(
                        "Corner",
                        OptionKind::Enum(vec!["Sharp".into(), "Round".into()]),
                        Some(Value::Text("Sharp".into())),
                    ),
                    mode("ThroughPoint"),
                    mode("FlipAll"),
                    toggle("Loose", false),
                    option(
                        "Tolerance",
                        OptionKind::NumberValue,
                        Some(Value::Number(0.0)),
                    ),
                    toggle("BothSides", false),
                ],
            ),
        ]
    });
    let i = COMMANDS.iter().position(|x| *x == c).unwrap_or(0);
    all[i].clone()
}

fn names_at(protocol: &Protocol, i: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let raw = match protocol.args.get(i) {
        Some(Arg::Names(n)) => n.clone(),
        Some(Arg::Text(n)) => vec![n.clone()],
        _ => Vec::new(),
    };
    for n in raw {
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

fn on(protocol: &Protocol, name: &str) -> bool {
    matches!(protocol.option_value(name), Some(Value::Bool(true)))
}

fn number(protocol: &Protocol, name: &str, default: f64) -> f64 {
    match protocol.option_value(name) {
        Some(Value::Number(v)) => *v,
        _ => default,
    }
}

/// The effect for a completed session, or the refusal (MEASURED messages where Python has one).
pub fn payload(
    c: CommandId,
    state: &SurfaceState,
    protocol: &Protocol,
    cplane_z: [f64; 3],
) -> Result<Payload, String> {
    let name = descriptor(c).name.clone();
    let names = names_at(protocol, 0);
    if names.is_empty() {
        return Err(format!("{name}: nothing selected -- nothing changed"));
    }
    let mut r = SurfaceRequest {
        command: c,
        names,
        sections: Vec::new(),
        point: None,
        distance: 0.0,
        draft_deg: 0.0,
        corners: String::new(),
        flags: 0,
        cplane_z,
    };
    let bit = |n: &str, b: u32| if on(protocol, n) { b } else { 0 };
    r.flags = bit("Solid", SURFACE_SOLID)
        | bit("BothSides", SURFACE_BOTH_SIDES)
        | bit("DeleteInput", SURFACE_DELETE_INPUT)
        | bit("FlipAngle", SURFACE_FLIP_ANGLE);
    match c {
        CommandId::EdgeSrf if !(2..=4).contains(&r.names.len()) => {
            return Err("EdgeSrf: select 2, 3, or 4 curves".into());
        }
        CommandId::ExtrudeSrf | CommandId::ExtrudeCrvTapered => {
            r.distance = match protocol.args.get(1) {
                Some(Arg::Number(d)) if d.is_finite() => *d,
                _ => return Err(format!("{name}: the extrusion distance is not finite")),
            };
            if r.distance == 0.0 {
                return Err(format!("{name}: the extrusion distance must not be zero"));
            }
            if c == CommandId::ExtrudeCrvTapered {
                r.draft_deg = number(protocol, "DraftAngle", 5.0);
                r.corners = match protocol.option_value("Corners") {
                    Some(Value::Text(t)) => t.clone(),
                    _ => "Sharp".into(),
                };
                if !(r.draft_deg.is_finite() && r.draft_deg.abs() < 90.0) {
                    return Err(format!(
                        "{name}: DraftAngle must be between -90 and 90 degrees"
                    ));
                }
            }
        }
        CommandId::ExtrudeCrvToPoint => {
            r.point = match protocol.args.get(1) {
                Some(Arg::Point(p)) => Some(*p),
                _ => return Err(format!("{name}: pick the point to extrude to")),
            };
        }
        CommandId::Sweep1 => {
            r.sections = names_at(protocol, 1);
            if r.sections.is_empty() {
                return Err("Sweep1: select at least one cross-section curve".into());
            }
            if r.sections.len() > 1 {
                return Err(
                    "Sweep1: more than one cross-section is not implemented in the \
                            native host yet"
                        .into(),
                );
            }
        }
        CommandId::OffsetSrf => {
            if let Some(Arg::Point(p)) = protocol.args.get(1) {
                r.point = Some(*p);
                r.flags |= SURFACE_THROUGH_POINT;
            }
            if on(protocol, "BothSides") {
                return Err(
                    "OffsetSrf: BothSides is not implemented in the native host yet".into(),
                );
            }
            r.distance = number(protocol, "Distance", 1.0) * if state.flip { -1.0 } else { 1.0 };
            if !r.distance.is_finite() || r.distance == 0.0 {
                return Err("OffsetSrf: the offset distance must not be zero".into());
            }
        }
        _ => {}
    }
    Ok(Payload::Surface(r))
}

/// The APPLIED message: "Created X" (MEASURED `PlanarSrfCmd`/`EdgeSrfCmd` style), with the
/// command's own detail.
pub fn applied_message(r: &SurfaceRequest, text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    Some(match r.command {
        CommandId::EdgeSrf => format!("Created {text} from {} edge curves", r.names.len()),
        CommandId::Cap => format!("Capped: {text}"),
        CommandId::ExtrudeSrf | CommandId::ExtrudeCrvTapered => {
            format!("Created {text} (h={})", crate::text::format_g(r.distance))
        }
        CommandId::OffsetSrf => format!(
            "Created {text} (offset {})",
            crate::text::format_g(r.distance)
        ),
        _ => format!("Created {text}"),
    })
}

/// Per-session state of the commands with their own input rules (OffsetSrf).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurfaceState {
    /// FlipAll / naming the surface at the flip prompt (MEASURED `OffsetSrfCmd._flip`).
    pub flip: bool,
    /// ThroughPoint chosen: the second step asks for a point.
    pub through: bool,
}

impl SurfaceState {
    /// MEASURED `OffsetSrfCmd.on_mode` / `_feed` / `on_option_set`.
    pub fn feed_offset(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        const NAME: &str = "OffsetSrf";
        let line = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{NAME} cancelled")))),
            Input::Point(p) => return protocol.feed_point(p).ok_or(Error::Unsupported),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
        };
        let raw = strip(line);
        if let Some(mode) = protocol.peek_mode(line, ctx).map(str::to_owned) {
            return Ok(match mode.as_str() {
                "ThroughPoint" if protocol.step_index != 1 => Step::stay(Some(format!(
                    "{NAME}: select the surface first, then choose ThroughPoint"
                ))),
                "ThroughPoint" => {
                    self.through = true;
                    let mut steps = protocol.active_steps().to_vec();
                    steps[1] = (THROUGH_PROMPT.into(), StepKind::Point);
                    protocol.set_steps(steps);
                    Step::stay(None)
                }
                _ => {
                    self.flip = !self.flip;
                    Step::stay(None)
                }
            });
        }
        let at_flip = protocol.step_index == 1 && !protocol.has_pending_option() && !self.through;
        if at_flip {
            if raw.is_empty() {
                return Ok(protocol.advance_arg(Arg::Text(String::new())));
            }
            let first = match protocol.args.first() {
                Some(Arg::Names(n)) => n.first().cloned(),
                Some(Arg::Text(n)) => Some(n.clone()),
                _ => None,
            };
            if first.is_some_and(|n| n.eq_ignore_ascii_case(raw)) {
                self.flip = !self.flip;
                return Ok(Step::stay(None));
            }
            if let Ok(v) = crate::text::parse_number(raw, ctx.model_unit) {
                return Ok(self.distance(protocol, v));
            }
        }
        let before = protocol.option_value("Distance").cloned();
        let step = protocol.feed_text(line, ctx);
        if let Some(Value::Number(v)) = protocol.option_value("Distance").cloned() {
            if Some(Value::Number(v)) != before && v <= 0.0 {
                protocol.set_option_value("Distance", before.unwrap_or(Value::Number(1.0)));
                return Ok(Step::stay(Some(format!(
                    "{NAME}: the distance must be positive"
                ))));
            }
        }
        for name in ["Loose", "Tolerance"] {
            match protocol.option_value(name) {
                Some(Value::Bool(true)) => {
                    protocol.set_option_value(name, Value::Bool(false));
                }
                Some(Value::Number(v)) if *v != 0.0 => {
                    protocol.set_option_value(name, Value::Number(0.0));
                }
                _ => continue,
            }
            return Ok(Step::stay(Some(format!(
                "{NAME}: the {name} option is not implemented yet"
            ))));
        }
        if protocol.option_value("Corner") == Some(&Value::Text("Round".into())) {
            protocol.set_option_value("Corner", Value::Text("Sharp".into()));
            return Ok(Step::stay(Some(format!(
                "{NAME}: the Corner option is not implemented yet"
            ))));
        }
        Ok(step)
    }

    fn distance(&self, protocol: &mut Protocol, v: f64) -> Step {
        if v > 0.0 {
            protocol.set_option_value("Distance", Value::Number(v));
            Step::stay(None)
        } else {
            Step::stay(Some("OffsetSrf: the distance must be positive".into()))
        }
    }
}
