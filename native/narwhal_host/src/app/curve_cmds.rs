//! `Curve`, `CurveThroughPt`, `CurveThroughPolyline` and `ExtractWireframe`: the host half
//! of command_core's `curve_cmds` sessions. Ported from the Python twins
//! (`narwhal3d/commands.py` CurveCmd, CurveThroughPtCmd, CurveThroughPolylineCmd,
//! ExtractWireframeCmd and `bridge.make_polyline` / `_make_periodic_curve` /
//! `make_interpolated_curve` / `extract_wireframe`): the same exact NURBS, names
//! (`Curve<n>`, `Wireframe<n>`), layers and messages, ONE Undo record per command.
//!
//! OURS (intended differences, reported):
//! - A curve "is a polyline" when it is degree 1 (rhino3dm `IsPolyline` also accepts a
//!   higher-degree curve made only of straight spans; the native document has none).
//! - Degree 1 is the native polyline (chord-length knots); rhino3dm answers a
//!   PolylineCurve / LineCurve there.
//! - Object names in messages are the object's name, else its id string.

use super::App;
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_command_core::curve_cmds::CurveRequest;
use narwhal_command_core::engine::CommandId;
use narwhal_host_document as hd;

fn curve(ctrl: &[P3], knots: Vec<f64>, degree: usize) -> NurbsCurve {
    NurbsCurve {
        order: degree + 1,
        knots,
        cvs: ctrl.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
        rational: false,
    }
}

/// The same net as pure_core's `conic_from_weight`: one exact rational
/// quadratic NURBS -- order 3, clamped knots `[0, 0, 1, 1]`, homogeneous CVs `p * w`.
fn rational_quadratic(p: &[[f64; 3]; 3], w: &[f64; 3]) -> NurbsCurve {
    NurbsCurve {
        order: 3,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: p
            .iter()
            .zip(w)
            .flat_map(|(pt, wi)| [pt[0] * wi, pt[1] * wi, pt[2] * wi, *wi])
            .collect(),
        rational: true,
    }
}

/// rhino3dm `NurbsCurve.CreateControlPointCurve(points, max(1, min(degree, n - 1)))`:
/// clamped, uniform integer knots `0..n - degree` (MEASURED with rhino3dm 8.17: five
/// points at degree 3 give `[0, 0, 0, 1, 2, 2, 2]`).
pub(crate) fn control_point_curve(pts: &[P3], degree: i64) -> NurbsCurve {
    let n = pts.len();
    let d = (degree.min(n as i64 - 1)).max(1) as usize;
    if d == 1 {
        // rhino3dm answers a PolylineCurve / LineCurve: the native polyline form.
        return crate::geom::polyline(pts);
    }
    let spans = n - d;
    let mut knots = vec![0.0; d];
    knots.extend((1..spans).map(|i| i as f64));
    knots.extend(std::iter::repeat_n(spans as f64, d));
    curve(pts, knots, d)
}

/// `bridge._make_periodic_curve`: wrap the first `degree` points, uniform knots `0, 1, ...`.
pub(crate) fn periodic_curve(pts: &[P3], degree: i64) -> Result<NurbsCurve, String> {
    if pts.len() < 3 {
        return Err(format!(
            "a closed (periodic) curve needs at least 3 points (got {})",
            pts.len()
        ));
    }
    let d = degree.min(pts.len() as i64).max(1) as usize;
    let ctrl: Vec<P3> = pts.iter().chain(&pts[..d]).copied().collect();
    let knots = (0..ctrl.len() + d - 1).map(|i| i as f64).collect();
    Ok(curve(&ctrl, knots, d))
}

/// MEASURED `_document_tolerance` default.
const TOLERANCE: f64 = 0.01;

/// MEASURED `native_coil.catenary_plan` / `catenary_mode_plan` error tables.
fn catenary_error(reason: u32, mode: bool) -> &'static str {
    match (mode, reason) {
        (_, 1) => "catenary parameters must be finite; tolerance must be positive",
        (_, 2) => "direction must be non-zero",
        (false, 3) => "catenary endpoints must have a non-zero horizontal span perpendicular to the axis",
        (false, 4) => {
            "ThroughPoint must lie between the endpoints, below the line joining them, in their plane"
        }
        (false, 5) | (true, 8) => "requested catenary tolerance was not achieved",
        (true, 3) => {
            "catenary endpoints must have a non-zero horizontal span perpendicular to the axis"
        }
        (true, 4) => "unsupported catenary mode",
        (true, 5) => "catenary length must be greater than the chord length between endpoints",
        (true, 6) => "catenary parameter must be positive",
        (true, 7) => "catenary apex must lie strictly below both endpoints along the catenary axis",
        _ => "catenary arithmetic could not resolve a finite curve",
    }
}

/// The distance, closest point and tangent of `c` at `pick`, when within the pick
/// tolerance that `nearest_curve_at` describes.
fn nearest_on(c: &NurbsCurve, pick: P3) -> Option<(f64, P3, P3)> {
    use narwhal_pure_core::nearest;
    let n = nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for h in c.cvs.chunks_exact(4) {
        let w = if h[3] == 0.0 { 1.0 } else { h[3] };
        for i in 0..3 {
            let v = h[i] / w;
            lo[i] = lo[i].min(v);
            hi[i] = hi[i].max(v);
        }
    }
    let diag = (0..3)
        .map(|i| hi[i] - lo[i])
        .fold(0.0, |a, b| a + b * b)
        .sqrt();
    let cl = nearest::search(&n, pick, false);
    (cl.distance <= (0.05 * diag).max(TOLERANCE))
        .then(|| (cl.distance, cl.point, n.point_and_tangent(cl.t)[1]))
}

/// MEASURED `native_conic_modes` status messages.
fn conic_error(e: narwhal_pure_core::conic_modes::ConicNetError) -> &'static str {
    use narwhal_pure_core::conic_modes::ConicNetError as E;
    match e {
        E::CoincidentEnds => "start and end must be different",
        E::InvalidThroughPoint => {
            "the through point must lie in the conic plane inside the control triangle"
        }
        E::HyperbolaEndOnAxis => "end must lie off the center-focus axis",
        E::InvalidInput => "invalid conic, parabola, or hyperbola inputs",
    }
}

/// MEASURED `native_conic_modes.solve_conic_mode` status messages: the Python
/// `ValueError` texts the twin surfaces as `Conic: {exc}`.
fn conic_mode_error(e: narwhal_pure_core::conic_modes::ConicModeError) -> &'static str {
    use narwhal_pure_core::conic_modes::ConicModeError as E;
    match e {
        E::InvalidInput => {
            "invalid conic mode inputs or rho must be greater than 0 and less than 1"
        }
        E::DegenerateTangent => "selected curve has a degenerate tangent at the picked point",
        E::NoFiniteApex => "tangent rays are parallel, skew, or degenerate; no finite apex",
        E::InvalidThroughPoint => {
            "the through point must lie in the conic plane inside the control triangle"
        }
    }
}

fn interp_error(code: i32) -> String {
    match code {
        // interpolate.rs ERR_SIZE.
        -3 => "interpolation exceeds the native size or degree limit (2048)".into(),
        _ => "native interpolation refused invalid or non-finite input".into(),
    }
}

/// `bridge.make_interpolated_curve(points, degree, style, polyline=...)`.
pub(crate) fn interpolated_curve(
    pts: &[P3],
    degree: i64,
    style: u8,
    polyline: bool,
) -> Result<NurbsCurve, String> {
    use narwhal_pure_core::interpolate as ip;
    let kept = if polyline {
        ip::normalize_closed_polyline(pts)
    } else {
        pts
    };
    let (ctrl, knots, p) = if kept.len() != pts.len() {
        if degree != 3 {
            return Err(format!(
                "InterpCrv: closed interpolation at degree {degree} is not implemented yet; \
                 closed curves are built at degree 3"
            ));
        }
        ip::solve_closed(kept, style).map_err(interp_error)?
    } else {
        if degree < 1 {
            return Err(format!("degree must be >= 1 (got {degree})"));
        }
        if degree % 2 == 0 {
            return Err(format!(
                "interpolation degree must be ODD (got {degree}); the reference CAD \
                 application's own CreateInterpolatedCurve documents 'Degree must be odd' \
                 and works best at 3"
            ));
        }
        ip::solve_open(kept, degree.min(2049) as usize, style).map_err(interp_error)?
    };
    // rhino3dm's knot array omits the first and last of the full vector.
    let inner = knots[1..knots.len() - 1].to_vec();
    Ok(curve(&ctrl, inner, p))
}

/// `bridge._polyline_vertices` for the native document: a degree-1 curve's vertices.
fn polyline_vertices(c: &NurbsCurve) -> Option<Vec<P3>> {
    (c.order == 2).then(|| {
        c.cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
    })
}

/// MEASURED `CheckForUpdatesCmd.begin`: the welcome launcher's request file names the
/// `.show-updates` marker; without it the release page answers.
fn check_for_updates(request: Option<std::ffi::OsString>) -> String {
    let Some(request) = request.filter(|r| !r.is_empty()) else {
        return "Updates are available from the release page for this launch mode.".into();
    };
    let marker = std::path::Path::new(&request).with_extension("show-updates");
    match std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&marker)
    {
        Ok(_) => "Opening update controls".into(),
        // Python's OSError text: "[Errno N] <strerror>: '<path>'".
        Err(e) => {
            let text = e.to_string();
            let reason = text.split(" (os error").next().unwrap_or(&text).to_string();
            format!(
                "Could not open update controls: [Errno {}] {reason}: '{}'",
                e.raw_os_error().unwrap_or(0),
                marker.display()
            )
        }
    }
}

impl App {
    /// Host-run commands of this module (`HOST_RUN_COMMANDS`): CheckForUpdates.
    pub(super) fn curve_host_command(&mut self, word: &str) -> Option<super::Changed> {
        let word = word.trim_start_matches(['_', '-']);
        if !word.eq_ignore_ascii_case("CheckForUpdates") {
            return None;
        }
        self.hud.cmd.set_last("CheckForUpdates");
        let msg = check_for_updates(std::env::var_os("NARWHAL3D_WELCOME_REQUEST"));
        self.hud.cmd.message(msg);
        self.sync();
        Some(super::Changed {
            redraw: true,
            geometry: false,
            upload: false,
        })
    }

    fn object_id(&self, name: &str) -> Option<hd::Id> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .map(|o| hd::Id(o.id))
    }

    /// Publishes `made` (named `base<n>` on `layers`) and removes `remove`, one Undo record.
    pub(super) fn publish_curves(
        &mut self,
        base: &str,
        made: Vec<Geometry>,
        layers: Vec<Option<hd::Id>>,
        remove: &[String],
    ) -> Result<Vec<String>, String> {
        let attrs = self.history.named(base, layers);
        let names: Vec<String> = attrs.iter().filter_map(|a| a.name.clone()).collect();
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self.history.replace(
            &mut self.scene.doc,
            remove,
            made,
            crate::edit::DEFAULT_COLOR,
        );
        self.scene.rebuild();
        r.map(|_| names)
    }

    pub(super) fn curves_effect(&mut self, r: CurveRequest) -> Result<(String, bool), String> {
        match r.command {
            CommandId::Curve => {
                let c = if r.closed {
                    periodic_curve(&r.points, r.degree)?
                } else {
                    control_point_curve(&r.points, r.degree)
                };
                let expected = r.degree.min(r.points.len() as i64 - 1) as usize;
                if !r.closed && c.order - 1 != expected {
                    return Err("Curve: requested NURBS degree could not be constructed".into());
                }
                let names =
                    self.publish_curves("Curve", vec![Geometry::Curve(c)], vec![None], &[])?;
                Ok((names[0].clone(), true))
            }
            CommandId::CurveThroughPt => {
                let mut pts: Vec<P3> = Vec::new();
                for n in &r.names {
                    let id = self.object_id(n);
                    match id.and_then(|id| self.geometry_of(id)) {
                        Some(Geometry::Point(p)) => {
                            if !pts.contains(&p) {
                                pts.push(p);
                            }
                        }
                        _ => {
                            let label = id.map_or(n.clone(), |id| self.label_of(id));
                            return Err(format!("CurveThroughPt: '{label}' is not a point object"));
                        }
                    }
                }
                if pts.len() < 2 {
                    return Err(
                        "CurveThroughPt: at least two distinct point objects are required".into(),
                    );
                }
                let c = if r.interpolated {
                    interpolated_curve(&pts, r.degree, r.knots, false)
                        .map_err(|e| format!("CurveThroughPt: {e}"))?
                } else {
                    control_point_curve(&pts, r.degree)
                };
                let names =
                    self.publish_curves("Curve", vec![Geometry::Curve(c)], vec![None], &[])?;
                Ok((
                    format!("Created {} from {} distinct points", names[0], pts.len()),
                    true,
                ))
            }
            CommandId::CurveThroughPolyline => {
                if r.subcrv {
                    return self.subcrv_fit(&r);
                }
                let mut made = Vec::new();
                for n in &r.names {
                    let id = self.object_id(n);
                    let vertices = match id.and_then(|id| self.geometry_of(id)) {
                        Some(Geometry::Curve(c)) => polyline_vertices(&c),
                        _ => None,
                    };
                    let Some(v) = vertices.filter(|v| v.len() >= 2) else {
                        let label = id.map_or(n.clone(), |id| self.label_of(id));
                        return Err(format!("CurveThroughPolyline: '{label}' is not a polyline"));
                    };
                    let c = if r.interpolated {
                        interpolated_curve(&v, r.degree, r.knots, true)
                            .map_err(|e| format!("CurveThroughPolyline: {e}"))?
                    } else {
                        control_point_curve(&v, r.degree)
                    };
                    made.push(Geometry::Curve(c));
                }
                let k = made.len();
                let remove = if r.delete_input {
                    r.names.clone()
                } else {
                    Vec::new()
                };
                self.publish_curves("Curve", made, vec![None; k], &remove)?;
                Ok((
                    format!("Created {k} curve{}", if k == 1 { "" } else { "s" }),
                    true,
                ))
            }
            CommandId::CurveThroughSrfControlPt => self.srf_control_curves(&r),
            CommandId::Catenary => self.catenary(&r),
            CommandId::Conic => self.conic(&r),
            _ => self.extract_wireframe(&r),
        }
    }

    /// CurveThroughPolyline's SubCrv (MEASURED in VM 2026-12-18): the picker temporarily
    /// shortens the picked curve -- the source is only READ, never modified -- and the
    /// fit runs through the shortened span's exact vertices. Every step is exact NURBS:
    /// the picks are projected with `nearest::search`, the span is cut with the exact
    /// `nurbs_trim::trimmed` sub-curve (openNURBS `Curve.Trim`), and the fit is the same
    /// interpolated/control-point construction as the plain command. OURS: picking start
    /// after end reverses the span -- the documented rule "The order you pick the start
    /// and end determines the curve's direction." (subcrv.htm); the VM typed flow never
    /// reached the Start/End prompts, so the direction handling is not VM-confirmed.
    fn subcrv_fit(&mut self, r: &CurveRequest) -> Result<(String, bool), String> {
        use narwhal_pure_core::{nearest, nurbs_trim};
        let fail = |m: String| format!("CurveThroughPolyline: {m}");
        if r.names.len() != 1 {
            return Err(fail("select one curve for SubCrv".into()));
        }
        let id = self.object_id(&r.names[0]);
        let c = match id.and_then(|id| self.geometry_of(id)) {
            Some(Geometry::Curve(c)) => c,
            _ => {
                let label = id.map_or(r.names[0].clone(), |id| self.label_of(id));
                return Err(fail(format!("'{label}' is not a curve")));
            }
        };
        if r.points.len() != 2 {
            return Err(fail("pick a start and an end on the curve".into()));
        }
        let nurbs = nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .ok_or_else(|| fail("the source curve is not valid".into()))?;
        let start = nearest::search(&nurbs, r.points[0], false);
        let end = nearest::search(&nurbs, r.points[1], false);
        let (a, b, reverse) = if start.t <= end.t {
            (start.t, end.t, false)
        } else {
            (end.t, start.t, true)
        };
        let mut span = super::effects_curves::cut(&c, a, b)
            .map_err(|e| fail(format!("the picked span could not be cut ({e})")))?;
        if reverse {
            let (knots, cvs) = nurbs_trim::reversed(&span.knots, &span.cvs);
            span.knots = knots;
            span.cvs = cvs;
        }
        // MEASURED `CurveThroughPolylineCmd.execute` (Python twin): a smooth source's
        // span has no vertices -- today's app refuses it with these exact words.
        let Some(vertices) = polyline_vertices(&span).filter(|v| v.len() >= 2) else {
            return Err(fail("selected span is not a polyline".into()));
        };
        let fit = if r.interpolated {
            interpolated_curve(&vertices, r.degree, r.knots, true).map_err(fail)?
        } else {
            control_point_curve(&vertices, r.degree)
        };
        let remove = if r.delete_input {
            vec![r.names[0].clone()]
        } else {
            Vec::new()
        };
        self.publish_curves("Curve", vec![Geometry::Curve(fit)], vec![None], &remove)?;
        Ok(("Created 1 curve".into(), true))
    }

    /// MEASURED `CurveThroughSrfControlPtCmd._resolve_surface` + `.execute`: the face
    /// nearest the pick (pure_core surface search, `native_surface.nearest_index`), its
    /// control point nearest the pick, and the U and/or V control rows through it.
    fn srf_control_curves(&mut self, r: &CurveRequest) -> Result<(String, bool), String> {
        use narwhal_pure_core::{nearest, surface::nearest_index};
        let fail = |m: String| format!("CurveThroughSrfControlPt: {m}");
        let n = &r.names[0];
        let near = r.points[0];
        let id = self.object_id(n);
        let label = format!("'{}'", id.map_or(n.clone(), |id| self.label_of(id)));
        let faces = match id.and_then(|id| self.geometry_of(id)) {
            Some(Geometry::Brep { faces, .. }) => faces,
            Some(Geometry::Solid(_)) => {
                return Err(fail(format!(
                    "{label} has an analytic master (display proxy); extracting control points \
                     from an analytic-master face is not implemented yet"
                )))
            }
            Some(Geometry::Mesh { .. }) => {
                return Err(fail(format!(
                    "{label} is a triangulated or faceted proxy, so it has no exact surface \
                     control points"
                )))
            }
            _ => return Err(fail(format!("{label} is not a surface"))),
        };
        if faces.is_empty() {
            return Err(fail(format!("{label} has no faces")));
        }
        let surface = if faces.len() == 1 {
            &faces[0].surface
        } else {
            let feet: Vec<P3> = faces
                .iter()
                .map(|f| {
                    let s = &f.surface;
                    nearest::closest_on_nurbs_surface(
                        s.order,
                        s.count,
                        s.knots.clone(),
                        &s.cvs,
                        s.rational,
                        near,
                        TOLERANCE,
                    )
                    .map_or([f64::INFINITY; 3], |c| c.point)
                })
                .collect();
            let k = nearest_index(near, &feet).ok_or_else(|| {
                fail(
                    "required native surface nearest selector unavailable or pick point is invalid"
                        .into(),
                )
            })?;
            &faces[k].surface
        };
        let [cu, cv] = surface.count;
        let point = |u: usize, v: usize| -> P3 {
            let h = &surface.cvs[(u * cv + v) * 4..][..4];
            let w = if h[3] == 0.0 { 1.0 } else { h[3] };
            [h[0] / w, h[1] / w, h[2] / w]
        };
        let grid: Vec<P3> = (0..cu)
            .flat_map(|u| (0..cv).map(move |v| (u, v)))
            .map(|(u, v)| point(u, v))
            .collect();
        let k = nearest_index(near, &grid).ok_or_else(|| {
            fail(
                "required native surface nearest selector unavailable or pick point is invalid"
                    .into(),
            )
        })?;
        let (iu, iv) = (k / cv, k % cv);
        let mut rows = Vec::new();
        if r.mode == "U" || r.mode == "Both" {
            rows.push((0..cu).map(|u| point(u, iv)).collect::<Vec<_>>());
        }
        if r.mode == "V" || r.mode == "Both" {
            rows.push((0..cv).map(|v| point(iu, v)).collect::<Vec<_>>());
        }
        let mut made = Vec::new();
        for row in rows {
            let c = if r.interpolated {
                interpolated_curve(&row, r.degree, 1, false).map_err(fail)?
            } else {
                control_point_curve(&row, r.degree)
            };
            made.push(Geometry::Curve(c));
        }
        let k = made.len();
        self.publish_curves("Curve", made, vec![None; k], &[])?;
        Ok((
            format!(
                "Created {k} surface-control curve{}",
                if k == 1 { "" } else { "s" }
            ),
            true,
        ))
    }

    /// MEASURED `CatenaryCmd.execute` (`catenary_plan` / `catenary_mode_plan` call the same
    /// pure_core planners; tolerance = the document's 0.01).
    fn catenary(&mut self, r: &CurveRequest) -> Result<(String, bool), String> {
        use narwhal_pure_core::{catenary as cm, coil};
        let p = &r.points;
        let planned = if r.mode == "ThroughPoint" {
            coil::catenary_through_curve(p[0], p[1], p[2], p[3], TOLERANCE)
                .map(|c| (c, p[3]))
                .map_err(|e| catenary_error(e, false))
        } else {
            let (mode, apex) = match r.mode.as_str() {
                "Length" => (cm::CATENARY_MODE_LENGTH, None),
                "Parameter" => (cm::CATENARY_MODE_PARAMETER, None),
                _ => (cm::CATENARY_MODE_APEX, p.get(3).copied()),
            };
            let v = if apex.is_some() { 0.0 } else { r.value };
            cm::catenary_mode_curve(mode, p[0], p[1], p[2], v, apex, TOLERANCE)
                .map_err(|e| catenary_error(e, true))
        };
        let ((poles, knots, deviation), apex) = planned.map_err(|e| format!("Catenary: {e}"))?;
        let mut c = curve(&poles, knots, 3);
        let output = if r.polyline_count >= 2 {
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, false)
                .ok_or("Catenary: the planned curve is not a valid NURBS")?;
            let (t0, t1) = n.domain();
            let k = r.polyline_count as usize;
            let pts: Vec<P3> = (0..k)
                .map(|i| n.point(t0 + (t1 - t0) * i as f64 / (k - 1) as f64))
                .collect();
            c = crate::geom::polyline(&pts);
            "Polyline"
        } else {
            "Smooth"
        };
        let mut made = vec![Geometry::Curve(c)];
        let attrs_cat = self.history.named("Catenary", [None]);
        let display = attrs_cat[0].name.clone().unwrap_or_default();
        let mut attrs = attrs_cat;
        if r.mark_apex {
            made.push(Geometry::Point(apex));
            attrs.extend(self.history.named("Point", [None]));
        }
        self.history.set_new_attrs(attrs, Vec::new());
        let res = self
            .history
            .add_all(&mut self.scene.doc, made, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        res?;
        Ok((
            format!(
                "Created {display} ({output}; approximate NURBS deviation {})",
                narwhal_pure_core::coords_message::py_format_g_prec(deviation, 3)
            ),
            true,
        ))
    }

    /// MEASURED `ConicCmd.execute` (`conic_from_rho` / `conic_rho_from_point`, pure_core).
    fn conic(&mut self, r: &CurveRequest) -> Result<(String, bool), String> {
        use narwhal_pure_core::conic_modes as cm;
        if !r.conic_constraint.is_empty() {
            return self.conic_constrained(r);
        }
        let (s, e, a) = (r.points[0], r.points[1], r.points[2]);
        let net = if r.value.is_nan() {
            cm::conic_rho_from_point(s, e, a, r.points[3])
                .and_then(|n| cm::conic_from_rho(s, e, a, n.meta[6]))
        } else {
            cm::conic_from_rho(s, e, a, r.value)
        };
        let net = net.map_err(|err| format!("Conic: {}", conic_error(err)))?;
        let rho = net.meta[6];
        let c = NurbsCurve {
            order: 3,
            knots: net.knots.to_vec(),
            cvs: net.homogeneous.to_vec(),
            rational: net.is_rational,
        };
        let names = self.publish_curves("Conic", vec![Geometry::Curve(c)], vec![None], &[])?;
        Ok((
            format!(
                "Created {} (rho {}, exact rational quadratic)",
                names[0],
                narwhal_pure_core::coords_message::py_format_g(rho)
            ),
            true,
        ))
    }

    /// MEASURED `ConicCmd.execute` constrained path (Python twin): the constrained pick
    /// resolves the nearest document curve at the pick, `conic_modes.solve_conic_mode`
    /// places the apex as the exact intersection of the constrained tangent line and the
    /// opposite-end tangent guide line, and `rational_quadratic` builds the
    /// exact rational quadratic -- no polyline, no faceting anywhere.
    ///
    /// OURS: Python validates the curve constraint when the constrained point is PICKED
    /// and re-prompts on failure; the native command session is pure (no document
    /// access), so the same refusal surfaces at Execute instead.
    fn conic_constrained(&mut self, r: &CurveRequest) -> Result<(String, bool), String> {
        use narwhal_pure_core::conic_modes as cm;
        let (curve_pick, other_end) = if r.conic_constraint_end == cm::END_START as u8 {
            (r.points[0], r.points[1])
        } else {
            (r.points[1], r.points[0])
        };
        let near = match r.conic_part {
            Some(part) => nearest_on(&self.conic_part(r, part)?, curve_pick)
                .map(|(_, point, tangent)| (point, tangent))
                .ok_or("Conic: the point is not on the chosen part of the curve")?,
            None => self.nearest_curve_at(curve_pick).ok_or_else(|| {
                format!(
                    "Conic: no visible curve within pick tolerance -- select a visible \
                     curve for the {} constraint",
                    r.conic_constraint
                )
            })?,
        };
        let (curve_point, curve_tangent) = near;
        let (shape_mode, rho_in, through_point) = if r.value.is_nan() {
            (cm::SHAPE_THROUGH_POINT, 0.0, Some(r.points[3]))
        } else {
            (cm::SHAPE_RHO, r.value, None)
        };
        let constraint = if r.conic_constraint == "Perpendicular" {
            cm::CONSTRAINT_PERPENDICULAR
        } else {
            cm::CONSTRAINT_TANGENT
        };
        let sol = cm::solve_conic_mode(
            constraint,
            r.conic_constraint_end as u32,
            curve_point,
            curve_tangent,
            r.plane_normal,
            other_end,
            r.points[2],
            shape_mode,
            rho_in,
            through_point,
        )
        .map_err(|e| format!("Conic: {}", conic_mode_error(e)))?;
        let c = rational_quadratic(&[sol.p0, sol.p1, sol.p2], &sol.weights);
        let names = self.publish_curves("Conic", vec![Geometry::Curve(c)], vec![None], &[])?;
        Ok((
            format!(
                "Created {} (rho {}, exact rational quadratic, {})",
                names[0],
                narwhal_pure_core::coords_message::py_format_g(sol.rho),
                r.conic_constraint
            ),
            true,
        ))
    }

    /// Conic `SubCrv` (#38): the exact part of the chosen curve, cut as every SubCrv picker
    /// cuts it. The curve itself is only read.
    fn conic_part(&self, r: &CurveRequest, [start, end]: [P3; 2]) -> Result<NurbsCurve, String> {
        let name = r
            .names
            .first()
            .ok_or("Conic: select one curve for SubCrv")?;
        let id = self.object_id(name);
        let label = id.map_or(name.clone(), |id| self.label_of(id));
        let Some(Geometry::Curve(c)) = id.and_then(|id| self.geometry_of(id)) else {
            return Err(format!("Conic: '{label}' is not a curve"));
        };
        super::intersect::subcrv_span(&c, start, end)
            .map_err(|e| format!("Conic: the part of '{label}' could not be cut ({e})"))
    }

    /// Python `ConicCmd._curve_near` + `_resolve_curve_constraint`: the nearest document
    /// curve within pick distance of `pick`, as its closest point and curve tangent.
    /// OURS: the pick tolerance is `max(0.05 * control-point bbox diagonal, doc tol)` --
    /// Python `_pick_tolerance` measures the exact curve bbox, and the control-point bbox
    /// only upper-bounds it; curves are searched open (`closed = false`) because the
    /// native document has no closed flag; and every `Geometry::Curve` is a candidate
    /// because the native document has no hidden-object state (Python skips invisible).
    fn nearest_curve_at(&self, pick: P3) -> Option<([f64; 3], [f64; 3])> {
        let mut best: Option<(f64, [f64; 3], [f64; 3])> = None;
        for o in &self.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            if let Some(near) = nearest_on(c, pick) {
                if best.as_ref().is_none_or(|b| near.0 < b.0) {
                    best = Some(near);
                }
            }
        }
        best.map(|(_, point, tangent)| (point, tangent))
    }

    /// MEASURED `ExtractWireframeCmd.execute` + `bridge.extract_wireframe`, and the
    /// reference help (extractwireframe.htm): "curves that duplicate surface, polysurface
    /// isoparametric curves, and mesh edges displayed in the wireframe view". A solid gives
    /// its exact edges AND its exact isocurves (the ones the display draws, clipped to each
    /// face); a mesh gives each unique edge as a line; `GroupOutput=Yes` groups the results.
    /// OURS: a brep from a file (no exact shape here) still gives its edges only.
    fn extract_wireframe(&mut self, r: &CurveRequest) -> Result<(String, bool), String> {
        let mut made = Vec::new();
        let mut layers = Vec::new();
        let mut sources: Vec<&str> = Vec::new();
        let mut isocurves = 0usize;
        for n in &r.names {
            let Some(id) = self.object_id(n) else {
                continue;
            };
            let (curves, source) = match self.geometry_of(id) {
                Some(Geometry::Solid(src)) => {
                    let mut curves = crate::exact::edge_curves(&src)?;
                    let isos = crate::exact::wireframe_isocurves(&src)?;
                    isocurves += isos.len();
                    curves.extend(isos);
                    (curves, "master")
                }
                Some(Geometry::Brep { edges, .. }) => (edges, "brep"),
                Some(Geometry::Mesh { .. }) => {
                    let lines = match self.history.authority.as_ref() {
                        Some(a) => a
                            .doc
                            .mesh_faces(id)
                            .map(|(v, f)| mesh_wire_lines(&v, &f))
                            .unwrap_or_default(),
                        None => Vec::new(),
                    };
                    (lines, "mesh")
                }
                _ => continue,
            };
            if curves.is_empty() {
                continue;
            }
            if !sources.contains(&source) {
                sources.push(source);
            }
            let layer = if r.input_layer {
                self.layer_id_of(id)
            } else {
                None
            };
            layers.extend(std::iter::repeat_n(layer, curves.len()));
            made.extend(curves.into_iter().map(Geometry::Curve));
        }
        if made.is_empty() {
            return Err("ExtractWireframe: nothing to extract -- select a surface, \
                        polysurface or mesh (a curve is already a wireframe)"
                .into());
        }
        let k = made.len();
        if r.group_output {
            self.publish_grouped("Wireframe", made, layers)?;
        } else {
            self.publish_curves("Wireframe", made, layers, &[])?;
        }
        sources.sort_unstable();
        let how = sources.join("+");
        let mut detail = if how == "master" {
            "the ANALYTIC edges of the kernel master".to_string()
        } else {
            format!("edges from {how}")
        };
        if isocurves > 0 {
            detail.push_str(&format!(" and {isocurves} exact isocurve(s)"));
        }
        if r.group_output {
            detail.push_str(", grouped");
        }
        Ok((
            format!("Extracted {k} wireframe curve(s) -- {detail}"),
            true,
        ))
    }

    /// [`Self::publish_curves`] with every new object in ONE new group (the first free
    /// `Group<n>` name), in the same Undo record.
    fn publish_grouped(
        &mut self,
        base: &str,
        made: Vec<Geometry>,
        layers: Vec<Option<hd::Id>>,
    ) -> Result<Vec<String>, String> {
        let taken: Vec<String> = self
            .history
            .authority
            .as_ref()
            .map(|a| {
                a.doc
                    .groups()
                    .iter()
                    .map(|g| g.name.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let group = (1..)
            .map(|n| format!("Group{n:02}"))
            .find(|n| !taken.contains(&n.to_lowercase()))
            .expect("unbounded");
        let mut attrs = self.history.named(base, layers);
        for a in &mut attrs {
            a.group = Some(0);
        }
        let names: Vec<String> = attrs.iter().filter_map(|a| a.name.clone()).collect();
        self.history.set_new_attrs(attrs, vec![group]);
        let r = self
            .history
            .replace(&mut self.scene.doc, &[], made, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        r.map(|_| names)
    }
}

/// A mesh's wireframe: every unique edge of its faces (quads stay quads, so no diagonals)
/// as a degree-1 line, edges at the same end positions counted once (an unwelded mesh).
fn mesh_wire_lines(
    v: &[[f64; 3]],
    faces: &[narwhal_pure_core::mesh_edit::Face],
) -> Vec<NurbsCurve> {
    let key = |p: [f64; 3]| p.map(f64::to_bits);
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for [a, b] in narwhal_pure_core::mesh_edit::edges(faces).into_keys() {
        let (Some(&p), Some(&q)) = (v.get(a as usize), v.get(b as usize)) else {
            continue;
        };
        let (ka, kb) = (key(p), key(q));
        if ka == kb || !seen.insert(if ka < kb { (ka, kb) } else { (kb, ka) }) {
            continue;
        }
        out.push(crate::geom::polyline(&[p, q]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
            || a.prompts_seen.iter().any(|l| l.starts_with(line))
    }

    fn last_curve(a: &App) -> NurbsCurve {
        match &a.scene.doc.objects.last().expect("an object").geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    fn name_of(a: &App, k: usize) -> String {
        let id = hd::Id(a.scene.doc.objects[k].id);
        a.label_of(id)
    }

    /// Curve (Python CurveCmd + bridge.make_polyline): rhino3dm's clamped integer knots,
    /// the Python name, Undo of a pick, sticky Degree, and the periodic Close.
    #[test]
    fn curve_like_python() {
        let mut a = app();
        typed(
            &mut a,
            "Curve\n0,0,0\n1,0,0\n2,1,0\nUndo\n2,1,0\n3,0,0\n4,2,0\n\n",
        );
        assert!(said(&a, "Curve: removed the last point (2 left)"));
        assert!(said(&a, "Created Curve1"), "{:?}", a.hud.cmd.transcript());
        let c = last_curve(&a);
        // MEASURED rhino3dm CreateControlPointCurve(5 points, 3).
        assert_eq!(
            (c.order, c.knots.clone()),
            (4, vec![0., 0., 0., 1., 2., 2., 2.])
        );
        assert_eq!(name_of(&a, 0), "Curve1");
        typed(&mut a, "Curve\nDegree=2\n0,0,0\n1,0,0\n\n");
        assert_eq!(last_curve(&a).order, 2, "two points drop the degree to 1");
        // Degree=2 persists after the commit.
        typed(&mut a, "Curve\n0,0,0\n1,0,0\n1,1,0\n0,1,0\nClose\n");
        let c = last_curve(&a);
        assert_eq!(c.order, 3, "{:?}", a.hud.cmd.transcript());
        assert_eq!(c.cvs.len() / 4, 6, "4 unique + 2 wrapped");
        assert_eq!(c.knots, (0..7).map(f64::from).collect::<Vec<_>>());
        typed(&mut a, "Curve\n0,0,0\n\n");
        assert!(said(&a, "Need at least 2 points"));
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    /// Curve's Degree 1..11, Sharp and PersistentClose commit exact NURBS, each one Undo.
    #[test]
    fn curve_degree_sharp_and_persistent_close_build_exact_curves() {
        let mut a = app();
        // Degree 5 from six points: one span, order 6.
        typed(
            &mut a,
            "Curve\nDegree=5\n0,0,0\n1,0,0\n2,1,0\n3,0,0\n4,2,0\n5,0,0\n\n",
        );
        let c = last_curve(&a);
        assert_eq!(c.order, 6, "{:?}", a.hud.cmd.transcript());
        assert_eq!(c.knots, vec![0., 0., 0., 0., 0., 1., 1., 1., 1., 1.]);
        // Sharp: a non-periodic curve ending exactly on its start (a kink).
        typed(&mut a, "Curve\nDegree=3\n0,0,0\n4,0,0\n4,4,0\nSharp\n");
        let c = last_curve(&a);
        assert_eq!(c.order, 4);
        assert_eq!(c.cvs.len() / 4, 4);
        assert_eq!(&c.cvs[12..15], &[0.0, 0.0, 0.0], "ends on the start");
        assert_eq!(
            c.knots,
            vec![0., 0., 0., 1., 1., 1.],
            "clamped, not periodic"
        );
        // Degree 1 + Close: the exact closed polyline.
        typed(&mut a, "Curve\nDegree=1\n0,0,0\n4,0,0\n4,4,0\nClose\n");
        let c = last_curve(&a);
        assert_eq!(c.order, 2, "{:?}", a.hud.cmd.transcript());
        assert_eq!(c.cvs.len() / 4, 4);
        assert_eq!(&c.cvs[12..15], &[0.0, 0.0, 0.0]);
        // PersistentClose: Enter builds the periodic closed curve.
        typed(
            &mut a,
            "Curve\nDegree=3\nPersistentClose=Yes\n0,0,0\n4,0,0\n4,4,0\n0,4,0\n\n",
        );
        let c = last_curve(&a);
        assert_eq!(c.cvs.len() / 4, 7, "4 unique + 3 wrapped");
        assert_eq!(a.scene.doc.objects.len(), 4);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "one Undo per Curve");
    }

    /// CurveThroughPt / CurveThroughPolyline (Python twins): distinct points, the
    /// exact interpolant through them, DeleteInput in the same record, refusals by name.
    #[test]
    fn curve_through_points_and_polylines_like_python() {
        let mut a = app();
        for p in ["0,0,0", "1,2,0", "3,1,0", "1,2,0", "5,0,0"] {
            typed(&mut a, &format!("Point\n{p}\n"));
        }
        a.scene.selected = (0..5).collect();
        a.sync();
        typed(&mut a, "CurveThroughPt\n");
        assert!(
            said(&a, "Created Curve1 from 4 distinct points"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(last_curve(&a).knots, vec![0., 0., 0., 1., 1., 1.]);
        a.scene.selected.clear();
        a.sync();
        let ids: Vec<String> = [0, 1, 2, 4]
            .map(|k| a.scene.doc.objects[k].id_string())
            .into();
        typed(
            &mut a,
            &format!(
                "CurveThroughPt\nCurveType=Interpolated\n{}\n\n",
                ids.join("\n")
            ),
        );
        let c = last_curve(&a);
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, false)
            .expect("valid");
        let (t0, t1) = n.domain();
        assert!(n.point(t0) == [0.0, 0.0, 0.0] && n.point(t1) == [5.0, 0.0, 0.0]);
        typed(
            &mut a,
            &format!(
                "CurveThroughPt\nCurveType=Interpolated\nDegree=2\n{}\n{}\n\n",
                ids[0], ids[1]
            ),
        );
        assert!(
            said(
                &a,
                "CurveThroughPt: interpolation degree must be ODD (got 2)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        a.scene.selected = vec![5];
        a.sync();
        typed(&mut a, "CurveThroughPt\n");
        let bad = format!("CurveThroughPt: '{}' is not a point object", name_of(&a, 5));
        assert!(said(&a, &bad), "{:?}", a.hud.cmd.transcript());

        let before = a.scene.doc.objects.len();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n0,3,0\n\n");
        let pl = a.scene.doc.objects[before].id_string();
        typed(
            &mut a,
            &format!("CurveThroughPolyline\nDeleteInput=Yes\n{pl}\n\n"),
        );
        assert!(said(&a, "Created 1 curve"), "{:?}", a.hud.cmd.transcript());
        assert_eq!(
            a.scene.doc.objects.len(),
            before + 1,
            "the polyline went in the same step"
        );
        assert_eq!(last_curve(&a).order, 4);
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(
            a.scene.doc.objects.len(),
            before + 1,
            "one Undo restores the input"
        );
        assert_eq!(a.scene.doc.objects[before].id_string(), pl);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "CurveThroughPolyline\n");
        let bad = format!(
            "CurveThroughPolyline: '{}' is not a polyline",
            name_of(&a, 0)
        );
        assert!(said(&a, &bad), "{:?}", a.hud.cmd.transcript());
    }

    /// CurveThroughPolyline SubCrv (MEASURED in VM 2026-12-18, session run_df0daf0b):
    /// `subcrv` at the selection prompt enters "Select curve to temporarily shorten:",
    /// then a start and an end pick; the fit runs through the shortened span's exact
    /// vertices and the source polyline is untouched (acceptance 1, 2, 3, 5, 6).
    #[test]
    fn curve_through_polyline_subcrv_like_vm() {
        let mut a = app();
        // A bent 5-vertex polyline v1..v5; v3=(4,2,0) is the bend.
        typed(&mut a, "Polyline\n0,0,0\n2,0,0\n4,2,0\n6,0,0\n8,0,0\n\n");
        let pl = a.scene.doc.objects[0].id_string();
        let Geometry::Curve(source) = &a.scene.doc.objects[0].geometry else {
            panic!("the polyline is not a curve")
        };
        let (source_knots, source_cvs) = (source.knots.clone(), source.cvs.clone());

        // Acceptance 1+2 (MEASURED in VM): the selection prompt is the VM wording and
        // `subcrv` enters "Select curve to temporarily shorten:".
        typed(&mut a, "CurveThroughPolyline\n");
        assert!(
            a.prompt()
                .contains("Select polylines to build curves through"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "CurveType=Interpolated\nsubcrv\n");
        assert!(
            a.prompt().contains("Select curve to temporarily shorten"),
            "{}",
            a.prompt()
        );
        // The documented start/end mechanism (subcrv.htm): start v2=(2,0,0), end
        // v4=(6,0,0) -- the span v2..v4 through the bend v3.
        typed(&mut a, &format!("{pl}\n"));
        assert!(a.prompt().contains("Start of curve"), "{}", a.prompt());
        typed(&mut a, "2,0,0\n");
        assert!(a.prompt().contains("End of curve"), "{}", a.prompt());
        typed(&mut a, "6,0,0\n");
        assert!(said(&a, "Created 1 curve"), "{:?}", a.hud.cmd.transcript());

        // Acceptance 5: DeleteInput=No default -- the source polyline is unchanged and
        // still present ("2 curves" in the document: the polyline + the fit).
        assert_eq!(a.scene.doc.objects.len(), 2);
        let Geometry::Curve(after) = &a.scene.doc.objects[0].geometry else {
            panic!("the source vanished")
        };
        assert_eq!(after.knots, source_knots, "the source was modified");
        assert_eq!(after.cvs, source_cvs, "the source was modified");

        // Acceptance 3+6: the exact interpolated fit through v2, v3, v4. Three points
        // clamp the degree to n-1=2 (interpolate.rs `solve`: p = degree.min(n-1)), so
        // the fit is order 3. The three vertices are equally spaced along the span
        // (|v2v3| = |v3v4| = 2*sqrt(2)), so chord parameterization is uniform: the
        // middle knot sits mid-domain and the fit passes through the bend there.
        let fit = last_curve(&a);
        assert_eq!(fit.order, 3, "{:?}", a.hud.cmd.transcript());
        let n = narwhal_pure_core::nearest::Nurbs::new(fit.order, &fit.knots, &fit.cvs, false)
            .expect("valid fit");
        let (t0, t1) = n.domain();
        let near = |p: [f64; 3], q: [f64; 3]| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-6);
        assert!(near(n.point(t0), [2.0, 0.0, 0.0]), "fit starts at v2");
        assert!(
            near(n.point((t0 + t1) / 2.0), [4.0, 2.0, 0.0]),
            "fit passes through the bend v3"
        );
        assert!(near(n.point(t1), [6.0, 0.0, 0.0]), "fit ends at v4");
    }

    /// Acceptance 4 (documented: "The order you pick the start and end determines the
    /// curve's direction."): picking start AFTER end reverses the fit's point ordering.
    #[test]
    fn curve_through_polyline_subcrv_direction() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n2,0,0\n4,2,0\n6,0,0\n8,0,0\n\n");
        let pl = a.scene.doc.objects[0].id_string();
        // Start at v4=(6,0,0), end at v2=(2,0,0): the reverse of the forward fit.
        typed(
            &mut a,
            &format!("CurveThroughPolyline\nCurveType=Interpolated\nsubcrv\n{pl}\n6,0,0\n2,0,0\n"),
        );
        assert!(said(&a, "Created 1 curve"), "{:?}", a.hud.cmd.transcript());
        let fit = last_curve(&a);
        let n = narwhal_pure_core::nearest::Nurbs::new(fit.order, &fit.knots, &fit.cvs, false)
            .expect("valid fit");
        let (t0, t1) = n.domain();
        let near = |p: [f64; 3], q: [f64; 3]| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-6);
        assert!(
            near(n.point(t0), [6.0, 0.0, 0.0]),
            "reversed fit starts at v4"
        );
        assert!(
            near(n.point(t1), [2.0, 0.0, 0.0]),
            "reversed fit ends at v2"
        );
    }

    /// Refusals: a smooth (non-polyline) source's span has no vertices -- the Python
    /// twin's words -- and the negative SubCrv case (acceptance 7, OURS): an empty
    /// Enter with nothing selected re-prompts without crashing or acting.
    #[test]
    fn curve_through_polyline_subcrv_refusals() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let circle = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("CurveThroughPolyline\nsubcrv\n{circle}\n2,0,0\n-2,0,0\n"),
        );
        assert!(
            said(&a, "CurveThroughPolyline: selected span is not a polyline"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "the refusal changed nothing");
        // Acceptance 7: nothing selected + Enter at the picker prompt.
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "CurveThroughPolyline\nsubcrv\n\n");
        assert!(said(&a, "Nothing selected"), "{:?}", a.hud.cmd.transcript());
        assert!(
            a.prompt().contains("Select curve to temporarily shorten"),
            "the picker re-prompts: {}",
            a.prompt()
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "\u{1b}");
        assert_eq!(a.prompt(), "Command:");
    }

    /// ExtractWireframe (Python ExtractWireframeCmd): the master's exact edges, named
    /// `Wireframe<n>` on the current layer (or each input's), one Undo record.
    #[cfg(feature = "exact")]
    #[test]
    fn extract_wireframe_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "ExtractWireframe\n");
        assert!(said(
            &a,
            "ExtractWireframe: nothing to extract -- select a surface,"
        ));
        let bx = super::super::tests::solid(
            &mut a,
            r#"{"kind":"box","dx":1,"dy":1,"dz":1,"xform":[1,0,0,9,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        let k = a.scene.doc.objects.len() - 1;
        let id = hd::Id(a.scene.doc.objects[k].id);
        let au = a.history.authority.as_mut().unwrap();
        let settings = au.doc.layers()[0].clone();
        let mut t = au.doc.begin("Layer");
        let layer = t.add_layer_path("Other", &settings).unwrap();
        t.commit();
        au.set_properties(&[id], None, Some(layer)).unwrap();
        a.scene.selected.clear();
        a.sync();
        typed(
            &mut a,
            &format!("ExtractWireframe\nOutputLayer=Input\n{bx}\n\n"),
        );
        assert!(
            said(
                &a,
                "Extracted 12 wireframe curve(s) -- the ANALYTIC edges of the kernel master"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 2 + 12);
        assert_eq!(name_of(&a, 2), "Wireframe1");
        let w = hd::Id(a.scene.doc.objects[13].id);
        assert_eq!(a.layer_id_of(w), Some(layer));
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Reference help: the wireframe includes the surfaces' isocurves. A sphere gives its
    /// seam edge plus the equator and a half meridian, as EXACT rational degree-2 curves on
    /// the sphere (not sampled polylines); one Undo record.
    #[cfg(feature = "exact")]
    #[test]
    fn extract_wireframe_includes_exact_isocurves() {
        let mut a = app();
        let s = super::super::tests::solid(&mut a, r#"{"kind":"sphere","radius":2}"#);
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, &format!("ExtractWireframe\n{s}\n\n"));
        assert!(
            said(
                &a,
                "Extracted 3 wireframe curve(s) -- the ANALYTIC edges of the kernel master \
                 and 2 exact isocurve(s)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 1 + 3);
        let mut equator = 0;
        for o in &a.scene.doc.objects[1..] {
            let Geometry::Curve(c) = &o.geometry else {
                panic!("not a curve")
            };
            assert_eq!(c.order, 3, "degree 2");
            assert!(c.rational, "an exact circle arc, not a polygon");
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .expect("valid");
            let (t0, t1) = n.domain();
            let mut flat = true;
            for k in 0..=16 {
                let p = n.point_and_tangent(t0 + (t1 - t0) * k as f64 / 16.0)[0];
                let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
                assert!((r - 2.0).abs() < 1e-9, "on the sphere: {p:?}");
                flat &= p[2].abs() < 1e-9;
            }
            equator += usize::from(flat);
        }
        assert_eq!(equator, 1, "one isocurve is the equator");
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Reference help: mesh edges are part of the wireframe. A mesh box of one face per
    /// side gives its 12 edges as lines (no quad diagonals).
    #[test]
    fn extract_wireframe_gives_mesh_edges_as_lines() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,3,0\n1\n",
        );
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "ExtractWireframe\n");
        assert!(
            said(&a, "Extracted 12 wireframe curve(s) -- edges from mesh"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        for o in &a.scene.doc.objects[1..] {
            let Geometry::Curve(c) = &o.geometry else {
                panic!("not a curve")
            };
            assert_eq!((c.order, c.cvs.len() / 4), (2, 2), "a line");
        }
    }

    /// Reference help: `GroupOutput` "Groups the resulting objects": a box's 12 edges in
    /// ONE new group, one Undo record; the default leaves them ungrouped.
    #[cfg(feature = "exact")]
    #[test]
    fn extract_wireframe_group_output() {
        let mut a = app();
        let bx = super::super::tests::solid(&mut a, r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, &format!("ExtractWireframe\n{bx}\n\n"));
        let groups = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            d.object_ids()
                .iter()
                .skip(1)
                .map(|id| d.object(*id).unwrap().attributes.groups.clone())
                .collect::<Vec<_>>()
        };
        assert!(groups(&a).iter().all(|g| g.is_empty()), "default: no group");
        assert!(a.history.undo(&mut a.scene.doc));
        typed(
            &mut a,
            &format!("ExtractWireframe\nGroupOutput=Yes\n{bx}\n\n"),
        );
        assert!(
            said(&a, "Extracted 12 wireframe curve(s) -- the ANALYTIC edges of the kernel master, grouped"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let g = groups(&a);
        assert_eq!(g.len(), 12);
        assert_eq!(g[0].len(), 1, "one new group");
        assert!(g.iter().all(|x| *x == g[0]));
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Catenary (Python CatenaryCmd): Enter takes the default axis, the pure_core planner's
    /// exact cubic, Output=Polyline sampling, MarkApex in the same Undo record.
    #[test]
    fn catenary_like_python() {
        let mut a = app();
        typed(&mut a, "Catenary\n0,0,0\n10,0,0\n\n5,3,0\n");
        let msg = "Created Catenary1 (Smooth; approximate NURBS deviation ";
        assert!(said(&a, msg), "{:?}", a.hud.cmd.transcript());
        let c = last_curve(&a);
        assert_eq!(c.order, 4);
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, false)
            .expect("valid");
        let (t0, t1) = n.domain();
        let near = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9);
        assert!(near(n.point(t0), [0.0; 3]) && near(n.point(t1), [10.0, 0.0, 0.0]));
        assert!(
            near(n.point(0.5 * (t0 + t1)), [5.0, 3.0, 0.0]),
            "the sag point"
        );
        typed(
            &mut a,
            "Catenary\nOutput=Polyline\nPointCount=5\nMarkApex=Yes\n0,0,0\n10,0,0\n\n5,3,0\n",
        );
        assert!(said(
            &a,
            "Created Catenary2 (Polyline; approximate NURBS deviation "
        ));
        assert_eq!(a.scene.doc.objects.len(), 3);
        assert_eq!(
            a.scene.doc.objects[2].geometry,
            Geometry::Point([5.0, 3.0, 0.0])
        );
        assert_eq!(name_of(&a, 2), "Point1");
        match &a.scene.doc.objects[1].geometry {
            Geometry::Curve(c) => assert_eq!((c.order, c.cvs.len() / 4), (2, 5)),
            g => panic!("{g:?}"),
        }
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "curve and apex in one Undo record"
        );
        typed(&mut a, "Catenary\n0,0,0\n10,0,0\n\n5,-3,0\n");
        assert!(said(
            &a,
            "Catenary: ThroughPoint must lie between the endpoints, below the line joining them"
        ));
        // Reference help: any through point, off mid-span -- the curve passes through it.
        let before = a.scene.doc.objects.len();
        typed(&mut a, "Catenary\n0,0,0\n10,0,0\n\n2,3,0\n");
        assert_eq!(a.scene.doc.objects.len(), before + 1, "off-centre catenary");
        match &a.scene.doc.objects[before].geometry {
            Geometry::Curve(c) => {
                let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, false)
                    .unwrap();
                let (t0, t1) = n.domain();
                let best = (0..=2000)
                    .map(|i| n.point(t0 + (t1 - t0) * i as f64 / 2000.0))
                    .map(|p| ((p[0] - 2.0).powi(2) + (p[1] - 3.0).powi(2) + p[2].powi(2)).sqrt())
                    .fold(f64::INFINITY, f64::min);
                assert!(best < 0.01, "{best}");
            }
            g => panic!("{g:?}"),
        }
        typed(&mut a, "Catenary\nMode=Length\n0,0,0\n10,0,0\n\n5\n");
        assert!(said(
            &a,
            "Catenary: catenary length must be greater than the chord length between endpoints"
        ));
    }

    /// Conic (Python ConicCmd): Enter at the rho prompt is 0.5, a typed rho, Apex order,
    /// a curvature point, and the exact rational quadratic.
    #[test]
    fn conic_like_python() {
        let mut a = app();
        typed(&mut a, "Conic\n0,0,0\n10,0,0\n5,5,0\n\n");
        assert!(
            said(&a, "Created Conic1 (rho 0.5, exact rational quadratic)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = last_curve(&a);
        assert_eq!((c.order, c.knots.clone()), (3, vec![0., 0., 1., 1.]));
        assert!(
            (c.cvs[7] - 1.0).abs() < 1e-12,
            "rho 0.5: the middle weight is 1"
        );
        typed(&mut a, "Conic\nApex\n0,0,0\n5,5,0\n10,0,0\n0.25\n");
        assert!(said(&a, "Conic: pick start, apex, then end"));
        assert!(said(
            &a,
            "Created Conic2 (rho 0.25, exact rational quadratic)"
        ));
        let c = last_curve(&a);
        assert!((c.cvs[7] - 1.0 / 3.0).abs() < 1e-12, "{c:?}");
        assert!(
            (c.cvs[4] / c.cvs[7] - 5.0).abs() < 1e-12,
            "the apex is the middle CV"
        );
        typed(&mut a, "Conic\n0,0,0\n10,0,0\n5,5,0\n5,2.5,0\n");
        assert!(
            said(&a, "Created Conic3 (rho "),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "Conic\n0,0,0\n0,0,0\n5,5,0\n\n");
        assert!(said(&a, "Conic: start and end must be different"));
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    /// Conic `Tangent` (Python ConicCmd constraint flow; the VM measured the option
    /// surface at the point-based first prompt): the token relabels the steps, the
    /// constrained pick resolves the nearest document curve, and the result is the
    /// exact rational quadratic at the hand-computed apex.
    ///
    /// Hand arithmetic (z = 0 plane, CPlane normal (0,0,1)):
    /// - Line (0,0,0)-(10,0,0): constrained pick (0,0,0) -> curve_point (0,0,0),
    ///   tangent (1,0,0). Conic start (0,0,0), end (5,5,0), apex guide (7,2,0).
    /// - The guide line (5,5,0) + u (2,-3,0) meets the constrained tangent line y = 0
    ///   at u = 5/3 -> apex P1 = (5 + 2*5/3, 0, 0) = (25/3, 0, 0).
    /// - rho 0.5 (Enter) -> w = rho / (1 - rho) = 1: the curve is the quadratic Bezier
    ///   (0,0,0), (25/3,0,0), (5,5,0); its midpoint is
    ///   0.25 P0 + 0.5 P1 + 0.25 P2 = (65/12, 5/4, 0).
    #[test]
    fn conic_tangent_like_python() {
        let mut a = app();
        typed(&mut a, "Conic\n");
        // MEASURED in the VM (2026-12-18): the first prompt is the point prompt
        // "Start of conic ( Tangent  Perpendicular ):" -- NOT the help page's
        // tangent-curve STEPS, which describe the Tangent-option flow.
        assert!(a.prompt().starts_with("Start of conic"), "{}", a.prompt());
        typed(&mut a, "\u{1b}");
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Conic\nTangent\n");
        assert!(
            said(
                &a,
                "Conic: pick start on curve (Tangent), end, apex, then curvature point or rho"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(
            a.prompt().starts_with("Start of conic (Tangent to curve)"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "0,0,0\n5,5,0\n7,2,0\n\n");
        assert!(
            said(
                &a,
                "Created Conic1 (rho 0.5, exact rational quadratic, Tangent)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = last_curve(&a);
        assert_eq!((c.order, c.knots.clone()), (3, vec![0., 0., 1., 1.]));
        assert!(c.rational, "a conic IS a rational curve");
        // rho 0.5 -> the middle weight w = rho / (1 - rho) = 1.
        assert!((c.cvs[7] - 1.0).abs() < 1e-12, "{c:?}");
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .expect("valid");
        let (t0, t1) = n.domain();
        let near = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9);
        // The end passes through the picked point.
        assert!(near(n.point(t0), [0.0, 0.0, 0.0]), "{:?}", n.point(t0));
        // The end tangent is the line's tangent: parallel, same direction (the apex
        // sits at s = 25/3 > 0 along d0 = (1,0,0)).
        let tan = n.point_and_tangent(t0)[1];
        assert!(tan[1].abs() < 1e-9 && tan[2].abs() < 1e-9, "{tan:?}");
        assert!(tan[0] > 0.0, "{tan:?}");
        // The midpoint of the constrained arc is the hand-computed (65/12, 5/4, 0).
        assert!(
            near(n.point(0.5 * (t0 + t1)), [65.0 / 12.0, 1.25, 0.0]),
            "{:?}",
            n.point(0.5 * (t0 + t1))
        );
    }

    /// Conic `Perpendicular` at the start: the end tangent is perpendicular to the
    /// line's tangent (dot ~ 0). The OURS perpendicular direction is
    /// `plane_normal x tangent` = (0,0,1) x (1,0,0) = (0,1,0).
    ///
    /// Hand arithmetic: constrained pick (0,0,0) on Line (0,0,0)-(10,0,0) -> tangent
    /// (1,0,0), constrained direction (0,1,0). End (5,5,0), apex guide (0,5,0): the
    /// guide line (5,5,0) + u (-5,0,0) is y = 5 and meets x = 0 (the constrained
    /// tangent line) at u = 1 -> P1 = (0,5,0). rho 0.5 -> weights (1,1,1); the
    /// midpoint is 0.25 P0 + 0.5 P1 + 0.25 P2 = (5/4, 15/4, 0).
    #[test]
    fn conic_perpendicular_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Conic\nPerpendicular\n0,0,0\n5,5,0\n0,5,0\n\n");
        assert!(
            said(
                &a,
                "Created Conic1 (rho 0.5, exact rational quadratic, Perpendicular)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = last_curve(&a);
        assert_eq!((c.order, c.knots.clone()), (3, vec![0., 0., 1., 1.]));
        assert!(c.rational);
        // The middle CV is the solved apex (0,5,0) with weight 1.
        assert!(
            (0..3).all(|i| (c.cvs[4 + i] - [0.0, 5.0, 0.0][i]).abs() < 1e-9),
            "{c:?}"
        );
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .expect("valid");
        let (t0, t1) = n.domain();
        let near = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9);
        let tan = n.point_and_tangent(t0)[1];
        // Perpendicular to the line tangent (1,0,0): the dot product is zero.
        assert!(tan[0].abs() < 1e-9, "perpendicular: {tan:?}");
        // Along the OURS direction (0,1,0) = plane_normal x tangent.
        assert!(tan[1] > 0.0 && tan[2].abs() < 1e-9, "{tan:?}");
        assert!(near(n.point(t0), [0.0, 0.0, 0.0]));
        assert!(near(n.point(0.5 * (t0 + t1)), [1.25, 3.75, 0.0]));
    }

    /// Conic constraint at the END (acceptance 5): typed after the start point, the
    /// token constrains the end; the constrained pick is the End point, and the conic
    /// runs from the unconstrained start to it.
    ///
    /// Hand arithmetic: start (0,0,0), then Perpendicular (1 arg -> end constraint),
    /// end pick (5,0,0) on Line (0,0,0)-(10,0,0) -> curve_point (5,0,0), tangent
    /// (1,0,0), constrained direction (0,1,0). Apex guide (5,5,0): the guide line
    /// (0,0,0) + u (5,5,0) is x = y and meets x = 5 (the constrained tangent line
    /// (5,0,0) + s (0,1,0)) at u = 1 -> P1 = (5,5,0). END_END -> the curve runs
    /// (other_end, P1, curve_point) = ((0,0,0), (5,5,0), (5,0,0)); the end tangent at
    /// t1 is along P2 - P1 = (0,-5,0), perpendicular to the line. Midpoint
    /// 0.25 P0 + 0.5 P1 + 0.25 P2 = (3.75, 2.5, 0).
    #[test]
    fn conic_constraint_at_end_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Conic\n0,0,0\nPerpendicular\n");
        assert!(
            said(
                &a,
                "Conic: pick end on curve (Perpendicular), apex, then curvature point or rho"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "5,0,0\n5,5,0\n\n");
        assert!(
            said(
                &a,
                "Created Conic1 (rho 0.5, exact rational quadratic, Perpendicular)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = last_curve(&a);
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .expect("valid");
        let (t0, t1) = n.domain();
        let near = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9);
        // The END passes through the picked point; the start is the free end.
        assert!(near(n.point(t1), [5.0, 0.0, 0.0]), "{:?}", n.point(t1));
        assert!(near(n.point(t0), [0.0, 0.0, 0.0]));
        let tan = n.point_and_tangent(t1)[1];
        assert!(
            tan[0].abs() < 1e-9 && tan[2].abs() < 1e-9,
            "perpendicular: {tan:?}"
        );
        assert!(tan[1] < 0.0, "along P2 - P1 = (0,-5,0): {tan:?}");
        assert!(near(n.point(0.5 * (t0 + t1)), [3.75, 2.5, 0.0]));
    }

    /// Conic constraint refusals (Python ConicCmd.on_mode) and the two solver-edge
    /// refusals the twin surfaces: too-late token, second constraint, Apex pairing in
    /// both orders, a pick with no curve under it, and parallel tangent rays.
    #[test]
    fn conic_constraint_refusals_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        // Too late: two points are already placed.
        typed(&mut a, "Conic\n0,0,0\n5,5,0\nTangent\n");
        assert!(
            said(
                &a,
                "Conic: Tangent must be chosen before the end point is placed"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\u{1b}");
        // A second constraint while one is active.
        typed(&mut a, "Conic\nTangent\nPerpendicular\n");
        assert!(said(&a, "Conic: Tangent is already active"));
        typed(&mut a, "\u{1b}");
        // Apex cannot pair with a constraint, in either order.
        typed(&mut a, "Conic\nTangent\nApex\n");
        assert!(said(
            &a,
            "Conic: Apex pick order cannot be combined with Tangent"
        ));
        typed(&mut a, "\u{1b}");
        typed(&mut a, "Conic\nApex\nTangent\n");
        assert!(said(&a, "Conic: Tangent cannot be combined with Apex mode"));
        typed(&mut a, "\u{1b}");
        let before = a.scene.doc.objects.len();
        // No curve under the pick: the refusal surfaces at Execute (OURS timing).
        typed(&mut a, "Conic\nTangent\n100,100,0\n5,5,0\n7,2,0\n\n");
        assert!(
            said(
                &a,
                "Conic: no visible curve within pick tolerance -- select a visible curve for the Tangent constraint"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), before, "nothing was created");
        // Parallel tangent rays: the guide line (5,5,0) + u (3,0,0) is parallel to the
        // constrained tangent (1,0,0), so no finite apex exists.
        typed(&mut a, "Conic\nTangent\n0,0,0\n5,5,0\n8,5,0\n\n");
        assert!(
            said(
                &a,
                "Conic: tangent rays are parallel, skew, or degenerate; no finite apex"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), before);
    }

    /// Conic constraint with a curvature point instead of rho: `solve_conic_mode`'s
    /// `SHAPE_THROUGH_POINT` branch, and the solved weight reaching the NURBS.
    ///
    /// Hand arithmetic: constrained start (0,0,0) on Line (0,0,0)-(10,0,0), end
    /// (0,4,0), apex guide (3,0,0) -- already ON the constrained tangent line y = 0,
    /// so P1 = (3,0,0) identically. The control triangle (0,0,0), (3,0,0), (0,4,0)
    /// with barycentric weights (1/8, 3/4, 1/8) gives the through point (9/4, 1/2, 0):
    /// w = l1 / (2 sqrt(l0 l2)) = (3/4) / (2 * 1/8) = 3 and rho = w / (1 + w) = 0.75.
    /// The curve passes through the point at t = 0.5 (l0 = l2 forces t = 0.5, and the
    /// homogeneous mix (0.25, 1.5, 0.25)/2 = (1/8, 3/4, 1/8) is exactly there).
    #[test]
    fn conic_constraint_through_point_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Conic\nTangent\n0,0,0\n0,4,0\n3,0,0\n2.25,0.5,0\n");
        assert!(
            said(
                &a,
                "Created Conic1 (rho 0.75, exact rational quadratic, Tangent)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = last_curve(&a);
        assert_eq!((c.order, c.knots.clone()), (3, vec![0., 0., 1., 1.]));
        assert!(c.rational);
        // The solved weight is the middle CV's weight: exactly 3 (homogeneous 9, 0, 0).
        assert!((c.cvs[7] - 3.0).abs() < 1e-12, "{c:?}");
        assert!(
            (0..3).all(|i| (c.cvs[4 + i] - [9.0, 0.0, 0.0][i]).abs() < 1e-9),
            "{c:?}"
        );
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .expect("valid");
        let tan = n.point_and_tangent(n.domain().0)[1];
        // The constrained end tangent is still the line's tangent.
        assert!(
            tan[1].abs() < 1e-9 && tan[2].abs() < 1e-9 && tan[0] > 0.0,
            "{tan:?}"
        );
        let near = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9);
        assert!(near(n.point(0.5), [2.25, 0.5, 0.0]), "{:?}", n.point(0.5));
    }

    fn ends(c: &NurbsCurve) -> [(P3, P3); 2] {
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .expect("valid");
        let (t0, t1) = n.domain();
        [t0, t1].map(|t| (n.point(t), n.point_and_tangent(t)[1]))
    }

    fn close(p: P3, q: P3) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
    }

    /// Conic SubCrv (#38). Two lines cross at (5,0,0): the pick there is on both, and the
    /// newer or the older one would be taken by chance. The part 0..8 of the first decides.
    /// Hand arithmetic as in `conic_tangent_like_python`: start (5,0,0) along x, the guide
    /// from (10,5,0) to (9,2,0) meets y = 0 at x = 25/3, and rho 0.5 gives the weight 1.
    #[test]
    fn conic_subcrv_follows_the_chosen_part() {
        for lines in [
            ["0,0,0\n10,0,0", "5,-5,0\n5,5,0"],
            ["5,-5,0\n5,5,0", "0,0,0\n10,0,0"],
        ] {
            let mut a = app();
            for l in lines {
                typed(&mut a, &format!("Line\n{l}\n"));
            }
            let k = lines.iter().position(|l| l.starts_with("0,0,0")).unwrap();
            let line = a.scene.doc.objects[k].id_string();
            let before = a.scene.doc.objects[k].geometry.clone();
            typed(&mut a, "Conic\n");
            assert!(!a.prompt().contains("SubCrv"), "{}", a.prompt());
            typed(&mut a, "Tangent\n");
            assert!(a.prompt().contains("SubCrv"), "{}", a.prompt());
            typed(&mut a, "SubCrv\n");
            assert_eq!(a.prompt(), "Select curve to temporarily shorten:");
            typed(&mut a, &format!("{line}\n"));
            assert_eq!(a.prompt(), "Start of curve:");
            typed(&mut a, "0,0,0\n");
            assert_eq!(a.prompt(), "End of curve:");
            typed(&mut a, "8,0,0\n");
            assert!(said(
                &a,
                "Conic: pick start on that part of the curve (Tangent)"
            ));
            assert!(
                a.prompt().starts_with("Start of conic (Tangent to curve)"),
                "{}",
                a.prompt()
            );
            typed(&mut a, "5,0,0\n10,5,0\n9,2,0\n\n");
            assert!(
                said(
                    &a,
                    "Created Conic1 (rho 0.5, exact rational quadratic, Tangent)"
                ),
                "{:?}",
                a.hud.cmd.transcript()
            );
            let c = last_curve(&a);
            assert_eq!((c.order, c.rational), (3, true));
            assert!((c.cvs[7] - 1.0).abs() < 1e-12);
            assert!(
                (c.cvs[4] - 25.0 / 3.0).abs() < 1e-9 && c.cvs[5].abs() < 1e-9,
                "{c:?}"
            );
            let [(p, t), (q, _)] = ends(&c);
            assert!(close(p, [5., 0., 0.]) && close(q, [10., 5., 0.]), "{c:?}");
            assert!(t[1].abs() < 1e-9 && t[2].abs() < 1e-9, "{t:?}");
            // The curve is only read, and one Undo takes the conic away.
            assert_eq!(a.scene.doc.objects.len(), 3);
            assert_eq!(a.scene.doc.objects[k].geometry, before);
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), 2);
        }
    }

    /// Conic SubCrv at the end: the start point stays, a part picked backwards is the same
    /// part, and a pick a little beyond it (0.1 of 4, within the pick tolerance of 5 %) is
    /// its end. Perpendicular at (6,0,0): the guide from (0,0,0) to (3,3,0) meets x = 6 at
    /// (6,6,0).
    #[test]
    fn conic_subcrv_at_the_end_stops_where_the_part_does() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let line = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("Conic\n0,0,0\nPerpendicular\nSubCrv\n{line}\n6,0,0\n2,0,0\n"),
        );
        assert!(said(
            &a,
            "Conic: pick end on that part of the curve (Perpendicular)"
        ));
        typed(&mut a, "6.1,0,0\n3,3,0\n\n");
        let c = last_curve(&a);
        let [(p, _), (q, t)] = ends(&c);
        assert!(close(p, [0.; 3]) && close(q, [6., 0., 0.]), "{c:?}");
        assert!(
            (c.cvs[4] - 6.0).abs() < 1e-9 && (c.cvs[5] - 6.0).abs() < 1e-9,
            "{c:?}"
        );
        assert!(t[0].abs() < 1e-9 && t[1] < 0.0, "{t:?}");
    }

    /// What SubCrv cannot take is refused by name, and nothing is made.
    #[test]
    fn conic_subcrv_refusals() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\nPoint\n0,9,0\n");
        let [line, point] = [0, 1].map(|k: usize| a.scene.doc.objects[k].id_string());
        a.scene.selected.clear();
        let fails = |a: &mut App, keys: &str, why: &str| {
            let from = a.hud.cmd.transcript().len();
            typed(a, keys);
            let new = a.hud.cmd.transcript()[from..].join("\n");
            assert!(new.contains(why), "{keys:?}: {new}");
            typed(a, "\u{1b}");
            assert_eq!(a.scene.doc.objects.len(), 2, "{keys:?}");
        };
        let first = "Conic: SubCrv takes a part of the curve for Tangent or Perpendicular; \
                     choose one of these first";
        fails(&mut a, "Conic\nSubCrv\n", first);
        let late = "Conic: SubCrv must be chosen before the point on the curve is placed";
        fails(&mut a, "Conic\nTangent\n1,0,0\nSubCrv\n", late);
        // The end is asked for again.
        let same = "the part starts and ends at the same point; pick another end";
        let keys = format!("Conic\nTangent\nSubCrv\n{line}\n1,0,0\n1,0,0\n");
        fails(&mut a, &keys, same);
        let rest = "1,0,0\n4,0,0\n";
        let on = |id: &str, pick: &str| {
            format!("Conic\nTangent\nSubCrv\n{id}\n{rest}{pick}\n5,5,0\n7,2,0\n\n")
        };
        fails(
            &mut a,
            &on(&line, "9,0,0"),
            "Conic: the point is not on the chosen part",
        );
        fails(&mut a, &on(&point, "2,0,0"), "is not a curve");
        // The same picks on the part itself make the conic; SubCrv twice starts anew.
        typed(
            &mut a,
            &format!(
                "Conic\nTangent\nSubCrv\n{point}\nSubCrv\n{line}\n{rest}2,0,0\n5,5,0\n7,2,0\n\n"
            ),
        );
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
    }

    /// CurveThroughSrfControlPt (Python twin): the control row through the CV nearest the
    /// pick, Interpolated by default, Toggle flips U/V, Both makes two curves.
    #[test]
    fn curve_through_srf_control_pt_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let line = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("CurveThroughSrfControlPt\n{line}\n0,0,0\n"),
        );
        assert!(said(
            &a,
            &format!(
                "CurveThroughSrfControlPt: '{}' is not a surface",
                name_of(&a, 0)
            )
        ));
        // A 4 x 3 bicubic-by-quadratic patch, z = u * v.
        let (nu, nv) = (4, 3);
        let mut cvs = Vec::new();
        for i in 0..nu {
            for j in 0..nv {
                cvs.extend([i as f64, j as f64, (i * j) as f64, 1.0]);
            }
        }
        let surface = crate::document::NurbsSurface {
            order: [4, 3],
            count: [nu, nv],
            knots: [vec![0., 0., 0., 1., 1., 1.], vec![0., 0., 1., 1.]],
            cvs,
            rational: false,
        };
        let face = crate::document::Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Default::default(),
        };
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Brep {
                    faces: vec![face],
                    edges: Vec::new(),
                },
            )
            .unwrap();
        a.scene.rebuild();
        let s = a.scene.doc.objects[1].id_string();
        typed(
            &mut a,
            &format!("CurveThroughSrfControlPt\n{s}\n2.1,0.9,2\n"),
        );
        assert!(
            said(&a, "Created 1 surface-control curve"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = last_curve(&a);
        // Interpolated through the U row at v = 1: (u, 1, u).
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, false).unwrap();
        let (t0, t1) = n.domain();
        assert_eq!(
            (n.point(t0), n.point(t1)),
            ([0.0, 1.0, 0.0], [3.0, 1.0, 3.0])
        );
        typed(
            &mut a,
            &format!("CurveThroughSrfControlPt\nToggle\nCurveType=ControlPoint\n{s}\n2.1,0.9,2\n"),
        );
        assert!(said(&a, "CurveThroughSrfControlPt: Direction=V"));
        let c = last_curve(&a);
        let rows: Vec<f64> = c.cvs.chunks_exact(4).map(|h| h[1]).collect();
        assert_eq!(rows, vec![0.0, 1.0, 2.0], "the V row at u = 2");
        assert!(c.cvs.chunks_exact(4).all(|h| h[0] == 2.0));
        typed(
            &mut a,
            &format!("CurveThroughSrfControlPt\nDirection=Both\n{s}\n0,0,0\n"),
        );
        assert!(said(&a, "Created 2 surface-control curves"));
    }

    /// CheckForUpdates (Python CheckForUpdatesCmd): the marker beside the welcome request.
    #[test]
    fn check_for_updates_like_python() {
        assert_eq!(
            check_for_updates(None),
            "Updates are available from the release page for this launch mode."
        );
        let dir = std::env::temp_dir().join(format!("nw-cfu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let req = dir.join("launch.request");
        assert_eq!(
            check_for_updates(Some(req.clone().into())),
            "Opening update controls"
        );
        assert!(dir.join("launch.show-updates").exists());
        let bad = dir.join("missing").join("x.request");
        assert_eq!(
            check_for_updates(Some(bad.into())),
            format!(
                "Could not open update controls: [Errno 2] No such file or directory: '{}'",
                dir.join("missing").join("x.show-updates").display()
            )
        );
        std::fs::remove_dir_all(&dir).unwrap();
        let mut a = app();
        typed(&mut a, "CheckForUpdates\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.to_lowercase().contains("update")),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    #[test]
    fn control_point_knots_match_rhino3dm() {
        let p = |x: f64| [x, x * x, 0.0];
        let c = control_point_curve(&[p(0.), p(1.), p(2.)], 1);
        assert_eq!(c, crate::geom::polyline(&[p(0.), p(1.), p(2.)]));
        let c = control_point_curve(&[p(0.), p(1.), p(2.)], 3);
        assert_eq!((c.order, c.knots), (3, vec![0., 0., 1., 1.]));
        let c = control_point_curve(&[p(0.), p(1.), p(2.), p(3.), p(4.), p(5.)], 2);
        assert_eq!(c.knots, vec![0., 0., 1., 2., 3., 4., 4.]);
    }
}
