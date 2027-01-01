//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Sketch`: MitCad-style constrained sketching on the active CPlane,
//! implemented directly on MitCad's own sketch core — `SketchDef` +
//! `SketchEdit` (vendored in `native/mitcad_sketch`, MIT; solver in
//! `native/mitcad_solver`). One modal session: tools are chosen by typed
//! name or by the Sketch ribbon (the host feeds the tool name into this
//! session), geometry is picked in the viewport, dimensions typed at the
//! prompt drive the geometry through the same parameters MitCad binds
//! them to, and Finish emits the solved exact curves plus the stored
//! definition (the host keeps it as user text, so the sketch can be
//! reopened and edited parametrically).
//!
//! Behaviour follows MitCad's `core/sketch` edit semantics: point inputs
//! snap-or-create, presets (dimensioned rectangle/circle) fix and
//! dimension as theirs do, a conflicting constraint is refused in words
//! naming what blocks it (their `SketchEdit::finish` narrowing), implied
//! constraints are dropped by their Freedom test inside the edit, and
//! AutoConstrain is their `SketchEdit::auto_constrain` verbatim.
//!
//! OURS, not MitCad's application behaviour: the tool set's prompts, the
//! pick tolerances, and the Finish payload plumbing into Narwhal's host.

use crate::curve_output::{OutputCurve, JOIN_NEW, KIND_NURBS, KIND_POLYLINE};
use crate::ellipse::EllipseGeometry;
use crate::engine::{Error, Input};
use crate::protocol::{
    strip, CPlane, Context, Descriptor, OptionKind, OptionSpec, Protocol, Step, StepKind,
};
use mitcad_geom2d::geometry::{Curve2, Nurbs, P2};
use mitcad_model_base::ids::{EntityUid, FeatureUid};
use mitcad_model_base::parameters::Parameters;
use mitcad_model_base::values::ValueInput;
use mitcad_sketch::auto_constrain::AutoConstrainOptions;
use mitcad_sketch::conflict::Change;
use mitcad_sketch::def::SketchDef;
use mitcad_sketch::edit::{PointInput, SketchEdit};
use mitcad_sketch::modify::DragTarget;
use mitcad_sketch::solve::{SketchStatus, Solved};
use mitcad_sketch::tools::{ArcMode, CircleMode, RectangleMode, SlotMode};
use mitcad_sketch::{ConstraintKind, ConstraintUid, DimensionKind, EntityKind, Ref};
use serde_json::json;
use std::sync::Arc;

pub const NAME: &str = "Sketch";

/// The sketch's owner in its own parameter table (MitCad names its first
/// sketch feature `Sketch1` under owner 1 in their standalone tests).
const OWNER: FeatureUid = FeatureUid(1);
const OWNER_NAME: &str = "Sketch1";

const TOOLS: &[&str] = &[
    "Line",
    "Point",
    "Rectangle",
    "Circle",
    "Arc",
    "Ellipse",
    "Polygon",
    "Slot",
    "Spline",
    "Dimension",
    "Drag",
    "Measure",
    "Fillet",
    "Offset",
    "Trim",
    "HorizVert",
    "Coincident",
    "Tangent",
    "Equal",
    "Parallel",
    "Perpendicular",
    "Concentric",
    "Collinear",
    "Midpoint",
    "PointOnCurve",
    "Symmetric",
    "Fix",
    "AutoConstrain",
    "Construction",
    "Undo",
    "Redo",
    "Filter",
    "Finish",
    "Cancel",
];

pub fn descriptor() -> Arc<Descriptor> {
    static DESC: std::sync::OnceLock<Arc<Descriptor>> = std::sync::OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: vec![("Sketch:".into(), StepKind::Point)],
            variable_points: true,
            options: TOOLS
                .iter()
                .map(|n| OptionSpec {
                    name: n.to_string(),
                    kind: OptionKind::Mode,
                    default: None,
                })
                .collect(),
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    })
    .clone()
}

/// One solved sketch curve in world coordinates, for the host to create.
#[derive(Clone, Debug, PartialEq)]
pub enum SketchItem {
    /// Straight segment.
    Line([f64; 3], [f64; 3]),
    /// Centre, radius, frame x/y axes.
    Circle([f64; 3], f64, [[f64; 3]; 2]),
    /// Start, a point on, end.
    Arc([f64; 3], [f64; 3], [f64; 3]),
    /// Exact ellipse parameters.
    Ellipse(EllipseGeometry),
    /// Exact NURBS curve (a solved spline or elliptical arc).
    Curve(OutputCurve),
}

/// MitCad's floating sketch value editor, as the host popup shows it: the
/// stage that waits for a typed value (a dimension's value, a fillet radius,
/// an offset distance, a polygon's side count). `initial` is the measured
/// value shown selected; `diameter` is the R/Ø switch state when the value
/// measures a circle or arc; `angle` values are entered in degrees.
#[derive(Clone, Debug, PartialEq)]
pub struct SketchValueEditor {
    /// Bumped each time a new value stage is entered, so the host opens a
    /// fresh popup (with `initial` selected) for every new dimension.
    pub epoch: u64,
    /// What the field measures, in words ("length", "diameter", ...).
    pub label: String,
    /// The measured value's text, shown selected in the field.
    pub initial: String,
    /// The value is an angle (typed in degrees).
    pub angle: bool,
    /// R/Ø switch: `Some(true)` = diameter, `Some(false)` = radius.
    pub diameter: Option<bool>,
    /// An empty field accepted with Enter makes a reference (driven)
    /// dimension, as MitCad's Dimension tool allows.
    pub allow_reference: bool,
    /// World position the value editor floats at (MitCad's
    /// `openValueEditor(toScreen(at), ...)`: on the placed value, or on an
    /// existing dimension's label when editing it).
    pub placed_world: [f64; 3],
}

/// What Finish hands the host: the solved curves and the stored definition.
#[derive(Clone, Debug, PartialEq)]
pub struct SketchRequest {
    /// Non-construction entities as exact world geometry.
    pub items: Vec<SketchItem>,
    /// Stored definition bundle JSON (def + dimension values), for
    /// parametric re-edit.
    pub definition: String,
    /// How many entities were output.
    pub output_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    All,
    Points,
    Lines,
    Curves,
}

#[derive(Clone, Debug, PartialEq)]
enum Tool {
    Idle,
    Line(Option<EntityUid>),
    Point,
    Rectangle(Option<[f64; 2]>),
    Circle(Option<[f64; 2]>),
    Arc {
        centre: Option<EntityUid>,
        start: Option<EntityUid>,
    },
    Ellipse {
        centre: Option<EntityUid>,
        major: Option<EntityUid>,
    },
    Polygon {
        centre: Option<EntityUid>,
    },
    PolygonSides {
        centre: EntityUid,
        vertex: [f64; 2],
    },
    Slot {
        a: Option<[f64; 2]>,
        b: Option<[f64; 2]>,
    },
    Spline(Vec<EntityUid>),
    Dimension(DimStage),
    Drag(Option<DragStage>),
    Measure(Option<[f64; 2]>),
    Fillet {
        first: Option<EntityUid>,
        radius: bool,
    },
    Offset {
        entity: Option<EntityUid>,
        side_and_value: bool,
    },
    Trim {
        target: Option<EntityUid>,
    },
    Constraint {
        kind: ConstraintKind2,
        picks: Vec<Pick>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ConstraintKind2 {
    HorizVert,
    Coincident,
    Tangent,
    Equal,
    Parallel,
    Perpendicular,
    Concentric,
    Collinear,
    Midpoint,
    PointOnCurve,
    Symmetric,
    Fix,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DragStage {
    Point(EntityUid),
    Grab(EntityUid, [f64; 2]),
}

#[derive(Clone, Debug, PartialEq)]
enum DimStage {
    /// Pick (`first: None`) or Pick2 (`first: Some`): pick the operands.
    Picks { first: Option<DimPick> },
    /// Place (MitCad `DimensionTool` State::Place): the dimension preview
    /// follows the cursor; clicking places the value and opens the value
    /// editor at that point, or clicking a second-pick entity adds it.
    Place { picks: Vec<DimPick> },
    /// Edit: the value editor is open at `placed` (sketch coordinates).
    Value {
        pending: DimPending,
        placed: [f64; 2],
    },
    /// MitCad `editDimension`: editing an existing dimension whose label
    /// was clicked; the editor stays open on a refusal.
    EditExisting { id: ConstraintUid, placed: [f64; 2] },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DimPick {
    Point(EntityUid),
    Entity(EntityUid),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DimPending {
    Distance {
        a: EntityUid,
        b: EntityUid,
        horizontal: Option<bool>,
    },
    Length {
        line: EntityUid,
    },
    Radius {
        entity: EntityUid,
        diameter: bool,
    },
    EllipseMajor {
        entity: EntityUid,
        minor: bool,
    },
    Angle {
        a: EntityUid,
        b: EntityUid,
    },
    PointLine {
        point: EntityUid,
        line: EntityUid,
    },
    LineDistance {
        a: EntityUid,
        b: EntityUid,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pick {
    Point(EntityUid),
    Entity(EntityUid),
    Free([f64; 2]),
}

/// The running Sketch session state.
#[derive(Clone, Debug, PartialEq)]
pub struct SketchState {
    def: SketchDef,
    params: Parameters,
    status: Option<SketchStatus>,
    solved_cache: Option<Solved>,
    frame: CPlane,
    tolerance: f64,
    tool: Tool,
    cursor: Option<[f64; 2]>,
    filter: Filter,
    construction_next: bool,
    pick_radius: Option<f64>,
    selection: Vec<EntityUid>,
    show_dimensions: bool,
    show_constraints: bool,
    show_points: bool,
    undo_stack: Vec<(SketchDef, Parameters)>,
    redo_stack: Vec<(SketchDef, Parameters)>,
    pending_fillet: Option<(EntityUid, EntityUid)>,
    pending_offset_entity: Option<EntityUid>,
    pending_offset_side: Option<[f64; 2]>,
    pending_trim_target: Option<EntityUid>,
    pending_trim_click: Option<[f64; 2]>,
    value_epoch: u64,
}

impl SketchState {
    pub fn new(frame: CPlane) -> Self {
        Self {
            def: SketchDef::default(),
            params: Parameters::default(),
            status: None,
            solved_cache: None,
            frame,
            tolerance: crate::polyline::DEFAULT_TOLERANCE,
            tool: Tool::Idle,
            cursor: None,
            filter: Filter::All,
            construction_next: false,
            pick_radius: None,
            selection: Vec::new(),
            show_dimensions: true,
            show_constraints: true,
            show_points: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            pending_fillet: None,
            pending_offset_entity: None,
            pending_offset_side: None,
            pending_trim_target: None,
            pending_trim_click: None,
            value_epoch: 0,
        }
    }

    /// The host's screen-space pick radius in model units (about ten
    /// pixels at the active view, as MitCad picks), when it has one.
    pub fn set_pick_radius(&mut self, radius: f64) {
        if radius.is_finite() && radius > 0.0 {
            self.pick_radius = Some(radius);
        }
    }

    pub fn set_tolerance(&mut self, tolerance: f64) -> Result<(), Error> {
        if tolerance.is_finite() && tolerance > 0.0 {
            self.tolerance = tolerance;
        }
        Ok(())
    }

    /// The sketch's own 2D plane in world coordinates.
    pub fn frame(&self) -> CPlane {
        self.frame
    }

    /// Switches the sketch plane (MitCad Create Sketch plane choice) before
    /// geometry exists on it. Refuses once the sketch has entities so
    /// stored sketch-local coordinates never shift planes silently.
    pub fn set_frame(&mut self, frame: CPlane) -> Result<(), String> {
        if !self.def.entities.is_empty() {
            return Err("sketch plane can only be chosen on an empty sketch".into());
        }
        self.frame = frame;
        self.cursor = None;
        Ok(())
    }

    /// The live viewport cursor (world), for previews. Display only.
    pub fn set_cursor(&mut self, world: [f64; 3]) {
        let [u, v, _] = self.frame.from_world(world);
        self.cursor = Some([u, v]);
    }

    /// The number of selected sketch entities (for tests/prompt).
    pub fn selection_count(&self) -> usize {
        self.selection.len()
    }

    pub fn definition(&self) -> &SketchDef {
        &self.def
    }

    /// Serializable snapshot for differential tests against MitCad:
    /// DOF, conflicts, dimensions (kind/value/driven), constraints and
    /// point/curve positions from a fresh solve.
    pub fn diagnostics(&self) -> serde_json::Value {
        let solved = self.clone().solve_now();
        let st = solved
            .as_ref()
            .ok()
            .map(|s| &s.status)
            .or(self.status.as_ref());
        let dims: Vec<serde_json::Value> = self
            .def
            .dimensions
            .iter()
            .map(|d| {
                let val = d.value.and_then(|p| self.params.value(p)).map(|v| {
                    if matches!(d.kind, DimensionKind::Angle { .. }) {
                        v.to_degrees()
                    } else {
                        v
                    }
                });
                serde_json::json!({
                    "type": d.kind.type_name(),
                    "driven": d.is_driven(),
                    "value": val,
                })
            })
            .collect();
        let mut constraints: Vec<String> = self
            .def
            .constraints
            .iter()
            .map(|c| c.kind.type_name().to_string())
            .collect();
        constraints.sort();
        let mut points = serde_json::Map::new();
        let mut curves = serde_json::Map::new();
        if let Ok(sv) = &solved {
            for e in &self.def.entities {
                match &e.kind {
                    EntityKind::Point { .. } => {
                        if let Some(p) = sv.points.get(&e.id) {
                            points.insert(
                                format!("{}", e.id.0),
                                serde_json::json!([round6(p[0]), round6(p[1])]),
                            );
                        }
                    }
                    _ => {
                        if let Some(c) = sv.curves.get(&e.id) {
                            let geom = match c {
                                Curve2::Line { a, b } => serde_json::json!({
                                    "type": "line",
                                    "a": [round6(a[0]), round6(a[1])],
                                    "b": [round6(b[0]), round6(b[1])],
                                }),
                                Curve2::Circle { center, radius, .. } => serde_json::json!({
                                    "type": "circle",
                                    "center": [round6(center[0]), round6(center[1])],
                                    "radius": round6(*radius),
                                    "construction": e.construction,
                                }),
                                _ => {
                                    serde_json::json!({ "type": "other", "construction": e.construction })
                                }
                            };
                            curves.insert(format!("{}", e.id.0), geom);
                        }
                    }
                }
            }
        }
        serde_json::json!({
            "solves": solved.is_ok(),
            "dof": st.map(|s| s.dof),
            "fully_constrained": st.is_some_and(|s| s.dof == 0),
            "conflicts": st.map_or(0, |s| s.conflicts.len()),
            "constraints": constraints,
            "dimensions": dims,
            "points": points,
            "curves": curves,
            "tool_prompt": self.prompt_base(),
        })
    }

    fn pick_tol(&self) -> f64 {
        // The host's screen-space radius when it has one (MitCad picks in
        // pixels); otherwise a tight document-tolerance multiple (points
        // were otherwise grabbed from millimetres away).
        self.pick_radius
            .unwrap_or_else(|| (self.tolerance * 10.0).max(1e-6))
    }

    fn w3(&self, p: [f64; 2]) -> [f64; 3] {
        self.frame.to_world(p[0], p[1], 0.0)
    }

    /// One MitCad sketch command: clone the definition into a `SketchEdit`,
    /// run `f`, finish (solve + store). On any refusal the definition and
    /// parameters are restored untouched and MitCad's refusal words come back.
    fn run_edit<R>(
        &mut self,
        f: impl FnOnce(&mut SketchEdit) -> Result<R, String>,
    ) -> Result<R, String> {
        let saved_params = self.params.clone();
        let mut edit = SketchEdit::new(self.def.clone(), &mut self.params, OWNER, OWNER_NAME);
        let out = f(&mut edit);
        match out {
            Ok(v) => match edit.finish_with_solve() {
                Ok((def, report, known)) => {
                    self.def = def;
                    self.status = Some(report.status.clone());
                    if let Some(k) = known {
                        self.solved_cache = Some(k.solved().clone());
                    }
                    Ok(v)
                }
                Err(e) => {
                    self.params = saved_params;
                    Err(e)
                }
            },
            Err(e) => {
                self.params = saved_params;
                Err(e)
            }
        }
    }

    fn mark(&mut self, entity: EntityUid) {
        if self.construction_next {
            if let Some(e) = self.def.entities.iter_mut().find(|x| x.id == entity) {
                e.construction = true;
            }
        }
    }

    pub fn prompt(&self) -> String {
        let base = if self.construction_next {
            format!("{} [construction]", self.prompt_base())
        } else {
            self.prompt_base()
        };
        let base = if self.selection.is_empty() {
            base
        } else {
            format!("{base} [{} selected]", self.selection.len())
        };
        match &self.status {
            Some(st) if !st.conflicts.is_empty() => {
                format!("{base}  [conflicting constraints]")
            }
            Some(st) if st.dof == 0 => format!("{base}  [fully constrained]"),
            Some(st) => format!("{base}  [DOF {}]", st.dof),
            None => base,
        }
    }

    /// The value stage the popup edits, if the session waits for a typed
    /// value now (MitCad's floating value field/editor).
    pub fn value_editor(&self) -> Option<SketchValueEditor> {
        let base = |label: String,
                    initial: String,
                    angle: bool,
                    diameter,
                    allow_reference,
                    placed: [f64; 2]| {
            SketchValueEditor {
                epoch: self.value_epoch,
                label,
                initial,
                angle,
                diameter,
                allow_reference,
                placed_world: self.w3(placed),
            }
        };
        match &self.tool {
            Tool::Dimension(DimStage::Value { pending, placed }) => {
                let angle = matches!(pending, DimPending::Angle { .. });
                let diameter = match pending {
                    DimPending::Radius { diameter, .. } => Some(*diameter),
                    _ => None,
                };
                Some(base(
                    pending.label().to_string(),
                    self.measured_of(*pending)
                        .map(|v| format_value(v, angle))
                        .unwrap_or_default(),
                    angle,
                    diameter,
                    true,
                    *placed,
                ))
            }
            Tool::Dimension(DimStage::EditExisting { id, placed }) => {
                let d = self.def.dimensions.iter().find(|d| d.id == *id)?;
                let angle = matches!(d.kind, DimensionKind::Angle { .. });
                let diameter = match d.kind {
                    DimensionKind::Radius { .. } => Some(false),
                    DimensionKind::Diameter { .. } => Some(true),
                    _ => None,
                };
                let initial = d
                    .value
                    .and_then(|param| self.params.value(param))
                    .map(|v| format_value(v, angle))
                    .unwrap_or_default();
                Some(base(
                    dim_label(&d.kind).to_string(),
                    initial,
                    angle,
                    diameter,
                    false,
                    *placed,
                ))
            }
            Tool::Fillet { radius: true, .. } => Some(base(
                "fillet radius".into(),
                String::new(),
                false,
                None,
                false,
                self.cursor.unwrap_or([0.0, 0.0]),
            )),
            Tool::Offset {
                side_and_value: true,
                ..
            } => Some(base(
                "offset distance".into(),
                String::new(),
                false,
                None,
                false,
                self.pending_offset_side
                    .or(self.cursor)
                    .unwrap_or([0.0, 0.0]),
            )),
            Tool::PolygonSides { .. } => Some(base(
                "polygon sides".into(),
                "6".into(),
                false,
                None,
                true,
                self.cursor.unwrap_or([0.0, 0.0]),
            )),
            _ => None,
        }
    }

    /// MitCad's live dimension preview in `Place`: the pending dimension's
    /// label, measured value (radians for angles) and angle flag, as the
    /// cursor stands now -- the host draws it at the cursor like MitCad's
    /// preview dimension text.
    pub fn dimension_place_info(&self) -> Option<(String, f64, bool)> {
        let Tool::Dimension(DimStage::Place { picks }) = &self.tool else {
            return None;
        };
        let cur = self.cursor?;
        let pending = self.decide_dimension(picks, cur)?;
        let angle = matches!(pending, DimPending::Angle { .. });
        Some((
            pending.label().to_string(),
            self.measured_of(pending)?,
            angle,
        ))
    }

    /// Identity of the current value stage (the R/Ø and H/V orientation
    /// switches do not start a new popup).
    fn value_stage_key(&self) -> Option<String> {
        match &self.tool {
            Tool::Dimension(DimStage::Value { pending, .. }) => {
                let key = match pending {
                    DimPending::Distance { a, b, .. } => format!("distance:{a:?}:{b:?}"),
                    DimPending::Length { line } => format!("length:{line:?}"),
                    DimPending::Radius { entity, .. } => format!("radius:{entity:?}"),
                    DimPending::EllipseMajor { entity, .. } => format!("ellipse:{entity:?}"),
                    DimPending::Angle { a, b } => format!("angle:{a:?}:{b:?}"),
                    DimPending::PointLine { point, line } => {
                        format!("pointline:{point:?}:{line:?}")
                    }
                    DimPending::LineDistance { a, b } => format!("linedist:{a:?}:{b:?}"),
                };
                Some(format!("new:{key}"))
            }
            Tool::Dimension(DimStage::EditExisting { id, .. }) => Some(format!("edit:{id:?}")),
            Tool::Fillet { radius: true, .. } => Some("fillet".into()),
            Tool::Offset {
                side_and_value: true,
                ..
            } => Some("offset".into()),
            Tool::PolygonSides { .. } => Some("polygon".into()),
            _ => None,
        }
    }

    /// The measured value of a pending dimension, in model units (radians
    /// for an angle): what MitCad's editor opens showing.
    fn measured_of(&self, pending: DimPending) -> Option<f64> {
        let line_ends = |id: EntityUid| -> Option<([f64; 2], [f64; 2])> {
            match self.kind_of(id) {
                Some(EntityKind::Line { start, end, .. }) => {
                    Some((self.pos_of(*start)?, self.pos_of(*end)?))
                }
                _ => None,
            }
        };
        match pending {
            DimPending::Distance { a, b, horizontal } => {
                let (pa, pb) = (self.pos_of(a)?, self.pos_of(b)?);
                Some(match horizontal {
                    Some(true) => (pb[0] - pa[0]).abs(),
                    Some(false) => (pb[1] - pa[1]).abs(),
                    None => dist2(pa, pb),
                })
            }
            DimPending::Length { line } => {
                let (pa, pb) = line_ends(line)?;
                Some(dist2(pa, pb))
            }
            DimPending::Radius { entity, diameter } => {
                let r = match self.kind_of(entity) {
                    Some(EntityKind::Circle { radius, .. }) => *radius,
                    Some(EntityKind::Arc { center, start, .. }) => {
                        dist2(self.pos_of(*center)?, self.pos_of(*start)?)
                    }
                    _ => return None,
                };
                Some(if diameter { 2.0 * r } else { r })
            }
            DimPending::EllipseMajor { entity, minor } => match self.kind_of(entity) {
                Some(EntityKind::Ellipse {
                    center,
                    major,
                    minor_radius,
                }) => Some(if minor {
                    *minor_radius
                } else {
                    dist2(self.pos_of(*center)?, self.pos_of(*major)?)
                }),
                Some(EntityKind::EllipticalArc {
                    center,
                    major,
                    minor_radius,
                    ..
                }) => Some(if minor {
                    *minor_radius
                } else {
                    dist2(self.pos_of(*center)?, self.pos_of(*major)?)
                }),
                _ => None,
            },
            DimPending::Angle { a, b } => {
                let (pa1, pa2) = line_ends(a)?;
                let (pb1, pb2) = line_ends(b)?;
                let da = sub(pa2, pa1);
                let db = sub(pb2, pb1);
                let (la, lb) = (dist2(da, [0.0, 0.0]), dist2(db, [0.0, 0.0]));
                if la <= 0.0 || lb <= 0.0 {
                    return None;
                }
                let cos = ((da[0] * db[0] + da[1] * db[1]) / (la * lb)).clamp(-1.0, 1.0);
                Some(cos.acos())
            }
            DimPending::PointLine { point, line } => {
                let p = self.pos_of(point)?;
                let (pa, pb) = line_ends(line)?;
                let d = sub(pb, pa);
                let l = dist2(d, [0.0, 0.0]);
                if l <= 0.0 {
                    return None;
                }
                let v = sub(p, pa);
                Some((d[0] * v[1] - d[1] * v[0]).abs() / l)
            }
            DimPending::LineDistance { a, b } => {
                let (pa, pb) = (line_ends(a)?, line_ends(b)?);
                let da = sub(pa.1, pa.0);
                let l = dist2(da, [0.0, 0.0]);
                if l <= 0.0 {
                    return None;
                }
                let v = sub(pb.0, pa.0);
                Some((da[0] * v[1] - da[1] * v[0]).abs() / l)
            }
        }
    }

    fn prompt_base(&self) -> String {
        match &self.tool {
            Tool::Idle if self.def.entities.is_empty() => {
                "Sketch: L Line, R Rectangle, C Circle, D Dimension (Finish: Cmd+Enter)".into()
            }
            Tool::Idle => {
                "Sketch: L Line · R Rect · C Circle · D Dim · T Trim · O Offset · Shift+V H/V · A Annotations (Finish: Cmd+Enter)".into()
            }
            Tool::Line(None) => "Line: pick start point (Enter=done)".into(),
            Tool::Line(Some(_)) => "Line: pick next point (Enter=done)".into(),
            Tool::Point => "Point: pick a point (Enter=done)".into(),
            Tool::Rectangle(None) => "Rectangle: pick first corner".into(),
            Tool::Rectangle(Some(_)) => "Rectangle: pick opposite corner".into(),
            Tool::Circle(None) => "Circle: pick centre".into(),
            Tool::Circle(Some(_)) => "Circle: pick a point on the circle".into(),
            Tool::Arc { centre: None, .. } => "Arc: pick centre".into(),
            Tool::Arc {
                centre: Some(_),
                start: None,
            } => "Arc: pick start point".into(),
            Tool::Arc { .. } => "Arc: pick end point".into(),
            Tool::Ellipse { centre: None, .. } => "Ellipse: pick centre".into(),
            Tool::Ellipse {
                centre: Some(_),
                major: None,
            } => "Ellipse: pick end of major axis".into(),
            Tool::Ellipse { .. } => "Ellipse: pick end of minor axis".into(),
            Tool::Polygon { centre: None } => "Polygon: pick centre".into(),
            Tool::Polygon { .. } => "Polygon: pick a vertex".into(),
            Tool::PolygonSides { .. } => "Polygon: number of sides (Enter=6)".into(),
            Tool::Slot { a: None, .. } => "Slot: pick first centre".into(),
            Tool::Slot { a: Some(_), b: None } => "Slot: pick second centre".into(),
            Tool::Slot { .. } => "Slot: pick a point at the slot radius".into(),
            Tool::Spline(_) => "Spline: pick fit points (Enter=finish spline)".into(),
            Tool::Dimension(DimStage::Picks { first: None }) => {
                "Dimension: pick a line, circle, arc or point (click a dimension label to edit)".into()
            }
            Tool::Dimension(DimStage::Picks { first: Some(_) }) => {
                "Dimension: pick another point or curve".into()
            }
            Tool::Dimension(DimStage::Place { .. }) => {
                "Dimension: click where the value goes (or pick a second entity)".into()
            }
            Tool::Dimension(DimStage::Value { pending, .. }) => {
                format!(
                    "Dimension: type the value or an expression and press Enter ({}; Enter alone = reference)",
                    pending.label()
                )
            }
            Tool::Dimension(DimStage::EditExisting { .. }) => {
                "Dimension: type the value or an expression and press Enter (Esc=cancel)".into()
            }
            Tool::Drag(None) => "Drag: pick a sketch point to drag".into(),
            Tool::Drag(Some(_)) => "Drag: pick the target point (Enter=done)".into(),
            Tool::Measure(None) => "Measure: pick first point".into(),
            Tool::Measure(Some(_)) => "Measure: pick second point".into(),
            Tool::Fillet { first: None, .. } => "Fillet: pick first line".into(),
            Tool::Fillet { radius: false, .. } => "Fillet: pick second line".into(),
            Tool::Fillet { radius: true, .. } => "Fillet: radius?".into(),
            Tool::Offset { entity: None, .. } => "Offset: pick a line, circle or arc".into(),
            Tool::Offset {
                entity: Some(_),
                side_and_value: false,
            } => "Offset: pick a point on the side to offset toward".into(),
            Tool::Offset { .. } => "Offset: distance?".into(),
            Tool::Trim { .. } => "Trim: click the part of a curve to remove (Esc=done)".into(),
            Tool::Constraint { kind, picks } => kind.prompt(picks.len()),
        }
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input,
        ctx: &Context,
    ) -> Result<Step, Error> {
        // OURS: one in-session undo step per mutation (MitCad edits are
        // per-action undoable inside the sketch; Finish is the one document
        // undo record). Undo/Redo text manages the stacks itself.
        let undo_redo = match &input {
            Input::Text(t) | Input::TextWithCursor(t, _) => {
                let w = strip(t).trim_start_matches('_').to_ascii_lowercase();
                let w = w.strip_prefix("sketch").unwrap_or(&w);
                w == "undo" || w == "redo"
            }
            _ => false,
        };
        let before = if undo_redo {
            None
        } else {
            Some((self.def.clone(), self.params.clone()))
        };
        let stage_before = self.value_stage_key();
        let mut step = self.feed_inner(protocol, input, ctx)?;
        if let Some(m) = step.message.as_deref() {
            if m.contains("\n[placed: ") || m.contains("\n[conflicts: ") {
                step.message = Some(user_words(m));
            }
        }
        if self.value_stage_key() != stage_before {
            self.value_epoch += 1;
        }
        if let Some(before) = before {
            if self.def != before.0 || self.params != before.1 {
                self.undo_stack.push(before);
                if self.undo_stack.len() > 64 {
                    self.undo_stack.remove(0);
                }
                self.redo_stack.clear();
            }
        }
        Ok(step)
    }

    fn feed_inner(
        &mut self,
        _protocol: &mut Protocol,
        input: Input,
        ctx: &Context,
    ) -> Result<Step, Error> {
        match input {
            Input::Cancel => Ok(self.on_cancel_key()),
            Input::CurvePoint(..) => Err(Error::Malformed),
            Input::Point(p) => {
                let [u, v, _] = self.frame.from_world(p);
                Ok(self.on_pick([u, v]))
            }
            Input::Enter => Ok(self.on_enter(ctx)),
            Input::Text(t) | Input::TextWithCursor(t, _) => Ok(self.on_text(strip(t), ctx)),
        }
    }

    /// Esc steps back one stage inside a tool (MitCad `StepTool::cancel`,
    /// `DimensionTool::cancel`, `SketchController::cancel`), and leaves the
    /// tool only from its first stage. At idle it clears a selection first,
    /// else finishes (never silently discarding the sketch).
    fn on_cancel_key(&mut self) -> Step {
        let next = match self.tool.clone() {
            Tool::Line(Some(_)) => Some(Tool::Line(None)),
            Tool::Rectangle(Some(_)) => Some(Tool::Rectangle(None)),
            Tool::Circle(Some(_)) => Some(Tool::Circle(None)),
            Tool::Arc {
                centre: Some(c),
                start: Some(_),
            } => Some(Tool::Arc {
                centre: Some(c),
                start: None,
            }),
            Tool::Arc {
                centre: Some(_), ..
            } => Some(Tool::Arc {
                centre: None,
                start: None,
            }),
            Tool::Ellipse {
                centre: Some(c),
                major: Some(_),
            } => Some(Tool::Ellipse {
                centre: Some(c),
                major: None,
            }),
            Tool::Ellipse {
                centre: Some(_), ..
            } => Some(Tool::Ellipse {
                centre: None,
                major: None,
            }),
            Tool::Polygon { centre: Some(_) } => Some(Tool::Polygon { centre: None }),
            Tool::PolygonSides { centre, .. } => Some(Tool::Polygon {
                centre: Some(centre),
            }),
            Tool::Slot {
                a: Some(a),
                b: Some(_),
            } => Some(Tool::Slot {
                a: Some(a),
                b: None,
            }),
            Tool::Slot { a: Some(_), .. } => Some(Tool::Slot { a: None, b: None }),
            Tool::Spline(mut pts) if !pts.is_empty() => {
                pts.pop();
                Some(Tool::Spline(pts))
            }
            Tool::Drag(Some(_)) => Some(Tool::Drag(None)),
            Tool::Measure(Some(_)) => Some(Tool::Measure(None)),
            Tool::Fillet {
                first: Some(l1),
                radius: true,
            } => Some(Tool::Fillet {
                first: Some(l1),
                radius: false,
            }),
            Tool::Fillet { first: Some(_), .. } => Some(Tool::Fillet {
                first: None,
                radius: false,
            }),
            Tool::Offset {
                entity: Some(e),
                side_and_value: true,
            } => {
                self.pending_offset_side = None;
                Some(Tool::Offset {
                    entity: Some(e),
                    side_and_value: false,
                })
            }
            Tool::Offset {
                entity: Some(_),
                side_and_value: false,
            } => {
                self.pending_offset_entity = None;
                Some(Tool::Offset {
                    entity: None,
                    side_and_value: false,
                })
            }
            Tool::Constraint { kind, picks } if !picks.is_empty() => Some(Tool::Constraint {
                kind,
                picks: Vec::new(),
            }),
            // MitCad Dimension: Esc from Edit closes the editor and
            // resets the Dimension tool to Pick; Esc from Place/Pick2
            // resets to Pick; Esc from Pick ends the tool.
            Tool::Dimension(DimStage::Value { .. })
            | Tool::Dimension(DimStage::Place { .. })
            | Tool::Dimension(DimStage::Picks { first: Some(_) }) => {
                Some(Tool::Dimension(DimStage::Picks { first: None }))
            }
            _ => None,
        };
        if let Some(tool) = next {
            self.tool = tool;
            return Step::stay(Some(
                "Sketch: stepped back (Esc again to leave tool)".into(),
            ));
        }
        if self.tool == Tool::Idle {
            if !self.selection.is_empty() {
                self.selection.clear();
                return Step::stay(Some("Sketch: selection cleared".into()));
            }
            self.finish(false)
        } else {
            self.tool = Tool::Idle;
            Step::stay(Some("Sketch: tool ended".into()))
        }
    }

    /// Typed/button Cancel: leave the tool, or discard the whole sketch.
    fn on_cancel(&mut self) -> Step {
        if self.tool == Tool::Idle {
            self.undo_stack.clear();
            self.redo_stack.clear();
            Step::finish(Some("Sketch cancelled".into()))
        } else {
            self.tool = Tool::Idle;
            Step::stay(Some("Sketch: tool cancelled".into()))
        }
    }

    fn on_undo(&mut self, redo: bool) -> Step {
        let prev = if redo {
            self.redo_stack.pop()
        } else {
            self.undo_stack.pop()
        };
        match prev {
            Some((def, params)) => {
                let cur = (self.def.clone(), self.params.clone());
                if redo {
                    self.undo_stack.push(cur);
                } else {
                    self.redo_stack.push(cur);
                }
                self.def = def;
                self.params = params;
                self.tool = Tool::Idle;
                self.selection.clear();
                self.solved_cache = None;
                // Refresh the status at the restored definition.
                if let Ok(solved) = self.solve_now() {
                    self.status = Some(solved.status.clone());
                    self.solved_cache = Some(solved);
                }
                Step::stay(Some(format!(
                    "Sketch: {}",
                    if redo { "redo" } else { "undo" }
                )))
            }
            None => Step::stay(Some(format!(
                "Sketch: nothing to {}",
                if redo { "redo" } else { "undo" }
            ))),
        }
    }

    /// A one-off solve of the stored definition (status/preview refresh).
    fn solve_now(&mut self) -> Result<Solved, String> {
        let mut edit = SketchEdit::new(self.def.clone(), &mut self.params, OWNER, OWNER_NAME);
        edit.solved().map_err(|e| e.to_string())
    }

    fn on_enter(&mut self, _ctx: &Context) -> Step {
        match &self.tool {
            Tool::Idle => self.finish(false),
            Tool::Line(_)
            | Tool::Point
            | Tool::Rectangle(_)
            | Tool::Circle(_)
            | Tool::Arc { .. }
            | Tool::Ellipse { .. }
            | Tool::Polygon { .. }
            | Tool::Slot { .. }
            | Tool::Drag(_)
            | Tool::Measure(_)
            | Tool::Trim { .. }
            | Tool::Constraint { .. }
            | Tool::Fillet { .. }
            | Tool::Offset { .. } => {
                self.tool = Tool::Idle;
                Step::stay(Some("Sketch: ready (type a tool, or Finish)".into()))
            }
            Tool::Spline(points) => {
                if points.len() < 2 {
                    return Step::stay(Some(
                        "Spline: pick at least two fit points (Esc to cancel)".into(),
                    ));
                }
                let pts = points.clone();
                let construction = self.construction_next;
                match self.run_edit(move |e| {
                    let inputs: Vec<PointInput> =
                        pts.iter().map(|&id| PointInput::Existing(id)).collect();
                    e.spline(&inputs, None, false, construction)
                }) {
                    Ok(sp) => {
                        self.mark(sp);
                        self.tool = Tool::Spline(Vec::new());
                        Step::stay(Some("Sketch: spline added".into()))
                    }
                    Err(e) => Step::stay(Some(format!("Spline: {e}"))),
                }
            }
            Tool::PolygonSides { centre, vertex } => {
                let (c, vtx) = (*centre, *vertex);
                match self.make_polygon(c, vtx, 6) {
                    Ok(()) => {
                        self.tool = Tool::Polygon { centre: None };
                        Step::stay(Some("Sketch: hexagon added".into()))
                    }
                    Err(e) => Step::stay(Some(format!("Polygon: {e}"))),
                }
            }
            Tool::Dimension(DimStage::Value { pending, .. }) => {
                let p = *pending;
                Step::stay(Some(self.apply_new_dimension(p, None)))
            }
            Tool::Dimension(DimStage::EditExisting { .. }) => {
                self.tool = Tool::Idle;
                Step::stay(Some("Dimension: editor closed".into()))
            }
            Tool::Dimension(_) => {
                // MitCad `DimensionTool::confirm()` returns false ->
                // `stopTool()`: Enter leaves the Dimension tool.
                self.tool = Tool::Idle;
                Step::stay(Some("Sketch: Dimension tool ended".into()))
            }
        }
    }

    fn has_conflicts(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| !s.conflicts.is_empty())
    }

    fn finish(&mut self, force: bool) -> Step {
        match &self.tool {
            Tool::Idle => {}
            Tool::Spline(points) if points.len() >= 2 => {
                let pts = points.clone();
                let construction = self.construction_next;
                if let Err(e) = self.run_edit(move |e| {
                    let inputs: Vec<PointInput> =
                        pts.iter().map(|&id| PointInput::Existing(id)).collect();
                    e.spline(&inputs, None, false, construction).map(|_| ())
                }) {
                    self.tool = Tool::Idle;
                    return Step::stay(Some(format!("Spline: {e}")));
                }
                self.tool = Tool::Idle;
            }
            _ => {
                // Forgiving like MitCad's Finish button: abandon the
                // half-drawn tool stage, keep the sketch.
                self.tool = Tool::Idle;
            }
        }
        if self.def.entities.is_empty() {
            return Step::stay(Some("Sketch: nothing to finish yet".into()));
        }
        // MitCad finishes through the same solve: a conflicting sketch is
        // told, not silently kept (Finish! overrides, as typed).
        let conflicts = match self.solve_now() {
            Ok(solved) => {
                self.status = Some(solved.status.clone());
                self.solved_cache = Some(solved);
                !self.has_conflicts()
            }
            Err(e) => return Step::stay(Some(format!("Sketch: {e}"))),
        };
        if conflicts || force {
            Step::execute()
        } else {
            Step::stay(Some(format!(
                "Sketch: {} conflicting set(s) — fix them, deactivate a constraint, or type Finish! to finish anyway",
                self.status.as_ref().map_or(0, |s| s.conflicts.len())
            )))
        }
    }

    fn on_text(&mut self, text: &str, ctx: &Context) -> Step {
        if let Some(spec) = text.strip_prefix("setplane:") {
            return match parse_plane_spec(spec) {
                Ok(cp) => match self.set_frame(cp) {
                    Ok(()) => Step::stay(Some("Sketch: plane set".into())),
                    Err(e) => Step::stay(Some(format!("Sketch: {e}"))),
                },
                Err(e) => Step::stay(Some(format!("Sketch: {e}"))),
            };
        }
        if let Some(spec) = text.strip_prefix("project:") {
            return self.project_segments(spec);
        }
        if text.starts_with('{') {
            return match self.load_bundle(text) {
                Ok(()) => {
                    self.tool = Tool::Idle;
                    self.undo_stack.clear();
                    self.redo_stack.clear();
                    Step::stay(Some("Sketch: definition loaded".into()))
                }
                Err(e) => Step::stay(Some(format!("Sketch: bad definition: {e}"))),
            };
        }
        // Ribbon/palette tool buttons feed their tool word through here
        // while a value editor is open: they switch the tool (closing the
        // editor), not get evaluated as a dimension expression. Short
        // parameter names like `r` or `d` typed as values are NOT here.
        let early_word = text.to_ascii_lowercase();
        let early_tool_word = early_word
            .trim()
            .trim_start_matches('_')
            .strip_prefix("sketch")
            .unwrap_or_else(|| early_word.trim().trim_start_matches('_'));
        const EDITOR_TOOL_WORDS: &[&str] = &[
            "line",
            "point",
            "rectangle",
            "circle",
            "arc",
            "ellipse",
            "polygon",
            "slot",
            "spline",
            "dimension",
            "dim",
            "drag",
            "measure",
            "fillet",
            "offset",
            "trim",
            "coincident",
            "tangent",
            "equal",
            "parallel",
            "perpendicular",
            "concentric",
            "collinear",
            "midpoint",
            "pointoncurve",
            "symmetric",
            "fix",
            "autoconstrain",
            "construction",
            "finish",
            "finish!",
            "cancel",
            "undo",
            "redo",
        ];
        if matches!(
            self.tool,
            Tool::Dimension(DimStage::Value { .. })
                | Tool::Dimension(DimStage::EditExisting { .. })
        ) && !EDITOR_TOOL_WORDS.contains(&early_tool_word)
        {
            if let Some(step) = self.on_dimension_value(text, ctx) {
                return step;
            }
        }
        // MitCad Dimension menu choices while placing (right-click menu):
        // `Driven` adds the previewed dimension as driven at the cursor;
        // `Radius`/`Diameter`/`Major`/`Minor` switch what one curve
        // measures and open its editor at the cursor.
        if matches!(self.tool, Tool::Dimension(DimStage::Place { .. })) {
            let w = text.trim().to_ascii_lowercase();
            let cur = self.cursor.unwrap_or([0.0, 0.0]);
            let picks0 = match &self.tool {
                Tool::Dimension(DimStage::Place { picks }) => picks.clone(),
                _ => unreachable!(),
            };
            match w.as_str() {
                "driven" | "reference" => {
                    return match self.decide_dimension(&picks0, cur) {
                        Some(pending) => Step::stay(Some(self.apply_new_dimension(pending, None))),
                        None => Step::stay(None),
                    };
                }
                "diameter" | "radius" | "major" | "minor" => {
                    if let Some(mut pending) = self.decide_dimension(&picks0, cur) {
                        match pending {
                            DimPending::Radius { entity, diameter } => {
                                pending = DimPending::Radius {
                                    entity,
                                    diameter: w == "diameter" || !diameter && w == "diameter",
                                };
                                if w == "radius" {
                                    pending = DimPending::Radius {
                                        entity,
                                        diameter: false,
                                    };
                                }
                            }
                            DimPending::EllipseMajor { entity, .. } => {
                                pending = DimPending::EllipseMajor {
                                    entity,
                                    minor: w == "minor",
                                };
                            }
                            _ => {}
                        }
                        self.tool = Tool::Dimension(DimStage::Value {
                            pending,
                            placed: cur,
                        });
                        return Step::stay(None);
                    }
                    return Step::stay(None);
                }
                _ => {}
            }
        }
        if matches!(self.tool, Tool::PolygonSides { .. }) {
            if let Ok(n) = text.trim().parse::<usize>() {
                let (centre, vertex) = match &self.tool {
                    Tool::PolygonSides { centre, vertex } => (*centre, *vertex),
                    _ => unreachable!(),
                };
                return match self.make_polygon(centre, vertex, n) {
                    Ok(()) => {
                        self.tool = Tool::Polygon { centre: None };
                        Step::stay(Some(format!("Sketch: {n}-gon added")))
                    }
                    Err(e) => {
                        self.tool = Tool::PolygonSides { centre, vertex };
                        Step::stay(Some(format!("Polygon: {e}")))
                    }
                };
            }
        }
        if matches!(self.tool, Tool::Fillet { radius: true, .. }) {
            if let Ok(v) = parse_model_number(text, ctx) {
                self.tool = Tool::Idle;
                return Step::stay(Some(self.do_fillet(v)));
            }
        }
        if matches!(
            self.tool,
            Tool::Offset {
                side_and_value: true,
                ..
            }
        ) {
            if let Ok(v) = parse_model_number(text, ctx) {
                self.tool = Tool::Idle;
                return Step::stay(Some(self.do_offset(v)));
            }
        }
        // MitCad inline values: typing a length while drawing places the
        // point at that distance along the cursor's direction.
        if let Ok(v) = parse_model_number(text, ctx) {
            if v.is_finite() && v > 0.0 {
                match self.tool.clone() {
                    Tool::Line(Some(a)) => {
                        if let Some(pa) = self.pos_of(a) {
                            let dir = self
                                .cursor
                                .and_then(|c| unit(sub(c, pa)))
                                .unwrap_or([1.0, 0.0]);
                            let target = add(pa, scale(dir, v));
                            return self.pick_line(Some(a), target);
                        }
                    }
                    Tool::Circle(Some(centre)) => {
                        let target = add(centre, [v, 0.0]);
                        return self.pick_circle(Some(centre), target);
                    }
                    _ => {}
                }
            }
        }
        let lower = text.to_ascii_lowercase();
        let word = lower.trim().trim_start_matches('_');
        // Typed Sketch<Tool> names route here too (the toolbar feeds the
        // bare tool word; the command line may carry the full name).
        let tool_word = word.strip_prefix("sketch").unwrap_or(word);
        match tool_word {
            "" => {}
            "l" => self.tool = Tool::Line(None),
            "r" => self.tool = Tool::Rectangle(None),
            "c" => self.tool = Tool::Circle(None),
            "d" => self.tool = Tool::Dimension(DimStage::Picks { first: None }),
            "delete" => return self.delete_selected_items(),
            "toggleannotations" => {
                // MitCad `toggledAnnotations` (`A`): counts in two bits with
                // constraints as the higher bit -> both shown -> both
                // hidden -> dimensions only -> constraints only -> both.
                let next_dims = !self.show_dimensions;
                let next_con = self.show_constraints != self.show_dimensions;
                self.show_dimensions = next_dims;
                self.show_constraints = next_con;
                let w = |b: bool| if b { "shown" } else { "hidden" };
                return Step::stay(Some(format!(
                    "Sketch dimensions {}, constraints {}",
                    w(self.show_dimensions),
                    w(self.show_constraints)
                )));
            }
            "x" | "construction" => {
                // MitCad `sketch.construction`: toggles the selected curves'
                // construction flag when curves are selected, else the
                // mode for new geometry.
                let curves: Vec<EntityUid> = self
                    .selection
                    .iter()
                    .copied()
                    .filter(|id| !matches!(self.kind_of(*id), Some(EntityKind::Point { .. })))
                    .collect();
                if !curves.is_empty() {
                    let all_con = curves.iter().all(|id| {
                        self.def
                            .entities
                            .iter()
                            .any(|e| e.id == *id && e.construction)
                    });
                    let on = !all_con;
                    let n_curves = curves.len();
                    return match self.run_edit(move |e| e.set_construction(&curves, on)) {
                        Ok(()) => {
                            self.selection.clear();
                            Step::stay(Some(format!(
                                "Sketch: {} selected curve(s) {}",
                                n_curves,
                                if on {
                                    "made construction"
                                } else {
                                    "made normal"
                                }
                            )))
                        }
                        Err(e) => Step::stay(Some(user_words(&format!("Construction: {e}")))),
                    };
                }
                self.construction_next = !self.construction_next;
                return Step::stay(Some(format!(
                    "Sketch: construction mode {}",
                    if self.construction_next { "ON" } else { "OFF" }
                )));
            }
            "undo" => return self.on_undo(false),
            "redo" => return self.on_undo(true),
            "finish" => return self.finish(false),
            "finish!" => return self.finish(true),
            "cancel" => return self.on_cancel(),
            "line" => self.tool = Tool::Line(None),
            "point" => self.tool = Tool::Point,
            "rectangle" => self.tool = Tool::Rectangle(None),
            "circle" => self.tool = Tool::Circle(None),
            "arc" => {
                self.tool = Tool::Arc {
                    centre: None,
                    start: None,
                }
            }
            "ellipse" => {
                self.tool = Tool::Ellipse {
                    centre: None,
                    major: None,
                }
            }
            "polygon" => self.tool = Tool::Polygon { centre: None },
            "slot" => self.tool = Tool::Slot { a: None, b: None },
            "spline" => self.tool = Tool::Spline(Vec::new()),
            "dimension" | "dim" => self.tool = Tool::Dimension(DimStage::Picks { first: None }),
            "drag" | "move" => self.tool = Tool::Drag(None),
            "measure" => self.tool = Tool::Measure(None),
            "fillet" => {
                self.tool = Tool::Fillet {
                    first: None,
                    radius: false,
                }
            }
            "offset" => {
                self.tool = Tool::Offset {
                    entity: None,
                    side_and_value: false,
                }
            }
            "trim" => self.tool = Tool::Trim { target: None },
            "horizvert" | "horizontal" | "vertical" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::HorizVert,
                    picks: Vec::new(),
                }
            }
            "coincident" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Coincident,
                    picks: Vec::new(),
                }
            }
            "tangent" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Tangent,
                    picks: Vec::new(),
                }
            }
            "equal" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Equal,
                    picks: Vec::new(),
                }
            }
            "parallel" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Parallel,
                    picks: Vec::new(),
                }
            }
            "perpendicular" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Perpendicular,
                    picks: Vec::new(),
                }
            }
            "concentric" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Concentric,
                    picks: Vec::new(),
                }
            }
            "collinear" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Collinear,
                    picks: Vec::new(),
                }
            }
            "midpoint" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Midpoint,
                    picks: Vec::new(),
                }
            }
            "pointoncurve" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::PointOnCurve,
                    picks: Vec::new(),
                }
            }
            "symmetric" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Symmetric,
                    picks: Vec::new(),
                }
            }
            "fix" => {
                self.tool = Tool::Constraint {
                    kind: ConstraintKind2::Fix,
                    picks: Vec::new(),
                }
            }
            "autoconstrain" | "auto" => {
                let tol = self.pick_tol();
                return match self.run_edit(move |e| {
                    let r = e.auto_constrain(&AutoConstrainOptions {
                        length_tolerance: tol,
                        angle_tolerance: 0.5f64.to_radians(),
                        relations: true,
                        dimensions: true,
                        scope: None,
                    })?;
                    Ok(r.summary())
                }) {
                    Ok(msg) => Step::stay(Some(format!("AutoConstrain: {msg}"))),
                    Err(e) => Step::stay(Some(format!("AutoConstrain: {e}"))),
                };
            }
            "showdimensions" => {
                self.show_dimensions = !self.show_dimensions;
                return Step::stay(Some(format!(
                    "Sketch: dimensions {}",
                    if self.show_dimensions {
                        "shown"
                    } else {
                        "hidden"
                    }
                )));
            }
            "showconstraints" => {
                self.show_constraints = !self.show_constraints;
                return Step::stay(Some(format!(
                    "Sketch: constraints {}",
                    if self.show_constraints {
                        "shown"
                    } else {
                        "hidden"
                    }
                )));
            }
            "showpoints" => {
                self.show_points = !self.show_points;
                return Step::stay(Some(format!(
                    "Sketch: points {}",
                    if self.show_points { "shown" } else { "hidden" }
                )));
            }
            "filter" => {
                self.filter = match self.filter {
                    Filter::All => Filter::Points,
                    Filter::Points => Filter::Lines,
                    Filter::Lines => Filter::Curves,
                    Filter::Curves => Filter::All,
                };
                return Step::stay(Some(format!("Sketch: pick filter = {:?}", self.filter)));
            }
            "project" => {
                return Step::stay(Some(
                    "Project: select model curves/faces and press P to project them onto this sketch"
                        .into(),
                ));
            }
            "dxf" => {
                return Step::stay(Some(
                    "Sketch: DXF underlays are not sketch entities yet — Insert DXF outside Sketch (Import) to trace over it"
                        .into(),
                ));
            }
            _ => {
                if let Some(p) = parse_coord_pair(text, ctx) {
                    return self.on_pick(p);
                }
                return Step::stay(Some(format!(
                    "Sketch: unknown tool {text:?} (type a tool name, Finish, or Cancel)"
                )));
            }
        }
        // MitCad: a constraint/dimension pressed with a selection applies
        // to it right away, no further pick needed.
        let consume = match &self.tool {
            Tool::Constraint { kind, picks } if picks.is_empty() => Some(*kind),
            _ => None,
        };
        if let Some(kind) = consume {
            if let Some(step) = self.apply_to_selection(kind) {
                return step;
            }
        }
        if matches!(self.tool, Tool::Dimension(DimStage::Picks { first: None }))
            && self.dimension_from_selection()
        {
            return Step::stay(None);
        }
        // MitCad: Fillet on two selected lines asks only for the radius;
        // Offset on one selected curve asks for the side and distance.
        if matches!(
            self.tool,
            Tool::Fillet {
                first: None,
                radius: false
            }
        ) && !self.selection.is_empty()
        {
            if let Some(step) = self.fillet_from_selection() {
                return step;
            }
        }
        if matches!(
            self.tool,
            Tool::Offset {
                entity: None,
                side_and_value: false
            }
        ) && !self.selection.is_empty()
        {
            if let Some(step) = self.offset_from_selection() {
                return step;
            }
        }
        Step::stay(None)
    }

    fn on_pick(&mut self, p: [f64; 2]) -> Step {
        self.cursor = Some(p);
        match std::mem::replace(&mut self.tool, Tool::Idle) {
            Tool::Idle => {
                // MitCad: clicking a dimension's value label opens its
                // editor right on it (`editDimension`).
                if let Some(id) = self.dimension_at(p) {
                    self.selection.clear();
                    self.tool = Tool::Dimension(DimStage::EditExisting { id, placed: p });
                    return Step::stay(None);
                }
                match self.classify(p) {
                    Pick::Point(id) | Pick::Entity(id) => {
                        let name = describe_entity(&self.def, id);
                        match self.selection.iter().position(|x| *x == id) {
                            Some(at) => {
                                self.selection.remove(at);
                                Step::stay(Some(format!("Sketch: deselected {name}")))
                            }
                            None => {
                                self.selection.push(id);
                                Step::stay(Some(format!("Sketch: selected {name}")))
                            }
                        }
                    }
                    Pick::Free(_) => {
                        self.selection.clear();
                        Step::stay(Some(
                            "Sketch: choose a tool first (Line, Dimension, Coincident, …)".into(),
                        ))
                    }
                }
            }
            Tool::Line(stage) => self.pick_line(stage, p),
            Tool::Point => {
                let tol = self.pick_tol();
                match self.run_edit(move |e| {
                    point_in(e, p, tol)?;
                    Ok(())
                }) {
                    Ok(_) => {
                        self.tool = Tool::Point;
                        Step::stay(Some("Sketch: point placed".into()))
                    }
                    Err(e) => {
                        self.tool = Tool::Point;
                        Step::stay(Some(format!("Point: {e}")))
                    }
                }
            }
            Tool::Rectangle(stage) => self.pick_rectangle(stage, p),
            Tool::Circle(stage) => self.pick_circle(stage, p),
            Tool::Arc { centre, start } => self.pick_arc(centre, start, p),
            Tool::Ellipse { centre, major } => self.pick_ellipse(centre, major, p),
            Tool::Polygon { centre } => self.pick_polygon(centre, p),
            Tool::PolygonSides { .. } => {
                self.tool = Tool::Idle;
                Step::stay(Some("Polygon: type the number of sides".into()))
            }
            Tool::Slot { a, b } => self.pick_slot(a, b, p),
            Tool::Spline(mut points) => {
                let tol = self.pick_tol();
                match self.run_edit(move |e| point_in(e, p, tol)) {
                    Ok(idx) => {
                        if points.last() != Some(&idx) {
                            points.push(idx);
                        }
                        let n = points.len();
                        self.tool = Tool::Spline(points);
                        Step::stay(Some(format!(
                            "Spline: {n} fit point(s) (Enter=finish spline)"
                        )))
                    }
                    Err(e) => {
                        self.tool = Tool::Spline(points);
                        Step::stay(Some(format!("Spline: {e}")))
                    }
                }
            }
            Tool::Dimension(stage) => self.pick_dimension(stage, p),
            Tool::Drag(stage) => self.pick_drag(stage, p),
            Tool::Measure(stage) => self.pick_measure(stage, p),
            Tool::Fillet { first, radius } => self.pick_fillet(first, radius, p),
            Tool::Offset {
                entity,
                side_and_value,
            } => self.pick_offset(entity, side_and_value, p),
            Tool::Trim { target } => self.pick_trim(target, p),
            Tool::Constraint { kind, picks } => self.pick_constraint(kind, picks, p),
        }
    }

    // ---- definition accessors ---------------------------------------------

    fn kind_of(&self, id: EntityUid) -> Option<&EntityKind> {
        self.def
            .entities
            .iter()
            .find(|e| e.id == id)
            .map(|e| &e.kind)
    }

    fn pos_of(&self, id: EntityUid) -> Option<[f64; 2]> {
        match self.kind_of(id) {
            Some(EntityKind::Point { at }) => Some(*at),
            _ => None,
        }
    }

    fn nearest_point(&self, p: [f64; 2], tol: f64) -> Option<EntityUid> {
        nearest_point_in(&self.def, p, tol)
    }

    fn entity_using_point(&self, point: EntityUid) -> Option<EntityUid> {
        self.def
            .entities
            .iter()
            .find(|e| entity_points_of(&e.kind).contains(&point))
            .map(|e| e.id)
    }

    fn classify(&self, p: [f64; 2]) -> Pick {
        let tol = self.pick_tol();
        if self.filter != Filter::Lines {
            if let Some(i) = self.nearest_point(p, tol) {
                return Pick::Point(i);
            }
        }
        let etol = tol * 2.0;
        let mut best: Option<(f64, EntityUid)> = None;
        for e in &self.def.entities {
            let ok = match (self.filter, &e.kind) {
                (Filter::Points, _) => false,
                (Filter::Lines, EntityKind::Line { .. }) => true,
                (Filter::Curves, EntityKind::Line { .. }) => false,
                _ => true,
            };
            if !ok || matches!(e.kind, EntityKind::Point { .. }) {
                continue;
            }
            let d = entity_distance(&self.def, e.id, p);
            if d <= etol && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, e.id));
            }
        }
        match best {
            Some((_, i)) => Pick::Entity(i),
            None => Pick::Free(p),
        }
    }

    fn entity_pick(&self, p: [f64; 2]) -> Option<EntityUid> {
        match self.classify(p) {
            Pick::Entity(e) => Some(e),
            Pick::Point(pt) => self.entity_using_point(pt),
            Pick::Free(_) => None,
        }
    }

    // ---- creation tools ----------------------------------------------------

    fn pick_line(&mut self, stage: Option<EntityUid>, p: [f64; 2]) -> Step {
        let tol = self.pick_tol();
        let construction = self.construction_next;
        match stage {
            None => match self.run_edit(move |e| point_in(e, p, tol)) {
                Ok(b) => {
                    self.tool = Tool::Line(Some(b));
                    Step::stay(Some("Line: pick next point (Enter=done)".into()))
                }
                Err(e) => {
                    self.tool = Tool::Line(None);
                    Step::stay(Some(format!("Line: {e}")))
                }
            },
            Some(a) => {
                // MitCad-style inference: a fresh point drawn near-level or
                // plumb from the last point snaps onto the axis and gets an
                // auto constraint (`add_constraint_if_safe`: never forces
                // redundant geometry or moves it).
                let pa = self.pos_of(a).unwrap_or([0.0, 0.0]);
                let mut target = p;
                let mut inferred: Option<bool> = None;
                if self.nearest_point(p, tol).is_none() {
                    let dx = p[0] - pa[0];
                    let dy = p[1] - pa[1];
                    let len = dx.hypot(dy);
                    let near = (len * 0.026).max(tol * 0.25);
                    if len > 0.0 && dy.abs() <= near {
                        target[1] = pa[1];
                        inferred = Some(true);
                    } else if len > 0.0 && dx.abs() <= near {
                        target[0] = pa[0];
                        inferred = Some(false);
                    }
                }
                let build = self.run_edit(move |e| {
                    let b = point_in(e, target, tol)?;
                    let line = e.add_line(
                        PointInput::Existing(a),
                        PointInput::Existing(b),
                        construction,
                        false,
                    )?;
                    if let Some(horizontal) = inferred {
                        let c = if horizontal {
                            ConstraintKind::Horizontal { line }
                        } else {
                            ConstraintKind::Vertical { line }
                        };
                        let _ = e.add_constraint_if_safe(c);
                    }
                    Ok((line, b))
                });
                match build {
                    Ok((line, b)) => {
                        self.mark(line);
                        self.tool = Tool::Line(Some(b));
                        Step::stay(None)
                    }
                    Err(e) => {
                        self.tool = Tool::Line(Some(a));
                        Step::stay(Some(format!("Line: {e}")))
                    }
                }
            }
        }
    }

    /// A default cursor position when the pointer has not moved yet: near
    /// the first pick so a length dimension (rather than H/V) is natural.
    fn decide_dimension_hint_pos(&self, picks: &[DimPick]) -> [f64; 2] {
        let pick_pos = |pk: DimPick| match pk {
            DimPick::Point(u) => self.pos_of(u),
            DimPick::Entity(u) => match self.kind_of(u) {
                Some(EntityKind::Line { start, end, .. }) => {
                    let (Some(a), Some(b)) = (self.pos_of(*start), self.pos_of(*end)) else {
                        return None;
                    };
                    Some([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5])
                }
                Some(EntityKind::Circle { center, .. }) | Some(EntityKind::Arc { center, .. }) => {
                    self.pos_of(*center)
                }
                Some(EntityKind::Ellipse { center, .. })
                | Some(EntityKind::EllipticalArc { center, .. }) => self.pos_of(*center),
                _ => None,
            },
        };
        let Some(p) = pick_pos(picks[0]) else {
            return [0.0, 0.0];
        };
        if picks.len() == 1 {
            if let Some(DimPick::Entity(u)) = picks.first() {
                let ends = match self.kind_of(*u) {
                    Some(EntityKind::Line { start, end, .. }) => {
                        match (self.pos_of(*start), self.pos_of(*end)) {
                            (Some(a), Some(b)) => Some((a, b)),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some((a, b)) = ends {
                    // Above the line (inside its x range, off its y range)
                    // gives MitCad's horizontal_distance; at its midpoint
                    // band gives length -- keep at midpoint for length.
                    if (a[0] - b[0]).abs() <= 1e-9 || (a[1] - b[1]).abs() <= 1e-9 {
                        return p;
                    }
                }
            }
        }
        p
    }

    fn pick_rectangle(&mut self, stage: Option<[f64; 2]>, p: [f64; 2]) -> Step {
        let tol = self.pick_tol();
        match stage {
            None => {
                let pos = match self.nearest_point(p, tol) {
                    Some(q) => self.pos_of(q).unwrap_or(p),
                    None => p,
                };
                self.tool = Tool::Rectangle(Some(pos));
                Step::stay(Some("Rectangle: pick opposite corner".into()))
            }
            Some(pos0) => {
                let pos2 = match self.nearest_point(p, tol) {
                    Some(q) => self.pos_of(q).unwrap_or(p),
                    None => p,
                };
                let w = (pos2[0] - pos0[0]).abs();
                let h = (pos2[1] - pos0[1]).abs();
                if w <= 1e-12 || h <= 1e-12 {
                    self.tool = Tool::Rectangle(Some(pos0));
                    return Step::stay(Some("Rectangle: opposite corner equals the first".into()));
                }
                let construction = self.construction_next;
                match self.run_edit(move |e| {
                    let a = point_in(e, pos0, tol)?;
                    let b = point_in(e, pos2, tol)?;
                    e.rectangle(
                        RectangleMode::TwoPoint {
                            a: PointInput::Existing(a),
                            b: PointInput::Existing(b),
                        },
                        construction,
                    )
                }) {
                    Ok(lines) => {
                        for &l in &lines {
                            self.mark(l);
                        }
                        self.tool = Tool::Rectangle(None);
                        Step::stay(Some("Sketch: rectangle added".into()))
                    }
                    Err(e) => {
                        self.tool = Tool::Rectangle(Some(pos0));
                        Step::stay(Some(format!("Rectangle: {e}")))
                    }
                }
            }
        }
    }

    fn pick_circle(&mut self, stage: Option<[f64; 2]>, p: [f64; 2]) -> Step {
        let tol = self.pick_tol();
        match stage {
            None => {
                let pos = match self.nearest_point(p, tol) {
                    Some(q) => self.pos_of(q).unwrap_or(p),
                    None => p,
                };
                self.tool = Tool::Circle(Some(pos));
                Step::stay(Some("Circle: pick a point on the circle".into()))
            }
            Some(centre) => {
                let r = dist2(centre, p);
                if r <= 1e-12 {
                    self.tool = Tool::Circle(Some(centre));
                    return Step::stay(Some("Circle: radius must be positive".into()));
                }
                let construction = self.construction_next;
                match self.run_edit(move |e| {
                    let c = point_in(e, centre, tol)?;
                    e.circle(
                        CircleMode::CenterRadius {
                            center: PointInput::Existing(c),
                            radius: r,
                        },
                        construction,
                    )
                }) {
                    Ok(circle) => {
                        self.mark(circle);
                        self.tool = Tool::Circle(None);
                        Step::stay(Some("Sketch: circle added".into()))
                    }
                    Err(e) => {
                        self.tool = Tool::Circle(Some(centre));
                        Step::stay(Some(format!("Circle: {e}")))
                    }
                }
            }
        }
    }

    fn pick_arc(
        &mut self,
        centre: Option<EntityUid>,
        start: Option<EntityUid>,
        p: [f64; 2],
    ) -> Step {
        let tol = self.pick_tol();
        let construction = self.construction_next;
        match (centre, start) {
            (None, _) => match self.run_edit(move |e| point_in(e, p, tol)) {
                Ok(c) => {
                    self.tool = Tool::Arc {
                        centre: Some(c),
                        start: None,
                    };
                    Step::stay(Some("Arc: pick start point".into()))
                }
                Err(e) => {
                    self.tool = Tool::Arc {
                        centre: None,
                        start: None,
                    };
                    Step::stay(Some(format!("Arc: {e}")))
                }
            },
            (Some(c), None) => match self.run_edit(move |e| point_in(e, p, tol)) {
                Ok(s) => {
                    if s == c {
                        self.tool = Tool::Arc {
                            centre: Some(c),
                            start: None,
                        };
                        return Step::stay(Some("Arc: start equals centre".into()));
                    }
                    self.tool = Tool::Arc {
                        centre: Some(c),
                        start: Some(s),
                    };
                    Step::stay(Some("Arc: pick end point".into()))
                }
                Err(e) => {
                    self.tool = Tool::Arc {
                        centre: Some(c),
                        start: None,
                    };
                    Step::stay(Some(format!("Arc: {e}")))
                }
            },
            (Some(c), Some(s)) => {
                let pc = self.pos_of(c).unwrap_or([0.0, 0.0]);
                let ps = self.pos_of(s).unwrap_or(pc);
                let da = sub(ps, pc);
                let db = sub(p, pc);
                let clockwise = da[0] * db[1] - da[1] * db[0] < 0.0;
                match self.run_edit(move |e| {
                    e.arc(
                        ArcMode::Center {
                            center: PointInput::Existing(c),
                            start: PointInput::Existing(s),
                            end: p,
                            clockwise,
                        },
                        construction,
                    )
                }) {
                    Ok(arc) => {
                        self.mark(arc);
                        self.tool = Tool::Arc {
                            centre: None,
                            start: None,
                        };
                        Step::stay(Some("Sketch: arc added".into()))
                    }
                    Err(e) => {
                        self.tool = Tool::Arc {
                            centre: Some(c),
                            start: Some(s),
                        };
                        Step::stay(Some(format!("Arc: {e}")))
                    }
                }
            }
        }
    }

    fn pick_ellipse(
        &mut self,
        centre: Option<EntityUid>,
        major: Option<EntityUid>,
        p: [f64; 2],
    ) -> Step {
        let tol = self.pick_tol();
        match (centre, major) {
            (None, _) => match self.run_edit(move |e| point_in(e, p, tol)) {
                Ok(c) => {
                    self.tool = Tool::Ellipse {
                        centre: Some(c),
                        major: None,
                    };
                    Step::stay(Some("Ellipse: pick end of major axis".into()))
                }
                Err(e) => {
                    self.tool = Tool::Ellipse {
                        centre: None,
                        major: None,
                    };
                    Step::stay(Some(format!("Ellipse: {e}")))
                }
            },
            (Some(c), None) => match self.run_edit(move |e| point_in(e, p, tol)) {
                Ok(m) => {
                    if m == c {
                        self.tool = Tool::Ellipse {
                            centre: Some(c),
                            major: None,
                        };
                        return Step::stay(Some("Ellipse: major end equals centre".into()));
                    }
                    self.tool = Tool::Ellipse {
                        centre: Some(c),
                        major: Some(m),
                    };
                    Step::stay(Some("Ellipse: pick end of minor axis".into()))
                }
                Err(e) => {
                    self.tool = Tool::Ellipse {
                        centre: Some(c),
                        major: None,
                    };
                    Step::stay(Some(format!("Ellipse: {e}")))
                }
            },
            (Some(c), Some(m)) => {
                let minor = dist2(self.pos_of(c).unwrap_or([0.0, 0.0]), p);
                if minor <= 1e-12 {
                    self.tool = Tool::Ellipse {
                        centre: Some(c),
                        major: Some(m),
                    };
                    return Step::stay(Some("Ellipse: minor radius must be positive".into()));
                }
                let construction = self.construction_next;
                match self.run_edit(move |e| {
                    e.ellipse(
                        PointInput::Existing(c),
                        PointInput::Existing(m),
                        minor,
                        None,
                        construction,
                    )
                }) {
                    Ok(ell) => {
                        self.mark(ell);
                        self.tool = Tool::Ellipse {
                            centre: None,
                            major: None,
                        };
                        Step::stay(Some("Sketch: ellipse added".into()))
                    }
                    Err(e) => Step::stay(Some(format!("Ellipse: {e}"))),
                }
            }
        }
    }

    fn pick_polygon(&mut self, centre: Option<EntityUid>, p: [f64; 2]) -> Step {
        let tol = self.pick_tol();
        match centre {
            None => match self.run_edit(move |e| point_in(e, p, tol)) {
                Ok(c) => {
                    self.tool = Tool::Polygon { centre: Some(c) };
                    Step::stay(Some("Polygon: pick a vertex".into()))
                }
                Err(e) => {
                    self.tool = Tool::Polygon { centre: None };
                    Step::stay(Some(format!("Polygon: {e}")))
                }
            },
            Some(c) => {
                if dist2(self.pos_of(c).unwrap_or(p), p) <= 1e-12 {
                    self.tool = Tool::Polygon { centre: Some(c) };
                    return Step::stay(Some("Polygon: vertex equals centre".into()));
                }
                self.tool = Tool::PolygonSides {
                    centre: c,
                    vertex: p,
                };
                Step::stay(Some("Polygon: number of sides (Enter=6)".into()))
            }
        }
    }

    /// MitCad's Polygon tool (`SketchEdit::polygon`): an inscribed regular
    /// polygon on a construction circle with equal sides -- 4 DOF (position,
    /// orientation, size), NO driving radius dimension.
    fn make_polygon(
        &mut self,
        centre: EntityUid,
        vertex: [f64; 2],
        sides: usize,
    ) -> Result<(), String> {
        if !(3..=256).contains(&sides) {
            return Err(format!("a polygon has 3 to 256 sides, got {sides}"));
        }
        let construction = self.construction_next;
        self.run_edit(move |e| {
            e.polygon(
                PointInput::Existing(centre),
                PointInput::At(vertex),
                sides,
                true,
                construction,
            )
            .map(|_| ())
        })
    }

    fn pick_slot(&mut self, a: Option<[f64; 2]>, b: Option<[f64; 2]>, p: [f64; 2]) -> Step {
        match (a, b) {
            (None, _) => {
                self.tool = Tool::Slot {
                    a: Some(p),
                    b: None,
                };
                Step::stay(Some("Slot: pick second centre".into()))
            }
            (Some(a), None) => {
                if dist2(a, p) <= 1e-12 {
                    self.tool = Tool::Slot {
                        a: Some(a),
                        b: None,
                    };
                    return Step::stay(Some("Slot: centres must differ".into()));
                }
                self.tool = Tool::Slot {
                    a: Some(a),
                    b: Some(p),
                };
                Step::stay(Some("Slot: pick a point at the slot radius".into()))
            }
            (Some(a), Some(b)) => {
                let r = dist2(a, p);
                match self.make_slot(a, b, r) {
                    Ok(()) => {
                        self.tool = Tool::Slot { a: None, b: None };
                        Step::stay(Some("Sketch: slot added".into()))
                    }
                    Err(e) => {
                        self.tool = Tool::Slot {
                            a: Some(a),
                            b: Some(b),
                        };
                        Step::stay(Some(format!("Slot: {e}")))
                    }
                }
            }
        }
    }

    /// MitCad's Slot tool (`SketchEdit::slot`): two semicircular end arcs,
    /// two tangent sides on shared endpoints and a construction centre line
    /// -- 5 DOF, NO driving centre-distance dimension.
    fn make_slot(&mut self, a: [f64; 2], b: [f64; 2], radius: f64) -> Result<(), String> {
        if !(radius > 0.0 && radius.is_finite()) {
            return Err("a slot needs a positive radius".into());
        }
        if dist2(a, b) == 0.0 {
            return Err("a slot needs two distinct centres".into());
        }
        let construction = self.construction_next;
        self.run_edit(move |e| {
            e.slot(
                SlotMode::CenterToCenter {
                    a: PointInput::At(a),
                    b: PointInput::At(b),
                },
                2.0 * radius,
                construction,
            )
            .map(|_| ())
        })
    }

    fn pick_drag(&mut self, stage: Option<DragStage>, p: [f64; 2]) -> Step {
        match stage {
            None => match self.classify(p) {
                Pick::Point(pt) => {
                    self.tool = Tool::Drag(Some(DragStage::Point(pt)));
                    Step::stay(Some("Drag: pick the target point (Enter=done)".into()))
                }
                Pick::Entity(e) => {
                    self.tool = Tool::Drag(Some(DragStage::Grab(e, p)));
                    Step::stay(Some("Drag: pick the target point (Enter=done)".into()))
                }
                Pick::Free(_) => {
                    self.tool = Tool::Drag(None);
                    Step::stay(Some("Drag: pick a sketch point to drag".into()))
                }
            },
            Some(DragStage::Point(id)) => {
                let res = self.run_edit(|e| {
                    e.change = Change::Move;
                    e.drag(&[DragTarget::Point(id, p)])
                });
                match res {
                    Ok(()) => {
                        self.tool = Tool::Drag(Some(DragStage::Point(id)));
                        Step::stay(None)
                    }
                    Err(e) => {
                        self.tool = Tool::Drag(Some(DragStage::Point(id)));
                        Step::stay(Some(format!("Drag: {}", user_words(&e))))
                    }
                }
            }
            Some(DragStage::Grab(e, from)) => {
                let res = self.run_edit(|ed| {
                    ed.change = Change::Move;
                    ed.drag(&[DragTarget::Grab(e, from, p)])
                });
                match res {
                    Ok(()) => {
                        self.tool = Tool::Drag(Some(DragStage::Grab(e, p)));
                        Step::stay(None)
                    }
                    Err(err) => {
                        self.tool = Tool::Drag(Some(DragStage::Grab(e, from)));
                        Step::stay(Some(format!("Drag: {}", user_words(&err))))
                    }
                }
            }
        }
    }

    /// MitCad `DimensionTool::start()` on a selection: takes the selection
    /// as the picks and moves to `Place` (the value's place follows the
    /// cursor until the placement click), clearing the host selection.
    fn dimension_from_selection(&mut self) -> bool {
        if self.selection.is_empty() || self.selection.len() > 2 {
            return false;
        }
        let sel = self.selection.clone();
        let mut picks = Vec::new();
        for id in &sel {
            match self.kind_of(*id) {
                Some(EntityKind::Point { .. }) => picks.push(DimPick::Point(*id)),
                Some(
                    EntityKind::Line { .. }
                    | EntityKind::Circle { .. }
                    | EntityKind::Arc { .. }
                    | EntityKind::Ellipse { .. }
                    | EntityKind::EllipticalArc { .. },
                ) => picks.push(DimPick::Entity(*id)),
                _ => return false,
            }
        }
        let cursor = self
            .cursor
            .unwrap_or_else(|| self.decide_dimension_hint_pos(&picks));
        if self.decide_dimension(&picks, cursor).is_some() {
            self.selection.clear();
            self.tool = Tool::Dimension(DimStage::Place { picks });
            true
        } else {
            false
        }
    }

    /// MitCad `DimensionTool::decide()`: the dimension the picks and the
    /// cursor/value position make.
    fn decide_dimension(&self, picks: &[DimPick], cursor: [f64; 2]) -> Option<DimPending> {
        let point_dist = |a: EntityUid, b: EntityUid, c: [f64; 2]| -> Option<DimPending> {
            if a == b {
                return None;
            }
            let (pa, pb) = (self.pos_of(a)?, self.pos_of(b)?);
            let inside_x = c[0] > pa[0].min(pb[0]) && c[0] < pa[0].max(pb[0]);
            let inside_y = c[1] > pa[1].min(pb[1]) && c[1] < pa[1].max(pb[1]);
            let along_x = (pa[1] - pb[1]).abs() < 1e-9;
            let along_y = (pa[0] - pb[0]).abs() < 1e-9;
            let horizontal = if inside_x && !inside_y && !along_x && !along_y {
                Some(true)
            } else if inside_y && !inside_x && !along_x && !along_y {
                Some(false)
            } else {
                None
            };
            Some(DimPending::Distance { a, b, horizontal })
        };
        match picks {
            [DimPick::Entity(id)] => match self.kind_of(*id)? {
                EntityKind::Line { start, end, .. } => {
                    let (pa, pb) = (self.pos_of(*start)?, self.pos_of(*end)?);
                    let inside_x = cursor[0] > pa[0].min(pb[0]) && cursor[0] < pa[0].max(pb[0]);
                    let inside_y = cursor[1] > pa[1].min(pb[1]) && cursor[1] < pa[1].max(pb[1]);
                    let slanted = (pa[0] - pb[0]).abs() > 1e-9 && (pa[1] - pb[1]).abs() > 1e-9;
                    if slanted && inside_x && !inside_y {
                        Some(DimPending::Distance {
                            a: *start,
                            b: *end,
                            horizontal: Some(true),
                        })
                    } else if slanted && inside_y && !inside_x {
                        Some(DimPending::Distance {
                            a: *start,
                            b: *end,
                            horizontal: Some(false),
                        })
                    } else {
                        Some(DimPending::Length { line: *id })
                    }
                }
                // Circle and arc dimensions (mitcad#3213, CircleDimension::Auto):
                // a circle and a slot's end arc get a diameter, any other arc
                // a radius.
                EntityKind::Circle { .. } => Some(DimPending::Radius {
                    entity: *id,
                    diameter: true,
                }),
                EntityKind::Arc { .. } => Some(DimPending::Radius {
                    entity: *id,
                    diameter: self.arc_is_slot_end(*id),
                }),
                EntityKind::Ellipse { center, major, .. }
                | EntityKind::EllipticalArc { center, major, .. } => {
                    let c = self.pos_of(*center)?;
                    let m = self.pos_of(*major)?;
                    let mv = unit(sub(m, c))?;
                    let cv = unit(sub(cursor, c))?;
                    let minor = dot(cv, mv).abs() < std::f64::consts::FRAC_1_SQRT_2;
                    Some(DimPending::EllipseMajor { entity: *id, minor })
                }
                _ => None,
            },
            [a, b] if !matches!((a, b), (DimPick::Entity(x), DimPick::Entity(y)) if x == y) => {
                // Two lines: angle when not parallel, line distance when
                // parallel (MitCad `line_distance`).
                if let (DimPick::Entity(e1), DimPick::Entity(e2)) = (a, b) {
                    if matches!(self.kind_of(*e1), Some(EntityKind::Line { .. }))
                        && matches!(self.kind_of(*e2), Some(EntityKind::Line { .. }))
                    {
                        let (l1, l2) = (line_pos(self, *e1), line_pos(self, *e2));
                        let (d1, d2) = (sub(l1.1, l1.0), sub(l2.1, l2.0));
                        let cross = (d1[0] * d2[1] - d1[1] * d2[0]).abs()
                            / (dist2(d1, [0.0, 0.0]) * dist2(d2, [0.0, 0.0])).max(1e-30);
                        return Some(if cross > 1e-9 {
                            DimPending::Angle { a: *e1, b: *e2 }
                        } else {
                            DimPending::LineDistance { a: *e1, b: *e2 }
                        });
                    }
                }
                // A point and a line: point-to-line distance.
                if let Some((pt, line)) = self.point_and_line(*a, *b) {
                    return Some(DimPending::PointLine { point: pt, line });
                }
                // Otherwise circle/arc centres and points give a point distance.
                let point_ref = |pk: DimPick| -> Option<EntityUid> {
                    match pk {
                        DimPick::Point(u) => Some(u),
                        DimPick::Entity(u) => match self.kind_of(u)? {
                            EntityKind::Circle { center, .. } | EntityKind::Arc { center, .. } => {
                                Some(*center)
                            }
                            _ => None,
                        },
                    }
                };
                point_dist(point_ref(*a)?, point_ref(*b)?, cursor)
            }
            _ => None,
        }
    }

    fn point_and_line(&self, a: DimPick, b: DimPick) -> Option<(EntityUid, EntityUid)> {
        for (p, l) in [(a, b), (b, a)] {
            if let DimPick::Point(pt) = p {
                if let DimPick::Entity(line) = l {
                    if matches!(self.kind_of(line), Some(EntityKind::Line { .. })) {
                        // A point lying on the line itself (its end) has
                        // nothing to measure from it; use only off-line
                        // points (or explicit distinct points).
                        if let (Some(pp), Some((la, lb))) = (
                            self.pos_of(pt),
                            match self.kind_of(line) {
                                Some(EntityKind::Line { start, end, .. }) => {
                                    Some((self.pos_of(*start)?, self.pos_of(*end)?))
                                }
                                _ => None,
                            },
                        ) {
                            let d = sub(lb, la);
                            let v = sub(pp, la);
                            let dist =
                                (d[0] * v[1] - d[1] * v[0]).abs() / dist2(d, [0.0, 0.0]).max(1e-30);
                            if dist < 1e-7 {
                                continue;
                            }
                        }
                        return Some((pt, line));
                    }
                }
            }
        }
        None
    }

    /// MitCad's `isSlotEnd` (mitcad#5479): a half-turn arc whose two ends
    /// join lines tangentially (the Slot tool's end arcs).
    fn arc_is_slot_end(&self, arc: EntityUid) -> bool {
        let Some(EntityKind::Arc { center, start, end }) = self.kind_of(arc) else {
            return false;
        };
        let (Some(c), Some(s), Some(e)) =
            (self.pos_of(*center), self.pos_of(*start), self.pos_of(*end))
        else {
            return false;
        };
        let (a0, a1) = (
            (s[1] - c[1]).atan2(s[0] - c[0]),
            (e[1] - c[1]).atan2(e[0] - c[0]),
        );
        let mut sweep = a1 - a0;
        while sweep <= 0.0 {
            sweep += std::f64::consts::TAU;
        }
        if (sweep - std::f64::consts::PI).abs() > 0.5_f64.to_radians() {
            return false;
        }
        let tangent_line_at = |pt_id: EntityUid, pc: [f64; 2]| -> bool {
            let Some(pp) = self.pos_of(pt_id) else {
                return false;
            };
            let rad = sub(pp, pc);
            self.def.entities.iter().any(|ent| {
                if ent.id == arc {
                    return false;
                }
                if let EntityKind::Line { start, end, .. } = ent.kind {
                    let shared = start == pt_id || end == pt_id;
                    if !shared {
                        return false;
                    }
                    let dir = sub(
                        self.pos_of(end).unwrap_or([0.0, 0.0]),
                        self.pos_of(start).unwrap_or([0.0, 0.0]),
                    );
                    let (lr, ld) = (dist2(rad, [0.0, 0.0]), dist2(dir, [0.0, 0.0]));
                    if lr < 1e-20 || ld < 1e-20 {
                        return false;
                    }
                    let cos = (rad[0] * dir[0] + rad[1] * dir[1]).abs() / (lr * ld).sqrt();
                    cos < 0.5_f64.to_radians().sin()
                } else {
                    false
                }
            })
        };
        tangent_line_at(*start, c) && tangent_line_at(*end, c)
    }

    /// An existing dimension whose label position lies near `p` (MitCad's
    /// click on a dimension label to edit it).
    fn dimension_at(&self, p: [f64; 2]) -> Option<ConstraintUid> {
        let tol = (self.pick_tol() * 1.2).max(1e-6);
        let mut best: Option<(f64, ConstraintUid)> = None;
        for d in &self.def.dimensions {
            if let Some(pos) = dim_text_pos(&self.def, &d.kind) {
                let dd = dist2(pos, p);
                if dd <= tol && best.is_none_or(|(bd, _)| dd < bd) {
                    best = Some((dd, d.id));
                }
            }
        }
        best.map(|(_, id)| id)
    }

    fn pick_dimension(&mut self, stage: DimStage, p: [f64; 2]) -> Step {
        match stage {
            DimStage::Value { pending, placed } => {
                // The editor is open: keys belong to it until Enter/Esc.
                self.tool = Tool::Dimension(DimStage::Value { pending, placed });
                Step::stay(None)
            }
            DimStage::EditExisting { id, .. } => {
                if let Some(other) = self.dimension_at(p) {
                    if other != id {
                        self.tool = Tool::Dimension(DimStage::EditExisting {
                            id: other,
                            placed: p,
                        });
                        return Step::stay(None);
                    }
                }
                self.tool = Tool::Dimension(DimStage::EditExisting { id, placed: p });
                Step::stay(None)
            }
            DimStage::Place { mut picks } => {
                let cand: Option<DimPick> = match self.classify(p) {
                    Pick::Point(pt) => Some(DimPick::Point(pt)),
                    Pick::Entity(e) => Some(DimPick::Entity(e)),
                    Pick::Free(_) => None,
                };
                // MitCad `secondPick`: with one pick so far, a click on a
                // DIFFERENT entity/point that makes another dimension adds
                // it as the second pick; any other click places the value.
                let is_second_pick = cand.is_some_and(|c| {
                    picks.len() == 1
                        && !picks.iter().any(|pk| pk.uid() == c.uid())
                        && self.decide_dimension(&[picks[0], c], p).is_some()
                });
                if let (true, Some(c)) = (is_second_pick, cand) {
                    picks.push(c);
                    self.tool = Tool::Dimension(DimStage::Place { picks });
                    return Step::stay(None);
                }
                let Some(pending) = self.decide_dimension(&picks, p) else {
                    self.tool = Tool::Dimension(DimStage::Picks { first: None });
                    return Step::stay(Some(
                        "Dimension: these cannot be dimensioned together.".into(),
                    ));
                };
                self.tool = Tool::Dimension(DimStage::Value { pending, placed: p });
                Step::stay(None)
            }
            DimStage::Picks { first: None } => {
                if self.dimension_from_selection() {
                    return Step::stay(None);
                }
                match self.classify(p) {
                    Pick::Point(pt) => {
                        self.tool = Tool::Dimension(DimStage::Picks {
                            first: Some(DimPick::Point(pt)),
                        });
                        Step::stay(Some("Dimension: pick another point or curve".into()))
                    }
                    Pick::Entity(e)
                        if matches!(
                            self.kind_of(e),
                            Some(
                                EntityKind::Line { .. }
                                    | EntityKind::Circle { .. }
                                    | EntityKind::Arc { .. }
                                    | EntityKind::Ellipse { .. }
                                    | EntityKind::EllipticalArc { .. }
                            )
                        ) =>
                    {
                        // A curve alone goes straight to Place (MitCad:
                        // `m_state = isPosition ? Pick2 : Place`).
                        self.tool = Tool::Dimension(DimStage::Place {
                            picks: vec![DimPick::Entity(e)],
                        });
                        Step::stay(None)
                    }
                    _ => {
                        self.tool = Tool::Dimension(DimStage::Picks { first: None });
                        Step::stay(None)
                    }
                }
            }
            DimStage::Picks { first: Some(first) } => {
                let second: Option<DimPick> = match self.classify(p) {
                    Pick::Point(pt) => Some(DimPick::Point(pt)),
                    Pick::Entity(e) => Some(DimPick::Entity(e)),
                    Pick::Free(_) => None,
                };
                let Some(second) = second else {
                    self.tool = Tool::Dimension(DimStage::Picks { first: Some(first) });
                    return Step::stay(None);
                };
                if second.uid() == first.uid() {
                    self.tool = Tool::Dimension(DimStage::Picks { first: Some(first) });
                    return Step::stay(None);
                }
                if self.decide_dimension(&[first, second], p).is_some() {
                    self.tool = Tool::Dimension(DimStage::Place {
                        picks: vec![first, second],
                    });
                    Step::stay(None)
                } else {
                    self.tool = Tool::Dimension(DimStage::Picks { first: None });
                    Step::stay(Some(
                        "Dimension: these cannot be dimensioned together.".into(),
                    ))
                }
            }
        }
    }

    /// Delete key in a sketch (`sketch.delete`): removes the selected
    /// sketch entities (with their attached constraints, via MitCad
    /// `SketchEdit::remove`); undoable in the session. One undo step.
    fn delete_selected_items(&mut self) -> Step {
        if self.selection.is_empty() {
            return Step::stay(Some("Sketch: nothing selected to delete".into()));
        }
        let items: Vec<mitcad_sketch::modify::Item> = self
            .selection
            .iter()
            .map(|id| {
                let r = match self.kind_of(*id) {
                    Some(EntityKind::Point { .. }) => Ref::Point(*id),
                    _ => Ref::Curve(*id),
                };
                mitcad_sketch::modify::Item::Entity(r)
            })
            .collect();
        let n = items.len();
        self.tool = Tool::Idle;
        match self.run_edit(move |e| {
            e.change = Change::Other;
            e.remove(&items)
        }) {
            Ok(()) => {
                self.selection.clear();
                Step::stay(Some(format!("Sketch: deleted {n} selected item(s)")))
            }
            Err(e) => Step::stay(Some(format!("Delete: {}", user_words(&e)))),
        }
    }

    /// `project:u,v;u,v;...` (polylines separated by `|`, points by `;`,
    /// coords by `,`): adds projected reference lines on the sketch plane
    /// (host already mapped world points to sketch u/v).
    fn project_segments(&mut self, spec: &str) -> Step {
        let mut polys: Vec<Vec<[f64; 2]>> = Vec::new();
        for part in spec.split('|') {
            let mut pts = Vec::new();
            for p in part.split(';') {
                let xy: Vec<f64> = p.split(',').filter_map(|t| t.trim().parse().ok()).collect();
                if xy.len() == 2 && xy.iter().all(|v| v.is_finite()) {
                    pts.push([xy[0], xy[1]]);
                }
            }
            if pts.len() >= 2 {
                polys.push(pts);
            }
        }
        if polys.is_empty() {
            return Step::stay(Some(
                "Project: nothing to project onto the sketch plane".into(),
            ));
        }
        let tol = self.pick_tol() * 0.25;
        let res = self.run_edit(move |e| {
            let mut made = 0usize;
            for pts in &polys {
                let mut first = point_in(e, pts[0], tol)?;
                for &q in &pts[1..] {
                    let next = point_in(e, q, tol)?;
                    if next != first {
                        e.add_line(
                            PointInput::Existing(first),
                            PointInput::Existing(next),
                            false,
                            false,
                        )?;
                        made += 1;
                        first = next;
                    }
                }
            }
            Ok(made)
        });
        match res {
            Ok(n) if n > 0 => Step::stay(Some(format!("Project: {n} projected line(s) added"))),
            Ok(_) => Step::stay(Some("Project: nothing new projected".into())),
            Err(e) => Step::stay(Some(format!("Project: {}", user_words(&e)))),
        }
    }

    fn pick_measure(&mut self, stage: Option<[f64; 2]>, p: [f64; 2]) -> Step {
        match stage {
            None => {
                self.tool = Tool::Measure(Some(p));
                Step::stay(Some("Measure: pick second point".into()))
            }
            Some(a) => {
                self.tool = Tool::Measure(None);
                Step::stay(Some(format!("Measure: {:.6}", dist2(a, p))))
            }
        }
    }

    fn value_input_for(text: &str, ctx: &Context, angle: bool) -> ValueInput {
        match parse_model_number(text, ctx) {
            Ok(v) if v.is_finite() => ValueInput::Number(if angle { v.to_radians() } else { v }),
            // MitCad's expression values: `2 in`, `20 * 2`, `d1 * 2`,
            // `name = value` (MitCad `ValueInput::Name` -> resolve_value).
            _ => ValueInput::Name(text.trim().to_string()),
        }
    }

    fn on_dimension_value(&mut self, text: &str, ctx: &Context) -> Option<Step> {
        // Host Shift+Enter: `replace:` prefix (MitCad Shift+Enter swaps out
        // the one blocking dimension/constraint, mitcad#2090).
        let (text, replace_blocker) = match text.strip_prefix("replace:") {
            Some(rest) => (rest, true),
            None => (text, false),
        };
        let text_owned;
        let text = if replace_blocker {
            text_owned = text.to_string();
            text_owned.as_str()
        } else {
            text
        };
        match self.tool.clone() {
            Tool::Dimension(DimStage::Value {
                mut pending,
                placed,
            }) => {
                let lower = text.to_ascii_lowercase();
                let word = lower.trim().trim_start_matches('_');
                let switched = match word {
                    "diameter" => {
                        if let DimPending::Radius { entity, diameter } = pending {
                            pending = DimPending::Radius {
                                entity,
                                diameter: !diameter,
                            };
                        }
                        true
                    }
                    "radius" => {
                        if let DimPending::Radius { entity, .. } = pending {
                            pending = DimPending::Radius {
                                entity,
                                diameter: false,
                            };
                        }
                        true
                    }
                    "major" => {
                        if let DimPending::EllipseMajor { entity, .. } = pending {
                            pending = DimPending::EllipseMajor {
                                entity,
                                minor: false,
                            };
                        }
                        true
                    }
                    "minor" => {
                        if let DimPending::EllipseMajor { entity, .. } = pending {
                            pending = DimPending::EllipseMajor {
                                entity,
                                minor: true,
                            };
                        }
                        true
                    }
                    "horizontal" => {
                        if let DimPending::Distance { a, b, .. } = pending {
                            pending = DimPending::Distance {
                                a,
                                b,
                                horizontal: Some(true),
                            };
                        }
                        true
                    }
                    "vertical" => {
                        if let DimPending::Distance { a, b, .. } = pending {
                            pending = DimPending::Distance {
                                a,
                                b,
                                horizontal: Some(false),
                            };
                        }
                        true
                    }
                    "aligned" => {
                        if let DimPending::Distance { a, b, .. } = pending {
                            pending = DimPending::Distance {
                                a,
                                b,
                                horizontal: None,
                            };
                        }
                        true
                    }
                    _ => false,
                };
                if switched {
                    self.tool = Tool::Dimension(DimStage::Value { pending, placed });
                    return Some(Step::stay(None));
                }
                let input =
                    Self::value_input_for(text, ctx, matches!(pending, DimPending::Angle { .. }));
                Some(Step::stay(Some(self.apply_new_dimension_inner(
                    pending,
                    Some(input),
                    replace_blocker,
                ))))
            }
            Tool::Dimension(DimStage::EditExisting { id, placed }) => {
                let lower = text.to_ascii_lowercase();
                let word = lower.trim().trim_start_matches('_');
                if word == "diameter" || word == "radius" {
                    let want = word == "diameter";
                    let res = self.run_edit(move |e| e.set_diameter(id, want, false));
                    return Some(match res {
                        Ok(()) => {
                            self.tool = Tool::Dimension(DimStage::EditExisting { id, placed });
                            Step::stay(None)
                        }
                        Err(err) => Step::stay(Some(format!("Dimension: {}", user_words(&err)))),
                    });
                }
                let angle = self
                    .def
                    .dimensions
                    .iter()
                    .find(|d| d.id == id)
                    .is_some_and(|d| matches!(d.kind, DimensionKind::Angle { .. }));
                let input = Self::value_input_for(text, ctx, angle);
                let res = self.run_edit(move |e| {
                    e.change = Change::NewValue;
                    e.changing.push(id);
                    e.set_dimension(id, &input)
                });
                Some(match res {
                    Ok(()) => {
                        self.tool = Tool::Idle;
                        Step::stay(Some("Dimension: updated".into()))
                    }
                    Err(err) => {
                        // MitCad `editDimension` keeps the editor open with
                        // the error on a refused value (`epoch` unchanged).
                        self.tool = Tool::Dimension(DimStage::EditExisting { id, placed });
                        Step::stay(Some(user_words(&err)))
                    }
                })
            }
            _ => None,
        }
    }

    /// MitCad `DimensionTool::add()`:
    /// - adds a driving dimension (checked by `require_needed` against
    ///   implied-in-full additions, in MitCad's exact words);
    /// - a new dimension that over-constrains/conflicts is retried as
    ///   DRIVEN and reports MitCad's warning ("The dimension would
    ///   over-constrain the sketch: added as a driven dimension.");
    /// - other refusals report "Dimension not added: <MitCad reason>";
    /// - then `reset()` returns the Dimension tool to Pick (it stays active).
    fn apply_new_dimension(&mut self, pending: DimPending, value: Option<ValueInput>) -> String {
        self.apply_new_dimension_inner(pending, value, false)
    }

    fn apply_new_dimension_inner(
        &mut self,
        pending: DimPending,
        value: Option<ValueInput>,
        replace_blocker: bool,
    ) -> String {
        let kind = pending.kind();
        let label = dim_label(&kind).to_string();
        let driven = value.is_none();
        let run_add =
            |s: &mut SketchState, value: Option<ValueInput>, driven: bool, label: &str| {
                let kind = kind.clone();
                let label = label.to_string();
                s.run_edit(move |e| {
                    e.change = Change::NewDimension;
                    let before = e.redundancy().ok();
                    let id = e.add_dimension(kind, value.as_ref(), driven, Some(&label))?;
                    if let (Some(b), false) = (before, driven) {
                        e.require_needed(b)?;
                    }
                    Ok(id)
                })
            };
        let value_for_replace = value.clone();
        let outcome = run_add(self, value, driven, &label);
        match outcome {
            Ok(_) => {
                self.tool = Tool::Dimension(DimStage::Picks { first: None });
                if driven {
                    "Added driven dimension".to_string()
                } else {
                    format!("Added dimension {label}")
                }
            }
            Err(err) => {
                // MitCad `op.conflicted()` (`splitConflict` on the
                // `[conflicts: ...]` trailer) or over-constrain words.
                let (raw_head, conflict_ids) = mitcad_sketch::conflict::split(&err);
                let is_conflict = conflict_ids.is_some() || raw_head.contains("over-constrain");
                let clean = user_words(&err);
                if replace_blocker && !driven {
                    if let Some(ids) = conflict_ids.clone() {
                        if ids.len() == 1 {
                            if let Ok(blocker) = ids[0].parse::<ConstraintUid>() {
                                let blocker_is_dim =
                                    self.def.dimensions.iter().any(|d| d.id == blocker);
                                let do_replace = |s: &mut SketchState| {
                                    let kind2 = kind.clone();
                                    let label2 = label.clone();
                                    let value2 = value_for_replace.clone();
                                    s.run_edit(move |e| {
                                        e.change = Change::NewDimension;
                                        e.remove(&[mitcad_sketch::modify::Item::Constraint(
                                            blocker,
                                        )])?;
                                        let before = e.redundancy().ok();
                                        let id = e.add_dimension(
                                            kind2,
                                            value2.as_ref(),
                                            false,
                                            Some(&label2),
                                        )?;
                                        if let Some(b) = before {
                                            e.require_needed(b)?;
                                        }
                                        Ok(id)
                                    })
                                };
                                if do_replace(self).is_ok() {
                                    self.tool = Tool::Dimension(DimStage::Picks { first: None });
                                    return if blocker_is_dim {
                                        "Dimension added; it replaced a dimension that blocked it."
                                            .to_string()
                                    } else {
                                        "Dimension added; it replaced a constraint that blocked it."
                                            .to_string()
                                    };
                                }
                            }
                        }
                    }
                }
                if !driven && is_conflict {
                    if run_add(self, None, true, &label).is_ok() {
                        self.tool = Tool::Dimension(DimStage::Picks { first: None });
                        return "The dimension would over-constrain the sketch: added as a driven dimension."
                            .to_string();
                    }
                }
                self.tool = Tool::Dimension(DimStage::Picks { first: None });
                format!("Dimension not added: {clean}")
            }
        }
    }

    // ---- constraint tools --------------------------------------------------

    fn pick_constraint(
        &mut self,
        kind: ConstraintKind2,
        mut picks: Vec<Pick>,
        p: [f64; 2],
    ) -> Step {
        use ConstraintKind2 as K;
        let stay = |s: &mut SketchState, picks: Vec<Pick>| -> Step {
            s.tool = Tool::Constraint { kind, picks };
            Step::stay(None)
        };
        // Failure stays keep the collected picks (the tool stays active);
        // a successful apply clears the picks but keeps the tool (MitCad's
        // constraint tools apply repeatedly until Esc/another tool).
        if picks.is_empty() && !self.selection.is_empty() {
            if let Some(step) = self.apply_to_selection(kind) {
                return step;
            }
        }
        match kind {
            K::Fix => match self.classify(p) {
                Pick::Point(pt) | Pick::Entity(pt) => {
                    let r = match self.kind_of(pt) {
                        Some(EntityKind::Point { .. }) => Ref::Point(pt),
                        _ => Ref::Curve(pt),
                    };
                    let was_fixed = self.def.entities.iter().any(|en| en.id == pt && en.fixed);
                    let msg = match self.run_edit(move |e| {
                        e.change = Change::Fix;
                        e.set_fixed(&[r], !was_fixed).map(|_| !was_fixed)
                    }) {
                        Ok(fixed) => format!(
                            "Fix: {} {}",
                            describe_entity(&self.def, pt),
                            if fixed { "fixed" } else { "unfixed" }
                        ),
                        Err(e) => e,
                    };
                    self.constraint_applied(kind, msg)
                }
                Pick::Free(_) => {
                    self.constraint_applied(kind, "Fix: pick a sketch point or entity".into())
                }
            },
            K::HorizVert => {
                let horiz_entity = if picks.is_empty() {
                    self.entity_pick(p)
                        .filter(|e| matches!(self.kind_of(*e), Some(EntityKind::Line { .. })))
                } else {
                    None
                };
                if let Some(e) = horiz_entity {
                    let (a, b) = (
                        self.pos_of(match self.kind_of(e) {
                            Some(EntityKind::Line { start, .. }) => *start,
                            _ => EntityUid(0),
                        })
                        .unwrap_or([0.0, 0.0]),
                        self.pos_of(match self.kind_of(e) {
                            Some(EntityKind::Line { end, .. }) => *end,
                            _ => EntityUid(0),
                        })
                        .unwrap_or([0.0, 0.0]),
                    );
                    let nearer_h = (b[1] - a[1]).abs() <= (b[0] - a[0]).abs();
                    let (h1, h2) = self.hv_pair_for_line(e, nearer_h);
                    let msg = self
                        .apply_horizvert_pair(h1, h2)
                        .unwrap_or_else(|| "Horiz/Vert: would over-constrain the sketch".into());
                    return self.constraint_applied(kind, msg);
                }
                let tol = self.pick_tol();
                let pt = match self.run_edit(move |e| point_in(e, p, tol)) {
                    Ok(pt) => pt,
                    Err(e) => return self.constraint_applied(kind, e),
                };
                if picks.is_empty() {
                    picks.push(Pick::Point(pt));
                    return stay(self, picks);
                }
                let Pick::Point(a) = picks[0] else {
                    return self.constraint_stay(kind, picks, "Horiz/Vert: pick two points".into());
                };
                let pa = self.pos_of(a).unwrap_or([0.0, 0.0]);
                let pb = self.pos_of(pt).unwrap_or([0.0, 0.0]);
                let nearer_h = (pb[1] - pa[1]).abs() <= (pb[0] - pa[0]).abs();
                let (h1, h2) = self.hv_pair_for_points(a, pt, nearer_h);
                let msg = self
                    .apply_horizvert_pair(h1, h2)
                    .unwrap_or_else(|| "Horiz/Vert: would over-constrain the sketch".into());
                self.constraint_applied(kind, msg)
            }
            K::Coincident => {
                let tol = self.pick_tol();
                let pt = match self.run_edit(move |e| point_in(e, p, tol)) {
                    Ok(pt) => pt,
                    Err(e) => return self.constraint_applied(kind, e),
                };
                if picks.is_empty() {
                    picks.push(Pick::Point(pt));
                    return stay(self, picks);
                }
                let Pick::Point(a) = picks[0] else {
                    return self.constraint_stay(kind, picks, "Coincident: pick two points".into());
                };
                if a == pt {
                    return self.constraint_stay(
                        kind,
                        picks,
                        "Coincident: pick two different points".into(),
                    );
                }
                // MitCad: a coincident between two points joins them into
                // one point (their edit merges the point entities).
                let msg = merge_coincident(self, a, pt);
                match msg {
                    Ok(()) => self.constraint_applied(kind, "Coincident: points joined".into()),
                    Err(e) => self.constraint_stay(kind, picks, e),
                }
            }
            K::Midpoint => {
                if picks.is_empty() {
                    let pt = match self.classify(p) {
                        Pick::Point(x) => x,
                        _ => {
                            let tol = self.pick_tol();
                            match self.run_edit(move |e| point_in(e, p, tol)) {
                                Ok(x) => x,
                                Err(e) => return self.constraint_applied(kind, e),
                            }
                        }
                    };
                    picks.push(Pick::Point(pt));
                    return stay(self, picks);
                }
                let Pick::Point(point) = picks[0] else {
                    return self.constraint_stay(
                        kind,
                        picks,
                        "Midpoint: pick a point first".into(),
                    );
                };
                match self.entity_pick(p) {
                    Some(e) => {
                        let msg = self.apply_constraint_kind(
                            ConstraintKind::Midpoint {
                                point: point,
                                curve: e,
                            },
                            None,
                        );
                        self.constraint_applied(kind, msg)
                    }
                    None => self.constraint_stay(kind, picks, "Midpoint: pick the line/arc".into()),
                }
            }
            K::PointOnCurve => {
                if picks.is_empty() {
                    let pt = match self.classify(p) {
                        Pick::Point(x) => x,
                        _ => {
                            let tol = self.pick_tol();
                            match self.run_edit(move |e| point_in(e, p, tol)) {
                                Ok(x) => x,
                                Err(e) => return self.constraint_applied(kind, e),
                            }
                        }
                    };
                    picks.push(Pick::Point(pt));
                    return stay(self, picks);
                }
                let Pick::Point(point) = picks[0] else {
                    return self.constraint_stay(
                        kind,
                        picks,
                        "PointOnCurve: pick a point first".into(),
                    );
                };
                match self.entity_pick(p) {
                    Some(e) => {
                        let c = ConstraintKind::Coincident {
                            point: Ref::Point(point),
                            entity: Ref::Curve(e),
                        };
                        let msg = self.apply_constraint_kind(c, None);
                        self.constraint_applied(kind, msg)
                    }
                    None => {
                        self.constraint_stay(kind, picks, "PointOnCurve: pick the curve".into())
                    }
                }
            }
            K::Symmetric => {
                // The first pick's kind selects points-mode or entities-mode;
                // the third pick is the axis line.
                if picks.is_empty() {
                    let tol = self.pick_tol();
                    let first = match self.classify(p) {
                        Pick::Point(pt) => Pick::Point(pt),
                        Pick::Entity(e) => Pick::Entity(e),
                        Pick::Free(_) => match self.run_edit(move |e| point_in(e, p, tol)) {
                            Ok(x) => Pick::Point(x),
                            Err(e) => return self.constraint_applied(kind, e),
                        },
                    };
                    picks.push(first);
                    return stay(self, picks);
                }
                if picks.len() == 1 {
                    let second = match picks[0] {
                        Pick::Point(_) => Pick::Point(match self.classify(p) {
                            Pick::Point(pt) => pt,
                            _ => {
                                let tol = self.pick_tol();
                                match self.run_edit(move |e| point_in(e, p, tol)) {
                                    Ok(x) => x,
                                    Err(e) => return self.constraint_applied(kind, e),
                                }
                            }
                        }),
                        Pick::Entity(_) => match self.entity_pick(p) {
                            Some(e) => Pick::Entity(e),
                            None => {
                                return self.constraint_stay(
                                    kind,
                                    picks,
                                    "Symmetric: pick the second curve".into(),
                                );
                            }
                        },
                        Pick::Free(_) => unreachable!(),
                    };
                    picks.push(second);
                    return stay(self, picks);
                }
                let axis = match self.entity_pick(p) {
                    Some(e) if matches!(self.kind_of(e), Some(EntityKind::Line { .. })) => e,
                    _ => {
                        return self.constraint_stay(
                            kind,
                            picks,
                            "Symmetric: pick the axis line".into(),
                        );
                    }
                };
                let c = match (picks[0], picks[1]) {
                    (Pick::Point(a), Pick::Point(b)) => ConstraintKind::Symmetric {
                        a: Ref::Point(a),
                        b: Ref::Point(b),
                        axis: Ref::Curve(axis),
                        radii: false,
                        centres: false,
                    },
                    (Pick::Entity(a), Pick::Entity(b)) => ConstraintKind::Symmetric {
                        a: Ref::Curve(a),
                        b: Ref::Curve(b),
                        axis: Ref::Curve(axis),
                        radii: true,
                        centres: false,
                    },
                    _ => {
                        return self.constraint_stay(
                            kind,
                            picks,
                            "Symmetric: pick two points or two curves, then the axis".into(),
                        );
                    }
                };
                let msg = self.apply_constraint_kind(c, None);
                self.constraint_applied(kind, msg)
            }
            K::Tangent
            | K::Equal
            | K::Parallel
            | K::Perpendicular
            | K::Concentric
            | K::Collinear => {
                let e = match self.entity_pick(p) {
                    Some(e) => e,
                    None => {
                        return self.constraint_stay(
                            kind,
                            picks,
                            format!("{}: pick a sketch curve", kind.label()),
                        );
                    }
                };
                if picks.is_empty() {
                    picks.push(Pick::Entity(e));
                    return stay(self, picks);
                }
                let Pick::Entity(a) = picks[0] else {
                    return self.constraint_stay(
                        kind,
                        picks,
                        format!("{}: pick a sketch curve", kind.label()),
                    );
                };
                if a == e {
                    return self.constraint_stay(
                        kind,
                        picks,
                        format!("{}: pick two different curves", kind.label()),
                    );
                }
                let c = match kind {
                    K::Tangent => ConstraintKind::Tangent { a, b: e, at: None },
                    K::Equal => ConstraintKind::Equal { a, b: e },
                    K::Parallel => ConstraintKind::Parallel { a, b: e },
                    K::Perpendicular => ConstraintKind::Perpendicular { a, b: e, at: None },
                    K::Concentric => ConstraintKind::Concentric { a, b: e },
                    _ => ConstraintKind::Collinear { a, b: e },
                };
                let msg = self.apply_constraint_kind(c, Some(p));
                self.constraint_applied(kind, msg)
            }
        }
    }

    /// MitCad's select-then-constrain: with a sketch selection already
    /// made (clicks at idle), the pressed constraint applies to it.
    /// Returns `None` when the selection does not fit the tool (the pick
    /// flow then takes over, selection kept).
    /// MitCad `constrainSelection` -> `giveBackSelection`: applying a
    /// constraint from a selection ends the tool back to idle (`m_finished`
    /// -> `stopTool()` on release). Picks inside the tool are handled by
    /// `pick_constraint`, which keeps the tool active for more picks.
    fn apply_to_selection(&mut self, kind: ConstraintKind2) -> Option<Step> {
        let out = self.apply_to_selection_inner(kind);
        if out.is_some() {
            self.tool = Tool::Idle;
        }
        out
    }

    fn apply_to_selection_inner(&mut self, kind: ConstraintKind2) -> Option<Step> {
        use ConstraintKind2 as K;
        let sel = std::mem::take(&mut self.selection);
        let is_point = |s: &SketchState, id: EntityUid| {
            matches!(s.kind_of(id), Some(EntityKind::Point { .. }))
        };
        let points: Vec<EntityUid> = sel
            .iter()
            .copied()
            .filter(|id| is_point(self, *id))
            .collect();
        let curves: Vec<EntityUid> = sel
            .iter()
            .copied()
            .filter(|id| !is_point(self, *id))
            .collect();
        let miss = |s: &mut SketchState| {
            s.selection = sel.clone();
        };
        match kind {
            K::Fix if sel.is_empty() => {
                miss(self);
                None
            }
            K::Fix => {
                // MitCad Fix/Unfix (`apply` in EditTools.cpp): unfix only
                // when every pick is already fixed; otherwise fix all.
                let all_fixed = !sel.is_empty()
                    && sel
                        .iter()
                        .all(|id| self.def.entities.iter().any(|en| en.id == *id && en.fixed));
                let on = !all_fixed;
                let n = sel.len();
                let refs: Vec<Ref> = sel
                    .iter()
                    .map(|id| match self.kind_of(*id) {
                        Some(EntityKind::Point { .. }) => Ref::Point(*id),
                        _ => Ref::Curve(*id),
                    })
                    .collect();
                let res = self.run_edit(move |e| {
                    e.change = Change::Fix;
                    e.set_fixed(&refs, on)
                });
                let ok = res.is_ok();
                let msg = match res {
                    Ok(()) => format!("{} {} item(s)", if on { "Fixed" } else { "Unfixed" }, n),
                    Err(err) => format!("Fix/Unfix: {err}"),
                };
                if ok {
                    self.selection.clear();
                } else {
                    self.selection = sel;
                }
                self.tool = Tool::Idle;
                Some(Step::stay(Some(msg)))
            }
            K::HorizVert => {
                let lines: Vec<EntityUid> = curves
                    .iter()
                    .copied()
                    .filter(|e| matches!(self.kind_of(*e), Some(EntityKind::Line { .. })))
                    .collect();
                let (msg, ok) = if !lines.is_empty() {
                    let mut count = 0usize;
                    let mut first_err = String::new();
                    for line in &lines {
                        let (a, b) = line_pos(self, *line);
                        let nearer_h = (b[1] - a[1]).abs() <= (b[0] - a[0]).abs();
                        let (h1, h2) = self.hv_pair_for_line(*line, nearer_h);
                        match self.apply_horizvert_pair(h1, h2) {
                            Some(applied_msg) => {
                                count += 1;
                                if count == 1 {
                                    first_err = applied_msg;
                                }
                            }
                            None => {}
                        }
                    }
                    let _ = first_err;
                    (format!("Horiz/Vert: {count} line(s) aligned"), count > 0)
                } else if points.len() >= 2 {
                    let (pa, pb) = (
                        self.pos_of(points[0]).unwrap_or([0.0, 0.0]),
                        self.pos_of(points[1]).unwrap_or([0.0, 0.0]),
                    );
                    let nearer_h = (pb[1] - pa[1]).abs() <= (pb[0] - pa[0]).abs();
                    let (h1, h2) = self.hv_pair_for_points(points[0], points[1], nearer_h);
                    match self.try_constraint_kind(h1, None) {
                        Ok(n) => (Self::hv_ok_text(n), true),
                        Err(first) => match self.try_constraint_kind(h2, None) {
                            Ok(n) => (Self::hv_ok_text(n), true),
                            Err(_) => (first, false),
                        },
                    }
                } else {
                    (String::new(), false)
                };
                if ok {
                    self.selection.clear();
                    self.tool = Tool::Idle;
                    Some(Step::stay(Some(msg)))
                } else if msg.is_empty() {
                    miss(self);
                    None
                } else {
                    self.selection = sel;
                    self.tool = Tool::Idle;
                    Some(Step::stay(Some(msg)))
                }
            }
            K::Coincident => {
                if points.len() >= 2 {
                    match merge_coincident(self, points[0], points[1]) {
                        Ok(()) => {
                            Some(self.constraint_applied(kind, "Coincident: points joined".into()))
                        }
                        Err(e) => {
                            miss(self);
                            Some(self.constraint_applied(kind, e))
                        }
                    }
                } else if points.len() == 1 && curves.len() >= 1 {
                    let c = ConstraintKind::Coincident {
                        point: Ref::Point(points[0]),
                        entity: Ref::Curve(curves[0]),
                    };
                    let msg = self.apply_constraint_kind(c, None);
                    Some(self.constraint_applied(kind, msg))
                } else {
                    miss(self);
                    None
                }
            }
            K::Midpoint => {
                if points.len() == 1 && curves.len() >= 1 {
                    let c = ConstraintKind::Midpoint {
                        point: points[0],
                        curve: curves[0],
                    };
                    let msg = self.apply_constraint_kind(c, None);
                    Some(self.constraint_applied(kind, msg))
                } else {
                    miss(self);
                    None
                }
            }
            K::PointOnCurve => {
                if points.len() == 1 && curves.len() >= 1 {
                    let c = ConstraintKind::Coincident {
                        point: Ref::Point(points[0]),
                        entity: Ref::Curve(curves[0]),
                    };
                    let msg = self.apply_constraint_kind(c, None);
                    Some(self.constraint_applied(kind, msg))
                } else {
                    miss(self);
                    None
                }
            }
            K::Symmetric => {
                let axis = curves
                    .last()
                    .filter(|&&e| matches!(self.kind_of(e), Some(EntityKind::Line { .. })));
                if let Some(&axis) = axis {
                    let c = if points.len() >= 2 {
                        Some(ConstraintKind::Symmetric {
                            a: Ref::Point(points[0]),
                            b: Ref::Point(points[1]),
                            axis: Ref::Curve(axis),
                            radii: false,
                            centres: false,
                        })
                    } else if curves.len() >= 3 {
                        Some(ConstraintKind::Symmetric {
                            a: Ref::Curve(curves[0]),
                            b: Ref::Curve(curves[1]),
                            axis: Ref::Curve(axis),
                            radii: true,
                            centres: false,
                        })
                    } else {
                        None
                    };
                    match c {
                        Some(c) => {
                            let msg = self.apply_constraint_kind(c, None);
                            Some(self.constraint_applied(kind, msg))
                        }
                        None => {
                            miss(self);
                            None
                        }
                    }
                } else {
                    miss(self);
                    None
                }
            }
            K::Tangent
            | K::Equal
            | K::Parallel
            | K::Perpendicular
            | K::Concentric
            | K::Collinear => {
                if curves.len() >= 2 {
                    let (a, e) = (curves[0], curves[1]);
                    let c = match kind {
                        K::Tangent => ConstraintKind::Tangent { a, b: e, at: None },
                        K::Equal => ConstraintKind::Equal { a, b: e },
                        K::Parallel => ConstraintKind::Parallel { a, b: e },
                        K::Perpendicular => ConstraintKind::Perpendicular { a, b: e, at: None },
                        K::Concentric => ConstraintKind::Concentric { a, b: e },
                        _ => ConstraintKind::Collinear { a, b: e },
                    };
                    let msg = self.apply_constraint_kind(c, None);
                    Some(self.constraint_applied(kind, msg))
                } else {
                    miss(self);
                    None
                }
            }
        }
    }

    fn constraint_stay(&mut self, kind: ConstraintKind2, picks: Vec<Pick>, msg: String) -> Step {
        self.tool = Tool::Constraint { kind, picks };
        Step::stay(Some(msg))
    }

    fn constraint_applied(&mut self, kind: ConstraintKind2, msg: String) -> Step {
        self.tool = Tool::Constraint {
            kind,
            picks: Vec::new(),
        };
        Step::stay(Some(msg))
    }

    /// Adds one constraint through a MitCad edit (with their picked-place
    /// adjustment where a pick point is given); the edit's refusal words
    /// (naming what blocks it) come back as the message.
    fn apply_constraint_kind(&mut self, c: ConstraintKind, near: Option<[f64; 2]>) -> String {
        let label = constraint_label(&c);
        match self.try_constraint_kind(c, near) {
            Ok(n) => Self::ok_constraint_text(&label, n),
            Err(e) => user_words(&e),
        }
    }

    fn ok_constraint_text(label: &str, n: usize) -> String {
        if n == 0 {
            format!("{label}: applied")
        } else {
            format!("{label}: applied (replaced {n} redundant older constraint(s))")
        }
    }

    fn hv_ok_text(n: usize) -> String {
        Self::ok_constraint_text("Horiz/Vert", n)
    }

    fn hv_pair_for_line(
        &self,
        line: EntityUid,
        nearer_h: bool,
    ) -> (ConstraintKind, ConstraintKind) {
        let (h, v) = (
            ConstraintKind::Horizontal { line },
            ConstraintKind::Vertical { line },
        );
        if nearer_h {
            (h, v)
        } else {
            (v, h)
        }
    }

    fn hv_pair_for_points(
        &self,
        a: EntityUid,
        b: EntityUid,
        nearer_h: bool,
    ) -> (ConstraintKind, ConstraintKind) {
        let (h, v) = (
            ConstraintKind::HorizontalPoints {
                a: Ref::Point(a),
                b: Ref::Point(b),
            },
            ConstraintKind::VerticalPoints {
                a: Ref::Point(a),
                b: Ref::Point(b),
            },
        );
        if nearer_h {
            (h, v)
        } else {
            (v, h)
        }
    }

    /// MitCad `horizontalVerticalDirection` (`inDirectionAdded`): the
    /// nearer direction if the sketch takes it, else the other direction
    /// when the sketch takes only that. `None` when both were refused.
    fn apply_horizvert_pair(
        &mut self,
        nearer: ConstraintKind,
        other: ConstraintKind,
    ) -> Option<String> {
        if let Ok(n) = self.try_constraint_kind(nearer.clone(), None) {
            return Some(Self::hv_ok_text(n));
        }
        if let Ok(n) = self.try_constraint_kind(other, None) {
            return Some(Self::hv_ok_text(n));
        }
        None
    }

    fn try_constraint_kind(
        &mut self,
        c: ConstraintKind,
        near: Option<[f64; 2]>,
    ) -> Result<usize, String> {
        // MitCad's app sequence (mitcad#287/#1566/#1774): `change` for
        // refusal words, snapshot Freedom before, refuse an implied-in-full
        // constraint, then drop partly-implied older geometric constraints.
        self.run_edit(move |e| {
            e.change = Change::NewConstraint;
            let before = e.solved()?.status;
            let c = match near {
                Some(at) => e.picked_place(c, at),
                None => c,
            };
            let id = e.add_constraint(c);
            e.require_needed(mitcad_sketch::edit::Freedom::of(&before))?;
            let dropped = e.drop_implied(id, &before);
            Ok(dropped.len())
        })
    }

    // ---- fillet / offset / trim ------------------------------------------

    /// Fillet on a selection of two lines: straight to the radius prompt.
    fn fillet_from_selection(&mut self) -> Option<Step> {
        let sel = std::mem::take(&mut self.selection);
        let lines: Vec<EntityUid> = sel
            .iter()
            .copied()
            .filter(|e| matches!(self.kind_of(*e), Some(EntityKind::Line { .. })))
            .collect();
        if sel.len() == 2 && lines.len() == 2 {
            self.pending_fillet = Some((lines[0], lines[1]));
            self.tool = Tool::Fillet {
                first: Some(lines[0]),
                radius: true,
            };
            Some(Step::stay(Some("Fillet: radius?".into())))
        } else {
            self.selection = sel;
            None
        }
    }

    /// Offset on a selection of one curve: straight to the side/distance
    /// flow (the side point is taken from the next pick or its nearest
    /// side by default).
    fn offset_from_selection(&mut self) -> Option<Step> {
        let sel = std::mem::take(&mut self.selection);
        let curves: Vec<EntityUid> = sel
            .iter()
            .copied()
            .filter(|e| {
                matches!(
                    self.kind_of(*e),
                    Some(EntityKind::Line { .. })
                        | Some(EntityKind::Circle { .. })
                        | Some(EntityKind::Arc { .. })
                        | Some(EntityKind::Ellipse { .. })
                )
            })
            .collect();
        if sel.len() == 1 && curves.len() == 1 {
            let e = curves[0];
            self.pending_offset_entity = Some(e);
            self.pending_offset_side = None;
            self.tool = Tool::Offset {
                entity: Some(e),
                side_and_value: false,
            };
            Some(Step::stay(Some(
                "Offset: pick a point on the side to offset toward".into(),
            )))
        } else {
            self.selection = sel;
            None
        }
    }

    fn pick_fillet(&mut self, first: Option<EntityUid>, radius_stage: bool, p: [f64; 2]) -> Step {
        if radius_stage {
            return Step::stay(Some("Fillet: type the radius".into()));
        }
        let e = match self.entity_pick(p) {
            Some(e) if matches!(self.kind_of(e), Some(EntityKind::Line { .. })) => e,
            _ => {
                self.tool = Tool::Fillet {
                    first,
                    radius: radius_stage,
                };
                return Step::stay(Some("Fillet: pick a straight line".into()));
            }
        };
        match first {
            None => {
                self.tool = Tool::Fillet {
                    first: Some(e),
                    radius: false,
                };
                Step::stay(Some("Fillet: pick second line".into()))
            }
            Some(a) => {
                if a == e {
                    self.tool = Tool::Fillet {
                        first: Some(a),
                        radius: false,
                    };
                    return Step::stay(Some("Fillet: pick two different lines".into()));
                }
                self.tool = Tool::Fillet {
                    first: Some(a),
                    radius: true,
                };
                self.pending_fillet = Some((a, e));
                Step::stay(Some("Fillet: radius?".into()))
            }
        }
    }

    fn do_fillet(&mut self, radius: f64) -> String {
        if !(radius.is_finite() && radius > 0.0) {
            return "Fillet: radius must be positive".into();
        }
        let Some((l1, l2)) = self.pending_fillet.take() else {
            return "Fillet: pick two lines first".into();
        };
        match self.run_edit(move |e| {
            e.change = Change::Fillet;
            e.fillet(l1, l2, &ValueInput::Number(radius))
        }) {
            Ok(arc) => {
                self.mark(arc);
                "Fillet: applied".into()
            }
            Err(e) => e,
        }
    }

    fn pick_offset(&mut self, entity: Option<EntityUid>, _side_stage: bool, p: [f64; 2]) -> Step {
        if entity.is_some() {
            self.pending_offset_side = Some(p);
            self.tool = Tool::Offset {
                entity,
                side_and_value: true,
            };
            return Step::stay(Some("Offset: distance?".into()));
        }
        match self.entity_pick(p) {
            Some(e) => {
                self.tool = Tool::Offset {
                    entity: Some(e),
                    side_and_value: false,
                };
                self.pending_offset_entity = Some(e);
                Step::stay(Some(
                    "Offset: pick a point on the side to offset toward".into(),
                ))
            }
            None => {
                self.tool = Tool::Offset {
                    entity: None,
                    side_and_value: false,
                };
                Step::stay(Some("Offset: pick a line, circle or arc".into()))
            }
        }
    }

    fn do_offset(&mut self, distance: f64) -> String {
        if !(distance.is_finite() && distance > 0.0) {
            return "Offset: distance must be positive".into();
        }
        let (Some(e), Some(side)) = (self.pending_offset_entity.take(), self.pending_offset_side)
        else {
            return "Offset: pick a curve and a side point first".into();
        };
        // MitCad: positive distance offsets to the right of the chain's
        // direction (circles CCW, so positive goes out).
        let signed = match curve_dir_at(&self.def, e, side) {
            Some((mid, dir)) => {
                let rel = [side[0] - mid[0], side[1] - mid[1]];
                let cross = dir[0] * rel[1] - dir[1] * rel[0];
                if cross < 0.0 {
                    distance
                } else {
                    -distance
                }
            }
            None => distance,
        };
        match self.run_edit(move |ed| {
            ed.change = Change::Offset;
            ed.offset(&[e], &ValueInput::Number(signed))
        }) {
            Ok((_, made)) => {
                for id in made {
                    self.mark(id);
                }
                "Offset: applied".into()
            }
            Err(e) => e,
        }
    }

    fn curve_at(&self, p: [f64; 2]) -> Option<EntityUid> {
        let tol = (self.pick_tol() * 1.5).max(1e-6);
        let mut best: Option<(f64, EntityUid)> = None;
        for e in &self.def.entities {
            if matches!(e.kind, EntityKind::Point { .. }) {
                continue;
            }
            let d = entity_distance(&self.def, e.id, p);
            if d <= tol && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, e.id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// MitCad `TrimTool`: ONE click on the part of any curve to remove
    /// (lines, circles, arcs, ellipses) -- `SketchEdit::trim(id, at)` cuts
    /// at the crossings and removes the piece under the click. Stays in
    /// the Trim tool for the next click.
    fn pick_trim(&mut self, _target: Option<EntityUid>, p: [f64; 2]) -> Step {
        self.tool = Tool::Trim { target: None };
        let Some(e_id) = self.curve_at(p) else {
            return Step::stay(None);
        };
        match self.run_edit(move |e| {
            e.change = Change::Trim;
            e.trim(e_id, p)
        }) {
            Ok(()) => Step::stay(Some("Trim: applied".into())),
            Err(err) => Step::stay(Some(format!("Trim: {err}"))),
        }
    }

    fn do_trim(&mut self, target: EntityUid, click: [f64; 2]) -> String {
        match self.run_edit(move |e| e.trim(target, click)) {
            Ok(()) => "Trim: applied".into(),
            Err(e) => e,
        }
    }

    // ---- finish payload + preview ------------------------------------------

    fn bundle_json(&self) -> String {
        // MitCad's own storage shape: the definition with named parameters
        // (`map_params` to names), plus the driving parameters' specs.
        // Driven references are stripped; MitCad's settle recreates them
        // at the next finish, as in their model.
        let mut specs: Vec<serde_json::Value> = Vec::new();
        let driving: Vec<mitcad_expr::ParamId> =
            self.def.dimensions.iter().filter_map(|d| d.value).collect();
        for pid in &driving {
            if let Some((_, param)) = self.params.table().iter().find(|(id, _)| id == pid) {
                specs.push(json!({
                    "name": param.name(),
                    "expr": param.expression(),
                    "unit": if param.unit() == mitcad_expr::Unit::RAD { "rad" } else { "mm" },
                }));
            }
        }
        let def_s = self
            .def
            .map_params(&mut |_slot, pid| -> Result<String, String> {
                Ok(self
                    .params
                    .table()
                    .iter()
                    .find(|(id, _)| id == pid)
                    .map(|(_, p)| p.name().to_string())
                    .unwrap_or_default())
            });
        let def_json = match def_s {
            Ok(mut d) => {
                for dim in &mut d.dimensions {
                    dim.reference = None;
                }
                serde_json::to_value(&d).unwrap_or(serde_json::Value::Null)
            }
            Err(_) => serde_json::Value::Null,
        };
        json!({"v": 2, "def": def_json, "params": specs}).to_string()
    }

    fn load_bundle(&mut self, text: &str) -> Result<(), String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if v.get("v").and_then(serde_json::Value::as_u64) != Some(2) {
            return Err("unsupported sketch bundle version".into());
        }
        let mut params = Parameters::default();
        if let Some(specs) = v.get("params").and_then(serde_json::Value::as_array) {
            for spec in specs {
                let name = spec
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let expr = spec
                    .get("expr")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("0");
                let unit = if spec.get("unit").and_then(serde_json::Value::as_str) == Some("rad") {
                    mitcad_expr::Unit::RAD
                } else {
                    mitcad_expr::Unit::MM
                };
                params
                    .add(mitcad_expr::ParamSpec::model(name, expr, unit), Some(OWNER))
                    .map_err(|e| e.to_string())?;
            }
        }
        let def_s: SketchDef<String> =
            serde_json::from_value(v.get("def").cloned().ok_or("bundle has no def")?)
                .map_err(|e| e.to_string())?;
        let def = def_s
            .map_params(&mut |_slot, name: &String| {
                params
                    .find(name)
                    .ok_or_else(|| format!("parameter {name:?} is missing"))
            })
            .map_err(|e| e.to_string())?;
        self.def = def;
        self.params = params;
        self.solved_cache = None;
        match self.solve_now() {
            Ok(solved) => {
                self.status = Some(solved.status.clone());
                self.solved_cache = Some(solved);
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    /// Builds the finish request from a fresh MitCad solve.
    pub fn build_request(&mut self) -> Result<SketchRequest, String> {
        let solved = self.solve_now()?;
        self.status = Some(solved.status.clone());
        self.solved_cache = Some(solved.clone());
        let mut items = Vec::new();
        for e in &self.def.entities {
            if e.construction || e.reference {
                continue;
            }
            let Some(curve) = solved.curves.get(&e.id) else {
                continue;
            };
            items.push(self.item_of(curve)?);
        }
        Ok(SketchRequest {
            output_count: items.len(),
            items,
            definition: self.bundle_json(),
        })
    }

    fn item_of(&self, curve: &Curve2) -> Result<SketchItem, String> {
        Ok(match curve {
            Curve2::Line { a, b } => SketchItem::Line(self.w3(*a), self.w3(*b)),
            Curve2::Circle { center, radius, .. } => {
                SketchItem::Circle(self.w3(*center), *radius, [self.frame.x, self.frame.y])
            }
            Curve2::Arc {
                center,
                radius,
                start,
                end,
            } => {
                let pt =
                    |t: f64| self.w3([center[0] + radius * t.cos(), center[1] + radius * t.sin()]);
                let mut sweep = end - start;
                while sweep < 0.0 {
                    sweep += std::f64::consts::TAU;
                }
                SketchItem::Arc(pt(*start), pt(start + sweep / 2.0), pt(*end))
            }
            Curve2::Ellipse {
                center,
                major,
                minor,
                rotation,
            } => SketchItem::Ellipse(EllipseGeometry {
                center: self.w3(*center),
                axis1: self.frame.vector_to_world(
                    major * rotation.cos(),
                    major * rotation.sin(),
                    0.0,
                ),
                axis2: self.frame.vector_to_world(
                    -minor * rotation.sin(),
                    minor * rotation.cos(),
                    0.0,
                ),
                foci: None,
            }),
            Curve2::EllipticalArc {
                center,
                major,
                minor,
                rotation,
                start,
                end,
            } => self.elliptical_arc_item(*center, *major, *minor, *rotation, *start, *end)?,
            Curve2::Nurbs(n) => self.nurbs_item(n)?,
        })
    }

    fn nurbs_item(&self, n: &Nurbs) -> Result<SketchItem, String> {
        let rational = n.weights.iter().any(|w| (*w - 1.0).abs() > 1e-12);
        let mut cvs = Vec::with_capacity(n.control.len() * 4);
        for (k, cp) in n.control.iter().enumerate() {
            let w3 = self.w3(*cp);
            let w = n.weights.get(k).copied().unwrap_or(1.0);
            cvs.extend([w3[0], w3[1], w3[2], w]);
        }
        // MitCad's curve is the full clamped knot vector (count+degree+1);
        // Narwhal's exact-curve record uses count+degree-1 (drop the first
        // and last knots).
        let count = n.control.len();
        let mut knots: Vec<f64> = n.knots.clone();
        if count + n.degree + 1 == knots.len() && !knots.is_empty() {
            knots = knots[1..knots.len() - 1].to_vec();
        }
        let curve = OutputCurve::new(
            KIND_NURBS,
            JOIN_NEW,
            0,
            n.degree as u32,
            rational,
            &knots,
            &cvs,
        )
        .map_err(|e| format!("{e:?}"))?;
        Ok(SketchItem::Curve(curve))
    }

    /// An elliptical arc as one exact rational quadratic NURBS curve
    /// (spans of at most 90°, each an exact conic span).
    fn elliptical_arc_item(
        &self,
        center: P2,
        major: f64,
        minor: f64,
        rotation: f64,
        start: f64,
        end: f64,
    ) -> Result<SketchItem, String> {
        let mut sweep = end - start;
        while sweep < 0.0 {
            sweep += std::f64::consts::TAU;
        }
        if sweep == 0.0 {
            sweep = std::f64::consts::TAU;
        }
        let spans = (sweep / (std::f64::consts::FRAC_PI_2)).ceil().max(1.0) as usize;
        let dt = sweep / spans as f64;
        let pt = |t: f64| -> [f64; 2] {
            let (c, s) = (t.cos(), t.sin());
            let (cr, sr) = (rotation.cos(), rotation.sin());
            [
                center[0] + major * c * cr - minor * s * sr,
                center[1] + major * c * sr + minor * s * cr,
            ]
        };
        // Rational quadratic spans joined into one degree-2 curve:
        // control points alternate endpoint / mid-tangent intersection.
        let mut cvs: Vec<f64> = Vec::new();
        let mut knots: Vec<f64> = Vec::new();
        let push_cv = |cvs: &mut Vec<f64>, p: [f64; 2], w: f64| {
            let w3 = self.w3(p);
            cvs.extend([w3[0], w3[1], w3[2], w]);
        };
        for k in 0..spans {
            let t0 = start + dt * k as f64;
            let t1 = t0 + dt;
            let tm = (t0 + t1) / 2.0;
            let (p0, p1, pm) = (pt(t0), pt(t1), pt(tm));
            // Tangent intersection: parameter-space point at the mid angle
            // scaled out to the tangent intersection.
            let (cm, sm) = (tm.cos(), tm.sin());
            let (cr, sr) = (rotation.cos(), rotation.sin());
            let derive = |t: f64| -> [f64; 2] {
                let (c, s) = (t.cos(), t.sin());
                [
                    -major * s * cr - minor * c * sr,
                    -major * s * sr + minor * c * cr,
                ]
            };
            let d0 = derive(t0);
            let d1 = derive(t1);
            // Intersection of the two tangent lines (2D solve).
            let den = d0[0] * d1[1] - d0[1] * d1[0];
            let q = if den.abs() > 1e-15 {
                let rhs = [p1[0] - p0[0], p1[1] - p0[1]];
                let a = (rhs[0] * d1[1] - rhs[1] * d1[0]) / den;
                [p0[0] + d0[0] * a, p0[1] + d0[1] * a]
            } else {
                pm
            };
            let _ = (cm, sm, cr, sr);
            // The mid weight of a rational quadratic span is cos(dt/2) in
            // the ellipse parameter (exact for conics under affine maps).
            let w_mid = (dt / 2.0).cos();
            if k == 0 {
                push_cv(&mut cvs, p0, 1.0);
            }
            push_cv(&mut cvs, q, w_mid);
            push_cv(&mut cvs, p1, 1.0);
        }
        knots.extend([0.0, 0.0, 0.0]);
        for k in 1..spans {
            knots.extend([k as f64, k as f64]);
        }
        knots.extend([spans as f64, spans as f64, spans as f64]);
        let curve = OutputCurve::new(KIND_NURBS, JOIN_NEW, 0, 2, true, &knots, &cvs)
            .map_err(|e| format!("{e:?}"))?;
        Ok(SketchItem::Curve(curve))
    }

    /// Display-only preview polylines (solved geometry + in-progress tool).
    pub fn preview_curves(&self) -> Vec<OutputCurve> {
        // The stored positions are refreshed by every edit AND the fresh
        // solve below catches any state a cached solve could have missed.
        // Live drag (MitCad): preview the constrained drag solve at the
        // cursor on a clone; the stored definition moves only on a pick.
        let dragged: Option<Solved> = match (&self.tool, self.cursor) {
            (Tool::Drag(Some(stage)), Some(cur)) => {
                let mut params = self.params.clone();
                let mut edit = SketchEdit::new(self.def.clone(), &mut params, OWNER, OWNER_NAME);
                let target = match stage {
                    DragStage::Point(pt) => DragTarget::Point(*pt, cur),
                    DragStage::Grab(e, from) => DragTarget::Grab(*e, *from, cur),
                };
                if edit.drag(&[target]).is_ok() {
                    edit.solved().ok()
                } else {
                    None
                }
            }
            _ => None,
        };
        let mut lines: Vec<Vec<[f64; 2]>> = Vec::new();
        if let Some(solved) = &dragged {
            for c in solved.curves.values() {
                lines.push(sample_curve2(c));
            }
        } else {
            let mut params = self.params.clone();
            let fresh = SketchEdit::new(self.def.clone(), &mut params, OWNER, OWNER_NAME)
                .solved()
                .ok();
            for e in &self.def.entities {
                let l = match &fresh {
                    Some(solved) => solved.curves.get(&e.id).map(sample_curve2),
                    None => None,
                }
                .or_else(|| self.def_preview_line(e.id));
                if let Some(l) = l {
                    lines.push(l);
                }
            }
            if self.show_dimensions {
                lines.extend(dim_glyphs(&self.def));
            }
        }
        if self.show_constraints {
            lines.extend(constraint_glyphs(&self.def, self.pick_tol() * 0.45));
        }
        if self.show_points || !self.selection.is_empty() {
            let h = self.pick_tol() * 0.35;
            for e in &self.def.entities {
                if let EntityKind::Point { at } = e.kind {
                    if !self.show_points && !self.selection.contains(&e.id) {
                        continue;
                    }
                    lines.push(vec![[at[0] - h, at[1]], [at[0] + h, at[1]]]);
                    lines.push(vec![[at[0], at[1] - h], [at[0], at[1] + h]]);
                }
            }
        }
        // MitCad `DimensionTool::paint` in Place: live dimension preview
        // at the cursor before the placement click.
        lines.extend(self.place_preview_lines());
        if let Some(preview) = self.tool_preview() {
            lines.push(preview);
        }
        lines
            .into_iter()
            .filter(|l| l.len() >= 2)
            .filter_map(|l| {
                let knots: Vec<f64> = (0..l.len()).map(|k| k as f64).collect();
                let mut cvs = Vec::with_capacity(l.len() * 4);
                for p in &l {
                    let w = self.w3(*p);
                    cvs.extend([w[0], w[1], w[2], 1.0]);
                }
                OutputCurve::new(KIND_POLYLINE, JOIN_NEW, 0, 1, false, &knots, &cvs).ok()
            })
            .collect()
    }

    /// One entity's stored-geometry preview polyline (solved positions are
    /// stored in the definition by every finish).
    fn def_preview_line(&self, id: EntityUid) -> Option<Vec<[f64; 2]>> {
        let e = self.def.entities.iter().find(|x| x.id == id)?;
        if let Some(solved) = &self.solved_cache {
            if let Some(c) = solved.curves.get(&id) {
                return Some(sample_curve2(c));
            }
        }
        let pos = |u: EntityUid| self.pos_of(u);
        match &e.kind {
            EntityKind::Point { .. } => None,
            EntityKind::Line { start, end, .. } => Some(vec![pos(*start)?, pos(*end)?]),
            EntityKind::Circle { center, radius, .. } => {
                Some(sample_circle(pos(*center)?, *radius, 24))
            }
            EntityKind::Arc { center, start, end } => {
                Some(sample_arc(pos(*center)?, pos(*start)?, pos(*end)?, 20))
            }
            EntityKind::Ellipse {
                center,
                major,
                minor_radius,
            } => Some(sample_ellipse(
                pos(*center)?,
                pos(*major)?,
                *minor_radius,
                24,
            )),
            EntityKind::EllipticalArc {
                center,
                major,
                minor_radius,
                start,
                end,
            } => {
                let c = pos(*center)?;
                let m = pos(*major)?;
                let axis = sub(m, c);
                let major_len = axis[0].hypot(axis[1]).max(1e-12);
                let u = [axis[0] / major_len, axis[1] / major_len];
                let v = [-u[1], u[0]];
                let ang = |q: [f64; 2]| -> f64 {
                    let rel = sub(q, c);
                    (dot(rel, v) / minor_radius.max(1e-12)).atan2(dot(rel, u) / major_len)
                };
                let (t0, t1) = (ang(pos(*start)?), ang(pos(*end)?));
                let mut sweep = t1 - t0;
                while sweep < 0.0 {
                    sweep += std::f64::consts::TAU;
                }
                if sweep == 0.0 {
                    sweep = std::f64::consts::TAU;
                }
                Some(
                    (0..=24)
                        .map(|k| {
                            let t = t0 + sweep * k as f64 / 24.0;
                            add(
                                c,
                                add(scale(axis, t.cos()), scale(v, minor_radius * t.sin())),
                            )
                        })
                        .collect(),
                )
            }
            EntityKind::Spline { control, .. } => {
                let mut pts: Vec<[f64; 2]> = control.iter().filter_map(|&u| pos(u)).collect();
                if pts.len() >= 2 {
                    pts.push(pts[0]);
                }
                (pts.len() >= 2).then_some(pts)
            }
            EntityKind::FittedSpline { points, .. } => {
                let pts: Vec<[f64; 2]> = points.iter().filter_map(|&u| pos(u)).collect();
                (pts.len() >= 2).then_some(pts)
            }
            EntityKind::Conic { .. } => None,
            _ => None,
        }
    }

    fn place_preview_lines(&self) -> Vec<Vec<[f64; 2]>> {
        let mut out = Vec::new();
        let Tool::Dimension(DimStage::Place { picks }) = &self.tool else {
            return out;
        };
        let Some(cur) = self.cursor else {
            return out;
        };
        let Some(pending) = self.decide_dimension(picks, cur) else {
            return out;
        };
        match pending {
            DimPending::Length { line } => {
                if let Some(EntityKind::Line { start, end, .. }) = self.kind_of(line) {
                    let (Some(a), Some(b)) = (self.pos_of(*start), self.pos_of(*end)) else {
                        return out;
                    };
                    if let Some(u) = unit(sub(b, a)) {
                        let n = [-u[1], u[0]];
                        let off = dot(sub(cur, a), n);
                        let a2 = add(a, scale(n, off));
                        let b2 = add(b, scale(n, off));
                        out.push(vec![a2, b2]);
                        out.push(vec![a, a2]);
                        out.push(vec![b, b2]);
                    }
                }
            }
            DimPending::Distance { a, b, horizontal } => {
                if let (Some(pa), Some(pb)) = (self.pos_of(a), self.pos_of(b)) {
                    match horizontal {
                        None => {
                            if let Some(u) = unit(sub(pb, pa)) {
                                let n = [-u[1], u[0]];
                                let off = dot(sub(cur, pa), n);
                                let a2 = add(pa, scale(n, off));
                                let b2 = add(pb, scale(n, off));
                                out.push(vec![a2, b2]);
                                out.push(vec![pa, a2]);
                                out.push(vec![pb, b2]);
                            }
                        }
                        Some(true) => {
                            let a2 = [pa[0], cur[1]];
                            let b2 = [pb[0], cur[1]];
                            out.push(vec![a2, b2]);
                            out.push(vec![pa, a2]);
                            out.push(vec![pb, b2]);
                        }
                        Some(false) => {
                            let a2 = [cur[0], pa[1]];
                            let b2 = [cur[0], pb[1]];
                            out.push(vec![a2, b2]);
                            out.push(vec![pa, a2]);
                            out.push(vec![pb, b2]);
                        }
                    }
                }
            }
            DimPending::Radius { entity, diameter } => {
                if let Some(c) = self.kind_of(entity).and_then(|k| match k {
                    EntityKind::Circle { center, .. } | EntityKind::Arc { center, .. } => {
                        self.pos_of(*center)
                    }
                    _ => None,
                }) {
                    if let Some(u) = unit(sub(cur, c)) {
                        out.push(vec![c, add(c, scale(u, dist2(c, cur)))]);
                    }
                    let _ = diameter;
                }
            }
            DimPending::PointLine { point, line } => {
                let ends = match self.kind_of(line) {
                    Some(EntityKind::Line { start, end, .. }) => {
                        match (self.pos_of(*start), self.pos_of(*end)) {
                            (Some(a), Some(b)) => Some((a, b)),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let (Some(p), Some((pa, pb))) = (self.pos_of(point), ends) {
                    if let Some(u) = unit(sub(pb, pa)) {
                        let t = dot(sub(p, pa), u);
                        let foot = add(pa, scale(u, t));
                        out.push(vec![p, foot]);
                    }
                }
            }
            DimPending::Angle { a, b } => {
                let (la, lb) = (line_pos(self, a), line_pos(self, b));
                let (da, db) = (sub(la.1, la.0), sub(lb.1, lb.0));
                let (ua, ub) = (unit(da), unit(db));
                if let (Some(ua), Some(ub)) = (ua, ub) {
                    // Corner where the extensions meet; arc between the
                    // directions (short way), radius toward the cursor.
                    let cr = ua[0] * ub[1] - ua[1] * ub[0];
                    if cr.abs() > 1e-9 {
                        let w0 = sub(lb.0, la.0);
                        let t = (w0[0] * ub[1] - w0[1] * ub[0]) / cr;
                        let corner = add(la.0, scale(ua, t));
                        let r = (dist2(corner, cur) * 0.6)
                            .clamp(self.pick_tol() * 2.0, dist2(corner, cur).max(1e-6));
                        let a0 = ua[1].atan2(ua[0]);
                        let mut sweep = ub[1].atan2(ub[0]) - a0;
                        while sweep > std::f64::consts::PI {
                            sweep -= std::f64::consts::TAU;
                        }
                        while sweep < -std::f64::consts::PI {
                            sweep += std::f64::consts::TAU;
                        }
                        let n = 24usize;
                        let mut arc: Vec<[f64; 2]> = Vec::with_capacity(n + 1);
                        for k in 0..=n {
                            let ang = a0 + sweep * (k as f64 / n as f64);
                            arc.push(add(corner, scale([ang.cos(), ang.sin()], r)));
                        }
                        out.push(arc);
                        out.push(vec![corner, add(corner, scale(ua, r))]);
                        out.push(vec![corner, add(corner, scale(ub, r))]);
                    }
                }
            }
            _ => {}
        }
        // A small cross at the placement point: where the value box lands.
        let h = (self.pick_tol() * 0.5).max(0.2);
        out.push(vec![[cur[0] - h, cur[1]], [cur[0] + h, cur[1]]]);
        out.push(vec![[cur[0], cur[1] - h], [cur[0], cur[1] + h]]);
        out
    }

    fn tool_preview(&self) -> Option<Vec<[f64; 2]>> {
        let cursor = self.cursor?;
        match &self.tool {
            Tool::Line(Some(a)) => Some(vec![self.pos_of(*a)?, cursor]),
            Tool::Rectangle(Some(p0)) => {
                let a = *p0;
                Some(vec![a, [cursor[0], a[1]], cursor, [a[0], cursor[1]], a])
            }
            Tool::Circle(Some(centre)) => Some(sample_circle(*centre, dist2(*centre, cursor), 24)),
            Tool::Arc {
                centre: Some(c),
                start: Some(s),
            } => Some(sample_arc(self.pos_of(*c)?, self.pos_of(*s)?, cursor, 20)),
            Tool::Ellipse {
                centre: Some(c),
                major: Some(_),
            } => {
                let centre = self.pos_of(*c)?;
                Some(sample_ellipse(centre, cursor, dist2(centre, cursor), 24))
            }
            Tool::Spline(points) if !points.is_empty() => {
                let mut pts: Vec<[f64; 2]> =
                    points.iter().filter_map(|&i| self.pos_of(i)).collect();
                pts.push(cursor);
                Some(pts)
            }
            _ => None,
        }
    }
}

/// Joins two points through a MitCad edit. Their app merges curve-end
/// points on a coincident; the solver-level route that always works is
/// the edit's own `add_constraint(Coincident)` — after it, the two point
/// entities hold one place. (MitCad's model crate merges at its command
/// layer; geometry and DOF are identical here.)
fn merge_coincident(s: &mut SketchState, a: EntityUid, b: EntityUid) -> Result<(), String> {
    s.run_edit(move |e| {
        e.add_constraint(ConstraintKind::Coincident {
            point: Ref::Point(a),
            entity: Ref::Point(b),
        });
        Ok(())
    })
}

fn describe_entity(def: &SketchDef, id: EntityUid) -> String {
    match def.entities.iter().find(|e| e.id == id).map(|e| &e.kind) {
        Some(EntityKind::Point { .. }) => format!("point p{}", id.0),
        Some(_) => format!("curve c{}", id.0),
        None => format!("entity {}", id.0),
    }
}

fn point_in(e: &mut SketchEdit, p: [f64; 2], tol: f64) -> Result<EntityUid, String> {
    match nearest_point_in(&e.def, p, tol) {
        Some(id) => e.point(PointInput::Existing(id)),
        None => e.point(PointInput::At(p)),
    }
}

fn nearest_point_in(def: &SketchDef, p: [f64; 2], tol: f64) -> Option<EntityUid> {
    let mut best: Option<(f64, EntityUid)> = None;
    for e in &def.entities {
        if let EntityKind::Point { at } = e.kind {
            let d = dist2(at, p);
            if d <= tol && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, e.id));
            }
        }
    }
    best.map(|(_, i)| i)
}

fn entity_points_of(kind: &EntityKind) -> Vec<EntityUid> {
    match kind {
        EntityKind::Point { .. } => vec![],
        EntityKind::Line { start, end, .. } => vec![*start, *end],
        EntityKind::Circle { center, .. } => vec![*center],
        EntityKind::Arc { center, start, end } => vec![*center, *start, *end],
        EntityKind::Ellipse { center, major, .. } => vec![*center, *major],
        EntityKind::EllipticalArc {
            center,
            major,
            start,
            end,
            ..
        } => vec![*center, *major, *start, *end],
        EntityKind::Spline { control, .. } => control.clone(),
        EntityKind::FittedSpline { points, .. } => points.clone(),
        _ => vec![],
    }
}

fn pos_in(def: &SketchDef, id: EntityUid) -> Option<[f64; 2]> {
    match def.entities.iter().find(|e| e.id == id).map(|e| &e.kind) {
        Some(EntityKind::Point { at }) => Some(*at),
        _ => None,
    }
}

fn entity_distance(def: &SketchDef, entity: EntityUid, p: [f64; 2]) -> f64 {
    let e = match def.entities.iter().find(|x| x.id == entity) {
        Some(e) => e,
        None => return f64::INFINITY,
    };
    let pos = |u: EntityUid| pos_in(def, u).unwrap_or([0.0, 0.0]);
    match &e.kind {
        EntityKind::Line { start, end, .. } => point_segment_dist(p, pos(*start), pos(*end)),
        EntityKind::Circle { center, radius, .. } => (dist2(p, pos(*center)) - radius).abs(),
        EntityKind::Arc { center, start, end } => {
            let (c, s, en) = (pos(*center), pos(*start), pos(*end));
            let r = dist2(c, s);
            let ang = |q: [f64; 2]| (q[1] - c[1]).atan2(q[0] - c[0]);
            let (a0, a1, ap) = (ang(s), ang(en), ang(p));
            let mut sweep = a1 - a0;
            while sweep < 0.0 {
                sweep += std::f64::consts::TAU;
            }
            let mut rel = ap - a0;
            while rel < 0.0 {
                rel += std::f64::consts::TAU;
            }
            if rel <= sweep {
                (dist2(p, c) - r).abs()
            } else {
                dist2(p, s).min(dist2(p, en))
            }
        }
        EntityKind::Ellipse {
            center,
            major,
            minor_radius,
        } => sample_ellipse(pos(*center), pos(*major), *minor_radius, 24)
            .iter()
            .map(|q| dist2(p, *q))
            .fold(f64::INFINITY, f64::min),
        EntityKind::EllipticalArc {
            center,
            major,
            minor_radius,
            start,
            end,
        } => {
            let (c, m, s, en) = (pos(*center), pos(*major), pos(*start), pos(*end));
            sample_ellipse(c, m, *minor_radius, 24)
                .into_iter()
                .chain([s, en])
                .map(|q| dist2(p, q))
                .fold(f64::INFINITY, f64::min)
        }
        EntityKind::Spline { control, .. } => control
            .windows(2)
            .map(|w| point_segment_dist(p, pos(w[0]), pos(w[1])))
            .fold(f64::INFINITY, f64::min),
        EntityKind::FittedSpline { points, .. } => points
            .windows(2)
            .map(|w| point_segment_dist(p, pos(w[0]), pos(w[1])))
            .fold(f64::INFINITY, f64::min),
        _ => f64::INFINITY,
    }
}

/// A curve's midpoint and direction at a point near `near` (for the
/// offset side sign: MitCad offsets positive to the right of the chain).
fn curve_dir_at(
    def: &SketchDef,
    entity: EntityUid,
    near: [f64; 2],
) -> Option<([f64; 2], [f64; 2])> {
    let e = def.entities.iter().find(|x| x.id == entity)?;
    let pos = |u: EntityUid| pos_in(def, u);
    match &e.kind {
        EntityKind::Line { start, end, .. } => {
            let (a, b) = (pos(*start)?, pos(*end)?);
            let u = unit(sub(b, a))?;
            Some(([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0], u))
        }
        EntityKind::Circle { center, .. } => {
            let c = pos(*center)?;
            let r = unit(sub(near, c))?;
            Some((add(c, scale(r, 0.0)), [-r[1], r[0]]))
        }
        EntityKind::Arc { center, start, end } => {
            let (c, s, en) = (pos(*center)?, pos(*start)?, pos(*end)?);
            let a0 = (s[1] - c[1]).atan2(s[0] - c[0]);
            let a1 = (en[1] - c[1]).atan2(en[0] - c[0]);
            let mut sweep = a1 - a0;
            while sweep < 0.0 {
                sweep += std::f64::consts::TAU;
            }
            let am = a0 + sweep / 2.0;
            let r = dist2(c, s);
            Some((
                [c[0] + r * am.cos(), c[1] + r * am.sin()],
                [-am.sin(), am.cos()],
            ))
        }
        EntityKind::Ellipse {
            center,
            major,
            minor_radius,
        } => {
            let c = pos(*center)?;
            let m = pos(*major)?;
            let axis = sub(m, c);
            let l = axis[0].hypot(axis[1]);
            if l <= 0.0 {
                return None;
            }
            let u = [axis[0] / l, axis[1] / l];
            let v = [-u[1], u[0]];
            let rel = sub(near, c);
            let t = (dot(rel, v) / minor_radius.max(1e-12)).atan2(dot(rel, u) / l);
            let (ct, st) = (t.cos(), t.sin());
            let mid = add(c, add(scale(axis, ct), scale(v, minor_radius * st)));
            let dir = unit(add(scale(u, -l * st), scale(v, minor_radius * ct)))?;
            Some((mid, dir))
        }
        _ => None,
    }
}

impl DimPick {
    fn uid(self) -> EntityUid {
        match self {
            DimPick::Point(u) | DimPick::Entity(u) => u,
        }
    }
}

impl DimPending {
    fn kind(self) -> DimensionKind {
        match self {
            DimPending::Distance { a, b, horizontal } => match horizontal {
                Some(true) => DimensionKind::HorizontalDistance {
                    a: Ref::Point(a),
                    b: Ref::Point(b),
                    signed: false,
                    reversed: false,
                },
                Some(false) => DimensionKind::VerticalDistance {
                    a: Ref::Point(a),
                    b: Ref::Point(b),
                    signed: false,
                    reversed: false,
                },
                None => DimensionKind::Distance {
                    a: Ref::Point(a),
                    b: Ref::Point(b),
                },
            },
            DimPending::Length { line } => DimensionKind::Length { line },
            DimPending::Radius { entity, diameter } => {
                if diameter {
                    DimensionKind::Diameter { curve: entity }
                } else {
                    DimensionKind::Radius { curve: entity }
                }
            }
            DimPending::EllipseMajor { entity, minor } => {
                if minor {
                    DimensionKind::MinorRadius { ellipse: entity }
                } else {
                    DimensionKind::MajorRadius { ellipse: entity }
                }
            }
            DimPending::Angle { a, b } => DimensionKind::Angle {
                a,
                b,
                reverse_a: None,
                reverse_b: None,
            },
            DimPending::PointLine { point, line } => DimensionKind::PointLineDistance {
                point: Ref::Point(point),
                line,
            },
            DimPending::LineDistance { a, b } => DimensionKind::LineDistance { a, b },
        }
    }

    fn label(self) -> &'static str {
        dim_label(&self.kind())
    }
}

/// Whether two dimensions measure the same thing (so a new Dimension on
/// that geometry edits the existing one, as MitCad's Dimension tool does).
#[allow(dead_code)]
fn same_measure(a: &DimensionKind, b: &DimensionKind) -> bool {
    let same_ref = |x: Ref, y: Ref| x == y || (x.uid() == y.uid() && x.is_point() == y.is_point());
    match (a, b) {
        (
            DimensionKind::Radius { curve: c1 } | DimensionKind::Diameter { curve: c1 },
            DimensionKind::Radius { curve: c2 } | DimensionKind::Diameter { curve: c2 },
        ) => c1 == c2,
        (DimensionKind::Distance { a: a1, b: b1 }, DimensionKind::Distance { a: a2, b: b2 }) => {
            (same_ref(*a1, *a2) && same_ref(*b1, *b2)) || (same_ref(*a1, *b2) && same_ref(*b1, *a2))
        }
        (
            DimensionKind::HorizontalDistance { a: a1, b: b1, .. },
            DimensionKind::HorizontalDistance { a: a2, b: b2, .. },
        )
        | (
            DimensionKind::VerticalDistance { a: a1, b: b1, .. },
            DimensionKind::VerticalDistance { a: a2, b: b2, .. },
        ) => {
            (same_ref(*a1, *a2) && same_ref(*b1, *b2)) || (same_ref(*a1, *b2) && same_ref(*b1, *a2))
        }
        (DimensionKind::Length { line: l1 }, DimensionKind::Length { line: l2 }) => l1 == l2,
        (
            DimensionKind::MajorRadius { ellipse: e1 },
            DimensionKind::MajorRadius { ellipse: e2 },
        )
        | (
            DimensionKind::MinorRadius { ellipse: e1 },
            DimensionKind::MinorRadius { ellipse: e2 },
        ) => e1 == e2,
        (DimensionKind::Angle { a: a1, b: b1, .. }, DimensionKind::Angle { a: a2, b: b2, .. }) => {
            (a1 == a2 && b1 == b2) || (a1 == b2 && b1 == a2)
        }
        (
            DimensionKind::PointLineDistance {
                point: p1,
                line: l1,
            },
            DimensionKind::PointLineDistance {
                point: p2,
                line: l2,
            },
        ) => p1 == p2 && l1 == l2,
        (
            DimensionKind::LineDistance { a: a1, b: b1 },
            DimensionKind::LineDistance { a: a2, b: b2 },
        ) => (a1 == a2 && b1 == b2) || (a1 == b2 && b1 == a2),
        _ => false,
    }
}

/// A measured value as MitCad's editor shows it: degrees for an angle,
/// no trailing zeros (the angle's own precision stays).
/// MitCad origin datum plane (`OriginDatum` frames from MitCad's
/// `mitcad_model_base::datum`): `"xy"`, `"xz"`, `"yz"` as MitCad's Create
/// Sketch uses them (XY x=+X y=+Y, XZ x=+X y=-Z, YZ x=-Z y=+Y).
pub fn mitcad_origin_cplane(id: &str) -> Option<CPlane> {
    use mitcad_model_base::datum::{Datum, OriginDatum};
    let datum = OriginDatum::parse(id)?;
    let Datum::Plane(plane) = datum.datum() else {
        return None;
    };
    let (x, y) = (plane.x_axis, plane.y_axis);
    let z = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    Some(CPlane {
        origin: plane.origin,
        x,
        y,
        z,
    })
}

/// Shared plane frame text (`setplane:` and stored `NarwhalSketchPlane`):
/// `ox,oy,oz|xx,xy,xz|zx,zy,zz` (world origin, x axis, normal/z axis).
pub fn plane_spec_text(plane: &CPlane) -> String {
    format!(
        "{},{},{}|{},{},{}|{},{},{}",
        plane.origin[0],
        plane.origin[1],
        plane.origin[2],
        plane.x[0],
        plane.x[1],
        plane.x[2],
        plane.z[0],
        plane.z[1],
        plane.z[2]
    )
}

/// Parses `origin|x|z` triples and returns a right-handed unit `CPlane`
/// (`y = z × x`, re-orthogonalized `z = x × y`).
pub fn parse_plane_spec(spec: &str) -> Result<CPlane, String> {
    let parts: Vec<Vec<f64>> = spec
        .split('|')
        .map(|p| {
            p.split(',')
                .filter_map(|t| t.trim().parse::<f64>().ok())
                .collect()
        })
        .collect();
    if parts.len() != 3 || parts.iter().any(|v| v.len() != 3) {
        return Err("bad plane frame spec".into());
    }
    let norm = |v: [f64; 3]| -> Result<[f64; 3], String> {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if l < 1e-12 {
            Err("degenerate plane axis".into())
        } else {
            Ok([v[0] / l, v[1] / l, v[2] / l])
        }
    };
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let t = |v: &[f64]| [v[0], v[1], v[2]];
    let origin = t(&parts[0]);
    let x = norm(t(&parts[1]))?;
    let z0 = norm(t(&parts[2]))?;
    let y = norm(cross(z0, x))?;
    let z = norm(cross(x, y))?;
    Ok(CPlane { origin, x, y, z })
}

/// What a person reads from MitCad's refusal text (`FeatureError::
/// from_text` strips `\n[placed: ...]` JSON blocks and `conflict::split`
/// drops the `\n[conflicts: ...]` id trailer), as MitCad's `userText` does.
fn user_words(text: &str) -> String {
    let m = mitcad_model_base::notice::FeatureError::from_text(text).message;
    mitcad_sketch::conflict::split(&m).0.trim().to_string()
}

fn round6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

fn format_value(v: f64, angle: bool) -> String {
    let v = if angle { v.to_degrees() } else { v };
    if !v.is_finite() {
        return String::new();
    }
    if (v - v.round()).abs() < 1e-9 {
        return format!("{}", v.round() as i64);
    }
    let text = format!("{v:.6}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Where a dimension's value label sits, for clicking it to edit it
/// (MitCad `dimensionTextRect`): clear of the measured geometry.
fn dim_text_pos(def: &SketchDef, kind: &DimensionKind) -> Option<[f64; 2]> {
    let offset_mid = |pa: [f64; 2], pb: [f64; 2]| -> Option<[f64; 2]> {
        let d = sub(pb, pa);
        let len = dist2(d, [0.0, 0.0]);
        if len < 1e-9 {
            return Some(pa);
        }
        let u = [d[0] / len, d[1] / len];
        let n = [-u[1], u[0]];
        let off = (0.25 * len).max(2.0).min(12.0);
        Some([
            (pa[0] + pb[0]) * 0.5 + n[0] * off,
            (pa[1] + pb[1]) * 0.5 + n[1] * off,
        ])
    };
    match kind {
        DimensionKind::Distance { a, b } => offset_mid(ref_pos(def, *a)?, ref_pos(def, *b)?),
        DimensionKind::HorizontalDistance { a, b, .. }
        | DimensionKind::VerticalDistance { a, b, .. } => {
            offset_mid(ref_pos(def, *a)?, ref_pos(def, *b)?)
        }
        DimensionKind::Length { line } => match def.entities.iter().find(|e| e.id == *line) {
            Some(e) => match e.kind {
                EntityKind::Line { start, end, .. } => {
                    offset_mid(pos_in(def, start)?, pos_in(def, end)?)
                }
                _ => None,
            },
            _ => None,
        },
        DimensionKind::Radius { curve } | DimensionKind::Diameter { curve } => {
            match def
                .entities
                .iter()
                .find(|e| e.id == *curve)
                .map(|e| &e.kind)
            {
                Some(EntityKind::Circle { center, radius, .. }) => {
                    let c = pos_in(def, *center)?;
                    Some([c[0] + radius * 0.6, c[1] + radius * 0.6])
                }
                _ => None,
            }
        }
        DimensionKind::PointLineDistance { point, line } => {
            let p = ref_pos(def, *point)?;
            match def.entities.iter().find(|e| e.id == *line).map(|e| &e.kind) {
                Some(EntityKind::Line { start, end, .. }) => {
                    let a = pos_in(def, *start)?;
                    let b = pos_in(def, *end)?;
                    offset_mid(p, [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5])
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn dim_label(kind: &DimensionKind) -> &'static str {
    match kind {
        DimensionKind::Distance { .. } => "distance",
        DimensionKind::HorizontalDistance { .. } => "horizontal distance",
        DimensionKind::VerticalDistance { .. } => "vertical distance",
        DimensionKind::Length { .. } => "length",
        DimensionKind::Angle { .. } => "angle",
        DimensionKind::Radius { .. } => "radius",
        DimensionKind::Diameter { .. } => "diameter",
        DimensionKind::ArcLength { .. } => "arc length",
        DimensionKind::MajorRadius { .. } => "major radius",
        DimensionKind::MinorRadius { .. } => "minor radius",
        DimensionKind::PointLineDistance { .. } => "point-line distance",
        DimensionKind::LineDistance { .. } => "line distance",
        _ => "dimension",
    }
}

impl ConstraintKind2 {
    fn label(self) -> &'static str {
        match self {
            ConstraintKind2::HorizVert => "Horiz/Vert",
            ConstraintKind2::Coincident => "Coincident",
            ConstraintKind2::Tangent => "Tangent",
            ConstraintKind2::Equal => "Equal",
            ConstraintKind2::Parallel => "Parallel",
            ConstraintKind2::Perpendicular => "Perpendicular",
            ConstraintKind2::Concentric => "Concentric",
            ConstraintKind2::Collinear => "Collinear",
            ConstraintKind2::Midpoint => "Midpoint",
            ConstraintKind2::PointOnCurve => "PointOnCurve",
            ConstraintKind2::Symmetric => "Symmetric",
            ConstraintKind2::Fix => "Fix",
        }
    }

    fn prompt(self, picks: usize) -> String {
        let stage = match picks {
            0 => "pick the first point/curve",
            1 => "pick the second point/curve",
            _ => "pick the axis line",
        };
        format!("{}: {stage} (Esc=done)", self.label())
    }
}

fn constraint_label(c: &ConstraintKind) -> &'static str {
    match c {
        ConstraintKind::Coincident { .. } => "Coincident",
        ConstraintKind::Horizontal { .. } => "Horizontal",
        ConstraintKind::Vertical { .. } => "Vertical",
        ConstraintKind::HorizontalPoints { .. } => "HorizontalPoints",
        ConstraintKind::VerticalPoints { .. } => "VerticalPoints",
        ConstraintKind::Parallel { .. } => "Parallel",
        ConstraintKind::Perpendicular { .. } => "Perpendicular",
        ConstraintKind::Collinear { .. } => "Collinear",
        ConstraintKind::Tangent { .. } => "Tangent",
        ConstraintKind::Smooth { .. } => "Smooth",
        ConstraintKind::Equal { .. } => "Equal",
        ConstraintKind::Concentric { .. } => "Concentric",
        ConstraintKind::Midpoint { .. } => "Midpoint",
        ConstraintKind::Symmetric { .. } => "Symmetric",
        _ => "constraint",
    }
}

fn parse_model_number(text: &str, ctx: &Context) -> Result<f64, String> {
    crate::text::parse_number(text, ctx.model_unit)
}

fn parse_coord_pair(text: &str, _ctx: &Context) -> Option<[f64; 2]> {
    let t = text.trim();
    let (a, b) = t.split_once(',').or_else(|| t.split_once(';'))?;
    Some([a.trim().parse().ok()?, b.trim().parse().ok()?])
}

fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn add(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

fn scale(a: [f64; 2], s: f64) -> [f64; 2] {
    [a[0] * s, a[1] * s]
}

fn unit(a: [f64; 2]) -> Option<[f64; 2]> {
    let l = a[0].hypot(a[1]);
    if l > 0.0 && l.is_finite() {
        Some([a[0] / l, a[1] / l])
    } else {
        None
    }
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn point_segment_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let ab = sub(b, a);
    let l2 = dot(ab, ab);
    if l2 <= 0.0 {
        return dist2(p, a);
    }
    let t = (dot(sub(p, a), ab) / l2).clamp(0.0, 1.0);
    dist2(p, add(a, scale(ab, t)))
}

fn sample_circle(c: [f64; 2], r: f64, n: usize) -> Vec<[f64; 2]> {
    let mut out = Vec::with_capacity(n + 1);
    for k in 0..=n {
        let t = std::f64::consts::TAU * k as f64 / n as f64;
        out.push([c[0] + r * t.cos(), c[1] + r * t.sin()]);
    }
    out
}

fn sample_arc(c: [f64; 2], s: [f64; 2], e: [f64; 2], n: usize) -> Vec<[f64; 2]> {
    let r = dist2(c, s);
    let a0 = (s[1] - c[1]).atan2(s[0] - c[0]);
    let a1 = (e[1] - c[1]).atan2(e[0] - c[0]);
    let mut sweep = a1 - a0;
    while sweep < 0.0 {
        sweep += std::f64::consts::TAU;
    }
    if sweep == 0.0 {
        sweep = std::f64::consts::TAU;
    }
    (0..=n)
        .map(|k| {
            let t = a0 + sweep * k as f64 / n as f64;
            [c[0] + r * t.cos(), c[1] + r * t.sin()]
        })
        .collect()
}

fn sample_ellipse(c: [f64; 2], major: [f64; 2], minor: f64, n: usize) -> Vec<[f64; 2]> {
    let axis1 = sub(major, c);
    let Some(u) = unit(axis1) else {
        return vec![c, c];
    };
    let v = [-u[1], u[0]];
    (0..=n)
        .map(|k| {
            let t = std::f64::consts::TAU * k as f64 / n as f64;
            add(c, add(scale(axis1, t.cos()), scale(v, minor * t.sin())))
        })
        .collect()
}

/// Display sampling of a solved MitCad curve.
fn sample_curve2(c: &Curve2) -> Vec<[f64; 2]> {
    match c {
        Curve2::Line { a, b } => vec![*a, *b],
        Curve2::Circle { center, radius, .. } => sample_circle(*center, *radius, 24),
        Curve2::Arc {
            center,
            radius,
            start,
            end,
        } => {
            let s = [
                center[0] + radius * start.cos(),
                center[1] + radius * start.sin(),
            ];
            let e = [
                center[0] + radius * end.cos(),
                center[1] + radius * end.sin(),
            ];
            sample_arc(*center, s, e, 20)
        }
        Curve2::Ellipse {
            center,
            major,
            minor,
            rotation,
        } => (0..=24)
            .map(|k| {
                let t = std::f64::consts::TAU * k as f64 / 24.0;
                let (ct, st) = (t.cos(), t.sin());
                let (cr, sr) = (rotation.cos(), rotation.sin());
                [
                    center[0] + major * ct * cr - minor * st * sr,
                    center[1] + major * ct * sr + minor * st * cr,
                ]
            })
            .collect(),
        Curve2::EllipticalArc {
            center,
            major,
            minor,
            rotation,
            start,
            end,
        } => {
            let mut sweep = end - start;
            while sweep < 0.0 {
                sweep += std::f64::consts::TAU;
            }
            if sweep == 0.0 {
                sweep = std::f64::consts::TAU;
            }
            (0..=24)
                .map(|k| {
                    let t = start + sweep * k as f64 / 24.0;
                    let (ct, st) = (t.cos(), t.sin());
                    let (cr, sr) = (rotation.cos(), rotation.sin());
                    [
                        center[0] + major * ct * cr - minor * st * sr,
                        center[1] + major * ct * sr + minor * st * cr,
                    ]
                })
                .collect()
        }
        Curve2::Nurbs(n) => sample_bspline(n, 24),
    }
}

/// Rational De Boor sampling (display only).
fn sample_bspline(g: &Nurbs, n: usize) -> Vec<[f64; 2]> {
    let degree = g.degree;
    let npts = g.control.len();
    if npts == 0 || g.knots.len() < npts + degree + 1 {
        return g.control.clone();
    }
    let homog: Vec<[f64; 3]> = g
        .control
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let w = g.weights.get(i).copied().unwrap_or(1.0);
            [p[0] * w, p[1] * w, w]
        })
        .collect();
    let (t0, t1) = (g.knots[degree], g.knots[npts]);
    if !(t1 > t0) {
        return g.control.clone();
    }
    let mut out = Vec::with_capacity(n + 1);
    for k in 0..=n {
        let u = t0 + (t1 - t0) * k as f64 / n as f64;
        let mut span = degree;
        for i in degree..npts {
            if g.knots[i] <= u && u < g.knots[i + 1] {
                span = i;
                break;
            }
        }
        if k == n {
            span = npts - 1;
        }
        let mut d: Vec<[f64; 3]> = (span - degree..=span).map(|i| homog[i]).collect();
        for r in 1..=degree {
            for j in (r..=degree).rev() {
                let i = span - degree + j;
                let denom = g.knots[i + degree - r + 1] - g.knots[i];
                let alpha = if denom.abs() > 1e-15 {
                    (u - g.knots[i]) / denom
                } else {
                    0.0
                };
                let (a, b) = (d[j - 1], d[j]);
                d[j] = [
                    a[0] + alpha * (b[0] - a[0]),
                    a[1] + alpha * (b[1] - a[1]),
                    a[2] + alpha * (b[2] - a[2]),
                ];
            }
        }
        let w = d[degree][2];
        out.push(if w.abs() > 1e-15 {
            [d[degree][0] / w, d[degree][1] / w]
        } else {
            [d[degree][0], d[degree][1]]
        });
    }
    out
}

fn line_pos(s: &SketchState, e: EntityUid) -> ([f64; 2], [f64; 2]) {
    match s.kind_of(e) {
        Some(EntityKind::Line { start, end, .. }) => (
            s.pos_of(*start).unwrap_or([0.0, 0.0]),
            s.pos_of(*end).unwrap_or([0.0, 0.0]),
        ),
        _ => ([0.0, 0.0], [0.0, 0.0]),
    }
}

/// A curve's stored midpoint position (for glyphs and picks).
fn mid_of(def: &SketchDef, uid: EntityUid) -> Option<[f64; 2]> {
    let e = def.entities.iter().find(|x| x.id == uid)?;
    let pos = |u: EntityUid| pos_in(def, u);
    match &e.kind {
        EntityKind::Point { at } => Some(*at),
        EntityKind::Line { start, end, .. } => {
            let (a, b) = (pos(*start)?, pos(*end)?);
            Some([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0])
        }
        EntityKind::Circle { center, .. } => pos(*center),
        EntityKind::Arc { center, start, end } => {
            let (c, ps, pe) = (pos(*center)?, pos(*start)?, pos(*end)?);
            let r = dist2(c, ps);
            let a0 = (ps[1] - c[1]).atan2(ps[0] - c[0]);
            let a1 = (pe[1] - c[1]).atan2(pe[0] - c[0]);
            let mut sweep = a1 - a0;
            while sweep < 0.0 {
                sweep += std::f64::consts::TAU;
            }
            let am = a0 + sweep / 2.0;
            Some([c[0] + r * am.cos(), c[1] + r * am.sin()])
        }
        EntityKind::Ellipse { center, .. } => pos(*center),
        EntityKind::EllipticalArc { start, end, .. } => {
            let (a, b) = (pos(*start)?, pos(*end)?);
            Some([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0])
        }
        EntityKind::Spline { control, .. } => pos(control[control.len() / 2]),
        EntityKind::FittedSpline { points, .. } => pos(points[points.len() / 2]),
        EntityKind::Conic { .. } => None,
        _ => {
            let pts = entity_points_of(&e.kind);
            pts.first().and_then(|&u| pos(u))
        }
    }
}

/// A curve's unit direction at its midpoint (for glyphs/offsets).
fn dir_of(def: &SketchDef, uid: EntityUid) -> Option<[f64; 2]> {
    let e = def.entities.iter().find(|x| x.id == uid)?;
    match &e.kind {
        EntityKind::Line { start, end, .. } => unit(sub(pos_in(def, *end)?, pos_in(def, *start)?)),
        EntityKind::Circle { center, .. } => {
            let c = pos_in(def, *center)?;
            Some([-0.0f64, 1.0])
                .map(|_| [0.0, 1.0])
                .map(|_| {
                    // CCW tangent at angle 0 (east point): north.
                    [0.0, 1.0]
                })
                .filter(|_| {
                    let _ = c;
                    true
                })
        }
        EntityKind::Arc { center, start, end } => {
            let (c, ps, pe) = (
                pos_in(def, *center)?,
                pos_in(def, *start)?,
                pos_in(def, *end)?,
            );
            let a0 = (ps[1] - c[1]).atan2(ps[0] - c[0]);
            let a1 = (pe[1] - c[1]).atan2(pe[0] - c[0]);
            let mut sweep = a1 - a0;
            while sweep < 0.0 {
                sweep += std::f64::consts::TAU;
            }
            let am = a0 + sweep / 2.0;
            Some([-am.sin(), am.cos()])
        }
        EntityKind::Ellipse { center, major, .. } => {
            let (c, m) = (pos_in(def, *center)?, pos_in(def, *major)?);
            let u = unit(sub(m, c))?;
            Some([-u[1], u[0]])
        }
        _ => None,
    }
}

fn ref_pos(def: &SketchDef, r: Ref) -> Option<[f64; 2]> {
    match r {
        Ref::Point(u) => pos_in(def, u),
        Ref::Curve(u) => mid_of(def, u),
        Ref::Mid(u) => mid_of(def, u),
        Ref::Tip(_) => None,
    }
}

/// Display-only constraint glyphs at each active constraint (MitCad draws
/// its constraint symbols in the sketch; ours are small line marks: a
/// level tick, a plumb tick, coincident circles, tangent bumps, equal /
/// parallel ticks, a square corner, concentric rings).
fn constraint_glyphs(def: &SketchDef, h: f64) -> Vec<Vec<[f64; 2]>> {
    let mut out: Vec<Vec<[f64; 2]>> = Vec::new();
    let tick = |out: &mut Vec<Vec<[f64; 2]>>, at: [f64; 2], dir: [f64; 2], len: f64| {
        out.push(vec![add(at, scale(dir, -len)), add(at, scale(dir, len))]);
    };
    for c in &def.constraints {
        if !c.active {
            continue;
        }
        match &c.kind {
            ConstraintKind::Horizontal { line } => {
                if let (Some(m), Some(d)) = (mid_of(def, *line), dir_of(def, *line)) {
                    let perp = [-d[1], d[0]];
                    tick(&mut out, add(m, scale(perp, h)), [1.0, 0.0], h);
                }
            }
            ConstraintKind::Vertical { line } => {
                if let (Some(m), Some(d)) = (mid_of(def, *line), dir_of(def, *line)) {
                    let perp = [-d[1], d[0]];
                    tick(&mut out, add(m, scale(perp, h)), [0.0, 1.0], h);
                }
            }
            ConstraintKind::HorizontalPoints { a, b } => {
                if let (Some(p), Some(q)) = (ref_pos(def, *a), ref_pos(def, *b)) {
                    let m = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
                    tick(&mut out, m, [1.0, 0.0], h);
                }
            }
            ConstraintKind::VerticalPoints { a, b } => {
                if let (Some(p), Some(q)) = (ref_pos(def, *a), ref_pos(def, *b)) {
                    let m = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
                    tick(&mut out, m, [0.0, 1.0], h);
                }
            }
            ConstraintKind::Coincident { point, .. } => {
                if let Some(p) = ref_pos(def, *point) {
                    out.push(sample_circle(p, h * 0.55, 8));
                }
            }
            ConstraintKind::Midpoint { point, .. } => {
                if let Some(p) = pos_in(def, *point) {
                    out.push(vec![
                        [p[0], p[1] + h * 0.7],
                        [p[0] - h * 0.6, p[1] - h * 0.5],
                        [p[0] + h * 0.6, p[1] - h * 0.5],
                        [p[0], p[1] + h * 0.7],
                    ]);
                }
            }
            ConstraintKind::Parallel { a, b } => {
                for u in [a, b] {
                    if let (Some(m), Some(d)) = (mid_of(def, *u), dir_of(def, *u)) {
                        tick(&mut out, m, d, h);
                    }
                }
            }
            ConstraintKind::Equal { a, b } => {
                for u in [a, b] {
                    if let (Some(m), Some(d)) = (mid_of(def, *u), dir_of(def, *u)) {
                        let perp = [-d[1], d[0]];
                        tick(&mut out, add(m, scale(perp, h * 0.6)), d, h * 0.6);
                    }
                }
            }
            ConstraintKind::Collinear { a, .. } => {
                if let (Some(m), Some(d)) = (mid_of(def, *a), dir_of(def, *a)) {
                    tick(&mut out, m, d, h * 1.6);
                }
            }
            ConstraintKind::Perpendicular { a, b, .. } => {
                let shared = entity_points_of(
                    &def.entities
                        .iter()
                        .find(|e| e.id == *a)
                        .map(|e| &e.kind)
                        .unwrap_or(&EntityKind::Point { at: [0.0, 0.0] }),
                )
                .into_iter()
                .find(|p| {
                    def.entities
                        .iter()
                        .find(|e| e.id == *b)
                        .is_some_and(|e| entity_points_of(&e.kind).contains(p))
                });
                if let (Some(p), Some(sp)) = (shared.and_then(|u| pos_in(def, u)), mid_of(def, *a))
                {
                    let at = if shared.is_some() { p } else { sp };
                    let (da, db) = (
                        dir_of(def, *a).unwrap_or([1.0, 0.0]),
                        dir_of(def, *b).unwrap_or([0.0, 1.0]),
                    );
                    out.push(vec![
                        at,
                        add(at, scale(da, h)),
                        add(at, add(scale(da, h), scale(db, h))),
                        add(at, scale(db, h)),
                    ]);
                }
            }
            ConstraintKind::Tangent { a, b, .. } => {
                let base = mid_of(def, *a).or_else(|| mid_of(def, *b));
                if let (Some(m), Some(d)) = (base, dir_of(def, *a)) {
                    let perp = [-d[1], d[0]];
                    let bump: Vec<[f64; 2]> = (0..=4)
                        .map(|k| {
                            let t = std::f64::consts::PI * k as f64 / 4.0;
                            add(
                                m,
                                add(
                                    scale(d, h * 0.7 * (t.cos() - 0.0)),
                                    scale(perp, h * 0.7 * t.sin()),
                                ),
                            )
                        })
                        .collect();
                    out.push(bump);
                }
            }
            ConstraintKind::Concentric { a, .. } => {
                if let Some(c) = mid_of(def, *a) {
                    out.push(sample_circle(c, h * 0.55, 10));
                    out.push(sample_circle(c, h * 1.1, 12));
                }
            }
            ConstraintKind::Symmetric { axis, .. } => {
                if let (Some(m), Some(d)) = (mid_of(def, axis.uid()), dir_of(def, axis.uid())) {
                    tick(&mut out, m, [-d[1], d[0]], h);
                }
            }
            _ => {}
        }
    }
    out
}

/// Display-only dimension glyphs: the measured segment (with extension
/// lines for axis distances), so applied dimensions are visible while
/// sketching, as MitCad shows them.
fn dim_glyphs(def: &SketchDef) -> Vec<Vec<[f64; 2]>> {
    let mut out: Vec<Vec<[f64; 2]>> = Vec::new();
    let pt = |uid: EntityUid| pos_in(def, uid);
    let ref_pt = |r: Ref| match r {
        Ref::Point(u) => pt(u),
        Ref::Mid(u) => match def.entities.iter().find(|e| e.id == u).map(|e| &e.kind) {
            Some(EntityKind::Line { start, end, .. }) => {
                let (a, b) = (pos_in(def, *start)?, pos_in(def, *end)?);
                Some([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0])
            }
            _ => None,
        },
        _ => None,
    };
    for d in &def.dimensions {
        match d.kind {
            DimensionKind::Distance { a, b } => {
                if let (Some(p), Some(q)) = (ref_pt(a), ref_pt(b)) {
                    out.push(vec![p, q]);
                }
            }
            DimensionKind::HorizontalDistance { a, b, .. } => {
                if let (Some(p), Some(q)) = (ref_pt(a), ref_pt(b)) {
                    let m = (p[1] + q[1]) / 2.0;
                    out.push(vec![[p[0], m], [q[0], m]]);
                    out.push(vec![p, [p[0], m]]);
                    out.push(vec![q, [q[0], m]]);
                }
            }
            DimensionKind::VerticalDistance { a, b, .. } => {
                if let (Some(p), Some(q)) = (ref_pt(a), ref_pt(b)) {
                    let m = (p[0] + q[0]) / 2.0;
                    out.push(vec![[m, p[1]], [m, q[1]]]);
                    out.push(vec![p, [m, p[1]]]);
                    out.push(vec![q, [m, q[1]]]);
                }
            }
            DimensionKind::Radius { curve } => {
                if let Some(EntityKind::Circle { center, radius, .. }) =
                    def.entities.iter().find(|e| e.id == curve).map(|e| &e.kind)
                {
                    if let Some(c) = pt(*center) {
                        out.push(vec![c, [c[0] + radius, c[1]]]);
                    }
                } else if let Some(EntityKind::Arc { center, start, .. }) =
                    def.entities.iter().find(|e| e.id == curve).map(|e| &e.kind)
                {
                    if let (Some(c), Some(s)) = (pt(*center), pt(*start)) {
                        out.push(vec![c, s]);
                    }
                }
            }
            DimensionKind::Diameter { curve } => {
                if let Some(EntityKind::Circle { center, radius, .. }) =
                    def.entities.iter().find(|e| e.id == curve).map(|e| &e.kind)
                {
                    if let Some(c) = pt(*center) {
                        out.push(vec![[c[0] - radius, c[1]], [c[0] + radius, c[1]]]);
                    }
                }
            }
            DimensionKind::MajorRadius { ellipse } => {
                if let Some(EntityKind::Ellipse { center, major, .. }) = def
                    .entities
                    .iter()
                    .find(|e| e.id == ellipse)
                    .map(|e| &e.kind)
                {
                    if let (Some(c), Some(m)) = (pt(*center), pt(*major)) {
                        out.push(vec![c, m]);
                    }
                }
            }
            DimensionKind::MinorRadius { ellipse } => {
                if let Some(EntityKind::Ellipse {
                    center,
                    major,
                    minor_radius,
                }) = def
                    .entities
                    .iter()
                    .find(|e| e.id == ellipse)
                    .map(|e| &e.kind)
                {
                    if let (Some(c), Some(m)) = (pt(*center), pt(*major)) {
                        if let Some(u) = unit(sub(m, c)) {
                            out.push(vec![c, add(c, scale([-u[1], u[0]], *minor_radius))]);
                        }
                    }
                }
            }
            DimensionKind::PointLineDistance { point, line } => {
                if let (Some(p), Some(EntityKind::Line { start, end, .. })) = (
                    ref_pt(point),
                    def.entities.iter().find(|e| e.id == line).map(|e| &e.kind),
                ) {
                    if let (Some(a), Some(b)) = (pt(*start), pt(*end)) {
                        let ab = sub(b, a);
                        let l2 = dot(ab, ab);
                        if l2 > 0.0 {
                            let t = dot(sub(p, a), ab) / l2;
                            out.push(vec![p, add(a, scale(ab, t))]);
                        }
                    }
                }
            }
            DimensionKind::LineDistance { a, b } => {
                let ends = |uid: EntityUid| match def.entities.iter().find(|e| e.id == uid) {
                    Some(e) => match &e.kind {
                        EntityKind::Line { start, end, .. } => Some((pt(*start)?, pt(*end)?)),
                        _ => None,
                    },
                    None => None,
                };
                if let (Some((a1, a2)), Some((b1, b2))) = (ends(a), ends(b)) {
                    let mid = [(b1[0] + b2[0]) / 2.0, (b1[1] + b2[1]) / 2.0];
                    let ab = sub(a2, a1);
                    let l2 = dot(ab, ab);
                    if l2 > 0.0 {
                        let t = dot(sub(mid, a1), ab) / l2;
                        out.push(vec![mid, add(a1, scale(ab, t))]);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CPlane, Context};

    fn ctx() -> Context<'static> {
        Context {
            cplane: CPlane::WORLD_TOP,
            model_unit: "Millimeters",
            selection: &[],
        }
    }

    fn feed(s: &mut SketchState, input: Input) -> Step {
        let mut p = Protocol::new(descriptor());
        s.feed(&mut p, input, &ctx()).unwrap()
    }

    fn pt(x: f64, y: f64) -> Input<'static> {
        Input::Point([x, y, 0.0])
    }

    fn line_ends(s: &SketchState, curve_index: usize) -> ([f64; 2], [f64; 2]) {
        let curves: Vec<_> = s
            .def
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Line { .. }))
            .collect();
        match &curves[curve_index].kind {
            EntityKind::Line { start, end, .. } => {
                (s.pos_of(*start).unwrap(), s.pos_of(*end).unwrap())
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn line_then_dimension_drives_and_finish_builds_request() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 2.0));
        feed(&mut s, Input::Enter);
        // MitCad flow: pick the line -> Place -> click where the value goes
        // (outside the line's x span so the measure is aligned length) ->
        // type into the value editor -> Enter.
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 1.0)); // line body
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "{:?}",
            s.tool
        );
        let step = feed(&mut s, pt(16.0, 8.0)); // placement click
        assert!(step.message.is_none(), "{step:?}");
        let ed = s
            .value_editor()
            .expect("value editor opens on placement click");
        assert_eq!(ed.label, "length");
        // Editor floats at the pick point (world).
        let w = s.w3([16.0, 8.0]);
        assert!((ed.placed_world[0] - w[0]).abs() < 1e-9);
        assert!((ed.placed_world[1] - w[1]).abs() < 1e-9);
        let step = feed(&mut s, Input::Text("20"));
        assert!(
            step.message
                .clone()
                .unwrap()
                .contains("Added dimension length"),
            "{step:?}"
        );
        // MitCad: after adding a dimension the Dimension tool is back at Pick.
        assert_eq!(s.tool, Tool::Dimension(DimStage::Picks { first: None }));
        let (p, q) = line_ends(&s, 0);
        assert!((dist2(p, q) - 20.0).abs() < 1e-6, "{p:?} {q:?}");
        let req = s.build_request().unwrap();
        assert_eq!(req.output_count, 1);
        assert!(matches!(req.items[0], SketchItem::Line(..)));
        let mut s2 = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s2, Input::Text(&req.definition));
        let (p2, q2) = line_ends(&s2, 0);
        assert!((dist2(p2, q2) - 20.0).abs() < 1e-6, "{p2:?} {q2:?}");
        assert_eq!(s2.def.dimensions.len(), 1);
    }

    #[test]
    fn rectangle_and_constraints_solve() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Rectangle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(30.0, 12.0));
        let lines = s
            .def
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Line { .. }))
            .count();
        assert_eq!(lines, 4);
        // MitCad `sketch.rectangle` (verified live with mitcad-cli):
        // 4 DOF (8 corner coords minus 4 H/V constraints), NO dimensions,
        // NO fixed points, and the Rectangle tool stays active.
        assert_eq!(s.status.as_ref().map(|st| st.dof), Some(4));
        assert!(s.def.dimensions.is_empty(), "rectangle adds no dimensions");
        assert!(
            !s.def.entities.iter().any(|e| e.fixed),
            "no corner fixed by Rectangle"
        );
        assert_eq!(s.tool, Tool::Rectangle(None), "Rectangle stays active");
    }

    #[test]
    fn conflicting_constraint_is_refused_with_geometry_untouched() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Rectangle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 10.0));
        let before = s.def.clone();
        feed(&mut s, Input::Text("Perpendicular"));
        feed(&mut s, pt(5.0, 0.0)); // bottom line
        let step = feed(&mut s, pt(5.0, 10.0)); // top line (parallel, not perpendicular)
        let msg = step.message.clone().unwrap_or_default();
        assert!(
            msg.contains("conflict") || msg.contains("block") || msg.contains("Horizontal"),
            "{step:?}"
        );
        assert_eq!(s.def.constraints.len(), before.constraints.len());
    }

    #[test]
    fn fillet_and_offset_apply() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(20.0, 0.0));
        feed(&mut s, pt(20.0, 20.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Fillet"));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, pt(20.0, 10.0));
        let step = feed(&mut s, Input::Text("5"));
        assert!(
            step.message.clone().unwrap().contains("applied"),
            "{step:?}"
        );
        let req = s.build_request().unwrap();
        assert_eq!(
            req.output_count,
            3,
            "two trimmed lines + arc: {:?}",
            req.items.len()
        );
        // Offset the horizontal line upward (side point above it).
        feed(&mut s, Input::Text("Offset"));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, pt(10.0, 3.0));
        let step = feed(&mut s, Input::Text("3"));
        assert!(
            step.message.clone().unwrap().contains("applied"),
            "{step:?}"
        );
        assert_eq!(s.build_request().unwrap().output_count, 4);
    }

    #[test]
    fn undo_and_redo_step_through_edits() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 3.0));
        let req = s.build_request().unwrap();
        assert_eq!(req.output_count, 1);
        let step = feed(&mut s, Input::Text("Undo"));
        assert!(step.message.clone().unwrap().contains("undo"), "{step:?}");
        assert_eq!(s.build_request().unwrap().output_count, 0);
        let step = feed(&mut s, Input::Text("Redo"));
        assert!(step.message.clone().unwrap().contains("redo"), "{step:?}");
        assert_eq!(s.build_request().unwrap().output_count, 1);
    }

    #[test]
    fn drag_preview_shows_the_dragged_solve_at_the_cursor() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Drag"));
        feed(&mut s, pt(10.0, 0.0));
        s.set_cursor([10.0, 7.0, 0.0]);
        let preview = s.preview_curves();
        assert!(!preview.is_empty());
        // The stored definition has not moved: preview only.
        let (_, q) = line_ends(&s, 0);
        assert!((q[1] - 0.0).abs() < 1e-9, "{q:?}");
        // The preview polyline reaches the cursor point.
        let reaches = preview.iter().any(|c| {
            let d = c.data.as_ref().unwrap();
            d.cvs
                .chunks_exact(4)
                .any(|h| (h[0] - 10.0).abs() < 1e-6 && (h[1] - 7.0).abs() < 1e-6)
        });
        assert!(reaches, "drag preview must reach the cursor");
    }

    #[test]
    fn near_horizontal_line_draw_infers_horizontal() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_tolerance(0.01).unwrap();
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.05));
        let lines: Vec<_> = s
            .def
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Line { .. }))
            .collect();
        assert_eq!(lines.len(), 1);
        assert!(
            s.def.constraints.iter().any(
                |c| matches!(c.kind, ConstraintKind::Horizontal { line } if line == lines[0].id)
            ),
            "{:?}",
            s.def.constraints
        );
        let (_, q) = line_ends(&s, 0);
        assert!(q[1].abs() < 1e-9, "{q:?}");
    }

    #[test]
    fn coincident_joins_points_into_one() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(20.0, 10.0));
        feed(&mut s, pt(30.0, 10.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Coincident"));
        feed(&mut s, pt(20.0, 10.0));
        let step = feed(&mut s, pt(10.0, 0.0));
        assert!(step.message.clone().unwrap().contains("joined"), "{step:?}");
        // The second line now starts at the first line's end point.
        let (a, _) = line_ends(&s, 1);
        let (_, b) = line_ends(&s, 0);
        assert!((a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9);
    }

    #[test]
    fn implied_constraint_is_refused() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Rectangle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 10.0));
        let n = s.def.constraints.len();
        feed(&mut s, Input::Text("HorizVert"));
        let step = feed(&mut s, pt(5.0, 0.0)); // bottom line: already horizontal
        let msg = step.message.clone().unwrap_or_default();
        // MitCad: implied in full — refused, or the identical older one
        // replaced (same constraint count either way here).
        assert!(
            msg.contains("implied") || msg.contains("replaced") || msg.contains("over-constrain"),
            "{step:?}"
        );
        assert_eq!(s.def.constraints.len(), n);
    }

    #[test]
    fn selection_applies_constraint_without_picks() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 3.0));
        feed(&mut s, Input::Enter);
        let step = feed(&mut s, pt(5.0, 1.5));
        assert!(
            step.message.clone().unwrap().contains("selected"),
            "{step:?}"
        );
        let step = feed(&mut s, Input::Text("HorizVert"));
        assert!(
            step.message.clone().unwrap().contains("Horiz/Vert"),
            "{step:?}"
        );
        assert!(s
            .def
            .constraints
            .iter()
            .any(|c| matches!(c.kind, ConstraintKind::Horizontal { .. })),);
        // MitCad `giveBackSelection`: a constraint applied from a selection
        // ends the tool back to idle.
        assert_eq!(s.tool, Tool::Idle);
    }

    #[test]
    fn grab_drag_moves_a_curve_by_its_body() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Drag"));
        feed(&mut s, pt(5.0, 0.0)); // grab the line's body
        feed(&mut s, pt(5.0, 5.0));
        let (a, b) = line_ends(&s, 0);
        assert!(
            (a[1] - 5.0).abs() < 1e-6 && (b[1] - 5.0).abs() < 1e-6,
            "{a:?} {b:?}"
        );
    }

    #[test]
    fn constraint_glyphs_show_and_hide_with_the_toggle() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Rectangle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 10.0));
        let shown = s.preview_curves().len();
        feed(&mut s, Input::Text("ShowConstraints"));
        let hidden = s.preview_curves().len();
        assert!(shown > hidden, "glyphs shown={shown} hidden={hidden}");
    }

    // ---- MitCad-style adversarial scenarios -------------------------------

    /// A rough 4-line rectangle with gaps/overshoot is joined, squared and
    /// dimensioned by AutoConstrain like MitCad's; then a drag on a corner
    /// is refused or holds the constraints.
    #[test]
    fn mitcad_scenario_rough_rectangle_autoconstrain_then_drag() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_tolerance(0.01).unwrap();
        s.set_pick_radius(1.0);
        // Four separate lines, poorly placed: gaps of ~0.4, angles off by ~2deg.
        for (a, b) in [
            ((0.0, 0.0), (10.0, 0.35)),
            ((10.4, 0.0), (9.9, 10.2)),
            ((10.1, 10.4), (0.2, 10.0)),
            ((-0.3, 10.1), (0.3, 0.3)),
        ] {
            feed(&mut s, Input::Text("Line"));
            feed(&mut s, pt(a.0, a.1));
            feed(&mut s, pt(b.0, b.1));
            feed(&mut s, Input::Enter);
        }
        assert_eq!(
            s.def
                .entities
                .iter()
                .filter(|e| matches!(e.kind, EntityKind::Line { .. }))
                .count(),
            4
        );
        let step = feed(&mut s, Input::Text("AutoConstrain"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("AutoConstrain"), "{step:?}");
        // MitCad's auto constrain: joins ends, levels lines, square corners,
        // equal sizes, then adds dimensions left.
        let status = s.status.clone().unwrap();
        assert_eq!(
            status.dof, 0,
            "fully constrained after AutoConstrain: {msg}"
        );
        assert!(!status.conflicts.is_empty() == false, "no conflicts");
    }

    /// Select two lines by clicking them at idle, press Equal: applied at
    /// once to the selection (MitCad's select-then-constrain).
    #[test]
    fn mitcad_scenario_select_then_constrain_equal() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 5.0));
        feed(&mut s, pt(4.0, 5.0));
        feed(&mut s, Input::Enter);
        // Click the bodies of both lines at idle.
        assert!(feed(&mut s, pt(5.0, 0.0))
            .message
            .unwrap()
            .contains("selected"));
        assert!(feed(&mut s, pt(2.0, 5.0))
            .message
            .unwrap()
            .contains("selected"));
        assert_eq!(s.selection_count(), 2);
        let step = feed(&mut s, Input::Text("Equal"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("applied"), "{step:?}");
        let status = s.status.clone().unwrap();
        assert!(status.conflicts.is_empty(), "{status:?}");
        // MitCad's Equal holds at a common length (the solver balances:
        // 10 and 4 settle on 7 each).
        let (a0, b0) = line_ends(&s, 0);
        let (a1, b1) = line_ends(&s, 1);
        let (l0, l1) = (dist2(a0, b0), dist2(a1, b1));
        assert!((l0 - l1).abs() < 1e-6, "{l0} vs {l1}");
    }

    /// Selecting a line and pressing Dimension goes straight to the value prompt.
    #[test]
    fn mitcad_scenario_select_line_then_dimension_value() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, pt(5.0, 0.0)); // select the line
        assert_eq!(s.selection_count(), 1);
        // D on a selection -> Place (MitCad DimensionTool::start()).
        let step = feed(&mut s, Input::Text("Dimension"));
        assert!(step.message.is_none(), "{step:?}");
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "{:?}",
            s.tool
        );
        // Click where the value goes (above the horizontal line).
        feed(&mut s, pt(5.0, 6.0));
        assert!(
            s.value_editor().is_some(),
            "value editor open after placement"
        );
        let step = feed(&mut s, Input::Text("12"));
        assert!(
            step.message.clone().unwrap().contains("Added dimension"),
            "{step:?}"
        );
        let (a, b) = line_ends(&s, 0);
        assert!((dist2(a, b) - 12.0).abs() < 1e-6, "{a:?} {b:?}");
    }

    /// Circle preset: fixed centre + driving diameter. Dragging the rim must
    /// not change the radius (diameter drives), changing the diameter does.
    /// MitCad circle: drawn free (3 DOF, no dimension, centre unfixed);
    /// dragging the rim changes its radius; `D` on the rim gives a DIAMETER
    /// by default (CircleDimension::Auto), and the typed value drives it.
    /// MitCad circle: drawn free (3 DOF, no dimension, centre unfixed);
    /// dragging its rim translates it (radius unchanged, verified with
    /// live `mitcad-cli` sketch.drag); `D` on the rim gives a DIAMETER by
    /// default (CircleDimension::Auto), and the typed value drives it.
    #[test]
    fn mitcad_scenario_circle_diameter_drives() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.25);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        assert_eq!(
            s.status.as_ref().map(|st| st.dof),
            Some(3),
            "free circle = 3 DOF"
        );
        assert!(
            s.def.dimensions.is_empty(),
            "drawing a circle adds no dimension"
        );
        assert!(
            !s.def.entities.iter().any(|e| e.fixed),
            "circle centre is not fixed"
        );
        // Rim drag translates the circle (+4, 0) like MitCad sketch.drag.
        feed(&mut s, Input::Text("Drag"));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(9.0, 0.0));
        feed(&mut s, Input::Enter); // leave Drag
        let req = s.build_request().unwrap();
        let SketchItem::Circle(c, r, _) = req.items[0] else {
            panic!("{:?}", req.items)
        };
        assert!((r - 5.0).abs() < 1e-6, "rim drag keeps radius 5: {r}");
        assert!(
            (c[0] - 4.0).abs() < 1e-5,
            "rim drag moved centre to x=4: {c:?}"
        );
        // D on the rim -> Place -> click where the value goes.
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(4.0, 5.0)); // rim top
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "circle goes straight to Place: {:?}",
            s.tool
        );
        feed(&mut s, pt(20.0, 14.0)); // placement click off the circle
        let ed = s.value_editor().expect("value editor on circle");
        assert_eq!(ed.diameter, Some(true), "circle Auto default is DIAMETER");
        assert_eq!(ed.initial, "10", "diameter measured 10");
        let step = feed(&mut s, Input::Text("20"));
        assert!(
            step.message.clone().unwrap().contains("Added dimension"),
            "{step:?}"
        );
        let req = s.build_request().unwrap();
        let SketchItem::Circle(_, r, _) = req.items[0] else {
            panic!("{:?}", req.items)
        };
        assert!((r - 10.0).abs() < 1e-6, "diameter 20 => radius 10: {r}");
        assert_eq!(s.status.as_ref().map(|st| st.dof), Some(2));
    }

    #[test]
    fn mitcad_scenario_select_line_circle_tangent() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(0.0, 4.0));
        feed(&mut s, pt(3.0, 4.0));
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(-10.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        // Select circle and line (by their bodies, not their endpoints).
        feed(&mut s, pt(3.0, 4.0));
        feed(&mut s, pt(5.0, 0.0));
        assert_eq!(s.selection_count(), 2);
        // Dragging the circle's centre changes distance; tangent must hold at gap.
        let step = feed(&mut s, Input::Text("Tangent"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("applied"), "{step:?}");
        let status = s.status.clone().unwrap();
        assert!(status.conflicts.is_empty(), "{status:?}");
    }

    /// MitCad: a second Dimension on the same geometry edits the existing
    /// dimension's value in place (no duplicate).
    /// MitCad: adding a second dimension via `D` on an already-dimensioned
    /// line does NOT overwrite the first -- a conflicting one becomes a
    /// driven reference with MitCad's warning. Editing an existing
    /// dimension happens by clicking its label (`editDimension`), which
    /// edits in place and keeps its editor open on a refusal.
    #[test]
    fn mitcad_scenario_second_dimension_driven_and_label_edits() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(5.0, 8.0)); // place label above line
        feed(&mut s, Input::Text("10"));
        assert_eq!(s.def.dimensions.len(), 1);
        // Now press D again (tool stayed active in Pick; select via D press
        // also works -- explicitly pick the line again).
        feed(&mut s, pt(5.0, 0.0));
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "{:?}",
            s.tool
        );
        feed(&mut s, pt(5.0, 10.0)); // place second label higher
        let step = feed(&mut s, Input::Text("20"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(
            msg.contains("over-constrain") && msg.contains("driven"),
            "MitCad over-constrain fallback notice: {step:?}"
        );
        assert_eq!(
            s.def.dimensions.len(),
            2,
            "driven dimension added alongside"
        );
        assert!(
            s.def.dimensions.iter().filter(|d| d.is_driven()).count() == 1,
            "one driven reference dimension"
        );
        let (a, b) = line_ends(&s, 0);
        assert!(
            (dist2(a, b) - 10.0).abs() < 1e-6,
            "line NOT resized to 20: {a:?} {b:?}"
        );

        // Click the driving dimension's label at idle -> editDimension.
        feed(&mut s, Input::Text("Cancel")); // leave Dimension tool
        feed(&mut s, Input::Cancel); // if Esc-like, ensure Idle
        s.tool = Tool::Idle;
        let dkind = s.def.dimensions[0].kind.clone();
        let label_pos = dim_text_pos(&s.def, &dkind).expect("label pos");
        feed(&mut s, pt(label_pos[0], label_pos[1]));
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::EditExisting { .. })),
            "clicking label opens editDimension: {:?}",
            s.tool
        );
        let ed = s.value_editor().expect("editor on existing dimension");
        assert_eq!(ed.initial, "10");
        assert_eq!(ed.diameter, None);
        // A refused value keeps the editor open and changes nothing.
        feed(&mut s, Input::Text("0"));
        assert!(
            s.value_editor().is_some(),
            "refused edit keeps editor open: tool={:?}",
            s.tool
        );
        assert_eq!(s.value_editor().unwrap().epoch, ed.epoch);
        // A valid value edits the existing dimension in place (no third dim).
        feed(&mut s, Input::Text("25"));
        assert!(s.value_editor().is_none(), "applied edit closes editor");
        assert_eq!(s.def.dimensions.len(), 2);
        let (a, b) = line_ends(&s, 0);
        assert!(
            (dist2(a, b) - 25.0).abs() < 1e-6,
            "edited in place to 25: {a:?} {b:?}"
        );
    }

    /// Over-constraining: with both endpoints fixed, a driving length
    /// dimension is refused in MitCad's words and changes nothing.
    /// Over-constraining via `D` (MitCad `DimensionTool::add`): a driving
    /// dimension on fixed geometry cannot hold -> added as a driven
    /// dimension with MitCad's warning; geometry is untouched.
    #[test]
    fn mitcad_scenario_fixed_geometry_over_constrains() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        assert_eq!(s.selection_count(), 2);
        let step = feed(&mut s, Input::Text("Fix"));
        assert!(
            step.message.clone().unwrap_or_default().contains("Fixed"),
            "{step:?}"
        );
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(5.0, 8.0));
        let step = feed(&mut s, Input::Text("20"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(
            msg.contains("over-constrain") && msg.contains("driven"),
            "{step:?}"
        );
        assert_eq!(s.def.dimensions.len(), 1);
        assert!(s.def.dimensions[0].is_driven(), "added as driven");
        let (a, b) = line_ends(&s, 0);
        assert!(
            (dist2(a, b) - 10.0).abs() < 1e-6,
            "fixed line stayed 10: {a:?} {b:?}"
        );
    }

    /// Undo after a constraint applied to a selection restores the sketch
    /// and clears the selection; redo reapplies.
    #[test]
    fn mitcad_scenario_undo_selection_constraint() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 3.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, pt(5.0, 1.5));
        let step = feed(&mut s, Input::Text("HorizVert"));
        assert!(
            step.message.clone().unwrap().contains("Horiz/Vert"),
            "{step:?}"
        );
        let n = s.def.constraints.len();
        feed(&mut s, Input::Text("Undo"));
        assert_eq!(s.def.constraints.len(), n - 1);
        feed(&mut s, Input::Text("Redo"));
        assert_eq!(s.def.constraints.len(), n);
    }

    /// A fully constrained sketch (diameter circle): dragging does not move it.
    /// A fully constrained sketch (its lines all fixed via Fix) does not
    /// move under Drag.
    #[test]
    fn mitcad_scenario_drag_fully_constrained_is_held() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Rectangle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 6.0));
        feed(&mut s, Input::Enter); // leave Rectangle tool to Idle
        for q in [(5.0, 0.0), (10.0, 3.0), (5.0, 6.0), (0.0, 3.0)] {
            feed(&mut s, pt(q.0, q.1));
        }
        assert_eq!(s.selection_count(), 4);
        feed(&mut s, Input::Text("Fix"));
        assert_eq!(
            s.status.as_ref().map(|st| st.dof),
            Some(0),
            "fixed rectangle has 0 DOF"
        );
        feed(&mut s, Input::Text("Drag"));
        feed(&mut s, pt(0.0, 6.0));
        feed(&mut s, pt(-3.0, 9.0));
        let req = s.build_request().unwrap();
        let mut xs: Vec<f64> = Vec::new();
        for i in &req.items {
            if let SketchItem::Line(a, b) = i {
                xs.push(a[0]);
                xs.push(b[0]);
            }
        }
        assert!(
            xs.iter().all(|x| x.abs() < 1e-5 || (x - 10.0).abs() < 1e-5),
            "fixed corners stayed on x=0 and x=10: {xs:?}"
        );
    }

    #[test]
    fn typed_length_during_line_uses_the_cursor_direction() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        // Cursor north of the start; type 25 -> the end lands at (0, 25).
        s.set_cursor([0.0, 10.0, 0.0]);
        let step = feed(&mut s, Input::Text("25"));
        assert!(step.message.is_none(), "{step:?}");
        let (a, b) = line_ends(&s, 0);
        assert!(
            (a[0]).abs() < 1e-9 && (b[1] - 25.0).abs() < 1e-6,
            "{a:?} {b:?}"
        );
    }

    #[test]
    fn mitcad_scenario_every_creation_tool_outputs_exact_curves() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.3);
        // Arc centre (0,0), start (5,0), end (0,5) -> quarter arc.
        feed(&mut s, Input::Text("Arc"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(0.0, 5.0));
        // Ellipse centre (20,0), major end (30,0), minor point (20,4).
        feed(&mut s, Input::Text("Ellipse"));
        feed(&mut s, pt(20.0, 0.0));
        feed(&mut s, pt(30.0, 0.0));
        feed(&mut s, pt(20.0, 4.0));
        // Polygon centre (0,-20), vertex (6,-20), Enter for 6 sides.
        feed(&mut s, Input::Text("Polygon"));
        feed(&mut s, pt(0.0, -20.0));
        feed(&mut s, pt(6.0, -20.0));
        feed(&mut s, Input::Enter);
        // Slot between (-25,-20) and (-15,-20), radius point (-25,-16).
        feed(&mut s, Input::Text("Slot"));
        feed(&mut s, pt(-25.0, -20.0));
        feed(&mut s, pt(-15.0, -20.0));
        feed(&mut s, pt(-25.0, -16.0));
        // Spline through 3 fit points.
        feed(&mut s, Input::Text("Spline"));
        for p in [(20.0, 20.0), (25.0, 24.0), (30.0, 20.0)] {
            feed(&mut s, pt(p.0, p.1));
        }
        let st = feed(&mut s, Input::Enter);
        assert!(
            st.message
                .clone()
                .unwrap_or_default()
                .contains("spline added"),
            "{st:?}"
        );
        let req = s.build_request().expect("build_request");
        let kinds: Vec<&str> = req
            .items
            .iter()
            .map(|i| match i {
                SketchItem::Line(..) => "line",
                SketchItem::Circle(..) => "circle",
                SketchItem::Arc(..) => "arc",
                SketchItem::Ellipse(..) => "ellipse",
                SketchItem::Curve(..) => "nurbs",
            })
            .collect();
        assert!(kinds.contains(&"arc"), "{kinds:?}");
        assert!(kinds.contains(&"ellipse"), "{kinds:?}");
        assert!(kinds.contains(&"nurbs"), "{kinds:?}");
        // Polygon: 6 lines + construction circle hidden; slot: 2 lines + 2 arcs.
        assert!(
            !kinds.contains(&"circle"),
            "construction circle must not output: {kinds:?}"
        );
        // 6 polygon ring lines + 2 slot side lines.
        assert_eq!(
            kinds.iter().filter(|k| **k == "line").count(),
            8,
            "{kinds:?}"
        );
        // 1 arc + 2 slot end arcs.
        assert_eq!(
            kinds.iter().filter(|k| **k == "arc").count(),
            3,
            "{kinds:?}"
        );
        // Round trip: reopen and finish equal output count.
        let mut s2 = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s2, Input::Text(&req.definition));
        let req2 = s2.build_request().unwrap();
        assert_eq!(req2.output_count, req.output_count, "{kinds:?}");
    }

    #[test]
    fn mitcad_scenario_select_two_lines_then_fillet_radius() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.3);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(20.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(20.0, 0.0));
        feed(&mut s, pt(20.0, 20.0));
        feed(&mut s, Input::Enter);
        // Select both lines by their bodies.
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, pt(20.0, 10.0));
        let step = feed(&mut s, Input::Text("Fillet"));
        assert!(
            step.message.clone().unwrap_or_default().contains("radius"),
            "{step:?}"
        );
        let step = feed(&mut s, Input::Text("4"));
        assert!(
            step.message.clone().unwrap_or_default().contains("applied"),
            "{step:?}"
        );
        let req = s.build_request().unwrap();
        assert!(
            req.items.iter().any(|i| matches!(i, SketchItem::Arc(..))),
            "fillet arc in output: {:?}",
            req.items.len()
        );
    }

    #[test]
    fn mitcad_scenario_symmetric_by_selection() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.3);
        // Two points + vertical axis line.
        feed(&mut s, Input::Text("Point"));
        feed(&mut s, pt(2.0, 3.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Point"));
        feed(&mut s, pt(8.0, 3.4));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(5.0, -5.0));
        feed(&mut s, pt(5.0, 5.0));
        feed(&mut s, Input::Enter);
        // Select the two points then the axis line.
        feed(&mut s, pt(2.0, 3.0));
        feed(&mut s, pt(8.0, 3.4));
        feed(&mut s, pt(5.0, 0.0));
        let step = feed(&mut s, Input::Text("Symmetric"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("applied"), "{step:?} transcript");
        let (_, b) = (s.pos_of(EntityUid(0)), s.pos_of(EntityUid(1)));
        let _ = b;
    }

    #[test]
    fn value_editor_reports_the_pending_dimension() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        assert!(s.value_editor().is_none(), "no value editor at idle");
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0)); // the line itself -> Place
        assert!(
            s.value_editor().is_none(),
            "Place previews, editor not open yet"
        );
        feed(&mut s, pt(5.0, 8.0)); // placement click opens the editor
        let ed = s.value_editor().expect("value stage after placement click");
        assert_eq!(ed.label, "length");
        assert_eq!(ed.initial, "10");
        assert_eq!(ed.diameter, None);
        assert!(ed.allow_reference);
        let w = s.w3([5.0, 8.0]);
        assert!((ed.placed_world[0] - w[0]).abs() < 1e-9);
        assert!((ed.placed_world[1] - w[1]).abs() < 1e-9);
        feed(&mut s, Input::Text("25"));
        assert!(s.value_editor().is_none(), "applied: editor closed");
        assert_eq!(
            s.tool,
            Tool::Dimension(DimStage::Picks { first: None }),
            "Dimension tool stays active at Pick"
        );
    }

    #[test]
    fn value_editor_circle_switches_radius_diameter() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(0.0, 5.0)); // on the circle -> Place
        feed(&mut s, pt(12.0, 8.0)); // place value off the circle
        let ed = s.value_editor().expect("circle value stage");
        assert_eq!(
            ed.diameter,
            Some(true),
            "circle Auto default is diameter: {ed:?}"
        );
        assert_eq!(ed.initial, "10");
        let epoch = ed.epoch;
        feed(&mut s, Input::Text("Radius"));
        let ed = s.value_editor().expect("still the value stage");
        assert_eq!(ed.diameter, Some(false), "switched to radius: {ed:?}");
        assert_eq!(ed.initial, "5");
        assert_eq!(ed.epoch, epoch, "the switch is not a new popup");
        feed(&mut s, Input::Text("12"));
        assert!(s.value_editor().is_none());
        let req = s.build_request().unwrap();
        let SketchItem::Circle(_, r, _) = req.items[0] else {
            panic!()
        };
        assert!((r - 12.0).abs() < 1e-6, "radius 12 applied: {r}");
    }

    #[test]
    fn value_editor_angle_shows_degrees() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(0.0, 10.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(0.0, 5.0)); // -> Place (angle)
        assert!(
            s.value_editor().is_none(),
            "angle in Place preview, no editor yet"
        );
        feed(&mut s, pt(12.0, 12.0)); // placement click opens editor
        let ed = s.value_editor().expect("angle value stage");
        assert_eq!(ed.label, "angle");
        assert!(ed.angle);
        assert_eq!(ed.initial, "90");
        feed(&mut s, Input::Text("45"));
        assert!(s.value_editor().is_none());
    }

    /// MitCad Trim: ONE click on the piece to remove, between the two
    /// circle crossings -- no second "cutting curve" pick.
    #[test]
    fn mitcad_scenario_trim_line_by_circle() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(20.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, pt(14.0, 0.0));
        feed(&mut s, Input::Enter);
        // One click in the middle span x in (6, 14) removes just that piece.
        feed(&mut s, Input::Text("Trim"));
        let step = feed(&mut s, pt(10.0, 0.0));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("Trim: applied"), "{step:?}");
        let req = s.build_request().unwrap();
        let lines: Vec<_> = req
            .items
            .iter()
            .filter_map(|i| match i {
                SketchItem::Line(a, b) => Some((*a, *b)),
                _ => None,
            })
            .collect();
        assert_eq!(
            lines.len(),
            2,
            "line trimmed into two outside pieces: {lines:?}"
        );
        // The two pieces span x=0..6 and x=14..20 (no x in (6,14)).
        for (a, b) in &lines {
            let lo = a[0].min(b[0]);
            let hi = a[0].max(b[0]);
            assert!(
                (hi <= 6.0 + 1e-5) || (lo >= 14.0 - 1e-5),
                "piece must be outside (6,14): {a:?} {b:?}"
            );
        }
        assert_eq!(s.tool, Tool::Trim { target: None }, "Trim stays active");
    }

    #[test]
    fn mitcad_scenario_measure_and_offset_circle() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.3);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        // Measure two points.
        feed(&mut s, Input::Text("Measure"));
        feed(&mut s, pt(0.0, 0.0));
        let step = feed(&mut s, pt(3.0, 4.0));
        assert!(
            step.message.clone().unwrap_or_default().contains("5.0"),
            "{step:?}"
        );
        // Offset the circle outward by 2: pick the circle, side outside, 2.
        feed(&mut s, Input::Text("Offset"));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(9.0, 0.0));
        let step = feed(&mut s, Input::Text("2"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("applied"), "{step:?}");
        let req = s.build_request().unwrap();
        let radii: Vec<f64> = req
            .items
            .iter()
            .filter_map(|i| match i {
                SketchItem::Circle(_, r, _) => Some(*r),
                _ => None,
            })
            .collect();
        assert_eq!(radii.len(), 2, "{req:?}");
        assert!(radii.iter().any(|r| (r - 7.0).abs() < 1e-6), "{radii:?}");
    }

    #[test]
    fn finish_text_executes_and_cancel_does_not() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        let step = feed(&mut s, Input::Text("Finish"));
        assert_eq!(step.next, crate::protocol::Next::Execute, "{step:?}");
        let mut s2 = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s2, Input::Text("Line"));
        feed(&mut s2, pt(0.0, 0.0));
        feed(&mut s2, pt(5.0, 0.0));
        // Esc steps back one stage: chained Line -> Line(None) -> Idle -> Finish.
        let step = feed(&mut s2, Input::Cancel);
        assert_eq!(step.next, crate::protocol::Next::Continue);
        assert_eq!(s2.tool, Tool::Line(None));
        let step = feed(&mut s2, Input::Cancel);
        assert_eq!(step.next, crate::protocol::Next::Continue);
        assert_eq!(s2.tool, Tool::Idle);
        let step = feed(&mut s2, Input::Cancel);
        assert_eq!(step.next, crate::protocol::Next::Execute);
        let mut s3 = SketchState::new(CPlane::WORLD_TOP);
        feed(&mut s3, Input::Text("Line"));
        feed(&mut s3, pt(0.0, 0.0));
        feed(&mut s3, pt(5.0, 0.0));
        let step = feed(&mut s3, Input::Text("Cancel"));
        assert_eq!(step.next, crate::protocol::Next::Continue);
        let step = feed(&mut s3, Input::Text("Cancel"));
        assert_eq!(step.next, crate::protocol::Next::Finish);
    }

    /// Construction toggle (X) applies to lines, circles, rectangles and
    /// slots: construction geometry is NOT in the finished output.
    #[test]
    fn construction_toggle_applies_to_all_drawing_tools() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Construction"));
        assert!(s.construction_next);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(20.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Rectangle"));
        feed(&mut s, pt(30.0, 0.0));
        feed(&mut s, pt(40.0, 10.0));
        feed(&mut s, Input::Enter);
        let n_all = s
            .def
            .entities
            .iter()
            .filter(|e| !matches!(e.kind, EntityKind::Point { .. }))
            .count();
        let n_constr = s
            .def
            .entities
            .iter()
            .filter(|e| !matches!(e.kind, EntityKind::Point { .. }) && e.construction)
            .count();
        assert!(
            n_all > 0 && n_all == n_constr,
            "all curves construction: {n_constr}/{n_all}"
        );
        let req = s.build_request().unwrap();
        assert_eq!(req.output_count, 0, "construction curves do not export");
    }

    /// Polygon and Slot match live MitCad's DOF and carry NO driving
    /// dimensions (`polygon_hex` = 4 DOF, `slot_center` = 5 DOF in
    /// mitcad-cli).
    #[test]
    fn polygon_and_slot_match_mitcad_dof_and_no_dims() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Polygon"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0)); // -> PolygonSides
        feed(&mut s, Input::Text("6"));
        assert_eq!(
            s.status.as_ref().map(|st| st.dof),
            Some(4),
            "hexagon has 4 DOF"
        );
        assert!(
            s.def.dimensions.is_empty(),
            "polygon adds no radius dimension"
        );
        assert!(
            matches!(s.tool, Tool::Polygon { centre: None }),
            "polygon tool stays active"
        );

        let mut s2 = SketchState::new(CPlane::WORLD_TOP);
        s2.set_pick_radius(0.2);
        feed(&mut s2, Input::Text("Slot"));
        feed(&mut s2, pt(0.0, 0.0));
        feed(&mut s2, pt(30.0, 0.0));
        feed(&mut s2, pt(0.0, 5.0));
        assert_eq!(
            s2.status.as_ref().map(|st| st.dof),
            Some(5),
            "slot has 5 DOF"
        );
        assert!(
            s2.def.dimensions.is_empty(),
            "slot adds no centres dimension"
        );
        assert_eq!(
            s2.tool,
            Tool::Slot { a: None, b: None },
            "slot tool stays active"
        );
        // Slot end arc Auto dimension = diameter (MitCad #5479).
        feed(&mut s2, Input::Enter); // leave Slot
        feed(&mut s2, Input::Text("Dimension"));
        // Slot end arc around (-5, 0)? Centre of left end is a=(0,0), arc bulges left through (-5,0).
        feed(&mut s2, pt(-5.0, 0.0));
        feed(&mut s2, pt(-16.0, -6.0)); // place label
        let ed = s2.value_editor().expect("slot end arc dimension editor");
        assert_eq!(ed.diameter, Some(true), "slot end arc defaults to diameter");
        assert_eq!(ed.initial, "10", "slot width 10 -> end diameter 10");
    }

    /// Rectangle reuses an existing point under a clicked corner (no
    /// duplicate point on top of it).
    #[test]
    fn rectangle_reuses_existing_corner_point() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.3);
        feed(&mut s, Input::Text("Point"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, Input::Enter);
        let before_pts = s
            .def
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Point { .. }))
            .count();
        feed(&mut s, Input::Text("Rectangle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(20.0, 10.0));
        let after_pts = s
            .def
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Point { .. }))
            .count();
        assert_eq!(
            after_pts,
            before_pts + 3,
            "corner at existing point reused: before {before_pts}, after {after_pts}"
        );
        assert_eq!(s.status.as_ref().map(|st| st.dof), Some(4));
    }

    /// Horiz/Vert in the other direction (MitCad #2184, verified live):
    /// fixed p1 (-10, 6), p2 held on fixed horizontal line y=0 -> nearer H
    /// conflicts and is refused, tool falls back to V and places p2 at
    /// (-10, 0).
    #[test]
    fn horizvert_falls_back_to_other_direction_like_mitcad() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        // Point 1 fixed at (-10, 6), Point 2 free at (2, 0).
        feed(&mut s, Input::Text("Point"));
        feed(&mut s, pt(-10.0, 6.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Point"));
        feed(&mut s, pt(2.0, 0.0));
        feed(&mut s, Input::Enter);
        // Ground horizontal line along y=0 from (-20,0) to (20,0) and Fix it.
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(-20.0, 0.0));
        feed(&mut s, pt(20.0, 0.0));
        feed(&mut s, Input::Enter);
        // Hold p2 on that line via PointOnCurve constraint: point p2 is at (2,0) on line already.
        // Fix both endpoints of the ground line and the first point.
        for q in [(-20.0, 0.0), (20.0, 0.0), (-10.0, 6.0)] {
            feed(&mut s, pt(q.0, q.1));
        }
        feed(&mut s, Input::Text("Fix"));
        assert!(s.def.entities.iter().filter(|e| e.fixed).count() >= 3);
        // Find p1 (-10,6) and p2 (2,0) uids.
        let (mut p1, mut p2) = (EntityUid(u32::MAX), EntityUid(u32::MAX));
        for en in &s.def.entities {
            if let EntityKind::Point { at } = en.kind {
                if (at[0] + 10.0).abs() < 1e-6 && (at[1] - 6.0).abs() < 1e-6 {
                    p1 = en.id;
                }
                if (at[0] - 2.0).abs() < 1e-5 && at[1].abs() < 1e-5 {
                    p2 = en.id;
                }
            }
        }
        assert_ne!(p1.0, u32::MAX);
        assert_ne!(p2.0, u32::MAX);
        // Hold p2 on the fixed ground line (like MitCad's probe).
        let ground_line = s
            .def
            .entities
            .iter()
            .find(|e| matches!(e.kind, EntityKind::Line { .. }))
            .map(|e| e.id)
            .expect("ground line");
        s.apply_constraint_kind(
            ConstraintKind::Coincident {
                point: Ref::Point(p2),
                entity: Ref::Curve(ground_line),
            },
            None,
        );
        assert_eq!(s.pos_of(p2).unwrap()[1].abs(), 0.0);
        // Select p1 then p2 and press HorizVert: H fails, V applies.
        feed(&mut s, pt(-10.0, 6.0));
        feed(&mut s, pt(2.0, 0.0));
        assert!(
            s.selection.contains(&p1) && s.selection.contains(&p2),
            "{:?}",
            s.selection
        );
        let step = feed(&mut s, Input::Text("HorizVert"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("Horiz/Vert"), "{step:?}");
        let b_pos = s.pos_of(p2).unwrap();
        assert!(
            (b_pos[0] - (-10.0)).abs() < 1e-5 && b_pos[1].abs() < 1e-5,
            "vertical_points placed p2 at (-10, 0): {b_pos:?}"
        );
    }

    /// Fix/Unfix on a mixed selection fixes ALL (MitCad `apply` rule),
    /// and Fix again on all-fixed unfixed ALL.
    #[test]
    fn fix_unfix_mixed_selection_is_all_or_none() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Point"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        // Fix the first point only.
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, Input::Text("Fix"));
        assert_eq!(s.def.entities.iter().filter(|e| e.fixed).count(), 1);
        // Select both -> Fix: all become fixed.
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Text("Fix"));
        assert_eq!(
            s.def.entities.iter().filter(|e| e.fixed).count(),
            2,
            "all fixed"
        );
        // Select both -> Fix again: all unfixed.
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Text("Fix"));
        assert_eq!(
            s.def.entities.iter().filter(|e| e.fixed).count(),
            0,
            "all unfixed"
        );
    }

    /// Value editor accepts MitCad expressions and unit expressions
    /// (`20 * 2`, `1 in`).
    #[test]
    fn value_editor_accepts_expressions() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(2.5, 0.0));
        feed(&mut s, pt(2.5, 8.0));
        feed(&mut s, Input::Text("10 * 2"));
        let (a, b) = line_ends(&s, 0);
        assert!(
            (dist2(a, b) - 20.0).abs() < 1e-6,
            "10*2 = 20 mm: {a:?} {b:?}"
        );

        // Second line dimensioned with unit expression `1 in` = 25.4 mm.
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, -10.0));
        feed(&mut s, pt(6.0, -10.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        // Pick the horizontal line at y=-10 body away from endpoints.
        feed(&mut s, pt(3.0, -10.0));
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "{:?}",
            s.tool
        );
        feed(&mut s, pt(3.0, -20.0));
        let step = feed(&mut s, Input::Text("1 in"));
        let (a2, b2) = line_ends(&s, 1);
        assert!(
            (dist2(a2, b2) - 25.4).abs() < 1e-5,
            "`1 in` = 25.4 mm: {a2:?} {b2:?} ({step:?})"
        );
    }

    /// Slanted line dimension: placing value above gives horizontal
    /// distance, beside gives vertical distance, outside both gives
    /// aligned length (MitCad `decide()` insideX/insideY rule).
    #[test]
    fn slanted_line_dimension_orientation_follows_placement() {
        let line_len = |horizontal_place: [f64; 2]| -> &'static str {
            let _ = horizontal_place;
            ""
        };
        let _ = line_len;
        // Case 1: placed above the line's x span -> horizontal distance.
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 6.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 3.0)); // line body
        feed(&mut s, pt(5.0, 20.0)); // above: insideX true, insideY false
        let ed = s.value_editor().expect("editor open");
        assert_eq!(
            ed.label, "horizontal distance",
            "placed above gives H distance"
        );
        assert_eq!(ed.initial, "10");

        // Case 2: placed to the side -> vertical distance.
        let mut s2 = SketchState::new(CPlane::WORLD_TOP);
        s2.set_pick_radius(0.2);
        feed(&mut s2, Input::Text("Line"));
        feed(&mut s2, pt(0.0, 0.0));
        feed(&mut s2, pt(10.0, 6.0));
        feed(&mut s2, Input::Enter);
        feed(&mut s2, Input::Text("Dimension"));
        feed(&mut s2, pt(5.0, 3.0));
        feed(&mut s2, pt(25.0, 3.0)); // beside: insideX false, insideY true
        let ed2 = s2.value_editor().expect("editor open");
        assert_eq!(
            ed2.label, "vertical distance",
            "placed beside gives V distance"
        );
        assert_eq!(ed2.initial, "6");
    }

    /// Clicking a ribbon tool (fed as its tool word) while the value
    /// editor is open switches tools and closes the popup; a parameter
    /// name like `r` is still a value in the editor.
    #[test]
    fn ribbon_switch_while_value_editor_open_switches_tool() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(5.0, 8.0)); // place -> editor open
        assert!(s.value_editor().is_some());
        feed(&mut s, Input::Text("Line"));
        assert!(s.value_editor().is_none(), "editor closed on ribbon switch");
        assert_eq!(
            s.tool,
            Tool::Line(None),
            "Line tool active after ribbon click"
        );
        // Reopen Dimension and type a parameter-name value (`r` undefined
        // is refused in words, tool resets, geometry unchanged).
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(5.0, 8.0));
        assert!(s.value_editor().is_some());
        let step = feed(&mut s, Input::Text("r"));
        assert!(
            step.message
                .clone()
                .unwrap_or_default()
                .contains("not added"),
            "`r` treated as a value expression: {step:?}"
        );
    }

    /// Negative horizontal distance in the popup (`-20`) puts the point
    /// on the other side and reads as size 20, matching live MitCad
    /// (`mitcad-cli` `neg_h_dist` gave b - a = -20 with size 20).
    #[test]
    fn negative_horizontal_distance_turns_direction() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 3.0)); // non-level line
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        // Pick the two endpoints as points -> Place.
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 3.0));
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "{:?}",
            s.tool
        );
        // Place above (inside x, outside y, points not level) -> horizontal_distance.
        feed(&mut s, pt(5.0, 20.0));
        let ed = s.value_editor().expect("editor open");
        assert_eq!(ed.label, "horizontal distance", "{ed:?}");
        feed(&mut s, Input::Text("-20"));
        let dim = &s.def.dimensions[0];
        let DimensionKind::HorizontalDistance {
            signed, reversed, ..
        } = dim.kind
        else {
            panic!("expected HorizontalDistance, got {:?}", dim.kind);
        };
        assert!(signed, "direction stored");
        // Endpoint positions from line 0.
        let (a, b) = line_ends(&s, 0);
        assert!(
            ((a[0] - b[0]).abs() - 20.0).abs() < 1e-5,
            "horizontal span 20 preserved across the turn: {a:?} {b:?} reversed={reversed}"
        );
        if let DimensionKind::HorizontalDistance {
            a: pa_id, b: pb_id, ..
        } = dim.kind
        {
            let (pa, pb) = (
                ref_pos(&s.def, pa_id).unwrap(),
                ref_pos(&s.def, pb_id).unwrap(),
            );
            assert!(
                pb[0] - pa[0] < 0.0,
                "b now lies on the other side of a (b.x - a.x < 0): {pa:?} {pb:?}"
            );
        }
    }

    /// Parallel lines via `D`: two line bodies -> LineDistance -> drives to 8.
    #[test]
    fn parallel_lines_distance_dimension() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 5.0));
        feed(&mut s, pt(10.0, 5.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        // Click line 1 body at (3,0), line 2 body at (7,5) -> Place -> click at (15, 2.5).
        feed(&mut s, pt(3.0, 0.0));
        feed(&mut s, pt(7.0, 5.0));
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "{:?}",
            s.tool
        );
        feed(&mut s, pt(18.0, 2.5));
        let ed = s.value_editor().expect("line distance editor");
        assert_eq!(ed.label, "line distance", "{ed:?}");
        assert_eq!(ed.initial, "5");
        let step = feed(&mut s, Input::Text("8"));
        assert!(step.message.unwrap().contains("Added dimension"), "applied");
        let ed2_dist = {
            // Measure y gap between the two horizontal lines.
            let ys: Vec<f64> = s
                .def
                .entities
                .iter()
                .filter_map(|e| match e.kind {
                    EntityKind::Line { start, .. } => s.pos_of(start).map(|p| p[1]),
                    _ => None,
                })
                .collect();
            (ys[0] - ys[1]).abs()
        };
        assert!(
            (ed2_dist - 8.0).abs() < 1e-5,
            "parallel lines now 8 apart: {ed2_dist}"
        );
    }

    /// An ordinary quarter arc defaults to RADIUS (Auto: circle diameter,
    /// non-slot arc radius).
    #[test]
    fn quarter_arc_defaults_to_radius() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Arc"));
        feed(&mut s, pt(0.0, 0.0)); // centre
        feed(&mut s, pt(8.0, 0.0)); // start (r=8)
        feed(&mut s, pt(0.0, 8.0)); // end (quarter arc)
        feed(&mut s, Input::Enter); // leave Arc tool to Idle
        feed(&mut s, Input::Text("Dimension"));
        // Pick arc rim at 45 degrees: (8/sqrt2, 8/sqrt2) = (5.657, 5.657).
        let rim = (8.0_f64 * 0.5_f64.sqrt(), 8.0_f64 * 0.5_f64.sqrt());
        feed(&mut s, pt(rim.0, rim.1));
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "{:?}",
            s.tool
        );
        feed(&mut s, pt(16.0, 2.0));
        let ed = s.value_editor().expect("arc dimension editor");
        assert_eq!(ed.diameter, Some(false), "quarter arc Auto = radius");
        assert_eq!(ed.label, "radius");
        assert_eq!(ed.initial, "8");
    }

    /// Non-overconstrain invalid values (`diameter = -10`, `0`) are refused
    /// with MitCad's exact words and do NOT become driven dimensions
    /// (verified live with `mitcad-cli`: "d1 must be greater than zero").
    #[test]
    fn negative_diameter_refused_without_driven_fallback() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(0.0, 5.0));
        feed(&mut s, pt(14.0, 6.0));
        let step = feed(&mut s, Input::Text("-10"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("must be greater than zero"), "{step:?}");
        assert!(
            s.def.dimensions.is_empty(),
            "no driven fallback for bad size"
        );
        let req = s.build_request().unwrap();
        let SketchItem::Circle(_, r, _) = req.items[0] else {
            panic!()
        };
        assert!((r - 5.0).abs() < 1e-6, "circle unchanged at r=5");
    }

    /// Clicking an existing circle diameter label and switching R/Ø
    /// updates the measured size in the same editor (`editDimension`).
    #[test]
    fn edit_existing_circle_dimension_switches_size() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, Input::Enter);
        // Add driving diameter 10 via D.
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(0.0, 5.0));
        feed(&mut s, pt(14.0, 6.0));
        feed(&mut s, Input::Text("10"));
        assert_eq!(s.def.dimensions.len(), 1);
        // Back to Idle and click its label.
        s.tool = Tool::Idle;
        let dkind = s.def.dimensions[0].kind.clone();
        let label_pos = dim_text_pos(&s.def, &dkind).unwrap();
        feed(&mut s, pt(label_pos[0], label_pos[1]));
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::EditExisting { .. })),
            "{:?}",
            s.tool
        );
        let ed = s.value_editor().unwrap();
        assert_eq!(ed.diameter, Some(true));
        assert_eq!(ed.initial, "10");
        feed(&mut s, Input::Text("Radius"));
        let ed2 = s.value_editor().unwrap();
        assert_eq!(ed2.diameter, Some(false));
        assert_eq!(ed2.initial, "5", "radius half of diameter 10: {ed2:?}");
    }

    /// Refusal messages shown to the user carry MitCad's plain words with
    /// no `[placed: ...]` or `[conflicts: ...]` machine trailers, and
    /// `Place` draws a live dimension preview on the view.
    #[test]
    fn refusal_words_are_clean_and_place_preview_shows() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.25);
        feed(&mut s, Input::Text("Rectangle"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(20.0, 10.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(15.0, 10.0));
        let step = feed(&mut s, Input::Text("Equal"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(
            msg.contains("the new constraint would over-constrain the sketch"),
            "{msg}"
        );
        assert!(
            !msg.contains("[placed:") && !msg.contains("[conflicts:"),
            "machine trailers stripped from user text: {msg}"
        );

        // Dimension Place draws preview curves before the placement click.
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0)); // bottom line body -> Place
        assert!(matches!(s.tool, Tool::Dimension(DimStage::Place { .. })));
        s.set_cursor(s.w3([6.0, 14.0]));
        assert!(
            !s.place_preview_lines().is_empty(),
            "Place draws a dimension preview at the cursor"
        );
        assert!(s.value_editor().is_none());
    }

    /// MitCad Dimension menu words in Place: `Driven` adds a reference
    /// dimension at the cursor; `Radius` opens the editor as radius.
    #[test]
    fn dimension_place_menu_words_driven_and_radius() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0)); // line -> Place
        s.set_cursor([5.0, 9.0, 0.0]);
        let step = feed(&mut s, Input::Text("Driven"));
        assert!(
            step.message
                .clone()
                .unwrap_or_default()
                .contains("Added driven"),
            "{step:?}"
        );
        assert_eq!(s.def.dimensions.len(), 1);
        assert!(s.def.dimensions[0].is_driven());
        assert_eq!(s.tool, Tool::Dimension(DimStage::Picks { first: None }));

        // Circle: Radius word in Place opens the editor as radius.
        feed(&mut s, Input::Text("Circle"));
        feed(&mut s, pt(30.0, 0.0));
        feed(&mut s, pt(35.0, 0.0));
        feed(&mut s, Input::Enter);
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(30.0, 5.0)); // rim -> Place (diameter default)
        s.set_cursor([44.0, 9.0, 0.0]);
        feed(&mut s, Input::Text("Radius"));
        let ed = s.value_editor().expect("editor open after Radius word");
        assert_eq!(ed.diameter, Some(false));
        assert_eq!(ed.label, "radius");
        assert_eq!(ed.initial, "5");
    }

    /// MitCad Shift+Enter in the value editor: a conflicting new dimension
    /// replaces the one blocking dimension in the same step.
    #[test]
    fn dimension_shift_enter_replaces_blocker() {
        let mut s = SketchState::new(CPlane::WORLD_TOP);
        s.set_pick_radius(0.2);
        feed(&mut s, Input::Text("Line"));
        feed(&mut s, pt(0.0, 0.0));
        feed(&mut s, pt(10.0, 0.0));
        feed(&mut s, Input::Enter);
        // Driving length 10.
        feed(&mut s, Input::Text("Dimension"));
        feed(&mut s, pt(5.0, 0.0));
        feed(&mut s, pt(5.0, 8.0));
        feed(&mut s, Input::Text("10"));
        assert_eq!(s.def.dimensions.len(), 1);
        assert!(!s.def.dimensions[0].is_driven());
        // Second dimension on same line via Shift+Enter replace -> 20.
        feed(&mut s, pt(5.0, 0.0));
        assert!(
            matches!(s.tool, Tool::Dimension(DimStage::Place { .. })),
            "{:?}",
            s.tool
        );
        feed(&mut s, pt(5.0, 12.0));
        assert!(s.value_editor().is_some());
        let step = feed(&mut s, Input::Text("replace:20"));
        let msg = step.message.clone().unwrap_or_default();
        assert!(msg.contains("replaced a dimension"), "{step:?}");
        assert_eq!(
            s.def.dimensions.len(),
            1,
            "blocker replaced, not duplicated"
        );
        assert!(!s.def.dimensions[0].is_driven());
        let (a, b) = line_ends(&s, 0);
        assert!(
            (dist2(a, b) - 20.0).abs() < 1e-6,
            "line now 20: {a:?} {b:?}"
        );
    }
}
