//! Native `Polygon` command family (#321): step/option policy, validation,
//! mode transitions and active-CPlane vertex/frame computation.
//!
//! Supported native variants:
//! - Center `Inscribed` (default) and `Circumscribed` (`Mode=Inscribed|Circumscribed`,
//!   or `Inscribed` / `Circumscribed` modes) -> `EffectKind::CreatePolygon`
//! - `Edge` (with `Flip` toggle) -> `EffectKind::CreatePolygonPolyline`
//! - `Star` (with typed/picked inner radius from center, or Enter automatic
//!   `r2 = r1 * cos(2*pi/n) / cos(pi/n)` for `n >= 5`) -> `EffectKind::CreatePolygonPolyline`
//!
//! Unimplemented options (`Vertical`, `AroundCurve`) are explicitly refused with the
//! base `"Polygon: the <Name> option is not implemented yet"` message, never approximated.
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    strip, Arg, CPlane, Context, Descriptor, Next, OptionHit, OptionKind, OptionSpec, Protocol,
    Step, StepKind, Value,
};
use crate::text;
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

pub const DEFAULT_NUM_SIDES: u32 = 5;
/// OURS: bound interactive allocation rather than accept an unbounded count.
pub const MAX_SIDES: u32 = 10_000;

/// Option indices in [`descriptor`].
pub const OPT_NUM_SIDES: usize = 0;
pub const OPT_VERTICAL: usize = 1;
pub const OPT_AROUND_CURVE: usize = 2;
pub const OPT_INSCRIBED: usize = 3;
pub const OPT_CIRCUMSCRIBED: usize = 4;
pub const OPT_EDGE: usize = 5;
pub const OPT_FLIP: usize = 6;
pub const OPT_STAR: usize = 7;
pub const OPT_AUTOMATIC: usize = 8;
pub const OPT_MODE: usize = 9;

/// MEASURED (P16): `( NumSides=5  Mode=Inscribed  Edge  Star  Vertical  AroundCurve )`.
pub const SHOWN_OPTIONS: [usize; 6] = [
    OPT_NUM_SIDES,
    OPT_MODE,
    OPT_EDGE,
    OPT_STAR,
    OPT_VERTICAL,
    OPT_AROUND_CURVE,
];

/// Bitflags for `NcPolygonState::flags`.
pub const FLAG_INSCRIBED: u32 = 1 << 0;
pub const FLAG_EDGE: u32 = 1 << 1;
pub const FLAG_STAR: u32 = 1 << 2;
pub const FLAG_FLIP: u32 = 1 << 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Center,
    Edge,
    Star,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolygonState {
    pub num_sides: u32,
    pub inscribed: bool,
    pub variant: Variant,
    /// Star mode step 2: `"Second star radius. Press Enter for automatic:"`.
    pub awaiting_star_inner: bool,
    pub star_inner: Option<f64>,
}

impl Default for PolygonState {
    fn default() -> Self {
        Self {
            num_sides: DEFAULT_NUM_SIDES,
            inscribed: true,
            variant: Variant::Center,
            awaiting_star_inner: false,
            star_inner: None,
        }
    }
}

/// Snapshot of live polygon session state for host preview and UI constraint glue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StateSnapshot {
    pub step_index: u32,
    /// `0` when no option sub-prompt is active; otherwise `1 + option_index` (1-based).
    pub pending_option: u32,
    pub num_sides: u32,
    pub flags: u32,
    pub point_count: u32,
    pub points: [[f64; 3]; 2],
}

/// MEASURED: `PolygonCmd` options and default steps.
pub fn descriptor() -> Arc<Descriptor> {
    static POLYGON: OnceLock<Arc<Descriptor>> = OnceLock::new();
    POLYGON
        .get_or_init(|| {
            let opt = |name: &str, kind: OptionKind, default: Option<Value>| OptionSpec {
                name: name.into(),
                kind,
                default,
            };
            let mode = |name: &str| opt(name, OptionKind::Mode, None);
            Arc::new(Descriptor {
                name: "Polygon".into(),
                steps: vec![
                    ("Center of inscribed polygon:".into(), StepKind::Point),
                    ("Corner of polygon:".into(), StepKind::Point),
                ],
                variable_points: false,
                options: vec![
                    opt(
                        "NumSides",
                        OptionKind::NumberValue,
                        Some(Value::Number(DEFAULT_NUM_SIDES as f64)),
                    ),
                    mode("Vertical"),
                    mode("AroundCurve"),
                    mode("Inscribed"),
                    mode("Circumscribed"),
                    mode("Edge"),
                    opt("Flip", OptionKind::Toggle, Some(Value::Bool(false))),
                    mode("Star"),
                    opt("Automatic", OptionKind::Toggle, Some(Value::Bool(false))),
                    opt(
                        "Mode",
                        OptionKind::Enum(vec!["Inscribed".into(), "Circumscribed".into()]),
                        Some(Value::Text("Inscribed".into())),
                    ),
                ],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                // Prompt visibility uses SHOWN_OPTIONS directly; leaving step_options empty
                // preserves abbreviation matching for hidden options like `Circ` and `Fl`.
                step_options: Vec::new(),
            })
        })
        .clone()
}

pub fn validate_num_sides(value: f64) -> Result<u32, String> {
    if !value.is_finite() || value.fract() != 0.0 || value < 3.0 {
        return Err("Polygon: needs an integer count of at least 3 sides".into());
    }
    if value > MAX_SIDES as f64 {
        return Err(format!(
            "Polygon: interactive side-count limit is {MAX_SIDES}"
        ));
    }
    Ok(value as u32)
}

impl PolygonState {
    /// The options listed at the current step, in prompt order. MEASURED: the centre
    /// prompts list [`SHOWN_OPTIONS`]; `Corner of polygon` / `Midpoint of polygon edge`
    /// list `( NumSides  Mode )`; `Center of star ( NumSides  Vertical  AroundCurve )`,
    /// then `( NumSides )` at the corner and second-radius prompts. Edge (help: `Flip`
    /// flips the polygon about the edge being drawn): DERIVED from the Star route --
    /// `( NumSides  Flip  Vertical  AroundCurve )` at the start, `( NumSides  Flip )` at
    /// the end. Hidden options still answer when typed.
    pub fn shown_options(&self, protocol: &Protocol) -> &'static [usize] {
        if self.awaiting_star_inner {
            return &[OPT_NUM_SIDES];
        }
        match (self.variant, protocol.step_index) {
            (Variant::Center, 0) => &SHOWN_OPTIONS,
            (Variant::Center, _) => &[OPT_NUM_SIDES, OPT_MODE],
            (Variant::Star, 0) => &[OPT_NUM_SIDES, OPT_VERTICAL, OPT_AROUND_CURVE],
            (Variant::Star, _) => &[OPT_NUM_SIDES],
            (Variant::Edge, 0) => &[OPT_NUM_SIDES, OPT_FLIP, OPT_VERTICAL, OPT_AROUND_CURVE],
            (Variant::Edge, _) => &[OPT_NUM_SIDES, OPT_FLIP],
        }
    }

    /// Current step prompt text (before the formatted option list).
    pub fn step_prompt(&self, protocol: &Protocol) -> Option<&'static str> {
        if self.awaiting_star_inner {
            return Some("Second star radius. Press Enter for automatic:");
        }
        match (self.variant, protocol.step_index) {
            (Variant::Center, 0) => Some(if self.inscribed {
                "Center of inscribed polygon:"
            } else {
                "Center of circumscribed polygon:"
            }),
            (Variant::Center, 1) => Some(if self.inscribed {
                "Corner of polygon:"
            } else {
                "Midpoint of polygon edge:"
            }),
            (Variant::Edge, 0) => Some("Start of edge:"),
            (Variant::Edge, 1) => Some("End of edge:"),
            (Variant::Star, 0) => Some("Center of star:"),
            (Variant::Star, 1) => Some("Corner of star:"),
            _ => None,
        }
    }

    /// Snapshot for host preview and UI distance/ortho constraints.
    pub fn snapshot(&self, protocol: &Protocol) -> StateSnapshot {
        let mut points = [[0.0; 3]; 2];
        let mut point_count = 0u32;
        for arg in &protocol.args {
            if let Arg::Point(p) = arg {
                if (point_count as usize) < points.len() {
                    points[point_count as usize] = *p;
                    point_count += 1;
                }
            }
        }
        let flip = matches!(protocol.option_value("Flip"), Some(Value::Bool(true)));
        let mut flags = 0u32;
        if self.inscribed {
            flags |= FLAG_INSCRIBED;
        }
        if self.variant == Variant::Edge {
            flags |= FLAG_EDGE;
        }
        if self.variant == Variant::Star {
            flags |= FLAG_STAR;
        }
        if flip {
            flags |= FLAG_FLIP;
        }
        let step_index = if self.awaiting_star_inner {
            2
        } else {
            protocol.step_index as u32
        };
        StateSnapshot {
            step_index,
            pending_option: protocol.pending_option().map_or(0, |i| i as u32 + 1),
            num_sides: self.num_sides,
            flags,
            point_count,
            points,
        }
    }

    /// Take a remembered `NumSides` option value (seeded from the previous committed
    /// polygon); an invalid value is reset to the default.
    pub(crate) fn sync_num_sides(&mut self, protocol: &mut Protocol) {
        let count = match protocol.option_value_at(OPT_NUM_SIDES) {
            Some(Value::Number(v)) => validate_num_sides(*v).unwrap_or(DEFAULT_NUM_SIDES),
            _ => DEFAULT_NUM_SIDES,
        };
        self.num_sides = count;
        protocol.set_option_value_at(OPT_NUM_SIDES, Value::Number(count as f64));
    }

    fn apply_num_sides(&mut self, protocol: &mut Protocol, value: f64) -> Step {
        match validate_num_sides(value) {
            Ok(count) => {
                self.num_sides = count;
                protocol.set_option_value_at(OPT_NUM_SIDES, Value::Number(count as f64));
                Step::stay(Some(format!("NumSides={count}")))
            }
            Err(msg) => Step::stay(Some(msg)),
        }
    }

    fn apply_mode_choice(&mut self, protocol: &mut Protocol, inscribed: bool) -> Step {
        self.inscribed = inscribed;
        let name = if inscribed {
            "Inscribed"
        } else {
            "Circumscribed"
        };
        protocol.set_option_value_at(OPT_MODE, Value::Text(name.into()));
        let detail = if inscribed {
            "corners"
        } else {
            "midpoints of the sides"
        };
        Step::stay(Some(format!(
            "Polygon: {name} -- the radius reaches the {detail}"
        )))
    }

    fn apply_option_hit(&mut self, protocol: &mut Protocol, hit: OptionHit) -> Step {
        match hit {
            OptionHit::Set(OPT_NUM_SIDES, Value::Number(v)) => self.apply_num_sides(protocol, v),
            OptionHit::Set(OPT_MODE, Value::Text(ref choice)) => {
                self.apply_mode_choice(protocol, choice == "Inscribed")
            }
            OptionHit::Branch(OPT_INSCRIBED) => self.apply_mode_choice(protocol, true),
            OptionHit::Branch(OPT_CIRCUMSCRIBED) => self.apply_mode_choice(protocol, false),
            OptionHit::Branch(OPT_EDGE) => {
                if !protocol.args.is_empty() {
                    return Step::stay(Some(
                        "Polygon: Edge is chosen before the first point".into(),
                    ));
                }
                self.variant = Variant::Edge;
                Step::stay(Some(
                    "Polygon: Edge mode -- pick the two ends of one side".into(),
                ))
            }
            OptionHit::Branch(OPT_STAR) => {
                if !protocol.args.is_empty() {
                    return Step::stay(Some(
                        "Polygon: Star is chosen before the first point".into(),
                    ));
                }
                self.variant = Variant::Star;
                Step::stay(None)
            }
            other => protocol.apply_option(other).0,
        }
    }

    /// Feed one normalized input for `CommandId::Polygon`.
    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input,
        ctx: &Context,
    ) -> Result<Step, Error> {
        if input == Input::Cancel {
            return Ok(Step::finish(Some("Polygon cancelled".into())));
        }

        // 1. Pending option sub-prompt (e.g. `NumSides:` or `Mode:`).
        if let Some(pending) = protocol.pending_option() {
            let text = match input {
                // Refused before dispatch: only Rectangle accepts a curve point (#564).
                Input::CurvePoint(..) => return Err(Error::Malformed),
                Input::Enter => "",
                Input::Text(t) | Input::TextWithCursor(t, _) => strip(t),
                Input::Point(_) => return Err(Error::Unsupported),
                Input::Cancel => "",
            };
            if text.is_empty() {
                let name = protocol
                    .descriptor()
                    .options
                    .get(pending)
                    .map(|o| o.name.clone())
                    .unwrap_or_default();
                protocol.set_pending_option(None);
                return Ok(Step::stay(Some(format!("{name} unchanged"))));
            }
            if pending == OPT_NUM_SIDES {
                match protocol.coerce(OPT_NUM_SIDES, text) {
                    Err(e) => return Ok(Step::stay(Some(e))),
                    Ok(Value::Number(v)) => match validate_num_sides(v) {
                        Ok(count) => {
                            self.num_sides = count;
                            protocol
                                .set_option_value_at(OPT_NUM_SIDES, Value::Number(count as f64));
                            protocol.set_pending_option(None);
                            return Ok(Step::stay(Some(format!("NumSides={count}"))));
                        }
                        Err(e) => return Ok(Step::stay(Some(e))),
                    },
                    Ok(_) => {
                        return Ok(Step::stay(Some(
                            "Polygon: needs an integer count of at least 3 sides".into(),
                        )));
                    }
                }
            }
            if pending == OPT_MODE {
                return match protocol.coerce(OPT_MODE, text) {
                    Err(e) => Ok(Step::stay(Some(e))),
                    Ok(Value::Text(choice)) => {
                        protocol.set_pending_option(None);
                        Ok(self.apply_mode_choice(protocol, choice == "Inscribed"))
                    }
                    Ok(_) => Ok(Step::stay(None)),
                };
            }
            return Ok(protocol.feed_text(text, ctx));
        }

        // 2. Star mode step 2: "Second star radius. Press Enter for automatic:".
        if self.awaiting_star_inner {
            return Ok(self.feed_star_inner(protocol, input, ctx));
        }

        // 3. Bare number at step 0 sets draft NumSides (MEASURED PolygonCmd._feed).
        if protocol.step_index == 0 {
            if let Input::Text(raw) = input {
                let text = strip(raw);
                if !text.is_empty() {
                    if let Ok(v) = text::parse_number(text, ctx.model_unit) {
                        return Ok(self.apply_num_sides(protocol, v));
                    }
                    if let Some(v) = text::python_float(text) {
                        if !v.is_finite() {
                            return Ok(self.apply_num_sides(protocol, v));
                        }
                    }
                }
            }
        }

        // 4. Option matching on text input.
        if let Input::Text(raw) = input {
            let text = strip(raw);
            if !text.is_empty() {
                let hit = protocol.match_option(text);
                if !matches!(hit, OptionHit::None) {
                    return Ok(self.apply_option_hit(protocol, hit));
                }
            }
        }

        // 5. Point / Enter input on step 0 or step 1.
        let step = match input {
            // Refused before dispatch: only Rectangle accepts a curve point (#564).
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => protocol.feed_text("", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => protocol.feed_text(t, ctx),
            Input::Point(p) => protocol.feed_point(p).ok_or(Error::Unsupported)?,
            Input::Cancel => Step::finish(Some("Polygon cancelled".into())),
        };

        if step.next == Next::Execute {
            // MEASURED (reference help, Polygon): "If the polygon has 5 or more sides, the
            // Automatic option creates a star where the size of the outer and inner points
            // are equal ... Distances 1 and 2 are equal." Below 5 sides it has no effect.
            let automatic = matches!(protocol.option_value("Automatic"), Some(Value::Bool(true)))
                && self.num_sides >= 5;
            if automatic {
                return Ok(self.automatic_star(protocol));
            }
            // In Star mode, collecting the second point transitions to the inner-radius step.
            if self.variant == Variant::Star {
                self.awaiting_star_inner = true;
                return Ok(Step::stay(None));
            }
        }
        Ok(step)
    }

    /// `Automatic=Yes` with 5+ sides: the regular star from the centre and corner
    /// (Star mode or the default inscribed centre flow). Any other construction is
    /// refused by name rather than silently drawn as a plain polygon (BH-0009).
    fn automatic_star(&mut self, protocol: &Protocol) -> Step {
        let refused = match self.variant {
            Variant::Star => None,
            Variant::Center if self.inscribed => None,
            Variant::Center => Some("Circumscribed"),
            Variant::Edge => Some("Edge"),
        };
        if let Some(mode) = refused {
            return Step::finish(Some(format!(
                "Polygon: Automatic is not implemented for {mode} polygons yet; \
                 the polygon was not created"
            )));
        }
        let (Some(Arg::Point(center)), Some(Arg::Point(corner))) =
            (protocol.args.first(), protocol.args.get(1))
        else {
            return Step::finish(Some("Polygon cancelled".into()));
        };
        let (center, corner) = (*center, *corner);
        self.variant = Variant::Star;
        self.star_enter_default(center, corner)
    }

    fn feed_star_inner(&mut self, protocol: &mut Protocol, input: Input, ctx: &Context) -> Step {
        let (center, corner) = match (protocol.args.first(), protocol.args.get(1)) {
            (Some(Arg::Point(c)), Some(Arg::Point(p))) => (*c, *p),
            _ => return Step::finish(Some("Polygon cancelled".into())),
        };
        match input {
            // Refused before dispatch: only Rectangle accepts a curve point (#564).
            Input::CurvePoint(..) => unreachable!("refused before dispatch"),
            Input::Point(p) => {
                self.star_inner = Some(text::dist(center, p));
                self.awaiting_star_inner = false;
                Step::execute()
            }
            Input::Enter => self.star_enter_default(center, corner),
            Input::Text(raw) | Input::TextWithCursor(raw, _) => {
                let text = strip(raw);
                if text.is_empty() {
                    return self.star_enter_default(center, corner);
                }
                if let Ok(v) = text::parse_number(text, ctx.model_unit) {
                    self.star_inner = Some(v);
                    self.awaiting_star_inner = false;
                    return Step::execute();
                }
                let hit = protocol.match_option(text);
                if !matches!(hit, OptionHit::None) {
                    return self.apply_option_hit(protocol, hit);
                }
                match text::parse_point(text, &ctx.cplane, Some(center), ctx.model_unit) {
                    Ok(p) => {
                        self.star_inner = Some(text::dist(center, p));
                        self.awaiting_star_inner = false;
                        Step::execute()
                    }
                    Err(e) => Step::stay(Some(e)),
                }
            }
            Input::Cancel => Step::finish(Some("Polygon cancelled".into())),
        }
    }

    /// DERIVED: regular star `{n/2}`, `r2 = r1 * cos(2*pi/n) / cos(pi/n)` for `n >= 5`.
    fn star_enter_default(&mut self, center: [f64; 3], corner: [f64; 3]) -> Step {
        if self.num_sides >= 5 {
            let n = self.num_sides as f64;
            let r1 = text::dist(center, corner);
            let r2 = r1 * (2.0 * PI / n).dcos() / (PI / n).dcos();
            self.star_inner = Some(r2);
            self.awaiting_star_inner = false;
            Step::execute()
        } else {
            Step::finish(Some("Polygon cancelled".into()))
        }
    }

    /// Build the exact native effect payload in the active CPlane.
    pub fn build_effect(&self, protocol: &Protocol, cplane: &CPlane) -> Result<Payload, String> {
        let (Some(Arg::Point(p0)), Some(Arg::Point(p1))) =
            (protocol.args.first(), protocol.args.get(1))
        else {
            return Err("Polygon: missing defining points".into());
        };
        let n = self.num_sides;
        if n < 3 {
            return Err("Polygon: needs at least 3 sides".into());
        }
        let finite3 = |v: &[f64; 3]| v.iter().all(|c| c.is_finite());

        match self.variant {
            Variant::Center => {
                let [cu, cv, _] = cplane.from_world(*p0);
                let [pu, pv, _] = cplane.from_world(*p1);
                let (du, dv) = (pu - cu, pv - cv);
                let radius = du.dhypot(dv);
                if !radius.is_finite() || radius <= 0.0 {
                    return Err("Polygon: radius must be positive in the construction plane".into());
                }
                // Frame adaptation: +x points at the picked corner (or Circumscribed midpoint).
                let x = cplane.vector_to_world(du / radius, dv / radius, 0.0);
                let y = cplane.vector_to_world(-dv / radius, du / radius, 0.0);
                if !finite3(p0) || !finite3(&x) || !finite3(&y) {
                    return Err("Polygon: the polygon is not finite".into());
                }
                Ok(Payload::CreatePolygon {
                    center: *p0,
                    x,
                    y,
                    radius,
                    sides: n,
                    inscribed: self.inscribed,
                })
            }
            Variant::Edge => {
                let [au, av, aw] = cplane.from_world(*p0);
                let [bu, bv, _] = cplane.from_world(*p1);
                let s = (bu - au).dhypot(bv - av);
                if !s.is_finite() || s <= 1e-12 {
                    return Err("Polygon: the two ends of the edge are the same point".into());
                }
                let ang = (bv - av).datan2(bu - au);
                let flip = matches!(protocol.option_value("Flip"), Some(Value::Bool(true)));
                let turn = (2.0 * PI / n as f64) * if flip { -1.0 } else { 1.0 };
                let mut pts = Vec::with_capacity(n as usize + 1);
                let (mut cu, mut cv) = (au, av);
                for k in 0..n {
                    let pt = cplane.to_world(cu, cv, aw);
                    if !finite3(&pt) {
                        return Err("Polygon: the polygon is not finite".into());
                    }
                    pts.push(pt);
                    let theta = ang + (k as f64) * turn;
                    cu += s * theta.dcos();
                    cv += s * theta.dsin();
                }
                if let Some(&first) = pts.first() {
                    pts.push(first);
                }
                Ok(Payload::CreatePolygonPolyline {
                    points: pts,
                    sides: n,
                    star: false,
                })
            }
            Variant::Star => {
                let [cu, cv, _] = cplane.from_world(*p0);
                let [pu, pv, _] = cplane.from_world(*p1);
                let r1 = (pu - cu).dhypot(pv - cv);
                let r2 = self.star_inner.unwrap_or(0.0).abs();
                if !r1.is_finite() || !r2.is_finite() || r1 <= 0.0 || r2 <= 0.0 {
                    return Err(
                        "Polygon: a star needs 3 or more sides and two non-zero radii".into(),
                    );
                }
                let a0 = (pv - cv).datan2(pu - cu);
                let count = 2 * n as usize;
                let mut pts = Vec::with_capacity(count + 1);
                for k in 0..count {
                    let r = if k % 2 == 0 { r1 } else { r2 };
                    let a = a0 + PI * (k as f64) / (n as f64);
                    let pt = cplane.to_world(cu + r * a.dcos(), cv + r * a.dsin(), 0.0);
                    if !finite3(&pt) {
                        return Err("Polygon: the polygon is not finite".into());
                    }
                    pts.push(pt);
                }
                if let Some(&first) = pts.first() {
                    pts.push(first);
                }
                Ok(Payload::CreatePolygonPolyline {
                    points: pts,
                    sides: n,
                    star: true,
                })
            }
        }
    }
}
