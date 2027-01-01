//! Object-selection command sessions (#1303 slice B): PlaneThroughPt, ProjectToCPlane,
//! TweenCurves, BlendCrv and TweenSurfaces (#1217).
//!
//! Ported from `narwhal3d/commands.py` (`PlaneThroughPtCmd`, `ProjectToCPlaneCmd`,
//! `TweenCurvesCmd`, `BlendCrvCmd`): the same steps, options, prompts, messages and
//! sticky values. The prompt/option engine is [`Protocol`] (the Python `Command` base
//! port); this module adds what those commands layer on it:
//!
//! * an object-selection SESSION: preselection, a pick per click or typed name, Enter to
//!   confirm, "Nothing selected" / "<Cmd> cancelled" on an empty set, then a type
//!   FILTER over the picked objects ([`ObjectClass`], [`admit`]) that names every object
//!   it refuses, exactly as each Python `execute` does;
//! * the command hooks (ProjectToCPlane's Delete-input question, TweenCurves' accept step,
//!   Flip and SampleNumber, BlendCrv's Point mode, surface edges, part of a curve and
//!   sticky continuity);
//! * the exact math the host needs to build each result from document NURBS:
//!   [`derivatives`] (rational NURBS derivatives of any order, as `DerivativeAt`),
//!   [`plane_rectangle`], [`project_cvs`], [`tween_controls`] and [`blend`].
//!
//! No document, selection or Undo state lives here; the host resolves names to
//! [`ObjectClass`] and geometry, performs the request and publishes ONE Undo step.
use crate::protocol::{
    Arg, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
    Value,
};
use crate::text;
use std::sync::Arc;

type P3 = [f64; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    PlaneThroughPt,
    ProjectToCPlane,
    TweenCurves,
    BlendCrv,
    TweenSurfaces,
}

/// The command names this module runs, with their catalog spelling.
pub const NAMES: [(&str, Kind); 5] = [
    ("PlaneThroughPt", Kind::PlaneThroughPt),
    ("ProjectToCPlane", Kind::ProjectToCPlane),
    ("TweenCurves", Kind::TweenCurves),
    ("BlendCrv", Kind::BlendCrv),
    ("TweenSurfaces", Kind::TweenSurfaces),
];

pub fn kind(word: &str) -> Option<(&'static str, Kind)> {
    let word = word.trim_start_matches(['_', '-']);
    NAMES
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(word))
}

/// What the host reports for one picked document object (the rhino3dm class).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectClass {
    Point,
    Curve,
    /// A single-face surface (openNURBS brep with one face).
    Surface,
    /// A multi-face openNURBS brep.
    Polysurface,
    /// An exact OCCT solid (recipe tree or master).
    Solid,
    Mesh,
    PointCloud,
    Other,
    /// No object has this name.
    Missing,
}

/// The type filter of one selection step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Points,
    Curves,
    /// One untrimmed surface each (the host reads the surface itself).
    Surfaces,
    Any,
}

/// The filter's verdict for one picked object: `None` admits it, `Some(reason)` refuses
/// it by name. MEASURED wording from each Python `execute`.
pub fn admit(command: Kind, filter: Filter, name: &str, class: ObjectClass) -> Option<String> {
    match (filter, class) {
        (_, ObjectClass::Missing) if command == Kind::TweenCurves => {
            Some("TweenCurves: select two curves".into())
        }
        (_, ObjectClass::Missing) => Some(format!("{name}: no such object")),
        (Filter::Points, ObjectClass::Point) => None,
        (Filter::Points, ObjectClass::PointCloud) => {
            Some("PlaneThroughPt: point clouds are not implemented yet".into())
        }
        (Filter::Points, ObjectClass::Mesh) => {
            Some("PlaneThroughPt: mesh vertices are not implemented yet".into())
        }
        (Filter::Points, _) => Some(format!(
            "PlaneThroughPt: {} is not a point object",
            text::repr(name)
        )),
        (Filter::Curves, ObjectClass::Curve) => None,
        (Filter::Curves, _) => Some("TweenCurves: select two curves".into()),
        // The host refuses what is not one untrimmed surface, by name.
        (
            Filter::Surfaces,
            ObjectClass::Surface | ObjectClass::Polysurface | ObjectClass::Solid,
        ) => None,
        (Filter::Surfaces, _) => Some(format!(
            "TweenSurfaces: {} is not a surface",
            text::repr(name)
        )),
        (Filter::Any, _) => None,
    }
}

/// `blend.CONTINUITIES`: the index is the number of matched derivatives.
pub const CONTINUITIES: [&str; 5] = ["Position", "Tangency", "Curvature", "G3", "G4"];

pub fn continuity_order(name: &str) -> Option<usize> {
    CONTINUITIES.iter().position(|c| *c == name)
}

/// `BlendCrvCmd._sticky`: the continuity pair the last COMMITTED blend used.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sticky {
    pub blend: Option<(String, String)>,
}

/// What one BlendCrv pick is on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum BlendFrom {
    #[default]
    Curve,
    /// `Edges=Yes`: a surface edge.
    Edge,
    /// `SubCrv`: the part of the picked curve from `start` to `end`.
    Part { start: P3, end: P3 },
}

/// The BlendCrv picks: where the user clicked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendPicks {
    pub first: P3,
    /// The second pick, or the Point-mode target point.
    pub second: P3,
    pub point_mode: bool,
    /// What each pick is on (the second unused in Point mode).
    pub from: [BlendFrom; 2],
}

/// The collected request the host performs.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    PlaneThroughPt {
        names: Vec<String>,
    },
    ProjectToCPlane {
        names: Vec<String>,
        delete_input: bool,
    },
    TweenCurves {
        first: String,
        second: String,
        number: f64,
        /// `CurrentLayer`, `StartCrv` or `EndCrv`.
        output_layer: String,
        /// `None`, `Refit` or `SamplePoints`.
        method: String,
        sample_number: f64,
        flip: bool,
    },
    TweenSurfaces {
        first: String,
        second: String,
        number: f64,
        /// `CurrentLayer`, `StartSrf` or `EndSrf`.
        output_layer: String,
        /// `None` or `SamplePoints`.
        method: String,
        sample_number: f64,
    },
    BlendCrv {
        picks: BlendPicks,
        cont: [String; 2],
        flip: [bool; 2],
        trim: bool,
        join: bool,
        /// `CurveEnd` or `PickPoint`.
        blend_start: String,
        /// Turn the curvature graph of the result on (display only).
        show_curvature: bool,
    },
}

fn toggle(name: &str, v: bool) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::Toggle,
        default: Some(Value::Bool(v)),
    }
}

fn mode(name: &str) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::Mode,
        default: None,
    }
}

fn enumerated(name: &str, choices: &[&str], default: &str) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::Enum(choices.iter().map(|c| c.to_string()).collect()),
        default: Some(Value::Text(default.into())),
    }
}

fn number(name: &str, v: f64) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::NumberValue,
        default: Some(Value::Number(v)),
    }
}

/// MEASURED (research21 tooling probe): Enter keeps the inputs.
pub const DELETE_PROMPT: &str = "Delete input objects? <No>:";
/// `TweenCurvesCmd.ACCEPT_PROMPT`.
pub const ACCEPT_PROMPT: &str = "Press Enter to accept options:";
const BLEND_PICK: &str = "Select curve to blend:";
/// The three picks of BlendCrv's `SubCrv`, asked as Intersect's.
const PART_PICKS: [&str; 3] = [
    "Select curve to temporarily shorten:",
    "Start of curve:",
    "End of curve:",
];
const TWEEN_SAMPLE: &str = "SampleNumber";

pub fn descriptor(kind: Kind) -> Descriptor {
    let (name, steps, options, preselect, cancel_empty): (_, Vec<(&str, StepKind)>, _, _, _) =
        match kind {
            Kind::PlaneThroughPt => (
                "PlaneThroughPt",
                vec![(
                    "Select three or more point objects:",
                    StepKind::ObjectsMulti,
                )],
                vec![],
                1,
                true,
            ),
            Kind::ProjectToCPlane => (
                "ProjectToCPlane",
                vec![
                    ("Select objects to project:", StepKind::ObjectsMulti),
                    (DELETE_PROMPT, StepKind::Text),
                ],
                vec![toggle("DeleteInput", false)],
                1,
                true,
            ),
            Kind::TweenCurves => (
                "TweenCurves",
                vec![
                    ("Select first curve:", StepKind::Objects),
                    ("Select second curve:", StepKind::Objects),
                    (ACCEPT_PROMPT, StepKind::Text),
                ],
                vec![
                    number("Number", 1.0),
                    enumerated(
                        "OutputLayer",
                        &["CurrentLayer", "StartCrv", "EndCrv"],
                        "CurrentLayer",
                    ),
                    enumerated("MatchMethod", &["None", "Refit", "SamplePoints"], "None"),
                    mode("Flip"),
                    // Offered only while MatchMethod=SamplePoints (`on_option_set`).
                    number("SampleNumber", 100.0),
                ],
                2,
                false,
            ),
            // OURS (#1217): TweenCurves' steps and options, without Flip (the second surface
            // is laid along the first) and Refit.
            Kind::TweenSurfaces => (
                "TweenSurfaces",
                vec![
                    ("Select first surface:", StepKind::Objects),
                    ("Select second surface:", StepKind::Objects),
                    (ACCEPT_PROMPT, StepKind::Text),
                ],
                vec![
                    number("Number", 1.0),
                    enumerated(
                        "OutputLayer",
                        &["CurrentLayer", "StartSrf", "EndSrf"],
                        "CurrentLayer",
                    ),
                    enumerated("MatchMethod", &["None", "SamplePoints"], "None"),
                    number("SampleNumber", 20.0),
                ],
                2,
                false,
            ),
            Kind::BlendCrv => {
                let cont = &CONTINUITIES;
                (
                    "BlendCrv",
                    vec![(BLEND_PICK, StepKind::Point), (BLEND_PICK, StepKind::Point)],
                    vec![
                        enumerated("Continuity1", cont, "Curvature"),
                        enumerated("Continuity2", cont, "Curvature"),
                        toggle("Flip1", false),
                        toggle("Flip2", false),
                        toggle("Trim", false),
                        toggle("Join", false),
                        enumerated("BlendStart", &["CurveEnd", "PickPoint"], "CurveEnd"),
                        toggle("Edges", false),
                        mode("Point"),
                        mode("SubCrv"),
                        toggle("ShowCurvature", false),
                    ],
                    0,
                    false,
                )
            }
        };
    Descriptor {
        name: name.into(),
        steps: steps.into_iter().map(|(l, k)| (l.to_string(), k)).collect(),
        variable_points: false,
        options,
        preselect_names: preselect,
        cancel_on_empty_set: cancel_empty,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }
}

/// One running command.
#[derive(Clone, Debug)]
pub struct Session {
    pub kind: Kind,
    pub proto: Protocol,
    /// TweenCurves `Flip` (`self._flip`).
    flip: bool,
    /// BlendCrv `Point` mode (`self._point_mode`).
    point_mode: bool,
    /// BlendCrv `SubCrv`: the picks so far (the curve, then the start).
    part: Option<Vec<P3>>,
    /// What each finished BlendCrv pick is on.
    from: [BlendFrom; 2],
}

fn yes_no(v: bool) -> &'static str {
    if v {
        "Yes"
    } else {
        "No"
    }
}

impl Session {
    pub fn new(kind: Kind, sticky: &Sticky) -> Self {
        let mut proto = Protocol::new(Arc::new(descriptor(kind)));
        if kind == Kind::BlendCrv {
            if let Some((a, b)) = &sticky.blend {
                proto.set_option_value("Continuity1", Value::Text(a.clone()));
                proto.set_option_value("Continuity2", Value::Text(b.clone()));
            }
        }
        Self {
            kind,
            proto,
            flip: false,
            point_mode: false,
            part: None,
            from: Default::default(),
        }
    }

    /// BlendCrv waits for a surface edge (the host picks and highlights edges).
    pub fn wants_edge(&self) -> bool {
        self.kind == Kind::BlendCrv
            && self.part.is_none()
            && self.bool_option("Edges")
            && !(self.point_mode && self.proto.step_index == 1)
            && self.step_kind() == Some(StepKind::Point)
    }

    pub fn name(&self) -> &'static str {
        NAMES
            .iter()
            .find(|(_, k)| *k == self.kind)
            .map_or("", |(n, _)| n)
    }

    fn text_option(&self, name: &str) -> String {
        match self.proto.option_value(name) {
            Some(Value::Text(t)) => t.clone(),
            _ => String::new(),
        }
    }

    fn bool_option(&self, name: &str) -> bool {
        matches!(self.proto.option_value(name), Some(Value::Bool(true)))
    }

    fn number_option(&self, name: &str) -> f64 {
        match self.proto.option_value(name) {
            Some(Value::Number(v)) => *v,
            _ => f64::NAN,
        }
    }

    fn sample_shown(&self) -> bool {
        self.text_option("MatchMethod") == "SamplePoints"
    }

    /// `Command.begin`: the preselection fills the leading selection steps.
    pub fn begin(&mut self, ctx: &Context) -> Step {
        self.proto.begin(ctx)
    }

    /// The current prompt line (the Python `prompt` property).
    pub fn prompt(&self) -> String {
        let pending = self.proto.has_pending_option();
        match self.kind {
            Kind::ProjectToCPlane if self.proto.step_index == 1 && !pending => format!(
                "Delete input objects? <{}> ( No  Yes ):",
                yes_no(self.bool_option("DeleteInput"))
            ),
            Kind::BlendCrv if self.part.is_some() && !pending => {
                let n = self.part.as_ref().map_or(0, Vec::len);
                self.proto
                    .prompt_with_base_and_options(Some(PART_PICKS[n]), Some(&[]))
            }
            Kind::BlendCrv if self.point_mode && self.proto.step_index == 1 && !pending => {
                self.proto.prompt_with_base(Some("Point to blend to:"))
            }
            Kind::BlendCrv if self.wants_edge() => self
                .proto
                .prompt_with_base(Some("Select surface edge to blend:")),
            Kind::TweenCurves | Kind::TweenSurfaces if !self.sample_shown() => {
                let options = &self.proto.descriptor().options;
                let shown: Vec<usize> = (0..options.len())
                    .filter(|&i| options[i].name != TWEEN_SAMPLE)
                    .collect();
                self.proto
                    .prompt_with_base_and_options(None, Some(shown.as_slice()))
            }
            _ => self.proto.prompt(),
        }
    }

    /// The kind of the current step (the host routes clicks by it).
    pub fn step_kind(&self) -> Option<StepKind> {
        if self.proto.has_pending_option() {
            return None;
        }
        self.proto.current_kind()
    }

    /// One typed line (Enter is the empty line).
    pub fn feed_text(&mut self, line: &str, ctx: &Context) -> Step {
        let raw = crate::protocol::strip(line);
        let pending = self.proto.has_pending_option();
        let step = self.proto.step_index;
        if self.kind == Kind::ProjectToCPlane && step == 1 && !pending {
            let answer = raw.to_ascii_lowercase();
            if matches!(answer.as_str(), "y" | "yes" | "n" | "no") {
                self.proto
                    .set_option_value("DeleteInput", Value::Bool(answer.starts_with('y')));
                return self.proto.advance_arg(Arg::Text(answer));
            }
            if raw.is_empty() {
                return self.proto.advance_arg(Arg::Text(String::new()));
            }
            if self.proto.matches_any_option(raw) {
                return self.proto.feed_text(line, ctx);
            }
            return Step {
                message: Some("Please answer No or Yes".into()),
                next: Next::Continue,
                clear_selection: false,
            };
        }
        if matches!(self.kind, Kind::TweenCurves | Kind::TweenSurfaces) && !pending {
            // SampleNumber is not an option while MatchMethod is not SamplePoints.
            let hidden = !self.sample_shown()
                && !raw.is_empty()
                && self.proto.peek_option(raw, ctx) == Some(TWEEN_SAMPLE);
            let is_option = !raw.is_empty() && self.proto.matches_any_option(raw) && !hidden;
            if step == 2 {
                if raw.is_empty() {
                    // `_enter_default`: Enter accepts the options.
                    return self.proto.advance_arg(Arg::Text(String::new()));
                }
                if !is_option {
                    return Step {
                        message: Some(format!("{}: press Enter to accept options", self.name())),
                        next: Next::Continue,
                        clear_selection: false,
                    };
                }
            } else if hidden {
                // A typed name at a curve step, as the Python option table has no row.
                return self.proto.advance_arg(Arg::Text(raw.to_string()));
            }
        }
        let before = self.proto.clone();
        let (mut out, event) = self.proto.feed_text_with_option_event(line, ctx);
        if self.kind == Kind::BlendCrv && self.proto.args.len() > before.args.len() {
            // A typed point is a pick like a clicked one.
            if let Some(Arg::Point(p)) = self.proto.args.last().cloned() {
                self.proto = before;
                return self.feed_point(p).expect("a point step");
            }
        }
        if let Some(event) = event {
            if let Some(m) = self.option_event(event) {
                out.message = Some(m);
            }
        }
        out
    }

    fn option_event(&mut self, event: OptionEvent) -> Option<String> {
        match (self.kind, event) {
            (Kind::TweenCurves, OptionEvent::Mode(m)) if m == "Flip" => {
                self.flip = !self.flip;
                Some(format!("TweenCurves: Flip={}", yes_no(self.flip)))
            }
            (Kind::BlendCrv, OptionEvent::Mode(m)) if m == "Point" => {
                // OURS (Python): Point mode keeps step 0 as the curve pick and makes step
                // 1 a 3D target point.
                self.point_mode = true;
                self.part = None;
                Some("BlendCrv: Point mode -- pick a point to blend to".into())
            }
            (Kind::BlendCrv, OptionEvent::Mode(m)) if m == "SubCrv" => {
                if self.point_mode && self.proto.step_index == 1 {
                    return Some(
                        "BlendCrv: SubCrv takes a curve, and Point asks for a point".into(),
                    );
                }
                self.part = Some(Vec::new());
                Some("BlendCrv: SubCrv -- the blend goes on from the end of the part".into())
            }
            (Kind::BlendCrv, OptionEvent::Set(o, Value::Bool(true))) if o == "Trim" => {
                (self.text_option("BlendStart") != "PickPoint")
                    .then(|| "Trim=Yes (takes effect with BlendStart=PickPoint)".to_string())
            }
            _ => None,
        }
    }

    /// TweenCurves at its accept step (help: "Click a curve endpoint to change direction.
    /// A preview of the curves changes each time the endpoint is clicked").
    pub fn tween_accepting(&self) -> bool {
        self.kind == Kind::TweenCurves
            && self.proto.step_index == 2
            && !self.proto.has_pending_option()
    }

    /// An endpoint click at the accept step: the same toggle as the `Flip` option.
    pub fn click_endpoint(&mut self) -> Option<String> {
        if !self.tween_accepting() {
            return None;
        }
        self.option_event(OptionEvent::Mode("Flip".into()))
    }

    /// A viewport click on an object at a selection step (its name), as the runner's
    /// Objects branch feeds a click.
    pub fn feed_pick(&mut self, name: &str, ctx: &Context) -> Step {
        self.proto.feed_text(name, ctx)
    }

    /// A located WORLD point (a click or a snapped point) at a point step.
    pub fn feed_point(&mut self, point: P3) -> Option<Step> {
        if self.kind != Kind::BlendCrv || self.step_kind() != Some(StepKind::Point) {
            return self.proto.feed_point(point);
        }
        let edge = self.wants_edge();
        let from = match &mut self.part {
            Some(picks) if picks.len() < 2 => {
                picks.push(point);
                return Some(Step::stay(None));
            }
            Some(picks) => BlendFrom::Part {
                start: picks[1],
                end: point,
            },
            None if edge => BlendFrom::Edge,
            None => BlendFrom::Curve,
        };
        let pick = self.part.take().map_or(point, |picks| picks[0]);
        self.from[self.proto.step_index.min(1)] = from;
        self.proto.feed_point(pick)
    }

    fn names(&self, index: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let push = |n: &String, out: &mut Vec<String>| {
            if !out.contains(n) {
                out.push(n.clone());
            }
        };
        match self.proto.args.get(index) {
            Some(Arg::Names(v)) => v.iter().for_each(|n| push(n, &mut out)),
            Some(Arg::Text(t)) => push(t, &mut out),
            _ => {}
        }
        out
    }

    fn point(&self, index: usize) -> Option<P3> {
        match self.proto.args.get(index) {
            Some(Arg::Point(p)) => Some(*p),
            _ => None,
        }
    }

    /// The collected request, once the protocol answered [`Next::Execute`].
    pub fn request(&self) -> Option<Request> {
        Some(match self.kind {
            Kind::PlaneThroughPt => Request::PlaneThroughPt {
                names: self.names(0),
            },
            Kind::ProjectToCPlane => Request::ProjectToCPlane {
                names: self.names(0),
                delete_input: self.bool_option("DeleteInput"),
            },
            Kind::TweenCurves => Request::TweenCurves {
                first: self.names(0).into_iter().next()?,
                second: self.names(1).into_iter().next()?,
                number: self.number_option("Number"),
                output_layer: self.text_option("OutputLayer"),
                method: self.text_option("MatchMethod"),
                sample_number: self.number_option("SampleNumber"),
                flip: self.flip,
            },
            Kind::TweenSurfaces => Request::TweenSurfaces {
                first: self.names(0).into_iter().next()?,
                second: self.names(1).into_iter().next()?,
                number: self.number_option("Number"),
                output_layer: self.text_option("OutputLayer"),
                method: self.text_option("MatchMethod"),
                sample_number: self.number_option(TWEEN_SAMPLE),
            },
            Kind::BlendCrv => Request::BlendCrv {
                picks: BlendPicks {
                    first: self.point(0)?,
                    second: self.point(1)?,
                    point_mode: self.point_mode,
                    from: self.from,
                },
                cont: [
                    self.text_option("Continuity1"),
                    self.text_option("Continuity2"),
                ],
                flip: [self.bool_option("Flip1"), self.bool_option("Flip2")],
                trim: self.bool_option("Trim"),
                join: self.bool_option("Join"),
                blend_start: self.text_option("BlendStart"),
                show_curvature: self.bool_option("ShowCurvature"),
            },
        })
    }

    /// The selection step's type filter (the host checks every picked object).
    pub fn filter(&self) -> Filter {
        match self.kind {
            Kind::PlaneThroughPt => Filter::Points,
            Kind::TweenCurves => Filter::Curves,
            Kind::TweenSurfaces => Filter::Surfaces,
            _ => Filter::Any,
        }
    }
}

/// The sticky update after a committed command (BlendCrv's continuity pair).
pub fn remember(sticky: &mut Sticky, request: &Request) {
    if let Request::BlendCrv { cont, .. } = request {
        sticky.blend = Some((cont[0].clone(), cont[1].clone()));
    }
}

// ---------------------------------------------------------------------------------------
// Exact math over openNURBS curve data (order, knots without the end superfluous knots,
// homogeneous cvs `[x*w, y*w, z*w, w]`).
// ---------------------------------------------------------------------------------------

/// One NURBS curve as the document stores it.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub order: usize,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    pub rational: bool,
}

impl Curve {
    pub fn count(&self) -> usize {
        self.cvs.len() / 4
    }

    pub fn domain(&self) -> (f64, f64) {
        (self.knots[self.order - 2], self.knots[self.count() - 1])
    }

    fn valid(&self) -> bool {
        self.order >= 2
            && self.cvs.len().is_multiple_of(4)
            && self.count() >= self.order
            && self.knots.len() == self.count() + self.order - 2
    }

    /// The full (clamped-end-padded) knot vector.
    fn full_knots(&self) -> Vec<f64> {
        let mut k = Vec::with_capacity(self.knots.len() + 2);
        k.push(self.knots[0]);
        k.extend_from_slice(&self.knots);
        k.push(*self.knots.last().unwrap_or(&0.0));
        k
    }

    pub fn point(&self, t: f64) -> Option<P3> {
        derivatives(self, t, 0).map(|d| d[0])
    }
}

/// `DerivativeAt(t, k)`: `[C, C', ..., C^(k)]` of the exact (rational) curve, from the
/// LEFT-continuous span at an interior knot only when `t` is the domain end (openNURBS
/// evaluates the end on the last span). Piegl & Tiller A2.3 basis derivatives, then the
/// rational quotient rule (A4.2).
pub fn derivatives(c: &Curve, t: f64, k: usize) -> Option<Vec<P3>> {
    if !c.valid() || !t.is_finite() {
        return None;
    }
    let p = c.order - 1;
    let n = c.count();
    let u = c.full_knots();
    // Span: the last i in p..n with u[i] <= t < u[i+1] (the end belongs to the last span).
    let mut span = p;
    for i in p..n {
        if u[i] <= t && t < u[i + 1] {
            span = i;
        }
    }
    if t >= u[n] {
        span = (p..n).rev().find(|&i| u[i] < u[i + 1])?;
    }
    if u[span + 1] <= u[span] {
        return None;
    }
    // Basis function derivatives (A2.3).
    let mut ndu = vec![vec![0.0; p + 1]; p + 1];
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    ndu[0][0] = 1.0;
    for j in 1..=p {
        left[j] = t - u[span + 1 - j];
        right[j] = u[span + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j][r] = right[r + 1] + left[j - r];
            let temp = ndu[r][j - 1] / ndu[j][r];
            ndu[r][j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j][j] = saved;
    }
    let mut ders = vec![vec![0.0; p + 1]; k + 1];
    for j in 0..=p {
        ders[0][j] = ndu[j][p];
    }
    for r in 0..=p {
        let (mut s1, mut s2) = (0usize, 1usize);
        let mut a = vec![vec![0.0; p + 1]; 2];
        a[0][0] = 1.0;
        for kk in 1..=k.min(p) {
            let mut d = 0.0;
            let rk = r as isize - kk as isize;
            let pk = p - kk;
            if r >= kk {
                a[s2][0] = a[s1][0] / ndu[pk + 1][rk as usize];
                d = a[s2][0] * ndu[rk as usize][pk];
            }
            let j1 = if rk >= -1 { 1 } else { (-rk) as usize };
            let j2 = if (r as isize - 1) <= pk as isize {
                kk - 1
            } else {
                p - r
            };
            for j in j1..=j2 {
                let idx = (rk + j as isize) as usize;
                a[s2][j] = (a[s1][j] - a[s1][j - 1]) / ndu[pk + 1][idx];
                d += a[s2][j] * ndu[idx][pk];
            }
            if r <= pk {
                a[s2][kk] = -a[s1][kk - 1] / ndu[pk + 1][r];
                d += a[s2][kk] * ndu[r][pk];
            }
            ders[kk][r] = d;
            std::mem::swap(&mut s1, &mut s2);
        }
    }
    let mut fac = p as f64;
    for (kk, row) in ders.iter_mut().enumerate().take(k.min(p) + 1).skip(1) {
        for d in row.iter_mut().take(p + 1) {
            *d *= fac;
        }
        fac *= (p - kk) as f64;
    }
    // Homogeneous derivatives A^(k) (xyz) and w^(k).
    let mut aw = vec![[0.0f64; 4]; k + 1];
    for (kk, row) in ders.iter().enumerate() {
        for (j, b) in row.iter().enumerate() {
            let cv = &c.cvs[(span - p + j) * 4..(span - p + j) * 4 + 4];
            for q in 0..4 {
                aw[kk][q] += b * cv[q];
            }
        }
    }
    let mut out: Vec<P3> = Vec::with_capacity(k + 1);
    for kk in 0..=k {
        let mut v = [aw[kk][0], aw[kk][1], aw[kk][2]];
        for i in 1..=kk {
            let b = binom(kk, i) * aw[i][3];
            for q in 0..3 {
                v[q] -= b * out[kk - i][q];
            }
        }
        let w = aw[0][3];
        if w == 0.0 {
            return None;
        }
        out.push([v[0] / w, v[1] / w, v[2] / w]);
    }
    out.iter().flatten().all(|v| v.is_finite()).then_some(out)
}

fn binom(n: usize, k: usize) -> f64 {
    (0..k).fold(1.0, |acc, i| acc * (n - i) as f64 / (i + 1) as f64)
}

/// PlaneThroughPt's rectangle (pure_core `plane_fit`): the four corners, with the Python
/// command's refusal wording (`native_plane_fit._ERR_MESSAGES`).
pub fn plane_rectangle(points: &[P3]) -> Result<[P3; 4], String> {
    use narwhal_pure_core::plane_fit as pf;
    pf::fit_plane_through_points(points)
        .map(|f| f.corners)
        .map_err(|code| {
            match code {
                pf::ERR_NON_FINITE => "coordinates must be finite numbers",
                pf::ERR_TOO_FEW_POINTS => "at least three distinct point objects are required",
                pf::ERR_COLLINEAR => "points are collinear or coincident, so no plane can be fit",
                pf::ERR_TOO_MANY_POINTS => "too many points supplied to fit a plane",
                _ => "native plane_fit protocol error",
            }
            .to_string()
        })
}

/// The exact orthogonal projection onto the plane `(origin, normal)` (pure_core
/// `plane_projection_matrix`), row-major 4x4.
pub fn projection(origin: P3, normal: P3) -> Result<[f64; 16], String> {
    narwhal_pure_core::project_ops::plane_projection_matrix(origin, normal, None)
        .map_err(|e| format!("invalid construction plane ({e:?})"))
}

/// A point under the affine `m`.
pub fn project_point(m: &[f64; 16], p: P3) -> P3 {
    std::array::from_fn(|i| {
        m[i * 4] * p[0] + m[i * 4 + 1] * p[1] + m[i * 4 + 2] * p[2] + m[i * 4 + 3]
    })
}

/// Homogeneous control points under the affine `m`: `(A·xw + b·w, w)`, exact for every
/// NURBS (the weights are untouched; the structure is kept).
pub fn project_cvs(m: &[f64; 16], cvs: &[f64]) -> Vec<f64> {
    cvs.chunks_exact(4)
        .flat_map(|h| {
            let w = h[3];
            let mut o = [0.0; 4];
            for i in 0..3 {
                o[i] =
                    m[i * 4] * h[0] + m[i * 4 + 1] * h[1] + m[i * 4 + 2] * h[2] + m[i * 4 + 3] * w;
            }
            o[3] = w;
            o
        })
        .collect()
}

/// `project.project_curve`'s collapse check over the TIGHT boxes before and after
/// (`check_bbox_collapse`): `Err` names the collapse exactly as Python does.
pub fn curve_collapse(before: &Curve, after: &Curve, tolerance: f64) -> Result<(), String> {
    let bbox = |c: &Curve| -> Option<[f64; 6]> {
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
        narwhal_pure_core::bounding_box::nurbs_curve_bounding_box(&n)
    };
    let (Some(b), Some(a)) = (bbox(before), bbox(after)) else {
        return Err("the curve's bounding box could not be measured".into());
    };
    let lo = |x: [f64; 6]| [x[0], x[1], x[2]];
    let hi = |x: [f64; 6]| [x[3], x[4], x[5]];
    let (bd, ad, collapsed) =
        narwhal_pure_core::project_ops::check_bbox_collapse(lo(b), hi(b), lo(a), hi(a), tolerance)
            .ok_or("the curve's bounding box could not be measured")?;
    if collapsed {
        return Err(format!(
            "the curve is perpendicular to the plane: projecting it collapses it from a \
             bounding-box diagonal of {} to {}, within the tolerance {}. A point is not a curve",
            narwhal_pure_core::coords_message::py_format_g_prec(bd, 6),
            narwhal_pure_core::coords_message::py_format_g_prec(ad, 6),
            narwhal_pure_core::coords_message::py_format_g_prec(tolerance, 6),
        ));
    }
    Ok(())
}

/// `curve.Reverse()`: the same curve traversed backwards over the same domain.
pub fn reversed(c: &Curve) -> Curve {
    let (a, b) = (c.knots[0], c.knots[c.knots.len() - 1]);
    let knots = c.knots.iter().rev().map(|k| a + b - k).collect();
    let cvs = c.cvs.chunks_exact(4).rev().flatten().copied().collect();
    Curve {
        knots,
        cvs,
        ..c.clone()
    }
}

/// `curve.Domain = (0, 1)`: the knots mapped linearly onto [0, 1].
pub fn unit_domain(c: &Curve) -> Curve {
    let (a, b) = c.domain();
    let s = b - a;
    Curve {
        knots: c.knots.iter().map(|k| (k - a) / s).collect(),
        ..c.clone()
    }
}

/// `tween.compatible_tweens` (MatchMethod=None): the control-point tweens of two curves
/// with the same degree and control structure (pure_core `tween_knots_v1` +
/// `tween_plan_v1` mode 0), each an exact NURBS on the first curve's [0, 1] knots.
pub fn tween_controls(
    first: &Curve,
    second: &Curve,
    number: usize,
    flip: bool,
) -> Result<Vec<Curve>, String> {
    if number < 1 {
        return Err("Number must be at least 1".into());
    }
    let a = unit_domain(first);
    let b = unit_domain(&if flip {
        reversed(second)
    } else {
        second.clone()
    });
    if a.order != b.order || a.count() != b.count() || a.knots.len() != b.knots.len() {
        return Err(
            "ControlPoint matching requires equal degree and control-point structure".into(),
        );
    }
    let mut written = 0u64;
    // SAFETY: both slices hold `knots.len()` values and nothing is written.
    let rc = unsafe {
        narwhal_pure_core::tween::narwhal_pure_core_tween_knots_v1(
            a.knots.as_ptr(),
            b.knots.as_ptr(),
            a.knots.len(),
        )
    };
    if rc != 0 {
        return Err(tween_error(rc));
    }
    let flags = u32::from(a.rational) | (u32::from(b.rational) << 1);
    let total = a.cvs.len() * number;
    let mut out = vec![0.0; total];
    // SAFETY: the inputs hold `count * 4` values; `out` holds `total`.
    let rc = unsafe {
        narwhal_pure_core::tween::narwhal_pure_core_tween_plan_v1(
            a.cvs.as_ptr(),
            b.cvs.as_ptr(),
            a.count(),
            number,
            0,
            flags,
            out.as_mut_ptr(),
            total,
            &mut written,
        )
    };
    if rc != 0 || written as usize != total {
        return Err(tween_error(rc));
    }
    Ok(out
        .chunks_exact(a.cvs.len())
        .map(|cvs| Curve {
            order: a.order,
            knots: a.knots.clone(),
            cvs: cvs.to_vec(),
            rational: a.rational || b.rational,
        })
        .collect())
}

/// `native_tween._error`: the Python wording for each pure_core status.
fn tween_error(rc: i32) -> String {
    match rc {
        -2 => "invalid Tween input",
        -10 => "a control point has zero weight",
        -11 => "interpolated control point is invalid",
        -12 => "Tween source contains nonfinite or unrepresentable coordinates",
        -13 => "Tween output value limit exceeded (50000000)",
        -20 => "ControlPoint matching requires matching knot vectors",
        -21 => "Refit could not converge within document tolerance",
        -4 => "Refit curve fit is singular",
        _ => return format!("Tween native protocol failure ({rc})"),
    }
    .to_string()
}

/// `tween._equal_arc_samples`: `samples` points at equal arc length along the exact curve.
pub fn equal_arc_samples(c: &Curve, samples: usize) -> Result<Vec<P3>, String> {
    use narwhal_pure_core::arclength::ArcLengthTable;
    let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
        .ok_or("the curve cannot be measured")?;
    let table = ArcLengthTable::new(&n).ok_or("the curve's length cannot be measured")?;
    let total = table.total();
    (0..samples)
        .map(|i| {
            let s = total * i as f64 / (samples - 1) as f64;
            let t = table
                .param_at(&n, s, (total * 1e-12).max(1e-15))
                .ok_or("the curve's length cannot be measured")?;
            Ok(n.point(t))
        })
        .collect()
}

/// `tween.sample_point_tweens`' tween rows (pure_core `tween_plan_v1` mode 2): `number`
/// interpolated sample rows between the two curves' equal-arc samples.
pub fn tween_samples(
    first: &Curve,
    second: &Curve,
    number: usize,
    samples: usize,
    flip: bool,
) -> Result<Vec<Vec<P3>>, String> {
    if number < 1 || !(2..=9999).contains(&samples) {
        return Err("Number must be >=1 and SampleNumber must be 2..9999".into());
    }
    let b = if flip {
        reversed(second)
    } else {
        second.clone()
    };
    let pa: Vec<f64> = equal_arc_samples(first, samples)?
        .into_iter()
        .flatten()
        .collect();
    let pb: Vec<f64> = equal_arc_samples(&b, samples)?
        .into_iter()
        .flatten()
        .collect();
    let total = pa.len() * number;
    let mut out = vec![0.0; total];
    let mut written = 0u64;
    // SAFETY: both inputs hold `samples * 3` values; `out` holds `total`.
    let rc = unsafe {
        narwhal_pure_core::tween::narwhal_pure_core_tween_plan_v1(
            pa.as_ptr(),
            pb.as_ptr(),
            samples,
            number,
            2,
            0,
            out.as_mut_ptr(),
            total,
            &mut written,
        )
    };
    if rc != 0 || written as usize != total {
        return Err(tween_error(rc));
    }
    Ok(out
        .chunks_exact(pa.len())
        .map(|row| row.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect())
        .collect())
}

/// openNURBS `ON_ZERO_TOLERANCE`: a curve whose ends meet within it is closed.
const ZERO_TOLERANCE: f64 = 2.328_306_436_538_696_3e-10;

/// `tween.refit_tweens` (MatchMethod=Refit): the equal-arc-sample tween refitted to a
/// cubic NURBS (pure_core `tween_refit_v1` candidate), then qualified and refined
/// against the EXACT source curves within `tolerance` (pure_core `tween_refit_nurbs_v2`).
/// The refit is an approximation within the document tolerance, as today's app.
pub fn tween_refit_approx(
    first: &Curve,
    second: &Curve,
    number: usize,
    tolerance: f64,
    flip: bool,
) -> Result<Vec<Curve>, String> {
    const DEGREE: usize = 3;
    const SAMPLES: usize = 200;
    if number < 1 || !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(
            "Number must be >= 1, SampleNumber must be 2..9999, and tolerance must be > 0".into(),
        );
    }
    let b = if flip {
        reversed(second)
    } else {
        second.clone()
    };
    let is_closed = |c: &Curve| {
        let (t0, t1) = c.domain();
        matches!((c.point(t0), c.point(t1)), (Some(p), Some(q)) if text::dist(p, q) <= ZERO_TOLERANCE)
    };
    let closed = is_closed(first) && is_closed(&b);
    // pure_core `tween_refit_nurbs_v2` fits the equal-arc-length samples itself (the
    // candidate `native_tween.refit_nurbs` used), then qualifies it against the exact
    // curves; the arc-length tolerance is the document tolerance, as in today's app.
    let max_cv = 256 + if closed { DEGREE } else { 0 };
    let mut ctrl = vec![0.0; number * max_cv * 3];
    let mut knots = vec![0.0; max_cv + DEGREE - 1];
    let (mut cv_n, mut knot_n) = (usize::MAX, usize::MAX);
    // SAFETY: every span is sized as declared; outputs are separate buffers.
    let rc = unsafe {
        narwhal_pure_core::tween::narwhal_pure_core_tween_refit_nurbs_v2(
            first.order,
            u8::from(first.rational),
            first.knots.as_ptr(),
            first.knots.len(),
            first.cvs.as_ptr(),
            first.count(),
            b.order,
            u8::from(b.rational),
            b.knots.as_ptr(),
            b.knots.len(),
            b.cvs.as_ptr(),
            b.count(),
            number,
            DEGREE,
            tolerance,
            u8::from(closed),
            SAMPLES,
            tolerance,
            ctrl.as_mut_ptr(),
            ctrl.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut cv_n,
            &mut knot_n,
        )
    };
    if rc != 0 {
        return Err(tween_error(rc));
    }
    let used = number * cv_n * 3;
    if cv_n < DEGREE + 1
        || knot_n != cv_n + DEGREE - 1
        || used > ctrl.len()
        || knot_n > knots.len()
        || !ctrl[..used]
            .iter()
            .chain(&knots[..knot_n])
            .all(|v| v.is_finite())
    {
        return Err("Tween refit native returned malformed output".into());
    }
    Ok(ctrl[..used]
        .chunks_exact(cv_n * 3)
        .map(|row| Curve {
            order: DEGREE + 1,
            knots: knots[..knot_n].to_vec(),
            cvs: row
                .chunks_exact(3)
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        })
        .collect())
}

/// `blend.nearer_end`: `true` for the END (the start wins a tie).
pub fn nearer_end_is_end(c: &Curve, point: P3) -> Option<bool> {
    let (t0, t1) = c.domain();
    let (s, e) = (c.point(t0)?, c.point(t1)?);
    Some(text::dist(s, point) > text::dist(e, point))
}

/// `blend.blend_curves_at` / `blend_curve_to_point` (pure_core `solve_blend_pure`): the
/// clamped Bezier control points of the blend, degree `k0 + k1 + 1`. `second` is
/// `None` for Point mode: `target` is then the end point (Position, k1 = 0).
pub fn blend(
    first: (&Curve, f64, f64),
    second: Option<(&Curve, f64, f64)>,
    target: P3,
    cont: [&str; 2],
    flip: [bool; 2],
) -> Result<Vec<P3>, String> {
    let order = |c: &str| {
        continuity_order(c).ok_or_else(|| {
            format!(
                "unknown continuity {}; use {}",
                text::repr(c),
                CONTINUITIES.join(", ")
            )
        })
    };
    let k0 = order(cont[0])?;
    let raw = |c: &Curve, t: f64, k: usize| {
        derivatives(c, t, k).ok_or_else(|| "the curve cannot be evaluated".to_string())
    };
    let (c1, t1, sign1) = first;
    let raw0 = raw(c1, t1, k0)?;
    let (raw1, s1) = match second {
        Some((c2, t2, sign2)) => (raw(c2, t2, order(cont[1])?)?, sign2),
        None => (vec![target], 1.0),
    };
    let flip = [flip[0], flip[1] && second.is_some()];
    blend_ends((&raw0, sign1), (&raw1, s1), flip)
}

/// [`blend`] from the ends themselves: the point and as many derivatives as the
/// continuity asks, and the sign of the direction the blend runs in.
pub fn blend_ends(
    first: (&[P3], f64),
    second: (&[P3], f64),
    flip: [bool; 2],
) -> Result<Vec<P3>, String> {
    let sign = |s: f64, flip: bool| if flip { -s } else { s };
    let (raw0, raw1) = (first.0.concat(), second.0.concat());
    let (k0, k1) = (
        first.0.len().saturating_sub(1),
        second.0.len().saturating_sub(1),
    );
    let (s0, s1) = (sign(first.1, flip[0]), sign(second.1, flip[1]));
    use narwhal_pure_core::blend_crv as bc;
    let (pts, needed, _, _) = bc::solve_blend_pure(&raw0, &raw1, k0, k1, s0, s1).map_err(|rc| {
        if rc == bc::BLEND_CRV_ERR_DEGENERATE {
            "degenerate blend (coincident ends or zero tangent at a continuity end)".to_string()
        } else {
            format!("native BlendCrv solve rejected validated inputs (status {rc})")
        }
    })?;
    Ok(pts[..needed]
        .chunks_exact(3)
        .map(|p| [p[0], p[1], p[2]])
        .collect())
}

/// `blend.bezier_curve`: the clamped non-rational Bezier through `points`' control net.
pub fn bezier(points: &[P3]) -> Curve {
    let n = points.len() - 1;
    let mut knots = vec![0.0; n];
    knots.extend(std::iter::repeat_n(1.0, n));
    Curve {
        order: n + 1,
        knots,
        cvs: points
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect(),
        rational: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context<'static> {
        Context::default()
    }

    fn line(a: P3, b: P3) -> Curve {
        Curve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
            rational: false,
        }
    }

    /// The exact unit circle quarter as a rational quadratic.
    fn quarter() -> Curve {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        Curve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0],
            rational: true,
        }
    }

    #[test]
    fn rational_derivatives_are_exact_on_a_circle() {
        // On a unit circle |C| = 1, C . C' = 0, and the curvature |C' x C''|/|C'|^3 = 1.
        let c = quarter();
        for t in [0.0, 0.3, 0.5, 1.0] {
            let d = derivatives(&c, t, 3).unwrap();
            let r = text::dist(d[0], [0.0; 3]);
            assert!((r - 1.0).abs() < 1e-14, "{t}: {r}");
            let dot: f64 = (0..3).map(|i| d[0][i] * d[1][i]).sum();
            assert!(dot.abs() < 1e-13);
            let cr = [
                d[1][1] * d[2][2] - d[1][2] * d[2][1],
                d[1][2] * d[2][0] - d[1][0] * d[2][2],
                d[1][0] * d[2][1] - d[1][1] * d[2][0],
            ];
            let s = text::dist(d[1], [0.0; 3]);
            let k = text::dist(cr, [0.0; 3]) / (s * s * s);
            assert!((k - 1.0).abs() < 1e-12, "{t}: curvature {k}");
        }
        // A non-rational cubic's derivatives: x(t) = t^3 on [0,1] as a Bezier.
        let cubic = bezier(&[[0.0; 3], [0.0; 3], [0.0; 3], [1.0, 0.0, 0.0]]);
        let d = derivatives(&cubic, 0.5, 3).unwrap();
        assert!((d[0][0] - 0.125).abs() < 1e-15);
        assert!((d[1][0] - 0.75).abs() < 1e-14);
        assert!((d[2][0] - 3.0).abs() < 1e-13);
        assert!((d[3][0] - 6.0).abs() < 1e-12);
    }

    #[test]
    fn filters_name_every_refused_object() {
        let k = Kind::PlaneThroughPt;
        assert_eq!(admit(k, Filter::Points, "a", ObjectClass::Point), None);
        assert_eq!(
            admit(k, Filter::Points, "c", ObjectClass::Curve).as_deref(),
            Some("PlaneThroughPt: 'c' is not a point object")
        );
        assert_eq!(
            admit(k, Filter::Points, "m", ObjectClass::Mesh).as_deref(),
            Some("PlaneThroughPt: mesh vertices are not implemented yet")
        );
        assert_eq!(
            admit(Kind::TweenCurves, Filter::Curves, "p", ObjectClass::Point).as_deref(),
            Some("TweenCurves: select two curves")
        );
        assert_eq!(
            admit(Kind::ProjectToCPlane, Filter::Any, "s", ObjectClass::Solid),
            None
        );
    }

    #[test]
    fn plane_through_pt_selection_session() {
        let mut s = Session::new(Kind::PlaneThroughPt, &Sticky::default());
        assert!(s.begin(&ctx()).message.is_none());
        assert_eq!(s.prompt(), "Select three or more point objects:");
        assert_eq!(s.step_kind(), Some(StepKind::ObjectsMulti));
        for n in ["p1", "p2", "p3"] {
            assert_eq!(s.feed_pick(n, &ctx()).next, Next::Continue);
        }
        assert_eq!(s.feed_text("", &ctx()).next, Next::Execute);
        assert_eq!(
            s.request(),
            Some(Request::PlaneThroughPt {
                names: vec!["p1".into(), "p2".into(), "p3".into()]
            })
        );
        // An empty set cancels by name (cancel_on_empty_set).
        let mut s = Session::new(Kind::PlaneThroughPt, &Sticky::default());
        s.begin(&ctx());
        let step = s.feed_text("", &ctx());
        assert_eq!(step.next, Next::Finish);
        assert_eq!(step.message.as_deref(), Some("PlaneThroughPt cancelled"));
        // Preselection fills the step.
        let sel = vec!["a".to_string(), "b".into(), "c".into()];
        let pre = Context {
            selection: &sel,
            ..Context::default()
        };
        let mut s = Session::new(Kind::PlaneThroughPt, &Sticky::default());
        assert_eq!(s.begin(&pre).next, Next::Execute);
    }

    #[test]
    fn project_to_cplane_delete_question() {
        let mut s = Session::new(Kind::ProjectToCPlane, &Sticky::default());
        s.begin(&ctx());
        assert_eq!(s.prompt(), "Select objects to project ( DeleteInput=No ):");
        s.feed_pick("a", &ctx());
        s.feed_text("", &ctx());
        assert_eq!(s.prompt(), "Delete input objects? <No> ( No  Yes ):");
        assert_eq!(
            s.feed_text("maybe", &ctx()).message.as_deref(),
            Some("Please answer No or Yes")
        );
        s.feed_text("DeleteInput", &ctx());
        assert_eq!(s.prompt(), "Delete input objects? <Yes> ( No  Yes ):");
        assert_eq!(s.feed_text("", &ctx()).next, Next::Execute);
        assert_eq!(
            s.request(),
            Some(Request::ProjectToCPlane {
                names: vec!["a".into()],
                delete_input: true
            })
        );
        let mut s = Session::new(Kind::ProjectToCPlane, &Sticky::default());
        s.begin(&ctx());
        s.feed_pick("a", &ctx());
        s.feed_text("", &ctx());
        assert_eq!(s.feed_text("n", &ctx()).next, Next::Execute);
        assert!(matches!(
            s.request(),
            Some(Request::ProjectToCPlane {
                delete_input: false,
                ..
            })
        ));
    }

    #[test]
    fn tween_curves_accept_step_flip_and_sample_number() {
        let mut s = Session::new(Kind::TweenCurves, &Sticky::default());
        s.begin(&ctx());
        assert_eq!(
            s.prompt(),
            "Select first curve ( Number=1  OutputLayer=CurrentLayer  MatchMethod=None  Flip ):"
        );
        s.feed_pick("a", &ctx());
        s.feed_pick("b", &ctx());
        assert_eq!(
            s.feed_text("hello", &ctx()).message.as_deref(),
            Some("TweenCurves: press Enter to accept options")
        );
        assert_eq!(
            s.feed_text("Flip", &ctx()).message.as_deref(),
            Some("TweenCurves: Flip=Yes")
        );
        s.feed_text("MatchMethod=SamplePoints", &ctx());
        assert!(s.prompt().contains("SampleNumber=100"), "{}", s.prompt());
        s.feed_text("Number=3", &ctx());
        assert_eq!(s.feed_text("", &ctx()).next, Next::Execute);
        let Some(Request::TweenCurves {
            first,
            second,
            number,
            method,
            flip,
            ..
        }) = s.request()
        else {
            panic!()
        };
        assert_eq!((first.as_str(), second.as_str()), ("a", "b"));
        assert_eq!((number, method.as_str(), flip), (3.0, "SamplePoints", true));
    }

    #[test]
    fn blend_crv_point_mode_and_sticky_continuity() {
        let mut sticky = Sticky::default();
        let mut s = Session::new(Kind::BlendCrv, &sticky);
        s.begin(&ctx());
        assert!(s
            .prompt()
            .starts_with("Select curve to blend ( Continuity1=Curvature"));
        s.feed_text("Continuity1=Tangency", &ctx());
        assert_eq!(
            s.feed_text("Trim=Yes", &ctx()).message.as_deref(),
            Some("Trim=Yes (takes effect with BlendStart=PickPoint)")
        );
        s.feed_point([1.0, 0.0, 0.0]);
        s.feed_text("Point", &ctx());
        assert!(
            s.prompt().starts_with("Point to blend to"),
            "{}",
            s.prompt()
        );
        assert_eq!(s.feed_point([2.0, 2.0, 0.0]).unwrap().next, Next::Execute);
        let r = s.request().unwrap();
        remember(&mut sticky, &r);
        let s = Session::new(Kind::BlendCrv, &sticky);
        assert!(
            s.prompt().contains("Continuity1=Tangency"),
            "{}",
            s.prompt()
        );
    }

    #[test]
    fn blend_crv_edges_and_sub_crv_say_what_each_pick_is_on() {
        let start = || {
            let mut s = Session::new(Kind::BlendCrv, &Sticky::default());
            s.begin(&ctx());
            s
        };
        let picks = |s: &Session| match s.request() {
            Some(Request::BlendCrv {
                picks,
                show_curvature,
                ..
            }) => (picks, show_curvature),
            r => panic!("{r:?}"),
        };
        // An edge, then (Edges typed again) a part of a curve, by typed points.
        let mut s = start();
        s.feed_text("ShowCurvature", &ctx());
        s.feed_text("Edges", &ctx());
        assert!(s.wants_edge());
        assert!(
            s.prompt()
                .starts_with("Select surface edge to blend ( Continuity1=Curvature"),
            "{}",
            s.prompt()
        );
        s.feed_text("1,0,0", &ctx());
        s.feed_text("Edges", &ctx());
        assert!(!s.wants_edge());
        assert_eq!(
            s.feed_text("SubCrv", &ctx()).message.as_deref(),
            Some("BlendCrv: SubCrv -- the blend goes on from the end of the part")
        );
        assert_eq!(s.prompt(), "Select curve to temporarily shorten:");
        s.feed_text("5,0,0", &ctx());
        assert_eq!(s.prompt(), "Start of curve:");
        assert_eq!(s.feed_point([6.0, 0.0, 0.0]).unwrap().next, Next::Continue);
        assert_eq!(s.prompt(), "End of curve:");
        assert_eq!(s.feed_text("7,0,0", &ctx()).next, Next::Execute);
        let (p, graph) = picks(&s);
        assert!(graph);
        assert_eq!((p.first, p.second), ([1.0, 0.0, 0.0], [5.0, 0.0, 0.0]));
        let part = BlendFrom::Part {
            start: [6.0, 0.0, 0.0],
            end: [7.0, 0.0, 0.0],
        };
        assert_eq!(p.from, [BlendFrom::Edge, part]);
        // Point asks for a point: no edge, and no part of a curve.
        let mut s = start();
        s.feed_text("Edges", &ctx());
        s.feed_point([1.0, 0.0, 0.0]);
        s.feed_text("SubCrv", &ctx());
        s.feed_text("Point", &ctx());
        assert!(!s.wants_edge() && s.prompt().starts_with("Point to blend to"));
        assert_eq!(
            s.feed_text("SubCrv", &ctx()).message.as_deref(),
            Some("BlendCrv: SubCrv takes a curve, and Point asks for a point")
        );
        assert_eq!(s.feed_point([2.0, 2.0, 0.0]).unwrap().next, Next::Execute);
        let (p, graph) = picks(&s);
        assert!(p.point_mode && !graph);
        assert_eq!(p.from, [BlendFrom::Edge, BlendFrom::Curve]);
    }

    #[test]
    fn blend_meets_both_ends_with_the_asked_continuity() {
        // Two lines; the blend from the first's END to the second's START.
        let a = line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let b = line([3.0, 1.0, 0.0], [4.0, 1.0, 0.0]);
        let pts = blend(
            (&a, 1.0, 1.0),
            Some((&b, 0.0, 1.0)),
            [0.0; 3],
            ["Curvature", "Tangency"],
            [false, false],
        )
        .unwrap();
        assert_eq!(pts.len(), 5, "degree k0 + k1 + 1 = 4: {pts:?}");
        let c = bezier(&pts);
        let d0 = derivatives(&c, 0.0, 2).unwrap();
        let d1 = derivatives(&c, 1.0, 1).unwrap();
        assert!(text::dist(d0[0], [1.0, 0.0, 0.0]) < 1e-14);
        assert!(text::dist(d1[0], [3.0, 1.0, 0.0]) < 1e-14);
        assert!(d0[1][1].abs() < 1e-14 && d0[1][0] > 0.0, "tangent along +x");
        assert!(d0[2][1].abs() < 1e-12, "curvature 0 (a line)");
        assert!(d1[1][1].abs() < 1e-14 && d1[1][0] > 0.0);
    }

    /// #1217: the TweenCurves steps with surfaces; SampleNumber only with SamplePoints.
    #[test]
    fn tween_surfaces_asks_for_two_surfaces_and_its_options() {
        let mut s = Session::new(Kind::TweenSurfaces, &Sticky::default());
        let ctx = Context::default();
        s.begin(&ctx);
        assert_eq!(
            s.prompt(),
            "Select first surface ( Number=1  OutputLayer=CurrentLayer  MatchMethod=None ):"
        );
        s.feed_text("A", &ctx);
        s.feed_text("B", &ctx);
        let step = s.feed_text("nonsense", &ctx);
        assert_eq!(
            step.message.as_deref(),
            Some("TweenSurfaces: press Enter to accept options")
        );
        s.feed_text("Number=3", &ctx);
        s.feed_text("MatchMethod=SamplePoints", &ctx);
        assert!(s.prompt().contains("SampleNumber=20"), "{}", s.prompt());
        s.feed_text("SampleNumber=7", &ctx);
        assert_eq!(s.feed_text("", &ctx).next, Next::Execute);
        assert_eq!(
            s.request(),
            Some(Request::TweenSurfaces {
                first: "A".into(),
                second: "B".into(),
                number: 3.0,
                output_layer: "CurrentLayer".into(),
                method: "SamplePoints".into(),
                sample_number: 7.0,
            })
        );
        let filter = s.filter();
        for (class, admitted) in [
            (ObjectClass::Surface, true),
            (ObjectClass::Solid, true),
            (ObjectClass::Polysurface, true),
            (ObjectClass::Curve, false),
            (ObjectClass::Mesh, false),
            (ObjectClass::Missing, false),
        ] {
            let refusal = admit(Kind::TweenSurfaces, filter, "p", class);
            assert_eq!(refusal.is_none(), admitted, "{class:?}: {refusal:?}");
        }
    }

    #[test]
    fn tween_controls_halfway_between_two_lines() {
        let a = line([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
        let b = line([0.0, 4.0, 0.0], [2.0, 4.0, 0.0]);
        let t = tween_controls(&a, &b, 1, false).unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].cvs, vec![0.0, 2.0, 0.0, 1.0, 2.0, 2.0, 0.0, 1.0]);
        let f = tween_controls(&a, &b, 3, true).unwrap();
        assert_eq!(f.len(), 3);
        assert_eq!(
            &f[0].cvs[..4],
            &[0.5, 1.0, 0.0, 1.0],
            "flip reverses the second curve"
        );
        assert!(tween_controls(&a, &quarter(), 1, false).is_err());
    }

    #[test]
    fn projection_keeps_weights_and_flattens() {
        let m = projection([0.0, 0.0, 2.0], [0.0, 0.0, 1.0]).unwrap();
        let q = quarter();
        let mut lifted = q.cvs.clone();
        for h in lifted.chunks_exact_mut(4) {
            h[2] = 5.0 * h[3];
        }
        let out = project_cvs(&m, &lifted);
        for (h, o) in lifted.chunks_exact(4).zip(out.chunks_exact(4)) {
            assert_eq!(o[3], h[3]);
            assert!((o[2] / o[3] - 2.0).abs() < 1e-15);
        }
        let vertical = line([0.0, 0.0, 0.0], [0.0, 0.0, 3.0]);
        let flat = Curve {
            cvs: project_cvs(&m, &vertical.cvs),
            ..vertical.clone()
        };
        let e = curve_collapse(&vertical, &flat, 0.01).unwrap_err();
        assert!(
            e.starts_with("the curve is perpendicular to the plane"),
            "{e}"
        );
    }
}
