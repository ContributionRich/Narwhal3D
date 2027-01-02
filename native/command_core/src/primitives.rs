//! Native solid primitives: `Sphere`, `Cone`, `Torus`, `Ellipsoid`, `TruncatedCone`,
//! `Pyramid`, `TruncatedPyramid` and `Tube`.
//!
//! Compatibility source (READ, MEASURED): `narwhal3d/commands.py` `SphereCmd` / `ConeCmd`
//! and `narwhal3d/solid_commands.py` `TorusCmd`, `EllipsoidCmd`, `TruncatedConeCmd`,
//! `TubeCmd`, `PyramidCmd`, `TruncatedPyramidCmd`, with the geometry of the matching
//! `bridge.make_*`. Each command ends in ONE `Payload::CreatePrimitive` whose
//! [`PrimitiveRequest`] the host turns into an exact geometry_core recipe (`sphere`,
//! `cone`, `torus`, `truncated_cone`, `tube`, `polyhedron`, or for the open `Solid=No`
//! cones a `revolve` of the profile line). Nothing here is tessellated.
//!
//! `Tangent` (Sphere, Cone, Cylinder, TruncatedCone) takes its circle from the host, which
//! asks for the curves as Circle's `Tangent` does; a Sphere has it as a great circle.
//! `DirectionConstraint` (Cone, Cylinder, TruncatedCone): `Vertical` keeps the end on the
//! base's axis, `None` takes the picked end and turns the base to face it.
//! `ProjectOsnap` (the same four) switches the app's ProjectOsnap setting.
//! Torus and TruncatedCone take two sizes; `Diameter` and the like count from the prompt
//! they are typed at. `BothSides` (Cylinder, Tube) runs the height both ways.
//!
//! Pyramid and TruncatedPyramid stand on the bases of `pyramid_modes`.
//!
//! Options the reference help lists that are not built natively are declared as MODE options, so the protocol refuses each by name: "<Cmd>: the <Name> option is not
//! implemented yet", nothing built.
use crate::engine::{CommandId, Error, Input};
use crate::protocol::{
    strip, Arg, CPlane, Context, Descriptor, OptionHit, OptionKind, OptionSpec, Protocol, Step,
    StepKind, Value,
};
use crate::pyramid_modes::{self, Base, Form, Plane};
use crate::text;
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

/// The eight commands this module owns.
pub fn owns(cmd: CommandId) -> bool {
    matches!(
        cmd,
        CommandId::Sphere
            | CommandId::MeshSphere
            | CommandId::Cone
            | CommandId::Cylinder
            | CommandId::Torus
            | CommandId::Ellipsoid
            | CommandId::TruncatedCone
            | CommandId::Pyramid
            | CommandId::TruncatedPyramid
            | CommandId::Tube
    )
}

/// The exact shape, in the frame of [`PrimitiveRequest`].
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Sphere {
        radius: f64,
        surface: bool,
    },
    /// `solid == false` is Cylinder's `Solid=No`: the lateral face only, both ends open.
    Cylinder {
        radius: f64,
        height: f64,
        solid: bool,
    },
    /// `solid == false` is Cone's `Solid=No`: the lateral face only, base open.
    Cone {
        radius: f64,
        height: f64,
        solid: bool,
    },
    Torus {
        major: f64,
        minor: f64,
    },
    /// Half-axes along the frame's x, y and z.
    Ellipsoid {
        a: f64,
        b: f64,
        c: f64,
    },
    TruncatedCone {
        radius: f64,
        top: f64,
        height: f64,
        solid: bool,
    },
    Tube {
        outer: f64,
        inner: f64,
        height: f64,
    },
    /// World vertices and 1-based outward-wound faces (`polyhedron` recipe). `open` is
    /// `Solid=No` (no base / top faces).
    Polyhedron {
        vertices: Vec<[f64; 3]>,
        faces: Vec<Vec<u32>>,
        open: bool,
    },
}

/// One exact primitive: `center` + right-handed unit frame, and the shape in it.
#[derive(Clone, Debug, PartialEq)]
pub struct PrimitiveRequest {
    pub command: CommandId,
    pub center: [f64; 3],
    pub x: [f64; 3],
    pub y: [f64; 3],
    pub z: [f64; 3],
    pub shape: Shape,
    /// The `(radius, height)` to remember as the next run's `<default>`s (Sphere, Cone
    /// default flow only, MEASURED `_StickySizeMixin._feed`).
    pub sticky: Option<[f64; 2]>,
    /// Ellipsoid `FromFoci` with `MarkFoci=Yes`: points to add with it, in the same step.
    pub foci: Option<Box<[[f64; 3]; 2]>>,
}

impl PrimitiveRequest {
    /// `nc_session_effect_points`: `{center, x, y, z, params...}`; a polyhedron's world
    /// vertices follow its `[vertex_count, face_count, open]` row, and the marked foci of an
    /// Ellipsoid its `[a, b, c]` row.
    pub fn points(&self) -> Vec<[f64; 3]> {
        let mut v = vec![self.center, self.x, self.y, self.z];
        match &self.shape {
            Shape::Sphere { radius, .. } => v.push([*radius, 0.0, 0.0]),
            // The CreateCylinder layout: `{center, x, y, [radius, height, open]}` (`open` is
            // 1 for `Solid=No`, so the default solid keeps the historical 0).
            Shape::Cylinder {
                radius,
                height,
                solid,
            } => {
                let open = f64::from(u8::from(!*solid));
                return vec![self.center, self.x, self.y, [*radius, *height, open]];
            }
            Shape::Cone {
                radius,
                height,
                solid,
            } => v.push([*radius, *height, f64::from(u8::from(*solid))]),
            Shape::Torus { major, minor } => v.push([*major, *minor, 0.0]),
            Shape::Ellipsoid { a, b, c } => {
                v.push([*a, *b, *c]);
                v.extend(self.foci.iter().flat_map(|f| **f));
            }
            Shape::TruncatedCone {
                radius,
                top,
                height,
                solid,
            } => {
                v.push([*radius, *top, *height]);
                v.push([f64::from(u8::from(*solid)), 0.0, 0.0]);
            }
            Shape::Tube {
                outer,
                inner,
                height,
            } => v.push([*outer, *inner, *height]),
            Shape::Polyhedron {
                vertices,
                faces,
                open,
            } => {
                v.push([
                    vertices.len() as f64,
                    faces.len() as f64,
                    f64::from(u8::from(*open)),
                ]);
                v.extend(vertices.iter().copied());
            }
        }
        v
    }

    /// MEASURED `SphereCmd.execute`: "Created {name} (r={radius:g})"; the others print
    /// "Created {name}".
    pub fn created_message(&self, name: &str) -> String {
        match self.shape {
            Shape::Sphere { radius, .. } => {
                format!("Created {name} (r={})", text::format_g(radius))
            }
            _ => format!("Created {name}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SizeMode {
    Radius,
    Diameter,
    Circumference,
    Area,
}

impl SizeMode {
    fn label(self) -> &'static str {
        match self {
            Self::Radius => "Radius",
            Self::Diameter => "Diameter",
            Self::Circumference => "Circumference",
            Self::Area => "Area",
        }
    }
    /// MEASURED `SizeStepMixin.radius_from`: Area is the circle's area (r = sqrt(A/pi)).
    fn radius_from(self, v: f64) -> f64 {
        match self {
            Self::Radius => v,
            Self::Diameter => v / 2.0,
            Self::Circumference => v / (2.0 * PI),
            Self::Area => (v / PI).sqrt(),
        }
    }
}

/// Per-session state of one primitive command.
#[derive(Clone, Debug, PartialEq)]
pub struct PrimState {
    size: SizeMode,
    /// The size mode the first of two sizes was given in (`two_sizes`).
    first_size: Option<SizeMode>,
    pub inscribed: bool,
    pub sides: u32,
    /// Pyramid's typed-radius LOCK at the corner prompt.
    locked_radius: Option<f64>,
    /// The picked pyramid corner (rotates the base polygon).
    corner: Option<[f64; 3]>,
    /// What a pyramid's base is drawn from (`mode` tells the plane it lies in).
    form: Form,
    /// Sticky `(radius, height)` supplied by the host (the values last USED), else the
    /// first-use defaults.
    sticky: Option<[f64; 2]>,
    /// The active construction mode, if any.
    pub mode: Option<Mode>,
    /// AroundCurve: the host's curve (`Some(None)`: the name is not a curve).
    curve: Option<Option<crate::curvature::CurvatureTarget>>,
    /// AroundCurve: the pick projected onto the curve, and the tangent there.
    around: Option<([f64; 3], [f64; 3])>,
    /// FitPoints: the resolved points, once the host supplied the objects' points.
    fit: Option<Vec<[f64; 3]>>,
    /// Tangent: the circle the host solved from the picked curves.
    tangent: Option<narwhal_pure_core::primitive_modes::PrimitiveFrame>,
    /// `ProjectOsnap` was typed and the host has not switched its setting yet.
    osnap: bool,
    /// Waiting for the host (`wanted`).
    waiting: bool,
    /// Ellipsoid's construction mode (Diameter, Corner, FromFoci, Vertical), if any.
    pub ellipsoid: Option<EllipsoidMode>,
    /// The host answers `wanted` itself (the native host). Otherwise Cylinder's construction
    /// modes hand off to the host compatibility path (`Unsupported`) as before.
    pub host_modes: bool,
}

impl Default for PrimState {
    fn default() -> Self {
        Self {
            size: SizeMode::Radius,
            first_size: None,
            inscribed: true,
            sides: 5,
            locked_radius: None,
            corner: None,
            form: Form::Centre,
            sticky: None,
            mode: None,
            curve: None,
            around: None,
            fit: None,
            tangent: None,
            osnap: false,
            waiting: false,
            ellipsoid: None,
            host_modes: false,
        }
    }
}

const SIZE_MODES: [&str; 4] = ["Radius", "Diameter", "Circumference", "Area"];

fn name_of(cmd: CommandId) -> &'static str {
    match cmd {
        CommandId::Sphere => "Sphere",
        CommandId::MeshSphere => "MeshSphere",
        CommandId::Cone => "Cone",
        CommandId::Cylinder => "Cylinder",
        CommandId::Torus => "Torus",
        CommandId::Ellipsoid => "Ellipsoid",
        CommandId::TruncatedCone => "TruncatedCone",
        CommandId::Pyramid => "Pyramid",
        CommandId::TruncatedPyramid => "TruncatedPyramid",
        _ => "Tube",
    }
}

/// Commands with `SizeStepMixin`, and (OURS, #59) the three that take a second size.
fn sized(cmd: CommandId) -> bool {
    matches!(
        cmd,
        CommandId::Sphere | CommandId::MeshSphere | CommandId::Cone | CommandId::Cylinder
    ) || two_sizes(cmd)
}

/// Torus (ring and tube), TruncatedCone (base and top) and Tube (its two walls) ask for
/// two sizes. A size mode counts from the prompt it is typed at, so the first size keeps
/// the one it was given in; after the second size there is none left to change.
fn two_sizes(cmd: CommandId) -> bool {
    matches!(
        cmd,
        CommandId::Torus | CommandId::TruncatedCone | CommandId::Tube
    )
}

fn has_height(cmd: CommandId) -> bool {
    matches!(
        cmd,
        CommandId::Cone | CommandId::Cylinder | CommandId::TruncatedCone | CommandId::Tube
    )
}

/// `_PrimitiveModesMixin` construction modes (MEASURED `_primitive_modes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    TwoPoint,
    ThreePoint,
    FourPoint,
    Vertical,
    Orientation,
    AroundCurve,
    FitPoints,
    Tangent,
}

/// Ellipsoid construction modes (reference help ellipsoid.htm / ellipse.htm). Each
/// still ends in ONE exact `Shape::Ellipsoid`; only the way its frame and half-axes
/// are picked differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EllipsoidMode {
    /// Start and end of the first axis, then the end of the second and third axes;
    /// typed values are full axis lengths.
    Diameter,
    /// Two opposite corners of the base ellipse's enclosing rectangle, then the third axis.
    Corner,
    /// Two foci and a point on the base ellipse, then the third axis.
    FromFoci,
    /// The base ellipse stands perpendicular to the construction plane.
    Vertical,
}

fn ellipsoid_mode_named(name: &str) -> Option<EllipsoidMode> {
    match name {
        "Diameter" => Some(EllipsoidMode::Diameter),
        "Corner" => Some(EllipsoidMode::Corner),
        "FromFoci" => Some(EllipsoidMode::FromFoci),
        "Vertical" => Some(EllipsoidMode::Vertical),
        _ => None,
    }
}

/// Document data a construction mode waits for from the host.
#[derive(Clone, Debug, PartialEq)]
pub enum Wanted {
    /// AroundCurve: the exact curve named by the selection (`None` from the host: not a
    /// curve).
    Curve(String),
    /// FitPoints: the points of each named object (names that are no object are typed
    /// coordinates).
    FitPoints(Vec<String>),
    /// Tangent: the circle touching the curves the host asks for (as Circle's `Tangent`).
    Tangent,
    /// ProjectOsnap: the host switches its own setting on or off.
    ProjectOsnap,
}

/// The host's answer to [`Wanted`].
#[derive(Clone, Debug)]
pub enum Supplied {
    Curve(Option<crate::curvature::CurvatureTarget>),
    /// `(name, points)` for every name that is a document object.
    FitPoints(Vec<(String, Vec<[f64; 3]>)>),
    /// The solved circle as a base frame, or why there is none (ends the command).
    Tangent(Result<narwhal_pure_core::primitive_modes::PrimitiveFrame, String>),
    /// The ProjectOsnap setting after the switch.
    ProjectOsnap(bool),
}

fn mode_named(cmd: CommandId, name: &str) -> Option<Mode> {
    if cmd == CommandId::Ellipsoid {
        // Its other modes are `EllipsoidMode`s.
        return (name == "AroundCurve").then_some(Mode::AroundCurve);
    }
    let base = has_height(cmd) || cmd == CommandId::Torus;
    let sphere = matches!(cmd, CommandId::Sphere | CommandId::MeshSphere);
    if is_pyramid(cmd) {
        return match name {
            "Vertical" => Some(Mode::Vertical),
            "AroundCurve" => Some(Mode::AroundCurve),
            _ => None,
        };
    }
    match name {
        "2Point" if base || sphere => Some(Mode::TwoPoint),
        "3Point" if base || sphere => Some(Mode::ThreePoint),
        "AroundCurve" if base || sphere => Some(Mode::AroundCurve),
        "FitPoints" if base || sphere => Some(Mode::FitPoints),
        "Tangent" if base || sphere => Some(Mode::Tangent),
        "Vertical" if base => Some(Mode::Vertical),
        "4Point" if sphere => Some(Mode::FourPoint),
        "Orientation" if sphere => Some(Mode::Orientation),
        _ => None,
    }
}

fn mode_label(m: Mode) -> &'static str {
    match m {
        Mode::TwoPoint => "2Point",
        Mode::ThreePoint => "3Point",
        Mode::FourPoint => "4Point",
        Mode::Vertical => "Vertical",
        Mode::Orientation => "Orientation",
        Mode::AroundCurve => "AroundCurve",
        Mode::FitPoints => "FitPoints",
        Mode::Tangent => "Tangent",
    }
}

/// `native_primitive_modes._decode_frame`'s messages.
fn frame_error(rc: i32, degenerate: &str) -> String {
    if rc == narwhal_pure_core::primitive_modes::ERR_DEGENERATE {
        degenerate.to_owned()
    } else {
        format!("primitive modes native solver returned error code {rc}")
    }
}

/// MEASURED first-use `(radius, height)` `<default>`s (`_sticky_defaults`): Sphere `{1: 1.0}`,
/// Cone `{1: 1.0, 2: 10.0}`.
pub fn first_sticky(cmd: CommandId) -> Option<[f64; 2]> {
    match cmd {
        CommandId::Sphere | CommandId::MeshSphere => Some([1.0, 0.0]),
        CommandId::Cone => Some([1.0, 10.0]),
        CommandId::Cylinder => Some([1.0, 5.0]),
        _ => None,
    }
}

/// The object names an Objects (`Text`) or ObjectsMulti (`Names`) step answered.
fn object_names(arg: Option<&Arg>) -> Vec<String> {
    match arg {
        Some(Arg::Names(n)) => n.clone(),
        Some(Arg::Text(t)) => vec![t.clone()],
        _ => Vec::new(),
    }
}

/// Pyramid's `Flip` in its descriptor.
const FLIP: usize = 9;

fn is_pyramid(cmd: CommandId) -> bool {
    matches!(cmd, CommandId::Pyramid | CommandId::TruncatedPyramid)
}

/// The descriptor, MEASURED from the Python class and the reference help's option list.
pub fn descriptor(cmd: CommandId) -> Arc<Descriptor> {
    descriptor_for(cmd, false)
}

/// MEASURED `_refresh_size_options`: while the size means a diameter, the `Diameter` MODE
/// option is offered as `Radius`.
pub fn descriptor_for(cmd: CommandId, diameter: bool) -> Arc<Descriptor> {
    static CELLS: [OnceLock<Arc<Descriptor>>; 20] = [const { OnceLock::new() }; 20];
    let slot = match cmd {
        CommandId::Cylinder => 8,
        CommandId::Sphere => 0,
        CommandId::MeshSphere => 9,
        CommandId::Cone => 1,
        CommandId::Torus => 2,
        CommandId::Ellipsoid => 3,
        CommandId::TruncatedCone => 4,
        CommandId::Pyramid => 5,
        CommandId::TruncatedPyramid => 6,
        _ => 7,
    } + if diameter { 10 } else { 0 };
    CELLS[slot]
        .get_or_init(|| {
            let mut d = build_descriptor(cmd);
            if cmd == CommandId::MeshSphere {
                d.options.extend(crate::mesh_sphere::style_options());
            }
            if diameter {
                for o in &mut d.options {
                    if o.name == "Diameter" {
                        o.name = "Radius".into();
                    }
                }
            }
            Arc::new(d)
        })
        .clone()
}

fn build_descriptor(cmd: CommandId) -> Descriptor {
    let mode = |n: &str| OptionSpec {
        name: n.into(),
        kind: OptionKind::Mode,
        default: None,
    };
    let toggle = |n: &str, on: bool| OptionSpec {
        name: n.into(),
        kind: OptionKind::Toggle,
        default: Some(Value::Bool(on)),
    };
    let modes = |names: &[&str]| names.iter().map(|n| mode(n)).collect::<Vec<_>>();
    let direction = || OptionSpec {
        name: "DirectionConstraint".into(),
        kind: OptionKind::Enum(vec!["Vertical".into(), "None".into()]),
        default: Some(Value::Text("Vertical".into())),
    };
    let p = StepKind::Point;
    let d = StepKind::DistanceOrPoint;
    let st = |s: &[(&str, StepKind)]| {
        s.iter()
            .map(|(l, k)| ((*l).to_owned(), *k))
            .collect::<Vec<_>>()
    };
    let circle_modes = [
        "Diameter",
        "Circumference",
        "Area",
        "ProjectOsnap",
        "2Point",
        "3Point",
        "Tangent",
        "FitPoints",
    ];
    let (steps, options) = match cmd {
        CommandId::Sphere | CommandId::MeshSphere => (
            st(&[("Center of sphere:", p), ("Radius:", d)]),
            modes(&[
                "Diameter",
                "Circumference",
                "Area",
                "Orientation",
                "ProjectOsnap",
                "2Point",
                "3Point",
                "4Point",
                "Tangent",
                "AroundCurve",
                "FitPoints",
            ]),
        ),
        // MEASURED `CylinderCmd.options` (the same order as its native descriptor).
        CommandId::Cylinder => (
            st(&[
                ("Base of cylinder:", p),
                ("Radius:", d),
                ("End of cylinder:", d),
            ]),
            ({
                let mut o = modes(&[
                    "Diameter",
                    "Circumference",
                    "Area",
                    "Vertical",
                    "AroundCurve",
                    "ProjectOsnap",
                    "2Point",
                    "3Point",
                    "Tangent",
                    "FitPoints",
                ]);
                // Solid (default Yes) and BothSides (default No; the height runs both ways from
                // the base, MEASURED help: "End of cylinder ( BothSides )").
                o.push(toggle("Solid", true));
                o.push(toggle("BothSides", false));
                o.push(direction());
                o
            }),
        ),
        CommandId::Cone => {
            let mut o = modes(&circle_modes);
            o.push(direction());
            o.extend(modes(&["Vertical", "AroundCurve"]));
            o.push(toggle("Solid", true));
            (
                st(&[("Base of cone:", p), ("Radius:", d), ("End of cone:", d)]),
                o,
            )
        }
        CommandId::Torus => {
            let mut o = modes(&[
                "Vertical",
                "AroundCurve",
                "2Point",
                "3Point",
                "Tangent",
                "FitPoints",
                "Diameter",
            ]);
            o.push(direction());
            o.push(toggle("FixInnerDimension", false));
            (
                st(&[
                    ("Center of torus:", p),
                    ("Radius:", d),
                    ("Second radius:", d),
                ]),
                o,
            )
        }
        CommandId::Ellipsoid => (
            st(&[
                ("Ellipsoid center:", p),
                ("End of first axis:", p),
                ("End of second axis:", d),
                ("End of third axis:", d),
            ]),
            {
                let mut o = modes(&["Corner", "Diameter", "FromFoci", "Vertical", "AroundCurve"]);
                o.push(toggle("MarkFoci", false));
                o
            },
        ),
        CommandId::TruncatedCone => {
            let mut o = modes(&circle_modes);
            o.push(direction());
            o.extend(modes(&["Vertical", "AroundCurve"]));
            o.push(toggle("Solid", true));
            (
                st(&[
                    ("Base of truncated cone:", p),
                    ("Radius at base:", d),
                    ("Top of truncated cone:", d),
                    ("Radius at top:", d),
                ]),
                o,
            )
        }
        CommandId::Tube => {
            let mut o = vec![direction()];
            o.extend(modes(&[
                "Vertical",
                "AroundCurve",
                "2Point",
                "3Point",
                "Tangent",
                "FitPoints",
                "Diameter",
            ]));
            // Help tube.htm: BothSides draws the tube both ways from the base; WallThickness
            // is the distance between the inside and outside walls.
            o.push(toggle("BothSides", false));
            o.push(OptionSpec {
                name: "WallThickness".into(),
                kind: OptionKind::NumberValue,
                default: Some(Value::Number(1.0)),
            });
            (
                st(&[
                    ("Base of tube:", p),
                    ("Radius:", d),
                    ("Radius:", d),
                    ("End of tube:", d),
                ]),
                o,
            )
        }
        _ => {
            let truncated = cmd == CommandId::TruncatedPyramid;
            let mut o = vec![OptionSpec {
                name: "NumSides".into(),
                kind: OptionKind::NumberValue,
                default: Some(Value::Number(5.0)),
            }];
            o.extend(modes(&["Inscribed", "Circumscribed"]));
            o.push(toggle("Solid", true));
            o.push(direction());
            o.extend(modes(&["Vertical", "AroundCurve", "Star", "Edge"]));
            o.push(toggle("Flip", false));
            (pyramid_modes::steps(Form::Centre, false, truncated).0, o)
        }
    };
    Descriptor {
        name: name_of(cmd).into(),
        steps,
        variable_points: false,
        options,
        preselect_names: 0,
        cancel_on_empty_set: false,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }
}

/// Ellipsoid's `MarkFoci` in its descriptor.
const MARK_FOCI: usize = 5;

/// Ellipsoid under a construction mode (reference help ellipse.htm steps). DERIVED:
/// the same exact `Shape::Ellipsoid` as the default flow, in a solved right-handed frame.
fn ellipsoid_mode_request(
    m: EllipsoidMode,
    a: &[Arg],
    cplane: &CPlane,
) -> Result<PrimitiveRequest, String> {
    let pt = |i: usize| match a.get(i) {
        Some(Arg::Point(p)) => Ok(*p),
        _ => Err("Ellipsoid: missing a point".to_owned()),
    };
    // A distance step: a typed number (a full length under Diameter) or a pick's
    // distance from the centre.
    let half = |i: usize, c: [f64; 3]| match a.get(i) {
        Some(Arg::Number(v)) if m == EllipsoidMode::Diameter => Ok(*v / 2.0),
        Some(Arg::Number(v)) => Ok(*v),
        Some(Arg::Point(p)) => Ok(text::dist(c, *p)),
        _ => Err("Ellipsoid: missing a value".to_owned()),
    };
    let unit = |v: [f64; 3]| {
        let l = dot(v, v).sqrt();
        pos(l).then(|| [v[0] / l, v[1] / l, v[2] / l])
    };
    let flat = |v: [f64; 3]| add_scaled(v, cplane.z, -dot(v, cplane.z));
    let mid = |p: [f64; 3], q: [f64; 3]| [0, 1, 2].map(|i| (p[i] + q[i]) / 2.0);
    let (c, ex, ey, ez, la, lb, lc) = match m {
        EllipsoidMode::Diameter | EllipsoidMode::Vertical => {
            let (c, v) = if m == EllipsoidMode::Diameter {
                let (s, e) = (pt(0)?, pt(1)?);
                (mid(s, e), flat(sub(e, s)))
            } else {
                let c = pt(0)?;
                (c, flat(sub(pt(1)?, c)))
            };
            let Some(ex) = unit(v) else {
                return Err(
                    "Ellipsoid: the first axis has no length in the construction plane".into(),
                );
            };
            let la = if m == EllipsoidMode::Diameter {
                dot(v, v).sqrt() / 2.0
            } else {
                dot(v, v).sqrt()
            };
            // Vertical: the second axis runs along the construction plane's normal.
            let (ey, ez) = if m == EllipsoidMode::Vertical {
                (cplane.z, cross(ex, cplane.z))
            } else {
                (cross(cplane.z, ex), cplane.z)
            };
            (c, ex, ey, ez, la, half(2, c)?, half(3, c)?)
        }
        EllipsoidMode::Corner => {
            let (p, q) = (pt(0)?, pt(1)?);
            let d = flat(sub(q, p));
            let (la, lb) = (dot(d, cplane.x).abs() / 2.0, dot(d, cplane.y).abs() / 2.0);
            let c = mid(p, add_scaled(p, d, 1.0));
            (c, cplane.x, cplane.y, cplane.z, la, lb, half(2, c)?)
        }
        EllipsoidMode::FromFoci => {
            let (f1, f2, q) = (pt(0)?, pt(1)?, pt(2)?);
            let c = mid(f1, f2);
            let la = (text::dist(q, f1) + text::dist(q, f2)) / 2.0;
            let f = text::dist(f1, f2) / 2.0;
            // Coincident foci: a circle in the construction plane.
            let ex = unit(sub(f2, f1)).unwrap_or(cplane.x);
            let n = unit(cross(ex, sub(q, c)))
                .or_else(|| unit(cross(ex, cross(cplane.z, ex))))
                .unwrap_or(cplane.z);
            let lb = (la * la - f * f).max(0.0).sqrt();
            (c, ex, cross(n, ex), n, la, lb, half(3, c)?)
        }
    };
    if !(pos(la) && pos(lb) && pos(lc)) {
        return Err(format!(
            "Ellipsoid: every half-axis must be positive (got {}, {}, {})",
            text::format_g(la),
            text::format_g(lb),
            text::format_g(lc)
        ));
    }
    Ok(PrimitiveRequest {
        command: CommandId::Ellipsoid,
        center: c,
        x: ex,
        y: ey,
        z: ez,
        shape: Shape::Ellipsoid {
            a: la,
            b: lb,
            c: lc,
        },
        sticky: None,
        foci: None,
    })
}

/// `v > 0` and not NaN.
fn pos(v: f64) -> bool {
    v > 0.0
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
fn add_scaled(p: [f64; 3], v: [f64; 3], s: f64) -> [f64; 3] {
    [p[0] + v[0] * s, p[1] + v[1] * s, p[2] + v[2] * s]
}

/// `DirectionConstraint=None` of Cone and Cylinder: a picked end is taken as it is, not
/// along the base's axis.
pub fn free_direction(protocol: &Protocol) -> bool {
    matches!(protocol.option_value("DirectionConstraint"), Some(Value::Text(v)) if v == "None")
}

/// Torus's `FixInnerDimension=Yes`, as in `MeshTorus`: the first radius is that of the hole
/// and the second the outer one.
fn fixed_hole(protocol: &Protocol) -> bool {
    matches!(
        protocol.option_value("FixInnerDimension"),
        Some(Value::Bool(true))
    )
}

/// `f` turned so that its z axis points at the picked end (OURS: the base keeps its centre
/// and radius). A typed height has no direction, so it stays on the base's own axis.
fn aimed(
    f: narwhal_pure_core::primitive_modes::PrimitiveFrame,
    end: Option<&Arg>,
    free: bool,
) -> narwhal_pure_core::primitive_modes::PrimitiveFrame {
    let Some(Arg::Point(p)) = end.filter(|_| free) else {
        return f;
    };
    let v = sub(*p, f.center);
    let h = dot(v, v).sqrt();
    let z = v.map(|k| k / h);
    if !z.iter().all(|k| k.is_finite()) {
        return f;
    }
    // The base's x axis laid into the new plane, or its y axis where x is the new axis.
    let flat = |a: [f64; 3]| add_scaled(a, z, -dot(a, z));
    let (x, y) = (flat(f.xaxis), flat(f.yaxis));
    let x = if dot(x, x) >= 0.25 { x } else { y };
    let l = dot(x, x).sqrt();
    let x = x.map(|k| k / l);
    narwhal_pure_core::primitive_modes::PrimitiveFrame {
        xaxis: x,
        yaxis: cross(z, x),
        zaxis: z,
        ..f
    }
}

/// Torus's `DirectionConstraint=None`: `f` turned as little as needed for its circle to run
/// through the picked radius point (OURS: a torus has no end to face).
fn tilted(
    f: narwhal_pure_core::primitive_modes::PrimitiveFrame,
    at: Option<&Arg>,
    free: bool,
) -> narwhal_pure_core::primitive_modes::PrimitiveFrame {
    let Some(Arg::Point(p)) = at.filter(|_| free) else {
        return f;
    };
    let v = sub(*p, f.center);
    let l = dot(v, v).sqrt();
    let x = v.map(|k| k / l);
    if !x.iter().all(|k| k.is_finite()) {
        return f;
    }
    // A point straight above the centre leaves the plane open: its y axis stays.
    let flat = add_scaled(f.zaxis, x, -dot(f.zaxis, x));
    let m = dot(flat, flat).sqrt();
    let z = if m > 1e-9 {
        flat.map(|k| k / m)
    } else {
        cross(x, f.yaxis)
    };
    narwhal_pure_core::primitive_modes::PrimitiveFrame {
        xaxis: x,
        yaxis: cross(z, x),
        zaxis: z,
        ..f
    }
}

/// The corners of `base`, `scale` times as large, `w` up its axis.
fn corners(base: &Base, scale: f64, w: f64) -> Vec<[f64; 3]> {
    let at = |[u, v]: [f64; 2]| {
        let p = add_scaled(base.center, base.x, u * scale);
        add_scaled(add_scaled(p, base.y, v * scale), base.z, w)
    };
    base.ring.iter().map(|q| at(*q)).collect()
}

/// `base` and the height its `end` gives: a typed one as it is, a picked one on the side of
/// the base that was picked. With `free` the base turns to face a picked end, like a Cone's.
fn raised(base: Base, end: Option<&Arg>, free: bool) -> Option<(Base, f64)> {
    let h = match end? {
        Arg::Number(v) => *v,
        Arg::Point(p) => {
            let (d, along) = (
                text::dist(base.center, *p),
                dot(sub(*p, base.center), base.z),
            );
            if !free && along < -1e-9 * d {
                -d
            } else {
                d
            }
        }
        _ => return None,
    };
    let f = narwhal_pure_core::primitive_modes::PrimitiveFrame {
        center: base.center,
        radius: base.radius,
        xaxis: base.x,
        yaxis: base.y,
        zaxis: base.z,
    };
    let f = aimed(f, end, free);
    let (x, y, z) = (f.xaxis, f.yaxis, f.zaxis);
    Some((Base { x, y, z, ..base }, h))
}

/// The distance of `p` from the axis of `f`.
fn from_axis(f: &narwhal_pure_core::primitive_modes::PrimitiveFrame, p: [f64; 3]) -> f64 {
    let v = sub(p, f.center);
    let h = dot(v, f.zaxis);
    (dot(v, v) - h * h).max(0.0).sqrt()
}

/// The ring and tube radii of a torus between an inner and an outer radius.
fn ring_between(inner: f64, outer: f64) -> (f64, f64) {
    ((inner + outer) / 2.0, (outer - inner) / 2.0)
}

/// The distance of `p` from the circle of `f`.
fn from_ring(f: &narwhal_pure_core::primitive_modes::PrimitiveFrame, p: [f64; 3]) -> f64 {
    let v = sub(p, f.center);
    let h = dot(v, f.zaxis);
    let rho = (dot(v, v) - h * h).max(0.0).sqrt();
    (rho - f.radius).dhypot(h)
}

impl PrimState {
    /// The base a Cone or Cylinder preview draws at the height step where the construction
    /// plane alone does not give it: a construction mode's own, and with
    /// `DirectionConstraint=None` the one facing `cursor`.
    pub fn preview_base(
        &self,
        cmd: CommandId,
        protocol: &Protocol,
        cursor: [f64; 3],
        cplane: &CPlane,
    ) -> Option<narwhal_pure_core::primitive_modes::PrimitiveFrame> {
        let free = free_direction(protocol);
        if protocol.args.len() != self.height_step(cmd)? || (self.mode.is_none() && !free) {
            return None;
        }
        let f = self.base_frame(cmd, protocol, cplane)?;
        Some(aimed(f, Some(&Arg::Point(cursor)), free))
    }

    /// The committed base: a construction mode's own, or the picked centre and size on the
    /// construction plane.
    fn base_frame(
        &self,
        cmd: CommandId,
        protocol: &Protocol,
        cplane: &CPlane,
    ) -> Option<narwhal_pure_core::primitive_modes::PrimitiveFrame> {
        Some(if self.mode.is_some() {
            self.mode_frame(cmd, &protocol.args, cplane)?.ok()?
        } else {
            let Some(Arg::Point(center)) = protocol.args.first() else {
                return None;
            };
            let size = match protocol.args.get(1)? {
                Arg::Number(v) => *v,
                Arg::Point(p) => text::dist(*center, *p),
                _ => return None,
            };
            narwhal_pure_core::primitive_modes::PrimitiveFrame {
                center: *center,
                radius: self.base_size().radius_from(size),
                xaxis: cplane.x,
                yaxis: cplane.y,
                zaxis: cplane.z,
            }
        })
    }

    /// `cursor` moved along its line from `from` to where its distance is the radius the
    /// current size mode makes of it.
    fn sized_cursor(&self, from: [f64; 3], cursor: [f64; 3]) -> [f64; 3] {
        let d = text::dist(from, cursor);
        if d > 0.0 {
            add_scaled(from, sub(cursor, from), self.size.radius_from(d) / d)
        } else {
            cursor
        }
    }

    /// The construction plane at the picked centre, while the base size is asked for.
    /// `None` in a construction mode, whose first points make no circle yet.
    fn centre_frame(
        &self,
        protocol: &Protocol,
        cplane: &CPlane,
    ) -> Option<narwhal_pure_core::primitive_modes::PrimitiveFrame> {
        match protocol.args.first() {
            Some(Arg::Point(center)) if self.mode.is_none() => {
                Some(narwhal_pure_core::primitive_modes::PrimitiveFrame {
                    center: *center,
                    radius: 0.0,
                    xaxis: cplane.x,
                    yaxis: cplane.y,
                    zaxis: cplane.z,
                })
            }
            _ => None,
        }
    }

    /// The step of a pyramid's corner, where a typed number locks the radius.
    fn corner_step(&self) -> Option<usize> {
        let center = usize::from(self.mode == Some(Mode::AroundCurve));
        (self.form != Form::Edge).then_some(center + 1)
    }

    /// The step of the second radius of a pyramid on a star.
    fn star_step(&self) -> Option<usize> {
        self.corner_step()
            .filter(|_| self.form == Form::Star)
            .map(|i| i + 1)
    }

    fn pyramid_height_step(&self) -> usize {
        pyramid_modes::steps(self.form, self.mode == Some(Mode::AroundCurve), false).1
    }

    /// `Star`, `Edge`, `Vertical` or `AroundCurve` typed in a pyramid. The first two say what
    /// the base is drawn from and the others where it lies, so one of each can be chosen.
    fn pyramid_mode(
        &mut self,
        cmd: CommandId,
        protocol: &mut Protocol,
        mode: &str,
        ctx: &Context,
    ) -> Step {
        let name = name_of(cmd);
        if !protocol.args.is_empty() {
            return Step::stay(Some(format!(
                "{name}: {mode} is chosen before the first point"
            )));
        }
        let (mut form, mut plane) = (self.form, self.mode);
        match mode {
            "Star" => form = Form::Star,
            "Edge" => form = Form::Edge,
            _ => plane = mode_named(cmd, mode),
        }
        let around = plane == Some(Mode::AroundCurve);
        if around && form == Form::Edge {
            return Step::stay(Some(format!(
                "{name}: AroundCurve places the centre of the base, and Edge has none to place"
            )));
        }
        (self.form, self.mode) = (form, plane);
        self.locked_radius = None;
        let truncated = cmd == CommandId::TruncatedPyramid;
        protocol.set_steps(pyramid_modes::steps(form, around, truncated).0);
        // MEASURED `_take_objects_selection`: a preselection answers the object step.
        if mode == "AroundCurve" && !ctx.selection.is_empty() {
            protocol.advance_arg(Arg::Text(ctx.selection[0].clone()));
            self.waiting = true;
        }
        Step::stay(Some(format!("{name}: {mode} mode")))
    }

    /// The centre of a pyramid's base and the plane it lies in, once picked.
    fn pyramid_place(&self, args: &[Arg], cplane: &CPlane) -> Option<([f64; 3], Plane)> {
        if self.mode == Some(Mode::AroundCurve) {
            let (p, t) = self.around?;
            let f =
                narwhal_pure_core::primitive_modes::solve_around_curve(p, t, 1.0, cplane.z).ok()?;
            return Some((p, Plane::Around([f.xaxis, f.yaxis, f.zaxis])));
        }
        let Some(Arg::Point(c)) = args.first() else {
            return None;
        };
        let upright = self.mode == Some(Mode::Vertical);
        Some((
            *c,
            if upright {
                Plane::Vertical
            } else {
                Plane::Construction
            },
        ))
    }

    /// The frame of a pyramid's base about its centre, and the radius its corner gives.
    fn pyramid_facing(
        &self,
        args: &[Arg],
        cplane: &CPlane,
    ) -> Option<([f64; 3], [[f64; 3]; 3], f64)> {
        let (c, plane) = self.pyramid_place(args, cplane)?;
        let given = args.get(self.corner_step()?)?;
        let corner = self.corner.or(match given {
            Arg::Point(p) => Some(*p),
            _ => None,
        });
        let (frame, reach) = pyramid_modes::facing(plane, c, corner, cplane);
        Some((
            c,
            frame,
            match given {
                Arg::Number(v) => *v,
                _ => reach,
            },
        ))
    }

    /// The radius of a pyramid's corner, or why there is none.
    fn corner_radius(&self, args: &[Arg], cplane: &CPlane) -> Option<Result<f64, String>> {
        let r = self.pyramid_facing(args, cplane)?.2;
        Some(if pos(r) {
            Ok(r)
        } else {
            Err("the corner lies on the axis of the base".into())
        })
    }

    /// A pyramid's base, or `None` while its picks are not complete.
    fn pyramid_base(&self, protocol: &Protocol, cplane: &CPlane) -> Option<Result<Base, String>> {
        self.base_of(
            &protocol.args,
            matches!(protocol.option_value("Flip"), Some(Value::Bool(true))),
            cplane,
        )
    }

    fn base_of(&self, args: &[Arg], flip: bool, cplane: &CPlane) -> Option<Result<Base, String>> {
        let n = self.sides;
        if n < 3 {
            return Some(Err("needs at least 3 sides".into()));
        }
        if self.form == Form::Edge {
            let (start, plane) = self.pyramid_place(args, cplane)?;
            let Some(Arg::Point(end)) = args.get(1) else {
                return None;
            };
            let made = pyramid_modes::from_edge(plane, n, [start, *end], flip, cplane);
            return Some(made.map_err(str::to_owned));
        }
        let (center, [x, y, z], radius) = self.pyramid_facing(args, cplane)?;
        // The plain flow reports a missing radius with the height, as it always did.
        let plain = self.mode.is_none() && self.form == Form::Centre;
        if let Some(Err(e)) = self.corner_radius(args, cplane).filter(|_| !plain) {
            return Some(Err(e));
        }
        let ring = match self.star_step() {
            Some(i) => {
                let inner = match args.get(i)? {
                    Arg::Number(v) => *v,
                    Arg::Point(p) => text::dist(center, *p),
                    _ => return None,
                };
                if !(pos(inner) && inner.is_finite()) {
                    return Some(Err("the second star radius must be positive".into()));
                }
                pyramid_modes::star(n, radius, inner)
            }
            None => pyramid_modes::regular(n, radius, self.inscribed),
        };
        Some(Ok(Base {
            center,
            x,
            y,
            z,
            radius,
            ring,
        }))
    }

    /// The line a pyramid's picked end rides: the axis of its base.
    pub(crate) fn pyramid_axis(
        &self,
        protocol: &Protocol,
        cplane: &CPlane,
    ) -> Option<([f64; 3], [f64; 3])> {
        if protocol.args.len() != self.pyramid_height_step() || free_direction(protocol) {
            return None;
        }
        let b = self.pyramid_base(protocol, cplane)?.ok()?;
        Some((b.center, b.z))
    }

    /// A pyramid's wireframe, drawn from the values its build would use with a click at
    /// `cursor`.
    fn pyramid_preview(
        &self,
        cmd: CommandId,
        protocol: &Protocol,
        cursor: [f64; 3],
        cplane: &CPlane,
    ) -> Option<Vec<Vec<[f64; 3]>>> {
        let (mut args, here) = (protocol.args.clone(), protocol.args.len());
        let hi = self.pyramid_height_step();
        let mut state = self.clone();
        if Some(here) == self.corner_step() && self.locked_radius.is_some() {
            state.corner = Some(cursor);
            args.push(Arg::Number(self.locked_radius.unwrap_or_default()));
        } else {
            args.push(Arg::Point(cursor));
        }
        // At a star's corner the second radius is not known yet: the automatic one.
        if Some(here) == self.corner_step() && self.form == Form::Star {
            let outer = state.corner_radius(&args, cplane)?.ok()?;
            let inner = pyramid_modes::automatic_inner(self.sides, outer).unwrap_or(outer / 2.0);
            args.push(Arg::Number(inner));
        }
        let flip = matches!(protocol.option_value("Flip"), Some(Value::Bool(true)));
        let base = state.base_of(&args, flip, cplane)?.ok()?;
        let closed = |mut v: Vec<[f64; 3]>| {
            v.extend(v.first().copied());
            v
        };
        if here < hi {
            return pos(base.radius).then(|| vec![closed(corners(&base, 1.0, 0.0))]);
        }
        let (base, h) = raised(base, args.get(hi), free_direction(protocol))?;
        let top = add_scaled(base.center, base.z, h);
        let bottom = corners(&base, 1.0, 0.0);
        let mut rows = vec![closed(bottom.clone())];
        if cmd == CommandId::TruncatedPyramid && here == hi {
            rows.push(vec![base.center, top]);
        } else if cmd == CommandId::TruncatedPyramid {
            let upper = corners(&base, text::dist(top, cursor) / base.radius, h);
            rows.push(closed(upper.clone()));
            rows.extend(bottom.iter().zip(&upper).map(|(a, b)| vec![*a, *b]));
        } else {
            rows.extend(bottom.iter().map(|a| vec![*a, top]));
        }
        Some(rows)
    }

    /// Torus's wireframe, drawn from the values its build would use.
    fn torus_preview(
        &self,
        protocol: &Protocol,
        cursor: [f64; 3],
        cplane: &CPlane,
    ) -> Option<Vec<Vec<[f64; 3]>>> {
        let (a, free) = (&protocol.args, free_direction(protocol));
        let (f, at, minor, stage) = if a.len() < self.base_steps() {
            let f = self.centre_frame(protocol, cplane)?;
            let f = tilted(f, Some(&Arg::Point(cursor)), free);
            (f, self.sized_cursor(f.center, cursor), 0.0, 1)
        } else {
            let mut f = self.base_frame(CommandId::Torus, protocol, cplane)?;
            if self.mode.is_none() {
                f = tilted(f, a.get(1), free);
            }
            let minor = if fixed_hole(protocol) {
                let outer = self.size.radius_from(from_axis(&f, cursor));
                if outer <= f.radius {
                    return Some(Vec::new());
                }
                let (major, minor) = ring_between(f.radius, outer);
                f.radius = major;
                minor
            } else {
                self.size.radius_from(from_ring(&f, cursor))
            };
            (f, cursor, minor, 3)
        };
        let data = [
            &f.center[..],
            &at,
            &f.xaxis,
            &f.yaxis,
            &f.zaxis,
            &[f.radius, minor],
        ]
        .concat();
        let rows = narwhal_pure_core::preview_compute_torus::compute_torus_rows(
            &data,
            PREVIEW_SEGMENTS,
            stage,
        );
        Some(rows.unwrap_or_default())
    }

    /// Tube's wireframe, drawn from the values its build would use.
    fn tube_preview(
        &self,
        protocol: &Protocol,
        cursor: [f64; 3],
        cplane: &CPlane,
    ) -> Option<Vec<Vec<[f64; 3]>>> {
        let (cmd, a) = (CommandId::Tube, &protocol.args);
        let second = self.base_steps();
        let (f, from, at, r2, stage) = if a.len() < second {
            let f = self.centre_frame(protocol, cplane)?;
            (f, f.center, self.sized_cursor(f.center, cursor), 0.0, 1)
        } else if a.len() == second {
            let f = self.base_frame(cmd, protocol, cplane)?;
            (f, f.center, self.sized_cursor(f.center, cursor), 0.0, 2)
        } else {
            let f = self.base_frame(cmd, protocol, cplane)?;
            let r2 = match a.get(second)? {
                Arg::Number(v) => *v,
                Arg::Point(p) => text::dist(f.center, *p),
                _ => return None,
            };
            let f = aimed(f, Some(&Arg::Point(cursor)), free_direction(protocol));
            // What the build makes of the cursor's distance, one way or both.
            let h = text::dist(f.center, cursor);
            let both = matches!(protocol.option_value("BothSides"), Some(Value::Bool(true)));
            let from = add_scaled(f.center, f.zaxis, if both { -h } else { 0.0 });
            let end = add_scaled(f.center, f.zaxis, h);
            (f, from, end, self.size.radius_from(r2), 3)
        };
        let data = [
            &from[..],
            &f.xaxis,
            &f.yaxis,
            &f.zaxis,
            &at,
            &[f.radius, r2],
        ]
        .concat();
        let rows =
            narwhal_pure_core::preview_compute_tube::tube_preview(&data, PREVIEW_SEGMENTS, stage);
        Some(rows.unwrap_or_default())
    }

    /// TruncatedCone's wireframe, drawn from the values its build would use. Before a
    /// construction mode's base is complete the host's rubber band shows.
    fn truncated_preview(
        &self,
        protocol: &Protocol,
        cursor: [f64; 3],
        cplane: &CPlane,
    ) -> Option<Vec<Vec<[f64; 3]>>> {
        let (cmd, a) = (CommandId::TruncatedCone, &protocol.args);
        let hi = self.height_step(cmd)?;
        let rows = |stage: u32,
                    f: narwhal_pure_core::primitive_modes::PrimitiveFrame,
                    at: [f64; 3],
                    h: f64| {
            let data = [
                &f.center[..],
                &at,
                &f.xaxis,
                &f.yaxis,
                &f.zaxis,
                &[f.radius, h],
            ]
            .concat();
            narwhal_pure_core::preview_compute_truncatedcone::compute(
                stage,
                &data,
                PREVIEW_SEGMENTS,
            )
            .unwrap_or_default()
        };
        if a.len() < hi {
            let base = self.centre_frame(protocol, cplane)?;
            return Some(rows(1, base, self.sized_cursor(base.center, cursor), 0.0));
        }
        let f = self.base_frame(cmd, protocol, cplane)?;
        let here = Arg::Point(cursor);
        let end = a.get(hi).unwrap_or(&here);
        let h = match end {
            Arg::Number(v) => *v,
            Arg::Point(p) => text::dist(f.center, *p),
            _ => return None,
        };
        let f = aimed(f, Some(end), free_direction(protocol));
        let top = add_scaled(f.center, f.zaxis, h);
        Some(if a.len() == hi {
            rows(2, f, top, 0.0)
        } else {
            rows(3, f, self.sized_cursor(top, cursor), h)
        })
    }

    /// The size mode of the base (or ring) size.
    fn base_size(&self) -> SizeMode {
        self.first_size.unwrap_or(self.size)
    }

    /// The step of the second size: Torus's tube, Tube's other wall, TruncatedCone's top.
    fn second_size_step(&self, cmd: CommandId) -> Option<usize> {
        match cmd {
            CommandId::Torus | CommandId::Tube => Some(self.base_steps()),
            CommandId::TruncatedCone => self.height_step(cmd).map(|i| i + 1),
            _ => None,
        }
    }

    /// A typed size under the current size mode.
    pub fn radius_from(&self, v: f64) -> f64 {
        self.size.radius_from(v)
    }

    /// The host's per-command sticky `(radius, height)` (MEASURED `_StickySizeMixin`).
    pub fn set_sticky(&mut self, values: [f64; 2]) {
        self.sticky = Some(values);
    }

    /// The `<default>` the current step shows and Enter accepts: only on the command's own
    /// size/height step, not while a size mode replaces the radius label.
    fn enter_default(&self, cmd: CommandId, step: usize) -> Option<f64> {
        let values = self.sticky.or(first_sticky(cmd))?;
        if Some(step) == self.height_step(cmd) {
            return Some(values[1]);
        }
        // MEASURED `_sticky_key`: the size step shows its default only as a DISTANCE step
        // still labelled "Radius" (Vertical's radius is a POINT step).
        (Some(step) == self.size_step(cmd)
            && self.size == SizeMode::Radius
            && self.mode != Some(Mode::Vertical))
        .then_some(values[0])
    }

    /// The step that takes the base size (MEASURED `_size_step_index`), if any.
    fn size_step(&self, cmd: CommandId) -> Option<usize> {
        if !sized(cmd) {
            return None;
        }
        match self.mode {
            None | Some(Mode::Vertical) => Some(1),
            Some(Mode::Orientation | Mode::AroundCurve) => Some(2),
            Some(
                Mode::TwoPoint
                | Mode::ThreePoint
                | Mode::FourPoint
                | Mode::FitPoints
                | Mode::Tangent,
            ) => None,
        }
    }

    /// MEASURED `_PrimitiveModesMixin.axis_constraint`: under a construction mode the
    /// height step rides the solved base frame's axis (Vertical, AroundCurve, 2Point...).
    pub fn mode_height_axis(
        &self,
        cmd: CommandId,
        protocol: &Protocol,
        cplane: &CPlane,
    ) -> Option<([f64; 3], [f64; 3])> {
        self.mode?;
        if free_direction(protocol) {
            return None;
        }
        if protocol.args.len() != self.height_step(cmd)? {
            return None;
        }
        let f = self.mode_frame(cmd, &protocol.args, cplane)?.ok()?;
        Some((f.center, f.zaxis))
    }

    /// Cone's height step (MEASURED `_height_step_index`); Tube's second wall comes first.
    fn height_step(&self, cmd: CommandId) -> Option<usize> {
        has_height(cmd).then(|| self.base_steps() + usize::from(cmd == CommandId::Tube))
    }

    /// How many steps give the base circle.
    fn base_steps(&self) -> usize {
        match self.mode {
            Some(Mode::ThreePoint | Mode::AroundCurve) => 3,
            Some(Mode::FitPoints | Mode::Tangent) => 1,
            _ => 2,
        }
    }

    /// The solved base frame of a construction mode (needs all its base points).
    fn mode_frame(
        &self,
        cmd: CommandId,
        a: &[Arg],
        cplane: &CPlane,
    ) -> Option<Result<narwhal_pure_core::primitive_modes::PrimitiveFrame, String>> {
        use narwhal_pure_core::primitive_modes as pm;
        let pt = |i: usize| match a.get(i) {
            Some(Arg::Point(p)) => Some(*p),
            _ => None,
        };
        let num = |i: usize| match a.get(i) {
            Some(Arg::Number(v)) => Some(*v),
            Some(Arg::Point(p)) => pt(0).map(|c| text::dist(c, *p)),
            _ => None,
        };
        Some(match self.mode? {
            Mode::TwoPoint => pm::solve_2point(pt(0)?, pt(1)?, cplane.x, cplane.y)
                .map_err(|rc| frame_error(rc, "the two ends of the diameter are the same point")),
            Mode::ThreePoint => pm::solve_3point(pt(0)?, pt(1)?, pt(2)?).map_err(|rc| {
                frame_error(
                    rc,
                    "the three points are in a line, so no circle passes through them",
                )
            }),
            // NEW: intersect the section circle's normal with the perpendicular
            // bisector plane of the first and fourth points.
            Mode::FourPoint => {
                let (a, b, c, d) = (pt(0)?, pt(1)?, pt(2)?, pt(3)?);
                pm::solve_3point(a, b, c)
                    .map_err(|rc| frame_error(rc, "the first three points must be non-collinear"))
                    .and_then(|mut f| {
                        let chord = sub(d, a);
                        let height = dot(chord, f.zaxis);
                        // OURS: reject ill-conditioned, nearly coplanar input.
                        if height.abs() <= 1e-12 * f.radius.max(text::dist(a, d)) {
                            return Err("4Point requires four non-coplanar points".into());
                        }
                        let offset =
                            dot(chord, sub(sub(d, f.center), sub(f.center, a))) / (2.0 * height);
                        f.center = std::array::from_fn(|i| f.center[i] + offset * f.zaxis[i]);
                        f.radius = f.radius.dhypot(offset);
                        if !f.radius.is_finite() || !f.center.iter().all(|v| v.is_finite()) {
                            return Err("4Point sphere is out of range".into());
                        }
                        Ok(f)
                    })
            }
            Mode::Vertical => {
                // MEASURED `_vertical_axis_frame`: the locked radius, else the pick's
                // distance (under the size mode when one is set).
                let (c, p) = (pt(0)?, pt(1)?);
                let r = match self.locked_radius {
                    Some(v) => self.base_size().radius_from(v),
                    None if self.base_size() != SizeMode::Radius => {
                        self.base_size().radius_from(text::dist(c, p))
                    }
                    None => text::dist(c, p),
                };
                if !(r.is_finite() && r > 1e-12) {
                    return Some(Err(format!(
                        "{}: pick away from the centre to set the radius",
                        name_of(cmd)
                    )));
                }
                Ok(pm::PrimitiveFrame {
                    center: c,
                    radius: r,
                    xaxis: cplane.x,
                    yaxis: cplane.y,
                    zaxis: cplane.z,
                })
            }
            Mode::AroundCurve => {
                let (p, t) = self.around?;
                let typed = match a.get(2)? {
                    Arg::Number(v) => *v,
                    Arg::Point(q) => text::dist(p, *q),
                    _ => return None,
                };
                if typed <= 0.0 {
                    return Some(Err("Radius must be positive".into()));
                }
                let r = self.base_size().radius_from(typed);
                pm::solve_around_curve(p, t, r, cplane.z)
                    .map_err(|rc| frame_error(rc, "curve tangent and radius must be non-zero"))
            }
            Mode::Tangent => Ok(self.tangent?),
            Mode::FitPoints => {
                let pts = self.fit.as_ref()?;
                if matches!(cmd, CommandId::Sphere | CommandId::MeshSphere) {
                    pm::solve_fit_sphere(pts).map_err(|rc| {
                        frame_error(
                            rc,
                            "FitPoints for Sphere requires at least 4 non-coplanar points",
                        )
                    })
                } else {
                    pm::solve_fit_circle(pts).map_err(|rc| {
                        frame_error(rc, "FitPoints requires at least 3 non-collinear points")
                    })
                }
            }
            Mode::Orientation => {
                let typed = num(2)?;
                if typed <= 0.0 {
                    return Some(Err("Radius must be positive".into()));
                }
                let r = self.size.radius_from(typed);
                pm::solve_orientation(pt(0)?, pt(1)?, r, cplane.x, cplane.y)
                    .map_err(|rc| frame_error(rc, "axis direction and radius must be non-zero"))
            }
        })
    }

    /// The prompt for the current step, with the size mode and Enter default applied.
    pub fn prompt(&self, cmd: CommandId, protocol: &Protocol) -> Option<String> {
        let i = protocol.step_index;
        let (label, _) = protocol.steps().get(i)?;
        let mut label = label.clone();
        if cmd == CommandId::Torus && fixed_hole(protocol) {
            if self.size_step(cmd) == Some(i) {
                label = "Inner radius:".into();
            } else if self.second_size_step(cmd) == Some(i) {
                label = "Outer radius:".into();
            }
        }
        if (self.size_step(cmd) == Some(i) || self.second_size_step(cmd) == Some(i))
            && self.size != SizeMode::Radius
        {
            // "Radius at base:", "Second radius:"
            let word = self.size.label();
            label = label
                .replace("Radius", word)
                .replace("radius", &word.to_lowercase());
        }
        if is_pyramid(cmd) {
            let which = if self.inscribed {
                "inscribed"
            } else {
                "circumscribed"
            };
            label = label.replace("inscribed", which);
        }
        if let Some(v) = self.enter_default(cmd, i) {
            let stem = label.trim_end_matches(':');
            label = format!("{stem} <{v:.3}>:");
        }
        Some(label)
    }

    /// NEW: VM option order follows the step, not the shared Sphere descriptor.
    pub(crate) fn shown_options(&self, cmd: CommandId, step: usize) -> Option<&'static [usize]> {
        match (cmd, self.mode, step) {
            (CommandId::Sphere | CommandId::MeshSphere, Some(Mode::FourPoint), _) => Some(&[]),
            (CommandId::Sphere, None, 0) => Some(&[5, 6, 8, 9, 7, 10]),
            (CommandId::Sphere, None, 1) if self.size == SizeMode::Radius => Some(&[0, 3, 1, 2]),
            // Reference help: MeshSphere's Style and its counts follow the sphere modes.
            (CommandId::MeshSphere, None, 0) => Some(&[5, 6, 8, 9, 7, 10, 11, 12, 13, 14]),
            (CommandId::MeshSphere, None, 1) if self.size == SizeMode::Radius => {
                Some(&[0, 3, 1, 2, 11, 12, 13, 14])
            }
            // MEASURED (reference): "Base of cylinder ( DirectionConstraint=Vertical  Solid=Yes
            // 2Point  3Point  Tangent  FitPoints )". Vertical/AroundCurve stay typeable; the
            // size modes belong to the radius step.
            (CommandId::Cylinder, None, 0) => Some(&[12, 10, 6, 7, 8, 9]),
            // OURS: as Polygon lists them, each where it works.
            (c, mode, _) if is_pyramid(c) => Some(match (self.form, mode) {
                (Form::Centre, None) if step == 0 => &[0, 1, 2, 3, 4, 5, 6, 7, 8],
                (Form::Centre, Some(Mode::Vertical)) if step == 0 => &[0, 1, 2, 3, 4, 7, 8],
                (Form::Centre, Some(_)) if step == 0 => &[0, 1, 2, 3, 4, 7],
                (Form::Centre, _) => &[0, 1, 2, 3, 4],
                (Form::Star, None) if step == 0 => &[0, 3, 4, 5, 6],
                (Form::Star, _) => &[0, 3, 4],
                (Form::Edge, None) if step == 0 => &[0, FLIP, 3, 4, 5],
                (Form::Edge, _) => &[0, FLIP, 3, 4],
            }),
            // OURS: MarkFoci shows where it works, in FromFoci.
            (CommandId::Ellipsoid, Some(_), _) => Some(&[]),
            (CommandId::Ellipsoid, None, _) if self.ellipsoid == Some(EllipsoidMode::FromFoci) => {
                Some(&[MARK_FOCI])
            }
            (CommandId::Ellipsoid, None, _) => Some(&[0, 1, 2, 3, 4]),
            _ => None,
        }
    }

    /// Ellipsoid's wireframe in `AroundCurve`: the axes a click at `cursor` gives.
    fn ellipsoid_around_preview(
        &self,
        args: &[Arg],
        cursor: [f64; 3],
    ) -> Option<Vec<Vec<[f64; 3]>>> {
        let mut args = args.to_vec();
        args.push(Arg::Point(cursor));
        // Nothing to draw yet: the host's rubber band.
        let e = crate::ellipsoid_around::axes(&args, self.around)?.ok()?;
        let end = |i: usize| add_scaled(e.center, e.frame[i], e.half[i]);
        if e.known == 1 {
            return Some(vec![vec![e.center, end(0)]]);
        }
        let (stage, last) = (e.known as u32, end(e.known - 1));
        let data = [&e.center[..], &end(0), &last, &e.frame[2], &[e.half[1]]].concat();
        let rows = narwhal_pure_core::preview_primitives::sample(5, &data, PREVIEW_SEGMENTS, stage);
        Some(rows.unwrap_or_default())
    }

    /// Tube WallThickness set at the second wall step: that wall is the first radius minus
    /// the thickness (help tube.htm: "the distance between the inside and outside of the
    /// tube"). `None` when it does not apply.
    fn tube_wall_thickness(
        &self,
        cmd: CommandId,
        protocol: &mut Protocol,
        ctx: &Context,
    ) -> Option<Step> {
        if cmd != CommandId::Tube
            || Some(protocol.step_index) != self.second_size_step(cmd)
            || protocol.pending_option().is_some()
        {
            return None;
        }
        let Some(&Value::Number(t)) = protocol.option_value("WallThickness") else {
            return None;
        };
        // The first wall is the base circle, from any construction mode.
        let r1 = self.base_frame(cmd, protocol, &ctx.cplane)?.radius;
        if !(t.is_finite() && t > 0.0 && t < r1) {
            return Some(Step::stay(Some(format!(
                "Tube: WallThickness must be positive and less than the first radius ({})",
                text::format_g(r1)
            ))));
        }
        // The step stores a radius or diameter as typed; `build` applies `radius_from`.
        let inner = r1 - t;
        let v = if self.size == SizeMode::Radius {
            inner
        } else {
            inner * 2.0
        };
        Some(protocol.advance_arg(Arg::Number(v)))
    }

    /// Feed one normalized input.
    pub fn feed(
        &mut self,
        cmd: CommandId,
        protocol: &mut Protocol,
        input: Input,
        ctx: &Context,
    ) -> Result<Step, Error> {
        let name = name_of(cmd);
        if input == Input::Cancel {
            return Ok(Step::finish(Some(format!("{name} cancelled"))));
        }
        let text = match input {
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Point(_) => None,
            Input::Enter => Some(""),
            Input::Text(t) | Input::TextWithCursor(t, _) => Some(strip(t)),
            Input::Cancel => Some(""),
        };
        // 1. NumSides sub-prompt: a whole number >= 3 (MEASURED `PyramidCmd.on_option_set`).
        if let Some(pending) = protocol.pending_option() {
            let Some(t) = text else {
                return Err(Error::Unsupported);
            };
            if is_pyramid(cmd) && pending == 0 && !t.is_empty() {
                return Ok(match protocol.coerce(0, t) {
                    Ok(Value::Number(v)) if v.is_finite() && v.fract() == 0.0 && v >= 3.0 => {
                        self.sides = v.min(10_000.0) as u32;
                        protocol.set_option_value_at(0, Value::Number(f64::from(self.sides)));
                        protocol.set_pending_option(None);
                        Step::stay(Some(format!("NumSides={}", self.sides)))
                    }
                    Ok(_) => Step::stay(Some(format!(
                        "{name}: NumSides must be a whole number >= 3"
                    ))),
                    Err(e) => Step::stay(Some(e)),
                });
            }
            // Only WallThickness itself answers the second wall.
            let wall = protocol.descriptor().options[pending].name == "WallThickness";
            let s = protocol.feed_text(t, ctx);
            return Ok(wall
                .then(|| self.tube_wall_thickness(cmd, protocol, ctx))
                .flatten()
                .unwrap_or(s));
        }
        let step = protocol.step_index;
        // 2. The implemented modes: size modes at the size step, Inscribed/Circumscribed.
        if let Some(t) = text.filter(|t| !t.is_empty()) {
            if let Some(mode) = protocol.peek_mode(t, ctx) {
                let mode = mode.to_owned();
                if cmd == CommandId::Cylinder
                    && !self.host_modes
                    && mode_named(cmd, &mode).is_some_and(|m| m != Mode::Tangent)
                {
                    return Err(Error::Unsupported);
                }
                // OURS: the app's own ProjectOsnap setting, without leaving the command.
                if mode == "ProjectOsnap" && self.host_modes {
                    self.osnap = true;
                    return Ok(Step::stay(None));
                }
                // Nobody could pick the curves without a host: refused by name below.
                // So are the modes that need the document, in the commands of #59.
                let needs_host = mode == "Tangent"
                    || ((two_sizes(cmd) || cmd == CommandId::Ellipsoid || is_pyramid(cmd))
                        && matches!(mode.as_str(), "AroundCurve" | "FitPoints"));
                let hosted = self.host_modes || !needs_host;
                if let Some(s) = hosted
                    .then(|| self.apply_mode(cmd, protocol, &mode, ctx))
                    .flatten()
                {
                    return Ok(s);
                }
            }
            // Only FromFoci has foci.
            if cmd == CommandId::Ellipsoid
                && self.ellipsoid != Some(EllipsoidMode::FromFoci)
                && matches!(protocol.match_option(t), OptionHit::Set(MARK_FOCI, _))
            {
                return Ok(Step::stay(Some(format!(
                    "{name}: MarkFoci is not implemented outside FromFoci -- choose FromFoci \
                     first"
                ))));
            }
            // Only a base drawn from its side has another side to flip to.
            if is_pyramid(cmd)
                && self.form != Form::Edge
                && matches!(protocol.match_option(t), OptionHit::Set(FLIP, _))
            {
                return Ok(Step::stay(Some(format!(
                    "{name}: Flip belongs to Edge -- choose Edge first"
                ))));
            }
            // Tube: `WallThickness=0.5` inline at the second wall answers that wall.
            if cmd == CommandId::Tube && Some(protocol.step_index) == self.second_size_step(cmd) {
                if let OptionHit::Set(i, Value::Number(_)) = protocol.match_option(t) {
                    if protocol.descriptor().options[i].name == "WallThickness" {
                        let s = protocol.feed_text(t, ctx);
                        return Ok(self.tube_wall_thickness(cmd, protocol, ctx).unwrap_or(s));
                    }
                }
            }
            // Pyramid: `NumSides=7` inline must still validate.
            if is_pyramid(cmd) {
                if let OptionHit::Set(0, Value::Number(v)) = protocol.match_option(t) {
                    if !(v.is_finite() && v.fract() == 0.0 && v >= 3.0) {
                        return Ok(Step::stay(Some(format!(
                            "{name}: NumSides must be a whole number >= 3"
                        ))));
                    }
                    self.sides = v.min(10_000.0) as u32;
                }
            }
        }
        // Cone Vertical's radius prompt: a number LOCKS the radius (MEASURED `_feed`);
        // Enter stays; the next pick sets the base.
        if self.mode == Some(Mode::Vertical) && step == 1 && !is_pyramid(cmd) {
            if let Some(t) = text {
                if t.is_empty() {
                    return Ok(Step::stay(None));
                }
                if let Ok(v) = text::parse_number(t, ctx.model_unit) {
                    if !(v.is_finite() && v > 0.0) {
                        return Ok(Step::stay(Some("Radius must be positive".into())));
                    }
                    self.locked_radius = Some(v);
                    return Ok(Step::stay(None));
                }
            }
        }
        // 3. Pyramid corner prompt: a typed number LOCKS the radius (MEASURED P02).
        if is_pyramid(cmd) && Some(step) == self.corner_step() {
            match (input, text) {
                (Input::Point(p), _) if self.locked_radius.is_some() => {
                    self.corner = Some(p);
                    let r = self.locked_radius.unwrap_or_default();
                    return Ok(protocol.advance_arg(Arg::Number(r)));
                }
                (_, Some("")) if self.locked_radius.is_some() => {
                    self.corner = None;
                    let r = self.locked_radius.unwrap_or_default();
                    return Ok(protocol.advance_arg(Arg::Number(r)));
                }
                (_, Some(t)) if !t.is_empty() => {
                    if let Ok(v) = text::parse_number(t, ctx.model_unit) {
                        if !(v > 0.0 && v.is_finite()) {
                            return Ok(Step::stay(Some(format!(
                                "{name}: the radius must be positive"
                            ))));
                        }
                        self.locked_radius = Some(v);
                        return Ok(Step::stay(None));
                    }
                }
                _ => {}
            }
        }
        // Star's second radius: Enter takes Polygon's automatic one.
        if is_pyramid(cmd) && Some(step) == self.star_step() && text == Some("") {
            if let Some(Ok(outer)) = self.corner_radius(&protocol.args, &ctx.cplane) {
                return Ok(match pyramid_modes::automatic_inner(self.sides, outer) {
                    Some(v) => protocol.advance_arg(Arg::Number(v)),
                    None => Step::stay(Some(format!(
                        "{name}: a star with fewer than 5 points has no automatic second radius"
                    ))),
                });
            }
        }
        // 4. Enter accepts a step's `<default>`.
        if text == Some("") {
            if let Some(v) = self.enter_default(cmd, step) {
                return Ok(protocol.advance_arg(Arg::Number(v)));
            }
        }
        let s = match (input, text) {
            (Input::Point(p), _) => protocol.feed_point(p).ok_or(Error::Unsupported)?,
            (_, Some(t)) => protocol.feed_text(t, ctx),
            _ => return Err(Error::Unsupported),
        };
        let mut s = s;
        if protocol.step_index != step {
            if two_sizes(cmd) && Some(step) == self.size_step(cmd) {
                self.first_size = Some(self.size);
            }
            match (self.mode, step) {
                // The object step answered: the host's document data comes next.
                (Some(Mode::AroundCurve | Mode::FitPoints), 0) => {
                    self.waiting = true;
                    s = Step::stay(s.message);
                }
                // MEASURED `_resolve_curve_point_and_tangent`: the pick projects onto the
                // curve; that point and the tangent there place the base.
                (Some(Mode::AroundCurve), 1) => {
                    let Some(Arg::Point(pick)) = protocol.args.get(1).cloned() else {
                        return Ok(s);
                    };
                    let curve = object_names(protocol.args.first())
                        .first()
                        .cloned()
                        .unwrap_or_default();
                    match self.curve.as_ref().and_then(|c| c.as_ref()) {
                        None => {
                            return Ok(Step::finish(Some(format!(
                                "{name}: '{curve}' is not a curve"
                            ))))
                        }
                        Some(t) => match t.evaluate_nearest(pick) {
                            Ok(crate::curvature::CurvatureSample::Curve { eval, .. }) => {
                                self.around = Some((eval.point, eval.tangent));
                            }
                            _ => {
                                return Ok(Step::finish(Some(format!(
                                    "{name}: '{curve}' is not a curve"
                                ))))
                            }
                        },
                    }
                }
                _ => {}
            }
        }
        // OURS: a pick that gives Ellipsoid AroundCurve no axis ends it at once.
        if cmd == CommandId::Ellipsoid && self.mode.is_some() && protocol.step_index != step {
            if let Some(Err(e)) = crate::ellipsoid_around::axes(&protocol.args, self.around) {
                return Ok(Step::finish(Some(format!("{name}: {e}"))));
            }
        }
        // OURS: the new bases say so at once when their picks give none.
        if is_pyramid(cmd)
            && protocol.step_index != step
            && (self.mode.is_some() || self.form != Form::Centre)
        {
            if let Some(Err(e)) = self.pyramid_base(protocol, &ctx.cplane) {
                return Ok(Step::finish(Some(format!("{name}: {e}"))));
            }
        }
        // MEASURED `_cache_base_frame_if_ready`: a degenerate base ends the command as
        // soon as the height step is reached.
        if self.mode.is_some()
            && protocol.step_index != step
            && !matches!(
                cmd,
                CommandId::Sphere | CommandId::MeshSphere | CommandId::Ellipsoid
            )
            && !is_pyramid(cmd)
            && protocol.step_index == self.base_steps()
        {
            if let Some(Err(e)) = self.mode_frame(cmd, &protocol.args, &ctx.cplane) {
                return Ok(Step::finish(Some(format!("{name}: {e}"))));
            }
        }
        Ok(s)
    }

    fn apply_mode(
        &mut self,
        cmd: CommandId,
        protocol: &mut Protocol,
        mode: &str,
        ctx: &Context,
    ) -> Option<Step> {
        let name = name_of(cmd);
        if SIZE_MODES.contains(&mode) && sized(cmd) {
            // MEASURED `_PrimitiveModesMixin.on_mode` before `SizeStepMixin.on_mode`.
            let kind = match cmd {
                CommandId::Sphere | CommandId::MeshSphere => "sphere",
                CommandId::TruncatedCone => "truncated cone",
                CommandId::Torus => "torus",
                CommandId::Tube => "tube",
                _ => "cone",
            };
            if cmd == CommandId::Tube && Some(protocol.step_index) == self.height_step(cmd) {
                return Some(Step::stay(Some(format!(
                    "{name}: {mode} is chosen before the second radius is committed"
                ))));
            }
            // Past the base there is still the second size to take.
            let second = two_sizes(cmd) && protocol.step_index >= self.base_steps();
            match self.mode.filter(|_| !second) {
                Some(m @ (Mode::TwoPoint | Mode::ThreePoint | Mode::FourPoint | Mode::Tangent)) => {
                    return Some(Step::stay(Some(format!(
                        "{name}: {mode} sets the size of a centre-and-radius {kind}; in {} \
                         mode the points fix the size",
                        mode_label(m)
                    ))));
                }
                Some(Mode::Vertical) if protocol.step_index > 1 => {
                    return Some(Step::stay(Some(format!(
                        "{name}: {mode} is chosen before the radius is committed"
                    ))));
                }
                _ => {}
            }
            self.size = match mode {
                "Diameter" => SizeMode::Diameter,
                "Circumference" => SizeMode::Circumference,
                "Area" => SizeMode::Area,
                _ => SizeMode::Radius,
            };
            protocol.set_descriptor(descriptor_for(cmd, self.size == SizeMode::Diameter));
            let m = mode.to_lowercase();
            return Some(Step::stay(Some(format!(
                "{name}: size mode is now {m} -- type a {m} value at the next prompt."
            ))));
        }
        if is_pyramid(cmd) && matches!(mode, "Star" | "Edge" | "Vertical" | "AroundCurve") {
            return Some(self.pyramid_mode(cmd, protocol, mode, ctx));
        }
        if cmd == CommandId::Ellipsoid
            && (!protocol.args.is_empty() || self.ellipsoid.is_some() || self.mode.is_some())
        {
            return Some(Step::stay(Some(format!(
                "{name}: {mode} is chosen before the first point"
            ))));
        }
        if let (CommandId::Ellipsoid, Some(m)) = (cmd, ellipsoid_mode_named(mode)) {
            self.ellipsoid = Some(m);
            let (p, d) = (StepKind::Point, StepKind::DistanceOrPoint);
            let steps: [(&str, StepKind); 4] = match m {
                EllipsoidMode::Diameter => [
                    ("Start of first axis:", p),
                    ("End of first axis:", p),
                    ("End of second axis:", d),
                    ("End of third axis:", d),
                ],
                EllipsoidMode::Corner => [
                    ("First corner:", p),
                    ("Other corner:", p),
                    ("End of third axis:", d),
                    ("", p),
                ],
                EllipsoidMode::FromFoci => [
                    ("First focus:", p),
                    ("Second focus:", p),
                    ("Point on ellipse:", p),
                    ("End of third axis:", d),
                ],
                EllipsoidMode::Vertical => [
                    ("Ellipsoid center:", p),
                    ("End of first axis:", p),
                    ("End of second axis:", d),
                    ("End of third axis:", d),
                ],
            };
            protocol.set_steps(
                steps
                    .iter()
                    .filter(|(l, _)| !l.is_empty())
                    .map(|(l, k)| ((*l).to_owned(), *k))
                    .collect(),
            );
            return Some(Step::stay(Some(format!("{name}: {mode} mode"))));
        }
        if let Some(m) = mode_named(cmd, mode) {
            if !protocol.args.is_empty() || self.mode.is_some() {
                return Some(Step::stay(Some(format!(
                    "{name}: {mode} is chosen before the first point"
                ))));
            }
            self.mode = Some(m);
            self.locked_radius = None;
            let p = StepKind::Point;
            let d = StepKind::DistanceOrPoint;
            let noun = match cmd {
                CommandId::Sphere | CommandId::MeshSphere => "sphere",
                CommandId::Cone => "cone",
                CommandId::TruncatedCone => "truncated cone",
                CommandId::Torus => "torus",
                CommandId::Tube => "tube",
                _ => "cylinder",
            };
            let centred = matches!(
                cmd,
                CommandId::Sphere | CommandId::MeshSphere | CommandId::Torus
            );
            let at = if centred { "Center" } else { "Base" };
            let base = format!("{at} of {noun}:");
            let radius = if cmd == CommandId::TruncatedCone {
                "Radius at base:"
            } else {
                "Radius:"
            };
            let on_curve = format!("{at} of {noun} on curve:");
            let mut steps: Vec<(String, StepKind)> = match m {
                Mode::TwoPoint => vec![
                    ("Start of diameter:".into(), p),
                    ("End of diameter:".into(), p),
                ],
                Mode::ThreePoint => vec![
                    ("First point:".into(), p),
                    ("Second point:".into(), p),
                    ("Third point:".into(), p),
                ],
                Mode::FourPoint => vec![
                    ("First point:".into(), p),
                    ("Second point:".into(), p),
                    ("Third point ( Radius ):".into(), p),
                    ("Fourth point ( Radius ):".into(), p),
                ],
                Mode::Vertical => vec![(base, p), (radius.into(), p)],
                Mode::Orientation => vec![
                    ("Center of sphere:".into(), p),
                    ("End of axis:".into(), p),
                    ("Radius:".into(), d),
                ],
                _ if cmd == CommandId::Ellipsoid => crate::ellipsoid_around::steps(),
                Mode::AroundCurve => vec![
                    ("Select curve:".into(), StepKind::Objects),
                    (on_curve, p),
                    (radius.into(), d),
                ],
                Mode::FitPoints => {
                    vec![("Select points to fit:".into(), StepKind::ObjectsMulti)]
                }
                // The host asks for the curves with its own prompts.
                Mode::Tangent => vec![("Tangent curves:".into(), StepKind::Objects)],
            };
            if cmd == CommandId::TruncatedCone {
                steps.push((format!("Top of {noun}:"), d));
                steps.push(("Radius at top:".into(), d));
            } else if cmd == CommandId::Torus {
                steps.push(("Second radius:".into(), d));
            } else {
                if cmd == CommandId::Tube {
                    steps.push((radius.into(), d));
                }
                if has_height(cmd) {
                    steps.push((format!("End of {noun}:"), d));
                }
            }
            protocol.set_steps(steps);
            self.waiting = m == Mode::Tangent;
            // MEASURED `_take_objects_selection`: a preselection answers the object step.
            if matches!(m, Mode::AroundCurve | Mode::FitPoints) && !ctx.selection.is_empty() {
                protocol.advance_arg(if m == Mode::AroundCurve {
                    Arg::Text(ctx.selection[0].clone())
                } else {
                    Arg::Names(ctx.selection.to_vec())
                });
                self.waiting = true;
            }
            return Some(Step::stay(Some(format!("{name}: {mode} mode"))));
        }
        if is_pyramid(cmd) && (mode == "Inscribed" || mode == "Circumscribed") {
            if self.form != Form::Centre {
                return Some(Step::stay(Some(format!(
                    "{name}: {mode} is for a base from its centre and a corner, not for {}",
                    if self.form == Form::Star {
                        "Star"
                    } else {
                        "Edge"
                    }
                ))));
            }
            self.inscribed = mode == "Inscribed";
            return Some(Step::stay(Some(format!("{name}: {mode}"))));
        }
        None
    }

    /// Build the exact request; an `Err` ends the command with that message.
    pub fn build(
        &self,
        cmd: CommandId,
        protocol: &Protocol,
        cplane: &CPlane,
    ) -> Result<PrimitiveRequest, String> {
        let name = name_of(cmd);
        let a = &protocol.args;
        if let (CommandId::Ellipsoid, Some(m)) = (cmd, self.ellipsoid) {
            let marked = matches!(protocol.option_value("MarkFoci"), Some(Value::Bool(true)));
            let foci = match (a.first(), a.get(1)) {
                (Some(Arg::Point(f1)), Some(Arg::Point(f2)))
                    if marked && m == EllipsoidMode::FromFoci =>
                {
                    Some(Box::new([*f1, *f2]))
                }
                _ => None,
            };
            let made = ellipsoid_mode_request(m, a, cplane)?;
            return Ok(PrimitiveRequest { foci, ..made });
        }
        if cmd == CommandId::Ellipsoid && self.mode.is_some() {
            let e = match crate::ellipsoid_around::axes(a, self.around) {
                Some(Ok(e)) if e.known == 3 => e,
                Some(Err(e)) => return Err(format!("{name}: {e}")),
                _ => return Err(format!("{name}: missing a point")),
            };
            let ([x, y, z], [a, b, c]) = (e.frame, e.half);
            if !(pos(b) && pos(c)) {
                return Err(format!(
                    "{name}: every half-axis must be positive (got {}, {}, {})",
                    text::format_g(a),
                    text::format_g(b),
                    text::format_g(c)
                ));
            }
            return Ok(PrimitiveRequest {
                command: cmd,
                center: e.center,
                x,
                y,
                z,
                shape: Shape::Ellipsoid { a, b, c },
                sticky: None,
                foci: None,
            });
        }
        let c = match a.first() {
            Some(Arg::Point(c)) => *c,
            _ if self.mode.is_some() => [0.0; 3],
            _ => return Err(format!("{name}: missing the centre point")),
        };
        let (x, y, z) = (cplane.x, cplane.y, cplane.z);
        // A step's value: a typed number, or a picked point's distance from `from`.
        let val = |i: usize, from: [f64; 3]| -> Result<f64, String> {
            match a.get(i) {
                Some(Arg::Number(v)) => Ok(*v),
                Some(Arg::Point(p)) => Ok(text::dist(from, *p)),
                _ => Err(format!("{name}: missing a value")),
            }
        };
        // MEASURED `execute`: `radius_from(typed, size_mode)` -- a picked distance too.
        let size =
            |i: usize| -> Result<f64, String> { Ok(self.base_size().radius_from(val(i, c)?)) };
        // MEASURED (Python DISTANCE step): a typed height is the number as typed (its sign
        // kept), a picked one the distance from the base point (never negative).
        let height = |i: usize| -> Result<f64, String> {
            match a.get(i) {
                Some(Arg::Number(v)) => Ok(*v),
                Some(Arg::Point(p)) => Ok(text::dist(c, *p)),
                _ => Err(format!("{name}: missing the height")),
            }
        };
        let solid = !matches!(protocol.option_value("Solid"), Some(Value::Bool(false)));
        // Cylinder and Tube BothSides: the base moves down the axis by `h` and the height
        // doubles, so one exact solid spans `-h..h` about the picked base.
        let both = matches!(cmd, CommandId::Cylinder | CommandId::Tube)
            && matches!(protocol.option_value("BothSides"), Some(Value::Bool(true)));
        let span = |center: [f64; 3], axis: [f64; 3], h: f64| -> ([f64; 3], f64) {
            if both {
                ([0, 1, 2].map(|i| center[i] - axis[i] * h), 2.0 * h)
            } else {
                (center, h)
            }
        };
        let finite = |v: &[f64]| v.iter().all(|t| t.is_finite());
        let req = |center, x, y, z, shape| PrimitiveRequest {
            command: cmd,
            center,
            x,
            y,
            z,
            shape,
            sticky: None,
            foci: None,
        };
        // TruncatedCone on any base frame: its top lies along `f.zaxis`, or at the picked
        // end with `DirectionConstraint=None`.
        let truncated = |f: narwhal_pure_core::primitive_modes::PrimitiveFrame, hi: usize| {
            let h = match a.get(hi) {
                Some(Arg::Number(v)) => *v,
                Some(Arg::Point(p)) => text::dist(f.center, *p),
                _ => return Err(format!("{name}: missing the height")),
            };
            let f = aimed(f, a.get(hi), free_direction(protocol));
            let top = add_scaled(f.center, f.zaxis, h);
            let (r1, r2) = (f.radius, self.size.radius_from(val(hi + 1, top)?));
            // MEASURED: the shared `truncated_cone` recipe's refusal.
            if !(pos(r1) && pos(r2) && pos(h)) || (r1 - r2).abs() <= 1e-12 {
                return Err(format!(
                    "TruncatedCone: a truncated cone needs two DIFFERENT positive radii and \
                     a positive height (got {}, {}, {})",
                    text::format_g(r1),
                    text::format_g(r2),
                    text::format_g(h)
                ));
            }
            let shape = Shape::TruncatedCone {
                radius: r1,
                top: r2,
                height: h,
                solid,
            };
            Ok(req(f.center, f.xaxis, f.yaxis, f.zaxis, shape))
        };
        // Torus with the base circle `f` as the middle line of its ring.
        let torus = |f: narwhal_pure_core::primitive_modes::PrimitiveFrame, i: usize| {
            let major = f.radius;
            let fixed = fixed_hole(protocol);
            let minor = match a.get(i) {
                Some(Arg::Number(v)) => *v,
                Some(Arg::Point(p)) if fixed => from_axis(&f, *p),
                // MEASURED `TorusCmd._parse_distance`: a picked second radius is
                // measured from the base circle.
                Some(Arg::Point(p)) => from_ring(&f, *p),
                _ => return Err(format!("{name}: missing the second radius")),
            };
            let minor = self.size.radius_from(minor);
            let (major, minor) = if fixed {
                if !(pos(major) && minor > major) {
                    return Err(format!(
                        "Torus: the outer radius must be larger than the inner radius (got \
                         inner {}, outer {})",
                        text::format_g(major),
                        text::format_g(minor)
                    ));
                }
                ring_between(major, minor)
            } else {
                (major, minor)
            };
            // MEASURED: the shared `torus` recipe's refusal.
            if !(pos(major) && pos(minor)) || minor >= major {
                return Err(format!(
                    "Torus: a torus needs 0 < minor radius < major radius (got major {}, \
                     minor {}); a spindle or horn torus intersects itself",
                    text::format_g(major),
                    text::format_g(minor)
                ));
            }
            let shape = Shape::Torus { major, minor };
            Ok(req(f.center, f.xaxis, f.yaxis, f.zaxis, shape))
        };
        // Tube with the base circle `f` as its first wall.
        let tube = |f: narwhal_pure_core::primitive_modes::PrimitiveFrame, i: usize| {
            let (r1, r2) = (f.radius, self.size.radius_from(val(i, f.center)?));
            let h = match a.get(i + 1) {
                Some(Arg::Number(v)) => *v,
                Some(Arg::Point(p)) => text::dist(f.center, *p),
                _ => return Err(format!("{name}: missing the height")),
            };
            // MEASURED `TubeCmd._make`: equal radii end the command; anything else the
            // shared `tube` recipe refuses with this text.
            if r1 == r2 {
                return Err(
                    "Tube: the two walls have the same radius -- a tube needs a wall".into(),
                );
            }
            let (outer, inner) = (r1.max(r2), r1.min(r2));
            if !(pos(inner) && pos(h)) {
                return Err(format!(
                    "Tube: a tube needs 0 < inner radius < outer radius and a positive \
                     height (got outer {}, inner {}, height {})",
                    text::format_g(outer),
                    text::format_g(inner),
                    text::format_g(h)
                ));
            }
            let f = aimed(f, a.get(i + 1), free_direction(protocol));
            let (base, height) = span(f.center, f.zaxis, h);
            let shape = Shape::Tube {
                outer,
                inner,
                height,
            };
            Ok(req(base, f.xaxis, f.yaxis, f.zaxis, shape))
        };
        // The base on the construction plane.
        let plain = |radius: f64| narwhal_pure_core::primitive_modes::PrimitiveFrame {
            center: c,
            radius,
            xaxis: cplane.x,
            yaxis: cplane.y,
            zaxis: cplane.z,
        };
        if self.mode.is_some() && !is_pyramid(cmd) {
            let f = match self.mode_frame(cmd, a, cplane) {
                Some(Ok(f)) => f,
                Some(Err(e)) if e.starts_with("Radius") => return Err(e),
                Some(Err(e)) => return Err(format!("{name}: {e}")),
                None => return Err(format!("{name}: missing a point")),
            };
            match cmd {
                CommandId::TruncatedCone => return truncated(f, self.base_steps()),
                CommandId::Torus => return torus(f, self.base_steps()),
                CommandId::Tube => return tube(f, self.base_steps()),
                _ => {}
            }
            return Ok(
                if matches!(cmd, CommandId::Sphere | CommandId::MeshSphere) {
                    // MEASURED `SphereCmd.execute`: Orientation, AroundCurve and 3Point keep the
                    // solved frame; 2Point and FitPoints are placed by their centre alone.
                    let (fx, fy, fz) =
                        if matches!(self.mode, Some(Mode::TwoPoint | Mode::FitPoints)) {
                            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
                        } else {
                            (f.xaxis, f.yaxis, f.zaxis)
                        };
                    req(
                        f.center,
                        fx,
                        fy,
                        fz,
                        Shape::Sphere {
                            radius: f.radius,
                            surface: self.mode == Some(Mode::FourPoint),
                        },
                    )
                } else {
                    let hi = self.height_step(cmd).unwrap_or(2);
                    let h = match a.get(hi) {
                        Some(Arg::Number(v)) => *v,
                        Some(Arg::Point(p)) => text::dist(f.center, *p),
                        _ => return Err(format!("{name}: missing the height")),
                    };
                    if h <= 0.0 {
                        return Err("Radius and height must be positive".into());
                    }
                    let f = aimed(f, a.get(hi), free_direction(protocol));
                    if cmd == CommandId::Cylinder {
                        let (base, height) = span(f.center, f.zaxis, h);
                        let shape = Shape::Cylinder {
                            radius: f.radius,
                            height,
                            solid,
                        };
                        req(base, f.xaxis, f.yaxis, f.zaxis, shape)
                    } else {
                        let shape = Shape::Cone {
                            radius: f.radius,
                            height: h,
                            solid,
                        };
                        req(f.center, f.xaxis, f.yaxis, f.zaxis, shape)
                    }
                },
            );
        }
        // DirectionConstraint=None: the base turns to face the picked end.
        let (x, y, z) = if has_height(cmd) && !two_sizes(cmd) && free_direction(protocol) {
            let base = narwhal_pure_core::primitive_modes::PrimitiveFrame {
                center: c,
                radius: 0.0,
                xaxis: x,
                yaxis: y,
                zaxis: z,
            };
            let f = aimed(base, a.get(2), true);
            (f.xaxis, f.yaxis, f.zaxis)
        } else {
            (x, y, z)
        };
        let r = match cmd {
            CommandId::Sphere | CommandId::MeshSphere => {
                let r = size(1)?;
                if !pos(r) {
                    return Err("Radius must be positive".into());
                }
                PrimitiveRequest {
                    sticky: Some([r, 0.0]),
                    ..req(
                        c,
                        x,
                        y,
                        z,
                        Shape::Sphere {
                            radius: r,
                            surface: false,
                        },
                    )
                }
            }
            // MEASURED `CylinderCmd.execute` (and the native cylinder before it):
            // `typed <= 0 or h <= 0` ends with "Radius and height must be positive".
            CommandId::Cylinder => {
                let (r, h) = (size(1)?, height(2)?);
                if !pos(r) || !pos(h) {
                    return Err("Radius and height must be positive".into());
                }
                let (base, height) = span(c, z, h);
                PrimitiveRequest {
                    sticky: Some([r, h]),
                    ..req(
                        base,
                        x,
                        y,
                        z,
                        Shape::Cylinder {
                            radius: r,
                            height,
                            solid,
                        },
                    )
                }
            }
            CommandId::Cone => {
                let (r, h) = (size(1)?, height(2)?);
                // MEASURED `ConeCmd.execute`: `typed <= 0 or h <= 0` ends the command.
                if !pos(r) || !pos(h) {
                    return Err("Radius and height must be positive".into());
                }
                PrimitiveRequest {
                    sticky: Some([r, h]),
                    ..req(
                        c,
                        x,
                        y,
                        z,
                        Shape::Cone {
                            radius: r,
                            height: h,
                            solid,
                        },
                    )
                }
            }
            CommandId::Torus => {
                let free = free_direction(protocol);
                torus(tilted(plain(size(1)?), a.get(1), free), 2)?
            }
            CommandId::Ellipsoid => {
                let Some(Arg::Point(e1)) = a.get(1) else {
                    return Err("Ellipsoid: missing the first axis".into());
                };
                let v = sub(*e1, c);
                let v = add_scaled(v, z, -dot(v, z));
                let la = dot(v, v).sqrt();
                if !pos(la) {
                    return Err(
                        "Ellipsoid: the first axis has no length in the construction plane".into(),
                    );
                }
                let ex = [v[0] / la, v[1] / la, v[2] / la];
                let ey = cross(z, ex);
                let (lb, lc) = (val(2, c)?, val(3, c)?);
                if !(pos(lb) && pos(lc)) {
                    return Err(format!(
                        "Ellipsoid: every half-axis must be positive (got {}, {}, {})",
                        text::format_g(la),
                        text::format_g(lb),
                        text::format_g(lc)
                    ));
                }
                req(
                    c,
                    ex,
                    ey,
                    z,
                    Shape::Ellipsoid {
                        a: la,
                        b: lb,
                        c: lc,
                    },
                )
            }
            CommandId::TruncatedCone => truncated(plain(size(1)?), 2)?,
            CommandId::Tube => tube(plain(size(1)?), 2)?,
            _ => {
                let truncated = cmd == CommandId::TruncatedPyramid;
                let base = match self.pyramid_base(protocol, cplane) {
                    Some(Ok(b)) => b,
                    Some(Err(e)) => return Err(format!("{name}: {e}")),
                    None => return Err(format!("{name}: missing the corner")),
                };
                let hi = self.pyramid_height_step();
                let Some((base, h)) = raised(base, a.get(hi), free_direction(protocol)) else {
                    return Err(format!("{name}: missing the height"));
                };
                if !pos(base.radius) || h == 0.0 {
                    return Err(format!(
                        "{name} needs a positive radius and a non-zero height"
                    ));
                }
                let n = base.ring.len() as u32;
                let top_center = add_scaled(base.center, base.z, h);
                let mut verts = corners(&base, 1.0, 0.0);
                let up_ = h > 0.0;
                let bottom: Vec<u32> = if up_ {
                    (1..=n).rev().collect()
                } else {
                    (1..=n).collect()
                };
                let mut faces = Vec::new();
                if truncated {
                    let r2 = val(hi + 1, top_center)?;
                    if r2 == 0.0 {
                        return Err("TruncatedPyramid: top radius must be positive; use \
                                    Pyramid for a pointed apex"
                            .into());
                    }
                    if !pos(r2) {
                        return Err("TruncatedPyramid: top radius must be positive".into());
                    }
                    verts.extend(corners(&base, r2 / base.radius, h));
                    let top: Vec<u32> = if up_ {
                        (n + 1..=2 * n).collect()
                    } else {
                        (n + 1..=2 * n).rev().collect()
                    };
                    if solid {
                        faces.push(bottom);
                        faces.push(top);
                    }
                    for i in 0..n {
                        let (a0, a1) = (i + 1, (i + 1) % n + 1);
                        faces.push(if up_ {
                            vec![a0, a1, n + a1, n + a0]
                        } else {
                            vec![a1, a0, n + a0, n + a1]
                        });
                    }
                } else {
                    verts.push(top_center);
                    let apex = n + 1;
                    if solid {
                        faces.push(bottom);
                    }
                    for i in 0..n {
                        let (a0, a1) = (i + 1, (i + 1) % n + 1);
                        faces.push(if up_ {
                            vec![a0, a1, apex]
                        } else {
                            vec![a1, a0, apex]
                        });
                    }
                }
                if !verts.iter().all(|v| finite(v)) {
                    return Err(format!("{name}: the result is not finite"));
                }
                let shape = Shape::Polyhedron {
                    vertices: verts,
                    faces,
                    open: !solid,
                };
                req(base.center, base.x, base.y, base.z, shape)
            }
        };
        let frame_ok = [r.center, r.x, r.y, r.z].iter().all(|v| finite(v));
        let shape_ok = finite(&r.points().concat());
        if !frame_ok || !shape_ok {
            return Err(format!("{name}: the result is not finite"));
        }
        Ok(r)
    }
}

/// MEASURED `preview.CIRCLE_SEGMENTS`.
pub const PREVIEW_SEGMENTS: usize = 64;

impl PrimState {
    /// The display-only wireframe the Python command draws with the cursor at `cursor`
    /// (MEASURED `preview.preview_<cmd>` -> the same pure_core packets). `None`: the
    /// command has no dedicated preview (the host draws its rubber band).
    pub fn preview(
        &self,
        cmd: CommandId,
        protocol: &Protocol,
        cursor: [f64; 3],
        cplane: &CPlane,
    ) -> Option<Vec<Vec<[f64; 3]>>> {
        use narwhal_pure_core::{
            preview_compute_cone as cone, preview_compute_pyramid as pyr,
            preview_compute_sphere as sph, preview_primitives as prim,
        };
        let a = &protocol.args;
        let n = PREVIEW_SEGMENTS;
        let (x, y, z) = (cplane.x, cplane.y, cplane.z);
        if let Some(f) = (cmd == CommandId::Cone)
            .then(|| self.preview_base(cmd, protocol, cursor, cplane))
            .flatten()
        {
            let data = [
                &f.center[..],
                &f.xaxis,
                &f.yaxis,
                &f.zaxis,
                &cursor,
                &[f.radius],
            ]
            .concat();
            return Some(cone::compute_cone(&data, n, 2, 1).unwrap_or_default());
        }
        match cmd {
            CommandId::TruncatedCone => return self.truncated_preview(protocol, cursor, cplane),
            CommandId::Torus => return self.torus_preview(protocol, cursor, cplane),
            CommandId::Tube => return self.tube_preview(protocol, cursor, cplane),
            CommandId::Pyramid
                if self.mode.is_some() || self.form != Form::Centre || free_direction(protocol) =>
            {
                return self.pyramid_preview(cmd, protocol, cursor, cplane)
            }
            CommandId::TruncatedPyramid => {
                return self.pyramid_preview(cmd, protocol, cursor, cplane)
            }
            _ => {}
        }
        let c = a.iter().find_map(|v| match v {
            Arg::Point(p) => Some(*p),
            _ => None,
        })?;
        // Python's args hold a DISTANCE step's value as a float.
        let num = |i: usize| match a.get(i) {
            Some(Arg::Number(v)) => Some(*v),
            Some(Arg::Point(p)) => Some(text::dist(c, *p)),
            _ => None,
        };
        let is_num = |i: usize| matches!(a.get(i), Some(Arg::Number(_)));
        let cat = |parts: &[&[f64]]| parts.concat();
        let stage = a.len().min(3) as u32;
        let rows = match cmd {
            CommandId::Sphere | CommandId::MeshSphere => {
                let r = if a.len() >= 2 && is_num(1) {
                    num(1)?
                } else {
                    0.0
                };
                let data = cat(&[&c, &cursor, &x, &y, &z, &[r]]);
                sph::compute_sphere_preview(&data, n, u32::from(r != 0.0 && is_num(1)))
            }
            CommandId::Cone => {
                // A PICKED base radius stays fixed at the height step (Python's DISTANCE
                // step holds it as a float): only the apex follows the cursor.
                let st = if a.len() == 1 { 1 } else { 2 };
                let r = if st == 2 {
                    self.radius_from(num(1)?)
                } else {
                    0.0
                };
                let data = cat(&[&c, &x, &y, &z, &cursor, &[r]]);
                cone::compute_cone(&data, n, st, u32::from(st == 2))
            }
            CommandId::Ellipsoid if self.mode.is_some() => {
                return self.ellipsoid_around_preview(a, cursor)
            }
            // A construction mode previews its picks so far (the default flow's sampler
            // assumes a centre first).
            CommandId::Ellipsoid if self.ellipsoid.is_some() => {
                let mut row: Vec<[f64; 3]> = a
                    .iter()
                    .filter_map(|v| match v {
                        Arg::Point(p) => Some(*p),
                        _ => None,
                    })
                    .collect();
                row.push(cursor);
                return Some(vec![row]);
            }
            CommandId::Ellipsoid => {
                if a.len() == 1 {
                    return Some(vec![vec![c, cursor]]);
                }
                let axis = match a.get(1) {
                    Some(Arg::Point(p)) => *p,
                    _ => c,
                };
                let data = cat(&[&c, &axis, &cursor, &z, &[num(2).unwrap_or(0.0)]]);
                let rows = prim::sample(5, &data, n, stage);
                if let Ok(r) = &rows {
                    if r.len() == 1 && r[0].len() == 2 {
                        return Some(vec![vec![c, axis]]);
                    }
                }
                rows
            }
            CommandId::Pyramid => {
                let corner = self.corner.or(match a.get(1) {
                    Some(Arg::Point(p)) => Some(*p),
                    _ => None,
                });
                let (st, radius) = if a.len() == 1 {
                    (1, self.locked_radius)
                } else {
                    (if a.len() > 2 { 3 } else { 2 }, num(1))
                };
                let mut flags = u32::from(self.inscribed);
                if st == 1 && radius.is_some() {
                    flags |= 2;
                }
                if corner.is_some() && st > 1 {
                    flags |= 4;
                }
                let k = corner.filter(|_| st > 1).unwrap_or([0.0; 3]);
                let data = cat(&[&c, &x, &y, &z, &cursor, &k, &[radius.unwrap_or(0.0)]]);
                pyr::compute_pyramid_preview(st, self.sides as usize, flags, &data)
            }
            _ => return None,
        };
        Some(rows.unwrap_or_default())
    }
}

impl PrimState {
    /// The document data the session waits for (AroundCurve's curve, FitPoints' points).
    pub fn wanted(&self, protocol: &Protocol) -> Option<Wanted> {
        if self.osnap {
            return Some(Wanted::ProjectOsnap);
        }
        if !self.waiting {
            return None;
        }
        let names = object_names(protocol.args.first());
        Some(match self.mode? {
            Mode::AroundCurve => Wanted::Curve(names.first()?.clone()),
            Mode::FitPoints => Wanted::FitPoints(names.clone()),
            Mode::Tangent => Wanted::Tangent,
            _ => return None,
        })
    }

    /// The host's answer to [`Self::wanted`].
    pub fn supply(
        &mut self,
        cmd: CommandId,
        protocol: &mut Protocol,
        data: Supplied,
        cplane: &CPlane,
        unit: &str,
    ) -> Result<Step, Error> {
        let name = name_of(cmd);
        if let Supplied::ProjectOsnap(on) = data {
            if !std::mem::take(&mut self.osnap) {
                return Err(Error::Unsupported);
            }
            let on = if on { "Yes" } else { "No" };
            return Ok(Step::stay(Some(format!("{name}: ProjectOsnap={on}"))));
        }
        if !self.waiting {
            return Err(Error::Unsupported);
        }
        self.waiting = false;
        match data {
            Supplied::ProjectOsnap(_) => Err(Error::Unsupported),
            Supplied::Tangent(Err(why)) => Ok(Step::finish(Some(why))),
            Supplied::Tangent(Ok(f)) => {
                self.tangent = Some(f);
                Ok(protocol.advance_arg(Arg::Text(mode_label(Mode::Tangent).into())))
            }
            Supplied::Curve(t) => {
                self.curve = Some(t);
                Ok(Step::stay(None))
            }
            Supplied::FitPoints(found) => {
                let names = object_names(protocol.args.first());
                // MEASURED `_extract_fit_points`: objects give their points; any other
                // item is a TYPED coordinate on the CPlane, else refused by name.
                let mut pts: Vec<[f64; 3]> = Vec::new();
                for n in &names {
                    if let Some((_, p)) = found.iter().find(|(k, _)| k == n) {
                        pts.extend(p.iter().copied());
                        continue;
                    }
                    match text::parse_point(n, cplane, pts.last().copied(), unit) {
                        Ok(p) => pts.push(p),
                        Err(_) => {
                            return Ok(Step::finish(Some(format!(
                                "{name}: FitPoints: object '{n}' not found"
                            ))))
                        }
                    }
                }
                self.fit = Some(pts);
                if matches!(cmd, CommandId::Sphere | CommandId::MeshSphere) {
                    return Ok(Step::execute());
                }
                if let Some(Err(e)) = self.mode_frame(cmd, &protocol.args, cplane) {
                    return Ok(Step::finish(Some(format!("{name}: {e}"))));
                }
                Ok(Step::stay(None))
            }
        }
    }
}
