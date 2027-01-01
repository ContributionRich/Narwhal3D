// SPDX-License-Identifier: GPL-3.0-or-later
//! Runs commands through `narwhal_command_core`: the catalog resolves typed names
//! (exact, alias, prefix, then a single fuzzy match) and `engine::Session` runs the
//! command's protocol (prompts, options, typed coordinates, Enter/Esc). The host only
//! performs each effect and acknowledges it, exactly as the current runtime does.
//!
//! Implemented in this host: [`NATIVE_HOST_COMMANDS`] (a `command_core` session whose
//! effect the host performs) and the app's own dispatchers (`app::HOST_RUN_COMMANDS`,
//! `app::HOST_CHROME_KEYS`, the selection policy). Everything else in the catalog is
//! refused by name with [`NOT_YET`]; the exact list is [`NATIVE_HOST_REFUSED`], and the
//! coverage tests pin it, so a new catalog command cannot do nothing.

use narwhal_command_core::catalog::{Catalog, Executor, HostFacts, Provider};
use narwhal_command_core::engine::{
    CommandId, Error, Input, Outcome, Payload, Reply, Session, StickyStore, SurfaceStep, Transition,
};
use narwhal_command_core::evaluate_uv_pt::EvaluateUvPtRequest;
use narwhal_command_core::protocol::{Arg, CPlane, Context, StepKind};

fn boolean(op: &'static str, names: Vec<String>, delete_input: bool) -> Effect {
    Effect::Boolean {
        op,
        targets: names.len(),
        delete: if delete_input {
            names.clone()
        } else {
            Vec::new()
        },
        names,
    }
}

pub const NATIVE_HOST_COMMANDS: &[CommandId] = &[
    CommandId::Point,
    CommandId::Hide,
    CommandId::Lock,
    CommandId::Show,
    CommandId::Unlock,
    CommandId::Rotate,
    CommandId::Scale,
    CommandId::Mirror,
    CommandId::Ellipse,
    CommandId::Polygon,
    CommandId::Plane,
    CommandId::Array,
    CommandId::ArrayPolar,
    CommandId::ArrayLinear,
    CommandId::Cylinder,
    CommandId::Divide,
    CommandId::Extend,
    CommandId::Line,
    CommandId::Polyline,
    CommandId::Circle,
    CommandId::Arc,
    CommandId::Rectangle,
    CommandId::Box,
    CommandId::Delete,
    CommandId::Move,
    CommandId::Copy,
    CommandId::BooleanUnion,
    CommandId::BooleanDifference,
    CommandId::BooleanIntersection,
    CommandId::ExtrudeCrv,
    CommandId::Revolve,
    CommandId::Pipe,
    CommandId::Loft,
    CommandId::FilletEdge,
    CommandId::ChamferEdge,
    CommandId::Scale2D,
    CommandId::Scale1D,
    CommandId::Rotate3D,
    CommandId::Orient,
    CommandId::Orient3Pt,
    CommandId::Fillet,
    CommandId::Chamfer,
    CommandId::Join,
    CommandId::Offset,
    CommandId::Split,
    CommandId::Trim,
    CommandId::Curvature,
    CommandId::CrvDeviation,
    CommandId::Sphere,
    CommandId::Cone,
    CommandId::Torus,
    CommandId::Ellipsoid,
    CommandId::TruncatedCone,
    CommandId::Pyramid,
    CommandId::TruncatedPyramid,
    CommandId::Tube,
    CommandId::PlanarSrf,
    CommandId::EdgeSrf,
    CommandId::Cap,
    CommandId::ExtrudeSrf,
    CommandId::ExtrudeCrvToPoint,
    CommandId::ExtrudeCrvTapered,
    CommandId::Sweep1,
    CommandId::OffsetSrf,
    CommandId::Shell,
    CommandId::SrfPt,
    CommandId::DupEdge,
    CommandId::DupBorder,
    CommandId::Curve,
    CommandId::CurveThroughPt,
    CommandId::CurveThroughPolyline,
    CommandId::ExtractWireframe,
    CommandId::Catenary,
    CommandId::Conic,
    CommandId::CurveThroughSrfControlPt,
    CommandId::MoveFace,
    CommandId::MoveEdge,
    CommandId::Sweep2,
    CommandId::EvaluateUVPt,
    CommandId::MeshSphere,
    CommandId::MeshBox,
    CommandId::MeshEllipsoid,
    CommandId::MeshTruncatedCone,
    CommandId::ExtrudeSrfToPoint,
    CommandId::ExtrudeSrfAlongCrv,
    CommandId::Slab,
    CommandId::BlendSrf,
    CommandId::MatchSrf,
    CommandId::WireCut,
];

/// The named refusal for a catalog command the native host does not run yet.
pub const NOT_YET: &str = "not available in the native host yet";

/// Catalog keys with no handler on the native host's typed-command path, in catalog
/// order. Exactly one row per refused entry: a new catalog command fails the coverage
/// test until it is wired or listed here, and a wired one fails until its row is
/// removed. Wiring these command families is the rest of #1303.
pub const NATIVE_HOST_REFUSED: &[&str] = &[];

/// The named refusal for a catalog key, or `None` when the host runs it.
pub fn refusal(key: &str) -> Option<&'static str> {
    NATIVE_HOST_REFUSED.contains(&key).then_some(NOT_YET)
}

/// A regular polygon's closed vertex loop. MEASURED (bridge.make_polygon and the
/// solid_commands note on rhino3dm's polygons): inscribed has a CORNER on the frame's
/// +x at `radius`; circumscribed has a SIDE MIDPOINT on +x at `radius`, so its corners
/// sit at `radius / cos(pi / n)`, turned by `pi / n`.
pub fn polygon_vertices(
    c: [f64; 3],
    x: [f64; 3],
    y: [f64; 3],
    radius: f64,
    sides: u32,
    inscribed: bool,
) -> Vec<[f64; 3]> {
    let n = sides.max(3) as usize;
    let half = std::f64::consts::PI / n as f64;
    let (r, turn) = if inscribed {
        (radius, 0.0)
    } else {
        (radius / half.cos(), half)
    };
    let mut out: Vec<[f64; 3]> = (0..n)
        .map(|k| {
            let t = turn + std::f64::consts::TAU * k as f64 / n as f64;
            let (cs, sn) = (r * t.cos(), r * t.sin());
            [
                c[0] + x[0] * cs + y[0] * sn,
                c[1] + x[1] * cs + y[1] * sn,
                c[2] + x[2] * cs + y[2] * sn,
            ]
        })
        .collect();
    out.push(out[0]);
    out
}

/// OURS: the reference application's default absolute tolerance (model units) until the document has one.
pub const DOCUMENT_TOLERANCE: f64 = 0.001;

/// A document change the host must make, then acknowledge with [`Runner::applied`].
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Point([f64; 3]),
    Line([f64; 3], [f64; 3]),
    /// Ordered vertices; closed when the last repeats the first.
    Polyline(Vec<[f64; 3]>),
    /// Centre, radius, frame x and y.
    Circle([f64; 3], f64, [[f64; 3]; 2]),
    /// Start, a point on the arc, end.
    Arc([f64; 3], [f64; 3], [f64; 3]),
    /// Four corners and the Rounded radius (if any).
    Rectangle([[f64; 3]; 4], Option<f64>),
    /// Base corners, height and the CPlane the height was given in.
    Box([f64; 3], [f64; 3], f64, CPlane),
    Delete(Vec<String>),
    /// Fillet / Chamfer between two curves: command_core's exact output curves.
    /// Join the named curves end to end (selection order).
    Join(Vec<String>),
    /// Offset one curve (command_core's request; pure_core computes it exactly).
    Offset(narwhal_command_core::offset::OffsetRequest),
    /// Cut curves at command_core's planned intervals.
    Split(narwhal_command_core::split::SplitRequest),
    /// Keep command_core's spans of the picked curve.
    Trim(narwhal_command_core::trim::TrimRequest),
    /// Curvature's MarkCurvature: the evaluated point and its curvature circles.
    MarkCurvature {
        point: [f64; 3],
        circles: Vec<narwhal_pure_core::curvature::CurvatureCircle>,
        report: String,
    },
    /// EvaluateUVPt: report the exact (u, v) at the picked point, optionally
    /// creating a point there (`create_point`) as one Undo step.
    EvaluateUVPt(EvaluateUvPtRequest),
    /// MeshSphere (#1223): the validated centre, frame, radius and counts; the
    /// exact mesh is built by `MeshSphereRequest::mesh` as it is performed.
    MeshSphere(narwhal_command_core::mesh_sphere::MeshSphereRequest),
    /// MeshBox (#1222): stored as the quad mesh `MeshBoxRequest::mesh` builds.
    MeshBox(narwhal_command_core::mesh_box::MeshBoxRequest),
    /// MeshEllipsoid (#1486): the mesh `MeshEllipsoidRequest::mesh` builds.
    MeshEllipsoid(narwhal_command_core::mesh_quadrics::MeshEllipsoidRequest),
    /// MeshTruncatedCone (#1487): the mesh `MeshTruncatedConeRequest::mesh` builds.
    MeshTruncatedCone(narwhal_command_core::mesh_quadrics::MeshTruncatedConeRequest),
    Corner {
        chamfer: bool,
        request: narwhal_command_core::fillet::CornerRequest,
    },
    /// ArcBlend: two tangent arcs blending two curves (command_core's exact request).
    ArcBlend(narwhal_command_core::arc_blend::ArcBlendRequest),
    /// ConvertToSingleSpans: exact single-span pieces for multi-span curves.
    ConvertToSingleSpans(
        narwhal_command_core::convert_to_single_spans::ConvertToSingleSpansRequest,
    ),
    /// MakeNonPeriodic: the clamped curve for each periodic input.
    MakeNonPeriodic(narwhal_command_core::make_nonperiodic::MakeNonPeriodicRequest),
    /// MakeUniform: the uniform curve for each changed input, replaced in place.
    MakeUniform(narwhal_command_core::make_uniform::MakeUniformRequest),
    /// MakePeriodic: the exact periodic curve for each closed source curve.
    MakePeriodic(narwhal_command_core::make_periodic::MakePeriodicRequest),
    /// Object mode for the named objects (1 hidden, 2 locked).
    SetMode(Vec<String>, u8),
    /// Every object in mode `.0` back to normal (Show: 1, Unlock: 2).
    ClearMode(u8),
    /// The named objects under the row-major affine `m`, in place or as copies.
    Transform {
        names: Vec<String>,
        m: [f64; 16],
        copy: bool,
    },
    /// Each object translated by the image of its bounding-box centre under `m`
    /// (Scale's Rigid), in place or as copies.
    Rigid {
        names: Vec<String>,
        m: [f64; 16],
        copy: bool,
    },
    /// One copy of every named object per transform (arrays).
    CopyEach(Vec<String>, Vec<[f64; 16]>),
    /// Exact ellipse: centre, the two semi-axis vectors, and focus points to mark.
    Ellipse([f64; 3], [f64; 3], [f64; 3], Vec<[f64; 3]>),
    /// One planar surface on four corners.
    PlanarSurface([[f64; 3]; 4]),
    /// Centre, radius, height, frame x and y.
    Cylinder([f64; 3], f64, f64, [[f64; 3]; 2]),
    /// An exact solid primitive (Sphere..Tube).
    Primitive(narwhal_command_core::primitives::PrimitiveRequest),
    Divide(narwhal_command_core::divide::DivideRequest),
    Extend(narwhal_command_core::extend::ExtendRequest),
    /// Exact OCCT solids/surfaces from curves (recipes replayed by geometry_core).
    ExtrudeCrv(narwhal_command_core::extrude::ExtrudeRequest),
    /// The unified Extrude (#1219): curves and planar surfaces, straight or tapered.
    Extrude(narwhal_command_core::extrude::ExtrudeCommandRequest),
    Revolve(narwhal_command_core::revolve::RevolveRequest),
    Pipe(narwhal_command_core::pipe::PipeRequest),
    /// A surface command's exact build (`surface_cmds`).
    Surface(Box<narwhal_command_core::surface_cmds::SurfaceRequest>),
    Curves(Box<narwhal_command_core::curve_cmds::CurveRequest>),
    Loft {
        names: Vec<String>,
        style: &'static str,
        closed: bool,
        start_point: Option<[f64; 3]>,
        end_point: Option<[f64; 3]>,
    },
    /// FilletEdge (`chamfer` false) / ChamferEdge on an exact solid's edges.
    Bevel {
        chamfer: bool,
        bevel: narwhal_command_core::engine::BevelEffect,
    },
    Move(Vec<String>, [f64; 3]),
    Copy(Vec<String>, Vec<[f64; 3]>),
    /// `op` (UNION, DIFFERENCE, INTERSECTION), operands (Difference: targets then
    /// cutters), the target count, and which operands to delete.
    Boolean {
        op: &'static str,
        names: Vec<String>,
        targets: usize,
        delete: Vec<String>,
    },
}

/// What happened, for the transcript and the caller.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub messages: Vec<String>,
    pub effect: Option<Effect>,
}

struct Active {
    name: String,
    session: Session,
    prompt: String,
    effect: Option<(u64, u64)>,
    /// ExtrudeCrv: the reference curve's start and plane were reported.
    framed: bool,
    /// The pending effect's sticky `(radius, height)`, remembered once it is applied.
    remember: Option<[f64; 2]>,
    /// Rotate's centre or Rotate3D's axis ends, remembered once the effect is applied.
    rotation: Option<Vec<[f64; 3]>>,
    /// The axis the pending rotation turns about, remembered once it is applied.
    remember_axis: Option<[[f64; 3]; 2]>,
    id: CommandId,
}

/// A running command set aside while the app asks its own questions for it
/// ([`Runner::park`]).
pub struct Parked(Active);

pub struct Runner {
    catalog: Catalog,
    active: Option<Active>,
    request: u64,
    pub revision: u64,
    /// The document selection (object names), offered to commands that preselect.
    pub selection: Vec<String>,
    /// The active view's construction plane (typed coordinates are CPlane coordinates).
    pub cplane: CPlane,
    /// Curvature on a polysurface: every face's exact surface; each picked point measures
    /// the face whose surface comes nearest it (OURS).
    pub curvature_faces: Vec<narwhal_command_core::curvature::CurvatureTarget>,
    /// Pipe's first rail while it asks for radii: points are measured from it.
    pub pipe_rail: Option<crate::document::NurbsCurve>,
    /// Sphere/Cone/Cylinder: the `(radius, height)` each last USED, its next `<default>`s
    /// (MEASURED `_StickySizeMixin`, per command class for the process).
    sticky: Vec<(CommandId, [f64; 2])>,
    /// Rotate's and Rotate3D's last axis (UseLastCenter, UseLastAxis).
    last_axis: Vec<(CommandId, [[f64; 3]; 2])>,
    /// The last acknowledged extrusion distance (ExtrudeCrv, Extrude, ExtrudeSrf): the
    /// next extrusion's Enter default, as command_core's session registry keeps it.
    extrude_distance: f64,
    /// Sticky option values (`engine::StickyStore`).
    options: StickyStore,
    /// Circle or Arc ended at `Tangent`, which the host runs, with Arc's `Radius`.
    tangent: Option<(&'static str, Option<f64>)>,
    /// Line ended at one of its host curve modes (`LINE_HOST_MODES`).
    line_mode: Option<&'static str>,
    /// Rotate UseLastCenter: the centre of the last applied Rotate.
    last_center: Option<[f64; 3]>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

fn error_text(e: Error, option: &str) -> String {
    match e {
        Error::Unsupported => format!("{option}: not implemented yet"),
        other => format!("Error: {other:?}"),
    }
}

impl Runner {
    pub fn new() -> Self {
        let mut catalog = Catalog::build(&HostFacts {
            document_adapter: true,
            // This host performs CreatePolyline (`App::perform`).
            native_polyline: true,
            ..Default::default()
        });
        // EvaluateUVPt and MeshSphere are registered ahead of the reference app's UI
        // menu, so the measured registry dump has no row for them; the native
        // catalog exposes them.
        catalog.register(Provider::Commands, "EvaluateUVPt");
        catalog.register(Provider::Commands, "MeshSphere");
        catalog.register(Provider::Commands, "MeshBox");
        // #1486, #1487: new mesh primitives with no measured registry row.
        catalog.register(Provider::Commands, "MeshEllipsoid");
        catalog.register(Provider::Commands, "MeshTruncatedCone");
        // #1216, #1375, #1218: new surface commands with no measured registry row.
        catalog.register(Provider::Commands, "ExtrudeSrfToPoint");
        catalog.register(Provider::Commands, "ExtrudeSrfAlongCrv");
        catalog.register(Provider::Commands, "Slab");
        // #1413, #1414: exact surface blending and matching, no measured registry row.
        catalog.register(Provider::Commands, "BlendSrf");
        catalog.register(Provider::Commands, "MatchSrf");
        // #1382: no measured registry row.
        catalog.register(Provider::Commands, "WireCut");
        Self {
            catalog,
            active: None,
            request: 0,
            revision: 1,
            selection: Vec::new(),
            cplane: CPlane::WORLD_TOP,
            curvature_faces: Vec::new(),
            pipe_rail: None,
            sticky: Vec::new(),
            last_axis: Vec::new(),
            extrude_distance: 0.0,
            options: StickyStore::new(),
            tangent: None,
            line_mode: None,
            last_center: None,
        }
    }

    /// The Line curve mode handed to the host, if Line just ended at one.
    pub fn take_line_mode(&mut self) -> Option<&'static str> {
        self.line_mode.take()
    }

    /// The command that handed `Tangent` to the host, and the radius it had.
    pub fn take_tangent(&mut self) -> Option<(&'static str, Option<f64>)> {
        self.tangent.take()
    }

    /// Sets the running command aside, options and all; [`Self::unpark`] goes on with it.
    pub fn park(&mut self) -> Option<Parked> {
        self.active.take().map(Parked)
    }

    pub fn unpark(&mut self, parked: Parked) {
        self.active = Some(parked.0);
    }

    /// The catalog to change (OptionsImport adds aliases).
    pub fn catalog_mut(&mut self) -> &mut Catalog {
        &mut self.catalog
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Replaces the command catalog (OptionsImport's atomic alias import).
    pub fn set_catalog(&mut self, catalog: Catalog) {
        self.catalog = catalog;
    }

    pub fn active_name(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.name.as_str())
    }

    /// FilletEdge/ChamferEdge: the picked edge ids in pick order (empty when idle
    /// or not a bevel session), for persistent on-screen highlighting.
    pub fn bevel_picked_edges(&self) -> Vec<u64> {
        let Some(a) = self.active.as_ref() else {
            return Vec::new();
        };
        match a.session.bevel_state() {
            Ok(s) => s.edges.iter().map(|e| e[0] as u64).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Sweep1, Sweep2 or Pipe ChainEdges collecting a rail: whether only edges without a corner
    /// follow, and whether the chain goes on from the start and from the end of the edge.
    pub fn sweep_chain(&self) -> Option<(bool, [bool; 2])> {
        let session = &self.active.as_ref()?.session;
        session.sweep_chain()
    }

    /// The running command's prompt, or `None` when idle.
    pub fn prompt(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.prompt.as_str())
    }

    /// The running command's MODE options in effect (`Session::active_modes`; the
    /// old app underlined these at the prompt).
    pub fn active_modes(&self) -> Vec<String> {
        self.active
            .as_ref()
            .map(|a| a.session.active_modes())
            .unwrap_or_default()
    }

    /// The live FilletEdge / ChamferEdge session's state.
    pub fn bevel_state(&self) -> Option<narwhal_command_core::engine::BevelStateSnapshot> {
        self.active.as_ref()?.session.bevel_state().ok()
    }

    /// Takes the last name typed into the running command's object set.
    pub fn pop_pending_multi(&mut self) -> Option<String> {
        self.active.as_mut()?.session.pop_pending_multi()
    }

    /// Object names an EARLIER selection step of the running command already took
    /// (Sweep1's rail at its cross-section prompt, Boolean's first set at the second).
    /// Empty unless the current step is itself a selection step (`Protocol::consumed_names`).
    pub fn consumed_picks(&self) -> Vec<String> {
        let Some(a) = self.active.as_ref() else {
            return Vec::new();
        };
        let protocol = a.session.protocol();
        if !matches!(
            protocol.current_kind(),
            Some(StepKind::Objects | StepKind::ObjectsMulti)
        ) {
            return Vec::new();
        }
        protocol.consumed_names()
    }

    /// Object names earlier selection steps of the running command took, at any later
    /// step: what draws highlighted until the command ends (`Scene::picked`).
    pub fn picked_this_command(&self) -> Vec<String> {
        self.active
            .as_ref()
            .map(|a| a.session.protocol().consumed_names())
            .unwrap_or_default()
    }

    /// The kind of input the running command is prompting for.
    pub fn step_kind(&self) -> Option<StepKind> {
        self.active
            .as_ref()
            .and_then(|a| a.session.protocol().current_kind())
    }

    /// Whether the running command is asking for a point (a fixed point step, or
    /// the next of a variable count of points).
    pub fn point_prompt(&self) -> bool {
        let Some(a) = self.active.as_ref() else {
            return false;
        };
        let protocol = a.session.protocol();
        match protocol.current_kind() {
            Some(k) => k == StepKind::Point,
            None => protocol.descriptor().variable_points,
        }
    }

    /// Whether the running command would refuse `text` as an answer (a private trial
    /// feed: the session is not changed). A refusal leaves the step where it was with
    /// a message and no effect.
    pub fn refuses_text(&self, text: &str) -> bool {
        let Some(a) = self.active.as_ref() else {
            return false;
        };
        let before = a.session.protocol();
        let (args, index) = (before.args.len(), before.step_index);
        match a.session.feed(
            self.request + 1,
            self.revision,
            Input::Text(text),
            &Context {
                selection: &self.selection,
                cplane: self.cplane,
                ..Default::default()
            },
        ) {
            Ok((session, reply)) => {
                let after = session.protocol();
                reply.effect.is_none()
                    && !reply.message.is_empty()
                    && after.args.len() == args
                    && after.step_index == index
            }
            Err(_) => true,
        }
    }

    /// A solid primitive's (or Cylinder's / Fillet Dynamic=Yes's) display-only wireframe at
    /// the cursor.
    pub fn primitive_preview(&self, at: [f64; 3]) -> Option<Vec<Vec<[f64; 3]>>> {
        self.active.as_ref()?.session.primitive_preview(at)
    }

    /// Exact session preview curves, evaluated on a private cursor snapshot. The running
    /// session is not fed a point and no effect can be acknowledged by this path.
    pub fn preview_curves(&self, at: [f64; 3]) -> Option<Vec<crate::document::NurbsCurve>> {
        let session = self.active.as_ref()?.session.set_preview_cursor(at).ok()?;
        Some(
            session
                .preview_curves()
                .into_iter()
                .filter_map(|c| {
                    let d = c.data?;
                    Some(crate::document::NurbsCurve {
                        order: d.degree + 1,
                        knots: d.knots,
                        cvs: d.cvs,
                        rational: d.rational,
                    })
                })
                .collect(),
        )
    }

    /// Curve's effective live Degree option (the same session that owns its picks).
    pub fn control_curve_degree(&self) -> Option<i64> {
        use narwhal_command_core::protocol::Value;
        let a = self.active.as_ref()?;
        if a.name != "Curve" {
            return None;
        }
        match a.session.protocol().option_value("Degree")? {
            Value::Text(v) => v.parse().ok(),
            Value::Number(v) => Some(*v as i64),
            _ => None,
        }
    }

    /// The transform Move / Copy / Rotate / Scale / Mirror would apply with the cursor at
    /// `at` (row-major 4x4), the ghost today's app draws (`ui._draw_transform_ghost`
    /// from command_core `transform_preview`); `None` before its live step.
    pub fn transform_preview(&self, at: [f64; 3]) -> Option<[f64; 16]> {
        let cols = self.active.as_ref()?.session.transform_preview(at).ok()??;
        Some(crate::geom::from_columns(cols))
    }

    /// `Array` at its accept step: the selection's names and the copy offsets.
    pub fn array_preview_offsets(&self) -> Option<(Vec<String>, Vec<[f64; 3]>)> {
        self.active.as_ref()?.session.array_preview_offsets()
    }

    /// `ArrayLinear` at its second reference point (Preview=Yes): the names and the
    /// copies' offsets for the cursor `at`.
    pub fn array_linear_preview(&self, at: [f64; 3]) -> Option<(Vec<String>, Vec<[f64; 3]>)> {
        self.active
            .as_ref()?
            .session
            .array_linear_preview_copies(at)
    }

    /// `ArrayPolar` at its accept step (Preview=Yes): the names and every copy's transform.
    pub fn array_polar_preview(&self) -> Option<(Vec<String>, Vec<[f64; 16]>)> {
        let (names, rows) = self.active.as_ref()?.session.array_polar_preview()?;
        Some((
            names,
            rows.into_iter().map(crate::geom::from_rows).collect(),
        ))
    }

    /// `ArrayPolar Rotate=No` waits for the selection's bounding-box centre.
    pub fn array_polar_pivot_wanted(&self) -> Option<Vec<String>> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() {
            return None;
        }
        a.session.array_polar_pivot_wanted()
    }

    /// Pipe's chosen rails while the first radius is asked: the host says whether every
    /// one is closed (reference help: a closed curve takes one radius).
    pub fn pipe_rails_wanted(&self) -> Option<Vec<String>> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() {
            return None;
        }
        let st = a.session.pipe_state().ok()?;
        (st.role == narwhal_command_core::pipe::Role::Start && !st.names.is_empty())
            .then_some(st.names)
    }

    /// Reports whether every selected Pipe rail is closed; the prompt is refreshed.
    pub fn set_pipe_closed_rail(&mut self, closed: bool) {
        if let Some(a) = self.active.as_mut() {
            a.session.set_pipe_closed_rail(closed);
            a.prompt = a.session.current_prompt();
        }
    }

    /// Reports the selection's bounding-box centre for `ArrayPolar Rotate=No`.
    pub fn set_array_polar_pivot(&mut self, pivot: [f64; 3]) {
        if let Some(a) = self.active.as_mut() {
            a.session.set_array_polar_pivot(pivot);
        }
    }

    /// `Offset SubCrv`'s newest answer, for the app to check (`Session::offset_part_wanted`).
    pub fn offset_part_wanted(&self) -> Option<narwhal_command_core::offset::PartWanted> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() {
            return None;
        }
        a.session.offset_part_wanted()
    }

    /// Answers [`Self::offset_part_wanted`]: `None` accepts, a refusal asks again.
    pub fn answer_offset_part(&mut self, refusal: Option<String>) -> Step {
        let mut step = Step {
            messages: Vec::new(),
            effect: None,
        };
        let Some(a) = self.active.as_mut() else {
            return step;
        };
        self.request += 1;
        match a
            .session
            .answer_offset_part(self.request, self.revision, refusal)
        {
            Ok((session, reply)) => {
                a.session = session;
                self.apply(reply, &mut step);
            }
            Err(e) => step.messages.push(error_text(e, "SubCrv")),
        }
        step
    }

    /// Offset's live request at the side prompt (`Session::offset_preview_request`).
    pub fn offset_preview_request(
        &self,
        at: [f64; 3],
    ) -> Option<narwhal_command_core::offset::OffsetRequest> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() {
            return None;
        }
        a.session.offset_preview_request(at)
    }

    /// The axis the current point step is constrained to (`Session::axis_constraint`).
    pub fn axis_constraint(&self) -> Option<([f64; 3], [f64; 3])> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() {
            return None;
        }
        a.session.axis_constraint()
    }

    /// Display-only wireframe preview for an optional cursor (`None` when outside a viewport).
    pub fn dynamic_preview(&self, at: Option<[f64; 3]>) -> Option<Vec<Vec<[f64; 3]>>> {
        self.active.as_ref()?.session.dynamic_preview(at)
    }

    /// Points the running command has collected (rubber-band preview).
    pub fn preview_points(&self) -> Vec<[f64; 3]> {
        self.active
            .as_ref()
            .and_then(|a| a.session.preview_points().ok())
            .unwrap_or_default()
    }

    /// The autocomplete list for what is typed at an idle prompt, as today's
    /// `ui._completion_names_for` builds it: every command name plus each implemented
    /// alias that is not already a name, sorted; then `cmdbar.completion_lists` -- the
    /// exact-prefix matches, an empty string standing for the blank-line divider (only
    /// when both groups are non-empty), then the inexact (fuzzy) matches, both ranked
    /// by pure_core `command_search`. A lone match equal to what is typed is no list.
    pub fn completions(&self, prefix: &str, limit: usize) -> Vec<String> {
        let typed = prefix.trim();
        if typed.is_empty() {
            return Vec::new();
        }
        let mut names: Vec<String> = self
            .catalog
            .entries()
            .iter()
            .map(|e| e.name.clone())
            .collect();
        // The host-run commands are today's commands too (`COMMANDS`); Options is not.
        for n in crate::app::HOST_RUN_COMMANDS {
            if !crate::app::TOOLBAR_ONLY_KEYS.contains(&n.to_lowercase().as_str())
                && !names.iter().any(|m| m.eq_ignore_ascii_case(n))
            {
                names.push(n.to_string());
            }
        }
        // Native extras (SelWindow, SelCrossing, Dim*, Hatch, Text, ...) stay offered:
        // native-only commands are never dropped for parity.
        let have: std::collections::HashSet<String> =
            names.iter().map(|n| n.to_lowercase()).collect();
        for a in self.catalog.aliases() {
            if self.catalog.alias_implemented(a) && !have.contains(&a.name.to_lowercase()) {
                names.push(a.name.clone());
            }
        }
        names.sort();
        let concat: Vec<u8> = names.iter().flat_map(|n| n.bytes()).collect();
        let lens: Vec<i64> = names.iter().map(|n| n.len() as i64).collect();
        let usage = vec![0i64; names.len()];
        let mut out = vec![0u64; names.len()];
        let (mut exact, mut count) = (0u64, 0u64);
        // SAFETY: every span is a live, correctly sized local buffer; none overlap.
        let status = unsafe {
            narwhal_pure_core::command_search::narwhal_pure_core_command_fuzzy(
                typed.as_ptr(),
                typed.len(),
                concat.as_ptr(),
                concat.len(),
                lens.as_ptr(),
                usage.as_ptr(),
                lens.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut exact,
                &mut count,
            )
        };
        if status != 0 {
            return Vec::new();
        }
        let (exact, count) = (exact as usize, count as usize);
        if count == 1 && names[out[0] as usize].eq_ignore_ascii_case(typed) {
            return Vec::new();
        }
        let mut rows = Vec::with_capacity(count + 1);
        for (k, &i) in out[..count].iter().enumerate() {
            if k == exact && exact > 0 {
                rows.push(String::new());
            }
            rows.push(names[i as usize].clone());
        }
        rows.truncate(limit);
        rows
    }

    /// The command a typed name resolves to (Tab / Enter at an idle prompt).
    pub fn resolve(&self, typed: &str) -> Option<String> {
        self.catalog.resolve(typed).map(|e| e.name.clone())
    }

    /// Start a command by (typed) name. `None` when the name is not a command.
    pub fn start(&mut self, typed: &str) -> Option<Step> {
        let entry = self.catalog.resolve(typed)?.clone();
        let mut step = Step {
            messages: Vec::new(),
            effect: None,
        };
        let id = match &entry.executor {
            Executor::Native(id) if NATIVE_HOST_COMMANDS.contains(id) => *id,
            // Every native ID is in NATIVE_HOST_COMMANDS (tests); never start one silently.
            Executor::Native(_) => {
                step.messages.push(format!("{}: {NOT_YET}", entry.name));
                return Some(step);
            }
            Executor::Unavailable(reason) => {
                step.messages.push(format!("{}: {reason}", entry.name));
                return Some(step);
            }
            Executor::HostCompatibility => {
                let reason = refusal(&entry.key).unwrap_or(NOT_YET);
                step.messages.push(format!("{}: {reason}", entry.name));
                return Some(step);
            }
        };
        Some(self.start_with(id, entry.name))
    }

    /// Start a command the host dispatches by name rather than through a catalog entry
    /// (ArcBlend: its shape is not one the catalog's measured rows describe). The caller
    /// supplies the display name; the command always starts.
    pub fn start_native(&mut self, id: CommandId, name: &str) -> Option<Step> {
        Some(self.start_with(id, name.to_string()))
    }

    fn start_with(&mut self, id: CommandId, name: String) -> Step {
        let mut step = Step {
            messages: Vec::new(),
            effect: None,
        };
        let selection = self.selection.clone();
        let ctx = Context {
            selection: &selection,
            cplane: self.cplane,
            ..Default::default()
        };
        let (session, reply) =
            Session::new_with_extrude_distance(id, self.revision, &ctx, self.extrude_distance);
        // Options that persist per command (MEASURED Python sticky options).
        let (mut session, reply) = self.options.seed(session, reply);
        if id == CommandId::Extend {
            // OURS until the document reports one: the reference application's default absolute tolerance.
            if let Ok(s) = session.set_document_tolerance(DOCUMENT_TOLERANCE) {
                session = s;
            }
        }
        if narwhal_command_core::primitives::owns(id) {
            session = session.enable_primitive_modes();
        }
        let remembered = self.sticky.iter().find(|(c, _)| *c == id).map(|&(_, v)| v);
        // MEASURED `CircleCmd._sticky_defaults = {1: 1.0}`: this host supplies Circle's
        // Enter default (first use 1.0).
        let first = (id == CommandId::Circle).then_some([1.0, 0.0]);
        if let Some([r, h]) = remembered.or(first) {
            if let Ok(s) = session.set_primitive_sticky(r, h) {
                session = s;
            }
        }
        // The factor last used by this Scale command is its next Enter default.
        if let (Some([f, _]), CommandId::Scale | CommandId::Scale2D | CommandId::Scale1D) =
            (remembered, id)
        {
            if let Ok(s) = session.set_scale_sticky(f) {
                session = s;
            }
        }
        if let Some(&(_, axis)) = self.last_axis.iter().find(|(c, _)| *c == id) {
            if let Ok(s) = session.set_last_axis(axis) {
                session = s;
            }
        }
        // `App::feed_runner` answers the surface steps.
        session = session.enable_surface_normal();
        self.active = Some(Active {
            name,
            session,
            prompt: String::new(),
            effect: None,
            framed: false,
            remember: None,
            rotation: None,
            remember_axis: None,
            id,
        });
        self.apply(reply, &mut step);
        step
    }

    fn apply(&mut self, reply: Reply, step: &mut Step) {
        if !reply.message.is_empty() {
            step.messages.push(reply.message.clone());
        }
        let Some(a) = self.active.as_mut() else {
            return;
        };
        match reply.transition {
            Transition::Prompt | Transition::Continue => a.prompt = reply.prompt,
            Transition::Effect => {
                let e = reply
                    .effect
                    .expect("an effect transition carries its effect");
                a.effect = Some((e.request, e.id));
                a.remember = match &e.payload {
                    Payload::CreatePrimitive(r) => r.sticky,
                    Payload::CreateCylinder(_, r, h, _) => Some([*r, *h]),
                    Payload::CreateCircle(..) => a.session.circle_remembers().map(|r| [r, 0.0]),
                    _ => a.session.scale_remembers().map(|f| [f, 0.0]),
                };
                a.rotation = match a.id {
                    CommandId::Rotate | CommandId::Rotate3D => {
                        let points: Vec<[f64; 3]> = a
                            .session
                            .protocol()
                            .args
                            .iter()
                            .filter_map(|x| match x {
                                Arg::Point(p) => Some(*p),
                                _ => None,
                            })
                            .collect();
                        let n = if a.id == CommandId::Rotate { 1 } else { 2 };
                        (points.len() >= n).then(|| points[..n].to_vec())
                    }
                    _ => None,
                };
                a.remember_axis = a.session.axis_remembers();
                step.effect = match e.payload {
                    Payload::CreatePoint(p) => Some(Effect::Point(p)),
                    Payload::CreateLine(a, b) => Some(Effect::Line(a, b)),
                    Payload::CreatePolyline(p) => Some(Effect::Polyline(p)),
                    Payload::CreateCircle(c, r, xy, _) => Some(Effect::Circle(c, r, xy)),
                    Payload::CreateArc(s, m, e) => Some(Effect::Arc(s, m, e)),
                    Payload::CreateRectangle(c, r) => Some(Effect::Rectangle(c, r)),
                    Payload::CreateBox(a, b, h, p) => Some(Effect::Box(a, b, h, p)),
                    Payload::DeleteObjects(n) => Some(Effect::Delete(n)),
                    Payload::HideObjects(n) => Some(Effect::SetMode(n, 1)),
                    Payload::LockObjects(n) => Some(Effect::SetMode(n, 2)),
                    Payload::ShowHidden => Some(Effect::ClearMode(1)),
                    Payload::UnlockLocked => Some(Effect::ClearMode(2)),
                    Payload::TransformObjects(names, c, _) => Some(Effect::Transform {
                        names,
                        m: crate::geom::from_columns(c),
                        copy: false,
                    }),
                    Payload::CopyTransformed(names, c, _) => Some(Effect::Transform {
                        names,
                        m: crate::geom::from_columns(c),
                        copy: true,
                    }),
                    Payload::RigidTransformObjects(names, c) => Some(Effect::Rigid {
                        names,
                        m: crate::geom::from_columns(c),
                        copy: false,
                    }),
                    Payload::CopyRigidTransformed(names, c) => Some(Effect::Rigid {
                        names,
                        m: crate::geom::from_columns(c),
                        copy: true,
                    }),
                    Payload::CreateArray(r) => Some(Effect::CopyEach(
                        r.names,
                        r.offsets
                            .iter()
                            .map(|v| crate::geom::translation(*v))
                            .collect(),
                    )),
                    Payload::CreateArrayLinear(r) => Some(Effect::CopyEach(
                        r.names,
                        r.offsets
                            .iter()
                            .map(|v| crate::geom::translation(*v))
                            .collect(),
                    )),
                    Payload::CreateArrayPolar(r) => Some(Effect::CopyEach(
                        r.names,
                        r.transforms
                            .iter()
                            .map(|m| crate::geom::from_rows(*m))
                            .collect(),
                    )),
                    Payload::CreateEllipse(g) => Some(Effect::Ellipse(
                        g.center,
                        g.axis1,
                        g.axis2,
                        g.foci.map(|f| f.to_vec()).unwrap_or_default(),
                    )),
                    Payload::CreatePolygon {
                        center,
                        x,
                        y,
                        radius,
                        sides,
                        inscribed,
                    } => Some(Effect::Polyline(polygon_vertices(
                        center, x, y, radius, sides, inscribed,
                    ))),
                    Payload::CreatePolygonPolyline { mut points, .. } => {
                        if points.first() != points.last() {
                            points.push(points[0]);
                        }
                        Some(Effect::Polyline(points))
                    }
                    Payload::CreatePlanarSurface(c) => Some(Effect::PlanarSurface(c)),
                    Payload::CreateCylinder(c, r, h, xy) => Some(Effect::Cylinder(c, r, h, xy)),
                    Payload::CreatePrimitive(r) => Some(Effect::Primitive(*r)),
                    Payload::CreateDivide(r) => Some(Effect::Divide(r)),
                    Payload::CreateExtend(r) => Some(Effect::Extend(r)),
                    Payload::JoinCurves(names) => Some(Effect::Join(names)),
                    Payload::CreateOffsetCurve(request) => Some(Effect::Offset(request)),
                    Payload::CreateSplit(request) => Some(Effect::Split(request)),
                    Payload::TrimCurves(request) => Some(Effect::Trim(request)),
                    Payload::MarkCurvature {
                        point,
                        circles,
                        report,
                    } => Some(Effect::MarkCurvature {
                        point,
                        circles,
                        report,
                    }),
                    Payload::EvaluateUVPt(request) => Some(Effect::EvaluateUVPt(request)),
                    Payload::CreateFilletCurves(request) => Some(Effect::Corner {
                        chamfer: false,
                        request,
                    }),
                    Payload::CreateChamferCurves(request) => Some(Effect::Corner {
                        chamfer: true,
                        request,
                    }),
                    Payload::CreateArcBlend(request) => Some(Effect::ArcBlend(request)),
                    Payload::MakePeriodic(request) => Some(Effect::MakePeriodic(request)),
                    Payload::ConvertToSingleSpans(request) => {
                        Some(Effect::ConvertToSingleSpans(request))
                    }
                    Payload::MakeNonPeriodic(request) => Some(Effect::MakeNonPeriodic(request)),
                    Payload::MakeUniform(request) => Some(Effect::MakeUniform(request)),
                    Payload::ExtrudeCrv(r) => Some(Effect::ExtrudeCrv(r)),
                    Payload::Extrude(r) => Some(Effect::Extrude(r)),
                    Payload::CreateRevolve(r) => Some(Effect::Revolve(r)),
                    Payload::CreatePipe(r) => Some(Effect::Pipe(r)),
                    Payload::Surface(r) => Some(Effect::Surface(r)),
                    Payload::Curves(r) => Some(Effect::Curves(r)),
                    Payload::CreateLoft {
                        names,
                        style,
                        closed,
                        start_point,
                        end_point,
                    } => Some(Effect::Loft {
                        names,
                        style: style.as_str(),
                        closed,
                        start_point,
                        end_point,
                    }),
                    Payload::FilletEdges(bevel) => Some(Effect::Bevel {
                        chamfer: false,
                        bevel,
                    }),
                    Payload::ChamferEdges(bevel) => Some(Effect::Bevel {
                        chamfer: true,
                        bevel,
                    }),
                    Payload::CreateMeshSphere(request) => Some(Effect::MeshSphere(request)),
                    Payload::CreateMeshBox(request) => Some(Effect::MeshBox(request)),
                    Payload::CreateMeshEllipsoid(request) => Some(Effect::MeshEllipsoid(request)),
                    Payload::CreateMeshTruncatedCone(request) => {
                        Some(Effect::MeshTruncatedCone(request))
                    }
                    Payload::TranslateObjects(n, v) => Some(Effect::Move(n, v)),
                    Payload::CopyObjects(n, v) => Some(Effect::Copy(n, v)),
                    Payload::BooleanUnion {
                        operands,
                        delete_input,
                    } => Some(boolean("UNION", operands, delete_input)),
                    Payload::BooleanIntersection {
                        operands,
                        delete_input,
                    } => Some(boolean("INTERSECTION", operands, delete_input)),
                    Payload::BooleanDifference {
                        names,
                        target_count,
                        delete_input,
                        delete_cutters,
                    } => {
                        let delete = match (delete_input, delete_cutters) {
                            (false, _) => Vec::new(),
                            (true, false) => names[..target_count].to_vec(),
                            (true, true) => names.clone(),
                        };
                        Some(Effect::Boolean {
                            op: "DIFFERENCE",
                            names,
                            targets: target_count,
                            delete,
                        })
                    }
                    _ => None,
                };
                if step.effect.is_none() {
                    // Unreachable for the commands started here; never publish it.
                    self.ack(
                        Outcome::Failed {
                            revision: self.revision,
                            reason: "not implemented in the native host yet",
                        },
                        step,
                    );
                }
            }
            Transition::Done | Transition::Cancelled | Transition::Failed => self.active = None,
        }
    }

    fn ack(&mut self, outcome: Outcome, step: &mut Step) {
        let Some(a) = self.active.as_ref() else {
            return;
        };
        let Some((request, effect)) = a.effect else {
            return;
        };
        match a.session.resolve(request, effect, outcome) {
            Ok((session, reply)) => {
                self.options
                    .record(StickyStore::completed(&session, &reply));
                if let Some(d) = session.remembered_extrude_distance() {
                    self.extrude_distance = d;
                }
                if let Some(a) = self.active.as_mut() {
                    a.session = session;
                    a.effect = None;
                }
                self.apply(reply, step);
            }
            Err(e) => {
                step.messages.push(error_text(e, "resolve"));
                self.active = None;
            }
        }
    }

    /// The host published the pending effect (`changed`: the document revision
    /// advanced; a Delete that removed nothing does not). `text` is the effect's
    /// APPLIED text: a label, a count (Delete/Move) or the copies' names (Copy).
    pub fn applied(&mut self, text: &str, changed: bool) -> Step {
        let mut step = Step {
            messages: Vec::new(),
            effect: None,
        };
        if changed {
            self.revision += 1;
            if let Some(a) = self.active.as_ref() {
                if let Some(v) = a.remember {
                    let id = a.id;
                    self.sticky.retain(|(c, _)| *c != id);
                    self.sticky.push((id, v));
                }
                if let (CommandId::Rotate, Some([c])) = (a.id, a.rotation.as_deref()) {
                    self.last_center = Some(*c);
                }
                if let Some(axis) = a.remember_axis {
                    let id = a.id;
                    self.last_axis.retain(|(c, _)| *c != id);
                    self.last_axis.push((id, axis));
                }
            }
        }
        let revision = self.revision;
        self.ack(Outcome::Applied { revision, text }, &mut step);
        step
    }

    /// The host could not publish the pending effect; nothing changed.
    pub fn failed(&mut self, reason: &str) -> Step {
        let mut step = Step {
            messages: Vec::new(),
            effect: None,
        };
        let revision = self.revision;
        self.ack(Outcome::Failed { revision, reason }, &mut step);
        step
    }

    /// The curve the running command needs next as exact data (Divide, Extend,
    /// ConvertToSingleSpans, MakeNonPeriodic, MakeUniform and MakePeriodic ask for the selected
    /// curves' NURBS forms), if any.
    pub fn wanted_curve(&self) -> Option<String> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() {
            return None;
        }
        if let Ok(st) = a.session.convert_to_single_spans_state() {
            if st.role == narwhal_command_core::convert_to_single_spans::ROLE_CURVES {
                return st.names.get(st.curve_count).cloned();
            }
        }
        if let Some(name) = a.session.make_nonperiodic_wants() {
            return Some(name);
        }
        if let Some(name) = a.session.make_uniform_wants() {
            return Some(name);
        }
        if let Ok(st) = a.session.make_periodic_state() {
            if st.role == narwhal_command_core::make_periodic::ROLE_CURVES {
                return st.names.get(st.curve_count).cloned();
            }
        }
        let st = a.session.divide_state().ok()?;
        (st.role == narwhal_command_core::divide::ROLE_CURVES)
            .then(|| st.names.get(st.curve_count).cloned())
            .flatten()
    }

    /// ExtrudeCrv's chosen curve names while command_core does not yet know where the
    /// reference curve lies (its start point and plane normal); `None` otherwise.
    pub fn extrude_frame_wanted(&self) -> Option<Vec<String>> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() || a.framed {
            return None;
        }
        let st = a.session.extrude_state().ok()?;
        (!st.names.is_empty()).then_some(st.names)
    }

    /// Reports the reference curve's start and plane normal (`[0; 3]`: no plane) once, so
    /// the default direction is the curve-plane normal rather than the CPlane Z.
    pub fn feed_extrude_frame(&mut self, start: [f64; 3], normal: [f64; 3]) -> Step {
        if let Some(a) = self.active.as_mut() {
            a.framed = true;
        }
        self.feed(Input::CurvePoint(start, normal))
    }

    /// Trim's pick, when the session waits for the host to name the object under it
    /// (`trim::ROLE_TARGET`).
    pub fn wanted_target(&self) -> Option<[f64; 3]> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() || self.active_name() != Some("Trim") {
            return None;
        }
        let st = a.session.divide_state().ok()?;
        (st.role == narwhal_command_core::trim::ROLE_TARGET)
            .then(|| a.session.preview_points().ok()?.last().copied())
            .flatten()
    }

    /// CrvDeviation's deviation display while it waits for Enter: for each overlap
    /// interval, the pairs (point on curve A, point on curve B, kind) for the interval
    /// start and end (`0`), the minimum deviation (`1`, green marks) and the maximum
    /// deviation (`2`, red marks). Each pair is joined by an indicator line.
    pub fn deviation_marks(&self) -> Vec<([f64; 3], [f64; 3], u8)> {
        let Some(st) = self
            .active
            .as_ref()
            .and_then(|a| a.session.crv_deviation_state().ok())
        else {
            return Vec::new();
        };
        if st.role != narwhal_command_core::crv_deviation::ROLE_SHOWING {
            return Vec::new();
        }
        st.intervals
            .iter()
            .flat_map(|iv| {
                [
                    (iv.start_a, iv.start_b, 0),
                    (iv.end_a, iv.end_b, 0),
                    (iv.min_a, iv.min_b, 1),
                    (iv.max_a, iv.max_b, 2),
                ]
            })
            .collect()
    }

    /// CrvDeviation's next curve to feed as exact data, if it waits for one.
    pub fn wanted_deviation_curve(&self) -> Option<String> {
        let a = self.active.as_ref()?;
        if a.effect.is_some() {
            return None;
        }
        let st = a.session.crv_deviation_state().ok()?;
        (st.role == narwhal_command_core::crv_deviation::ROLE_CURVES)
            .then(|| st.names.get(st.curve_count).cloned())
            .flatten()
    }

    /// Pipe's first rail, once it asks for radii and points along the rail.
    pub fn pipe_rail_name(&self) -> Option<String> {
        let st = self.active.as_ref()?.session.pipe_state().ok()?;
        if st.role == narwhal_command_core::pipe::Role::Select {
            return None;
        }
        st.names.into_iter().next()
    }

    /// A point picked or typed while Pipe asks for a radius or a point along the rail, as the
    /// curve point command_core takes: the closest rail point, its normalized arc-length
    /// position and the distance from it. A number, an option or a word is `None`.
    fn pipe_point(&self, input: &Input) -> Option<([f64; 3], [f64; 3])> {
        use narwhal_command_core::{protocol::strip, text};
        use narwhal_pure_core::{arclength::ArcLengthTable, nearest};
        let rail = self.pipe_rail.as_ref()?;
        let st = self.active.as_ref()?.session.pipe_state().ok()?;
        if st.pending_option.is_some() || st.role == narwhal_command_core::pipe::Role::Select {
            return None;
        }
        let p = match input {
            Input::Point(p) => *p,
            Input::Text(t) | Input::TextWithCursor(t, _) => {
                let (t, unit) = (strip(t), Context::default().model_unit);
                if text::parse_number(t, unit).is_ok() {
                    return None;
                }
                text::parse_point(t, &self.cplane, None, unit).ok()?
            }
            _ => return None,
        };
        let curve = nearest::Nurbs::new(rail.order, &rail.knots, &rail.cvs, rail.rational)?;
        let near = nearest::search(&curve, p, false);
        let table = ArcLengthTable::new(&curve)?;
        let at = table.length_to(&curve, near.t)? / table.total();
        at.is_finite()
            .then_some((near.point, [at, near.distance, 0.0]))
    }

    /// Curvature's chosen object while it has no exact target yet.
    pub fn wanted_curvature_target(&self) -> Option<String> {
        let a = self.active.as_ref()?;
        let st = a.session.curvature_state().ok()?;
        if st.target.is_some() {
            return None;
        }
        st.selected_name.clone()
    }

    /// Attaches the exact curve Curvature measures; false when the session refuses it.
    pub fn set_curvature_target(
        &mut self,
        target: narwhal_command_core::curvature::CurvatureTarget,
    ) -> bool {
        let Some(a) = self.active.as_mut() else {
            return false;
        };
        match a.session.set_curvature_target(target) {
            Ok(session) => {
                a.session = session;
                true
            }
            Err(_) => false,
        }
    }

    /// Feeds the exact curve [`Runner::wanted_curve`] asked for.
    /// The document data a primitive construction mode waits for (AroundCurve, FitPoints).
    pub fn wanted_primitive(&self) -> Option<narwhal_command_core::primitives::Wanted> {
        self.active.as_ref()?.session.primitive_wanted()
    }

    /// Answers [`Self::wanted_primitive`].
    pub fn feed_primitive_data(
        &mut self,
        data: narwhal_command_core::primitives::Supplied,
    ) -> Step {
        let mut step = Step {
            messages: Vec::new(),
            effect: None,
        };
        let Some(a) = self.active.as_ref() else {
            return step;
        };
        self.request += 1;
        let ctx = Context {
            cplane: self.cplane,
            ..Default::default()
        };
        match a
            .session
            .feed_primitive_data(self.request, self.revision, data, &ctx)
        {
            Ok((session, reply)) => {
                if let Some(a) = self.active.as_mut() {
                    a.session = session;
                }
                self.apply(reply, &mut step);
            }
            Err(e) => {
                step.messages.push(error_text(e, "data"));
                self.active = None;
            }
        }
        step
    }

    pub fn feed_curve(&mut self, curve: narwhal_command_core::curve_input::CurveData) -> Step {
        let mut step = Step {
            messages: Vec::new(),
            effect: None,
        };
        let Some(a) = self.active.as_ref() else {
            return step;
        };
        self.request += 1;
        match a.session.feed_curve(self.request, self.revision, curve) {
            Ok((session, reply)) => {
                if let Some(a) = self.active.as_mut() {
                    a.session = session;
                }
                self.apply(reply, &mut step);
            }
            Err(e) => {
                step.messages.push(error_text(e, "curve"));
                self.active = None;
            }
        }
        step
    }

    /// Rotate UseLastCenter / Rotate3D UseLastAxis typed at the centre or axis prompt:
    /// the remembered points to feed instead. The engine decides whether the option
    /// answers this prompt (probed on a copy of the session, which stays unchanged).
    fn use_last_rotation(&self, input: &Input) -> Option<Vec<[f64; 3]>> {
        let a = self.active.as_ref()?;
        let (Input::Text(_) | Input::TextWithCursor(..)) = input else {
            return None;
        };
        let (points, no_history) = match a.id {
            CommandId::Rotate => (
                self.last_center.map(|c| vec![c]),
                "Rotate: there is no previous center of rotation yet",
            ),
            _ => return None,
        };
        let points = points?;
        let ctx = Context {
            selection: &self.selection,
            cplane: self.cplane,
            ..Default::default()
        };
        let (_, reply) = a
            .session
            .feed(self.request + 1, self.revision, *input, &ctx)
            .ok()?;
        (reply.message == no_history).then_some(points)
    }

    /// The surface the running command's step asks for.
    pub fn surface_step(&self) -> Option<SurfaceStep> {
        self.active.as_ref()?.session.surface_step()
    }

    /// The session `input` would lead to; the running one is not changed.
    pub fn trial(&self, input: Input) -> Option<Session> {
        let ctx = Context {
            selection: &self.selection,
            cplane: self.cplane,
            ..Default::default()
        };
        let a = self.active.as_ref()?;
        a.session
            .feed(self.request + 1, self.revision, input, &ctx)
            .ok()
            .map(|(session, _)| session)
    }

    /// Answer a surface step: the point `at` and the surface's unit normal there.
    pub fn feed_normal(&mut self, at: [f64; 3], normal: [f64; 3]) -> Step {
        let plane = self.cplane;
        self.cplane.z = normal;
        let step = self.feed(Input::Point(at));
        self.cplane = plane;
        step
    }

    /// Feed one input to the running command.
    pub fn feed(&mut self, input: Input) -> Step {
        let input = match self.pipe_point(&input) {
            Some((foot, v)) => Input::CurvePoint(foot, v),
            None => input,
        };
        let mut step = Step {
            messages: Vec::new(),
            effect: None,
        };
        let at = match &input {
            Input::Point(p) => Some(*p),
            // a typed point is in CPlane coordinates
            Input::Text(t) | Input::TextWithCursor(t, _) => {
                let v: Vec<f64> = t.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                (v.len() == 3 && t.split(',').count() == 3)
                    .then(|| self.cplane.to_world(v[0], v[1], v[2]))
            }
            _ => None,
        };
        let curvature = self
            .active
            .as_ref()
            .is_some_and(|a| a.session.curvature_state().is_ok());
        if let (Some(p), true) = (at, curvature && self.curvature_faces.len() > 1) {
            let nearest = self
                .curvature_faces
                .iter()
                .filter_map(|f| {
                    let q = f.evaluate_nearest(p).ok()?.point();
                    let d = (0..3).map(|k| (q[k] - p[k]).powi(2)).sum::<f64>();
                    Some((d, f.clone()))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, f)) = nearest {
                self.set_curvature_target(f);
            }
        }
        if let Some(points) = self.use_last_rotation(&input) {
            for p in points {
                step.messages.extend(self.feed(Input::Point(p)).messages);
            }
            return step;
        }
        let Some(a) = self.active.as_ref() else {
            return step;
        };
        self.request += 1;
        match a.session.feed(
            self.request,
            self.revision,
            input,
            &Context {
                selection: &self.selection,
                cplane: self.cplane,
                ..Default::default()
            },
        ) {
            Ok((session, reply)) => {
                if let Some(a) = self.active.as_mut() {
                    a.session = session;
                }
                self.apply(reply, &mut step);
            }
            Err(e) => {
                let what = match input {
                    Input::Text(t) => t.trim().to_string(),
                    _ => "input".into(),
                };
                // The engine resolved the option, so a prefix of it is unambiguous here.
                let tangent = e == Error::Unsupported
                    && !what.is_empty()
                    && "tangent".starts_with(&what.to_lowercase());
                match a.session.tangent_of().filter(|_| tangent) {
                    Some((name, Some(radius))) => {
                        self.tangent = Some((name, radius));
                        self.active = None;
                        return step;
                    }
                    Some((name, None)) => {
                        step.messages
                            .push(format!("{name}: Tangent is chosen before the first point"));
                        return step;
                    }
                    None => {}
                }
                // Line's curve modes the host runs.
                let low = what.to_lowercase();
                let host_mode = (e == Error::Unsupported && !low.is_empty() && a.name == "Line")
                    .then(|| {
                        ["Perpendicular", "Tangent", "Extension", "Normal"]
                            .into_iter()
                            .find(|m| m.to_lowercase().starts_with(&low))
                    })
                    .flatten();
                if let Some(mode) = host_mode {
                    self.line_mode = Some(mode);
                    self.active = None;
                    return step;
                }
                step.messages.push(error_text(e, &what));
            }
        }
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_use_last_center_and_rotate3d_use_last_axis_take_the_previous_run() {
        let mut r = Runner::new();
        r.selection = vec!["P".into()];
        r.start("Rotate");
        let s = r.feed(Input::Text("UseLastCenter"));
        assert_eq!(
            s.messages,
            vec!["Rotate: there is no previous center of rotation yet".to_string()]
        );
        r.feed(Input::Point([5.0, 5.0, 0.0]));
        let s = r.feed(Input::Text("90"));
        assert!(s.effect.is_some());
        r.applied("1", true);
        r.start("Rotate");
        let s = r.feed(Input::Text("UseLastCenter"));
        assert!(s.messages.is_empty(), "{:?}", s.messages);
        assert!(r
            .prompt()
            .unwrap()
            .starts_with("Angle or first reference point"));
        let s = r.feed(Input::Text("90"));
        let Some(Effect::Transform { m, .. }) = s.effect else {
            panic!("{:?}", s.effect)
        };
        // 90 degrees about (5,5): the origin goes to (10,0).
        let o = crate::geom::apply(&m, [0.0; 3]);
        assert!((o[0] - 10.0).abs() < 1e-9 && o[1].abs() < 1e-9, "{o:?}");
        r.feed(Input::Cancel);

        r.start("Rotate3D");
        let s = r.feed(Input::Text("UseLastAxis"));
        assert_eq!(
            s.messages,
            vec!["Rotate3D: there is no previous rotation axis yet".to_string()]
        );
        r.feed(Input::Point([1.0, 0.0, 0.0]));
        r.feed(Input::Point([1.0, 0.0, 1.0]));
        assert!(r.feed(Input::Text("45")).effect.is_some());
        r.applied("1", true);
        r.start("Rotate3D");
        let s = r.feed(Input::Text("UseLastAxis"));
        assert!(s.messages.is_empty(), "{:?}", s.messages);
        assert!(
            r.prompt()
                .unwrap()
                .starts_with("Angle or first reference point"),
            "{:?}",
            r.prompt()
        );
    }

    #[test]
    fn line_runs_its_protocol_and_ends_after_one_acknowledged_effect() {
        let mut r = Runner::new();
        let s = r.start("li").expect("prefix resolves");
        assert!(s.messages.is_empty());
        assert_eq!(r.active_name(), Some("Line"));
        assert!(r
            .prompt()
            .unwrap()
            .starts_with("Start of line ( BothSides=No  Normal"));
        r.feed(Input::Point([0.0; 3]));
        assert!(r.prompt().unwrap().starts_with("End of line"));
        assert_eq!(r.preview_points(), vec![[0.0; 3]]);
        let s = r.feed(Input::Text("3,4,0"));
        assert_eq!(s.effect, Some(Effect::Line([0.0; 3], [3.0, 4.0, 0.0])));
        let s = r.applied("line", true);
        assert_eq!(s.messages, vec!["Created line".to_string()]);
        assert_eq!((r.active_name(), r.revision), (None, 2));
    }

    #[test]
    fn options_unimplemented_modes_escape_and_unknown_commands() {
        let mut r = Runner::new();
        r.start("Line");
        let s = r.feed(Input::Text("Normal"));
        assert!(s.messages.is_empty(), "{:?}", s.messages);
        assert_eq!(r.line_mode, Some("Normal"));
        r.line_mode = None;
        r.start("Line");
        r.feed(Input::Text("BothSides"));
        assert!(r.prompt().unwrap().contains("BothSides=Yes"));
        let s = r.feed(Input::Cancel);
        assert_eq!(
            (s.messages, r.active_name()),
            (vec!["Line cancelled".into()], None)
        );
        let s = r.start("Lines").unwrap();
        assert_eq!(
            s.messages,
            vec!["Lines: not available in the native host yet".to_string()]
        );
        assert!(r.start("Qqqqzz").is_none());
        assert_eq!(r.completions("li", 3)[0], "Line");
        assert_eq!(r.resolve("poi").as_deref(), Some("Point"));
    }

    #[test]
    fn arc_blend_starts_by_name_feeds_two_curves_and_creates_two_arcs() {
        let line = |name: &str, a: [f64; 3], b: [f64; 3]| {
            let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            narwhal_command_core::curve_input::CurveData::new(
                name,
                0,
                1,
                0,
                &[0.0, len],
                &[a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
            )
            .unwrap()
        };
        let mut r = Runner::new();
        r.selection = vec!["c1".into(), "c2".into()];
        let s = r
            .start_native(CommandId::ArcBlend, "ArcBlend")
            .expect("a named command always starts");
        assert!(s.messages.is_empty());
        assert_eq!(r.active_name(), Some("ArcBlend"));
        // The two selected names filled both object steps at once; the session now
        // wants their exact data, one curve at a time.
        assert_eq!(r.wanted_curve().as_deref(), Some("c1"));
        r.feed_curve(line("c1", [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
        assert_eq!(r.wanted_curve().as_deref(), Some("c2"));
        let s = r.feed_curve(line("c2", [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]));
        assert!(
            s.messages
                .iter()
                .any(|m| m.contains("two arcs of radius 2.5")),
            "{:?}",
            s.messages
        );
        let s = r.feed(Input::Enter);
        match s.effect {
            Some(Effect::ArcBlend(req)) => {
                use narwhal_command_core::arc_blend::{ADD_BLEND, ADD_BLEND2, REPLACE};
                assert_eq!(req.names, ["c1", "c2"]);
                // OURS default layout (Trim=Yes, Join=No): both inputs replaced, both
                // arcs new objects.
                assert_eq!(req.actions, [REPLACE, REPLACE]);
                assert_eq!(req.flags, ADD_BLEND | ADD_BLEND2);
                assert_eq!(req.curves.len(), 4);
            }
            other => panic!("expected an ArcBlend effect, got {other:?}"),
        }
    }

    /// A four-span cubic (see the pure_core `single_span` tests): the wavy chain the
    /// conversion must split into four spans.
    fn four_span_cubic(name: &str) -> narwhal_command_core::curve_input::CurveData {
        narwhal_command_core::curve_input::CurveData::new(
            name,
            0,
            3,
            0,
            &[0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0],
            &[
                0.0, 0.0, 0.0, 1.0, 1.0, 4.0, 0.0, 1.0, 2.0, -2.0, 0.0, 1.0, 3.0, 5.0, 0.0, 1.0,
                4.0, -1.0, 0.0, 1.0, 5.0, 3.0, 0.0, 1.0, 6.0, 0.0, 0.0, 1.0,
            ],
        )
        .unwrap()
    }

    #[test]
    fn convert_to_single_spans_feeds_the_curve_and_plans_every_span() {
        let mut r = Runner::new();
        r.selection = vec!["c1".into()];
        r.start_native(CommandId::ConvertToSingleSpans, "ConvertToSingleSpans")
            .expect("a named command always starts");
        assert_eq!(r.active_name(), Some("ConvertToSingleSpans"));
        // The preselection filled the object step; the session now asks for the curve.
        assert_eq!(r.wanted_curve().as_deref(), Some("c1"));
        let s = r.feed_curve(four_span_cubic("c1"));
        match s.effect {
            Some(Effect::ConvertToSingleSpans(req)) => {
                assert_eq!(req.names, ["c1"]);
                assert_eq!(req.spans, [4]);
                assert_eq!(req.curves.len(), 4);
                for c in &req.curves {
                    assert_eq!(c.degree(), 3, "the same degree");
                    assert_eq!(c.cvs().len() / 4, 4, "degree + 1 CVs");
                }
                assert!(!req.delete_input, "the input is kept by default");
                assert!(req.unchanged.is_empty());
            }
            other => panic!("expected a ConvertToSingleSpans effect, got {other:?}"),
        }
    }

    #[test]
    fn convert_to_single_spans_delete_input_option_reaches_the_request() {
        let mut r = Runner::new();
        r.start_native(CommandId::ConvertToSingleSpans, "ConvertToSingleSpans");
        // Toggle DeleteInput at the selection step, then state the curve.
        r.feed(Input::Text("DeleteInput"));
        r.feed(Input::Text("c1"));
        r.feed(Input::Enter);
        assert_eq!(r.wanted_curve().as_deref(), Some("c1"));
        let s = r.feed_curve(four_span_cubic("c1"));
        match s.effect {
            Some(Effect::ConvertToSingleSpans(req)) => assert!(req.delete_input),
            other => panic!("expected a ConvertToSingleSpans effect, got {other:?}"),
        }
    }

    #[test]
    fn convert_to_single_spans_reports_an_already_single_span_curve() {
        let line = narwhal_command_core::curve_input::CurveData::new(
            "l",
            0,
            1,
            0,
            &[0.0, 1.0],
            &[0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0],
        )
        .unwrap();
        let mut r = Runner::new();
        r.selection = vec!["l".into()];
        r.start_native(CommandId::ConvertToSingleSpans, "ConvertToSingleSpans");
        assert_eq!(r.wanted_curve().as_deref(), Some("l"));
        let s = r.feed_curve(line);
        assert!(s.effect.is_none(), "nothing to convert");
        assert!(
            s.messages.iter().any(|m| m.contains("already single span")),
            "{:?}",
            s.messages
        );
    }

    /// A closed clamped cubic (see the pure_core `make_periodic` tests): the
    /// wavy loop the conversion must turn periodic, same shape.
    fn closed_clamped_cubic(name: &str) -> narwhal_command_core::curve_input::CurveData {
        narwhal_command_core::curve_input::CurveData::new(
            name,
            0,
            3,
            0,
            &[0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 6.0, 6.0],
            &[
                0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 3.0, 1.0, 0.0, 1.0, 3.0, 4.0, 0.0, 1.0,
                0.0, 6.0, 0.0, 1.0, -3.0, 4.0, 0.0, 1.0, -9.0, 1.0, 0.0, 1.0, -2.0, 0.0, 0.0, 1.0,
                0.0, 0.0, 0.0, 1.0,
            ],
        )
        .unwrap()
    }

    #[test]
    fn make_periodic_feeds_the_curve_and_plans_one_periodic_curve() {
        let mut r = Runner::new();
        r.selection = vec!["c1".into()];
        r.start_native(CommandId::MakePeriodic, "MakePeriodic")
            .expect("a named command always starts");
        assert_eq!(r.active_name(), Some("MakePeriodic"));
        // The preselection filled the object step; the session now asks for the curve.
        assert_eq!(r.wanted_curve().as_deref(), Some("c1"));
        let s = r.feed_curve(closed_clamped_cubic("c1"));
        match s.effect {
            Some(Effect::MakePeriodic(req)) => {
                assert_eq!(req.names, ["c1"]);
                assert_eq!(req.curves.len(), 1);
                assert_eq!(req.curves[0].degree(), 3, "the same degree");
                assert!(!req.delete_input, "the input is kept by default");
                assert!(req.unchanged.is_empty());
            }
            other => panic!("expected a MakePeriodic effect, got {other:?}"),
        }
    }

    #[test]
    fn make_periodic_delete_input_option_reaches_the_request() {
        let mut r = Runner::new();
        r.start_native(CommandId::MakePeriodic, "MakePeriodic");
        // Toggle DeleteInput at the selection step, then state the curve.
        r.feed(Input::Text("DeleteInput"));
        r.feed(Input::Text("c1"));
        r.feed(Input::Enter);
        assert_eq!(r.wanted_curve().as_deref(), Some("c1"));
        let s = r.feed_curve(closed_clamped_cubic("c1"));
        match s.effect {
            Some(Effect::MakePeriodic(req)) => assert!(req.delete_input),
            other => panic!("expected a MakePeriodic effect, got {other:?}"),
        }
    }

    #[test]
    fn make_periodic_refuses_an_open_curve_by_name() {
        let open = narwhal_command_core::curve_input::CurveData::new(
            "o",
            0,
            3,
            0,
            &[0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0],
            &[
                0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 1.0, 2.0, -1.0, 0.0, 1.0, 3.0, 2.0, 0.0, 1.0,
                4.0, 0.0, 0.0, 1.0,
            ],
        )
        .unwrap();
        let mut r = Runner::new();
        r.selection = vec!["o".into()];
        r.start_native(CommandId::MakePeriodic, "MakePeriodic");
        assert_eq!(r.wanted_curve().as_deref(), Some("o"));
        let s = r.feed_curve(open);
        assert!(s.effect.is_none(), "an open curve plans nothing");
        assert!(
            s.messages.iter().any(|m| m.contains("o is open")),
            "{:?}",
            s.messages
        );
    }

    /// The factor an applied Scale used is that command's next Enter default; Esc or an
    /// unapplied scale leaves it, and Scale2D keeps its own.
    #[test]
    fn scale_remembers_the_applied_factor_as_its_enter_default() {
        let scale_by = |r: &mut Runner, typed: Option<&str>, apply: bool| {
            r.selection = vec!["o".into()];
            r.start("Scale");
            r.feed(Input::Text("0,0,0"));
            let prompt = r.prompt().unwrap().to_string();
            let s = match typed {
                Some(t) => r.feed(Input::Text(t)),
                None => r.feed(Input::Enter),
            };
            let Some(Effect::Transform { m, .. }) = s.effect else {
                panic!("no transform: {:?}", s.messages)
            };
            if apply {
                r.applied("o", true);
            } else {
                r.failed("nope");
            }
            (prompt, m)
        };
        let mut r = Runner::new();
        let (prompt, m) = scale_by(&mut r, None, true);
        assert!(
            prompt.starts_with("Scale factor or first reference point <1> ("),
            "{prompt}"
        );
        assert_eq!(m, crate::geom::from_columns(scaling_columns(1.0)));
        let (_, m) = scale_by(&mut r, Some("2.5"), true);
        assert_eq!(m, crate::geom::from_columns(scaling_columns(2.5)));
        let (prompt, m) = scale_by(&mut r, None, true);
        assert!(
            prompt.starts_with("Scale factor or first reference point <2.5> ("),
            "{prompt}"
        );
        assert_eq!(m, crate::geom::from_columns(scaling_columns(2.5)));
        // A scale that was not applied is not remembered.
        scale_by(&mut r, Some("7"), false);
        let (prompt, _) = scale_by(&mut r, None, true);
        assert!(prompt.contains("<2.5>"), "{prompt}");
        // Reference points: 1 -> 3 is a factor of 3.
        r.selection = vec!["o".into()];
        r.start("Scale");
        r.feed(Input::Text("0,0,0"));
        r.feed(Input::Text("1,0,0"));
        let s = r.feed(Input::Text("3,0,0"));
        assert!(s.effect.is_some(), "{:?}", s.messages);
        r.applied("o", true);
        let (prompt, _) = scale_by(&mut r, None, true);
        assert!(prompt.contains("<3>"), "{prompt}");
        // Scale2D does not share Scale's factor.
        r.selection = vec!["o".into()];
        r.start("Scale2D");
        r.feed(Input::Text("0,0,0"));
        assert!(!r.prompt().unwrap().contains('<'), "{:?}", r.prompt());
    }

    fn scaling_columns(f: f64) -> [[f64; 3]; 4] {
        [[f, 0.0, 0.0], [0.0, f, 0.0], [0.0, 0.0, f], [0.0; 3]]
    }

    /// Runs on some host path other than a `command_core` session: the app's own
    /// dispatcher (`HOST_RUN_COMMANDS`, chrome keys) or the selection policy.
    fn runs_in_the_app(e: &narwhal_command_core::catalog::Entry) -> bool {
        crate::select::command(&e.name).is_some()
            || crate::app::HOST_RUN_COMMANDS
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&e.name))
            || crate::app::HOST_CHROME_KEYS
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&e.key))
    }

    /// Acceptance test 1 (#1303): every catalog entry either runs in the native host or
    /// is refused by name. A new catalog command with no host path fails here, and so
    /// does a stale refusal row, a duplicate one, or one for a command that now runs.
    #[test]
    fn every_catalog_entry_runs_or_is_refused_by_name() {
        let r = Runner::new();
        for e in r.catalog().entries() {
            let runs = match &e.executor {
                // The catalog itself refuses it with a reason.
                Executor::Unavailable(_) => true,
                Executor::Native(id) => NATIVE_HOST_COMMANDS.contains(id) || runs_in_the_app(e),
                Executor::HostCompatibility => runs_in_the_app(e),
            };
            match (runs, refusal(&e.key)) {
                (true, None) | (false, Some(_)) => {}
                (true, Some(_)) => panic!("{}: refused but the host runs it", e.name),
                (false, None) => panic!("{}: no host handler and no named refusal", e.name),
            }
        }
        for key in NATIVE_HOST_REFUSED {
            assert!(r.catalog().get(key).is_some(), "stale refusal: {key}");
        }
        let mut sorted = NATIVE_HOST_REFUSED.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), NATIVE_HOST_REFUSED.len(), "duplicate refusal");
    }

    /// The host command tables are slices (no hand-kept counts, so two branches that
    /// each add a row merge cleanly); what must hold is that no row appears twice.
    #[test]
    fn host_command_tables_have_no_duplicates() {
        fn twice<T: PartialEq + std::fmt::Debug>(rows: &[T]) -> Vec<&T> {
            (1..rows.len())
                .filter(|&i| rows[..i].contains(&rows[i]))
                .map(|i| &rows[i])
                .collect()
        }
        use crate::app::{HOST_CHROME_KEYS, HOST_DISPATCH_KEYS, HOST_RUN_COMMANDS};
        assert_eq!(twice(HOST_RUN_COMMANDS), Vec::<&&str>::new());
        assert_eq!(twice(HOST_DISPATCH_KEYS), Vec::<&&str>::new());
        assert_eq!(twice(HOST_CHROME_KEYS), Vec::<&&str>::new());
        assert_eq!(twice(NATIVE_HOST_COMMANDS), Vec::<&CommandId>::new());
    }

    /// Acceptance test 1 at the ID level: every native `CommandId` the catalog can
    /// expose is wired in the host. `HOST_ONLY` commands are started by name and have
    /// no catalog row.
    #[test]
    fn every_native_command_id_has_a_host_handler() {
        let mut seen = 0;
        for raw in 1..=256u32 {
            let Some(id) = CommandId::from_raw(raw) else {
                continue;
            };
            if narwhal_command_core::catalog::HOST_ONLY.contains(&id) {
                continue;
            }
            // No catalog row can start a NATIVE_ONLY command; it must not be listed as
            // wired either (see the assertion after the loop).
            if narwhal_command_core::catalog::NATIVE_ONLY.contains(&id) {
                assert!(
                    !NATIVE_HOST_COMMANDS.contains(&id),
                    "{id:?} is wired: drop it from NATIVE_ONLY"
                );
                continue;
            }
            seen += 1;
            assert!(
                NATIVE_HOST_COMMANDS.contains(&id),
                "{id:?}: no host effect handler"
            );
        }
        assert!(seen > 70, "the ID closure stays populated: {seen}");
    }

    /// Acceptance test 3 (#1303): a refused command names itself and changes nothing.
    #[test]
    fn refused_commands_name_themselves_and_change_nothing() {
        let refused: Vec<(String, String)> = Runner::new()
            .catalog()
            .entries()
            .iter()
            .filter(|e| matches!(e.executor, Executor::HostCompatibility) && !runs_in_the_app(e))
            .map(|e| (e.name.clone(), e.key.clone()))
            .collect();
        // #1303 slices A-C wired every one: the refused set is exactly the listed one.
        assert_eq!(refused.len(), NATIVE_HOST_REFUSED.len(), "{refused:?}");
        for (name, key) in refused {
            let mut r = Runner::new();
            let before = r.revision;
            let step = r.start(&name).expect("a catalog name resolves");
            assert_eq!(
                step.messages,
                [format!("{name}: {}", refusal(&key).expect("listed"))],
                "{name}"
            );
            assert_eq!(step.effect, None, "{name}");
            assert_eq!(r.active_name(), None, "{name}");
            assert_eq!(r.revision, before, "{name}");
        }
    }

    /// EvaluateUVPt runs its session and emits the evaluation request.
    #[test]
    fn evaluate_uv_pt_emits_its_effect() {
        let mut r = Runner::new();
        r.selection = vec!["Srf1".into()];
        let s = r.start("EvaluateUVPt").expect("catalogued");
        assert!(s.messages.is_empty());
        assert_eq!(r.active_name(), Some("EvaluateUVPt"));
        let s = r.feed(Input::Point([5.0, 6.0, 0.0]));
        match s.effect {
            Some(Effect::EvaluateUVPt(req)) => {
                assert_eq!(req.target_name, "Srf1");
                assert_eq!(req.point, [5.0, 6.0, 0.0]);
                assert!(!req.create_point && !req.normalized);
            }
            other => panic!("expected an EvaluateUVPt effect, got {other:?}"),
        }
    }

    /// MeshSphere (#1223) runs its session and emits the mesh request; a zero
    /// radius changes nothing and names the radius.
    #[test]
    fn mesh_sphere_emits_its_effect_and_refuses_zero_radius() {
        let mut r = Runner::new();
        r.start("MeshSphere").expect("catalogued");
        assert_eq!(r.active_name(), Some("MeshSphere"));
        r.feed(Input::Text("1,2,3"));
        r.feed(Input::Text("2.5"));
        r.feed(Input::Text("4"));
        let s = r.feed(Input::Text("8"));
        match s.effect {
            Some(Effect::MeshSphere(req)) => {
                assert_eq!(req.center, [1.0, 2.0, 3.0]);
                assert_eq!(req.radius, 2.5);
                assert_eq!(req.vertical_count, 4);
                assert_eq!(req.around_count, 8);
            }
            other => panic!("expected a MeshSphere effect, got {other:?}"),
        }

        let mut r = Runner::new();
        r.start("MeshSphere").unwrap();
        r.feed(Input::Text("0,0,0"));
        r.feed(Input::Text("0"));
        r.feed(Input::Text("4"));
        let s = r.feed(Input::Text("8"));
        assert_eq!(s.effect, None);
        assert!(
            s.messages
                .iter()
                .any(|m| m.contains("radius must be positive")),
            "messages: {:?}",
            s.messages
        );
        assert_eq!(r.active_name(), None);
    }

    #[test]
    fn fillet_dynamic_yes_preview_and_two_point_effect_in_runner() {
        use narwhal_command_core::curve_input::CurveData;
        use narwhal_command_core::curve_output::KIND_ARC;

        let line_curve = |name: &str, a: [f64; 3], b: [f64; 3]| {
            let len =
                ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
            let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
            CurveData::new(name, 0, 1, 0, &[0.0, len], &cvs).unwrap()
        };

        let mut r = Runner::new();
        r.start("Fillet").unwrap();
        r.feed(Input::Text("Dynamic=Yes"));
        assert!(r.prompt().unwrap().contains("Dynamic=Yes"));
        assert_eq!(r.step_kind(), Some(StepKind::Objects));

        r.feed(Input::Text("LineA"));
        assert!(r.dynamic_preview(Some([2.0, 0.0, 0.0])).is_none());
        r.feed(Input::Text("LineB"));
        assert_eq!(r.wanted_curve().as_deref(), Some("LineA"));
        r.feed_curve(line_curve("LineA", [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
        assert_eq!(r.wanted_curve().as_deref(), Some("LineB"));
        let step = r.feed_curve(line_curve("LineB", [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]));
        assert!(step.effect.is_none());
        assert_eq!(r.wanted_curve(), None);
        assert_eq!(r.step_kind(), Some(StepKind::Distance));
        assert!(r
            .prompt()
            .unwrap()
            .starts_with("Specify fillet radius, or pick two points <1.000>"));

        // Pick first radius point at (1, 1, 0), preview with cursor at (3.5, 1, 0) -> R=2.5.
        r.feed(Input::Point([1.0, 1.0, 0.0]));
        assert!(r.prompt().unwrap().starts_with("Second point for radius"));
        let wires = r
            .dynamic_preview(Some([3.5, 1.0, 0.0]))
            .expect("fillet dynamic preview");
        assert_eq!(wires.len(), 3);
        assert_eq!(wires[0].len(), 65);
        for p in &wires[0] {
            let d = ((p[0] - 2.5).powi(2) + (p[1] - 2.5).powi(2) + p[2].powi(2)).sqrt();
            assert!((d - 2.5).abs() < 1e-9, "got d={d}");
        }

        // Second point commits exact R=2.5 Effect::Corner matching the preview.
        let s = r.feed(Input::Point([3.5, 1.0, 0.0]));
        let Some(Effect::Corner { chamfer, request }) = s.effect else {
            panic!("expected Effect::Corner, got {:?}", s.effect);
        };
        assert!(!chamfer);
        let arc = request
            .curves
            .iter()
            .find(|c| c.group == 2)
            .expect("fillet arc");
        assert_eq!(arc.kind, KIND_ARC);
        let n = arc.data.as_ref().unwrap().nurbs().unwrap();
        let (t0, t1) = n.domain();
        let p0 = n.point(t0);
        let p1 = n.point(t1);
        assert!((p0[0] - 2.5).abs() < 1e-12 && p0[1].abs() < 1e-12);
        assert!(p1[0].abs() < 1e-12 && (p1[1] - 2.5).abs() < 1e-12);
    }
}
