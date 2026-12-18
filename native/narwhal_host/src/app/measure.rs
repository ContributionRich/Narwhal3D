//! Measuring and group tools the host runs itself: Length, Area, Volume, AreaCentroid,
//! VolumeCentroid, BoundingBox, Distance, Angle, AddToGroup, RemoveFromGroup,
//! SetGroupName and UngroupAll.
//!
//! Ported from the Python commands (`narwhal3d/commands.py` LengthCmd, AreaCmd, VolumeCmd,
//! _CentroidCmd, BoundingBoxCmd, DistanceCmd, AngleCmd, AddToGroupCmd,
//! RemoveFromGroupCmd, SetGroupNameCmd, UngroupAllCmd): the same prompts and the same
//! report lines (`_measured`, `_centroid_line`, `bounding_boxes.report`).
//!
//! Every number is measured on the EXACT geometry (AGENTS.md rule 0): surfaces, polysurfaces
//! and solids by OCCT's mass properties on the object's exact shape (its master or exact
//! brep form, geometry_core), curves by Gauss-Legendre quadrature on the exact NURBS
//! (pure_core `nurbs_curve_length`). A display mesh is never measured.
//!
//! OURS (intended differences, reported):
//! - Area of a closed planar CURVE is refused by name (the Python Green's-theorem route reads
//!   an openNURBS `Encode()` record the native host does not build yet).
//! - Area/Volume `Units` option, Length `SubCrv`/`SelChain`, Angle `TwoObjects`/`SubCrv`,
//!   RemoveFromGroup `Copy=Yes` and BoundingBox `Output=Curves|Meshes` are refused by name.
//! - Typed object names are not accepted at object prompts (pick or preselect).
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Length,
    Area,
    Volume,
    AreaCentroid,
    VolumeCentroid,
    BoundingBox,
    Distance,
    Angle,
    AddToGroup,
    RemoveFromGroup,
    SetGroupName,
    UngroupAll,
}

const NAMES: [(&str, Tool); 12] = [
    ("Length", Tool::Length),
    ("Area", Tool::Area),
    ("Volume", Tool::Volume),
    ("AreaCentroid", Tool::AreaCentroid),
    ("VolumeCentroid", Tool::VolumeCentroid),
    ("BoundingBox", Tool::BoundingBox),
    ("Distance", Tool::Distance),
    ("Angle", Tool::Angle),
    ("AddToGroup", Tool::AddToGroup),
    ("RemoveFromGroup", Tool::RemoveFromGroup),
    ("SetGroupName", Tool::SetGroupName),
    ("UngroupAll", Tool::UngroupAll),
];

/// A running tool.
pub(super) struct Pending {
    tool: Tool,
    points: Vec<P3>,
    /// The first step's objects (AddToGroup: to add; SetGroupName: whose groups).
    objects: Vec<hd::Id>,
    /// RemoveFromGroup / AddToGroup / SetGroupName: past the first step.
    second: bool,
    /// SetGroupName: a typed group name chose the group.
    typed_group: Option<hd::Id>,
    /// BoundingBox options.
    world: bool,
    cumulative: bool,
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn edited() -> Changed {
    Changed {
        redraw: true,
        geometry: true,
        upload: true,
    }
}

/// Python's `f"{v:.{p}g}"`.
pub(crate) fn fmt_g(v: f64, p: usize) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if !v.is_finite() {
        return format!("{v}");
    }
    let p = p.max(1);
    let e = format!("{:.*e}", p - 1, v);
    let (mant, exp) = e.split_once('e').expect("exponent");
    let exp: i32 = exp.parse().expect("exponent");
    let strip = |s: String| {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    };
    if exp < -4 || exp >= p as i32 {
        let m = strip(mant.to_string());
        format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        strip(format!("{:.*}", (p as i32 - 1 - exp).max(0) as usize, v))
    }
}

/// `commands._err_up`: rounded UP to one significant digit.
fn err_up(err: f64) -> f64 {
    if err <= 0.0 || err.is_nan() {
        return 0.0;
    }
    let step = 10f64.powf(err.log10().floor());
    (err / step - 1e-9).ceil() * step
}

/// `commands._up2`: rounded UP to two significant digits.
fn up2(err: f64) -> f64 {
    if err <= 0.0 || err.is_nan() {
        return 0.0;
    }
    let step = 10f64.powf(err.log10().floor() - 1.0);
    (err / step - 1e-9).ceil() * step
}

/// Python's `f"{v:.0e}"`.
fn fmt_e0(v: f64) -> String {
    let s = format!("{v:.0e}");
    let (m, e) = s.split_once('e').expect("exponent");
    let e: i32 = e.parse().expect("exponent");
    format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
}

/// `commands._measured`: `label = value (+/- err)`, the value one decimal past the error.
pub(crate) fn measured(label: &str, value: f64, err: f64) -> String {
    let err = err.max(value.abs() * 1e-15).max(1e-300);
    let decimals = (1.0 - err.log10().floor()).clamp(0.0, 15.0) as i32;
    let shown = err_up(err + 0.5 * 10f64.powi(-decimals));
    let mut text = format!("{:.*}", decimals as usize, value);
    if text.contains('.') {
        text = text.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    format!("{label} = {text} (+/- {})", fmt_e0(shown))
}

/// `commands._centroid_line`.
pub(crate) fn centroid_line(label: &str, c: P3, err: P3, suffix: &str) -> String {
    let mut n_sig: i32 = 1;
    let mut vals = Vec::new();
    for (v, e) in c.iter().zip(err) {
        let e = e.max(1e-300);
        let v = if v.abs() <= e { 0.0 } else { *v };
        vals.push((v, e));
        if v != 0.0 {
            let mag = v.abs().log10().floor() as i32;
            n_sig = n_sig.max(mag + 1 + (1 - e.log10().floor() as i32));
        }
    }
    let n_sig = n_sig.clamp(1, 15);
    let shown: Vec<f64> = vals
        .iter()
        .map(|&(v, e)| {
            let e = if v != 0.0 {
                e + 0.5 * 10f64.powi(v.abs().log10().floor() as i32 + 1 - n_sig)
            } else {
                e
            };
            up2(e)
        })
        .collect();
    let xyz: Vec<String> = vals
        .iter()
        .map(|(v, _)| fmt_g(*v, n_sig as usize))
        .collect();
    let errs: Vec<String> = shown.iter().map(|e| fmt_g(*e, 2)).collect();
    format!(
        "{label} = {} (+/- {}){suffix}",
        xyz.join(","),
        errs.join(",")
    )
}

/// `f"{v + 0.0:.3f}"`: never `-0.000`.
fn f3(v: f64) -> String {
    let s = format!("{:.3}", v + 0.0);
    if s == "-0.000" {
        "0.000".into()
    } else {
        s
    }
}

/// `bounding_boxes.report`.
pub(crate) fn bbox_report(label: &str, lo: P3, hi: P3) -> String {
    let fmt = |p: P3| format!("({})", p.map(|v| fmt_g(v, 6)).join(", "));
    format!(
        "{label}: min {} max {} size ({} x {} x {})",
        fmt(lo),
        fmt(hi),
        fmt_g(hi[0] - lo[0], 6),
        fmt_g(hi[1] - lo[1], 6),
        fmt_g(hi[2] - lo[2], 6)
    )
}

/// The document unit as measurements print it (`unit_system().lower()`).
fn unit_name(code: u32) -> &'static str {
    match code {
        1 => "microns",
        2 => "millimeters",
        3 => "centimeters",
        4 => "meters",
        5 => "kilometers",
        6 => "microinches",
        7 => "mils",
        8 => "inches",
        9 => "feet",
        10 => "miles",
        14 => "decimeters",
        17 => "yards",
        _ => "",
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Exact `{value, cx, cy, cz, error}` of an OCCT shape: area (`volume` false) or volume.
#[cfg(feature = "exact")]
fn mass(bytes: &[u8], volume: bool) -> Result<[f64; 5], String> {
    extern "C" {
        fn narwhal_geometry_core_volume_properties_v1(
            input: *const u8,
            len: usize,
            eps: f64,
            only_closed: u32,
            out: *mut f64,
        ) -> i32;
        fn narwhal_geometry_core_surface_properties_v1(
            input: *const u8,
            len: usize,
            eps: f64,
            out: *mut f64,
        ) -> i32;
    }
    let mut out = [0f64; 5];
    let status = unsafe {
        if volume {
            narwhal_geometry_core_volume_properties_v1(
                bytes.as_ptr(),
                bytes.len(),
                1e-9,
                1,
                out.as_mut_ptr(),
            )
        } else {
            narwhal_geometry_core_surface_properties_v1(
                bytes.as_ptr(),
                bytes.len(),
                1e-9,
                out.as_mut_ptr(),
            )
        }
    };
    if status != 0 || !out[0].is_finite() {
        return Err(format!("OCCT could not measure it exactly ({status})"));
    }
    Ok(out)
}
#[cfg(not(feature = "exact"))]
fn mass(_: &[u8], _: bool) -> Result<[f64; 5], String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// Exact length of a NURBS curve (pure_core quadrature, `analysis.curve_length`); a
/// polyline is the exact sum of its segments (`LengthCmd._curve_length`).
pub(crate) fn curve_length(c: &NurbsCurve) -> Result<f64, String> {
    if c.order == 2 && !c.rational {
        let p: Vec<P3> = c.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect();
        return Ok(p
            .windows(2)
            .map(|w| dot(sub(w[1], w[0]), sub(w[1], w[0])).sqrt())
            .sum());
    }
    narwhal_pure_core::arclength::nurbs_curve_length(c.order, &c.knots, &c.cvs, c.rational)
        .map_err(|e| format!("{e:?}"))
}

fn closed(c: &NurbsCurve) -> bool {
    let n = c.cvs.len() / 4;
    if n < 2 {
        return false;
    }
    let p = |k: usize| {
        let h = &c.cvs[4 * k..4 * k + 4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    };
    let d = sub(p(0), p(n - 1));
    dot(d, d).sqrt() <= 1e-10
}

impl App {
    /// Starts a measuring or group tool by name.
    pub(super) fn tool_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let (name, tool) = NAMES
            .into_iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let ids = self.selected_ids();
        let mut p = Pending {
            tool,
            points: Vec::new(),
            objects: Vec::new(),
            second: false,
            typed_group: None,
            world: false,
            cumulative: true,
        };
        match tool {
            Tool::Distance | Tool::Angle => {}
            Tool::UngroupAll => return Some(self.ungroup_all(&ids)),
            Tool::RemoveFromGroup if !ids.is_empty() => {
                // Python begin(): the selection names the group, then the objects.
                p.objects = vec![ids[0]];
                p.second = true;
                self.scene.selected.clear();
            }
            Tool::AddToGroup | Tool::SetGroupName if !ids.is_empty() => {
                p.objects = ids;
                p.second = true;
            }
            Tool::Length
            | Tool::Area
            | Tool::Volume
            | Tool::AreaCentroid
            | Tool::VolumeCentroid
            | Tool::BoundingBox
                if !ids.is_empty() =>
            {
                p.objects = ids;
                return Some(self.tool_finish(p));
            }
            _ => {}
        }
        self.tooling = Some(p);
        self.ask_tool();
        Some(quiet())
    }

    fn ask_tool(&mut self) {
        let Some(p) = &self.tooling else { return };
        let n = p.points.len();
        let text = match p.tool {
            Tool::Length => "Select curves to measure:",
            Tool::Area => {
                "Select surfaces, polysurfaces, hatches, closed planar curves or polygon \
                 meshes for area calculation:"
            }
            Tool::Volume => "Solid:",
            Tool::AreaCentroid => {
                "Select surfaces, polysurfaces, meshes or closed planar curves for area \
                 centroid calculation:"
            }
            Tool::VolumeCentroid => "Select solids for volume centroid calculation:",
            Tool::BoundingBox => "Select objects:",
            Tool::Distance if n == 0 => "First point for distance:",
            Tool::Distance => "Second point for distance:",
            Tool::Angle => [
                "Start of first line:",
                "End of first line:",
                "Start of second line:",
                "End of second line:",
            ][n.min(3)],
            Tool::AddToGroup if p.second => "Select group:",
            Tool::AddToGroup => "Select objects to add to group:",
            Tool::RemoveFromGroup if p.second => "Select objects to remove from group:",
            Tool::RemoveFromGroup => "Select group or type its name:",
            Tool::SetGroupName if p.second => "New group name:",
            Tool::SetGroupName => "Select groups to name:",
            Tool::UngroupAll => "",
        };
        self.sync();
        self.hud.cmd.message(text.to_string());
    }

    fn wants_points(&self) -> bool {
        self.tooling
            .as_ref()
            .is_some_and(|p| matches!(p.tool, Tool::Distance | Tool::Angle))
    }

    /// A viewport click: a point (Distance, Angle), a group member (the group steps), or an
    /// object added to the selection (Enter runs the tool on it).
    pub(super) fn tool_click(&mut self, x: f64, y: f64) -> Changed {
        if self.wants_points() {
            return match self.snapped(x, y) {
                Some(s) => self.tool_point(s.point),
                None => Changed::default(),
            };
        }
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let Some(id) = self.scene.doc.objects.get(k as usize).map(|o| hd::Id(o.id)) else {
            return Changed::default();
        };
        let p = self.tooling.as_mut().expect("running");
        let picks_group = matches!(
            (p.tool, p.second),
            (Tool::AddToGroup, true) | (Tool::RemoveFromGroup, false)
        );
        if picks_group {
            return self.tool_group_target(GroupTarget::Member(id));
        }
        if p.tool == Tool::Length {
            // Python: a clicked curve is measured directly.
            let p = self.tooling.take().expect("running");
            return self.tool_finish(Pending {
                objects: vec![id],
                ..p
            });
        }
        if !self.scene.selected.contains(&k) {
            self.scene.selected.push(k);
        }
        self.sync();
        quiet()
    }

    fn tool_point(&mut self, q: P3) -> Changed {
        let Some(p) = self.tooling.as_mut() else {
            return Changed::default();
        };
        // MEASURED (Python AngleCmd): an end ON its start re-asks silently.
        if p.tool == Tool::Angle && p.points.len() % 2 == 1 {
            let s = *p.points.last().expect("start");
            if sub(q, s) == [0.0; 3] {
                self.ask_tool();
                return quiet();
            }
        }
        p.points.push(q);
        let done = match p.tool {
            Tool::Distance => p.points.len() == 2,
            _ => p.points.len() == 4,
        };
        if done {
            let p = self.tooling.take().expect("running");
            return self.tool_finish(p);
        }
        self.ask_tool();
        quiet()
    }

    /// A typed answer: a point, a group name, a new name, an option or Enter.
    pub(super) fn tool_input(&mut self, line: &str) -> Changed {
        let text = line.trim().to_string();
        let Some(p) = self.tooling.as_mut() else {
            return Changed::default();
        };
        let tool = p.tool;
        if matches!(tool, Tool::Distance | Tool::Angle) {
            let v: Vec<f64> = text
                .split(',')
                .filter_map(|t| t.trim().parse().ok())
                .collect();
            if v.len() == text.split(',').count() && (v.len() == 2 || v.len() == 3) {
                return self.tool_point([v[0], v[1], v.get(2).copied().unwrap_or(0.0)]);
            }
            if text.is_empty() {
                return self.tool_cancel();
            }
            let msg = if tool == Tool::Angle
                && ["TwoObjects", "SubCrv"]
                    .iter()
                    .any(|o| o.eq_ignore_ascii_case(&text))
            {
                format!("Angle: {text} is not implemented in the native host yet")
            } else {
                format!("Unknown answer \"{text}\"")
            };
            self.hud.cmd.message(msg);
            return quiet();
        }
        match (tool, p.second) {
            (Tool::AddToGroup, true) if !text.is_empty() => {
                return self.tool_group_target(GroupTarget::Name(text))
            }
            (Tool::RemoveFromGroup, false) if !text.is_empty() => {
                return self.tool_group_target(GroupTarget::Name(text))
            }
            (Tool::SetGroupName, true) => {
                let p = self.tooling.take().expect("running");
                return self.set_group_name(p, &text);
            }
            (Tool::SetGroupName, false) if !text.is_empty() => {
                let a = self.history.authority.as_ref().expect("ensured");
                let m: Vec<hd::Id> = a
                    .doc
                    .groups()
                    .iter()
                    .filter(|g| g.name == text)
                    .map(|g| g.id)
                    .collect();
                let msg = match m.len() {
                    0 => Some("Not a group name.".to_string()),
                    1 => None,
                    n => Some(format!(
                        "SetGroupName: group name {text:?} is ambiguous ({n} matches)"
                    )),
                };
                if let Some(msg) = msg {
                    self.tooling = None;
                    self.hud.cmd.message(msg);
                    self.sync();
                    return quiet();
                }
                let p = self.tooling.as_mut().expect("running");
                p.typed_group = Some(m[0]);
                p.second = true;
                self.ask_tool();
                return quiet();
            }
            (Tool::RemoveFromGroup, true) if text.eq_ignore_ascii_case("Copy=Yes") => {
                self.hud.cmd.message(
                    "RemoveFromGroup: Copy=Yes is not implemented in the native host yet"
                        .to_string(),
                );
                return quiet();
            }
            (Tool::BoundingBox, _) if !text.is_empty() => {
                let t = text.to_ascii_lowercase().replace(' ', "");
                match t.as_str() {
                    "coordinatesystem=world" => p.world = true,
                    "coordinatesystem=cplane" => p.world = false,
                    "cumulative=yes" => p.cumulative = true,
                    "cumulative=no" => p.cumulative = false,
                    "output=solids" => {}
                    "output=curves" | "output=meshes" => {
                        self.hud.cmd.message(format!(
                            "BoundingBox: {text} is not implemented in the native host yet"
                        ));
                        return quiet();
                    }
                    _ => {
                        self.hud.cmd.message(format!("Unknown answer \"{text}\""));
                        return quiet();
                    }
                }
                self.ask_tool();
                return quiet();
            }
            _ if !text.is_empty() => {
                self.hud.cmd.message(format!(
                    "Unknown answer \"{text}\" (typed object names are not accepted here)"
                ));
                return quiet();
            }
            _ => {}
        }
        // Enter: the picked objects end the object step.
        let ids = self.selected_ids();
        if ids.is_empty() {
            return self.tool_cancel();
        }
        let p = self.tooling.as_mut().expect("running");
        match (p.tool, p.second) {
            (Tool::AddToGroup, false) | (Tool::SetGroupName, false) => {
                p.objects = ids;
                p.second = true;
                self.ask_tool();
                quiet()
            }
            _ => {
                let mut p = self.tooling.take().expect("running");
                if p.tool != Tool::RemoveFromGroup {
                    p.objects = ids;
                }
                self.tool_enter_group(p)
            }
        }
    }

    pub(super) fn tool_cancel(&mut self) -> Changed {
        self.tooling = None;
        self.hud.cmd.message("Cancelled".to_string());
        self.sync();
        quiet()
    }

    fn label_of(&self, id: hd::Id) -> String {
        let a = self.history.authority.as_ref().expect("ensured");
        match a.doc.object(id) {
            Some(o) if !o.attributes.name.is_empty() => o.attributes.name.clone(),
            _ => crate::document::Object {
                id: id.0,
                color: [0; 4],
                geometry: Geometry::Point([0.0; 3]),
            }
            .id_string(),
        }
    }

    fn geometry_of(&self, id: hd::Id) -> Option<Geometry> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id.0)
            .map(|o| o.geometry.clone())
    }

    /// The object's exact OCCT shape (master, exact brep form, or a curve's wire).
    fn exact_shape(&self, id: hd::Id) -> Result<std::sync::Arc<[u8]>, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        a.doc
            .exact_shape_of(id)
            .map_err(|e| e.message().to_string())
    }

    /// `(value, centroid, error, centroid error)` of one object, or why not.
    fn measure_one(&self, id: hd::Id, volume: bool) -> Result<(f64, P3, f64), String> {
        match self.geometry_of(id) {
            Some(Geometry::Curve(_)) if volume => return Err("not a solid".into()),
            Some(Geometry::Curve(c)) if closed(&c) => {
                return Err("closed planar curves are not measured in the native host yet".into())
            }
            Some(Geometry::Curve(_)) => return Err("open curve".into()),
            Some(Geometry::Mesh { .. }) => return Err("meshes are not supported yet".into()),
            Some(Geometry::Point(_) | Geometry::Annotation { .. }) | None => {
                return Err("not a surface, polysurface or closed planar curve".into())
            }
            _ => {}
        }
        let bytes = self.exact_shape(id)?;
        if volume {
            let m = hd::Master::measure(bytes.clone()).map_err(|e| e.message().to_string())?;
            if m.summary.get("airtight").and_then(|v| v.as_bool()) != Some(true) {
                return Err("not a closed solid".into());
            }
        }
        let m = mass(&bytes, volume)?;
        // geometry_core mass_report: integration is never claimed exact (MASS_ERR_FLOOR 1e-12).
        Ok((
            m[0].abs(),
            [m[1], m[2], m[3]],
            m[4].abs().max(m[0].abs() * 1e-12),
        ))
    }

    fn tool_finish(&mut self, p: Pending) -> Changed {
        self.sync();
        let unit = {
            let a = self.history.authority.as_ref().expect("ensured");
            unit_name(a.doc.units().0)
        };
        let msg = match p.tool {
            Tool::Distance => {
                let (a, b) = (p.points[0], p.points[1]);
                let [dx, dy, dz] = sub(b, a);
                let d = dot([dx, dy, dz], [dx, dy, dz]).sqrt();
                let xy = if dx != 0.0 || dy != 0.0 {
                    dy.atan2(dx).to_degrees()
                } else {
                    0.0
                };
                let el = if d != 0.0 {
                    dz.atan2(dx.hypot(dy)).to_degrees()
                } else {
                    0.0
                };
                let u = if unit.is_empty() {
                    String::new()
                } else {
                    format!(" {unit}")
                };
                format!(
                    "World angles and deltas: xy = {}  elevation = {}  dx = {}  dy = {}  dz = {}\nDistance = {}{u}",
                    f3(xy), f3(el), f3(dx), f3(dy), f3(dz), f3(d)
                )
            }
            Tool::Angle => {
                let u = sub(p.points[1], p.points[0]);
                let v = sub(p.points[3], p.points[2]);
                let mut deg = 0.0;
                let s = unsafe {
                    narwhal_pure_core::planar_area::narwhal_pure_core_angle_between_v1(
                        u.as_ptr(),
                        v.as_ptr(),
                        &mut deg,
                    )
                };
                if s == 0 {
                    format!("Angle = {}", f3(deg))
                } else {
                    "Angle: a zero-length direction has no angle".to_string()
                }
            }
            Tool::Length => self.length_report(&p.objects, unit),
            Tool::Area => self.area_report(&p.objects, unit),
            Tool::Volume => self.volume_report(p.objects[0]),
            Tool::AreaCentroid | Tool::VolumeCentroid => {
                return self.centroid(&p.objects, p.tool == Tool::VolumeCentroid)
            }
            Tool::BoundingBox => return self.bounding_box(&p),
            Tool::AddToGroup | Tool::RemoveFromGroup | Tool::SetGroupName | Tool::UngroupAll => {
                unreachable!("group tools finish on their own")
            }
        };
        for line in msg.lines() {
            self.hud.cmd.message(line.to_string());
        }
        self.sync();
        quiet()
    }

    fn length_report(&self, ids: &[hd::Id], unit: &str) -> String {
        let mut items = Vec::new();
        let mut notes = Vec::new();
        for id in ids {
            let name = self.label_of(*id);
            if let Some(Geometry::Curve(c)) = self.geometry_of(*id) {
                match curve_length(&c) {
                    Ok(l) => items.push((name, l, closed(&c))),
                    Err(e) => {
                        notes.push(format!("{name}: length cannot be measured exactly ({e})"))
                    }
                }
            }
        }
        let u = if unit.is_empty() {
            String::new()
        } else {
            format!(" {unit}")
        };
        let head = match &items[..] {
            [] if notes.is_empty() => {
                return "No curve selected -- select curves, then press Enter".into()
            }
            [] => None,
            [(name, l, c)] => Some(format!(
                "Length = {}{u}  ({name}{})",
                fmt_g(*l, 10),
                if *c { ", closed" } else { "" }
            )),
            _ => Some(format!(
                "Cumulative length = {}{u} for {} curves",
                fmt_g(items.iter().map(|i| i.1).sum(), 10),
                items.len()
            )),
        };
        head.into_iter().chain(notes).collect::<Vec<_>>().join("\n")
    }

    fn area_report(&self, ids: &[hd::Id], unit: &str) -> String {
        let (mut total, mut err, mut count, mut notes) = (0.0, 0.0, 0, Vec::new());
        for id in ids {
            match self.measure_one(*id, false) {
                Ok((a, _, e)) => {
                    total += a;
                    err += e;
                    count += 1;
                }
                Err(e) if e == "open curve" => {}
                Err(e) => notes.push(format!("{}: {e}", self.label_of(*id))),
            }
        }
        if count == 0 {
            return if notes.is_empty() {
                "Area: no closed objects to measure".into()
            } else {
                notes.join("\n")
            };
        }
        let u = if unit.is_empty() {
            String::new()
        } else {
            format!(" square {unit}")
        };
        let line = if count == 1 {
            measured("Area", total, err) + &u
        } else {
            format!(
                "{}{u} for {count} objects",
                measured("Cumulative Area", total, err)
            )
        };
        std::iter::once(line)
            .chain(notes)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn volume_report(&self, id: hd::Id) -> String {
        let name = self.label_of(id);
        match self.measure_one(id, true) {
            Ok((v, _, e)) => measured("Volume", v, e),
            Err(e) if e == "not a closed solid" => {
                match self.exact_shape(id).and_then(|b| mass(&b, false)) {
                    Ok(m) => format!(
                        "{name} is not a closed solid (open surface area: {})",
                        fmt_g(m[0].abs(), 6)
                    ),
                    Err(e) => format!("{name} is not a closed solid ({e})"),
                }
            }
            Err(e) if e == "not a solid" || e == "open curve" => {
                format!("No solid named {name:?}")
            }
            Err(e) => format!("{name}: {e}"),
        }
    }

    /// AreaCentroid / VolumeCentroid: one point at the combined centroid, ONE Undo step.
    fn centroid(&mut self, ids: &[hd::Id], volume: bool) -> Changed {
        let (label, tag) = if volume {
            ("Volume Centroid", "VolumeCentroid")
        } else {
            ("Area Centroid", "AreaCentroid")
        };
        let mut rows = Vec::new();
        let mut notes = Vec::new();
        for id in ids {
            match self.measure_one(*id, volume) {
                Ok(r) => rows.push(r),
                Err(e) => notes.push(format!("{tag}: {}: {e}", self.label_of(*id))),
            }
        }
        let total: f64 = rows.iter().map(|r| r.0).sum();
        if rows.is_empty() || total <= 0.0 {
            for n in notes {
                self.hud.cmd.message(n);
            }
            if rows.is_empty() {
                self.hud.cmd.message(format!("{tag}: nothing to measure"));
            }
            self.sync();
            return quiet();
        }
        let c = [0, 1, 2].map(|i| rows.iter().map(|r| r.0 * r.1[i]).sum::<f64>() / total);
        // OURS: the centroid error is the relative integration error times the extent.
        let rel: f64 = rows.iter().map(|r| r.2).sum::<f64>() / total;
        let err = c.map(|v| (v.abs().max(1.0) * rel).max(1e-12));
        let suffix = if rows.len() == 1 {
            String::new()
        } else if volume {
            format!(" for {} solids", rows.len())
        } else {
            format!(" for {} objects", rows.len())
        };
        let prefix = if rows.len() == 1 {
            label.to_string()
        } else {
            format!("Cumulative {label}")
        };
        let line = centroid_line(&prefix, c, err, &suffix);
        let done = self.history.add(&mut self.scene.doc, Geometry::Point(c));
        self.scene.rebuild();
        match done {
            Ok(_) => self.hud.cmd.message(line),
            Err(e) => self.hud.cmd.message(format!("{tag}: {e}")),
        }
        for n in notes {
            self.hud.cmd.message(n);
        }
        self.sync();
        edited()
    }

    /// BoundingBox (Output=Solids): the exact world bounds of each object (OCCT), taken
    /// into the CPlane (or World) frame as `bounding_boxes.frame_bounds` does; one exact
    /// box recipe per box, a closed rectangle for a flat one. ONE Undo step.
    fn bounding_box(&mut self, p: &Pending) -> Changed {
        let frame: [P3; 4] = if p.world {
            [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
        } else {
            self.scene.views[self.scene.active].camera.cplane
        };
        let mut measured_boxes: Vec<(String, P3, P3)> = Vec::new();
        for id in &p.objects {
            let a = self.history.authority.as_ref().expect("ensured");
            let b = match a.doc.exact_bounds(*id) {
                Ok(b) => b,
                Err(e) => {
                    self.hud.cmd.message(format!(
                        "BoundingBox: {}: {}",
                        self.label_of(*id),
                        e.message()
                    ));
                    self.sync();
                    return quiet();
                }
            };
            let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
            for k in 0..8 {
                let w = [
                    if k & 1 == 0 { b[0] } else { b[3] },
                    if k & 2 == 0 { b[1] } else { b[4] },
                    if k & 4 == 0 { b[2] } else { b[5] },
                ];
                let d = sub(w, frame[0]);
                for i in 0..3 {
                    let t = dot(d, frame[i + 1]);
                    lo[i] = lo[i].min(t);
                    hi[i] = hi[i].max(t);
                }
            }
            measured_boxes.push((self.label_of(*id), lo, hi));
        }
        let groups: Vec<(P3, P3)> = if p.cumulative {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for (_, l, h) in &measured_boxes {
                for i in 0..3 {
                    lo[i] = lo[i].min(l[i]);
                    hi[i] = hi[i].max(h[i]);
                }
            }
            vec![(lo, hi)]
        } else {
            measured_boxes.iter().map(|(_, l, h)| (*l, *h)).collect()
        };
        let world = |u: f64, v: f64, w: f64| {
            [0, 1, 2].map(|i| frame[0][i] + u * frame[1][i] + v * frame[2][i] + w * frame[3][i])
        };
        let mut made = Vec::new();
        for (lo, hi) in &groups {
            let size = sub(*hi, *lo);
            let tol = 1e-12 * size.iter().fold(1.0f64, |m, v| m.max(v.abs()));
            let thin: Vec<usize> = (0..3).filter(|&i| size[i] <= tol).collect();
            match thin.len() {
                0 => {
                    let o = world(lo[0], lo[1], lo[2]);
                    let m = [
                        frame[1][0],
                        frame[2][0],
                        frame[3][0],
                        o[0],
                        frame[1][1],
                        frame[2][1],
                        frame[3][1],
                        o[1],
                        frame[1][2],
                        frame[2][2],
                        frame[3][2],
                        o[2],
                        0.0,
                        0.0,
                        0.0,
                        1.0,
                    ];
                    let json = serde_json::json!({
                        "kind": "box", "dx": size[0], "dy": size[1], "dz": size[2],
                        "xform": m.to_vec(),
                    });
                    made.push(Geometry::Solid(crate::exact::Source::Recipe(
                        json.to_string(),
                    )));
                }
                1 => {
                    let k = thin[0];
                    let (i, j) = ((k + 1) % 3, (k + 2) % 3);
                    let corner = |a: f64, b: f64| {
                        let mut t = *lo;
                        t[i] = a;
                        t[j] = b;
                        world(t[0], t[1], t[2])
                    };
                    let pts = [
                        corner(lo[i], lo[j]),
                        corner(hi[i], lo[j]),
                        corner(hi[i], hi[j]),
                        corner(lo[i], hi[j]),
                        corner(lo[i], lo[j]),
                    ];
                    made.push(Geometry::Curve(NurbsCurve {
                        order: 2,
                        knots: (0..5).map(f64::from).collect(),
                        cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
                        rational: false,
                    }));
                }
                _ => {
                    self.hud.cmd.message(
                        "BoundingBox: Output=Solids needs a planar or 3D bounding box; \
                         BoundingBox is a line or a point"
                            .to_string(),
                    );
                    self.sync();
                    return quiet();
                }
            }
        }
        let done = self
            .history
            .add_all(&mut self.scene.doc, made, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        match done {
            Ok(names) => {
                for (n, (lo, hi)) in names.iter().zip(&groups) {
                    self.hud.cmd.message(bbox_report(n, *lo, *hi));
                }
            }
            Err(e) => self.hud.cmd.message(format!("BoundingBox: {e}")),
        }
        self.sync();
        edited()
    }

    fn groups_of(&self, id: hd::Id) -> Vec<hd::Id> {
        let a = self.history.authority.as_ref().expect("ensured");
        a.doc
            .object(id)
            .map(|o| o.attributes.groups.clone())
            .unwrap_or_default()
    }

    /// The group a typed name or a picked member names (AddToGroup's second step,
    /// RemoveFromGroup's first).
    fn tool_group_target(&mut self, target: GroupTarget) -> Changed {
        let tool = self.tooling.as_ref().expect("running").tool;
        let cmd = if tool == Tool::AddToGroup {
            "AddToGroup"
        } else {
            "RemoveFromGroup"
        };
        let a = self.history.authority.as_ref().expect("ensured");
        let found: Result<Option<hd::Id>, String> = match &target {
            GroupTarget::Name(n) => {
                let m: Vec<hd::Id> = a
                    .doc
                    .groups()
                    .iter()
                    .filter(|g| &g.name == n)
                    .map(|g| g.id)
                    .collect();
                match m.len() {
                    0 if tool == Tool::AddToGroup => Ok(None),
                    0 => Err(format!("{cmd}: group {n:?} was not found")),
                    1 => Ok(Some(m[0])),
                    k => Err(format!(
                        "{cmd}: group name {n:?} is ambiguous ({k} matches)"
                    )),
                }
            }
            GroupTarget::Member(id) => {
                let g = self.groups_of(*id);
                let name = self.label_of(*id);
                match g.len() {
                    0 if tool == Tool::AddToGroup => {
                        Err(format!("{cmd}: {name:?} is not in a group"))
                    }
                    0 => Err(format!(
                        "{cmd}: {name:?} is not a group or a grouped object"
                    )),
                    1 => Ok(Some(g[0])),
                    k if tool == Tool::AddToGroup => Err(format!(
                        "{cmd}: {name:?} is in {k} groups -- type the group name"
                    )),
                    k => Err(format!(
                        "{cmd}: selected target {name:?} is ambiguous ({k} groups)"
                    )),
                }
            }
        };
        let group = match found {
            Ok(g) => g,
            Err(e) => {
                self.tooling = None;
                self.hud.cmd.message(e);
                self.sync();
                return quiet();
            }
        };
        if tool == Tool::RemoveFromGroup {
            let p = self.tooling.as_mut().expect("running");
            p.typed_group = group;
            p.second = true;
            self.scene.selected.clear();
            self.ask_tool();
            return quiet();
        }
        let p = self.tooling.take().expect("running");
        let name = match target {
            GroupTarget::Name(n) => n,
            GroupTarget::Member(_) => String::new(),
        };
        let objects = p.objects.clone();
        let a = self.history.authority.as_mut().expect("ensured");
        let todo: Vec<hd::Object> = objects
            .iter()
            .filter_map(|id| a.doc.object(*id).cloned())
            .filter(|o| group.is_none_or(|g| !o.attributes.groups.contains(&g)))
            .collect();
        let mut lines = Vec::new();
        if todo.is_empty() {
            lines.push("AddToGroup: all selected objects are already in the group".to_string());
        } else {
            let n = todo.len();
            let done = a.step("AddToGroup", |t| {
                let g = match group {
                    Some(g) => g,
                    None => t.add_group(&name)?,
                };
                for mut o in todo {
                    o.attributes.groups.push(g);
                    t.replace_object(o)?;
                }
                Ok(())
            });
            match done {
                Ok(()) => {
                    if group.is_none() {
                        lines.push(format!("Making a new group called \"{name}\"."));
                    }
                    lines.push(if n == 1 {
                        "Added object to group.".into()
                    } else {
                        format!("Added {n} objects to group.")
                    });
                }
                Err(e) => lines.push(format!("AddToGroup: {e}")),
            }
        }
        self.finish_group_edit(lines)
    }

    fn finish_group_edit(&mut self, lines: Vec<String>) -> Changed {
        let names = self.selection_names();
        let c = self.after_layer_edit(Ok(String::new()));
        for l in lines {
            self.hud.cmd.message(l);
        }
        self.select_names(&names);
        self.sync();
        c
    }

    fn remove_from_group(&mut self, p: Pending) -> Changed {
        let group = p.typed_group.or_else(|| {
            let g = self.groups_of(p.objects[0]);
            (g.len() == 1).then(|| g[0])
        });
        let Some(group) = group else {
            let name = self.label_of(p.objects[0]);
            let g = self.groups_of(p.objects[0]).len();
            return self.finish_group_edit(vec![if g == 0 {
                format!("RemoveFromGroup: {name:?} is not a group or a grouped object")
            } else {
                format!("RemoveFromGroup: selected target {name:?} is ambiguous ({g} groups)")
            }]);
        };
        let ids = self.selected_ids();
        let a = self.history.authority.as_mut().expect("ensured");
        let todo: Vec<hd::Object> = ids
            .iter()
            .filter_map(|id| a.doc.object(*id).cloned())
            .filter(|o| o.attributes.groups.contains(&group))
            .collect();
        if todo.is_empty() {
            return self.finish_group_edit(vec![
                "RemoveFromGroup: no selected objects are in the group".into(),
            ]);
        }
        let n = todo.len();
        let done = a.step("RemoveFromGroup", |t| {
            for mut o in todo {
                o.attributes.groups.retain(|g| *g != group);
                t.replace_object(o)?;
            }
            Ok(())
        });
        self.finish_group_edit(vec![match done {
            Ok(()) => format!("RemoveFromGroup: removed {n} object(s)"),
            Err(e) => format!("RemoveFromGroup: {e}"),
        }])
    }

    fn set_group_name(&mut self, p: Pending, new_name: &str) -> Changed {
        if new_name.is_empty() {
            return self
                .finish_group_edit(vec!["SetGroupName: the group name cannot be blank".into()]);
        }
        let mut selected: Vec<hd::Id> = match p.typed_group {
            Some(g) => vec![g],
            None => p
                .objects
                .iter()
                .flat_map(|id| self.groups_of(*id))
                .collect(),
        };
        selected.dedup();
        let a = self.history.authority.as_mut().expect("ensured");
        // Python sorts group indices: keep the document's group order.
        let order: Vec<hd::Id> = a.doc.groups().iter().map(|g| g.id).collect();
        selected.sort_by_key(|g| order.iter().position(|o| o == g));
        selected.dedup();
        if selected.is_empty() {
            return self
                .finish_group_edit(vec!["SetGroupName: the selection is not in a group".into()]);
        }
        let matches: Vec<hd::Id> = a
            .doc
            .groups()
            .iter()
            .filter(|g| g.name == new_name)
            .map(|g| g.id)
            .collect();
        if matches.len() > 1 {
            return self.finish_group_edit(vec![format!(
                "SetGroupName: group name {new_name:?} is ambiguous ({} matches)",
                matches.len()
            )]);
        }
        if let Some(m) = matches.first() {
            if !selected.contains(m) {
                return self.finish_group_edit(vec![format!(
                    "SetGroupName: group name {new_name:?} already exists"
                )]);
            }
        }
        let survivor = matches.first().copied().unwrap_or(selected[0]);
        if selected.len() == 1
            && a.doc
                .groups()
                .iter()
                .any(|g| g.id == survivor && g.name == new_name)
        {
            return self.finish_group_edit(vec![format!(
                "SetGroupName: group is already named {new_name:?}"
            )]);
        }
        let members: Vec<hd::Object> = a
            .doc
            .objects()
            .filter(|o| o.attributes.groups.iter().any(|g| selected.contains(g)))
            .cloned()
            .collect();
        let n = selected.len();
        let done = a.step("SetGroupName", |t| {
            t.rename_group(survivor, new_name)?;
            for mut o in members {
                o.attributes
                    .groups
                    .retain(|g| !selected.contains(g) || *g == survivor);
                if !o.attributes.groups.contains(&survivor) {
                    o.attributes.groups.push(survivor);
                }
                t.replace_object(o)?;
            }
            Ok(())
        });
        self.finish_group_edit(vec![match done {
            Ok(()) if n == 1 => format!("SetGroupName: renamed group to {new_name:?}"),
            Ok(()) => format!("SetGroupName: combined {n} groups into {new_name:?}"),
            Err(e) => format!("SetGroupName: {e}"),
        }])
    }

    /// UngroupAll: every group connected to the selection's groups (nested/overlapping)
    /// loses all its members, ONE Undo step; silent on success (MEASURED, Python).
    /// Group-table rows are kept, as the Python command keeps them.
    fn ungroup_all(&mut self, ids: &[hd::Id]) -> Changed {
        if ids.is_empty() {
            return self.finish_group_edit(vec![
                "UngroupAll: select the group to ungroup first (nothing is selected)".into(),
            ]);
        }
        let mut active: Vec<hd::Id> = ids.iter().flat_map(|id| self.groups_of(*id)).collect();
        if active.is_empty() {
            return self.finish_group_edit(vec![
                "UngroupAll: the selection is not in any group (nothing to remove)".into(),
            ]);
        }
        let a = self.history.authority.as_mut().expect("ensured");
        loop {
            let before = active.len();
            for o in a.doc.objects() {
                if o.attributes.groups.iter().any(|g| active.contains(g)) {
                    for g in &o.attributes.groups {
                        if !active.contains(g) {
                            active.push(*g);
                        }
                    }
                }
            }
            if active.len() == before {
                break;
            }
        }
        let targets: Vec<hd::Object> = a
            .doc
            .objects()
            .filter(|o| o.attributes.groups.iter().any(|g| active.contains(g)))
            .cloned()
            .collect();
        let done = a.step("UngroupAll", |t| {
            for mut o in targets {
                o.attributes.groups.retain(|g| !active.contains(g));
                t.replace_object(o)?;
            }
            Ok(())
        });
        self.finish_group_edit(match done {
            Ok(()) => Vec::new(),
            Err(e) => vec![format!("UngroupAll: {e}")],
        })
    }

    /// Runs the group tools whose last answer was Enter on a selection.
    pub(super) fn tool_enter_group(&mut self, p: Pending) -> Changed {
        match p.tool {
            Tool::RemoveFromGroup => self.remove_from_group(p),
            _ => self.tool_finish(p),
        }
    }
}

enum GroupTarget {
    Name(String),
    Member(hd::Id),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parity with Python's formatting helpers (values computed with CPython 3.13).
    #[test]
    fn formats_match_python() {
        assert_eq!(fmt_g(12.566370614359172, 10), "12.56637061");
        assert_eq!(fmt_g(5.0, 10), "5");
        assert_eq!(fmt_g(1.5e-7, 6), "1.5e-07");
        assert_eq!(fmt_g(123456789.0, 6), "1.23457e+08");
        assert_eq!(fmt_g(0.0001, 6), "0.0001");
        // Python: _measured / _centroid_line / bounding_boxes.report outputs.
        assert_eq!(measured("Area", 60.0, 1e-12), "Area = 60 (+/- 2e-12)");
        assert_eq!(
            measured("Volume", 5.773502691896258, 1e-9),
            "Volume = 5.7735026919 (+/- 2e-09)"
        );
        assert_eq!(
            measured("Area", 12.566370614359172, 4.8e-6),
            "Area = 12.5663706 (+/- 5e-06)"
        );
        assert_eq!(
            bbox_report("B", [0.0, 0.0, 0.0], [2.0, 3.0, 4.0]),
            "B: min (0, 0, 0) max (2, 3, 4) size (2 x 3 x 4)"
        );
        assert_eq!(
            centroid_line("Area Centroid", [1.0, 2.0, 0.0], [1e-12; 3], ""),
            "Area Centroid = 1,2,0 (+/- 1.1e-12,1.1e-12,1e-12)"
        );
        assert_eq!(
            centroid_line(
                "Volume Centroid",
                [1.5, -2.25, 3.125],
                [2e-9, 1e-9, 3e-10],
                " for 2 solids"
            ),
            "Volume Centroid = 1.5,-2.25,3.125 (+/- 2.1e-09,1.1e-09,3.1e-10) for 2 solids"
        );
        assert_eq!(f3(-0.0), "0.000");
    }

    use super::super::tests::{app, typed};

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn select(a: &mut App, ks: &[u32]) {
        a.scene.selected = ks.to_vec();
        a.sync();
    }

    /// Python DistanceCmd's two report lines for w0,0,0 -> w3,4,0 (MEASURED there).
    #[test]
    fn distance_reports_like_python() {
        let mut a = app();
        typed(&mut a, "Distance\n0,0,0\n3,4,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("First point for distance:"), "{t}");
        assert!(t.contains("Second point for distance:"), "{t}");
        assert!(t.contains(
            "World angles and deltas: xy = 53.130  elevation = 0.000  dx = 3.000  dy = 4.000  dz = 0.000"
        ), "{t}");
        assert!(said(&a, "Distance = 5.000"), "{t}");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Python AngleCmd: four points, "Angle = 90.000"; an end on its start re-asks.
    #[test]
    fn angle_reports_like_python() {
        let mut a = app();
        typed(&mut a, "Angle\n0,0,0\n0,0,0\n1,0,0\n0,0,0\n1,1,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Angle = 45.000"), "{t}");
        assert_eq!(t.matches("End of first line:").count(), 2, "{t}");
    }

    /// Python LengthCmd: one curve "Length = v units  (name)"; several the cumulative line.
    #[test]
    fn length_is_exact() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Circle\n0,0,0\n2\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        select(&mut a, &[1]);
        typed(&mut a, "Length\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Length = 12.56637061"), "{t}");
        assert!(t.contains(", closed)"), "{t}");
        select(&mut a, &[0, 1]);
        typed(&mut a, "Length\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Cumulative length = 16.56637061"), "{t}");
        assert!(t.contains(" for 2 curves"), "{t}");
    }

    /// Area, Volume, VolumeCentroid and BoundingBox of an exact cylinder r=2 h=5, measured
    /// by OCCT on the exact solid (not its display mesh).
    #[cfg(feature = "exact")]
    #[test]
    fn solid_measurements_are_exact() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        select(&mut a, &[0]);
        typed(&mut a, "Volume\n");
        let t = a.hud.cmd.transcript().join("\n");
        let pi = std::f64::consts::PI;
        fn num(a: &App, prefix: &str) -> f64 {
            let l = a
                .hud
                .cmd
                .transcript()
                .iter()
                .rev()
                .find(|l| l.starts_with(prefix))
                .cloned()
                .unwrap_or_else(|| panic!("{prefix}: {:?}", a.hud.cmd.transcript()));
            l[prefix.len()..]
                .split_whitespace()
                .next()
                .unwrap()
                .parse()
                .unwrap()
        }
        assert!((num(&a, "Volume = ") - 20.0 * pi).abs() < 1e-6, "{t}");
        select(&mut a, &[0]);
        typed(&mut a, "Area\n");
        assert!((num(&a, "Area = ") - 28.0 * pi).abs() < 1e-6);
        let u = undos(&a);
        select(&mut a, &[0]);
        typed(&mut a, "VolumeCentroid\n");
        assert_eq!(undos(&a), u + 1);
        let Geometry::Point(c) = a.scene.doc.objects.last().unwrap().geometry else {
            panic!("no centroid point")
        };
        assert!(
            (c[0]).abs() < 1e-9 && (c[1]).abs() < 1e-9 && (c[2] - 2.5).abs() < 1e-9,
            "{c:?}"
        );
        select(&mut a, &[0]);
        typed(&mut a, "BoundingBox\n");
        assert_eq!(undos(&a), u + 2);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("min (-2, -2, 0) max (2, 2, 5) size (4 x 4 x 5)"),
            "{t}"
        );
        let Geometry::Solid(crate::exact::Source::Recipe(j)) =
            &a.scene.doc.objects.last().unwrap().geometry
        else {
            panic!("no box")
        };
        assert!(j.contains("\"box\""), "{j}");
    }

    /// AddToGroup (a new name makes the group), RemoveFromGroup, SetGroupName and
    /// UngroupAll, ONE Undo step each, with Python's report lines.
    #[test]
    fn group_tools() {
        let mut a = app();
        for k in 0..3 {
            typed(&mut a, &format!("Line\n0,{k},0\n4,{k},0\n"));
        }
        let groups = |a: &App, k: usize| {
            let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(id)
                .unwrap()
                .attributes
                .groups
                .len()
        };
        let u = undos(&a);
        select(&mut a, &[0, 1]);
        typed(&mut a, "AddToGroup\nParts\n");
        assert!(said(&a, "Making a new group called \"Parts\"."));
        assert!(said(&a, "Added 2 objects to group."));
        assert_eq!(undos(&a), u + 1);
        assert_eq!((groups(&a, 0), groups(&a, 1), groups(&a, 2)), (1, 1, 0));
        select(&mut a, &[2]);
        typed(&mut a, "AddToGroup\nParts\n");
        assert!(said(&a, "Added object to group."));
        select(&mut a, &[]);
        typed(&mut a, "RemoveFromGroup\nParts\n");
        select(&mut a, &[2]);
        typed(&mut a, "\n");
        assert!(
            said(&a, "RemoveFromGroup: removed 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(groups(&a, 2), 0);
        select(&mut a, &[0]);
        typed(&mut a, "SetGroupName\nBolts\n");
        assert!(said(&a, "SetGroupName: renamed group to \"Bolts\""));
        let names: Vec<String> = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .groups()
            .iter()
            .map(|g| g.name.clone())
            .collect();
        assert!(names.contains(&"Bolts".to_string()), "{names:?}");
        select(&mut a, &[0]);
        typed(&mut a, "UngroupAll\n");
        assert_eq!((groups(&a, 0), groups(&a, 1)), (0, 0));
    }

    /// Orient / Orient3Pt run natively (command_core) and move the line exactly, ONE Undo.
    #[test]
    fn orient_moves_exactly() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        select(&mut a, &[0]);
        let u = undos(&a);
        typed(&mut a, "Orient\n0,0,0\n4,0,0\n1,1,0\n1,5,0\n");
        assert_eq!(undos(&a), u + 1, "{:?}", a.hud.cmd.transcript());
        assert!(
            said(&a, "Oriented 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        let p: Vec<f64> = c.cvs.clone();
        let want = [1.0, 1.0, 0.0, 1.0, 1.0, 5.0, 0.0, 1.0];
        assert!(
            p.iter().zip(want).all(|(x, y)| (x - y).abs() < 1e-12),
            "{p:?}"
        );
        select(&mut a, &[0]);
        typed(
            &mut a,
            "Orient3Pt\n1,1,0\n1,5,0\n0,1,0\n0,0,0\n0,4,0\n0,0,1\n",
        );
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        let want = [0.0, 0.0, 0.0, 1.0, 0.0, 4.0, 0.0, 1.0];
        assert!(
            c.cvs.iter().zip(want).all(|(x, y)| (x - y).abs() < 1e-12),
            "{:?}",
            c.cvs
        );
    }
}
