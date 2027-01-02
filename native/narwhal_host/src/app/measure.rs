//! Measuring and group tools the host runs itself: Length, Area, Volume, AreaCentroid,
//! VolumeCentroid, BoundingBox, Distance, Angle, AddToGroup, RemoveFromGroup,
//! SetGroupName and UngroupAll.
//!
//! Ported from the Python commands (`narwhal3d/commands.py` LengthCmd, AreaCmd, VolumeCmd,
//! _CentroidCmd, BoundingBoxCmd, DistanceCmd, AngleCmd, AddToGroupCmd,
//! RemoveFromGroupCmd, SetGroupNameCmd, UngroupAllCmd): the same prompts and the same
//! report lines (`_measured`, `_centroid_line`, `bounding_boxes.report`).
//!
//! Every number is measured on the EXACT geometry (the exact-geometry rule): surfaces, polysurfaces
//! and solids by OCCT's mass properties on the object's exact shape (its master or exact
//! brep form, geometry_core), curves by Gauss-Legendre quadrature on the exact NURBS
//! (pure_core `nurbs_curve_length`). A display mesh is never measured.
//!
//! OURS (intended differences, reported):
//! - Typed object names match the object's name, else its id string (the native host has no
//!   Python display names).
//! - BoundingBox Output=Curves groups its rectangles in a second Undo step after the add.
//! - Angle `SubCrv`: the start and the end of the part are the two points of the line.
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
    ChangeDegree,
    ReducePolyline,
    Rebuild,
    Intersect,
    Project,
    CrvStart,
    CrvEnd,
    ExtractControlPolygon,
    ExtractPt,
    ClearUndo,
    AreaMoments,
    VolumeMoments,
    Hydrostatics,
    Domain,
    /// Hatch's curve selection when nothing is preselected (annot.rs makes the hatch).
    Hatch,
}

const NAMES: &[(&str, Tool)] = &[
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
    ("ChangeDegree", Tool::ChangeDegree),
    ("ReducePolyline", Tool::ReducePolyline),
    ("Rebuild", Tool::Rebuild),
    ("Intersect", Tool::Intersect),
    ("Project", Tool::Project),
    ("CrvStart", Tool::CrvStart),
    ("CrvEnd", Tool::CrvEnd),
    ("ExtractControlPolygon", Tool::ExtractControlPolygon),
    ("ExtractPt", Tool::ExtractPt),
    ("ClearUndo", Tool::ClearUndo),
    ("VolumeMoments", Tool::VolumeMoments),
    ("Hydrostatics", Tool::Hydrostatics),
    ("Domain", Tool::Domain),
    ("AreaMoments", Tool::AreaMoments),
    ("Hatch", Tool::Hatch),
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
    /// BoundingBox `Output`: "Solids", "Curves", "Meshes" or "None" (report only).
    output: &'static str,
    /// RemoveFromGroup, Intersect and ReducePolyline `Copy` (ReducePolyline: Yes adds
    /// the reduced polylines and keeps the input).
    copy: bool,
    /// Angle `TwoObjects`.
    two_objects: bool,
    /// Object names typed at an object-set prompt (Python `_pending_multi`).
    typed: Vec<String>,
    /// Rebuild's options.
    rebuild: RebuildOptions,
    /// Project `Direction=View` (sticky) and `DeleteInput`.
    view: bool,
    delete_input: bool,
    /// `OutputLayer` (Project: Current / Input / TargetObject / a layer name;
    /// ExtractPt, ExtractControlPolygon: Current / Input).
    output_layer: String,
    /// Project `Loose` (a second "Target surface:" step).
    loose: bool,
    /// Intersect `SubCrv` (MEASURED in VM 2026-12-18): `subcrv` at the
    /// selection prompt enters the sub-curve picker instead of the refusal it
    /// used to give. Stage 1 picks the source curve; the documented Start/End
    /// picks (subcrv.htm) then cut the exact span, which joins the object set
    /// as an ephemeral input -- the source is only READ ("temporarily
    /// shorten"). Re-typing `SubCrv` restarts the picker (OURS: one sub-curve
    /// at a time).
    subcrv: bool,
    /// The picker's source curve, once picked (stage 2 begins).
    subcrv_source: Option<hd::Id>,
    /// The picker's Start/End picks (at most two while the picker is open).
    subcrv_points: Vec<P3>,
    /// The exact span is cut from the source: an ephemeral Intersect input,
    /// never a document object.
    subcrv_span: Option<NurbsCurve>,
    /// The curve the pending span was cut from (ExtractPt `OutputLayer=Input` puts the
    /// span's points on its layer).
    subcrv_span_source: Option<hd::Id>,
    /// A clicked (bare) option that takes a value: the next answer is its value
    /// (`Name <current> ( choices ):`), Enter keeps the current one.
    value_for: Option<&'static str>,
    /// Length `SelChain`: picking the chain's curve, with its options.
    chain: Option<super::sel_chain::Options>,
    /// ChangeDegree `Deformable` (Yes: simple interior knots, the shape may change;
    /// No: a raise keeps the exact geometry).
    deformable: bool,
}

/// Rebuild's options (Python RebuildCmd.options; not sticky).
#[derive(Clone, Debug)]
struct RebuildOptions {
    point_count: [Option<i64>; 3],
    degree: [Option<i64>; 3],
    /// `_last_set` / `_last_set_u` / `_last_set_v` is PointCount.
    last_point_count: [bool; 3],
    delete_input: bool,
    current_layer: bool,
    preserve_tangents: bool,
}

impl Default for RebuildOptions {
    fn default() -> Self {
        RebuildOptions {
            point_count: [None; 3],
            degree: [None; 3],
            last_point_count: [false; 3],
            delete_input: true,
            current_layer: false,
            preserve_tangents: false,
        }
    }
}

impl Tool {
    fn name(self) -> &'static str {
        NAMES.iter().find(|(_, t)| *t == self).expect("named").0
    }
    /// Python `cancel_on_empty_set`.
    fn cancels_on_empty_set(self) -> bool {
        matches!(
            self,
            Tool::Area
                | Tool::BoundingBox
                | Tool::Rebuild
                | Tool::AddToGroup
                | Tool::RemoveFromGroup
                | Tool::SetGroupName
                | Tool::ChangeDegree
                | Tool::ReducePolyline
                | Tool::Intersect
                | Tool::CrvStart
                | Tool::CrvEnd
                | Tool::ExtractControlPolygon
                | Tool::ExtractPt
                | Tool::AreaMoments
                | Tool::VolumeMoments
                | Tool::Hydrostatics
                | Tool::Domain
                | Tool::Hatch
        )
    }
}

impl Pending {
    fn new(tool: Tool) -> Self {
        Pending {
            tool,
            points: Vec::new(),
            objects: Vec::new(),
            second: false,
            typed_group: None,
            world: false,
            cumulative: true,
            output: "Solids",
            copy: false,
            two_objects: false,
            typed: Vec::new(),
            rebuild: RebuildOptions::default(),
            view: super::project::VIEW_DIRECTION.with(|v| v.get()),
            delete_input: false,
            output_layer: "Current".into(),
            loose: false,
            subcrv: false,
            subcrv_source: None,
            subcrv_points: Vec::new(),
            subcrv_span: None,
            subcrv_span_source: None,
            value_for: None,
            chain: None,
            deformable: false,
        }
    }
}

thread_local! {
    /// Area's sticky `Units` choice (Python `AreaCmd._sticky_units`), on the UI thread.
    static AREA_UNITS: std::cell::Cell<&'static str> = const { std::cell::Cell::new("ModelUnits") };
    /// Volume's sticky `Units` choice (the same choices as Area, Liter included).
    static VOLUME_UNITS: std::cell::Cell<&'static str> = const { std::cell::Cell::new("ModelUnits") };
    /// Length's sticky `Units` choice (MEASURED help: "Set the units for the length display").
    static LENGTH_UNITS: std::cell::Cell<&'static str> = const { std::cell::Cell::new("ModelUnits") };
    /// Distance's sticky `Units` choice (MEASURED help: "... for the distance display").
    static DISTANCE_UNITS: std::cell::Cell<&'static str> = const { std::cell::Cell::new("ModelUnits") };
}

/// Area's `Units` choices (Python `AreaCmd.UNIT_CHOICES`) with their plural names and
/// metres per unit.
pub(super) const AREA_UNIT_CHOICES: [(&str, &str, f64); 14] = [
    ("ModelUnits", "", 0.0),
    ("Micron", "microns", 1e-6),
    ("Millimeter", "millimeters", 1e-3),
    ("Centimeter", "centimeters", 1e-2),
    ("Liter", "", 0.0),
    ("Decimeter", "decimeters", 1e-1),
    ("Meter", "meters", 1.0),
    ("Kilometer", "kilometers", 1e3),
    ("Microinch", "microinches", 2.54e-8),
    ("Mil", "mils", 2.54e-5),
    ("Inch", "inches", 0.0254),
    ("Foot", "feet", 0.3048),
    ("Yard", "yards", 0.9144),
    ("Mile", "miles", 1609.344),
];

type UnitsCell = std::thread::LocalKey<std::cell::Cell<&'static str>>;

/// The sticky `Units` choice of `tool` (Area, Volume, Length, Distance).
fn units_cell(tool: Tool) -> &'static UnitsCell {
    match tool {
        Tool::Volume => &VOLUME_UNITS,
        Tool::Length => &LENGTH_UNITS,
        Tool::Distance => &DISTANCE_UNITS,
        _ => &AREA_UNITS,
    }
}

/// A length `Units` answer: one of the choices, never Liter (a volume unit).
fn length_unit(v: &str) -> Result<&'static str, String> {
    match AREA_UNIT_CHOICES
        .iter()
        .find(|c| c.0.eq_ignore_ascii_case(v))
    {
        Some(("Liter", ..)) => Err("Liter is a volume unit, not a length unit".into()),
        Some((name, ..)) => Ok(name),
        None => Err(format!("Unknown answer \"Units={v}\"")),
    }
}

/// Metres per document unit (openNURBS unit codes), 0 when unknown.
pub(super) fn meters_per_unit(code: u32) -> f64 {
    match code {
        1 => 1e-6,
        2 => 1e-3,
        3 => 1e-2,
        4 => 1.0,
        5 => 1e3,
        6 => 2.54e-8,
        7 => 2.54e-5,
        8 => 0.0254,
        9 => 0.3048,
        10 => 1609.344,
        14 => 1e-1,
        17 => 0.9144,
        _ => 0.0,
    }
}

/// `name=value` or a bare option name, split.
fn option_parts(text: &str) -> (String, Option<String>) {
    match text.split_once('=') {
        Some((n, v)) => (n.trim().to_string(), Some(v.trim().to_string())),
        None => (text.trim().to_string(), None),
    }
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
pub(super) fn unit_name(code: u32) -> &'static str {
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

/// `occt_backend.mass_properties` (geometry_core `mass_properties_v1`, the route the Python
/// commands measure through): `[value, value_err, cx, cy, cz, cx_err, cy_err, cz_err]` of
/// the area (`volume` false) or the volume.
#[cfg(feature = "exact")]
fn mass(bytes: &[u8], volume: bool) -> Result<[f64; 8], String> {
    extern "C" {
        fn narwhal_geometry_core_mass_properties_v1(
            input: *const u8,
            len: usize,
            solid: u32,
            out: *mut f64,
        ) -> i64;
    }
    let mut out = [f64::NAN; 17];
    let status = unsafe {
        narwhal_geometry_core_mass_properties_v1(
            bytes.as_ptr(),
            bytes.len(),
            u32::from(volume),
            out.as_mut_ptr(),
        )
    };
    let half = if volume { 9 } else { 1 };
    let row: [f64; 8] = std::array::from_fn(|i| out[half + i]);
    if status != 0 || !row.iter().all(|v| v.is_finite()) {
        return Err(format!("OCCT could not measure it exactly ({status})"));
    }
    Ok(row)
}
#[cfg(not(feature = "exact"))]
fn mass(_: &[u8], _: bool) -> Result<[f64; 8], String> {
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

pub(super) fn closed(c: &NurbsCurve) -> bool {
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

/// Python `AngleCmd._direction`: a line's start->end vector, a single planar surface's
/// normal, or None.
fn direction(g: &Geometry) -> Option<P3> {
    match g {
        Geometry::Curve(c) => {
            let p: Vec<P3> = c
                .cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect();
            let (a, b) = (*p.first()?, *p.last()?);
            let d = sub(b, a);
            let len = dot(d, d).sqrt();
            if len <= 0.0 {
                return None;
            }
            let linear = p.iter().all(|q| {
                let w = sub(*q, a);
                let t = dot(w, d) / (len * len);
                let off = sub(w, d.map(|v| v * t));
                dot(off, off).sqrt() <= 1e-10 * len.max(1.0)
            });
            linear.then_some(d)
        }
        Geometry::Brep { faces, .. } if faces.len() == 1 && faces[0].planar => {
            let s = &faces[0].surface;
            let cv = |i: usize, j: usize| {
                let h = &s.cvs[(i * s.count[1] + j) * 4..][..4];
                [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
            };
            let o = cv(0, 0);
            let du = sub(cv(s.count[0] - 1, 0), o);
            let dv = sub(cv(0, s.count[1] - 1), o);
            let n = [
                du[1] * dv[2] - du[2] * dv[1],
                du[2] * dv[0] - du[0] * dv[2],
                du[0] * dv[1] - du[1] * dv[0],
            ];
            (dot(n, n) > 0.0).then_some(n)
        }
        _ => None,
    }
}

/// Rebuild's option names (Python RebuildCmd.options), index into the count/degree pairs.
const REBUILD_OPTIONS: [&str; 9] = [
    "PointCount",
    "Degree",
    "PointCountU",
    "PointCountV",
    "DegreeU",
    "DegreeV",
    "DeleteInput",
    "CurrentLayer",
    "PreserveTangents",
];

/// A Rebuild option answer (`Name=value` or a bare toggle), or None.
fn rebuild_option(text: &str) -> Option<(String, Option<String>)> {
    let (n, v) = option_parts(text);
    REBUILD_OPTIONS
        .iter()
        .find(|o| o.eq_ignore_ascii_case(&n))
        .map(|o| (o.to_string(), v))
}

/// Python `RebuildCmd.on_option_set` (and the toggles): the message to show, if any.
fn apply_rebuild_option(o: &mut RebuildOptions, name: &str, value: Option<&str>) -> Option<String> {
    let toggle = |v: Option<&str>, cur: bool| match v.map(|v| v.to_ascii_lowercase()) {
        Some(v) => matches!(v.as_str(), "yes" | "true" | "on"),
        None => !cur,
    };
    match name {
        "DeleteInput" => {
            o.delete_input = toggle(value, o.delete_input);
            return None;
        }
        "CurrentLayer" => {
            o.current_layer = toggle(value, o.current_layer);
            return None;
        }
        "PreserveTangents" => {
            o.preserve_tangents = toggle(value, o.preserve_tangents);
            return None;
        }
        _ => {}
    }
    let (k, is_count, count_key, deg_key) = match name {
        "PointCount" => (0, true, "PointCount", "Degree"),
        "Degree" => (0, false, "PointCount", "Degree"),
        "PointCountU" => (1, true, "PointCountU", "DegreeU"),
        "DegreeU" => (1, false, "PointCountU", "DegreeU"),
        "PointCountV" => (2, true, "PointCountV", "DegreeV"),
        _ => (2, false, "PointCountV", "DegreeV"),
    };
    let v: Option<f64> = value.and_then(|v| v.trim().parse().ok());
    let Some(v) = v.filter(|v| v.fract() == 0.0 && *v >= 1.0) else {
        if is_count {
            o.point_count[k] = None;
        } else {
            o.degree[k] = None;
        }
        return Some(format!(
            "Rebuild: {name} must be a whole number of at least 1"
        ));
    };
    if !is_count && v > narwhal_pure_core::rebuild_curve::MAX_DEGREE as f64 {
        o.degree[k] = None;
        return Some(format!(
            "Rebuild: degree can be at most {}",
            narwhal_pure_core::rebuild_curve::MAX_DEGREE
        ));
    }
    let v = v as i64;
    if is_count {
        o.point_count[k] = Some(v);
    } else {
        o.degree[k] = Some(v);
    }
    o.last_point_count[k] = is_count;
    if let (Some(n), Some(p)) = (o.point_count[k], o.degree[k]) {
        let (n2, p2) = narwhal_pure_core::rebuild_curve::normalize_counts(n, p, is_count);
        o.point_count[k] = Some(n2 as i64);
        o.degree[k] = Some(p2 as i64);
        if (n2 as i64, p2 as i64) != (n, p) {
            return Some(format!(
                "Rebuild: {count_key}={n2} {deg_key}={p2} (Point count = Degree + 1, kept automatically)"
            ));
        }
    }
    Some(format!("Rebuild: {name}={v}"))
}

/// `RebuildCmd._own_counts`: the curve's point count ("one less point" when closed) and
/// degree.
fn own_counts(c: &NurbsCurve) -> (usize, usize) {
    let n = c.cvs.len() / 4;
    let p = c.order - 1;
    if !closed(c) {
        return (n, p);
    }
    // Periodic: the first p CVs repeat at the end.
    let periodic =
        n > p && (0..p * 4).all(|i| (c.cvs[i] - c.cvs[(n - p) * 4 + i]).abs() <= 1e-12) && p > 1;
    (n - if periodic { p } else { 1 }, p)
}

/// Is the surface closed in direction `k` (its first and last CV rows coincide)?
fn closed_dir(s: &crate::document::NurbsSurface, k: usize) -> bool {
    let cv = |i: usize, j: usize| {
        let h = &s.cvs[(i * s.count[1] + j) * 4..][..4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    };
    let (nu, nv) = (s.count[0], s.count[1]);
    if k == 0 {
        (0..nv).all(|j| {
            let d = sub(cv(0, j), cv(nu - 1, j));
            dot(d, d).sqrt() <= 1e-10
        })
    } else {
        (0..nu).all(|i| {
            let d = sub(cv(i, 0), cv(i, nv - 1));
            dot(d, d).sqrt() <= 1e-10
        })
    }
}

impl App {
    /// Starts a measuring or group tool by name.
    pub(super) fn tool_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let &(name, tool) = NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let ids = self.selected_ids();
        let mut p = Pending::new(tool);
        match tool {
            Tool::Distance | Tool::Angle => {}
            Tool::UngroupAll => return Some(self.ungroup_all(&ids)),
            // Python ClearUndoCmd.begin: nothing to clear asks nothing.
            Tool::ClearUndo if !self.history.can_undo() && !self.history.can_redo() => {
                self.hud
                    .cmd
                    .message("No undo history to clear.".to_string());
                self.sync();
                return Some(quiet());
            }
            Tool::ClearUndo => {}
            Tool::RemoveFromGroup if !ids.is_empty() => {
                // Python begin(): the selection names the group, then the objects.
                p.objects = vec![ids[0]];
                p.second = true;
                self.scene.selected.clear();
            }
            Tool::ChangeDegree | Tool::ReducePolyline if !ids.is_empty() => {
                p.objects = ids;
                p.second = true;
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
            | Tool::Intersect
            | Tool::Project
            | Tool::CrvStart
            | Tool::CrvEnd
            | Tool::ExtractControlPolygon
            | Tool::ExtractPt
            | Tool::AreaMoments
            | Tool::VolumeMoments
            | Tool::Domain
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
        if let Some(text) = self.tool_option_prompt() {
            self.sync();
            self.hud.cmd.message(text);
            return;
        }
        let Some(p) = &self.tooling else { return };
        let n = p.points.len();
        let text = match p.tool {
            _ if p.subcrv && p.subcrv_source.is_none() => "Select curve to temporarily shorten:",
            _ if p.subcrv && p.subcrv_points.is_empty() => "Start of curve:",
            _ if p.subcrv => "End of curve:",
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
            Tool::Angle if p.two_objects => {
                "Select two planar surfaces or lines to measure the angle between them:"
            }
            Tool::Angle => [
                "Start of first line:",
                "End of first line:",
                "Start of second line:",
                "End of second line:",
            ][n.min(3)],
            Tool::AddToGroup if p.second => "Select group:",
            Tool::AddToGroup => "Select objects to add to group:",
            // Both steps take the Copy option; the prompt shows it.
            Tool::RemoveFromGroup => {
                let what = if p.second {
                    "Select objects to remove from group"
                } else {
                    "Select group or type its name"
                };
                let t = format!("{what} ( Copy={} ):", if p.copy { "Yes" } else { "No" });
                self.sync();
                self.hud.cmd.message(t);
                return;
            }
            Tool::SetGroupName if p.second => "New group name:",
            Tool::SetGroupName => "Select groups to name:",
            Tool::UngroupAll => "",
            Tool::Rebuild => "Select curves or surfaces to rebuild:",
            // The prompt names its default: the first curve's current degree (Enter
            // keeps it), so the step never waits behind a bare "Degree:".
            Tool::ChangeDegree if p.second => {
                let deformable = if p.deformable { "Yes" } else { "No" };
                let t = match self.change_degree_default() {
                    Some(d) => format!("Degree <{d}> ( Deformable={deformable} ):"),
                    None => format!("Degree ( Deformable={deformable} ):"),
                };
                self.sync();
                self.hud.cmd.message(t);
                return;
            }
            Tool::ChangeDegree => "Select the objects ( SubCrv ):",
            // NEW (OURS prompts, #1210).
            Tool::ReducePolyline if p.second => {
                let tolerance = fmt_g(self.document_tolerance(), 6);
                let copy = if p.copy { "Yes" } else { "No" };
                self.sync();
                self.hud
                    .cmd
                    .message(format!("Tolerance <{tolerance}> ( Copy={copy} ):"));
                return;
            }
            Tool::ReducePolyline => "Select polylines to reduce:",
            Tool::Hydrostatics => {
                self.sync();
                self.hud.cmd.message(super::moments::hydro_prompt());
                return;
            }
            // Intersect `SubCrv` picker prompts. "Select curve to temporarily
            // shorten:" is the VM-measured wording (2026-12-18); Start/End are
            // the documented subcrv.htm mechanism (the VM flow stopped at the
            // first prompt).
            Tool::Intersect => "Select objects to intersect:",
            Tool::ClearUndo => {
                "Clear all undo and redo history? This cannot be undone. (Yes/No) <No>:"
            }
            Tool::Project if p.second => "Target surface:",
            Tool::Project => "Select curves and points to project:",
            Tool::CrvStart | Tool::CrvEnd => "Select curves:",
            // The prompt shows the OutputLayer option it takes (Current or Input).
            Tool::ExtractControlPolygon | Tool::ExtractPt => {
                let what = if p.tool == Tool::ExtractPt {
                    "Select curves, surfaces, or meshes"
                } else {
                    "Select curves or surfaces"
                };
                let t = if p.tool == Tool::ExtractPt {
                    format!("{what} ( OutputLayer={}  SubCrv ):", p.output_layer)
                } else {
                    format!("{what} ( OutputLayer={} ):", p.output_layer)
                };
                self.sync();
                self.hud.cmd.message(t);
                return;
            }
            Tool::Domain => "Select curve or surface ( SubCrv ):",
            Tool::Hatch => "Select closed planar curves:",
            Tool::VolumeMoments => {
                "Select closed surfaces, polysurfaces, or meshes for volume moments calculation:"
            }
            Tool::AreaMoments => {
                "Select surfaces, polysurfaces, meshes or closed planar curves for area moments \
                 calculation:"
            }
        };
        self.sync();
        self.hud.cmd.message(text.to_string());
    }

    /// The step prompt of a tool whose step has options (or a pending option value),
    /// with every option and its current value shown and clickable. `None`: the plain
    /// prompt in `ask_tool`.
    fn tool_option_prompt(&self) -> Option<String> {
        let p = self.tooling.as_ref()?;
        let yn = |b: bool| if b { "Yes" } else { "No" };
        let units = |volume: bool| {
            let cur = units_cell(p.tool).with(|u| u.get());
            let all: Vec<&str> = AREA_UNIT_CHOICES
                .iter()
                .map(|c| c.0)
                .filter(|c| volume || *c != "Liter")
                .collect();
            (cur, all.join("  "))
        };
        if let Some(name) = p.value_for {
            return Some(match name {
                "Units" => {
                    let (cur, all) = units(p.tool == Tool::Volume);
                    format!("Units <{cur}> ( {all} ):")
                }
                "WaterLineElevation" => format!(
                    "WaterLineElevation <{}>:",
                    fmt_g(super::moments::hydro_options().waterline, 10)
                ),
                "OutputLayer" => format!(
                    "Output layer <{}> ( Current  Input  TargetObject ):",
                    p.output_layer
                ),
                _ => format!("{name}:"),
            });
        }
        if p.subcrv {
            return None;
        }
        Some(match p.tool {
            Tool::Length => match &p.chain {
                Some(o) => format!("Select a curve of the chain ( {} ):", o.shown().join("  ")),
                None => format!(
                    "Select curves to measure ( Units={}  SubCrv  SelChain ):",
                    units(false).0
                ),
            },
            Tool::Distance => format!(
                "{} point for distance ( Units={} ):",
                if p.points.is_empty() {
                    "First"
                } else {
                    "Second"
                },
                units(false).0
            ),
            Tool::Angle if !p.two_objects && p.points.len() == 2 => {
                "Start of second line ( SubCrv ):".to_string()
            }
            Tool::Area => format!(
                "Select surfaces, polysurfaces, hatches, closed planar curves or polygon \
                 meshes for area calculation ( Units={} ):",
                units(false).0
            ),
            Tool::Volume => format!("Solid ( Units={} ):", units(true).0),
            Tool::BoundingBox => format!(
                "Select objects ( CoordinateSystem={}  Cumulative={}  Output={} ):",
                if p.world { "World" } else { "CPlane" },
                yn(p.cumulative),
                p.output
            ),
            Tool::Angle if !p.two_objects && p.points.is_empty() => {
                "Start of first line ( TwoObjects  SubCrv ):".to_string()
            }
            Tool::Intersect if !p.subcrv => format!(
                "Select objects to intersect ( InfinitePlane={}  SubCrv ):",
                yn(p.copy)
            ),
            Tool::Project => {
                // MEASURED (reference): "Select curves and points to project ( Loose=No
                // DeleteInput=No  OutputLayer=Current  Direction=CPlaneZ )".
                let base = if p.second {
                    "Target surface"
                } else {
                    "Select curves and points to project"
                };
                format!(
                    "{base} ( Loose={}  DeleteInput={}  OutputLayer={}  Direction={} ):",
                    yn(p.loose),
                    yn(p.delete_input),
                    p.output_layer,
                    if p.view { "View" } else { "CPlaneZ" },
                )
            }
            _ => return None,
        })
    }

    /// A bare (clicked) option name: toggles/cycles it, or opens its value step.
    /// `true` when it was one of this step's options.
    fn tool_bare_option(&mut self, text: &str) -> bool {
        let Some(p) = self.tooling.as_mut() else {
            return false;
        };
        let t = text.to_ascii_lowercase();
        let value_for = match (p.tool, t.as_str()) {
            (Tool::Area | Tool::Volume | Tool::Length | Tool::Distance, "units") => Some("Units"),
            (Tool::Hydrostatics, "waterlineelevation") => Some("WaterLineElevation"),
            (Tool::Project, "outputlayer") => Some("OutputLayer"),
            _ => None,
        };
        if let Some(v) = value_for {
            p.value_for = Some(v);
            return true;
        }
        match (p.tool, t.as_str()) {
            (Tool::BoundingBox, "coordinatesystem") => p.world = !p.world,
            (Tool::BoundingBox, "cumulative") => p.cumulative = !p.cumulative,
            (Tool::BoundingBox, "output") => {
                p.output = match p.output {
                    "Solids" => "Curves",
                    "Curves" => "Meshes",
                    "Meshes" => "None",
                    _ => "Solids",
                }
            }
            (Tool::Project, "direction") => {
                p.view = !p.view;
            }
            (Tool::Hydrostatics, "symmetric") => {
                let o = super::moments::hydro_options();
                let v = if o.symmetric { "No" } else { "Yes" };
                super::moments::hydro_option(&format!("Symmetric={v}"));
            }
            (Tool::Hydrostatics, "longitude") => {
                let o = super::moments::hydro_options();
                let v = if o.along_y { "X" } else { "Y" };
                super::moments::hydro_option(&format!("Longitude={v}"));
            }
            _ => return false,
        }
        true
    }

    fn wants_points(&self) -> bool {
        self.tooling.as_ref().is_some_and(|p| {
            matches!(p.tool, Tool::Distance)
                || (p.tool == Tool::Angle && !p.two_objects)
                // Intersect `SubCrv` Start/End picks are snapped points.
                || (p.subcrv && p.subcrv_source.is_some())
        })
    }

    /// The object a typed name answers (its name, else its id string).
    pub(super) fn object_named(&self, text: &str) -> Option<(u32, hd::Id)> {
        let a = self.history.authority.as_ref()?;
        self.scene
            .doc
            .objects
            .iter()
            .enumerate()
            .find_map(|(k, o)| {
                let id = hd::Id(o.id);
                let named = a.doc.object(id).is_some_and(|d| d.attributes.name == text);
                (named || o.id_string() == text).then_some((k as u32, id))
            })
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
        // SubCrv picker stage 1: a clicked curve is the source, consumed at
        // once (not a plain selection add); a non-curve is refused by name
        // inside `subcrv_take_source`.
        let subcrv_pick = self
            .tooling
            .as_ref()
            .is_some_and(|p| p.subcrv && p.subcrv_source.is_none());
        if subcrv_pick {
            return self.subcrv_take_source(id);
        }
        if self.tooling.as_ref().is_some_and(|p| p.chain.is_some()) {
            return self.length_chain(id);
        }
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
        // Intersect `SubCrv` Start/End picks route here through `wants_points`.
        let subcrv_pick = self.tooling.as_ref().is_some_and(|p| p.subcrv);
        if subcrv_pick {
            return self.subcrv_pick_point(q);
        }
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

    /// Intersect `SubCrv` picker: accept `id` as the source curve (stage 1 ->
    /// 2), refusing anything that is not a curve by name. The source is only
    /// READ -- the picker cuts an exact span from it later.
    fn subcrv_take_source(&mut self, id: hd::Id) -> Changed {
        match self.geometry_of(id) {
            Some(Geometry::Curve(_)) => {
                if let Some(p) = self.tooling.as_mut() {
                    p.subcrv_source = Some(id);
                }
                self.ask_tool();
                quiet()
            }
            _ => {
                let label = self.label_of(id);
                let cmd = self.tooling.as_ref().map_or("SubCrv", |p| p.tool.name());
                self.hud.cmd.message(format!(
                    "{cmd}: SubCrv needs a curve, and {label} is not one"
                ));
                self.sync();
                quiet()
            }
        }
    }

    /// Enter at "Select curve to temporarily shorten:": the clicked selection
    /// (exactly one curve) becomes the source. Nothing selected re-prompts
    /// ("Nothing selected", the shared SubCrv step's wording); several picks
    /// refuse by count (OURS: one curve per SubCrv).
    fn subcrv_enter_source(&mut self, ids: Vec<hd::Id>) -> Changed {
        if ids.is_empty() {
            self.hud.cmd.message("Nothing selected".to_string());
            self.sync();
            return quiet();
        }
        if ids.len() > 1 {
            let cmd = self.tooling.as_ref().map_or("SubCrv", |p| p.tool.name());
            self.hud
                .cmd
                .message(format!("{cmd}: select one curve for SubCrv"));
            self.sync();
            return quiet();
        }
        self.subcrv_take_source(ids[0])
    }

    /// One Start/End pick of the Intersect `SubCrv` picker. At the second pick
    /// the exact span is cut (`intersect::subcrv_span`: `nearest::search`
    /// projections + `nurbs_trim` -- the same exact trim Intersect uses for
    /// overlaps; never a mesh) and the picker returns to the selection prompt
    /// with the span pending as an ephemeral input. A span that cannot be cut
    /// (e.g. both picks project to the same point) abandons the picker back to
    /// the plain selection prompt (OURS: undocumented; the message says why).
    fn subcrv_pick_point(&mut self, q: P3) -> Changed {
        let more = {
            let Some(p) = self.tooling.as_mut() else {
                return Changed::default();
            };
            p.subcrv_points.push(q);
            p.subcrv_points.len() < 2
        };
        if more {
            self.ask_tool();
            return quiet();
        }
        let mut p = self.tooling.take().expect("running");
        let source = p.subcrv_source.expect("stage 2 has a source");
        let span = match self.geometry_of(source) {
            Some(Geometry::Curve(c)) => {
                super::intersect::subcrv_span(&c, p.subcrv_points[0], p.subcrv_points[1])
            }
            _ => Err("the source curve vanished".into()),
        };
        p.subcrv = false;
        p.subcrv_source = None;
        p.subcrv_points.clear();
        let span = match span {
            Ok(span) => span,
            Err(e) => {
                let cmd = p.tool.name();
                self.hud
                    .cmd
                    .message(format!("{cmd}: the picked span could not be cut ({e})"));
                self.tooling = Some(p);
                self.ask_tool();
                return quiet();
            }
        };
        match p.tool {
            Tool::Length => {
                // The span is measured at once (it is only read, never added).
                let (factor, u) = self.linear_units(Tool::Length);
                let name = self.label_of(source);
                self.sync();
                let line = match curve_length(&span) {
                    Ok(l) => format!("Length = {}{u}  (part of {name})", fmt_g(l * factor, 10)),
                    Err(e) => format!("Length: the part cannot be measured exactly ({e})"),
                };
                self.hud.cmd.message(line);
                return quiet();
            }
            Tool::Angle => {
                // OURS: the part's start and end are the line's two points (the
                // documented input is "part of a curve"; Angle measures lines).
                let end = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
                let n = span.cvs.len();
                let (a, b) = (end(&span.cvs[..4]), end(&span.cvs[n - 4..]));
                p.points.push(a);
                p.points.push(b);
                if p.points.len() == 4 {
                    return self.tool_finish(p);
                }
                self.tooling = Some(p);
                self.ask_tool();
                return quiet();
            }
            _ => {
                p.subcrv_span = Some(span);
                p.subcrv_span_source = Some(source);
            }
        }
        p.subcrv_source = None;
        p.subcrv_points.clear();
        self.tooling = Some(p);
        self.ask_tool();
        quiet()
    }

    /// The SubCrv picker (Intersect, Length, Angle): stage 1 takes one curve (a typed
    /// name or a clicked pick), stages 2-3 take the Start/End points.
    fn subcrv_input(&mut self, text: &str) -> Changed {
        let text = text.to_string();
        let Some(p) = self.tooling.as_ref() else {
            return Changed::default();
        };
        let cmd = p.tool.name();

        // The picker itself: stage 1 takes one curve (a typed name or
        // a clicked pick), stages 2-3 take the Start/End points. OURS:
        // the typed-coordinate form mirrors the point prompts above.
        let have_source = p.subcrv_source.is_some();
        if !have_source {
            if text.is_empty() {
                let ids = self.selected_ids();
                return self.subcrv_enter_source(ids);
            }
            return match self.object_named(&text) {
                Some((_, id)) => self.subcrv_take_source(id),
                None => {
                    self.hud
                        .cmd
                        .message(format!("{cmd}: no object named '{text}'"));
                    self.sync();
                    quiet()
                }
            };
        }
        let v: Vec<f64> = text
            .split(',')
            .filter_map(|t| t.trim().parse().ok())
            .collect();
        if v.len() == text.split(',').count() && (v.len() == 2 || v.len() == 3) {
            let q = [v[0], v[1], v.get(2).copied().unwrap_or(0.0)];
            return self.subcrv_pick_point(q);
        }
        if text.is_empty() {
            // The point-prompt convention above: an empty Enter cancels.
            return self.tool_cancel();
        }
        self.hud.cmd.message(format!("Unknown answer \"{text}\""));
        quiet()
    }

    /// Length `SelChain`: the chain through `id` joins the selection, then the Length
    /// prompt returns (Enter measures the selection).
    fn length_chain(&mut self, id: hd::Id) -> Changed {
        let Some(o) = self.tooling.as_ref().and_then(|p| p.chain) else {
            return Changed::default();
        };
        match self.chain_through(&[id], o) {
            Ok(found) => {
                let before = self.scene.selected.len();
                self.scene.selected.extend(found);
                self.scene.selected.sort_unstable();
                self.scene.selected.dedup();
                let n = self.scene.selected.len() - before;
                if let Some(p) = self.tooling.as_mut() {
                    p.chain = None;
                }
                self.sync();
                self.hud.cmd.message(format!(
                    "{n} curve(s) of the chain selected -- press Enter to measure"
                ));
                self.ask_tool();
                Changed {
                    upload: true,
                    ..quiet()
                }
            }
            Err(e) => {
                self.sync();
                self.hud.cmd.message(format!("Length: SelChain: {e}"));
                self.ask_tool();
                quiet()
            }
        }
    }

    fn length_chain_input(&mut self, text: &str) -> Changed {
        let (o, v) = option_parts(text);
        if o.eq_ignore_ascii_case("ChainContinuity") || o.eq_ignore_ascii_case("Direction") {
            let name = if o.eq_ignore_ascii_case("Direction") {
                "Direction"
            } else {
                "ChainContinuity"
            };
            let p = self.tooling.as_mut().expect("running");
            let mut opts = p.chain.expect("chain step");
            match opts.set(name, v.as_deref()) {
                Ok(()) => p.chain = Some(opts),
                Err(e) => self.hud.cmd.message(format!("Length: {e}")),
            }
            self.ask_tool();
            return quiet();
        }
        if text.is_empty() {
            let ids = self.selected_ids();
            if let [id] = ids[..] {
                return self.length_chain(id);
            }
            // Nothing (or several) picked: back to the Length prompt.
            if let Some(p) = self.tooling.as_mut() {
                p.chain = None;
            }
            self.ask_tool();
            return quiet();
        }
        match self.object_named(text) {
            Some((_, id)) => self.length_chain(id),
            None => {
                self.hud
                    .cmd
                    .message(format!("Length: no object named '{text}'"));
                self.sync();
                quiet()
            }
        }
    }

    /// A typed answer: a point, a group name, a new name, an option or Enter.
    pub(super) fn tool_input(&mut self, line: &str) -> Changed {
        let text = line.trim().to_string();
        let Some(p) = self.tooling.as_mut() else {
            return Changed::default();
        };
        let tool = p.tool;
        if let Some(name) = p.value_for.take() {
            // The value step of a clicked option: Enter keeps the current value.
            if text.is_empty() {
                self.ask_tool();
                return quiet();
            }
            return self.tool_input(&format!("{name}={text}"));
        }
        if !text.contains('=') && self.tool_bare_option(&text) {
            self.ask_tool();
            return quiet();
        }
        if self.tooling.as_ref().is_some_and(|p| p.subcrv) {
            return self.subcrv_input(&text);
        }
        if self.tooling.as_ref().is_some_and(|p| p.chain.is_some()) {
            return self.length_chain_input(&text);
        }
        let Some(p) = self.tooling.as_mut() else {
            return Changed::default();
        };
        if matches!(tool, Tool::Distance | Tool::Angle) && !p.two_objects {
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
            let msg = if tool == Tool::Angle && text.eq_ignore_ascii_case("TwoObjects") {
                if !p.points.is_empty() {
                    "Angle: TwoObjects is chosen before the first point -- start the command again"
                        .to_string()
                } else {
                    p.two_objects = true;
                    self.ask_tool();
                    return quiet();
                }
            } else if tool == Tool::Angle && text.eq_ignore_ascii_case("SubCrv") {
                if p.points.len() % 2 == 1 {
                    "Angle: SubCrv gives a whole line -- pick this line's end first".to_string()
                } else {
                    p.subcrv = true;
                    self.ask_tool();
                    return quiet();
                }
            } else if tool == Tool::Distance && option_parts(&text).0.eq_ignore_ascii_case("Units")
            {
                let v = option_parts(&text).1.unwrap_or_default();
                match length_unit(&v) {
                    Ok(c) => {
                        DISTANCE_UNITS.with(|u| u.set(c));
                        self.ask_tool();
                        return quiet();
                    }
                    Err(m) => m,
                }
            } else {
                format!("Unknown answer \"{text}\"")
            };
            self.hud.cmd.message(msg);
            return quiet();
        }
        match (tool, p.second) {
            (Tool::ClearUndo, _) => {
                // Python ClearUndoCmd.execute; Enter takes the default No.
                let answer = if text.is_empty() {
                    Some(false)
                } else {
                    narwhal_pure_core::options_coerce::parse_bool(&text)
                };
                let msg = match answer {
                    None => {
                        self.hud
                            .cmd
                            .message("ClearUndo: answer Yes or No".to_string());
                        self.ask_tool();
                        return quiet();
                    }
                    Some(false) => "Undo history kept.".to_string(),
                    Some(true) => {
                        let a = self.history.authority.as_mut().expect("ensured");
                        let (u, r) = a.doc.clear_history();
                        let s = |n: usize| if n == 1 { "" } else { "s" };
                        format!(
                            "Cleared {u} undo record{} and {r} redo record{}.",
                            s(u),
                            s(r)
                        )
                    }
                };
                self.tooling = None;
                self.hud.cmd.message(msg);
                self.sync();
                return quiet();
            }
            (Tool::AddToGroup, true) if !text.is_empty() => {
                return self.tool_group_target(GroupTarget::Name(text))
            }
            (Tool::AddToGroup, true) => {
                // Enter without picking a group or typing its name: nothing to add to
                // (it used to reach an unreachable!() and abort the app).
                self.tooling = None;
                self.hud.cmd.message("AddToGroup cancelled".to_string());
                self.sync();
                return quiet();
            }
            // Copy before the group name, which any other text is.
            (Tool::RemoveFromGroup, _) if option_parts(&text).0.eq_ignore_ascii_case("Copy") => {
                let p = self.tooling.as_mut().expect("running");
                p.copy = match option_parts(&text).1.map(|v| v.to_ascii_lowercase()) {
                    Some(v) => matches!(v.as_str(), "yes" | "true" | "on"),
                    None => !p.copy,
                };
                self.ask_tool();
                return quiet();
            }
            (Tool::RemoveFromGroup, false) if !text.is_empty() => {
                return self.tool_group_target(GroupTarget::Name(text))
            }
            (Tool::ChangeDegree, true) if yes_no_option(&text, "deformable").is_some() => {
                let p = self.tooling.as_mut().expect("running");
                p.deformable = yes_no_option(&text, "deformable").expect("checked")(p.deformable);
                self.ask_tool();
                return quiet();
            }
            (Tool::ChangeDegree, true) => {
                // Enter takes the default the prompt shows (the first curve's degree);
                // with no curve to read one from, an empty answer cancels.
                let default = self.change_degree_default();
                let p = self.tooling.take().expect("running");
                let text = match (text.is_empty(), default) {
                    (false, _) => text,
                    (true, Some(d)) => d.to_string(),
                    (true, None) => {
                        self.hud.cmd.message("ChangeDegree cancelled".to_string());
                        self.sync();
                        return quiet();
                    }
                };
                return self.change_degree(p, &text);
            }
            (Tool::ReducePolyline, true) if yes_no_option(&text, "copy").is_some() => {
                let p = self.tooling.as_mut().expect("running");
                p.copy = yes_no_option(&text, "copy").expect("checked")(p.copy);
                self.ask_tool();
                return quiet();
            }
            (Tool::ReducePolyline, true) => {
                let tolerance = if text.is_empty() {
                    Some(self.document_tolerance())
                } else {
                    text.parse().ok()
                };
                let Some(tolerance) = tolerance.filter(|t: &f64| t.is_finite() && *t >= 0.0) else {
                    self.hud.cmd.message(
                        "ReducePolyline: the tolerance must be a number of at least 0".to_string(),
                    );
                    self.ask_tool();
                    return quiet();
                };
                let p = self.tooling.take().expect("running");
                return self.reduce_polylines(&p.objects, tolerance, p.copy);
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
                        "SetGroupName: group name '{text}' is ambiguous ({n} matches)"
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
            (Tool::Intersect, _) if option_parts(&text).0.eq_ignore_ascii_case("InfinitePlane") => {
                // `copy` carries InfinitePlane (a toggle, default No).
                p.copy = match option_parts(&text).1.map(|v| v.to_ascii_lowercase()) {
                    Some(v) => matches!(v.as_str(), "yes" | "true" | "on"),
                    None => !p.copy,
                };
                self.ask_tool();
                return quiet();
            }
            (Tool::Project, _) if !text.is_empty() => {
                let (o, v) = option_parts(&text);
                let v = v.unwrap_or_default().to_ascii_lowercase();
                let yes = matches!(v.as_str(), "yes" | "true" | "on");
                let msg = match o.to_ascii_lowercase().as_str() {
                    "direction" if v == "cplanez" => {
                        p.view = false;
                        None
                    }
                    "direction" if v == "view" => {
                        p.view = true;
                        None
                    }
                    "direction" => Some(format!(
                        "Project: Direction must be CPlaneZ or View (got '{}')",
                        option_parts(&text).1.unwrap_or_default()
                    )),
                    "deleteinput" => {
                        p.delete_input = if v.is_empty() { !p.delete_input } else { yes };
                        None
                    }
                    "loose" => {
                        p.loose = if v.is_empty() { !p.loose } else { yes };
                        if !p.loose {
                            p.second = false;
                        }
                        None
                    }
                    "outputlayer" => {
                        let raw = option_parts(&text).1.unwrap_or_default();
                        let names = self.layer_names();
                        let names: Vec<&str> = names.iter().map(String::as_str).collect();
                        let p = self.tooling.as_mut().expect("running");
                        if raw == "TargetObject" {
                            p.output_layer = raw;
                            None
                        } else {
                            match narwhal_pure_core::project_ops::resolve_project_output_layer_v2(
                                &raw, None, None, &names,
                            ) {
                                Ok(_) => {
                                    p.output_layer = raw;
                                    None
                                }
                                Err(e) => Some(super::project::output_layer_err(e, &raw)),
                            }
                        }
                    }
                    _ => {
                        // Python: a typed object name is the object, run at once (Loose:
                        // then the target surface).
                        let first = p.loose && !p.second;
                        return match self.object_named(&text) {
                            Some((_, id)) if first => {
                                let p = self.tooling.as_mut().expect("running");
                                p.objects = vec![id];
                                p.second = true;
                                self.scene.selected.clear();
                                self.ask_tool();
                                quiet()
                            }
                            Some((_, id)) => {
                                let mut p = self.tooling.take().expect("running");
                                if !p.second {
                                    p.objects.clear();
                                }
                                p.objects.push(id);
                                self.tool_finish(p)
                            }
                            None => {
                                self.tooling = None;
                                self.hud.cmd.message(format!("No object named '{text}'"));
                                self.sync();
                                quiet()
                            }
                        };
                    }
                };
                if let Some(m) = msg {
                    self.hud.cmd.message(m);
                }
                self.ask_tool();
                return quiet();
            }
            (Tool::ExtractControlPolygon | Tool::ExtractPt, _)
                if option_parts(&text).0.eq_ignore_ascii_case("OutputLayer") =>
            {
                let cmd = tool.name();
                let v = option_parts(&text).1.unwrap_or_default();
                // OURS: TargetObject is the object the points come from, so its layer is
                // the input's (as Input).
                let known = ["Current", "Input", "TargetObject"]
                    .into_iter()
                    .find(|k| k.eq_ignore_ascii_case(&v));
                let msg = match known {
                    Some(k) => {
                        p.output_layer = k.into();
                        None
                    }
                    None => Some(format!(
                        "{cmd}: OutputLayer must be Current, Input or TargetObject (got '{v}')"
                    )),
                };
                if let Some(m) = msg {
                    self.hud.cmd.message(m);
                }
                self.ask_tool();
                return quiet();
            }
            (tool, second)
                if takes_subcrv(tool, second)
                    && option_parts(&text).0.eq_ignore_ascii_case("SubCrv") =>
            {
                // MEASURED in VM 2026-12-18: `subcrv` at the selection prompt
                // enters "Select curve to temporarily shorten:" (VM wording)
                // -- the documented sub-curve input (subcrv.htm; the VM flow
                // was measured to this prompt only). Re-typing it restarts the
                // picker and replaces any pending span (OURS: one sub-curve at
                // a time).
                p.subcrv = true;
                p.subcrv_source = None;
                p.subcrv_span = None;
                p.subcrv_span_source = None;
                p.subcrv_points.clear();
                self.ask_tool();
                return quiet();
            }
            (Tool::Rebuild, _) if rebuild_option(&text).is_some() => {
                let m = rebuild_option(&text).expect("checked");
                let msg = apply_rebuild_option(&mut p.rebuild, &m.0, m.1.as_deref());
                if let Some(msg) = msg {
                    self.hud.cmd.message(msg);
                }
                self.ask_tool();
                return quiet();
            }
            (Tool::Area, _) if option_parts(&text).0.eq_ignore_ascii_case("Units") => {
                let v = option_parts(&text).1.unwrap_or_default();
                match AREA_UNIT_CHOICES
                    .iter()
                    .find(|c| c.0.eq_ignore_ascii_case(&v))
                {
                    Some(("Liter", ..)) => self
                        .hud
                        .cmd
                        .message("Area: Liter is a volume unit, not an area unit".to_string()),
                    Some((name, ..)) => {
                        AREA_UNITS.with(|u| u.set(name));
                    }
                    None => self.hud.cmd.message(format!("Unknown answer \"{text}\"")),
                }
                self.ask_tool();
                return quiet();
            }
            (Tool::Domain, _) if text.eq_ignore_ascii_case("SubCrv") => {
                self.hud
                    .cmd
                    .message("Domain: SubCrv is not implemented yet".to_string());
                self.ask_tool();
                return quiet();
            }
            (Tool::Hydrostatics, _) if super::moments::hydro_option(&text).is_some() => {
                let msg = super::moments::hydro_option(&text).expect("checked");
                if !msg.is_empty() {
                    self.hud.cmd.message(msg);
                }
                self.ask_tool();
                return quiet();
            }
            (Tool::BoundingBox, _) if !text.is_empty() => {
                let t = text.to_ascii_lowercase().replace(' ', "");
                match t.as_str() {
                    "coordinatesystem=world" => p.world = true,
                    "coordinatesystem=cplane" => p.world = false,
                    "cumulative=yes" => p.cumulative = true,
                    "cumulative=no" => p.cumulative = false,
                    "output=solids" => p.output = "Solids",
                    "output=curves" => p.output = "Curves",
                    "output=meshes" => p.output = "Meshes",
                    "output=none" => p.output = "None",
                    _ => {
                        // Python: a typed object name runs the command on it at once.
                        return match self.object_named(&text) {
                            Some((_, id)) => {
                                let mut p = self.tooling.take().expect("running");
                                p.objects = vec![id];
                                self.tool_finish(p)
                            }
                            None => {
                                self.hud.cmd.message(format!("Unknown answer \"{text}\""));
                                quiet()
                            }
                        };
                    }
                }
                self.ask_tool();
                return quiet();
            }
            (Tool::Length, _) if option_parts(&text).0.eq_ignore_ascii_case("Units") => {
                let v = option_parts(&text).1.unwrap_or_default();
                match length_unit(&v) {
                    Ok(c) => LENGTH_UNITS.with(|u| u.set(c)),
                    Err(m) => self.hud.cmd.message(m),
                }
                self.ask_tool();
                return quiet();
            }
            (Tool::Length, _) if text.eq_ignore_ascii_case("SelChain") => {
                p.chain = Some(Default::default());
                self.ask_tool();
                return quiet();
            }
            (Tool::Length, _) if !text.is_empty() => {
                // Python LengthCmd._feed_objects_step: a typed curve is measured at once.
                let found = self.object_named(&text);
                return match found.map(|(_, id)| (id, self.geometry_of(id))) {
                    Some((id, Some(Geometry::Curve(_)))) => {
                        let mut p = self.tooling.take().expect("running");
                        p.objects = vec![id];
                        self.tool_finish(p)
                    }
                    _ => {
                        self.hud
                            .cmd
                            .message(format!("{text} is not a curve -- select curves to measure"));
                        quiet()
                    }
                };
            }
            (Tool::Volume, _) if option_parts(&text).0.eq_ignore_ascii_case("Units") => {
                let v = option_parts(&text).1.unwrap_or_default();
                match AREA_UNIT_CHOICES
                    .iter()
                    .find(|c| c.0.eq_ignore_ascii_case(&v))
                {
                    Some((name, ..)) => VOLUME_UNITS.with(|u| u.set(name)),
                    None => self.hud.cmd.message(format!("Unknown answer \"{text}\"")),
                }
                self.ask_tool();
                return quiet();
            }
            (Tool::Volume, _) if !text.is_empty() => {
                // Python VolumeCmd: the typed name is the solid.
                return match self.object_named(&text) {
                    Some((_, id)) => {
                        let mut p = self.tooling.take().expect("running");
                        p.objects = vec![id];
                        self.tool_finish(p)
                    }
                    None => {
                        self.tooling = None;
                        self.hud.cmd.message(format!("No solid named '{text}'"));
                        self.sync();
                        quiet()
                    }
                };
            }
            _ if !text.is_empty() => {
                // Python `_feed_objects_multi_step`: a typed name is accumulated and the
                // step stays open until Enter.
                p.typed.push(text.clone());
                let n = p.typed.len();
                self.hud.cmd.message(format!(
                    "{text} added ({n} so far) -- press Enter when done"
                ));
                self.sync();
                return quiet();
            }
            _ => {}
        }
        // A pending SubCrv span keeps an empty Enter alive: the span is a
        // legitimate input on its own (the run then reports "select at least
        // two objects" if nothing else was selected).
        let has_span = p.subcrv_span.is_some();
        // Enter: the typed names, else the selection, end the object step.
        let typed = std::mem::take(&mut p.typed);
        let ids = if typed.is_empty() {
            self.selected_ids()
        } else {
            let missing: Vec<String> = typed
                .iter()
                .filter(|n| self.object_named(n).is_none())
                .map(|n| format!("'{n}'"))
                .collect();
            if !missing.is_empty() {
                let noun = if missing.len() == 1 {
                    "object"
                } else {
                    "objects"
                };
                self.hud.cmd.message(format!(
                    "{}: no {noun} named {}",
                    tool.name(),
                    missing.join(", ")
                ));
                self.sync();
                return quiet();
            }
            let mut ids: Vec<hd::Id> = Vec::new();
            for n in &typed {
                let id = self.object_named(n).expect("checked").1;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        };
        if ids.is_empty() && !has_span {
            if tool.cancels_on_empty_set() {
                self.tooling = None;
                self.hud.cmd.message(format!("{} cancelled", tool.name()));
                self.sync();
                return quiet();
            }
            self.hud.cmd.message("Nothing selected".to_string());
            self.sync();
            return quiet();
        }
        let p = self.tooling.as_mut().expect("running");
        match (p.tool, p.second) {
            (Tool::AddToGroup, false)
            | (Tool::SetGroupName, false)
            | (Tool::ChangeDegree, false)
            | (Tool::ReducePolyline, false) => {
                p.objects = ids;
                p.second = true;
                self.ask_tool();
                quiet()
            }
            (Tool::Project, false) if p.loose => {
                p.objects = ids;
                p.second = true;
                self.scene.selected.clear();
                self.ask_tool();
                quiet()
            }
            (Tool::Project, true) => {
                let mut p = self.tooling.take().expect("running");
                p.objects.push(ids[0]);
                self.tool_finish(p)
            }
            _ => {
                let mut p = self.tooling.take().expect("running");
                if p.tool != Tool::RemoveFromGroup {
                    p.objects = ids;
                }
                if p.tool == Tool::Rebuild && self.hud.chrome.is_some() {
                    return self.rebuild_dialog(p);
                }
                self.tool_enter_group(p)
            }
        }
    }

    /// Python `_queue_rebuild_window`: with the application window, the chosen curves
    /// (or untrimmed surfaces) open the Rebuild dialog; its OK rebuilds with the
    /// dialog's settings, its Cancel ends the command with the document unchanged.
    /// Anything the dialog cannot take goes the typed route, which names it.
    fn rebuild_dialog(&mut self, p: Pending) -> Changed {
        use narwhal_ui_core::rebuild_popup::{Draft, SurfaceDraft};
        let (mut curves, mut surfaces) = (Vec::new(), 0usize);
        for id in &p.objects {
            match self.geometry_of(*id) {
                Some(Geometry::Curve(c)) => {
                    let (n, d) = own_counts(&c);
                    curves.push((n as i64, d as i64));
                }
                Some(Geometry::Brep { faces, edges })
                    if crate::authority::surface_object(&faces, &edges) =>
                {
                    surfaces += 1;
                }
                _ => return self.tool_enter_group(p),
            }
        }
        if !curves.is_empty() && surfaces > 0 {
            // MEASURED (Python ui._queue_rebuild_window).
            self.hud.cmd.message(
                "Rebuild: select either curves or surfaces for the dialog, not both".to_string(),
            );
            self.sync();
            return quiet();
        }
        let o = &p.rebuild;
        let draft = Draft {
            surface: (surfaces > 0).then(|| SurfaceDraft {
                u: (o.point_count[1].unwrap_or(10), o.degree[1].unwrap_or(3)),
                v: (o.point_count[2].unwrap_or(10), o.degree[2].unwrap_or(3)),
            }),
            point_count: o.point_count[0].unwrap_or(10),
            degree: o.degree[0].unwrap_or(3),
            delete_input: o.delete_input,
            current_layer: o.current_layer,
            preserve_tangents: o.preserve_tangents,
            last_report: String::new(),
        };
        self.tooling = Some(p);
        self.open_dialog(
            narwhal_host_chrome::Dialog::Rebuild(Box::new(
                narwhal_host_chrome::panels::rebuild_dialog::Rebuild::new(draft, curves),
            )),
            super::dialogs::Purpose::Rebuild,
        );
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The Rebuild dialog's answer: OK's settings (None: Cancel).
    pub(super) fn rebuild_answer(
        &mut self,
        draft: Option<narwhal_ui_core::rebuild_popup::Draft>,
    ) -> Changed {
        let Some(mut p) = self.tooling.take() else {
            return quiet();
        };
        if p.tool != Tool::Rebuild {
            self.tooling = Some(p);
            return quiet();
        }
        let Some(d) = draft else {
            return self.tool_cancel();
        };
        let o = &mut p.rebuild;
        if let Some(sd) = &d.surface {
            o.point_count[1] = Some(sd.u.0);
            o.degree[1] = Some(sd.u.1);
            o.point_count[2] = Some(sd.v.0);
            o.degree[2] = Some(sd.v.1);
        } else {
            o.point_count[0] = Some(d.point_count);
            o.degree[0] = Some(d.degree);
            o.preserve_tangents = d.preserve_tangents;
        }
        o.delete_input = d.delete_input;
        o.current_layer = d.current_layer;
        self.rebuild(&p)
    }

    pub(super) fn tool_cancel(&mut self) -> Changed {
        self.tooling = None;
        self.hud.cmd.message("Cancelled".to_string());
        self.sync();
        quiet()
    }

    pub(super) fn label_of(&self, id: hd::Id) -> String {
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

    /// The object's layer in the document (Python `_layer_index_of`).
    pub(super) fn layer_id_of(&self, id: hd::Id) -> Option<hd::Id> {
        let a = self.history.authority.as_ref()?;
        a.doc.object(id).map(|o| o.attributes.layer)
    }

    pub(super) fn geometry_of(&self, id: hd::Id) -> Option<Geometry> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id.0)
            .map(|o| o.geometry.clone())
    }

    /// The object's exact OCCT shape (master, exact brep form, or a curve's wire).
    pub(super) fn exact_shape(&self, id: hd::Id) -> Result<std::sync::Arc<[u8]>, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        a.doc
            .exact_shape_of(id)
            .map_err(|e| e.message().to_string())
    }

    /// `[value, value_err, cx, cy, cz, cx_err, cy_err, cz_err]` of one object (the area,
    /// or the volume of a closed solid), as the Python commands measure it, or why not.
    /// A closed planar curve: Green's theorem on its exact NURBS (pure_core, the
    /// `analysis.planar_curve_area_centroid` quadrature).
    pub(super) fn measure_one(&self, id: hd::Id, volume: bool) -> Result<[f64; 8], String> {
        match self.geometry_of(id) {
            Some(Geometry::Curve(_)) if volume => return Err("not a solid".into()),
            Some(Geometry::Curve(c)) if closed(&c) => {
                return match narwhal_pure_core::planar_area::nurbs_area_centroid(
                    c.order, &c.knots, &c.cvs, c.rational,
                ) {
                    Ok(Some(mut r)) => {
                        r[0] = r[0].abs();
                        Ok(r)
                    }
                    _ => Err("not a closed planar curve".into()),
                }
            }
            Some(Geometry::Curve(_)) => return Err("open curve".into()),
            // Reference help (areacentroid.htm) lists meshes: the mesh IS the geometry, so
            // its closed-form triangle moments are exact (pure_core).
            Some(Geometry::Mesh {
                vertices,
                triangles,
            }) => {
                let c = |p: [f64; 3], e: [f64; 3]| [p[0], p[1], p[2], e[0], e[1], e[2]];
                return if volume {
                    let flat: Vec<f64> = vertices.iter().flatten().copied().collect();
                    let tris: Vec<u32> = triangles.iter().flatten().copied().collect();
                    match narwhal_pure_core::volume_moments::mesh_volume_moments(&flat, &tris) {
                        Ok(m) => {
                            let k = c(m.centroid, m.centroid_err);
                            Ok([
                                m.volume.abs(),
                                m.volume_err,
                                k[0],
                                k[1],
                                k[2],
                                k[3],
                                k[4],
                                k[5],
                            ])
                        }
                        Err(_) => Err("not a closed mesh".into()),
                    }
                } else {
                    let tris: Vec<[usize; 3]> =
                        triangles.iter().map(|t| t.map(|i| i as usize)).collect();
                    match narwhal_pure_core::area_moments::mesh_area_moments(&vertices, &tris) {
                        Ok(m) => {
                            let k = c(m.centroid, m.centroid_err);
                            Ok([m.area.abs(), m.area_err, k[0], k[1], k[2], k[3], k[4], k[5]])
                        }
                        Err(_) => Err("a mesh with no area".into()),
                    }
                };
            }
            Some(Geometry::Point(_) | Geometry::Annotation { .. }) | None => {
                return Err(if volume {
                    "not a solid"
                } else {
                    "not a surface, polysurface or closed planar curve"
                }
                .into())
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
        let mut m = mass(&bytes, volume)?;
        m[0] = m[0].abs();
        Ok(m)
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
                let (factor, u) = self.linear_units(Tool::Distance);
                let [dx, dy, dz] = sub(b, a).map(|x| x * factor);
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
                format!(
                    "World angles and deltas: xy = {}  elevation = {}  dx = {}  dy = {}  dz = {}\nDistance = {}{u}",
                    f3(xy), f3(el), f3(dx), f3(dy), f3(dz), f3(d)
                )
            }
            Tool::Angle => 'angle: {
                let (u, v) = if p.two_objects {
                    if p.objects.len() != 2 {
                        break 'angle format!(
                            "Angle: select exactly two lines or planar surfaces ({} selected)",
                            p.objects.len()
                        );
                    }
                    let mut dirs = Vec::new();
                    for id in &p.objects {
                        match self.geometry_of(*id).as_ref().and_then(direction) {
                            Some(d) => dirs.push(d),
                            None => {
                                break 'angle format!(
                                    "Angle: {} is not a line or a planar surface",
                                    self.label_of(*id)
                                )
                            }
                        }
                    }
                    (dirs[0], dirs[1])
                } else {
                    (sub(p.points[1], p.points[0]), sub(p.points[3], p.points[2]))
                };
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
            Tool::Area => match self.area_report(&p.objects, unit) {
                Some(m) => m,
                None => {
                    self.scene.selected.clear();
                    self.tooling = Some(Pending::new(Tool::Area));
                    self.ask_tool();
                    return quiet();
                }
            },
            Tool::Volume => self.volume_report(&p.objects, unit),
            Tool::AreaCentroid | Tool::VolumeCentroid => {
                return self.centroid(&p.objects, p.tool == Tool::VolumeCentroid)
            }
            Tool::BoundingBox => return self.bounding_box(&p),
            Tool::Rebuild => return self.rebuild(&p),
            Tool::Intersect => {
                // A pending SubCrv span is an ephemeral exact input: it is
                // never added to the document -- "temporarily shorten" keeps
                // the source intact and the span out of the object list.
                let extra: Vec<NurbsCurve> = match p.subcrv_span {
                    Some(span) => vec![span],
                    None => Vec::new(),
                };
                return self.intersect(&p.objects, p.copy, &extra);
            }
            Tool::Project => {
                // Loose: the inputs, then the target surface last.
                let (inputs, target) = match (p.loose, p.objects.split_last()) {
                    (true, Some((t, rest))) if !rest.is_empty() => (rest.to_vec(), Some(*t)),
                    (true, _) => {
                        self.hud.cmd.message(
                            "Project: select a target surface for Loose projection".to_string(),
                        );
                        self.sync();
                        return quiet();
                    }
                    (false, _) => (p.objects.clone(), None),
                };
                return self.project(&inputs, p.view, p.delete_input, &p.output_layer, target);
            }
            Tool::Hatch => return self.hatch_of(&p.objects),
            Tool::CrvStart => return self.curve_ends(&p.objects, false),
            Tool::CrvEnd => return self.curve_ends(&p.objects, true),
            Tool::ExtractControlPolygon => {
                return self.extract_control_polygon(&p.objects, p.output_layer != "Current")
            }
            Tool::ExtractPt => {
                // A pending SubCrv span is read, never added: its control points are.
                let span: Vec<(NurbsCurve, Option<hd::Id>)> = p
                    .subcrv_span
                    .clone()
                    .map(|c| (c, p.subcrv_span_source))
                    .into_iter()
                    .collect();
                return self.extract_points(&p.objects, p.output_layer != "Current", &span);
            }
            Tool::AreaMoments => self.area_moments_report(&p.objects),
            Tool::VolumeMoments => self.volume_moments_report(&p.objects),
            Tool::Hydrostatics => self.hydrostatics_report(&p.objects),
            Tool::Domain => self.domain_report(&p.objects),
            Tool::ClearUndo => unreachable!("answered in tool_input"),
            Tool::AddToGroup
            | Tool::RemoveFromGroup
            | Tool::SetGroupName
            | Tool::UngroupAll
            | Tool::ChangeDegree
            | Tool::ReducePolyline => {
                unreachable!("group tools finish on their own")
            }
        };
        for line in msg.lines() {
            self.hud.cmd.message(line.to_string());
        }
        self.sync();
        quiet()
    }

    /// The sticky linear `Units` of `tool` as (factor from model units, " unit" suffix);
    /// ModelUnits (or an unknown model unit) is the model unit itself.
    fn linear_units(&self, tool: Tool) -> (f64, String) {
        let a = self.history.authority.as_ref().expect("ensured");
        let code = a.doc.units().0;
        let model = meters_per_unit(code);
        let choice = units_cell(tool).with(|u| u.get());
        match AREA_UNIT_CHOICES.iter().find(|c| c.0 == choice) {
            Some((_, name, m)) if *m > 0.0 && model > 0.0 => (model / m, format!(" {name}")),
            _ => match unit_name(code) {
                "" => (1.0, String::new()),
                u => (1.0, format!(" {u}")),
            },
        }
    }

    fn length_report(&self, ids: &[hd::Id], _unit: &str) -> String {
        let (factor, u) = self.linear_units(Tool::Length);
        let mut items = Vec::new();
        let mut notes = Vec::new();
        for id in ids {
            let name = self.label_of(*id);
            if let Some(Geometry::Curve(c)) = self.geometry_of(*id) {
                match curve_length(&c) {
                    Ok(l) => items.push((name, l * factor, closed(&c))),
                    Err(e) => {
                        notes.push(format!("{name}: length cannot be measured exactly ({e})"))
                    }
                }
            }
        }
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

    /// Python AreaCmd.execute; `None`: only open curves (the prompt is asked again).
    fn area_report(&self, ids: &[hd::Id], unit: &str) -> Option<String> {
        let (mut total, mut err, mut count, mut notes) = (0.0, 0.0, 0, Vec::new());
        for id in ids {
            match self.measure_one(*id, false) {
                Ok(r) => {
                    total += r[0];
                    err += r[1];
                    count += 1;
                }
                Err(e) if e == "open curve" => {}
                Err(e) if e == "not a closed planar curve" => notes.push(format!(
                    "{} is not a planar closed curve",
                    self.label_of(*id)
                )),
                Err(e) => notes.push(format!("{}: {e}", self.label_of(*id))),
            }
        }
        if count == 0 {
            return (!notes.is_empty()).then(|| notes.join("\n"));
        }
        // Python `_report_unit`: the sticky Units choice, else the model unit.
        let choice = AREA_UNITS.with(|u| u.get());
        let model = {
            let a = self.history.authority.as_ref().expect("ensured");
            meters_per_unit(a.doc.units().0)
        };
        let (factor, unit_name) = match AREA_UNIT_CHOICES.iter().find(|c| c.0 == choice) {
            Some((_, name, m)) if *m > 0.0 && model > 0.0 => (model / m, *name),
            _ => (1.0, unit),
        };
        let (total, err) = (total * factor * factor, err * factor * factor);
        let u = if unit_name.is_empty() {
            String::new()
        } else {
            format!(" square {unit_name}")
        };
        let line = if count == 1 {
            measured("Area", total, err) + &u
        } else {
            format!(
                "{}{u} for {count} objects",
                measured("Cumulative Area", total, err)
            )
        };
        Some(
            std::iter::once(line)
                .chain(notes)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// Volume of every selected object, accumulated (MEASURED help: multiple objects give
    /// the cumulative volume), in the sticky `Units` choice; objects that are not closed
    /// solids are named on their own lines and left out of the total.
    fn volume_report(&self, ids: &[hd::Id], unit: &str) -> String {
        let (mut total, mut err, mut count, mut notes) = (0.0, 0.0, 0, Vec::new());
        for &id in ids {
            match self.volume_one(id) {
                Ok(r) => {
                    total += r[0];
                    err += r[1];
                    count += 1;
                }
                Err(note) => notes.push(note),
            }
        }
        if count == 0 {
            return notes.join("\n");
        }
        let choice = VOLUME_UNITS.with(|u| u.get());
        let model = {
            let a = self.history.authority.as_ref().expect("ensured");
            meters_per_unit(a.doc.units().0)
        };
        let (factor, suffix) = match AREA_UNIT_CHOICES.iter().find(|c| c.0 == choice) {
            Some(("Liter", ..)) if model > 0.0 => (model.powi(3) * 1000.0, " liters".to_string()),
            Some((_, name, m)) if *m > 0.0 && model > 0.0 => {
                ((model / m).powi(3), format!(" cubic {name}"))
            }
            _ if unit.is_empty() => (1.0, String::new()),
            _ => (1.0, format!(" cubic {unit}")),
        };
        let (total, err) = (total * factor, err * factor);
        let line = if count == 1 {
            measured("Volume", total, err) + &suffix
        } else {
            format!(
                "{}{suffix} for {count} objects",
                measured("Cumulative Volume", total, err)
            )
        };
        std::iter::once(line)
            .chain(notes)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// One object's exact volume and error bound, or the line naming why it has none.
    fn volume_one(&self, id: hd::Id) -> Result<[f64; 2], String> {
        let name = self.label_of(id);
        match self.measure_one(id, true) {
            Ok(r) => Ok([r[0], r[1]]),
            Err(e) if e == "not a closed solid" => {
                Err(match self.exact_shape(id).and_then(|b| mass(&b, false)) {
                    Ok(m) => format!(
                        "{name} is not a closed solid (open surface area: {})",
                        fmt_g(m[0].abs(), 6)
                    ),
                    Err(e) => format!("{name} is not a closed solid ({e})"),
                })
            }
            Err(e) if e == "not a solid" || e == "open curve" => {
                Err(format!("No solid named '{name}'"))
            }
            Err(e) => Err(format!("{name}: {e}")),
        }
    }

    /// AreaCentroid / VolumeCentroid (Python `_CentroidCmd.execute`): one point at the
    /// (combined, pure_core `combine_centroids`) centroid, ONE Undo step.
    fn centroid(&mut self, ids: &[hd::Id], volume: bool) -> Changed {
        let (label, tag) = if volume {
            ("Volume Centroid", "VolumeCentroid")
        } else {
            ("Area Centroid", "AreaCentroid")
        };
        let mut rows: Vec<[f64; 8]> = Vec::new();
        let mut skipped = Vec::new();
        let mut curves = 0;
        for id in ids {
            match self.measure_one(*id, volume) {
                Ok(r) => {
                    rows.push(r);
                    curves +=
                        usize::from(matches!(self.geometry_of(*id), Some(Geometry::Curve(_))));
                }
                Err(e) => skipped.push(format!("{}: {e}", self.label_of(*id))),
            }
        }
        if rows.is_empty() {
            if !volume {
                // MEASURED (Python, research_all_13 #005): nothing measurable -> the
                // object prompt again.
                self.scene.selected.clear();
                self.tooling = Some(Pending::new(Tool::AreaCentroid));
                self.ask_tool();
                return quiet();
            }
            self.hud.cmd.message(format!(
                "{tag}: {}",
                if skipped.is_empty() {
                    "nothing to measure".to_string()
                } else {
                    skipped.join("; ")
                }
            ));
            self.sync();
            return quiet();
        }
        let (c, c_err, line_label, suffix) = if rows.len() == 1 {
            let r = rows[0];
            (
                [r[2], r[3], r[4]],
                [r[5], r[6], r[7]],
                label.to_string(),
                String::new(),
            )
        } else {
            let flat: Vec<f64> = rows.iter().flatten().copied().collect();
            let mut out = [0f64; 8];
            let s = unsafe {
                narwhal_pure_core::planar_area::narwhal_pure_core_combine_centroids_v1(
                    flat.as_ptr(),
                    rows.len(),
                    out.as_mut_ptr(),
                )
            };
            if s != 0 {
                self.hud.cmd.message(format!("{tag}: nothing to measure"));
                self.sync();
                return quiet();
            }
            let objects = rows.len() - curves;
            let n = |k: usize, one: &str, many: &str| {
                if k == 1 {
                    one.to_string()
                } else {
                    format!("{k} {many}")
                }
            };
            let suffix = if volume {
                format!(" for {} solids", rows.len())
            } else if curves > 0 && objects > 0 {
                format!(
                    " for {} and {}",
                    n(objects, "1 object", "objects"),
                    n(curves, "1 planar curve", "planar curves")
                )
            } else if curves > 0 {
                format!(" for {curves} planar curves")
            } else {
                format!(" for {objects} objects")
            };
            (
                [out[2], out[3], out[4]],
                [out[5], out[6], out[7]],
                format!("Cumulative {label}"),
                suffix,
            )
        };
        let mut line = centroid_line(&line_label, c, c_err, &suffix);
        if !skipped.is_empty() {
            line += &format!("  (skipped {})", skipped.join("; "));
        }
        let done = self.history.add(&mut self.scene.doc, Geometry::Point(c));
        self.scene.rebuild();
        match done {
            Ok(_) => self.hud.cmd.message(line),
            Err(e) => self.hud.cmd.message(format!("{tag}: {e}")),
        }
        self.sync();
        edited()
    }

    /// BoundingBox (Python BoundingBoxCmd.execute): the exact world bounds of each object
    /// (OCCT), taken into the CPlane (or World) frame and unioned by pure_core's
    /// `bounding_box` (the Python route); Output=Solids makes one exact box recipe per box (a
    /// closed rectangle for a flat one), Output=Curves the face rectangles, six grouped for a
    /// 3D box. ONE Undo step.
    fn bounding_box(&mut self, p: &Pending) -> Changed {
        use narwhal_pure_core::bounding_box as bb;
        let say = |a: &mut App, m: String| {
            a.hud.cmd.message(m);
            a.sync();
            quiet()
        };
        if p.output == "Meshes" {
            return say(
                self,
                "BoundingBox: Output=Meshes is not implemented yet; only Solids and Curves are supported"
                    .into(),
            );
        }
        let f: [P3; 4] = if p.world {
            [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
        } else {
            self.scene.views[self.scene.active].camera.cplane
        };
        let frame = bb::Frame {
            origin: f[0],
            xaxis: f[1],
            yaxis: f[2],
            zaxis: f[3],
        };
        let mut measured_boxes: Vec<[f64; 6]> = Vec::new();
        for id in &p.objects {
            let a = self.history.authority.as_ref().expect("ensured");
            let b = match a.doc.exact_bounds(*id) {
                Ok(b) => b,
                Err(e) => {
                    let m = format!("BoundingBox: {}: {}", self.label_of(*id), e.message());
                    return say(self, m);
                }
            };
            match bb::frame_bounds([b[0], b[1], b[2]], [b[3], b[4], b[5]], frame) {
                Some(fb) => measured_boxes.push(fb),
                None => {
                    return say(
                        self,
                        "BoundingBox: invalid bounding-box coordinates or frame".into(),
                    )
                }
            }
        }
        let groups: Vec<[f64; 6]> = if p.cumulative {
            let flat: Vec<f64> = measured_boxes.iter().flatten().copied().collect();
            match bb::union_bounds(&flat) {
                Ok(u) => vec![u],
                Err(_) => return say(self, "BoundingBox: Nothing selected".into()),
            }
        } else {
            measured_boxes
        };
        let lohi = |g: &[f64; 6]| ([g[0], g[1], g[2]], [g[3], g[4], g[5]]);
        // Reference help: Output=None "Reports the dimensions of the bounding box at the
        // command line" -- nothing is added, no Undo step.
        if p.output == "None" {
            for g in &groups {
                let (lo, hi) = lohi(g);
                self.hud.cmd.message(bbox_report("BoundingBox", lo, hi));
            }
            self.sync();
            return quiet();
        }
        let world = |u: f64, v: f64, w: f64| {
            [0, 1, 2].map(|i| f[0][i] + u * f[1][i] + v * f[2][i] + w * f[3][i])
        };
        let rect = |r: &[[f64; 3]; 5]| {
            Geometry::Curve(NurbsCurve {
                order: 2,
                knots: (0..5).map(f64::from).collect(),
                cvs: r.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
                rational: false,
            })
        };
        // (geometry, grouped) per output box.
        let mut made: Vec<(Vec<Geometry>, [f64; 6])> = Vec::new();
        for g in &groups {
            let (lo, hi) = lohi(g);
            let Some(r) = bb::face_rectangles(lo, hi, frame, 1e-12) else {
                return say(
                    self,
                    "BoundingBox: invalid bounding-box coordinates or frame".into(),
                );
            };
            let rects = &r.rects[..r.count];
            if p.output == "Curves" {
                if rects.is_empty() {
                    return say(
                        self,
                        "BoundingBox: Output=Curves requires a non-degenerate planar or 3D bounding box"
                            .into(),
                    );
                }
                made.push((rects.iter().map(rect).collect(), *g));
                continue;
            }
            match rects.len() {
                1 => made.push((vec![rect(&rects[0])], *g)),
                6 => {
                    let size = sub(hi, lo);
                    let o = world(lo[0], lo[1], lo[2]);
                    let m = [
                        f[1][0], f[2][0], f[3][0], o[0], f[1][1], f[2][1], f[3][1], o[1], f[1][2],
                        f[2][2], f[3][2], o[2], 0.0, 0.0, 0.0, 1.0,
                    ];
                    let json = serde_json::json!({
                        "kind": "box", "dx": size[0], "dy": size[1], "dz": size[2],
                        "xform": m.to_vec(),
                    });
                    made.push((
                        vec![Geometry::Solid(crate::exact::Source::Recipe(
                            json.to_string(),
                        ))],
                        *g,
                    ));
                }
                _ => {
                    return say(
                        self,
                        "BoundingBox: Output=Solids needs a planar or 3D bounding box; \
                         BoundingBox is a line or a point"
                            .into(),
                    )
                }
            }
        }
        // Python: each object is named `BoundingBox<n>`; several rectangles of one box
        // join a new group "Group<n>" (n from 0, the first free name), all in the SAME
        // Undo step as the objects.
        let mut taken: Vec<String> = self
            .history
            .authority
            .as_ref()
            .map(|a| a.doc.groups().iter().map(|g| g.name.clone()).collect())
            .unwrap_or_default();
        let mut attrs = Vec::new();
        let mut group_names = Vec::new();
        let mut reports = Vec::new();
        for (geoms, g) in &made {
            let (lo, hi) = lohi(g);
            let mut mine = self.history.named("BoundingBox", vec![None; geoms.len()]);
            if mine.len() == 1 {
                reports.push(bbox_report(mine[0].name.as_deref().unwrap_or(""), lo, hi));
            } else {
                let name = (0..)
                    .map(|n| format!("Group{n}"))
                    .find(|n| !taken.contains(n))
                    .expect("unbounded");
                taken.push(name.clone());
                for m in &mut mine {
                    m.group = Some(group_names.len());
                }
                reports.push(bbox_report(&name, lo, hi));
                group_names.push(name);
            }
            attrs.extend(mine);
        }
        self.history.set_new_attrs(attrs, group_names);
        let all: Vec<Geometry> = made.iter().flat_map(|(g, _)| g.clone()).collect();
        let done = self
            .history
            .add_all(&mut self.scene.doc, all, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        if let Err(e) = done {
            return say(self, format!("BoundingBox: {e}"));
        }
        if p.output == "Curves" && made.iter().any(|(g, _)| g.len() > 1) {
            let _ = self.after_layer_edit(Ok(String::new()));
        }
        for r in reports {
            self.hud.cmd.message(r);
        }
        self.sync();
        edited()
    }

    /// ChangeDegree (Python ChangeDegreeCmd.execute): an exact raise (pure_core
    /// `increase_degree`, `NurbsCurve.IncreaseDegree`'s piecewise-Bezier elevation) or a
    /// tolerance-checked lowering (pure_core `lower_degree_approx`) at the document
    /// tolerance; every changed curve keeps its id, ONE Undo step.
    /// The degree ChangeDegree offers by default: the first chosen curve's current one.
    fn change_degree_default(&self) -> Option<usize> {
        let p = self.tooling.as_ref()?;
        p.objects
            .iter()
            .find_map(|id| match self.geometry_of(*id)? {
                Geometry::Curve(c) => Some(c.order - 1),
                _ => None,
            })
            .or_else(|| p.subcrv_span.as_ref().map(|c| c.order - 1))
    }

    fn change_degree(&mut self, p: Pending, answer: &str) -> Changed {
        let degree: Option<f64> = answer.trim().parse().ok();
        let say = |a: &mut App, m: &str| {
            a.hud.cmd.message(m.to_string());
            a.sync();
            quiet()
        };
        let Some(degree) = degree.filter(|d| d.is_finite()) else {
            return say(self, "ChangeDegree: the degree must be a whole number");
        };
        if degree.fract() != 0.0 || degree < 1.0 {
            return say(
                self,
                "ChangeDegree: the degree must be a whole number of at least 1",
            );
        }
        let target = degree as usize;
        let tol = {
            let a = self.history.authority.as_ref().expect("ensured");
            a.doc.units().1
        };
        let mut lines = Vec::new();
        let mut new: Vec<([u8; 16], Geometry)> = Vec::new();
        for id in &p.objects {
            let name = self.label_of(*id);
            let Some(g) = self.geometry_of(*id) else {
                lines.push(format!("{name}: no object by that name"));
                continue;
            };
            let Geometry::Curve(c) = g else {
                lines.push(format!(
                    "{name}: is not a curve -- ChangeDegree applies to curves (surfaces need \
                     separate u and v values, which this command does not take)"
                ));
                continue;
            };
            let (out, line) = Self::change_degree_curve(&c, &name, target, p.deformable, tol);
            lines.push(line);
            if let Some(c) = out {
                new.push((id.0, Geometry::Curve(c)));
            }
        }
        // A SubCrv span (only READ from its source, "temporarily shorten"): its
        // changed copy is a NEW curve, in the same Undo record (OURS: the documented
        // input is "part of a curve"; the source keeps its degree).
        let mut added: Vec<Geometry> = Vec::new();
        if let Some(span) = &p.subcrv_span {
            let (out, line) = Self::change_degree_curve(span, "SubCrv", target, p.deformable, tol);
            lines.push(line);
            added.extend(out.map(Geometry::Curve));
        }
        let changed = new.len();
        if changed > 0 || !added.is_empty() {
            let names: Vec<String> = self
                .scene
                .doc
                .objects
                .iter()
                .filter(|o| new.iter().any(|(i, _)| *i == o.id))
                .map(|o| o.id_string())
                .collect();
            let keep = self.selection_names();
            let edit = |id: &[u8; 16], g: &mut Geometry| {
                *g = new
                    .iter()
                    .find(|(i, _)| i == id)
                    .expect("planned")
                    .1
                    .clone();
                Ok(())
            };
            let done = if added.is_empty() {
                self.history
                    .modify_each(&mut self.scene.doc, &names, edit)
                    .map(|_| ())
            } else {
                self.history
                    .modify_and_add(
                        &mut self.scene.doc,
                        &names,
                        edit,
                        added.clone(),
                        crate::edit::DEFAULT_COLOR,
                    )
                    .map(|_| ())
            };
            self.scene.rebuild();
            self.select_names(&keep);
            if let Err(e) = done {
                return say(self, &format!("ChangeDegree: {e}"));
            }
        }
        let mut head = format!(
            "{changed} object{} changed",
            if changed != 1 { "s" } else { "" }
        );
        if changed < p.objects.len() {
            head += &format!(" -- {} not changed", p.objects.len() - changed);
        }
        if !added.is_empty() {
            head += ", 1 curve added from SubCrv";
        }
        self.hud.cmd.message(head);
        for l in lines {
            self.hud.cmd.message(l);
        }
        self.sync();
        edited()
    }

    /// ChangeDegree on one curve: the changed curve (None: unchanged) and the line that
    /// reports it.
    fn change_degree_curve(
        c: &NurbsCurve,
        name: &str,
        target: usize,
        deformable: bool,
        tol: f64,
    ) -> (Option<NurbsCurve>, String) {
        let mut lines: Vec<String> = Vec::new();
        let mut out: Option<NurbsCurve> = None;
        let current = c.order - 1;
        if deformable && current != target {
            // Deformable=Yes: simple (uniform) interior knots at the new degree,
            // as many control points as before (at least degree + 1); the shape
            // may change, by the reported deviation.
            use narwhal_pure_core::rebuild_curve as rb;
            let n = (c.cvs.len() / 4).max(target + 1);
            match rb::rebuild_curve(c.order, &c.knots, &c.cvs, c.rational, n, target, false, tol) {
                Ok(r) => {
                    lines.push(format!(
                        "{name}: degree {current} -> {target} (Deformable), max deviation {}",
                        fmt_g(r.deviation, 6)
                    ));
                    out = Some(NurbsCurve {
                        order: r.order,
                        knots: r.knots,
                        cvs: r.cvs,
                        rational: false,
                    });
                }
                Err(e) => lines.push(format!("{name}: ChangeDegree: {e}")),
            }
        } else if current == target {
            lines.push(format!(
                "{name}: already degree {current} (nothing to raise)"
            ));
        } else if current > target {
            use narwhal_pure_core::curve_degree_approx as cda;
            match cda::lower_degree_approx(c.order, &c.knots, &c.cvs, c.rational, target, tol, 0) {
                Ok(r) => {
                    out = Some(NurbsCurve {
                        order: target + 1,
                        knots: r.knots.clone(),
                        cvs: r.cvs.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
                        rational: false,
                    });
                    lines.push(format!(
                        "{name}: ChangeDegree: degree {current} -> {target}, max deviation {} (tolerance {})",
                        fmt_g(r.max_deviation, 6),
                        fmt_g(tol, 6)
                    ));
                }
                Err(cda::LowerDegreeApproxError::ToleranceNotMet { best_deviation }) => {
                    lines.push(format!(
                        "{name}: ChangeDegree: cannot lower degree {current} -> {target} within \
                         tolerance {} (best deviation {} exceeded tolerance with knot budget)",
                        fmt_g(tol, 6),
                        fmt_g(best_deviation, 6)
                    ))
                }
                Err(_) => lines.push(format!(
                    "{name}: ChangeDegree: invalid NURBS curve or degree-lowering parameters (-2)"
                )),
            }
        } else {
            match narwhal_pure_core::curve_degree_approx::increase_degree(
                c.order, &c.knots, &c.cvs, target,
            ) {
                Some((knots, cvs)) => {
                    out = Some(NurbsCurve {
                        order: target + 1,
                        knots,
                        cvs,
                        rational: c.rational,
                    });
                    lines.push(format!("{name}: degree raised {current} -> {target}"));
                }
                None => lines.push(format!(
                    "{name}: could not raise degree from {current} to {target}"
                )),
            }
        }
        (out, lines.pop().unwrap_or_default())
    }

    fn document_tolerance(&self) -> f64 {
        let a = self.history.authority.as_ref().expect("ensured");
        a.doc.units().1
    }

    /// ReducePolyline (#1210): the vertices within `tolerance` of the simplified path go
    /// (`narwhal_pure_core::reduce_polyline`). The ones that stay keep their exact control
    /// points and knots, and every changed polyline keeps its id. ONE Undo step.
    fn reduce_polylines(&mut self, ids: &[hd::Id], tolerance: f64, copy: bool) -> Changed {
        use narwhal_pure_core::reduce_polyline::{reduce_polyline, Reduction};
        let mut lines = Vec::new();
        let mut new: Vec<([u8; 16], Geometry)> = Vec::new();
        for id in ids {
            let name = self.label_of(*id);
            let c = match self.geometry_of(*id) {
                Some(Geometry::Curve(c)) if c.order == 2 => c,
                _ => {
                    lines.push(format!("{name}: is not a polyline"));
                    continue;
                }
            };
            let points: Vec<P3> = c
                .cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect();
            // Degree 1: each vertex has one knot of its own.
            let plan = (c.knots.len() == points.len())
                .then(|| reduce_polyline(&points, tolerance))
                .flatten();
            match plan {
                Some(Reduction::Keep(kept)) => {
                    lines.push(format!(
                        "{name}: {} -> {} vertices",
                        points.len(),
                        kept.len()
                    ));
                    new.push((
                        id.0,
                        Geometry::Curve(NurbsCurve {
                            knots: kept.iter().map(|&i| c.knots[i]).collect(),
                            cvs: kept
                                .iter()
                                .flat_map(|&i| c.cvs[4 * i..4 * i + 4].iter().copied())
                                .collect(),
                            ..c
                        }),
                    ));
                }
                Some(Reduction::Unchanged) => {
                    lines.push(format!("{name}: no vertex to remove"));
                }
                Some(Reduction::Collapses) => lines.push(format!(
                    "{name}: the closed polyline would collapse at this tolerance"
                )),
                None => lines.push(format!("{name}: has invalid curve data")),
            }
        }
        let changed = new.len();
        if changed > 0 && copy {
            // Copy=Yes: the reduced polylines are new objects (ONE Undo step).
            let made = new.iter().map(|(_, g)| g.clone()).collect();
            let r = self
                .history
                .add_all(&mut self.scene.doc, made, crate::edit::DEFAULT_COLOR);
            self.scene.rebuild();
            if let Err(e) = r {
                self.hud.cmd.message(format!("ReducePolyline: {e}"));
                self.sync();
                return quiet();
            }
        } else if changed > 0 {
            let names: Vec<String> = self
                .scene
                .doc
                .objects
                .iter()
                .filter(|o| new.iter().any(|(id, _)| *id == o.id))
                .map(|o| o.id_string())
                .collect();
            let keep = self.selection_names();
            let done = self
                .history
                .modify_each(&mut self.scene.doc, &names, |id, g| {
                    let planned = new.iter().find(|(i, _)| i == id).expect("planned");
                    *g = planned.1.clone();
                    Ok(())
                });
            self.scene.rebuild();
            self.select_names(&keep);
            if let Err(e) = done {
                self.hud.cmd.message(format!("ReducePolyline: {e}"));
                self.sync();
                return quiet();
            }
        }
        let s = if changed == 1 { "" } else { "s" };
        let mut head = format!("{changed} polyline{s} reduced");
        if changed < ids.len() {
            head += &format!(" -- {} not changed", ids.len() - changed);
        }
        self.hud.cmd.message(head);
        for l in lines {
            self.hud.cmd.message(l);
        }
        self.sync();
        if changed > 0 {
            edited()
        } else {
            quiet()
        }
    }

    /// Rebuild (Python RebuildCmd.execute): each curve rebuilt by pure_core
    /// `rebuild_curve`, each untrimmed single surface by `rebuild_surface`, replacing the
    /// input (DeleteInput) as ONE Undo step; Python's report line.
    fn rebuild(&mut self, p: &Pending) -> Changed {
        use narwhal_pure_core::rebuild_curve as rb;
        let o = &p.rebuild;
        let tol = {
            let a = self.history.authority.as_ref().expect("ensured");
            a.doc.units().1
        };
        let (mut done_curves, mut done_surfaces, mut worst) = (0usize, 0usize, 0f64);
        let (mut skipped, mut notes) = (Vec::new(), Vec::new());
        let mut out: Vec<(String, Geometry)> = Vec::new();
        for id in &p.objects {
            let name = self.label_of(*id);
            let display = self
                .scene
                .doc
                .objects
                .iter()
                .find(|x| x.id == id.0)
                .map(|x| x.id_string())
                .unwrap_or_default();
            match self.geometry_of(*id) {
                Some(Geometry::Curve(c)) => {
                    let (own_n, own_p) = own_counts(&c);
                    let n = o.point_count[0].unwrap_or(own_n as i64);
                    let d = o.degree[0].unwrap_or(own_p as i64);
                    let (n, d) = rb::normalize_counts(n, d, o.last_point_count[0]);
                    match rb::rebuild_curve(
                        c.order,
                        &c.knots,
                        &c.cvs,
                        c.rational,
                        n,
                        d,
                        o.preserve_tangents,
                        tol,
                    ) {
                        Ok(r) => {
                            notes.extend(r.notes.clone());
                            worst = worst.max(r.deviation);
                            out.push((
                                display,
                                Geometry::Curve(NurbsCurve {
                                    order: r.order,
                                    knots: r.knots,
                                    cvs: r.cvs,
                                    rational: false,
                                }),
                            ));
                            done_curves += 1;
                        }
                        Err(e) => skipped.push(format!("{name} ({e})")),
                    }
                }
                Some(Geometry::Brep { faces, edges })
                    if crate::authority::surface_object(&faces, &edges) =>
                {
                    let s = &faces[0].surface;
                    let closed = [closed_dir(s, 0), closed_dir(s, 1)];
                    let own = |k: usize| {
                        let n = s.count[k] - usize::from(closed[k]);
                        (n as i64, (s.order[k] - 1) as i64)
                    };
                    let pick = |k: usize| {
                        let (n, d) = own(k);
                        rb::normalize_counts(
                            o.point_count[k].unwrap_or(n),
                            o.degree[k].unwrap_or(d),
                            o.last_point_count[k],
                        )
                    };
                    let ((nu, pu), (nv, pv)) = (pick(1), pick(2));
                    let _ = own;
                    match rb::rebuild_surface(
                        s.order,
                        s.count,
                        [&s.knots[0], &s.knots[1]],
                        &s.cvs,
                        s.rational,
                        closed,
                        [nu, nv],
                        [pu, pv],
                    ) {
                        Ok((order, count, knots, cvs, dev)) => {
                            worst = worst.max(dev);
                            let surface = crate::document::NurbsSurface {
                                order,
                                count,
                                knots,
                                cvs,
                                rational: false,
                            };
                            out.push((
                                display,
                                Geometry::Brep {
                                    faces: vec![crate::document::Face {
                                        surface,
                                        planar: false,
                                        outer_loop: Vec::new(),
                                        inner_loops: Vec::new(),
                                        uv_loops: Vec::new(),
                                    }],
                                    edges: Vec::new(),
                                },
                            ));
                            done_surfaces += 1;
                        }
                        Err(e) => skipped.push(format!("{name} ({e})")),
                    }
                }
                Some(Geometry::Brep { faces, .. }) if faces.len() > 1 => skipped.push(format!(
                    "{name} (rebuilding polysurfaces is not implemented yet)"
                )),
                Some(Geometry::Brep { .. }) => skipped.push(format!(
                    "{name} (rebuilding trimmed surfaces is not implemented yet)"
                )),
                Some(Geometry::Solid(_)) => skipped.push(format!(
                    "{name} (rebuilding solids with an analytic master is not implemented yet)"
                )),
                Some(Geometry::Mesh { .. }) => {
                    skipped.push(format!("{name} (rebuilding Mesh is not implemented yet)"))
                }
                Some(_) => {
                    skipped.push(format!("{name} (rebuilding Point is not implemented yet)"))
                }
                None => skipped.push(format!("{name} (not found)")),
            }
        }
        let done = done_curves + done_surfaces;
        if done == 0 {
            let mut m = "Rebuild: nothing rebuilt".to_string();
            if !skipped.is_empty() {
                m += &format!(" -- {}", skipped.join("; "));
            }
            self.hud.cmd.message(m);
            self.sync();
            return quiet();
        }
        let remove: Vec<String> = if o.delete_input {
            out.iter().map(|(n, _)| n.clone()).collect()
        } else {
            Vec::new()
        };
        let geoms: Vec<Geometry> = out.into_iter().map(|(_, g)| g).collect();
        let made = self.history.replace(
            &mut self.scene.doc,
            &remove,
            geoms,
            crate::edit::DEFAULT_COLOR,
        );
        self.scene.rebuild();
        let made = match made {
            Ok(m) => m,
            Err(e) => {
                self.hud.cmd.message(format!("Rebuild: {e}"));
                self.sync();
                return quiet();
            }
        };
        let kind = if done_surfaces == 0 {
            "curve(s)"
        } else if done_curves == 0 {
            "surface(s)"
        } else {
            "object(s)"
        };
        let mut msg = format!(
            "Rebuilt {done} {kind} -> {}. Maximum deviation = {}",
            made.join(", "),
            fmt_g(worst, 6)
        );
        notes.sort();
        notes.dedup();
        if !notes.is_empty() {
            msg += &format!(" ({})", notes.join("; "));
        }
        if !skipped.is_empty() {
            msg += &format!("; skipped {}", skipped.join("; "));
        }
        self.hud.cmd.message(msg);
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
                    0 => Err(format!("{cmd}: group '{n}' was not found")),
                    1 => Ok(Some(m[0])),
                    k => Err(format!(
                        "{cmd}: group name '{n}' is ambiguous ({k} matches)"
                    )),
                }
            }
            GroupTarget::Member(id) => {
                let g = self.groups_of(*id);
                let name = self.label_of(*id);
                match g.len() {
                    0 if tool == Tool::AddToGroup => {
                        Err(format!("{cmd}: '{name}' is not in a group"))
                    }
                    0 => Err(format!(
                        "{cmd}: '{name}' is not a group or a grouped object"
                    )),
                    1 => Ok(Some(g[0])),
                    k if tool == Tool::AddToGroup => Err(format!(
                        "{cmd}: '{name}' is in {k} groups -- type the group name"
                    )),
                    k => Err(format!(
                        "{cmd}: selected target '{name}' is ambiguous ({k} groups)"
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
                format!("RemoveFromGroup: '{name}' is not a group or a grouped object")
            } else {
                format!("RemoveFromGroup: selected target '{name}' is ambiguous ({g} groups)")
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
        let copy = p.copy;
        let done = a.step("RemoveFromGroup", |t| {
            for mut o in todo {
                o.attributes.groups.retain(|g| *g != group);
                if copy {
                    // Python `_copy_object`: a copy with the source's properties and its
                    // other group memberships; the source stays in the group.
                    o.id = hd::Id::new_random();
                    t.add_object(o)?;
                } else {
                    t.replace_object(o)?;
                }
            }
            Ok(())
        });
        self.finish_group_edit(vec![match done {
            Ok(()) if copy => format!("RemoveFromGroup: copied {n} object(s)"),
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
                "SetGroupName: group name '{new_name}' is ambiguous ({} matches)",
                matches.len()
            )]);
        }
        if let Some(m) = matches.first() {
            if !selected.contains(m) {
                return self.finish_group_edit(vec![format!(
                    "SetGroupName: group name '{new_name}' already exists"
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
                "SetGroupName: group is already named '{new_name}'"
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
            Ok(()) if n == 1 => format!("SetGroupName: renamed group to '{new_name}'"),
            Ok(()) => format!("SetGroupName: combined {n} groups into '{new_name}'"),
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

/// The tools whose object step takes the shared `SubCrv` picker (MEASURED help: "Type
/// subcrv to select part of a curve as input" on Intersect, Length, ChangeDegree and
/// ExtractPt). `second`: the tool is past its object step (ChangeDegree's degree).
fn takes_subcrv(tool: Tool, second: bool) -> bool {
    match tool {
        Tool::Intersect | Tool::Length | Tool::ExtractPt => true,
        Tool::ChangeDegree => !second,
        _ => false,
    }
}

/// A typed `Name[=Yes|No]` option (bare toggles), case-insensitive.
fn yes_no_option(text: &str, name: &str) -> Option<fn(bool) -> bool> {
    let t = text.trim().to_ascii_lowercase().replace(' ', "");
    let (w, v) = t.split_once('=').unwrap_or((&t, ""));
    if w != name {
        return None;
    }
    match v {
        "" => Some(|b| !b),
        "yes" => Some(|_| true),
        "no" => Some(|_| false),
        _ => None,
    }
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
    fn last_line(a: &App) -> String {
        a.prompt()
    }

    /// Python DistanceCmd's two report lines for w0,0,0 -> w3,4,0 (MEASURED there).
    #[test]
    fn distance_reports_like_python() {
        let mut a = app();
        typed(&mut a, "Distance\n0,0,0\n3,4,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("First point for distance ( Units=ModelUnits ):"),
            "{t}"
        );
        assert!(
            t.contains("Second point for distance ( Units=ModelUnits ):"),
            "{t}"
        );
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

    /// MEASURED help: several selected solids give ONE cumulative volume (not the first
    /// object's), and the Units choice converts it (Liter included).
    #[cfg(feature = "exact")]
    #[test]
    fn volume_accumulates_every_selected_solid_with_units() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        typed(&mut a, "Box\n10,0,0\n13,4,0\n2\n");
        let pi = std::f64::consts::PI;
        let total = 20.0 * pi + 24.0;
        select(&mut a, &[0, 1]);
        typed(&mut a, "Volume\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(" for 2 objects"), "{t}");
        assert!(
            (number_after(&a, "Cumulative Volume = ") - total).abs() < 1e-6,
            "{t}"
        );
        // Units=Liter in a millimetre model: 1 L = 1e6 mm^3.
        a.scene.selected.clear();
        typed(&mut a, "Volume\nUnits=Liter\n");
        select(&mut a, &[0, 1]);
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(" liters for 2 objects"), "{t}");
        assert!(
            (number_after(&a, "Cumulative Volume = ") - total * 1e-6).abs() < 1e-12,
            "{t}"
        );
        a.scene.selected.clear();
        typed(&mut a, "Volume\nUnits=ModelUnits\n\u{1b}");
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
        assert!(said(&a, "SetGroupName: renamed group to 'Bolts'"));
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

    fn number_after(a: &App, prefix: &str) -> f64 {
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
            .trim_end_matches(',')
            .split(',')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    /// Area of a closed planar curve (Green's theorem on the exact NURBS, as Python), its
    /// Units option, and AreaCentroid placing a point at the circle's centre.
    #[test]
    fn closed_curve_area_units_and_centroid() {
        let mut a = app();
        typed(&mut a, "Circle\n3,4,0\n2\n");
        select(&mut a, &[0]);
        typed(&mut a, "Area\n");
        let pi = std::f64::consts::PI;
        assert!((number_after(&a, "Area = ") - 4.0 * pi).abs() < 1e-9);
        // Units=Inch (a millimetre model): square inches, then back to ModelUnits.
        a.scene.selected.clear();
        typed(&mut a, "Area\nUnits=Inch\n");
        select(&mut a, &[0]);
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("square inches"), "{t}");
        assert!(
            (number_after(&a, "Area = ") - 4.0 * pi / 645.16).abs() < 1e-9,
            "{t}"
        );
        a.scene.selected.clear();
        typed(&mut a, "Area\nUnits=Liter\n");
        assert!(said(&a, "Area: Liter is a volume unit, not an area unit"));
        typed(&mut a, "Units=ModelUnits\n");
        typed(&mut a, "\u{1b}");
        select(&mut a, &[0]);
        typed(&mut a, "AreaCentroid\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Area Centroid = 3,4,0 (+/- "), "{t}");
        let Geometry::Point(c) = a.scene.doc.objects.last().unwrap().geometry else {
            panic!("{t}")
        };
        assert!(
            (c[0] - 3.0).abs() < 1e-9 && (c[1] - 4.0).abs() < 1e-9,
            "{c:?}"
        );
    }

    /// Angle TwoObjects (two lines), typed object names, and Orient's Enter default.
    #[test]
    fn two_objects_typed_names_and_orient_default() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,0,0\n0,3,0\n");
        a.scene.selected.clear();
        a.sync();
        let n0 = a.scene.doc.objects[0].id_string();
        let n1 = a.scene.doc.objects[1].id_string();
        typed(&mut a, &format!("Angle\nTwoObjects\n{n0}\n{n1}\n\n"));
        assert!(said(&a, "Angle = 90.000"), "{:?}", a.hud.cmd.transcript());
        select(&mut a, &[]);
        typed(&mut a, &format!("Length\n{n1}\n"));
        assert!(said(&a, "Length = 3"), "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "Length\nnothing\n");
        assert!(said(
            &a,
            "nothing is not a curve -- select curves to measure"
        ));
        typed(&mut a, "\u{1b}");
        // Orient: Enter at "Target point 1 <Reference point 1>" keeps reference point 1.
        select(&mut a, &[0]);
        typed(&mut a, "Orient\n0,0,0\n4,0,0\n\n0,4,0\n");
        let want = [0.0, 0.0, 0.0, 1.0, 0.0, 4.0, 0.0, 1.0];
        let moved = a.scene.doc.objects.iter().any(|o| {
            matches!(&o.geometry, Geometry::Curve(c)
                if c.cvs.iter().zip(want).all(|(x, y)| (x - y).abs() < 1e-12))
        });
        assert!(moved, "{:?}", a.hud.cmd.transcript());
    }

    /// BoundingBox Output=Curves: six face rectangles grouped "Group0"; RemoveFromGroup
    /// Copy=Yes copies the member out of the group.
    #[cfg(feature = "exact")]
    #[test]
    fn bounding_box_curves_and_remove_copy() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        a.scene.selected.clear();
        a.sync();
        let n = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("BoundingBox\nOutput=Curves\nCoordinateSystem=World\n{n}\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("Group0: min (-2, -2, 0) max (2, 2, 5) size (4 x 4 x 5)"),
            "{t}"
        );
        assert_eq!(a.scene.doc.objects.len(), 7, "{t}");
        let doc = |a: &App| a.history.authority.as_ref().unwrap().doc.object_ids().len();
        let before = doc(&a);
        select(&mut a, &[]);
        typed(&mut a, "RemoveFromGroup\nGroup0\nCopy=Yes\n");
        select(&mut a, &[1]);
        typed(&mut a, "\n");
        assert!(
            said(&a, "RemoveFromGroup: copied 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(doc(&a), before + 1);
        select(&mut a, &[]);
        typed(&mut a, "BoundingBox\nOutput=Meshes\n");
        select(&mut a, &[0]);
        typed(&mut a, "\n");
        assert!(said(
            &a,
            "BoundingBox: Output=Meshes is not implemented yet"
        ));
    }

    /// AreaCentroid / VolumeCentroid on a closed mesh box (reference help lists meshes):
    /// the centroid point lands at the box centre.
    #[test]
    fn centroids_of_a_mesh_box() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=3\nZCount=4\n0,0,0\n2,3,0\n4\n",
        );
        let k = a.scene.doc.objects.len() as u32 - 1;
        for cmd in ["AreaCentroid", "VolumeCentroid"] {
            select(&mut a, &[k]);
            typed(&mut a, &format!("{cmd}\n"));
            let t = a.hud.cmd.transcript().join("\n");
            let Geometry::Point(c) = a.scene.doc.objects.last().unwrap().geometry else {
                panic!("{cmd}: no centroid point: {t}")
            };
            assert!(
                (c[0] - 1.0).abs() < 1e-9 && (c[1] - 1.5).abs() < 1e-9 && (c[2] - 2.0).abs() < 1e-9,
                "{cmd}: {c:?} {t}"
            );
        }
    }

    /// BoundingBox Output=None (reference help): the size is reported, nothing is added.
    #[cfg(feature = "exact")]
    #[test]
    fn bounding_box_output_none_reports_only() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        a.scene.selected.clear();
        a.sync();
        let n = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("BoundingBox\nOutput=None\nCoordinateSystem=World\n{n}\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("BoundingBox: min (-2, -2, 0) max (2, 2, 5) size (4 x 4 x 5)"),
            "{t}"
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{t}");
    }

    /// ChangeDegree: an exact raise (same curve, one Undo), and a tolerance-checked lowering
    /// that recovers a raised curve; Python's report lines.
    #[test]
    fn change_degree_raises_exactly_and_lowers_within_tolerance() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        select(&mut a, &[0]);
        let u = undos(&a);
        let before = a.scene.doc.objects[0].geometry.clone();
        typed(&mut a, "ChangeDegree\n5\n");
        assert_eq!(undos(&a), u + 1);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("1 object changed"), "{t}");
        assert!(t.contains(": degree raised 2 -> 5"), "{t}");
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        assert_eq!(c.order, 6);
        let Geometry::Curve(b) = before else { panic!() };
        let l0 = curve_length(&b).unwrap();
        assert!((curve_length(c).unwrap() - l0).abs() < 1e-9);
        // A raised line lowers back to degree 1 exactly.
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        select(&mut a, &[1]);
        typed(&mut a, "ChangeDegree\n3\n");
        select(&mut a, &[1]);
        typed(&mut a, "ChangeDegree\n1\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("ChangeDegree: degree 3 -> 1, max deviation"),
            "{t}"
        );
        select(&mut a, &[1]);
        typed(&mut a, "ChangeDegree\n1.5\n");
        assert!(said(
            &a,
            "ChangeDegree: the degree must be a whole number of at least 1"
        ));
    }

    /// ChangeDegree and ExtractPt take the shared SubCrv picker (help: "Type subcrv to
    /// select part of a curve as input"): the part (2,0,0)-(8,0,0) of a line is cut
    /// exactly and only READ -- ChangeDegree adds its raised copy as a new curve in ONE
    /// Undo record and ExtractPt places the part's control points; the source line is
    /// untouched either way.
    #[test]
    fn change_degree_and_extract_pt_take_subcrv() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let source = a.scene.doc.objects[0].id_string();
        let before = curve_of(&a, 0);
        let u = undos(&a);
        typed(&mut a, "ChangeDegree\n");
        assert_eq!(last_line(&a), "Select the objects ( SubCrv ):");
        typed(&mut a, &format!("SubCrv\n{source}\n2,0,0\n8,0,0\n"));
        assert_eq!(last_line(&a), "Select the objects ( SubCrv ):");
        typed(&mut a, "\n");
        assert_eq!(last_line(&a), "Degree <1> ( Deformable=No ):");
        typed(&mut a, "3\n");
        assert_eq!(undos(&a), u + 1, "{:?}", a.hud.cmd.transcript());
        assert!(said(&a, "0 objects changed, 1 curve added from SubCrv"));
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(curve_of(&a, 0), before, "the source keeps its degree");
        let c = curve_of(&a, 1);
        assert_eq!(c.order, 4);
        assert!((curve_length(&c).unwrap() - 6.0).abs() < 1e-9);
        let p0 = [c.cvs[0] / c.cvs[3], c.cvs[1] / c.cvs[3]];
        assert!((p0[0] - 2.0).abs() < 1e-9 && p0[1].abs() < 1e-9, "{p0:?}");

        let mut b = app();
        typed(&mut b, "Line\n0,0,0\n10,0,0\n");
        let source = b.scene.doc.objects[0].id_string();
        let before = curve_of(&b, 0);
        typed(
            &mut b,
            &format!("ExtractPt\nsubcrv\n{source}\n8,0,0\n2,0,0\n\n"),
        );
        let pts: Vec<P3> = b
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(pts.len(), 2, "{:?}", b.hud.cmd.transcript());
        // Picked end first: the part runs from 8 to 2 (subcrv.htm direction rule).
        assert!((pts[0][0] - 8.0).abs() < 1e-9 && (pts[1][0] - 2.0).abs() < 1e-9);
        assert_eq!(b.scene.doc.objects.len(), 3, "the part is never added");
        assert_eq!(curve_of(&b, 0), before, "the source is untouched");
    }

    fn curve_of(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            _ => panic!("object {k} is not a curve"),
        }
    }

    /// ReducePolyline (#1210): only whole vertices go, the others keep their exact control
    /// points and knots, both polylines change in one Undo step, and Undo restores them.
    #[test]
    fn reduce_polyline_keeps_exact_vertices_and_one_undo_restores_them() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        // A corner at (4, 0); (2, 0.25) lies 0.25 off the first side, (4, 2) on the second.
        typed(&mut a, "Polyline\n0,0,0\n2,0.25,0\n4,0,0\n4,2,0\n4,3,0\n\n");
        // A closed 4 x 4 square with a vertex on the middle of its first side.
        typed(
            &mut a,
            "Polyline\n10,0,0\n12,0,0\n14,0,0\n14,4,0\n10,4,0\n10,0,0\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        let before = [curve_of(&a, 0), curve_of(&a, 1)];
        assert_eq!([before[0].cvs.len(), before[1].cvs.len()], [20, 24]);
        let ids = [0, 1].map(|k: usize| a.scene.doc.objects[k].id);
        let u = undos(&a);

        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "ReducePolyline\n");
        assert!(said(&a, "Select polylines to reduce:"));
        select(&mut a, &[0, 1]);
        typed(&mut a, "\n");
        assert!(said(&a, "Tolerance <"));
        typed(&mut a, "-1\n");
        assert!(said(
            &a,
            "ReducePolyline: the tolerance must be a number of at least 0"
        ));
        typed(&mut a, "0.25\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("2 polylines reduced"), "{t}");
        assert!(t.contains(": 5 -> 3 vertices"), "{t}");
        assert!(t.contains(": 6 -> 5 vertices"), "{t}");
        assert_eq!(undos(&a), u + 1);
        for (k, kept) in [(0, vec![0, 2, 4]), (1, vec![0, 2, 3, 4, 5])] {
            assert_eq!(a.scene.doc.objects[k].id, ids[k]);
            let (old, new) = (&before[k], curve_of(&a, k));
            assert_eq!(new.order, 2);
            assert_eq!(new.cvs.len(), 4 * kept.len());
            for (i, j) in kept.into_iter().enumerate() {
                assert_eq!(new.cvs[4 * i..4 * i + 4], old.cvs[4 * j..4 * j + 4]);
                assert_eq!(new.knots[i], old.knots[j]);
            }
        }

        typed(&mut a, "Undo\n");
        assert_eq!([curve_of(&a, 0), curve_of(&a, 1)], before);
    }

    /// Tab on the whole name starts ReducePolyline, not a command with a similar name.
    #[test]
    fn tab_on_reduce_polyline_starts_it() {
        let mut a = app();
        typed(&mut a, "reducepolyline\t");
        assert!(said(&a, "> ReducePolyline"), "{:?}", a.hud.cmd.transcript());
    }

    /// ReducePolyline: Enter takes the document tolerance; zero, a collapse, an object
    /// that is not a polyline and Cancel change nothing and record nothing.
    #[test]
    fn reduce_polyline_says_why_nothing_changes() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n1,0,0\n2,0,0\n\n");
        typed(&mut a, "Polyline\n10,0,0\n14,0,0\n14,4,0\n10,4,0\n10,0,0\n");
        typed(&mut a, "Circle\n20,0,0\n2\n");
        let u = undos(&a);
        for (k, tolerance, want) in [
            (0, "0", ": no vertex to remove"),
            (
                1,
                "100",
                ": the closed polyline would collapse at this tolerance",
            ),
            (2, "1", ": is not a polyline"),
        ] {
            let before = curve_of(&a, k);
            select(&mut a, &[k as u32]);
            typed(&mut a, &format!("ReducePolyline\n{tolerance}\n"));
            let t = a.hud.cmd.transcript().join("\n");
            assert!(t.contains(want), "{t}");
            assert_eq!(curve_of(&a, k), before);
        }
        assert!(said(&a, "0 polylines reduced -- 1 not changed"));
        assert_eq!(undos(&a), u);

        select(&mut a, &[]);
        typed(&mut a, "ReducePolyline\n\n");
        assert!(said(&a, "ReducePolyline cancelled"));
        assert!(a.tooling.is_none());

        // An edited object keeps its id and moves to the end of the display list.
        let id = a.scene.doc.objects[0].id;
        select(&mut a, &[0]);
        typed(&mut a, "ReducePolyline\n\n");
        assert_eq!(undos(&a), u + 1, "Enter took the document tolerance");
        let reduced = a.scene.doc.objects.iter().position(|o| o.id == id);
        let reduced = reduced.expect("the polyline keeps its id");
        assert_eq!(curve_of(&a, reduced).cvs.len(), 8);
    }

    /// Rebuild: a circle rebuilt to 8 points / degree 3 (Python's options and report),
    /// replacing the input as ONE Undo step; typed names accumulate until Enter.
    #[test]
    fn rebuild_curves() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.selected.clear();
        a.sync();
        let n = a.scene.doc.objects[0].id_string();
        let u = undos(&a);
        typed(&mut a, &format!("Rebuild\nPointCount=8\nDegree=3\n{n}\n"));
        assert!(said(&a, "Rebuild: PointCount=8"));
        assert!(said(
            &a,
            &format!("{n} added (1 so far) -- press Enter when done")
        ));
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Rebuilt 1 curve(s) -> "), "{t}");
        assert_eq!(undos(&a), u + 1);
        assert_eq!(a.scene.doc.objects.len(), 1);
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        assert_eq!(c.order, 4);
        let dev: f64 = t
            .rsplit("Maximum deviation = ")
            .next()
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(dev > 0.0 && dev < 0.01, "{t}");
        typed(&mut a, "Rebuild\nnope\n\n");
        assert!(said(&a, "Rebuild: no object named 'nope'"));
        typed(&mut a, "Degree=2.5\n");
        assert!(said(
            &a,
            "Rebuild: Degree must be a whole number of at least 1"
        ));
    }
}
