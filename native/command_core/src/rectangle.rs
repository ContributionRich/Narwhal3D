//! Native `Rectangle` command family (#320): step/option policy, transitions,
//! validation and exact corner/radius planning in the active CPlane.
//!
//! MEASURED from `narwhal3d/commands.py` (`RectangleCmd`, `_VerticalRectMixin`) and
//! `narwhal3d/bridge.py` (`make_rectangle`, `make_rectangle_3point`,
//! `make_rounded_rectangle`).
//!
//! Supported native variants:
//! - Default (two opposite corners, or corner + typed length + width / Enter for square)
//! - `Center` (centre + corner, axis-aligned in active CPlane at centre's elevation)
//! - `3Point` (two adjacent corners + point on opposite side, arbitrary orientation)
//! - `Vertical` (edge start, edge end, height / Enter for width, side pick along CPlane normal)
//! - `EdgeMidpoint` (#556: first-edge midpoint, an edge end, a point on the opposite side;
//!   corners solved by `narwhal_pure_core::primitive_modes::solve_rect_edge_midpoint`)
//! - `AroundCurve` (#564: select a curve, the centre ON the curve, then a corner in the plane
//!   perpendicular to the curve tangent; the frame is
//!   `narwhal_pure_core::picture_frame::perpendicular_curve_basis`, the curve-frame code
//!   the Picture/sweep frames use). The host owns the document query only: it resolves the
//!   selected curve, snaps the centre pick onto it and feeds `Input::CurvePoint` with the
//!   exact curve point and tangent.
//! - `Rounded` (corner arc radius or pass-through point; combines with every shape)
//!
//! `Family::Plane` (#713, MEASURED from the retired Python `PlaneCmd`) runs the same machine
//! for `CommandId::Plane`: Plane's prompts and name, no `Rounded`, `Center` refused by name,
//! and a `CreatePlanarSurface` effect that the host caps into one exact planar face.
//!
//! `Family::Box` (#221) collects the base of a Box in the `Center`, `3Point`, `EdgeMidpoint`
//! and `Vertical` modes, and both corners of a `Diagonal` one. `box_base` turns the answers
//! into two opposite base corners and the frame the engine's height step works in.
use crate::engine::{Input, Payload};
use crate::protocol::{strip, Arg, CPlane, Context, Next, Protocol, Step, StepKind};
use crate::text;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::picture_frame::perpendicular_curve_basis;
use narwhal_pure_core::primitive_modes::{
    solve_rect_edge_midpoint, ERR_DEGENERATE, ERR_DEGENERATE_SIDE,
};

pub const FIRST_PROMPT: &str = "First corner of rectangle:";
/// MEASURED `PlaneCmd.FIRST_PROMPT` (#713).
pub const PLANE_FIRST_PROMPT: &str = "First corner of plane:";
pub const OTHER_PROMPT: &str = "Other corner or length:";
pub const WIDTH_PROMPT: &str = "Width. Press Enter to use length:";
pub const ROUNDED_PROMPT: &str = "Radius or point for rounded corner to pass through:";

const ZERO_TOL: f64 = 1e-12;
const AREA_TOL: f64 = 1e-9;

pub const RECT_FLAG_ROUNDED: u32 = 1;
pub const RECT_FLAG_STEP_DISTANCE: u32 = 2;
pub const RECT_FLAG_PERMITS_ORTHO: u32 = 4;
pub const RECT_FLAG_HAS_TYPED_LENGTH: u32 = 8;
pub const RECT_FLAG_HAS_VERT_HEIGHT: u32 = 16;
/// The current step selects one object (AroundCurve "Select curve:").
pub const RECT_FLAG_STEP_OBJECTS: u32 = 32;
/// Capacity of `RectSnapshot::steps` (the longest family is Vertical + Rounded = 5).
pub const RECT_MAX_STEPS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum RectMode {
    Default = 0,
    Center = 1,
    ThreePoint = 2,
    Vertical = 3,
    EdgeMidpoint = 4,
    AroundCurve = 5,
    /// Box only (#221): two opposite corners of the solid.
    Diagonal = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum RectStep {
    FirstCorner = 0,
    OtherOrLength = 1,
    Width = 2,
    Center = 3,
    CenterCorner = 4,
    ThreeCorner1 = 5,
    ThreeCorner2 = 6,
    ThreeOpposite = 7,
    VertStart = 8,
    VertEnd = 9,
    VertHeight = 10,
    VertSide = 11,
    RoundedRadius = 12,
    EdgeMid = 13,
    EdgeEnd = 14,
    EdgeOpposite = 15,
    CurveSelect = 16,
    CurveCenter = 17,
    CurveCorner = 18,
    DiagonalCorner = 19,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectSnapshot {
    pub mode: u32,
    pub step: u32,
    pub flags: u32,
    pub point_count: u32,
    pub scalar: f64,
    pub points: [[f64; 3]; 4],
    /// Index of the current step in `steps`.
    pub step_index: u32,
    /// Number of valid entries in `steps`.
    pub step_count: u32,
    /// The whole step list (`RectStep` values) so the host shows every prompt.
    pub steps: [u32; RECT_MAX_STEPS],
}

impl RectStep {
    fn prompt(self, family: Family) -> &'static str {
        match self {
            Self::FirstCorner if family == Family::Plane => PLANE_FIRST_PROMPT,
            Self::CurveCenter if family == Family::Plane => "Center of plane:",
            Self::FirstCorner if family == Family::Box => "First corner:",
            Self::Center if family == Family::Box => "Center of base:",
            Self::DiagonalCorner => "Opposite corner:",
            Self::FirstCorner => FIRST_PROMPT,
            Self::OtherOrLength => OTHER_PROMPT,
            Self::Width => WIDTH_PROMPT,
            Self::Center => "Center:",
            Self::CenterCorner => "Corner:",
            Self::ThreeCorner1 => "Corner 1:",
            Self::ThreeCorner2 => "Corner 2:",
            Self::ThreeOpposite => "Opposite side:",
            Self::VertStart => "Start of edge:",
            Self::VertEnd => "End of edge:",
            Self::VertHeight => "Height. Press Enter to use width:",
            Self::VertSide => "Choose rectangle:",
            Self::RoundedRadius => ROUNDED_PROMPT,
            Self::EdgeMid => "Midpoint of first edge:",
            Self::EdgeEnd => "End of first edge:",
            Self::EdgeOpposite => "Opposite side:",
            Self::CurveSelect => "Select curve:",
            Self::CurveCenter => "Center of rectangle:",
            Self::CurveCorner => "Corner:",
        }
    }

    fn kind(self) -> StepKind {
        match self {
            Self::OtherOrLength | Self::Width | Self::VertHeight | Self::RoundedRadius => {
                StepKind::Distance
            }
            Self::CurveSelect => StepKind::Objects,
            Self::FirstCorner
            | Self::Center
            | Self::CenterCorner
            | Self::ThreeCorner1
            | Self::ThreeCorner2
            | Self::ThreeOpposite
            | Self::VertStart
            | Self::VertEnd
            | Self::VertSide
            | Self::EdgeMid
            | Self::EdgeEnd
            | Self::EdgeOpposite
            | Self::CurveCenter
            | Self::CurveCorner
            | Self::DiagonalCorner => StepKind::Point,
        }
    }
}

/// Which command drives the shared corner machine. `Plane` (#713) is the surface twin of
/// `Rectangle`: the same corner modes (no `Center`, no `Rounded`), its own prompts and
/// command name in every message, and a `CreatePlanarSurface` effect instead of a curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Rectangle,
    Plane,
    /// The base of a Box (#221); see `RectangleState::box_base`.
    Box,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::Plane => "Plane",
            Self::Box => "Box",
        }
    }
}

/// The base of a Box built in one of its modes (#221).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxBase {
    /// Two opposite corners of the base.
    pub corner: [f64; 3],
    pub opposite: [f64; 3],
    /// The base lies in x/y and the box grows along +z.
    pub frame: CPlane,
    /// `Diagonal`: the second corner gives the height too.
    pub height: Option<f64>,
    /// `Vertical`: the base stands on the CPlane, so the box may grow to either side of it.
    pub upright: bool,
    /// The last picked point: a picked height is measured from it.
    pub pick: [f64; 3],
}

impl BoxBase {
    /// The same base, seen from the other side: the box grows along the old -z.
    pub fn flipped(self) -> Self {
        let f = self.frame;
        Self {
            frame: CPlane {
                x: f.y,
                y: f.x,
                z: scale(f.z, -1.0),
                ..f
            },
            ..self
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RectangleState {
    family: Family,
    mode: RectMode,
    /// Box `Cube`: the `Diagonal` corners give a box with six square faces.
    cube: bool,
    rounded: bool,
    steps: Vec<RectStep>,
    step_index: usize,
    args: Vec<Arg>,
    /// AroundCurve: the unit-free curve tangent at the accepted centre (host-evaluated).
    curve_tangent: Option<[f64; 3]>,
}

impl Default for RectangleState {
    fn default() -> Self {
        Self::new()
    }
}

impl RectangleState {
    /// The MODE options in effect, by option name (the prompt underlines them; the
    /// old app's `RectangleCmd.active_modes`: the shape mode and, independently,
    /// Rounded).
    pub fn mode_names(&self) -> Vec<&'static str> {
        let mut out = match self.mode {
            RectMode::Default => Vec::new(),
            RectMode::Center => vec!["Center"],
            RectMode::ThreePoint => vec!["3Point"],
            RectMode::Vertical => vec!["Vertical"],
            RectMode::EdgeMidpoint => vec!["EdgeMidpoint"],
            RectMode::AroundCurve => vec!["AroundCurve"],
            RectMode::Diagonal => vec!["Diagonal"],
        };
        if self.rounded {
            out.push("Rounded");
        }
        out
    }

    pub fn new() -> Self {
        Self::for_family(Family::Rectangle)
    }

    /// The corner machine for `family` (`Plane`: MEASURED `PlaneCmd`, #713).
    pub fn for_family(family: Family) -> Self {
        Self {
            family,
            mode: RectMode::Default,
            cube: false,
            rounded: false,
            steps: vec![RectStep::FirstCorner, RectStep::OtherOrLength],
            step_index: 0,
            args: Vec::new(),
            curve_tangent: None,
        }
    }

    pub fn current_prompt(&self) -> Option<&'static str> {
        self.steps
            .get(self.step_index)
            .map(|s| s.prompt(self.family))
    }

    /// Whether the first point has been answered.
    pub fn is_started(&self) -> bool {
        !self.args.is_empty()
    }

    pub fn family(&self) -> Family {
        self.family
    }

    fn name(&self) -> &'static str {
        self.family.name()
    }

    fn is_rectangle(&self) -> bool {
        self.family == Family::Rectangle
    }

    /// `three_point_corners`; MEASURED `PlaneCmd.execute` reports the builder's refusal
    /// as f"Plane: {e}" where Rectangle surfaced it verbatim.
    fn three_point(
        &self,
        a: [f64; 3],
        b: [f64; 3],
        side: [f64; 3],
        cplane: &CPlane,
    ) -> Result<[[f64; 3]; 4], String> {
        three_point_corners(a, b, side, cplane).map_err(|e| {
            if self.is_rectangle() {
                e
            } else {
                format!("{}: {e}", self.name())
            }
        })
    }

    pub fn snapshot(&self) -> RectSnapshot {
        let step = self.current_step().unwrap_or(RectStep::FirstCorner);
        let mut flags = 0u32;
        if self.rounded {
            flags |= RECT_FLAG_ROUNDED;
        }
        if step.kind() == StepKind::Distance {
            flags |= RECT_FLAG_STEP_DISTANCE;
        }
        if step.kind() == StepKind::Objects {
            flags |= RECT_FLAG_STEP_OBJECTS;
        }
        // MEASURED `RectangleCmd.permits_ortho`: 3Point's and EdgeMidpoint's second pick is
        // an EDGE direction and keeps Ortho; the opposite corner ("Other corner", "Corner:")
        // does not.
        // MEASURED `_LengthWidthMixin.permits_ortho` (Plane): only "Other corner" refuses.
        let permits_ortho = if self.family == Family::Plane {
            step != RectStep::OtherOrLength
        } else {
            matches!(
                self.mode,
                RectMode::ThreePoint | RectMode::Vertical | RectMode::EdgeMidpoint
            ) || !matches!(
                step,
                RectStep::OtherOrLength | RectStep::CenterCorner | RectStep::CurveCorner
            )
        };
        if permits_ortho {
            flags |= RECT_FLAG_PERMITS_ORTHO;
        }
        let mut scalar = 0.0;
        if let Some(len) = self.typed_length() {
            flags |= RECT_FLAG_HAS_TYPED_LENGTH;
            scalar = len;
        } else if self.mode == RectMode::Vertical {
            if let Some(Arg::Number(h)) = self.args.get(2) {
                flags |= RECT_FLAG_HAS_VERT_HEIGHT;
                scalar = *h;
            }
        }
        let mut points = [[0.0; 3]; 4];
        let mut point_count = 0u32;
        for arg in &self.args {
            if let Arg::Point(p) = arg {
                if (point_count as usize) < points.len() {
                    points[point_count as usize] = *p;
                    point_count += 1;
                }
            }
        }
        let mut steps = [0u32; RECT_MAX_STEPS];
        for (slot, s) in steps.iter_mut().zip(&self.steps) {
            *slot = *s as u32;
        }
        RectSnapshot {
            mode: self.mode as u32,
            step: step as u32,
            flags,
            point_count,
            scalar,
            points,
            step_index: self.step_index.min(self.steps.len()) as u32,
            step_count: self.steps.len().min(RECT_MAX_STEPS) as u32,
            steps,
        }
    }

    fn current_step(&self) -> Option<RectStep> {
        self.steps.get(self.step_index).copied()
    }

    fn last_point(&self) -> Option<[f64; 3]> {
        self.args.iter().rev().find_map(|a| match a {
            Arg::Point(p) => Some(*p),
            _ => None,
        })
    }

    /// Box `Vertical` (#221): the height of the base is picked straight above or below the
    /// end of its edge.
    pub(crate) fn upright_axis(&self, cplane: &CPlane) -> Option<([f64; 3], [f64; 3])> {
        (self.family == Family::Box && self.current_step() == Some(RectStep::VertHeight))
            .then_some((self.last_point()?, cplane.z))
    }

    /// MEASURED `RectangleCmd.axis_constraint`: at the Width step after a typed length,
    /// the cursor rides the far side (`c1 + length * x`, along the CPlane y).
    pub fn width_axis(&self, cplane: &CPlane) -> Option<([f64; 3], [f64; 3])> {
        if self.current_prompt() != Some(WIDTH_PROMPT) {
            return None;
        }
        let len = self.typed_length()?;
        let c1 = match self.args.first()? {
            Arg::Point(p) => *p,
            _ => return None,
        };
        Some(([0, 1, 2].map(|i| c1[i] + len * cplane.x[i]), cplane.y))
    }

    fn typed_length(&self) -> Option<f64> {
        if self.mode != RectMode::Default {
            return None;
        }
        match self.args.get(1) {
            Some(Arg::Number(v)) => Some(*v),
            _ => None,
        }
    }

    fn advance(&mut self, value: Arg) -> Step {
        self.args.push(value);
        self.step_index += 1;
        if self.step_index >= self.steps.len() {
            Step {
                message: None,
                next: Next::Execute,
                clear_selection: false,
            }
        } else {
            stay(None)
        }
    }

    fn apply_mode(&mut self, name: &str) -> Step {
        if self.family == Family::Box && !self.args.is_empty() {
            return stay(Some(format!(
                "Box: {name} is chosen before the first point"
            )));
        }
        match name {
            "Diagonal" | "Cube" if self.family == Family::Box => {
                self.mode = RectMode::Diagonal;
                self.cube = name == "Cube";
                self.steps = vec![RectStep::FirstCorner, RectStep::DiagonalCorner];
                stay(None)
            }
            "Vertical" => {
                if !self.args.is_empty() {
                    return stay(Some(format!(
                        "{}: Vertical is chosen before the first point",
                        self.name()
                    )));
                }
                self.mode = RectMode::Vertical;
                self.steps = vec![
                    RectStep::VertStart,
                    RectStep::VertEnd,
                    RectStep::VertHeight,
                    RectStep::VertSide,
                ];
                if self.family == Family::Box {
                    // The sign of the height already says above or below the edge.
                    self.steps.pop();
                }
                if self.rounded {
                    self.steps.push(RectStep::RoundedRadius);
                }
                stay(None)
            }
            "EdgeMidpoint" => {
                if !self.args.is_empty() {
                    return stay(Some(format!(
                        "{}: EdgeMidpoint is chosen before the first point",
                        self.name()
                    )));
                }
                self.mode = RectMode::EdgeMidpoint;
                self.steps = vec![RectStep::EdgeMid, RectStep::EdgeEnd, RectStep::EdgeOpposite];
                if self.rounded {
                    self.steps.push(RectStep::RoundedRadius);
                }
                // MEASURED `PlaneCmd.on_mode`: Plane switches silently.
                stay(self.is_rectangle().then(|| {
                    "Rectangle: EdgeMidpoint mode -- pick the midpoint of the first edge, an end of that edge, then a point on the opposite side."
                        .into()
                }))
            }
            "AroundCurve" => {
                if !self.args.is_empty() {
                    return stay(Some(format!(
                        "{}: AroundCurve is chosen before the first point",
                        self.name()
                    )));
                }
                self.mode = RectMode::AroundCurve;
                self.steps = vec![
                    RectStep::CurveSelect,
                    RectStep::CurveCenter,
                    RectStep::CurveCorner,
                ];
                self.step_index = 0;
                if self.rounded {
                    self.steps.push(RectStep::RoundedRadius);
                }
                stay(Some(format!(
                    "{}: AroundCurve mode -- select a curve, pick the center on the curve, then a corner.",
                    self.name()
                )))
            }
            // MEASURED `PlaneCmd.on_mode`: Plane does not build Center (refused by name).
            "Center" if self.family != Family::Plane => {
                self.mode = RectMode::Center;
                self.steps = vec![RectStep::Center, RectStep::CenterCorner];
                if self.rounded {
                    self.steps.push(RectStep::RoundedRadius);
                }
                stay(
                    self.is_rectangle().then(|| {
                        "Rectangle: Center mode -- pick the centre, then a corner.".into()
                    }),
                )
            }
            "3Point" => {
                // MEASURED `PlaneCmd.on_mode`: Plane's 3Point is chosen before the first point.
                if !self.is_rectangle() && !self.args.is_empty() {
                    return stay(Some(format!(
                        "{}: 3Point is chosen before the first point",
                        self.name()
                    )));
                }
                self.mode = RectMode::ThreePoint;
                self.steps = vec![
                    RectStep::ThreeCorner1,
                    RectStep::ThreeCorner2,
                    RectStep::ThreeOpposite,
                ];
                if self.rounded {
                    self.steps.push(RectStep::RoundedRadius);
                }
                stay(self.is_rectangle().then(|| {
                    "Rectangle: 3Point mode -- pick two adjacent corners, then a point on the opposite side."
                        .into()
                }))
            }
            "Rounded" if self.is_rectangle() => {
                if !self.rounded {
                    self.rounded = true;
                    if self.steps.last() != Some(&RectStep::RoundedRadius) {
                        self.steps.push(RectStep::RoundedRadius);
                    }
                }
                stay(Some(
                    "Rectangle: Rounded -- after the corners, type the corner radius or pick a point the corner passes through."
                        .into(),
                ))
            }
            other => stay(Some(format!(
                "{}: the {other} option is not implemented yet",
                self.name()
            ))),
        }
    }

    pub fn feed(&mut self, protocol: &Protocol, input: Input<'_>, ctx: &Context<'_>) -> Step {
        match input {
            Input::Cancel => finish(Some(format!("{} cancelled", self.name()))),
            Input::Enter => self.handle_enter(None, &ctx.cplane),
            Input::Point(p) => self.handle_point(p, ctx),
            Input::CurvePoint(p, tangent) => self.handle_curve_point(p, tangent),
            Input::Text(raw) => self.handle_text(protocol, raw, ctx, None),
            Input::TextWithCursor(raw, cursor) => {
                self.handle_text(protocol, raw, ctx, Some(cursor))
            }
        }
    }

    /// MEASURED (retired `RectangleCmd._apply_cursor_sign`): a typed length or width takes
    /// the side of the first corner the live cursor is on along `axis`; +1 without a cursor.
    fn cursor_sign(&self, cursor: Option<[f64; 3]>, axis: [f64; 3]) -> f64 {
        match (cursor, self.args.first()) {
            (Some(c), Some(Arg::Point(c1))) if dot(sub(c, *c1), axis) < -1e-9 => -1.0,
            _ => 1.0,
        }
    }

    fn handle_enter(&mut self, cursor: Option<[f64; 3]>, cplane: &CPlane) -> Step {
        match self.current_step() {
            Some(RectStep::Width) => {
                if let Some(len) = self.typed_length() {
                    let sign = self.cursor_sign(cursor, cplane.y);
                    return self.advance(Arg::Number(len.abs() * sign));
                }
                finish(Some(format!("{} cancelled", self.name())))
            }
            Some(RectStep::VertHeight) => {
                if let (Some(Arg::Point(a)), Some(Arg::Point(b))) =
                    (self.args.first(), self.args.get(1))
                {
                    if self.family == Family::Box {
                        // The edge as it is built: projected into the CPlane.
                        let edge = sub(*b, *a);
                        let edge = sub(edge, scale(cplane.z, dot(edge, cplane.z)));
                        let sign = self.cursor_sign(cursor, cplane.z);
                        return self.advance(Arg::Number(dot(edge, edge).sqrt() * sign));
                    }
                    return self.advance(Arg::Number(text::dist(*a, *b)));
                }
                finish(Some(format!("{} cancelled", self.name())))
            }
            _ => finish(Some(format!("{} cancelled", self.name()))),
        }
    }

    /// AroundCurve centre: the host-snapped point ON the selected curve and the curve
    /// tangent there. Accepted only at that step; the frame is validated now so a
    /// degenerate tangent is refused at the pick (Python refused it at commit).
    fn handle_curve_point(&mut self, point: [f64; 3], tangent: [f64; 3]) -> Step {
        if self.current_step() != Some(RectStep::CurveCenter) {
            return stay(Some(format!(
                "{}: a curve point is only accepted at the AroundCurve centre",
                self.name()
            )));
        }
        if !tangent.iter().all(|v| v.is_finite()) || normalize(tangent).is_none() {
            return finish(Some(format!(
                "{}: the curve has a degenerate tangent at that point",
                self.name()
            )));
        }
        self.curve_tangent = Some(tangent);
        self.advance(Arg::Point(point))
    }

    fn handle_point(&mut self, point: [f64; 3], ctx: &Context<'_>) -> Step {
        let Some(step) = self.current_step() else {
            return finish(Some(format!("{} cancelled", self.name())));
        };
        match step {
            RectStep::CurveSelect => stay(Some(format!(
                "{}: select a curve (AroundCurve requires a curve)",
                self.name()
            ))),
            RectStep::CurveCenter => stay(Some(format!(
                "{}: the AroundCurve centre must be snapped onto the selected curve",
                self.name()
            ))),
            RectStep::Width => {
                let Some(Arg::Point(c1)) = self.args.first() else {
                    return stay(Some(format!("{}: the width must not be zero", self.name())));
                };
                let value = dot(sub(point, *c1), ctx.cplane.y);
                if value.abs() < ZERO_TOL {
                    return stay(Some(format!("{}: the width must not be zero", self.name())));
                }
                self.advance(Arg::Number(value))
            }
            RectStep::VertHeight => {
                let Some(base) = self.last_point() else {
                    return stay(Some(
                        "there is no reference point to measure that distance from".into(),
                    ));
                };
                let sign = if self.family == Family::Box {
                    self.cursor_sign(Some(point), ctx.cplane.z)
                } else {
                    1.0
                };
                self.advance(Arg::Number(text::dist(base, point) * sign))
            }
            RectStep::RoundedRadius => match self.radius_from_point(point, &ctx.cplane) {
                Ok(r) => self.advance(Arg::Number(r)),
                Err(msg) => stay(Some(msg)),
            },
            _ => self.advance(Arg::Point(point)),
        }
    }

    fn handle_text(
        &mut self,
        protocol: &Protocol,
        raw: &str,
        ctx: &Context<'_>,
        cursor: Option<[f64; 3]>,
    ) -> Step {
        let stripped = strip(raw);
        if stripped.is_empty() {
            return self.handle_enter(cursor, &ctx.cplane);
        }
        let Some(step) = self.current_step() else {
            return finish(Some(format!("{} cancelled", self.name())));
        };
        let numeric_wins = step.kind() == StepKind::Distance
            && text::parse_number(stripped, ctx.model_unit).is_ok();
        if !numeric_wins {
            if let Some(matched) = protocol.match_mode_option(stripped) {
                return match matched {
                    Ok(name) => self.apply_mode(name),
                    Err(msg) => stay(Some(msg)),
                };
            }
        }
        match step {
            RectStep::OtherOrLength => {
                if let Ok(value) = text::parse_number(stripped, ctx.model_unit) {
                    if value.abs() < ZERO_TOL {
                        return stay(Some(format!(
                            "{}: the length must not be zero",
                            self.name()
                        )));
                    }
                    self.steps.insert(self.step_index + 1, RectStep::Width);
                    let sign = self.cursor_sign(cursor, ctx.cplane.x);
                    return self.advance(Arg::Number(value * sign));
                }
                match text::parse_point(stripped, &ctx.cplane, self.last_point(), ctx.model_unit) {
                    Ok(p) => self.advance(Arg::Point(p)),
                    Err(e) => stay(Some(e)),
                }
            }
            RectStep::Width => {
                if let Ok(value) = text::parse_number(stripped, ctx.model_unit) {
                    if value.abs() < ZERO_TOL {
                        return stay(Some(format!("{}: the width must not be zero", self.name())));
                    }
                    let sign = self.cursor_sign(cursor, ctx.cplane.y);
                    return self.advance(Arg::Number(value * sign));
                }
                match text::parse_point(stripped, &ctx.cplane, self.last_point(), ctx.model_unit) {
                    Ok(p) => self.handle_point(p, ctx),
                    Err(e) => stay(Some(e)),
                }
            }
            RectStep::VertHeight => {
                if let Ok(value) = text::parse_number(stripped, ctx.model_unit) {
                    if self.family == Family::Box {
                        let sign = self.cursor_sign(cursor, ctx.cplane.z);
                        return self.advance(Arg::Number(value * sign));
                    }
                    return self.advance(Arg::Number(value));
                }
                match text::parse_point(stripped, &ctx.cplane, self.last_point(), ctx.model_unit) {
                    Ok(p) => self.handle_point(p, ctx),
                    Err(e) => stay(Some(e)),
                }
            }
            RectStep::CurveSelect => self.advance(Arg::Text(stripped.to_owned())),
            RectStep::CurveCenter => {
                match text::parse_point(stripped, &ctx.cplane, self.last_point(), ctx.model_unit) {
                    Ok(p) => self.handle_point(p, ctx),
                    Err(e) => stay(Some(e)),
                }
            }
            RectStep::RoundedRadius => {
                if let Ok(value) = text::parse_number(stripped, ctx.model_unit) {
                    return self.advance(Arg::Number(value));
                }
                match text::parse_point(stripped, &ctx.cplane, self.last_point(), ctx.model_unit) {
                    Ok(p) => self.handle_point(p, ctx),
                    Err(e) => stay(Some(e)),
                }
            }
            _ => {
                match text::parse_point(stripped, &ctx.cplane, self.last_point(), ctx.model_unit) {
                    Ok(p) => self.advance(Arg::Point(p)),
                    Err(e) => stay(Some(e)),
                }
            }
        }
    }

    fn radius_from_point(&self, point: [f64; 3], cplane: &CPlane) -> Result<f64, String> {
        let corners = self.plain_corners(cplane)?;
        let mut best_i = 0usize;
        let mut best_d = f64::INFINITY;
        for (i, c) in corners.iter().enumerate() {
            let d = text::dist(point, *c);
            if d < best_d {
                best_d = d;
                best_i = i;
            }
        }
        let c = corners[best_i];
        let prev = corners[(best_i + 3) % 4];
        let nxt = corners[(best_i + 1) % 4];
        let a = normalize(sub(prev, c))
            .ok_or_else(|| "that point is outside the rectangle's corner".to_owned())?;
        let b = normalize(sub(nxt, c))
            .ok_or_else(|| "that point is outside the rectangle's corner".to_owned())?;
        let d = sub(point, c);
        let u = dot(d, a);
        let v = dot(d, b);
        if u <= 0.0 || v <= 0.0 {
            return Err("that point is outside the rectangle's corner".into());
        }
        Ok(u + v + (2.0 * u * v).sqrt())
    }

    fn plain_corners(&self, cplane: &CPlane) -> Result<[[f64; 3]; 4], String> {
        match self.mode {
            RectMode::Default => {
                let Some(Arg::Point(c1)) = self.args.first() else {
                    return Err(format!("{}: missing first corner", self.name()));
                };
                let c1 = *c1;
                let c2 = if let Some(len) = self.typed_length() {
                    let Some(Arg::Number(width)) = self.args.get(2) else {
                        return Err(format!("{}: missing width", self.name()));
                    };
                    let width = *width;
                    [
                        c1[0] + len * cplane.x[0] + width * cplane.y[0],
                        c1[1] + len * cplane.x[1] + width * cplane.y[1],
                        c1[2] + len * cplane.x[2] + width * cplane.y[2],
                    ]
                } else {
                    let Some(Arg::Point(c2)) = self.args.get(1) else {
                        return Err(format!("{}: missing opposite corner", self.name()));
                    };
                    *c2
                };
                axis_aligned_corners(self.name(), c1, c2, cplane, "the two corners")
            }
            RectMode::Center => {
                let (Some(Arg::Point(centre)), Some(Arg::Point(corner))) =
                    (self.args.first(), self.args.get(1))
                else {
                    return Err(format!("{}: missing centre or corner", self.name()));
                };
                let (centre, corner) = (*centre, *corner);
                let [cu, cv, wc] = cplane.from_world(centre);
                let [ku, kv, _] = cplane.from_world(corner);
                if (ku - cu).abs() < AREA_TOL || (kv - cv).abs() < AREA_TOL {
                    return Err(zero_area(self.name(), "the centre and the corner"));
                }
                let corner_at_wc = cplane.to_world(ku, kv, wc);
                let opposite = [
                    2.0 * centre[0] - corner_at_wc[0],
                    2.0 * centre[1] - corner_at_wc[1],
                    2.0 * centre[2] - corner_at_wc[2],
                ];
                axis_aligned_corners(
                    self.name(),
                    corner_at_wc,
                    opposite,
                    cplane,
                    "the centre and the corner",
                )
            }
            RectMode::ThreePoint => {
                let (Some(Arg::Point(a)), Some(Arg::Point(b)), Some(Arg::Point(side))) =
                    (self.args.first(), self.args.get(1), self.args.get(2))
                else {
                    return Err("3Point rectangle: missing corner points".into());
                };
                if self.family == Family::Box {
                    // A Box starts at the elevation of its first corner.
                    let at = CPlane {
                        origin: *a,
                        ..*cplane
                    };
                    return self.three_point(*a, *b, *side, &at);
                }
                self.three_point(*a, *b, *side, cplane)
            }
            RectMode::EdgeMidpoint => {
                let (Some(Arg::Point(m)), Some(Arg::Point(e)), Some(Arg::Point(side))) =
                    (self.args.first(), self.args.get(1), self.args.get(2))
                else {
                    return Err(format!("{}: missing EdgeMidpoint points", self.name()));
                };
                // MEASURED `bridge.make_rectangle_edge_midpoint` + `RectangleCmd.execute`:
                // the solver's refusals surface as "<Family>: EdgeMidpoint: ...".
                solve_rect_edge_midpoint(*m, *e, *side, cplane.x, cplane.y).map_err(|rc| match rc {
                    ERR_DEGENERATE => {
                        format!(
                            "{}: EdgeMidpoint: the midpoint and edge end must differ",
                            self.name()
                        )
                    }
                    ERR_DEGENERATE_SIDE => {
                        format!(
                            "{}: EdgeMidpoint: the side point lies on the edge line",
                            self.name()
                        )
                    }
                    other => format!(
                        "{}: EdgeMidpoint: the native solver returned error code {other}",
                        self.name()
                    ),
                })
            }
            RectMode::AroundCurve => {
                let (Some(Arg::Point(centre)), Some(Arg::Point(corner)), Some(tangent)) =
                    (self.args.get(1), self.args.get(2), self.curve_tangent)
                else {
                    return Err(format!(
                        "{}: missing AroundCurve curve point or corner",
                        self.name()
                    ));
                };
                let centre = *centre;
                // MEASURED `_AroundCurveRectMixin._around_curve_boundary`: the in-plane
                // basis is the perpendicular curve frame with the CPlane normal as up hint.
                let [x, y, _] = perpendicular_curve_basis(tangent, cplane.z).ok_or_else(|| {
                    format!(
                        "{}: the curve has a degenerate tangent at that point",
                        self.name()
                    )
                })?;
                let perp = CPlane {
                    origin: centre,
                    x,
                    y,
                    z: cross(x, y),
                };
                let [cu, cv, wc] = perp.from_world(centre);
                let [ku, kv, _] = perp.from_world(*corner);
                if (ku - cu).abs() < AREA_TOL || (kv - cv).abs() < AREA_TOL {
                    return Err(zero_area(self.name(), "the centre and the corner"));
                }
                let corner = perp.to_world(ku, kv, wc);
                let opposite = [
                    2.0 * centre[0] - corner[0],
                    2.0 * centre[1] - corner[1],
                    2.0 * centre[2] - corner[2],
                ];
                axis_aligned_corners(
                    self.name(),
                    corner,
                    opposite,
                    &perp,
                    "the centre and the corner",
                )
            }
            RectMode::Diagonal => {
                let (Some(Arg::Point(a)), Some(Arg::Point(b))) =
                    (self.args.first(), self.args.get(1))
                else {
                    return Err(format!("{}: missing opposite corner", self.name()));
                };
                axis_aligned_corners(self.name(), *a, *b, cplane, "the two corners")
            }
            RectMode::Vertical => {
                let n = cplane.z;
                let side = match (self.family, self.args.get(2), self.args.get(3)) {
                    (Family::Box, Some(Arg::Number(h)), _) => Some(*h),
                    (_, _, Some(Arg::Point(pick))) => match self.args.first() {
                        Some(Arg::Point(a)) => Some(dot(sub(*pick, *a), n)),
                        _ => None,
                    },
                    _ => None,
                };
                let (
                    Some(Arg::Point(a)),
                    Some(Arg::Point(b)),
                    Some(Arg::Number(h_raw)),
                    Some(side),
                ) = (self.args.first(), self.args.get(1), self.args.get(2), side)
                else {
                    return Err(format!(
                        "{}: missing vertical rectangle inputs",
                        self.name()
                    ));
                };
                let (a, b, h_raw) = (*a, *b, *h_raw);
                let sign = if side < 0.0 { -1.0 } else { 1.0 };
                let h = h_raw.abs();
                if text::dist(a, b) <= ZERO_TOL || h <= ZERO_TOL {
                    return Err(format!(
                        "{}: the edge and the height must not be zero",
                        self.name()
                    ));
                }
                let e_raw = sub(b, a);
                let e_proj = sub(e_raw, scale(n, dot(e_raw, n)));
                let e = normalize(e_proj).ok_or_else(|| {
                    format!(
                        "{}: the edge must not run along the construction plane normal",
                        self.name()
                    )
                })?;
                // Project `b` into the active CPlane through `a` so an edge end at a
                // different elevation does not tilt the edge or shrink height != |h|.
                let b_proj = add(a, e_proj);
                let side = add(a, scale(n, sign * h));
                let vplane = CPlane {
                    origin: a,
                    x: e,
                    y: n,
                    z: cross(e, n),
                };
                self.three_point(a, b_proj, side, &vplane)
            }
        }
    }

    /// Two points that should give an edge lie on top of each other, seen along the normal.
    pub(crate) fn edge_is_a_point(&self, cplane: &CPlane) -> bool {
        let [Arg::Point(a), Arg::Point(b)] = self.args[..] else {
            return false;
        };
        let edge = sub(b, a);
        dot(edge, cplane.x).dhypot(dot(edge, cplane.y)) < AREA_TOL
    }

    /// The Box base the answers so far describe (`Family::Box`, #221).
    pub fn box_base(&self, cplane: &CPlane) -> Result<BoxBase, String> {
        let not_finite = || "Box: the box is not finite".to_owned();
        let pick = self.last_point().ok_or_else(not_finite)?;
        if self.mode == RectMode::Diagonal {
            let (Some(Arg::Point(a)), Some(Arg::Point(b))) = (self.args.first(), self.args.get(1))
            else {
                return Err("Box: missing opposite corner".into());
            };
            let [u1, v1, w1] = cplane.from_world(*a);
            let [u2, v2, w2] = cplane.from_world(*b);
            let sizes = [u2 - u1, v2 - v1, w2 - w1];
            if !sizes.iter().all(|s| s.is_finite()) {
                return Err(not_finite());
            }
            if self.cube {
                // DERIVED (documented "a box with six square faces from the diagonal
                // corners"); OURS: the edge is the largest corner-to-corner extent along
                // a CPlane axis, each axis keeping the pick's side (a zero side: +).
                let edge = sizes.iter().fold(0.0_f64, |m, s| m.max(s.abs()));
                if edge < AREA_TOL {
                    return Err("Box: the two corners must differ".into());
                }
                let [du, dv, dw] = sizes.map(|s| if s < 0.0 { -edge } else { edge });
                let b = cplane.to_world(u1 + du, v1 + dv, w1 + dw);
                let mut exact = self.clone();
                exact.cube = false;
                exact.args[1] = Arg::Point(b);
                return exact.box_base(cplane).map(|base| BoxBase { pick, ..base });
            }
            if sizes.iter().any(|s| s.abs() < AREA_TOL) {
                return Err("Box: the two corners must differ in all three directions".into());
            }
            let (corner, opposite) = if w2 > w1 {
                (*a, cplane.to_world(u2, v2, w1))
            } else {
                (cplane.to_world(u1, v1, w2), *b)
            };
            return Ok(BoxBase {
                corner,
                opposite,
                frame: *cplane,
                height: Some((w2 - w1).abs()),
                upright: false,
                pick,
            });
        }
        let corners = self.plain_corners(cplane)?;
        if !corners.iter().flatten().all(|v| v.is_finite()) {
            return Err(not_finite());
        }
        let upright = self.mode == RectMode::Vertical;
        let frame = if self.mode == RectMode::Center {
            *cplane
        } else {
            let edge = normalize(sub(corners[1], corners[0])).ok_or_else(not_finite)?;
            let n = cplane.z;
            // The box grows along +z: the CPlane normal, or, for an upright base, the
            // left-hand side of the edge. y runs along the width that Enter repeats.
            let (x, y) = if upright {
                (n, edge)
            } else {
                (edge, cross(n, edge))
            };
            CPlane {
                origin: corners[0],
                x,
                y,
                z: if upright { cross(n, edge) } else { n },
            }
        };
        Ok(BoxBase {
            corner: corners[0],
            opposite: corners[2],
            frame,
            height: None,
            upright,
            pick,
        })
    }

    /// `Diagonal`: the whole box a pick at `cursor` would commit (preview).
    pub fn diagonal_preview(&self, cursor: [f64; 3], cplane: &CPlane) -> Option<BoxBase> {
        if self.current_step() != Some(RectStep::DiagonalCorner) {
            return None;
        }
        let mut probe = self.clone();
        probe.args.push(Arg::Point(cursor));
        probe.box_base(cplane).ok()
    }

    /// The live preview for the WORLD `cursor` (display only; the state is not changed):
    /// the rectangle the cursor would commit if picked at the current step, as one closed
    /// polyline. An intermediate pick shows its guide instead (MEASURED retired
    /// `preview.py`: Vertical's first edge is a rubber line, EdgeMidpoint's is the
    /// symmetric edge through the midpoint); nothing when the cursor cannot be the answer
    /// (the first pick, the AroundCurve curve and centre, which the host snaps).
    pub fn preview_polylines(&self, cursor: [f64; 3], cplane: &CPlane) -> Vec<Vec<[f64; 3]>> {
        let Some(step) = self.current_step() else {
            return Vec::new();
        };
        if !cursor.iter().all(|v| v.is_finite()) {
            return Vec::new();
        }
        let closed = |c: [[f64; 3]; 4]| vec![vec![c[0], c[1], c[2], c[3], c[0]]];
        match step {
            RectStep::FirstCorner
            | RectStep::Center
            | RectStep::ThreeCorner1
            | RectStep::VertStart
            | RectStep::EdgeMid
            | RectStep::CurveSelect
            | RectStep::CurveCenter => return Vec::new(),
            RectStep::RoundedRadius => {
                return self.plain_corners(cplane).map(closed).unwrap_or_default();
            }
            _ => {}
        }
        let ctx = Context {
            cplane: *cplane,
            ..Context::default()
        };
        let mut probe = self.clone();
        let step_out = probe.handle_point(cursor, &ctx);
        if step_out.next == Next::Finish || probe.step_index == self.step_index {
            return Vec::new();
        }
        if probe.current_step() == Some(RectStep::VertSide) {
            // Height picked by the cursor: the side is the cursor's side of the edge.
            probe.handle_point(cursor, &ctx);
        }
        if let Ok(corners) = probe.plain_corners(cplane) {
            return closed(corners);
        }
        let Some(last) = self.last_point() else {
            return Vec::new();
        };
        // The first edge through its midpoint, in the CPlane.
        let edge_guide = |mid: [f64; 3], end: [f64; 3]| {
            let raw = sub(end, mid);
            let h = add(
                scale(cplane.x, dot(raw, cplane.x)),
                scale(cplane.y, dot(raw, cplane.y)),
            );
            if text::dist(h, [0.0; 3]) <= ZERO_TOL {
                return Vec::new();
            }
            vec![vec![sub(mid, h), add(mid, h)]]
        };
        match (step, self.args.first()) {
            (RectStep::EdgeEnd, _) => edge_guide(last, cursor),
            // A side on the edge line builds nothing: keep showing the edge.
            (RectStep::EdgeOpposite, Some(Arg::Point(mid))) => edge_guide(*mid, last),
            (RectStep::VertEnd | RectStep::ThreeCorner2, _) => vec![vec![last, cursor]],
            _ => Vec::new(),
        }
    }

    pub fn build_payload(&self, cplane: &CPlane) -> Result<Payload, String> {
        let corners = self.plain_corners(cplane)?;
        if !corners.iter().flatten().all(|v| v.is_finite()) {
            return Err(format!("{}: the rectangle is not finite", self.name()));
        }
        if self.family == Family::Plane {
            // MEASURED `PlaneCmd.execute`: the closed rectangle capped into ONE exact planar face.
            return Ok(Payload::CreatePlanarSurface(corners));
        }
        if !self.rounded {
            return Ok(Payload::CreateRectangle(corners, None));
        }
        let Some(Arg::Number(radius)) = self.args.last() else {
            return Err(format!("{}: missing corner radius", self.name()));
        };
        let radius = *radius;
        if !radius.is_finite() {
            return Err(format!("{}: the rectangle is not finite", self.name()));
        }
        if radius < 0.0 {
            return Err("Rounded rectangle: the corner radius cannot be negative".into());
        }
        if radius <= ZERO_TOL {
            // Zero radius produces a plain sharp rectangle rather than degenerate corner arcs.
            return Ok(Payload::CreateRectangle(corners, None));
        }
        let mut min_side = f64::INFINITY;
        for i in 0..4 {
            let s = text::dist(corners[i], corners[(i + 1) % 4]);
            if s < min_side {
                min_side = s;
            }
        }
        let half = min_side / 2.0;
        if radius > half + ZERO_TOL {
            return Err(format!(
                "Rounded rectangle: radius {} is larger than half the shorter side ({})",
                text::format_g(radius),
                text::format_g(half)
            ));
        }
        Ok(Payload::CreateRectangle(corners, Some(radius)))
    }
}

fn stay(message: Option<String>) -> Step {
    Step {
        message,
        next: Next::Continue,
        clear_selection: false,
    }
}

fn finish(message: Option<String>) -> Step {
    Step {
        message,
        next: Next::Finish,
        clear_selection: false,
    }
}

fn zero_area(name: &str, what: &str) -> String {
    format!("{name}: {what} must differ in both directions -- that rectangle would have no area")
}

fn axis_aligned_corners(
    name: &str,
    c1: [f64; 3],
    c2: [f64; 3],
    cplane: &CPlane,
    what: &str,
) -> Result<[[f64; 3]; 4], String> {
    let [u1, v1, w1] = cplane.from_world(c1);
    let [u2, v2, _] = cplane.from_world(c2);
    if (u1 - u2).abs() < AREA_TOL || (v1 - v2).abs() < AREA_TOL {
        return Err(zero_area(name, what));
    }
    let (u0, u1_) = (u1.min(u2), u1.max(u2));
    let (v0, v1_) = (v1.min(v2), v1.max(v2));
    Ok([
        cplane.to_world(u0, v0, w1),
        cplane.to_world(u1_, v0, w1),
        cplane.to_world(u1_, v1_, w1),
        cplane.to_world(u0, v1_, w1),
    ])
}

fn three_point_corners(
    a: [f64; 3],
    b: [f64; 3],
    side: [f64; 3],
    cplane: &CPlane,
) -> Result<[[f64; 3]; 4], String> {
    let [ax, ay, _] = cplane.from_world(a);
    let [bx, by, _] = cplane.from_world(b);
    let [cx, cy, _] = cplane.from_world(side);
    let (ex, ey) = (bx - ax, by - ay);
    let edge = ex.dhypot(ey);
    if edge < AREA_TOL {
        return Err(format!(
            "3Point rectangle: the two adjacent corners must differ (they are {} apart)",
            format_3g(edge)
        ));
    }
    let (px, py) = (-ey / edge, ex / edge);
    let width = (cx - ax) * px + (cy - ay) * py;
    if width.abs() < AREA_TOL {
        return Err(format!(
            "3Point rectangle: the third point lies on the line through the two corners (width {}), so there is no rectangle to build",
            format_3g(width)
        ));
    }
    let (dx, dy) = (px * width, py * width);
    // MEASURED from `bridge.py::make_rectangle_3point` (at ae1327c4): projects the
    // three inputs onto the active CPlane (`w = 0.0`).
    Ok([
        cplane.to_world(ax, ay, 0.0),
        cplane.to_world(bx, by, 0.0),
        cplane.to_world(bx + dx, by + dy, 0.0),
        cplane.to_world(ax + dx, ay + dy, 0.0),
    ])
}

fn format_3g(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let abs = v.abs();
    if !(1e-4..1e3).contains(&abs) {
        let s = format!("{v:.2e}");
        if let Some((m, e)) = s.split_once('e') {
            let m = m.trim_end_matches('0').trim_end_matches('.');
            let (sign, digits) = match e.strip_prefix('-') {
                Some(rest) => ("-", rest),
                None => ("+", e.strip_prefix('+').unwrap_or(e)),
            };
            let exp: i32 = digits.parse().unwrap_or(0);
            return format!("{m}e{sign}{exp:02}");
        }
        return s;
    }
    let digits = (abs.dlog10().floor() as i32) + 1;
    let frac = (3 - digits).max(0) as usize;
    let s = format!("{v:.frac$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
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

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !n.is_finite() || n <= ZERO_TOL {
        return None;
    }
    Some([v[0] / n, v[1] / n, v[2] / n])
}
