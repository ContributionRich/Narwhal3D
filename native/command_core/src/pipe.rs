//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Pipe` (#231): the rail selection, `Multiple`, `Thick`, `Diameter/Radius`, the start/end
//! radius steps and their Enter defaults, the radius-station loop, the refused-by-name
//! options and the validated build plan. MEASURED from the retired `commands.py` `PipeCmd`.
//!
//! The host answers one geometry query: a picked or typed point at a radius or station step
//! is resolved against the first rail and fed as `Input::CurvePoint(foot, [t, d, 0])`, where
//! `foot` is the closest rail point, `t` its normalized arc-length position and `d` the
//! point's distance from the rail. The host then builds exactly the effect's plan with the
//! exact OCCT pipe producer; a faceted fallback is never offered.
//!
//! Supported natively: Cap (None/Flat/Round), Thick, Diameter/Radius, ShapeBlending,
//! Multiple, interior radius stations (not with Thick). Declared and refused by name:
//! `FitRail`, `ChainEdges`, `Output=SubD`, and Thick with stations.

use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    strip, Arg, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol, Step,
    StepKind, Value,
};
use crate::text;
use narwhal_pure_core::pipe_options::{
    normalize_pipe_stations, normalize_size_to_radius, resolve_pipe_plan, PipeBlendMode,
    PipeCapMode, PipeOptionError, PipePlan, PipeSizeMode,
};
use std::sync::{Arc, OnceLock};

const NAME: &str = "Pipe";
pub const SELECT_PROMPT: &str = "Select curves to pipe:";
pub const STATION_PROMPT: &str = "Point for next radius. Press Enter for none:";

/// `PipeSnapshot::flags` and `NcPipeState.flags`.
pub const PIPE_THICK: u32 = 1;
pub const PIPE_DIAMETER: u32 = 2;
pub const PIPE_MULTIPLE: u32 = 4;
/// Esc at this prompt builds the pipe (MEASURED research_preview_14 P52).
pub const PIPE_ESCAPE_COMMITS: u32 = 8;
pub const PIPE_HAS_START: u32 = 16;
pub const PIPE_HAS_END: u32 = 32;
pub const PIPE_OUTPUT_SUBD: u32 = 64;

/// Effect row 0 flags (`[cap, blend, flags]`).
pub const PIPE_EFFECT_THICK: u32 = 1;
pub const PIPE_EFFECT_TAPERED: u32 = 2;

/// What the current prompt asks for (`NcPipeState.role`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Role {
    Select = 0,
    Start = 1,
    SecondStart = 2,
    End = 3,
    SecondEnd = 4,
    StationPoint = 5,
    StationSize = 6,
}

/// One validated build: the rails, the plan in radius units and the sorted stations.
#[derive(Clone, Debug, PartialEq)]
pub struct PipeRequest {
    pub names: Vec<String>,
    pub plan: PipePlan,
    /// `(normalized arc-length position, radius)`, sorted along the rail.
    pub stations: Vec<(f64, f64)>,
}

impl PipeRequest {
    /// `nc_session_effect_points` rows: `[cap, blend, flags]`, `[outer_start, outer_end,
    /// inner_start]`, `[inner_end, station_count, 0]`, then one `[param, radius, 0]` per station.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let p = &self.plan;
        let mut flags = 0;
        if p.thick {
            flags |= PIPE_EFFECT_THICK;
        }
        if p.tapered {
            flags |= PIPE_EFFECT_TAPERED;
        }
        let mut rows = vec![
            [p.cap as i32 as f64, p.blend as i32 as f64, f64::from(flags)],
            [p.outer_start, p.outer_end, p.inner_start],
            [p.inner_end, self.stations.len() as f64, 0.0],
        ];
        rows.extend(self.stations.iter().map(|&(t, r)| [t, r, 0.0]));
        rows
    }
}

/// Read-only state for the host's prompt, live radius circles, option display and Esc.
#[derive(Clone, Debug, PartialEq)]
pub struct PipeSnapshot {
    pub role: Role,
    pub step_index: usize,
    pub step_count: usize,
    pub pending_option: Option<usize>,
    pub flags: u32,
    pub cap: PipeCapMode,
    pub blend: PipeBlendMode,
    /// The entered start / end size as a radius (0 when it is not a positive size).
    pub start_radius: f64,
    pub end_radius: f64,
    pub station_count: usize,
    pub names: Vec<String>,
}

/// MEASURED `PipeCmd.options`, in declaration order.
pub fn descriptor() -> Arc<Descriptor> {
    static PIPE: OnceLock<Arc<Descriptor>> = OnceLock::new();
    PIPE.get_or_init(|| {
        let choice = |name: &str, choices: &[&str], default: &str| OptionSpec {
            name: name.into(),
            kind: OptionKind::Enum(choices.iter().map(|c| (*c).to_owned()).collect()),
            default: Some(Value::Text(default.into())),
        };
        let toggle = |name: &str| OptionSpec {
            name: name.into(),
            kind: OptionKind::Toggle,
            default: Some(Value::Bool(false)),
        };
        let mode = |name: &str| OptionSpec {
            name: name.into(),
            kind: OptionKind::Mode,
            default: None,
        };
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: steps(false, false, false, "0.500".into(), None),
            variable_points: false,
            options: vec![
                choice("Cap", &["None", "Flat", "Round"], "Flat"),
                toggle("Thick"),
                choice("Diameter/Radius", &["Radius", "Diameter"], "Radius"),
                mode("FitRail"),
                choice("ShapeBlending", &["Local", "Global"], "Local"),
                choice("Output", &["Surface", "SubD"], "Surface"),
                toggle("Multiple"),
                mode("ChainEdges"),
            ],
            preselect_names: 1,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    })
    .clone()
}

/// MEASURED `PipeCmd._sync_steps`.
fn steps(
    multiple: bool,
    thick: bool,
    diameter: bool,
    second_default: String,
    station_default: Option<f64>,
) -> Vec<(String, StepKind)> {
    let select = if multiple {
        StepKind::ObjectsMulti
    } else {
        StepKind::Objects
    };
    let noun = if diameter { "diameter" } else { "radius" };
    let start_default = if diameter { "2.000" } else { "1.000" };
    let station = match station_default {
        Some(v) => (
            format!(
                "{} at point <{v:.3}>:",
                if diameter { "Diameter" } else { "Radius" }
            ),
            StepKind::Distance,
        ),
        None => (STATION_PROMPT.into(), StepKind::Text),
    };
    let mut out = vec![
        (SELECT_PROMPT.into(), select),
        (
            format!("Start {noun} <{start_default}>:"),
            StepKind::Distance,
        ),
    ];
    if thick {
        // OURS: Thick=Yes prompts for both walls at start and both walls at end.
        out.push((
            format!("Second start {noun} <{second_default}>:"),
            StepKind::Distance,
        ));
        out.push((format!("End {noun}:"), StepKind::Distance));
        out.push((format!("Second end {noun}:"), StepKind::Distance));
    } else {
        out.push((format!("End {noun}:"), StepKind::Distance));
    }
    out.push(station);
    out
}

/// The `Pipe: ...` text of a validation refusal (MEASURED from the retired Python `native_pipe` binding).
pub fn refusal(error: PipeOptionError) -> String {
    let what = match error {
        PipeOptionError::NonPositive => "radius/diameter must be finite and positive",
        PipeOptionError::EqualWalls => "Thick pipe inner and outer wall sizes must differ",
        PipeOptionError::InvalidCap => "invalid Cap mode (expected None, Flat, or Round)",
        PipeOptionError::InvalidSizeMode => {
            "invalid Diameter/Radius mode (expected Radius or Diameter)"
        }
        PipeOptionError::InvalidBlend => "invalid ShapeBlending mode (expected Local or Global)",
        PipeOptionError::InvalidStationParam => {
            "station parameter must be strictly between 0 and 1 along the rail"
        }
        PipeOptionError::DuplicateStation => "duplicate radius station along the rail",
        PipeOptionError::ThickWithStations => {
            "Thick=Yes with intermediate radius stations is not implemented yet"
        }
    };
    format!("{NAME}: {what}")
}

fn number(arg: Option<&Arg>) -> Option<f64> {
    match arg {
        Some(Arg::Number(v)) => Some(*v),
        _ => None,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PipeState {
    diameter: bool,
    thick: bool,
    multiple: bool,
    /// Accepted stations `(t, radius)`, sorted.
    stations: Vec<(f64, f64)>,
    /// The projected station position and rail point awaiting its size.
    pending_station: Option<(f64, [f64; 3])>,
    /// The last MODE option chosen; every Pipe MODE is refused at build (MEASURED `execute`).
    mode: Option<String>,
    /// Every selected rail is closed (the host says so): reference help (Pipe) "If the
    /// curve is closed, pick the radius for the pipe" -- one radius, no end radius.
    closed_rail: bool,
}

impl PipeState {
    /// The host reports whether every selected rail is closed.
    pub fn set_closed_rail(&mut self, protocol: &mut Protocol, closed: bool) {
        if self.closed_rail != closed {
            self.closed_rail = closed;
            self.sync(protocol);
        }
    }

    /// On a closed rail the end sizes are the start sizes: they are filled in, never asked.
    fn skip_end_sizes(&self, protocol: &mut Protocol, step: Step) -> Step {
        if !self.closed_rail || step.next != Next::Continue {
            return step;
        }
        let mut step = step;
        while !protocol.has_pending_option() && protocol.args.len() == protocol.step_index {
            let from = match self.role(protocol) {
                Role::End => 1,
                Role::SecondEnd => 2,
                _ => break,
            };
            let Some(v) = number(protocol.args.get(from)) else {
                break;
            };
            let next = protocol.advance_arg(Arg::Number(v));
            if next.next != Next::Continue {
                return next;
            }
            if step.message.is_none() {
                step.message = next.message;
            }
        }
        step
    }

    fn size_mode(&self) -> PipeSizeMode {
        if self.diameter {
            PipeSizeMode::Diameter
        } else {
            PipeSizeMode::Radius
        }
    }

    fn station_index(&self) -> usize {
        if self.thick {
            5
        } else {
            3
        }
    }

    pub fn role(&self, protocol: &Protocol) -> Role {
        let i = protocol.step_index;
        match (i, self.thick) {
            (0, _) => Role::Select,
            (1, _) => Role::Start,
            (2, true) => Role::SecondStart,
            (2, false) | (3, true) => Role::End,
            (4, true) => Role::SecondEnd,
            _ if self.pending_station.is_some() => Role::StationSize,
            _ => Role::StationPoint,
        }
    }

    /// MEASURED `PipeCmd._station_size_default`.
    fn station_default(&self, protocol: &Protocol) -> f64 {
        let factor = if self.diameter { 2.0 } else { 1.0 };
        if let Some(&(_, r)) = self.stations.last() {
            return factor * r;
        }
        number(protocol.args.get(2))
            .or_else(|| number(protocol.args.get(1)))
            .unwrap_or(factor)
    }

    fn sync(&self, protocol: &mut Protocol) {
        let second_default = match number(protocol.args.get(1)) {
            Some(v) => format!("{:.3}", v * 0.5),
            None if self.diameter => "1.000".into(),
            None => "0.500".into(),
        };
        let station = self.pending_station.map(|_| self.station_default(protocol));
        let mut all = steps(
            self.multiple,
            self.thick,
            self.diameter,
            second_default,
            station,
        );
        if self.closed_rail {
            // Reference help (Pipe): a closed curve takes one radius.
            let default = if self.diameter { "2.000" } else { "1.000" };
            let noun = if self.diameter { "Diameter" } else { "Radius" };
            all[1].0 = format!("{noun} <{default}>:");
        }
        protocol.set_steps(all);
    }

    /// MEASURED `PipeCmd._enter_default` (None: Enter cancels).
    fn enter_default(&self, protocol: &Protocol) -> Option<f64> {
        let args = &protocol.args;
        match (protocol.step_index, self.thick) {
            (1, _) => Some(if self.diameter { 2.0 } else { 1.0 }),
            // OURS: the second start wall defaults to half the first start wall.
            (2, true) => number(args.get(1)).map(|v| v * 0.5),
            (3, true) => number(args.get(1)),
            (4, true) => number(args.get(2)),
            (2, false) => number(args.get(1)),
            _ => None,
        }
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let step = match input {
            Input::Cancel => Step::finish(Some(format!("{NAME} cancelled"))),
            Input::CurvePoint(foot, v) => self.rail_point(protocol, foot, v[0], v[1])?,
            // A pick is measured from the rail, which only the host can query.
            Input::Point(_) => return Err(Error::Unsupported),
            Input::Enter => self.text(protocol, "", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => self.text(protocol, t, ctx),
        };
        let step = self.skip_end_sizes(protocol, step);
        self.sync(protocol);
        Ok(step)
    }

    /// A point the host resolved on the rail: `t` its arc-length position, `d` its distance.
    fn rail_point(
        &mut self,
        protocol: &mut Protocol,
        foot: [f64; 3],
        t: f64,
        d: f64,
    ) -> Result<Step, Error> {
        if protocol.has_pending_option() || d < 0.0 {
            return Err(Error::Malformed);
        }
        // OURS: a picked point measures radial distance from the rail, so in Diameter mode
        // it stands for 2 * d and the plan's halving reproduces the exact picked radius.
        let size = if self.diameter { 2.0 * d } else { d };
        Ok(match self.role(protocol) {
            Role::Select => return Err(Error::Malformed),
            Role::StationSize => self.add_station(size),
            Role::StationPoint => self.begin_station(t, foot),
            _ => protocol.advance_arg(Arg::Number(size)),
        })
    }

    fn begin_station(&mut self, t: f64, foot: [f64; 3]) -> Step {
        if self.thick {
            return Step::stay(Some(format!(
                "{NAME}: Thick=Yes with intermediate radius stations is not implemented yet \
                 -- press Enter for none"
            )));
        }
        let mut probe = self.stations.clone();
        probe.push((t, 1.0));
        if let Err(e) = normalize_pipe_stations(&probe, PipeSizeMode::Radius, false) {
            return Step::stay(Some(refusal(e)));
        }
        self.pending_station = Some((t, foot));
        Step::stay(None)
    }

    fn add_station(&mut self, raw: f64) -> Step {
        let Some((t, _)) = self.pending_station else {
            return Step::stay(None);
        };
        let radius = match normalize_size_to_radius(raw, self.size_mode()) {
            Ok(r) => r,
            Err(e) => return Step::stay(Some(refusal(e))),
        };
        let mut all = self.stations.clone();
        all.push((t, radius));
        match normalize_pipe_stations(&all, PipeSizeMode::Radius, self.thick) {
            Ok(sorted) => {
                self.stations = sorted.iter().map(|s| (s.param, s.radius)).collect();
                self.pending_station = None;
                Step::stay(Some(format!(
                    "{NAME}: added station radius {} at {t:.4}",
                    text::format_g(radius)
                )))
            }
            Err(e) => Step::stay(Some(refusal(e))),
        }
    }

    fn text(&mut self, protocol: &mut Protocol, line: &str, ctx: &Context<'_>) -> Step {
        let stripped = strip(line);
        if protocol.has_pending_option() {
            let (step, event) = protocol.feed_text_with_option_event(line, ctx);
            return self.option_event(protocol, step, event);
        }
        let role = self.role(protocol);
        let numeric = text::parse_number(stripped, ctx.model_unit).ok();
        // MEASURED `PipeCmd._feed`: a number at the station-size prompt is a size, not an option.
        let size_number = role == Role::StationSize && numeric.is_some();
        let option_wins =
            !stripped.is_empty() && !size_number && protocol.matches_option(stripped, ctx);
        if option_wins {
            let (step, event) = protocol.feed_text_with_option_event(line, ctx);
            return self.option_event(protocol, step, event);
        }
        match role {
            Role::Select => protocol.feed_text(line, ctx),
            Role::StationSize => match (stripped.is_empty(), numeric) {
                (true, _) => self.add_station(self.station_default(protocol)),
                (false, Some(v)) => self.add_station(v),
                (false, None) => self.needs_rail(stripped, ctx),
            },
            Role::StationPoint if stripped.is_empty() => Step::execute(),
            Role::StationPoint if self.thick => self.begin_station(0.0, [0.0; 3]),
            Role::StationPoint => self.needs_rail(stripped, ctx),
            _ if stripped.is_empty() => match self.enter_default(protocol) {
                Some(v) => protocol.advance_arg(Arg::Number(v)),
                None => Step::finish(Some(format!("{NAME} cancelled"))),
            },
            _ => match numeric {
                Some(v) => protocol.advance_arg(Arg::Number(v)),
                None => self.needs_rail(stripped, ctx),
            },
        }
    }

    /// A typed point is measured from the rail: the host resolves it and feeds a curve point.
    fn needs_rail(&self, stripped: &str, ctx: &Context<'_>) -> Step {
        match text::parse_point(stripped, &ctx.cplane, None, ctx.model_unit) {
            Err(e) => Step::stay(Some(e)),
            Ok(_) => Step::stay(Some(format!(
                "{NAME}: there is no rail to measure the radius from"
            ))),
        }
    }

    /// MEASURED `PipeCmd.on_option_set` and the base `on_mode` bookkeeping.
    fn option_event(
        &mut self,
        protocol: &mut Protocol,
        mut step: Step,
        event: Option<OptionEvent>,
    ) -> Step {
        match event {
            Some(OptionEvent::Mode(name)) => self.mode = Some(name),
            Some(OptionEvent::Set(name, value)) => match (name.as_str(), value) {
                ("Diameter/Radius", Value::Text(v)) => {
                    let diameter = v.to_ascii_lowercase().starts_with('d');
                    if diameter != self.diameter {
                        // Preserve the physical size of every value entered before switching.
                        let scale = if diameter { 2.0 } else { 0.5 };
                        for arg in protocol.args.iter_mut().skip(1) {
                            if let Arg::Number(n) = arg {
                                *n *= scale;
                            }
                        }
                        self.diameter = diameter;
                    }
                    let noun = if self.diameter { "diameter" } else { "radius" };
                    step.message = Some(format!("{NAME}: size input is {noun}"));
                }
                ("Thick", Value::Bool(wanted)) => {
                    if wanted != self.thick && protocol.step_index > 1 {
                        protocol.set_option_value("Thick", Value::Bool(self.thick));
                        step.message =
                            Some(format!("{NAME}: Thick must be set before entering radii"));
                    } else {
                        self.thick = wanted;
                        step.message = Some(format!("{NAME}: Thick={}", yes_no(wanted)));
                    }
                }
                ("Multiple", Value::Bool(wanted)) => {
                    if wanted != self.multiple && protocol.step_index > 0 {
                        protocol.set_option_value("Multiple", Value::Bool(self.multiple));
                        step.message = Some(format!(
                            "{NAME}: Multiple must be set before selecting curves"
                        ));
                    } else {
                        self.multiple = wanted;
                        step.message = Some(format!("{NAME}: Multiple={}", yes_no(wanted)));
                    }
                }
                _ => {}
            },
            None => {}
        }
        step
    }

    fn text_option(protocol: &Protocol, name: &str, default: &str) -> String {
        match protocol.option_value(name) {
            Some(Value::Text(v)) => v.clone(),
            _ => default.into(),
        }
    }

    /// MEASURED `PipeCmd.execute`: refusals by name first, then the validated plan.
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        if let Some(mode) = &self.mode {
            return Err(format!("{NAME}: the {mode} option is not implemented yet"));
        }
        if Self::text_option(protocol, "Output", "Surface") == "SubD" {
            return Err(format!(
                "{NAME}: the Output=SubD option is not implemented yet"
            ));
        }
        let names = match protocol.args.first() {
            Some(Arg::Text(n)) if !n.is_empty() => vec![n.clone()],
            Some(Arg::Names(n)) if !n.is_empty() => n.clone(),
            _ => return Err(format!("{NAME}: no curve selected")),
        };
        let required = || format!("{NAME}: a positive radius is required");
        let at = |i: usize| number(protocol.args.get(i));
        let start = at(1).ok_or_else(required)?;
        let (end, second_start, second_end) = if self.thick {
            let second_start = at(2).ok_or_else(required)?;
            (
                at(3).unwrap_or(start),
                second_start,
                at(4).unwrap_or(second_start),
            )
        } else {
            (at(2).unwrap_or(start), 0.0, 0.0)
        };
        let plan = resolve_pipe_plan(
            &Self::text_option(protocol, "Cap", "Flat"),
            &Self::text_option(protocol, "Diameter/Radius", "Radius"),
            &Self::text_option(protocol, "ShapeBlending", "Local"),
            self.thick,
            start,
            end,
            second_start,
            second_end,
        )
        .map_err(refusal)?;
        let stations = normalize_pipe_stations(&self.stations, PipeSizeMode::Radius, plan.thick)
            .map_err(refusal)?
            .iter()
            .map(|s| (s.param, s.radius))
            .collect();
        Ok(Payload::CreatePipe(PipeRequest {
            names,
            plan,
            stations,
        }))
    }

    fn radius_of(&self, value: Option<f64>) -> Option<f64> {
        value.map(|v| normalize_size_to_radius(v, self.size_mode()).unwrap_or(0.0))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> PipeSnapshot {
        let role = self.role(protocol);
        let end_index = if self.thick { 3 } else { 2 };
        let start = self.radius_of(number(protocol.args.get(1)));
        let end = self.radius_of(number(protocol.args.get(end_index)));
        let mut flags = 0;
        for (on, bit) in [
            (self.thick, PIPE_THICK),
            (self.diameter, PIPE_DIAMETER),
            (self.multiple, PIPE_MULTIPLE),
            (start.is_some(), PIPE_HAS_START),
            (end.is_some(), PIPE_HAS_END),
            (
                Self::text_option(protocol, "Output", "Surface") == "SubD",
                PIPE_OUTPUT_SUBD,
            ),
            (
                // MEASURED (research_preview_14 P52): Esc at "Point for next radius" BUILT it.
                role == Role::StationPoint
                    && protocol.step_index == self.station_index()
                    && !protocol.has_pending_option(),
                PIPE_ESCAPE_COMMITS,
            ),
        ] {
            if on {
                flags |= bit;
            }
        }
        let cap = narwhal_pure_core::pipe_options::parse_cap_mode(&Self::text_option(
            protocol, "Cap", "Flat",
        ))
        .unwrap_or(PipeCapMode::Flat);
        let blend = narwhal_pure_core::pipe_options::parse_blend_mode(&Self::text_option(
            protocol,
            "ShapeBlending",
            "Local",
        ))
        .unwrap_or(PipeBlendMode::Local);
        PipeSnapshot {
            role,
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            pending_option: protocol.pending_option(),
            flags,
            cap,
            blend,
            start_radius: start.unwrap_or(0.0),
            end_radius: end.unwrap_or(0.0),
            station_count: self.stations.len(),
            names: match protocol.args.first() {
                Some(Arg::Text(n)) => vec![n.clone()],
                Some(Arg::Names(n)) => n.clone(),
                _ => Vec::new(),
            },
        }
    }
}

fn yes_no(v: bool) -> &'static str {
    if v {
        "Yes"
    } else {
        "No"
    }
}

/// MEASURED `PipeCmd.execute` result text; `names` is the published display names joined
/// by ", " (one per rail, in rail order).
pub fn applied_message(request: &PipeRequest, names: &str) -> Option<String> {
    if names.is_empty() || names.split(", ").any(str::is_empty) {
        return None;
    }
    let made = names.split(", ").count();
    if made != request.names.len() {
        return None;
    }
    let target = if made == 1 {
        names.to_owned()
    } else {
        format!("{made} pipe(s)")
    };
    let p = &request.plan;
    let g = text::format_g;
    let cap = match p.cap {
        PipeCapMode::None => "None",
        PipeCapMode::Flat => "Flat",
        PipeCapMode::Round => "Round",
    };
    let global = p.blend == PipeBlendMode::Global;
    let walls = p.thick.then(|| {
        if p.tapered {
            format!(
                "outer {}..{}, inner {}..{}",
                g(p.outer_start),
                g(p.outer_end),
                g(p.inner_start),
                g(p.inner_end)
            )
        } else {
            format!("outer {}, inner {}", g(p.outer_start), g(p.inner_start))
        }
    });
    let span = || format!("radius {} to {}", g(p.outer_start), g(p.outer_end));
    Some(if !request.stations.is_empty() {
        let law = if global {
            "piecewise linear blend"
        } else {
            "Local piecewise S-curve blend"
        };
        format!(
            "Created {target} ({}, {} station(s), {cap} cap, {law})",
            span(),
            request.stations.len()
        )
    } else if p.tapered {
        let law = if global {
            "linear taper"
        } else {
            "Local S-curve blend, law not yet measured against the reference"
        };
        format!(
            "Created {target} ({}, {cap} cap, {law})",
            walls.unwrap_or_else(span)
        )
    } else {
        let size = walls.unwrap_or_else(|| format!("radius {}", g(p.outer_start)));
        format!("Created {target} ({size}, {cap} cap, constant)")
    })
}
