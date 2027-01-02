//! Affine transform commands the host runs itself (NEW in the native host): ScaleNU,
//! ScaleByPlane (#1292: ScaleNU's steps in the axes of a chosen plane -- MEASURED help:
//! Copy and Plane options, ActiveCPlane/WorldTop/WorldRight/WorldFront; 3Point, Object and
//! FromView are not implemented yet and say so; OURS: a factor along the plane normal is
//! asked last, Enter keeping 1), Shear
//! ArrayCrv (rigid exact copies at equal arc-length stations along a path curve), Flow
//! (`flow`) and Reparameterize (`reparam`).
//!
//! The matrices come from `pure_core::xform_affine`; every object goes through the
//! document's exact transform (`Effect::Transform`: NURBS control points mapped, solids by
//! their recipe or the exact kernel's general affine, never a display mesh), as ONE Undo
//! record per command.
//!
//! OURS: the prompts' wording, the option defaults (Copy=No, Rigid=No,
//! WorldCoordinates=No: the active CPlane axes), Rigid=Yes moving each object by its exact
//! bounding-box centre, and the refusals: SubCrv and Rigid with Copy are not implemented
//! yet and say so by name.
use super::{quiet, typed_point, yes, Kind};
use crate::app::{App, Changed};
use crate::commands::Effect;
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::xform_affine as xa;

// Flow and Reparameterize: child modules sharing the session.
#[path = "flow.rs"]
mod flow;
// FlowAlongSrf (#94): a child module sharing the session.
#[path = "flow_srf.rs"]
mod flow_srf;
#[path = "reparam.rs"]
mod reparam;
// MakeUniformUV (#1630): a child module sharing the session.
#[path = "uniform_uv.rs"]
mod uniform_uv;
// OrientOnCrv (#1458): a child module sharing the session.
#[path = "orient_crv.rs"]
mod orient_crv;
// ScalePositions (#94): a child module sharing the session.
#[path = "scale_positions.rs"]
mod scale_positions;
// ArrayCrvOnSrf (#1646): a child module sharing the session.
#[path = "array_srf.rs"]
mod array_srf;

/// Flow options not implemented yet (each says so by name).
const FLOW_LATER: &[&str] = &[
    "Line",
    "Local",
    "PreserveStructure",
    "TargetSurface",
    "RigidGroups",
    "Roadlike",
];

fn shown(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(v)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Objects,
    Origin,
    /// ScaleNU: the factor along axis 0..3; `Some(p)`: the first reference point picked.
    Factor(usize, Option<P3>),
    /// Shear: the reference point.
    Reference,
    /// Shear: the angle, from the reference point picked.
    Angle(P3),
    /// ArrayCrv: the path curve.
    Path,
    /// ArrayCrv: the base point (the Basepoint option).
    Base,
    /// ArrayCrv: the number of items.
    Count,
    /// ArrayCrv: the distance between items.
    Distance,
    /// Flow: the base curve, then the target curve (each picked near its matching end).
    /// FlowAlongSrf: the surfaces, each picked near its matching corner.
    FlowBase,
    FlowTarget,
    /// Reparameterize: the domain in direction 0 (U, or a curve's) or 1 (V); the start
    /// is asked first (`domain_start` None), then the end.
    Domain(usize),
    /// OrientOnCrv: the base point, the orientation curve, then the new base point on it.
    OrientBase,
    OrientCurve,
    OrientTarget,
    /// MakeUniformUV: the direction (U, V or Both; Enter = Both).
    UniformDir,
    /// ArrayCrvOnSrf: the base point, the reference point, the curve on the surface, then
    /// the surface (the count or distance follow as ArrayCrv's).
    SrfBase,
    SrfReference,
    SrfCurve,
    SrfSurface,
}

#[derive(Debug)]
pub(super) struct Session {
    kind: Kind,
    step: Step,
    set: Vec<hd::Id>,
    copy: bool,
    rigid: bool,
    world: bool,
    origin: P3,
    factors: P3,
    /// ArrayCrv: the path and whether it runs from its end; the base point; orientation.
    path: Option<(hd::Id, bool)>,
    base: Option<P3>,
    orientation: xa::Orientation,
    /// Flow: Stretch.
    stretch: bool,
    /// Flow: the base curve and whether it runs from its end.
    flow_base: Option<(hd::Id, bool)>,
    /// FlowAlongSrf: the base surface with its picked corner, and PreserveStructure.
    flow_surface: Option<(hd::Id, usize)>,
    structure: bool,
    /// Reparameterize: the typed start of the domain being asked, the new domains so far
    /// (U, then V), the first object's domains (the defaults shown) and whether a
    /// surface is chosen (V is asked).
    domain_start: Option<f64>,
    domains: Vec<(f64, f64)>,
    current: [(f64, f64); 2],
    surfaces: bool,
    /// OrientOnCrv: Flip (the curve's direction reversed).
    flip: bool,
    /// ArrayCrvOnSrf: the reference point and the surface.
    reference: Option<P3>,
    surface: Option<hd::Id>,
    /// ScaleByPlane: the Plane option (index into [`PLANES`]).
    plane: usize,
}

/// ScaleByPlane's Plane values (MEASURED names); the last three are not implemented yet.
const PLANES: [&str; 7] = [
    "ActiveCPlane",
    "WorldTop",
    "WorldRight",
    "WorldFront",
    "3Point",
    "Object",
    "FromView",
];
const PLANES_DONE: usize = 4;

impl Session {
    pub(super) fn new(kind: Kind) -> Self {
        Session {
            kind,
            step: Step::Objects,
            set: Vec::new(),
            copy: false,
            rigid: false,
            world: false,
            origin: [0.0; 3],
            factors: [1.0; 3],
            path: None,
            base: None,
            // OURS: Freeform by default.
            orientation: xa::Orientation::Freeform,
            // OURS: Stretch=No.
            stretch: false,
            flow_base: None,
            flow_surface: None,
            structure: false,
            domain_start: None,
            domains: Vec::new(),
            current: [(0.0, 1.0); 2],
            surfaces: false,
            // OURS: Flip=No.
            flip: false,
            reference: None,
            surface: None,
            // MEASURED: ActiveCPlane is listed first; OURS: the default.
            plane: 0,
        }
    }

    fn chosen(&mut self, ids: Vec<hd::Id>) {
        self.set = ids;
        self.step = match self.kind {
            Kind::ArrayCrv => Step::Path,
            Kind::Flow | Kind::FlowAlongSrf => Step::FlowBase,
            Kind::Reparameterize => Step::Domain(0),
            Kind::MakeUniformUV => Step::UniformDir,
            Kind::OrientOnCrv => Step::OrientBase,
            Kind::ArrayCrvOnSrf => Step::SrfBase,
            _ => Step::Origin,
        };
    }

    pub(super) fn wants_point(&self) -> bool {
        !matches!(
            self.step,
            Step::Objects
                | Step::Path
                | Step::Count
                | Step::Distance
                | Step::FlowBase
                | Step::FlowTarget
                | Step::Domain(_)
                | Step::OrientCurve
                | Step::UniformDir
                | Step::SrfCurve
                | Step::SrfSurface
        )
    }

    /// A click picks the path curve.
    pub(super) fn picks_path(&self) -> bool {
        matches!(
            self.step,
            Step::Path
                | Step::FlowBase
                | Step::FlowTarget
                | Step::OrientCurve
                | Step::SrfCurve
                | Step::SrfSurface
        )
    }

    /// A click adds to the object set.
    pub(super) fn takes_objects(&self) -> bool {
        self.step == Step::Objects
    }

    pub(super) fn options(&self, kind: Kind) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        if kind == Kind::Reparameterize {
            return match (self.step, self.domain_start) {
                (Step::Domain(0), None) => vec!["Automatic".into()],
                _ => Vec::new(),
            };
        }
        if kind == Kind::MakeUniformUV {
            return match self.step {
                Step::UniformDir => uniform_uv::OPTIONS.iter().map(|o| o.to_string()).collect(),
                _ => Vec::new(),
            };
        }
        if kind == Kind::OrientOnCrv {
            return orient_crv::options(self);
        }
        if kind == Kind::FlowAlongSrf {
            return flow_srf::options(self);
        }
        if kind == Kind::Flow {
            if self.step == Step::Objects {
                return Vec::new();
            }
            let mut v = vec![
                format!("Copy={}", yn(self.copy)),
                format!("Rigid={}", yn(self.rigid)),
                format!("Stretch={}", yn(self.stretch)),
            ];
            v.extend(FLOW_LATER.iter().map(|o| o.to_string()));
            return v;
        }
        if kind == Kind::ScalePositions {
            if self.step == Step::Objects {
                return Vec::new();
            }
            return vec![format!("Copy={}", yn(self.copy)), "Mode=3D".into()];
        }
        if kind == Kind::ArrayCrvOnSrf {
            return array_srf::options(self);
        }
        if kind == Kind::ArrayCrv {
            let o = format!("Orientation={}", self.orientation.name());
            return match self.step {
                Step::Path => vec!["Basepoint".into(), "SubCrv".into()],
                Step::Count => vec!["Distance".into(), o],
                // The help lists Items and Distance as the two ways to space the array, so
                // the Distance prompt offers Items back.
                Step::Distance => vec!["Items".into(), o],
                _ => Vec::new(),
            };
        }
        let mut v = vec![
            format!("Copy={}", yn(self.copy)),
            format!("Rigid={}", yn(self.rigid)),
        ];
        if kind == Kind::ScaleNU {
            v.push(format!("WorldCoordinates={}", yn(self.world)));
        }
        if kind == Kind::ScaleByPlane {
            if matches!(self.step, Step::Objects) {
                return Vec::new();
            }
            v.push(format!("Plane={}", PLANES[self.plane]));
            return v;
        }
        v.push("SubCrv".into());
        if matches!(self.step, Step::Objects) {
            v.retain(|o| o == "SubCrv");
        }
        v
    }

    pub(super) fn prompt(&self, kind: Kind) -> String {
        const AXES: [&str; 3] = ["X", "Y", "Z"];
        match self.step {
            step if kind == Kind::FlowAlongSrf => flow_srf::prompt(step).into(),
            Step::Objects if kind == Kind::Shear => "Select objects to shear:".into(),
            Step::Objects if kind == Kind::ArrayCrv => "Select objects to array:".into(),
            Step::Objects if kind == Kind::Flow => "Select objects to flow along a curve:".into(),
            Step::Objects if kind == Kind::Reparameterize => {
                "Select curves or surfaces to reparameterize:".into()
            }
            Step::Objects if kind == Kind::OrientOnCrv => "Select objects to orient:".into(),
            Step::Objects if kind == Kind::MakeUniformUV => uniform_uv::SELECT.into(),
            Step::UniformDir => uniform_uv::DIRECTION.into(),
            Step::Objects if kind == Kind::ScalePositions => scale_positions::SELECT.into(),
            Step::Origin if kind == Kind::ScalePositions => scale_positions::BASE.into(),
            Step::Factor(_, None) if kind == Kind::ScalePositions => scale_positions::FACTOR.into(),
            Step::FlowBase => "Select base curve near the end:".into(),
            Step::Objects if kind == Kind::ArrayCrvOnSrf => "Select objects to array:".into(),
            Step::SrfBase => "Base point for orientation:".into(),
            Step::SrfReference => "Reference point for orientation:".into(),
            Step::SrfCurve => "Select curve on surface:".into(),
            Step::SrfSurface => "Select surface:".into(),
            Step::OrientBase => "Base point:".into(),
            Step::OrientCurve => "Orientation curve:".into(),
            Step::OrientTarget => "New base point on curve:".into(),
            Step::FlowTarget => "Select target curve near the matching end:".into(),
            Step::Domain(d) => {
                let dir = match (self.surfaces, d) {
                    (false, _) => "",
                    (true, 0) => "U ",
                    (true, _) => "V ",
                };
                let (a, b) = self.current[d];
                match self.domain_start {
                    None => format!("{dir}Domain start <{}>:", shown(a)),
                    Some(_) => format!("{dir}Domain end <{}>:", shown(b)),
                }
            }
            Step::Path => "Select path curve near the start end:".into(),
            Step::Base => "Base point:".into(),
            Step::Count if kind == Kind::ArrayCrvOnSrf => {
                format!("Number of items <{}>:", array_srf::DEFAULT_COUNT)
            }
            Step::Count => "Number of items:".into(),
            Step::Distance => "Distance between items:".into(),
            Step::Objects => "Select objects to scale:".into(),
            Step::Reference => "Reference point:".into(),
            Step::Angle(_) => "Shear angle:".into(),
            Step::Origin => "Origin point:".into(),
            Step::Factor(k, None) => {
                format!("{} scale factor or first reference point <1>:", AXES[k])
            }
            Step::Factor(_, Some(_)) => "Second reference point:".into(),
        }
    }
}

impl App {
    fn xf(&mut self) -> &mut Session {
        self.crv_tool
            .as_mut()
            .and_then(|r| r.xf.as_deref_mut())
            .expect("an affine command is running")
    }

    /// The running command's frame axes: World, or the active CPlane's (ScaleByPlane:
    /// its Plane option's).
    fn xf_axes(&self, world: bool) -> [P3; 3] {
        let s = self.crv_tool.as_ref().and_then(|r| r.xf.as_deref());
        if let Some(s) = s.filter(|s| s.kind == Kind::ScaleByPlane) {
            let (x, y, z) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
            match s.plane {
                1 => return [x, y, z],
                2 => return [y, z, x],
                3 => return [x, z, [0.0, -1.0, 0.0]],
                _ => {}
            }
        }
        if world {
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
        } else {
            let [_, x, y, z] = self.scene.camera().cplane;
            [x, y, z]
        }
    }

    /// Preselected objects answer the object step at once.
    pub(super) fn xf_preselected(&mut self, ids: Vec<hd::Id>) {
        if !ids.is_empty() {
            self.xf_chosen(ids);
        }
    }

    /// The object step answered (Reparameterize also learns its defaults).
    fn xf_chosen(&mut self, ids: Vec<hd::Id>) {
        let geometry: Vec<Option<Geometry>> = ids.iter().map(|id| self.geometry_of(*id)).collect();
        let s = self.xf();
        if s.kind == Kind::Reparameterize {
            s.surfaces = geometry
                .iter()
                .any(|g| matches!(g, Some(Geometry::Brep { .. })));
            if let Some(d) = geometry.iter().flatten().find_map(reparam::domains) {
                s.current = d;
            }
        }
        s.chosen(ids);
    }

    /// A picked or typed point.
    pub(super) fn xf_point(&mut self, q: P3) -> Changed {
        let s = self.xf();
        match s.step {
            Step::Objects
            | Step::Path
            | Step::Count
            | Step::Distance
            | Step::FlowBase
            | Step::FlowTarget
            | Step::OrientCurve
            | Step::UniformDir
            | Step::SrfCurve
            | Step::SrfSurface
            | Step::Domain(_) => quiet(),
            Step::SrfBase | Step::SrfReference => self.array_srf_point(q),
            Step::OrientBase => {
                s.base = Some(q);
                s.step = Step::OrientCurve;
                self.sync();
                quiet()
            }
            Step::OrientTarget => self.orient_apply(q),
            Step::Base => {
                s.base = Some(q);
                s.step = Step::Path;
                self.sync();
                quiet()
            }
            Step::Origin => {
                s.origin = q;
                s.step = if s.kind == Kind::Shear {
                    Step::Reference
                } else {
                    Step::Factor(0, None)
                };
                self.sync();
                quiet()
            }
            Step::Factor(k, None) => {
                s.step = Step::Factor(k, Some(q));
                self.sync();
                quiet()
            }
            Step::Reference => {
                let [_, _, _, n] = self.scene.camera().cplane;
                let s = self.xf();
                if xa::shear_angle_of_pick(s.origin, q, n, q).is_none() {
                    return self.curve_tool_say(
                        "Shear: the reference point must be away from the origin in the CPlane"
                            .into(),
                        false,
                    );
                }
                s.step = Step::Angle(q);
                self.sync();
                quiet()
            }
            Step::Angle(reference) => {
                let [_, _, _, n] = self.scene.camera().cplane;
                let o = self.xf().origin;
                match xa::shear_angle_of_pick(o, reference, n, q) {
                    Some(t) => self.xf_shear(reference, t),
                    None => self.curve_tool_say(
                        "Shear: the angle point must be away from the origin".into(),
                        false,
                    ),
                }
            }
            Step::Factor(k, Some(p)) => {
                let d = |a: P3| {
                    let o = s.origin;
                    ((a[0] - o[0]).powi(2) + (a[1] - o[1]).powi(2) + (a[2] - o[2]).powi(2)).sqrt()
                };
                let first = d(p);
                if first <= 1e-12 {
                    s.step = Step::Factor(k, None);
                    let m = match s.kind {
                        Kind::ScalePositions => scale_positions::REFERENCE_AT_BASE,
                        _ => "ScaleNU: the first reference point is the origin; pick another",
                    };
                    return self.curve_tool_say(m.into(), false);
                }
                let f = d(q) / first;
                self.xf_factor(k, f)
            }
        }
    }

    fn xf_factor(&mut self, k: usize, f: f64) -> Changed {
        let s = self.xf();
        if s.kind == Kind::ScalePositions {
            return self.scale_positions_by(f);
        }
        s.factors[k] = f;
        if k < 2 {
            s.step = Step::Factor(k + 1, None);
            self.sync();
            return quiet();
        }
        self.xf_scale_nu()
    }

    /// A typed answer (the running tool routes every line here).
    pub(super) fn xf_input(&mut self, text: &str) -> Changed {
        let kind = self.crv_tool.as_ref().expect("running").kind;
        let options = self.xf().options(kind);
        if let Some((opt, value)) = super::match_option(text, &options) {
            return self.xf_option(&opt, value);
        }
        let step = self.xf().step;
        if let Step::Factor(k, None) = step {
            if text.is_empty() && kind != Kind::ScalePositions {
                return self.xf_factor(k, 1.0);
            }
            if let Ok(f) = text.parse::<f64>() {
                if f.is_finite() {
                    return self.xf_factor(k, f);
                }
            }
        }
        if step == Step::Count && text.is_empty() && kind == Kind::ArrayCrvOnSrf {
            return self.xf_array(Some(array_srf::DEFAULT_COUNT), None);
        }
        if step == Step::Count {
            return match text.parse::<usize>() {
                Ok(n) if n >= 1 => self.xf_array(Some(n), None),
                _ if text.is_empty() => self.curve_tool_cancel(),
                _ => self.curve_tool_say(
                    "Number of items: type a whole number (1 or more)".into(),
                    false,
                ),
            };
        }
        if step == Step::Distance {
            return match text.parse::<f64>() {
                Ok(d) if d.is_finite() && d > 0.0 => self.xf_array(None, Some(d)),
                _ if text.is_empty() => self.curve_tool_cancel(),
                _ => self.curve_tool_say(
                    "Distance between items: type a positive number".into(),
                    false,
                ),
            };
        }
        if let Step::Domain(d) = step {
            return self.reparam_typed(d, text);
        }
        if step == Step::UniformDir {
            return self.uniform_uv_typed(text);
        }
        if matches!(step, Step::SrfCurve | Step::SrfSurface) {
            if text.is_empty() {
                return self.curve_tool_cancel();
            }
            return match self.object_named(text) {
                Some((_, id)) => self.array_srf_pick(id, false),
                None => self.curve_tool_say(format!("No object named '{text}'"), false),
            };
        }
        if step == Step::OrientCurve {
            if text.is_empty() {
                return self.curve_tool_cancel();
            }
            return match self.object_named(text) {
                Some((_, id)) => self.orient_curve(id),
                None => self.curve_tool_say(format!("No object named '{text}'"), false),
            };
        }
        if matches!(step, Step::FlowBase | Step::FlowTarget) {
            if text.is_empty() {
                return self.curve_tool_cancel();
            }
            return match self.object_named(text) {
                Some((_, id)) if kind == Kind::FlowAlongSrf => self.flow_surface(id, 0),
                Some((_, id)) => self.flow_curve(id, false),
                None => self.curve_tool_say(format!("No object named '{text}'"), false),
            };
        }
        if step == Step::Path {
            if text.is_empty() {
                return self.curve_tool_cancel();
            }
            return match self.object_named(text) {
                Some((_, id)) => self.xf_path(id, false),
                None => self.curve_tool_say(format!("No object named '{text}'"), false),
            };
        }
        if let Step::Angle(reference) = step {
            if let Ok(deg) = text.parse::<f64>() {
                return self.xf_shear(reference, deg.to_radians());
            }
        }
        if step != Step::Objects {
            if let Some(q) = typed_point(text) {
                return self.xf_point(q);
            }
            if text.is_empty() {
                return self.curve_tool_cancel();
            }
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        }
        // The object step: typed names, else Enter takes the selection.
        let ids = if text.is_empty() {
            self.selected_ids()
        } else {
            let mut ids = Vec::new();
            for word in text.split_whitespace() {
                match self.object_named(word) {
                    Some((_, id)) => ids.push(id),
                    None => return self.curve_tool_say(format!("No object named '{word}'"), false),
                }
            }
            ids
        };
        if ids.is_empty() {
            return self.curve_tool_cancel();
        }
        self.xf_chosen(ids);
        self.sync();
        quiet()
    }

    fn xf_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let name = self.crv_tool.as_ref().expect("running").kind.name();
        if opt == "Basepoint" {
            self.xf().step = Step::Base;
            self.sync();
            return quiet();
        }
        if opt == "Distance" {
            self.xf().step = Step::Distance;
            self.sync();
            return quiet();
        }
        if opt == "Items" && self.xf().step == Step::Distance {
            self.xf().step = Step::Count;
            self.sync();
            return quiet();
        }
        if opt == "Orientation" {
            let s = self.xf();
            let all = xa::Orientation::ALL;
            let next = match value.as_deref() {
                None => {
                    let k = all
                        .iter()
                        .position(|(_, o)| *o == s.orientation)
                        .unwrap_or(0);
                    Some(all[(k + 1) % all.len()].1)
                }
                Some(v) => all
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(v))
                    .map(|(_, o)| *o),
            };
            let Some(o) = next else {
                let v = value.unwrap_or_default();
                return self.curve_tool_say(
                    format!("Orientation: answer NoRotation, Freeform, Roadlike or Stairlike, not \"{v}\""),
                    false,
                );
            };
            s.orientation = o;
            self.sync();
            return quiet();
        }
        if opt == "Automatic" {
            return self.reparam_automatic();
        }
        if uniform_uv::OPTIONS.contains(&opt) && self.xf().step == Step::UniformDir {
            return self.uniform_uv_apply(opt);
        }
        if orient_crv::LATER.contains(&opt) {
            return self.curve_tool_say(format!("{name} {opt} is not implemented yet"), false);
        }
        if name == "Flow" && FLOW_LATER.contains(&opt) {
            return self.curve_tool_say(format!("Flow {opt} is not implemented yet"), false);
        }
        if opt == "SubCrv" {
            return self.curve_tool_say(format!("{name} SubCrv is not implemented yet"), false);
        }
        if opt == "Mode" {
            // ScalePositions: 3D is the one mode built; 1D and 2D are named.
            return match value.as_deref().map(str::to_ascii_uppercase).as_deref() {
                None | Some("3D") => quiet(),
                Some(m @ ("1D" | "2D")) => {
                    self.curve_tool_say(format!("{name}: Mode={m} is not implemented yet"), false)
                }
                Some(_) => {
                    let v = value.unwrap_or_default();
                    self.curve_tool_say(format!("Mode: answer 1D, 2D or 3D, not \"{v}\""), false)
                }
            };
        }
        if opt == "Plane" {
            let s = self.xf();
            let next = match value.as_deref() {
                None => Some((s.plane + 1) % PLANES_DONE),
                Some(v) => PLANES.iter().position(|p| p.eq_ignore_ascii_case(v)),
            };
            return match next {
                Some(k) if k >= PLANES_DONE => self.curve_tool_say(
                    format!("{name} Plane={} is not implemented yet", PLANES[k]),
                    false,
                ),
                Some(k) => {
                    s.plane = k;
                    self.sync();
                    quiet()
                }
                None => {
                    let v = value.unwrap_or_default();
                    self.curve_tool_say(
                        format!("Plane: answer {}, not \"{v}\"", PLANES.join(", ")),
                        false,
                    )
                }
            };
        }
        let s = self.xf();
        let slot = match opt {
            "Copy" => &mut s.copy,
            "Rigid" => &mut s.rigid,
            "WorldCoordinates" => &mut s.world,
            "Stretch" => &mut s.stretch,
            "Flip" => &mut s.flip,
            "PreserveStructure" => &mut s.structure,
            _ => return quiet(),
        };
        match yes(value.clone(), *slot) {
            Some(v) => *slot = v,
            None => {
                let v = value.unwrap_or_default();
                return self.curve_tool_say(format!("{opt}: answer Yes or No, not \"{v}\""), false);
            }
        }
        self.sync();
        quiet()
    }

    fn xf_scale_nu(&mut self) -> Changed {
        let s = self.xf();
        let (origin, factors, world) = (s.origin, s.factors, s.world);
        let name = s.kind.name();
        let axes = self.xf_axes(world);
        let Some(m) = xa::scale_nu(origin, axes, factors) else {
            return self.curve_tool_end(format!("{name}: the scale is not valid"), false);
        };
        if factors == [1.0; 3] {
            return self
                .curve_tool_end(format!("{name}: every factor is 1; nothing changed"), false);
        }
        self.xf_apply(name, "Scaled", m)
    }

    /// Shear by `angle` (radians) toward `normal x u`, `u` the reference direction.
    fn xf_shear(&mut self, reference: P3, angle: f64) -> Changed {
        let [_, _, _, n] = self.scene.camera().cplane;
        let o = self.xf().origin;
        if angle == 0.0 {
            return self.curve_tool_end("Shear: the angle is 0; nothing changed".into(), false);
        }
        match xa::shear(o, reference, n, angle) {
            Ok(m) => self.xf_apply("Shear", "Sheared", m),
            Err(xa::ShearError::Angle) => self.curve_tool_say(
                "Shear: the angle must be less than 90 degrees either way".into(),
                false,
            ),
            Err(xa::ShearError::NoDirection) => self.curve_tool_end(
                "Shear: the reference point has no direction in the CPlane".into(),
                false,
            ),
        }
    }

    /// ArrayCrv: a click on the path curve; the end nearer the click is the start.
    pub(super) fn xf_path_click(&mut self, k: u32, x: f64, y: f64) -> Changed {
        let id = hd::Id(self.scene.doc.objects[k as usize].id);
        let s = self.xf();
        if s.step == Step::OrientCurve {
            return self.orient_curve(id);
        }
        if s.kind == Kind::FlowAlongSrf {
            return self.flow_surface_click(id, x, y);
        }
        let surface_step = s.step == Step::SrfSurface;
        let curve_step = s.step == Step::SrfCurve;
        if surface_step {
            return self.array_srf_pick(id, false);
        }
        let (flow, name) = (s.kind == Kind::Flow, s.kind.name());
        let not_curve = format!("{name}: pick a curve");
        let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
            if curve_step {
                return self.array_srf_pick(id, false);
            }
            return self.curve_tool_say(not_curve, false);
        };
        let Some(n) = super::nurbs(&c) else {
            if curve_step {
                return self.array_srf_pick(id, false);
            }
            return self.curve_tool_say(not_curve, false);
        };
        let (t0, t1) = n.domain();
        let reversed = match self.view_camera(x, y).copied() {
            Some(cam) => {
                let px = |p: P3| {
                    crate::snap::project(&cam, p)
                        .map_or(f64::INFINITY, |(px, py)| (px - x).hypot(py - y))
                };
                px(n.point(t1)) < px(n.point(t0))
            }
            None => false,
        };
        if curve_step {
            return self.array_srf_pick(id, reversed);
        }
        if flow {
            return self.flow_curve(id, reversed);
        }
        self.xf_path(id, reversed)
    }

    fn xf_path(&mut self, id: hd::Id, reversed: bool) -> Changed {
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if super::nurbs(&c).is_some() => {}
            _ => return self.curve_tool_say("ArrayCrv: the path must be a curve".into(), false),
        }
        let s = self.xf();
        s.set.retain(|k| *k != id);
        if s.set.is_empty() {
            return self.curve_tool_end(
                "ArrayCrv: no objects to array besides the path; nothing changed".into(),
                false,
            );
        }
        s.path = Some((id, reversed));
        s.step = Step::Count;
        self.sync();
        quiet()
    }

    /// ArrayCrv: `count` items (or one every `distance`) along the path, as rigid exact
    /// copies in ONE Undo record. Without a base point the station at the start is the
    /// original itself, so it gets no copy.
    fn xf_array(&mut self, count: Option<usize>, distance: Option<f64>) -> Changed {
        if self.xf().kind == Kind::ArrayCrvOnSrf {
            return self.array_srf_apply(count, distance);
        }
        let s = self.xf();
        let (ids, (path, reversed), base, orientation) = (
            s.set.clone(),
            s.path.expect("chosen"),
            s.base,
            s.orientation,
        );
        let Some(Geometry::Curve(c)) = self.geometry_of(path) else {
            return self.curve_tool_end("ArrayCrv: the path is gone".into(), false);
        };
        let closed = super::is_closed(&c);
        let curve = super::nurbs(&c).expect("checked");
        let Some(total) =
            narwhal_pure_core::arclength::ArcLengthTable::new(&curve).map(|t| t.total())
        else {
            return self.curve_tool_end(
                "ArrayCrv: the path's length cannot be measured".into(),
                false,
            );
        };
        let Some(lengths) = xa::station_lengths(total, closed, count, distance) else {
            return self.curve_tool_end("ArrayCrv: the path has no length".into(), false);
        };
        let [_, _, y, z] = self.scene.camera().cplane;
        let Some(mut ms) = xa::placements(&curve, &lengths, reversed, orientation, base, z, y)
        else {
            return self
                .curve_tool_end("ArrayCrv: the path has no tangent somewhere".into(), false);
        };
        if base.is_none()
            && ms.first().is_some_and(|m| {
                m.iter()
                    .zip(xa::IDENTITY.iter())
                    .all(|(a, b)| (a - b).abs() < 1e-12)
            })
        {
            ms.remove(0);
        }
        if ms.is_empty() {
            return self.curve_tool_end(
                "ArrayCrv: one item is the original itself; nothing changed".into(),
                false,
            );
        }
        let names: Vec<String> = ids
            .iter()
            .filter_map(|id| self.scene.doc.objects.iter().find(|o| o.id == id.0))
            .map(|o| o.id_string())
            .collect();
        let copies = ms.len() * names.len();
        let res = self.perform(Effect::CopyEach(names, ms));
        self.scene.rebuild();
        match res {
            Ok(_) => self.curve_tool_end(
                format!(
                    "ArrayCrv: {copies} copies along the curve ({})",
                    orientation.name()
                ),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("ArrayCrv: {e}"), false),
        }
    }

    /// Applies the affine `m` to the chosen set (Copy and Rigid honoured) as ONE Undo
    /// record, and ends the command.
    fn xf_apply(&mut self, name: &str, verb: &str, m: [f64; 16]) -> Changed {
        let s = self.xf();
        let (ids, copy, rigid) = (s.set.clone(), s.copy, s.rigid);
        let names: Vec<String> = ids
            .iter()
            .filter_map(|id| self.scene.doc.objects.iter().find(|o| o.id == id.0))
            .map(|o| o.id_string())
            .collect();
        if names.is_empty() {
            return self.curve_tool_end(format!("{name}: no objects; nothing changed"), false);
        }
        let res = if rigid {
            if copy {
                return self.curve_tool_end(
                    format!("{name} Rigid with Copy is not implemented yet; nothing changed"),
                    false,
                );
            }
            self.xf_rigid(&ids, &m)
        } else {
            self.perform(Effect::Transform {
                names: names.clone(),
                m,
                copy,
            })
            .map(|_| ())
        };
        self.scene.rebuild();
        match res {
            Ok(()) => {
                let verb = if copy { "Copied and transformed" } else { verb };
                let msg = format!("{verb} {} object(s)", names.len());
                self.curve_tool_end(msg, true)
            }
            Err(e) => self.curve_tool_end(format!("{name}: {e}"), false),
        }
    }

    /// Rigid=Yes: each object moves by the translation its exact bounding-box centre takes
    /// under `m`, all in ONE Undo record.
    fn xf_rigid(&mut self, ids: &[hd::Id], m: &[f64; 16]) -> Result<(), String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let mut moves = Vec::with_capacity(ids.len());
        for id in ids {
            let b = a
                .doc
                .exact_bounds(*id)
                .map_err(|e| e.message().to_string())?;
            let c = [
                (b[0] + b[3]) / 2.0,
                (b[1] + b[4]) / 2.0,
                (b[2] + b[5]) / 2.0,
            ];
            moves.push((*id, xa::rigid_part(m, c)));
        }
        self.xf_each(&moves).map(|_| ())
    }

    /// Each object by its own matrix, through the document's exact transform, all in ONE
    /// Undo record; how many there were.
    fn xf_each(&mut self, moves: &[(hd::Id, xa::M4)]) -> Result<usize, String> {
        let ids = moves.iter().map(|(id, _)| id);
        let names: Vec<String> = ids.filter_map(|id| self.display_name(*id)).collect();
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_xforms = moves.iter().map(|(id, t)| (id.0, *t)).collect();
        }
        let res = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let t = moves.iter().find(|(k, _)| k.0 == *id).map(|(_, t)| *t);
                crate::geom::transform(g, &t.unwrap_or(xa::IDENTITY))
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_xforms.clear();
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{app, typed};
    use crate::app::App;
    use crate::document::Geometry;
    use narwhal_host_document as hd;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
            || a.prompts_seen.iter().any(|l| l.starts_with(line))
    }
    fn ids(a: &App) -> Vec<[u8; 16]> {
        a.scene.doc.objects.iter().map(|o| o.id).collect()
    }
    fn bounds(a: &App, id: [u8; 16]) -> [f64; 6] {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.exact_bounds(hd::Id(id)).unwrap()
    }
    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    #[cfg(feature = "exact")]
    fn summary(a: &App, id: [u8; 16]) -> serde_json::Value {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let m = doc
            .object(hd::Id(id))
            .unwrap()
            .master
            .clone()
            .expect("master");
        serde_json::Value::Object((*m.summary).clone())
    }
    #[cfg(feature = "exact")]
    fn cylinder(a: &mut App) {
        let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":1,"height":2}"#).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
    }

    /// B56: ScaleByPlane Rigid=Yes moves the box (its centre scales from the origin) and
    /// keeps its size.
    #[test]
    fn scale_by_plane_rigid_moves_without_deforming() {
        let mut a = app();
        typed(&mut a, "Box\n2,0,0\n4,2,0\n2\n");
        let o = ids(&a);
        typed(
            &mut a,
            "SelAll\nScaleByPlane\nRigid=Yes\nPlane=WorldTop\n0,0,0\n2\n2\n2\n",
        );
        let b = bounds(&a, o[0]);
        // Centre (3,1,1) goes to (6,2,2); the box stays 2 x 2 x 2.
        let want = [5.0, 1.0, 1.0, 7.0, 3.0, 3.0];
        assert!(
            b.iter().zip(want).all(|(p, q)| near(*p, q)),
            "{b:?} {:?}",
            a.hud.cmd.transcript()
        );
    }

    /// ScaleByPlane (#1292): a unit box scaled 2, 3, 4 in the axes of world Front (x, z,
    /// -y) has those bounds (and, exact, volume 24); one Undo restores it; Copy=Yes keeps
    /// the input; the unimplemented planes are refused by name.
    #[test]
    fn scale_by_plane_box_in_the_plane_axes_one_undo_and_copy() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        let o = ids(&a);
        let n = undos(&a);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "ScaleByPlane\n");
        assert!(
            said(
                &a,
                "Origin point ( Copy=No  Rigid=No  Plane=ActiveCPlane ):"
            ),
            "{:?}",
            a.prompts_seen
        );
        typed(&mut a, "Plane=3Point\n");
        assert!(said(&a, "ScaleByPlane Plane=3Point is not implemented yet"));
        typed(&mut a, "Plane=WorldFront\n0,0,0\n2\n3\n4\n");
        assert!(
            said(&a, "Scaled 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let b = bounds(&a, o[0]);
        let want = [0.0, 0.0, 0.0, 2.0, 4.0, 3.0];
        assert!(b.iter().zip(want).all(|(p, q)| near(*p, q)), "{b:?}");
        #[cfg(feature = "exact")]
        {
            let v = summary(&a, o[0])["volume"].as_f64().unwrap();
            assert!(near(v, 24.0), "volume {v}");
        }
        typed(&mut a, "Undo\n");
        let b = bounds(&a, o[0]);
        assert!(
            near(b[3], 1.0) && near(b[4], 1.0) && near(b[5], 1.0),
            "{b:?}"
        );
        // Copy=Yes: the input stays, a scaled copy is added.
        typed(
            &mut a,
            "SelAll\nScaleByPlane\nCopy=Yes\nPlane=WorldTop\n0,0,0\n2\n2\n2\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let b = bounds(&a, o[0]);
        assert!(near(b[3], 1.0), "the input stays: {b:?}");
        let copy = ids(&a)[1];
        assert!(near(bounds(&a, copy)[5], 2.0));
    }

    /// ScaleByPlane: a unit circle scaled 2 along world Right's x (world y) and 3 along its
    /// normal (world x) is an exact rational NURBS ellipse, semi-axes 3 and 2.
    #[test]
    fn scale_by_plane_circle_becomes_an_exact_ellipse() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let o = ids(&a);
        typed(
            &mut a,
            "SelAll\nScaleByPlane\nPlane=WorldRight\n0,0,0\n2\n\n3\n",
        );
        assert!(
            said(&a, "Scaled 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => {
                assert!(c.rational, "an exact ellipse stays rational");
                assert!(c.cvs.len() > 4, "not a polyline");
            }
            g => panic!("{g:?}"),
        }
        let b = bounds(&a, o[0]);
        assert!(near(b[0], -3.0) && near(b[3], 3.0), "{b:?}");
        assert!(near(b[1], -2.0) && near(b[4], 2.0), "{b:?}");
    }

    /// A box scaled 2, 3, 4 about the origin: exact bounds; one Undo record restores it.
    #[test]
    fn scale_nu_box_is_exact_and_one_undo() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        let o = ids(&a);
        let n = undos(&a);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "ScaleNU\n");
        assert!(said(
            &a,
            "Origin point ( Copy=No  Rigid=No  WorldCoordinates=No  SubCrv ):"
        ));
        typed(&mut a, "0,0,0\n2\n3\n4\n");
        assert!(
            said(&a, "Scaled 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let b = bounds(&a, o[0]);
        assert!(
            near(b[3], 2.0) && near(b[4], 3.0) && near(b[5], 4.0),
            "{b:?}"
        );
        typed(&mut a, "Undo\n");
        let b = bounds(&a, o[0]);
        assert!(near(b[3], 1.0) && near(b[5], 1.0), "{b:?}");
    }

    /// A cylinder (r 1, h 2) scaled 2 along x stays three exact faces, airtight, with
    /// volume 2 * pi * r^2 * h: the curved face is an exact elliptic surface, not facets.
    #[cfg(feature = "exact")]
    #[test]
    fn scale_nu_cylinder_stays_three_exact_faces() {
        let mut a = app();
        cylinder(&mut a);
        let o = ids(&a);
        typed(&mut a, "SelAll\nScaleNU\n0,0,0\n2\n\n\n");
        assert!(
            said(&a, "Scaled 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let s = summary(&a, o[0]);
        let faces: u64 = s["face_types"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_u64().unwrap())
            .sum();
        assert_eq!(faces, 3, "{s}");
        assert_eq!(s["face_types"]["PLANE"], 2, "{s}");
        let v = s["volume"].as_f64().unwrap();
        assert!((v - 2.0 * std::f64::consts::PI * 2.0).abs() < 1e-6, "{s}");
        assert_eq!(s["airtight"], true, "{s}");
        let b = bounds(&a, o[0]);
        assert!(
            near(b[0], -2.0) && near(b[3], 2.0) && near(b[4], 1.0),
            "{b:?}"
        );
    }

    /// In a CPlane turned 45 degrees a unit circle scaled 2 along the CPlane x becomes an
    /// exact rational ellipse along (1,1); WorldCoordinates=Yes scales along world x.
    #[test]
    fn scale_nu_uses_the_cplane_unless_world() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let o = ids(&a);
        a.scene.camera_mut().cplane = [[0.0; 3], [s, s, 0.0], [-s, s, 0.0], [0.0, 0.0, 1.0]];
        typed(&mut a, "SelAll\nScaleNU\n0,0,0\n2\n\n\n");
        match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => {
                assert!(c.rational, "an exact ellipse stays rational");
                // The point at 45 degrees moved to radius 2 along (1,1).
                let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, true)
                    .unwrap();
                let far = narwhal_pure_core::nearest::search(&n, [3.0, 3.0, 0.0], true).t;
                let p = n.point(far);
                assert!(near(p[0], 2.0 * s) && near(p[1], 2.0 * s), "{p:?}");
            }
            g => panic!("{g:?}"),
        }
        typed(
            &mut a,
            "Undo\nSelAll\nScaleNU\nWorldCoordinates=Yes\n0,0,0\n2\n\n\n",
        );
        let b = bounds(&a, o[0]);
        assert!(
            near(b[0], -2.0) && near(b[3], 2.0) && near(b[4], 1.0),
            "{b:?}"
        );
    }

    /// Reference points give the factor (distance ratio from the origin); Copy keeps the
    /// original; Rigid moves without deforming; SubCrv is refused by name.
    #[test]
    fn scale_nu_reference_points_copy_rigid_and_refusals() {
        let mut a = app();
        typed(&mut a, "Line\n1,0,0\n2,0,0\n");
        let o = ids(&a);
        typed(&mut a, "SelAll\nScaleNU\nSubCrv\n");
        assert!(said(&a, "ScaleNU SubCrv is not implemented yet"));
        typed(&mut a, "Copy=Yes\n0,0,0\n1,0,0\n3,0,0\n\n\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let new = ids(&a).into_iter().find(|i| *i != o[0]).unwrap();
        let b = bounds(&a, new);
        assert!(near(b[0], 3.0) && near(b[3], 6.0), "{b:?}");
        let b = bounds(&a, o[0]);
        assert!(near(b[0], 1.0) && near(b[3], 2.0), "{b:?}");
        // Rigid: the line's centre (1.5,0,0) goes to (3,0,0); its length stays 1.
        a.scene.selected = vec![a
            .scene
            .doc
            .objects
            .iter()
            .position(|x| x.id == o[0])
            .unwrap() as u32];
        a.sync();
        typed(&mut a, "ScaleNU\nRigid=Yes\n0,0,0\n2\n\n\n");
        let b = bounds(&a, o[0]);
        assert!(
            near(b[0], 2.5) && near(b[3], 3.5),
            "{b:?} {:?}",
            a.hud.cmd.transcript()
        );
    }

    fn line_ends(a: &App, id: [u8; 16]) -> ([f64; 3], [f64; 3]) {
        let o = a.scene.doc.objects.iter().find(|o| o.id == id).unwrap();
        match &o.geometry {
            Geometry::Curve(c) => {
                let w = |k: usize| c.cvs[4 * k + 3];
                let p = |k: usize| [0, 1, 2].map(|i| c.cvs[4 * k + i] / w(k));
                (p(0), p(c.cvs.len() / 4 - 1))
            }
            g => panic!("{g:?}"),
        }
    }

    /// The unit square's top edge sheared 45 degrees about the origin with the reference
    /// along y: it shifts by 1 and keeps its length; a side becomes sqrt 2 long. The sign
    /// of a typed angle picks the side; one Undo record.
    #[test]
    fn shear_square_edges_by_a_typed_angle() {
        let mut a = app();
        typed(&mut a, "Line\n0,1,0\n1,1,0\n");
        typed(&mut a, "Line\n0,0,0\n0,1,0\n");
        let o = ids(&a);
        let n = undos(&a);
        typed(&mut a, "SelAll\nShear\n");
        assert!(said(&a, "Origin point ( Copy=No  Rigid=No  SubCrv ):"));
        typed(&mut a, "0,0,0\n0,5,0\n");
        assert!(said(&a, "Shear angle ( Copy=No  Rigid=No  SubCrv ):"));
        typed(&mut a, "45\n");
        assert!(
            said(&a, "Sheared 2 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let (p, q) = line_ends(&a, o[0]);
        assert!(
            near(p[0], -1.0) && near(q[0], 0.0) && near(p[1], 1.0),
            "{p:?} {q:?}"
        );
        let (p, q) = line_ends(&a, o[1]);
        let len = ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2)).sqrt();
        assert!(near(len, 2f64.sqrt()), "{p:?} {q:?}");
        typed(&mut a, "Undo\nSelAll\nShear\n0,0,0\n0,5,0\n-45\n");
        let (p, _) = line_ends(&a, o[0]);
        assert!(near(p[0], 1.0), "{p:?}");
        typed(&mut a, "Undo\nSelAll\nShear\n0,0,0\n0,5,0\n90\n");
        assert!(said(&a, "Shear: the angle must be less than 90 degrees"));
    }

    /// A picked angle point: the box sheared keeps its exact volume (determinant 1); the
    /// solid stays exact and airtight.
    #[cfg(feature = "exact")]
    #[test]
    fn shear_a_solid_by_a_picked_point_keeps_its_volume() {
        let mut a = app();
        cylinder(&mut a);
        let o = ids(&a);
        // Reference along x, angle point at 30 degrees toward y.
        let t = 30f64.to_radians();
        typed(
            &mut a,
            &format!(
                "SelAll\nShear\n0,0,0\n3,0,0\n{},{},0\n",
                2.0 * t.cos(),
                2.0 * t.sin()
            ),
        );
        assert!(
            said(&a, "Sheared 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let s = summary(&a, o[0]);
        let v = s["volume"].as_f64().unwrap();
        assert!((v - 2.0 * std::f64::consts::PI).abs() < 1e-6, "{s}");
        assert_eq!(s["airtight"], true, "{s}");
        assert_eq!(s["face_types"]["PLANE"], 2, "{s}");
        // Points move along y by tan 30 times x: the circle's top rises to 1 / cos 30.
        let b = bounds(&a, o[0]);
        assert!((b[4] - 1.0 / t.cos()).abs() < 1e-4, "{b:?}");
    }

    fn id_of(a: &App, id: [u8; 16]) -> String {
        a.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id)
            .unwrap()
            .id_string()
    }
    fn centre(b: [f64; 6]) -> [f64; 3] {
        [
            (b[0] + b[3]) / 2.0,
            (b[1] + b[4]) / 2.0,
            (b[2] + b[5]) / 2.0,
        ]
    }
    /// The bounds of every object made after `before`, in the order made.
    fn new_bounds(a: &App, before: &[[u8; 16]]) -> Vec<[f64; 6]> {
        ids(a)
            .into_iter()
            .filter(|i| !before.contains(i))
            .map(|i| bounds(a, i))
            .collect()
    }

    /// A line 10 long and 5 items: the original stays at the start and four copies sit at
    /// 2.5, 5, 7.5 and 10 (equal arc length); one Undo record removes them all.
    #[test]
    fn array_crv_on_a_line_at_equal_lengths_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Circle\n0,2,0\n0.5\n");
        let o = ids(&a);
        let n = undos(&a);
        let path = id_of(&a, o[0]);
        a.scene.selected = vec![1];
        a.sync();
        typed(&mut a, "ArrayCrv\n");
        assert!(said(
            &a,
            "Select path curve near the start end ( Basepoint  SubCrv ):"
        ));
        typed(&mut a, &format!("{path}\n"));
        assert!(said(
            &a,
            "Number of items ( Distance  Orientation=Freeform ):"
        ));
        typed(&mut a, "5\n");
        assert!(
            said(&a, "ArrayCrv: 4 copies along the curve (Freeform)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let c: Vec<[f64; 3]> = new_bounds(&a, &o).into_iter().map(centre).collect();
        assert_eq!(c.len(), 4);
        for (k, x) in [2.5, 5.0, 7.5, 10.0].iter().enumerate() {
            assert!(near(c[k][0], *x) && near(c[k][1], 2.0), "{c:?}");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Items at the Distance prompt goes back to the count: on a 10 line, Distance,
    /// Items, 3 gives copies at 5 and 10 (3 read as a distance would give 3, 6 and 9).
    #[test]
    fn array_crv_items_from_the_distance_prompt() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Circle\n0,2,0\n0.5\n");
        let o = ids(&a);
        let path = id_of(&a, o[0]);
        a.scene.selected = vec![1];
        a.sync();
        typed(&mut a, &format!("ArrayCrv\n{path}\nDistance\n"));
        assert!(
            said(
                &a,
                "Distance between items ( Items  Orientation=Freeform ):"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "Items\n3\n");
        assert!(
            said(&a, "ArrayCrv: 2 copies"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let b = new_bounds(&a, &o);
        assert_eq!(b.len(), 2, "{b:?}");
        assert!(
            near(centre(b[0])[0], 5.0) && near(centre(b[1])[0], 10.0),
            "{b:?}"
        );
    }

    /// A closed circle and 4 items: three copies at 90, 180 and 270 degrees, none doubled
    /// at the seam. Freeform turns a radial line with the tangent; NoRotation does not.
    #[test]
    fn array_crv_on_a_circle_turns_with_freeform_only() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        typed(&mut a, "Line\n2,0,0\n3,0,0\n");
        let o = ids(&a);
        let path = id_of(&a, o[0]);
        a.scene.selected = vec![1];
        a.sync();
        typed(&mut a, &format!("ArrayCrv\n{path}\n4\n"));
        assert!(
            said(&a, "ArrayCrv: 3 copies"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let b = new_bounds(&a, &o);
        assert_eq!(b.len(), 3);
        // The circle starts at (2,0) running counter-clockwise: the copy a quarter round
        // is the radial line from (0,2) to (0,3).
        assert!(near(b[0][0], 0.0) && near(b[0][3], 0.0), "{b:?}");
        assert!(near(b[0][1], 2.0) && near(b[0][4], 3.0), "{b:?}");
        assert!(near(b[1][0], -3.0) && near(b[1][3], -2.0), "{b:?}");
        typed(&mut a, "Undo\n");
        let o = ids(&a);
        a.scene.selected = vec![1];
        a.sync();
        typed(
            &mut a,
            &format!("ArrayCrv\n{path}\nOrientation=NoRotation\n4\n"),
        );
        let b = new_bounds(&a, &o);
        assert_eq!(b.len(), 3);
        assert!(
            near(b[0][0], 0.0) && near(b[0][3], 1.0) && near(b[0][1], 2.0),
            "{b:?}"
        );
        // Three items: the copy a third round (equal ARC LENGTH, not parameter) is the
        // radial line at 120 degrees.
        typed(&mut a, "Undo\n");
        let o = ids(&a);
        a.scene.selected = vec![1];
        a.sync();
        typed(
            &mut a,
            &format!("ArrayCrv\n{path}\nOrientation=Freeform\n3\n"),
        );
        let b = new_bounds(&a, &o);
        assert_eq!(b.len(), 2);
        let h = 3f64.sqrt();
        assert!(near(b[0][0], -1.5) && near(b[0][3], -1.0), "{b:?}");
        assert!(near(b[0][1], h) && near(b[0][4], 1.5 * h), "{b:?}");
    }

    /// Basepoint and Distance: with a base point every station gets a copy; an exact solid
    /// is copied rigidly and stays exact.
    #[cfg(feature = "exact")]
    #[test]
    fn array_crv_basepoint_distance_and_an_exact_solid() {
        let mut a = app();
        cylinder(&mut a);
        typed(&mut a, "Line\n5,0,0\n9,0,0\n");
        let o = ids(&a);
        let path = id_of(&a, o[1]);
        a.scene.selected = vec![0];
        a.sync();
        typed(
            &mut a,
            &format!("ArrayCrv\nBasepoint\n0,0,0\n{path}\nDistance\n2\n"),
        );
        assert!(
            said(&a, "ArrayCrv: 3 copies"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let made: Vec<[u8; 16]> = ids(&a).into_iter().filter(|i| !o.contains(i)).collect();
        assert_eq!(made.len(), 3);
        for (k, x) in [5.0, 7.0, 9.0].iter().enumerate() {
            let c = centre(bounds(&a, made[k]));
            assert!(near(c[0], *x) && near(c[1], 0.0), "{c:?}");
            let s = summary(&a, made[k]);
            assert_eq!(
                s["face_types"],
                serde_json::json!({"CYLINDER": 1, "PLANE": 2}),
                "{s}"
            );
        }
        // The path alone is refused as its own array.
        a.scene.selected = vec![1];
        a.sync();
        typed(&mut a, &format!("ArrayCrv\n{path}\n"));
        assert!(said(&a, "ArrayCrv: no objects to array besides the path"));
    }
}
