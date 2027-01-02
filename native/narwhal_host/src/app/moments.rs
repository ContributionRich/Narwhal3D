//! AreaMoments, VolumeMoments, Hydrostatics and Domain: readouts on the command line in
//! document units. They change nothing and record no Undo step.
//!
//! Every value is measured on the EXACT geometry: OCCT's integrators on solids, surfaces
//! and polysurfaces (geometry_core `moments_v1` / `hydrostatics_v1`), pure_core quadrature
//! on closed planar curves and explicit meshes -- never on a display mesh. Several objects
//! combine by the parallel-axis theorem (pure_core `combine_*_moments`).
use super::measure::{centroid_line, closed, fmt_g, measured, unit_name};
use super::App;
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::area_moments::{self as am, AreaMoments};
use narwhal_pure_core::volume_moments::{self as vm, VolumeMomentsResult};
use std::cell::Cell;

/// `[mass, cx, cy, cz, Ixx, Iyy, Izz, Pxy, Pxz, Pyz]` about the centroid, then their errors.
#[cfg(feature = "exact")]
fn exact_moments(bytes: &[u8], volume: bool) -> Result<[f64; 20], String> {
    extern "C" {
        fn narwhal_geometry_core_moments_v1(
            input: *const u8,
            len: usize,
            solid: u32,
            out: *mut f64,
        ) -> i64;
    }
    let mut out = [f64::NAN; 20];
    let status = unsafe {
        narwhal_geometry_core_moments_v1(
            bytes.as_ptr(),
            bytes.len(),
            u32::from(volume),
            out.as_mut_ptr(),
        )
    };
    if status != 0 || !out.iter().all(|v| v.is_finite()) {
        return Err(format!("OCCT could not measure it exactly ({status})"));
    }
    Ok(out)
}
#[cfg(not(feature = "exact"))]
fn exact_moments(_: &[u8], _: bool) -> Result<[f64; 20], String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// An OCCT row as a pure_core part (only the centroidal fields: combining re-derives the
/// rest). An inverted solid integrates negative: its signs are flipped, never reported.
fn area_part(m: &[f64; 20]) -> AreaMoments {
    let s = if m[0] < 0.0 { -1.0 } else { 1.0 };
    let z = [0.0; 3];
    AreaMoments {
        area: s * m[0],
        area_err: m[10],
        centroid: [m[1], m[2], m[3]],
        centroid_err: [m[11], m[12], m[13]],
        first_moments: z,
        first_moments_err: z,
        world_moments: z,
        world_moments_err: z,
        world_products: z,
        world_products_err: z,
        world_radii_of_gyration: z,
        world_radii_of_gyration_err: z,
        world_polar_moment: 0.0,
        world_polar_moment_err: 0.0,
        centroid_moments: [s * m[4], s * m[5], s * m[6]],
        centroid_moments_err: [m[14], m[15], m[16]],
        // pure_core's area products are [Ixy, Iyz, Izx].
        centroid_products: [s * m[7], s * m[9], s * m[8]],
        centroid_products_err: [m[17], m[19], m[18]],
        centroid_radii_of_gyration: z,
        centroid_radii_of_gyration_err: z,
        polar_moment: 0.0,
        polar_moment_err: 0.0,
        principal_moments: z,
        principal_moments_err: z,
        principal_axes: [z; 3],
        principal_axes_err: z,
        principal_radii_of_gyration: z,
        principal_radii_of_gyration_err: z,
    }
}

fn volume_part(m: &[f64; 20]) -> VolumeMomentsResult {
    let s = if m[0] < 0.0 { -1.0 } else { 1.0 };
    let z = [0.0; 3];
    VolumeMomentsResult {
        volume: s * m[0],
        volume_err: m[10],
        centroid: [m[1], m[2], m[3]],
        centroid_err: [m[11], m[12], m[13]],
        world_moments: z,
        world_moments_err: z,
        world_products: z,
        world_products_err: z,
        centroid_moments: [s * m[4], s * m[5], s * m[6]],
        centroid_moments_err: [m[14], m[15], m[16]],
        // pure_core's volume products are [Pxy, Pxz, Pyz], as OCCT's row.
        centroid_products: [s * m[7], s * m[8], s * m[9]],
        centroid_products_err: [m[17], m[18], m[19]],
        principal_moments: z,
        principal_axes: [z; 3],
        principal_radii_of_gyration: z,
        centroid_radii_of_gyration: z,
        world_radii_of_gyration: z,
    }
}

/// A closed planar curve as pure_core's spec (homogeneous CVs only when rational).
fn curve_spec(c: &NurbsCurve) -> am::NurbsCurveSpec {
    let cvs = if c.rational {
        c.cvs.clone()
    } else {
        c.cvs
            .chunks_exact(4)
            .flat_map(|h| [h[0], h[1], h[2]])
            .collect()
    };
    am::NurbsCurveSpec {
        rational: c.rational,
        order: c.order,
        knots: c.knots.clone(),
        cvs,
    }
}

fn axis(v: P3) -> String {
    format!(
        "{},{},{}",
        fmt_g(v[0], 10),
        fmt_g(v[1], 10),
        fmt_g(v[2], 10)
    )
}

fn triple(labels: [&str; 3], v: [f64; 3], suffix: &str) -> String {
    format!(
        "{} = {}, {} = {}, {} = {}{suffix}",
        labels[0],
        fmt_g(v[0], 10),
        labels[1],
        fmt_g(v[1], 10),
        labels[2],
        fmt_g(v[2], 10)
    )
}

/// Hydrostatics' options (OURS defaults 0, No, X; sticky for the session).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct HydroOptions {
    pub waterline: f64,
    pub symmetric: bool,
    /// The longitude axis is Y (else X).
    pub along_y: bool,
}

thread_local! {
    static HYDRO: Cell<HydroOptions> = const {
        Cell::new(HydroOptions { waterline: 0.0, symmetric: false, along_y: false })
    };
}

pub(super) fn hydro_options() -> HydroOptions {
    HYDRO.with(|h| h.get())
}

/// `[displacement, buoyancy xyz, wetted area, waterplane area, flotation xyz, waterline
/// length, waterline beam, reason]` (geometry_core `hydrostatics_v1`).
#[cfg(feature = "exact")]
fn exact_hydrostatics(bytes: &[u8], o: HydroOptions) -> Result<[f64; 12], String> {
    extern "C" {
        fn narwhal_geometry_core_hydrostatics_v1(
            input: *const u8,
            len: usize,
            waterline: f64,
            symmetric: u32,
            longitude: u32,
            out: *mut f64,
        ) -> i64;
    }
    let mut out = [f64::NAN; 12];
    let status = unsafe {
        narwhal_geometry_core_hydrostatics_v1(
            bytes.as_ptr(),
            bytes.len(),
            o.waterline,
            u32::from(o.symmetric),
            u32::from(o.along_y),
            out.as_mut_ptr(),
        )
    };
    if status != 0 {
        return Err(format!("OCCT could not measure it exactly ({status})"));
    }
    Ok(out)
}
#[cfg(not(feature = "exact"))]
fn exact_hydrostatics(_: &[u8], _: HydroOptions) -> Result<[f64; 12], String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// Applies a typed Hydrostatics option (`WaterLineElevation=<z>`, `Symmetric=Yes|No`,
/// `Longitude=X|Y`); `None` when the text is not one, else what to say (empty: nothing).
pub(super) fn hydro_option(text: &str) -> Option<String> {
    let (name, value) = text.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    let mut o = hydro_options();
    let bad = || Some(format!("Unknown answer \"{text}\""));
    if name.eq_ignore_ascii_case("WaterLineElevation") {
        match value.parse::<f64>() {
            Ok(z) if z.is_finite() => o.waterline = z,
            _ => return bad(),
        }
    } else if name.eq_ignore_ascii_case("Symmetric") {
        match narwhal_pure_core::options_coerce::parse_bool(value) {
            Some(b) => o.symmetric = b,
            None => return bad(),
        }
    } else if name.eq_ignore_ascii_case("Longitude") {
        match value.to_ascii_uppercase().as_str() {
            "X" => o.along_y = false,
            "Y" => o.along_y = true,
            _ => return bad(),
        }
    } else {
        return None;
    }
    HYDRO.with(|h| h.set(o));
    Some(String::new())
}

pub(super) fn hydro_prompt() -> String {
    let o = hydro_options();
    format!(
        "Select surface or polysurface for hydrostatics ( WaterLineElevation={}  Symmetric={}  \
         Longitude={} ):",
        fmt_g(o.waterline, 10),
        if o.symmetric { "Yes" } else { "No" },
        if o.along_y { "Y" } else { "X" }
    )
}

impl App {
    fn unit_suffix(&self, power: &str) -> String {
        let a = self.history.authority.as_ref().expect("ensured");
        match unit_name(a.doc.units().0) {
            "" => String::new(),
            u if power.is_empty() => format!(" {u}"),
            u => format!(" {u}{power}"),
        }
    }

    /// AreaMoments of the objects, cumulative; one line per refused object, by name.
    pub(super) fn area_moments_report(&self, ids: &[hd::Id]) -> String {
        let mut parts = Vec::new();
        let mut notes = Vec::new();
        for id in ids {
            let name = self.label_of(*id);
            let part = match self.geometry_of(*id) {
                Some(Geometry::Curve(c)) if closed(&c) => {
                    am::planar_nurbs_area_moments(&curve_spec(&c))
                        .map_err(|e| format!("not a closed planar curve ({})", e.message()))
                }
                Some(Geometry::Curve(_)) => Err("open curve".to_string()),
                Some(Geometry::Mesh {
                    vertices,
                    triangles,
                }) => {
                    let t: Vec<[usize; 3]> =
                        triangles.iter().map(|t| t.map(|k| k as usize)).collect();
                    am::mesh_area_moments(&vertices, &t).map_err(|e| e.message().to_string())
                }
                Some(Geometry::Point(_) | Geometry::Annotation { .. }) | None => {
                    Err("not a surface, polysurface, mesh or closed planar curve".to_string())
                }
                Some(_) => self
                    .exact_shape(*id)
                    .and_then(|b| exact_moments(&b, false))
                    .map(|m| area_part(&m)),
            };
            match part {
                Ok(p) => parts.push(p),
                Err(e) => notes.push(format!("{name}: {e}")),
            }
        }
        if parts.is_empty() {
            return if notes.is_empty() {
                "AreaMoments: nothing to measure".into()
            } else {
                notes.join("\n")
            };
        }
        let m = match am::combine_area_moments(&parts) {
            Ok(m) => m,
            Err(e) => return format!("AreaMoments: {}", e.message()),
        };
        let (a, i) = (self.unit_suffix("^2"), self.unit_suffix("^4"));
        let l = self.unit_suffix("");
        let mut out = vec![
            if parts.len() == 1 {
                measured("Area", m.area, m.area_err) + &a
            } else {
                format!(
                    "{}{a} for {} objects",
                    measured("Cumulative Area", m.area, m.area_err),
                    parts.len()
                )
            },
            centroid_line("Area Centroid", m.centroid, m.centroid_err, ""),
            format!(
                "Area moments of inertia about the world axes: {}",
                triple(["Ix", "Iy", "Iz"], m.world_moments, &i)
            ),
            format!(
                "Area products of inertia about the world axes: {}",
                triple(["Ixy", "Iyz", "Izx"], m.world_products, &i)
            ),
            format!(
                "Area moments of inertia about the centroid: {}",
                triple(["Ix", "Iy", "Iz"], m.centroid_moments, &i)
            ),
            format!(
                "Area products of inertia about the centroid: {}",
                triple(["Ixy", "Iyz", "Izx"], m.centroid_products, &i)
            ),
            format!(
                "Polar moment about the centroid = {}{i}",
                fmt_g(m.polar_moment, 10)
            ),
        ];
        for k in 0..3 {
            out.push(format!(
                "Principal moment I{} = {}{i} along {}",
                k + 1,
                fmt_g(m.principal_moments[k], 10),
                axis(m.principal_axes[k])
            ));
        }
        out.push(format!(
            "Radii of gyration about the world axes: {}",
            triple(["Rx", "Ry", "Rz"], m.world_radii_of_gyration, &l)
        ));
        out.push(format!(
            "Radii of gyration about the principal axes: {}",
            triple(["R1", "R2", "R3"], m.principal_radii_of_gyration, &l)
        ));
        out.extend(notes);
        out.join("\n")
    }

    /// VolumeMoments of the closed solids and closed meshes, cumulative; one line per
    /// refused object, by name.
    pub(super) fn volume_moments_report(&self, ids: &[hd::Id]) -> String {
        let mut parts = Vec::new();
        let mut notes = Vec::new();
        for id in ids {
            let name = self.label_of(*id);
            let part = match self.geometry_of(*id) {
                Some(Geometry::Mesh {
                    vertices,
                    triangles,
                }) => {
                    let v: Vec<f64> = vertices.iter().flatten().copied().collect();
                    let t: Vec<u32> = triangles.iter().flatten().copied().collect();
                    vm::mesh_volume_moments(&v, &t)
                        .map_err(|e| format!("not a closed mesh ({e:?})"))
                }
                Some(Geometry::Curve(_) | Geometry::Point(_) | Geometry::Annotation { .. })
                | None => Err("not a closed surface, polysurface or mesh".to_string()),
                Some(_) => self.exact_shape(*id).and_then(|b| {
                    let m = hd::Master::measure(b.clone()).map_err(|e| e.message().to_string())?;
                    if m.summary.get("airtight").and_then(|v| v.as_bool()) != Some(true) {
                        return Err("not a closed solid".to_string());
                    }
                    exact_moments(&b, true).map(|m| volume_part(&m))
                }),
            };
            match part {
                Ok(p) => parts.push(p),
                Err(e) => notes.push(format!("{name}: {e}")),
            }
        }
        if parts.is_empty() {
            return if notes.is_empty() {
                "VolumeMoments: nothing to measure".into()
            } else {
                notes.join("\n")
            };
        }
        let m = match vm::combine_volume_moments(&parts) {
            Ok(m) => m,
            Err(e) => return format!("VolumeMoments: {e:?}"),
        };
        let (v, i) = (self.unit_suffix("^3"), self.unit_suffix("^5"));
        let l = self.unit_suffix("");
        let mut out = vec![
            if parts.len() == 1 {
                measured("Volume", m.volume, m.volume_err) + &v
            } else {
                format!(
                    "{}{v} for {} objects",
                    measured("Cumulative Volume", m.volume, m.volume_err),
                    parts.len()
                )
            },
            centroid_line("Volume Centroid", m.centroid, m.centroid_err, ""),
            format!(
                "Volume moments of inertia about the world axes: {}",
                triple(["Ix", "Iy", "Iz"], m.world_moments, &i)
            ),
            format!(
                "Volume products of inertia about the world axes: {}",
                triple(["Ixy", "Ixz", "Iyz"], m.world_products, &i)
            ),
            format!(
                "Volume moments of inertia about the centroid: {}",
                triple(["Ix", "Iy", "Iz"], m.centroid_moments, &i)
            ),
            format!(
                "Volume products of inertia about the centroid: {}",
                triple(["Ixy", "Ixz", "Iyz"], m.centroid_products, &i)
            ),
        ];
        for k in 0..3 {
            out.push(format!(
                "Principal moment I{} = {}{i} along {}",
                k + 1,
                fmt_g(m.principal_moments[k], 10),
                axis(m.principal_axes[k])
            ));
        }
        out.push(format!(
            "Radii of gyration about the world axes: {}",
            triple(["Rx", "Ry", "Rz"], m.world_radii_of_gyration, &l)
        ));
        out.push(format!(
            "Radii of gyration about the principal axes: {}",
            triple(["R1", "R2", "R3"], m.principal_radii_of_gyration, &l)
        ));
        out.extend(notes);
        out.join("\n")
    }

    /// Hydrostatics of one hull below the waterline, measured by OCCT on the exact faces
    /// split at the waterplane (geometry_core `hydrostatics_v1`).
    pub(super) fn hydrostatics_report(&self, ids: &[hd::Id]) -> String {
        let o = hydro_options();
        let [id] = ids[..] else {
            return "Hydrostatics: select one surface or polysurface (join a hull's pieces \
                    first)"
                .into();
        };
        let name = self.label_of(id);
        let r = match self.geometry_of(id) {
            Some(Geometry::Brep { .. } | Geometry::Solid(_)) => {
                self.exact_shape(id).and_then(|b| exact_hydrostatics(&b, o))
            }
            _ => Err("not a surface or polysurface".to_string()),
        };
        let r = match r {
            Ok(r) => r,
            Err(e) => return format!("{name}: {e}"),
        };
        match r[11] as i64 {
            0 => {}
            1 => return format!("{name}: nothing is below the waterline"),
            2 => return format!("{name}: refused -- a naked edge is below the waterline"),
            _ => return format!("{name}: refused -- the waterline touches the hull at a point"),
        }
        let (l, a, v) = (
            self.unit_suffix(""),
            self.unit_suffix("^2"),
            self.unit_suffix("^3"),
        );
        let p = |k: usize| axis([r[k], r[k + 1], r[k + 2]]);
        [
            format!(
                "Hydrostatics at waterline elevation {} (Symmetric={}, Longitude={})",
                fmt_g(o.waterline, 10),
                if o.symmetric { "Yes" } else { "No" },
                if o.along_y { "Y" } else { "X" }
            ),
            format!("Volume displacement = {}{v}", fmt_g(r[0], 10)),
            format!("Center of buoyancy = {}", p(1)),
            format!("Wetted surface area = {}{a}", fmt_g(r[4], 10)),
            format!("Waterline length = {}{l}", fmt_g(r[9], 10)),
            format!("Maximum waterline beam = {}{l}", fmt_g(r[10], 10)),
            format!("Water plane area = {}{a}", fmt_g(r[5], 10)),
            format!("Center of floatation = {}", p(6)),
        ]
        .join("\n")
    }

    /// Domain: the STORED parameter interval of a curve, or a single surface's U and V
    /// intervals (never a tessellation's). A face of a polysurface is not picked yet.
    pub(super) fn domain_report(&self, ids: &[hd::Id]) -> String {
        let one = ids.len() == 1;
        ids.iter()
            .map(|id| {
                let name = self.label_of(*id);
                let line = match self.geometry_of(*id) {
                    Some(Geometry::Curve(c)) => {
                        let k = &c.knots;
                        let n = c.cvs.len() / 4;
                        Ok(format!(
                            "Curve domain: {} to {}",
                            fmt_g(k[c.order - 2], 10),
                            fmt_g(k[n - 1], 10)
                        ))
                    }
                    Some(Geometry::Brep { faces, .. }) if faces.len() == 1 => {
                        let s = &faces[0].surface;
                        let d = |i: usize| (s.knots[i][s.order[i] - 2], s.knots[i][s.count[i] - 1]);
                        let ((u0, u1), (v0, v1)) = (d(0), d(1));
                        Ok(format!(
                            "U domain: {} to {}; V domain: {} to {}",
                            fmt_g(u0, 10),
                            fmt_g(u1, 10),
                            fmt_g(v0, 10),
                            fmt_g(v1, 10)
                        ))
                    }
                    Some(Geometry::Brep { .. } | Geometry::Solid(_)) => {
                        Err("picking one face of a polysurface or solid is not supported yet")
                    }
                    _ => Err("not a curve or surface"),
                };
                match line {
                    Ok(l) if one => l,
                    Ok(l) => format!("{name}: {l}"),
                    Err(e) => format!("{name}: {e}"),
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    pub(in crate::app) fn text(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// The number after `label` on the newest transcript line holding `line`.
    pub(in crate::app) fn value(a: &App, line: &str, label: &str) -> f64 {
        let t = text(a);
        let l = t
            .lines()
            .rev()
            .find(|l| l.contains(line))
            .unwrap_or_else(|| panic!("no {line:?} in {t}"));
        let r = l[l.find(line).unwrap() + line.len()..]
            .split_once(label)
            .unwrap_or_else(|| panic!("no {label:?} in {l}"))
            .1;
        r.split(|c: char| !(c.is_ascii_digit() || "+-.e".contains(c)))
            .next()
            .unwrap()
            .parse()
            .unwrap_or_else(|_| panic!("{l}"))
    }

    /// `v` is `w` to the 10 significant digits the readout prints.
    pub(in crate::app) fn near(v: f64, w: f64) -> bool {
        (v - w).abs() <= 1e-9 * w.abs().max(1e-3)
    }

    pub(in crate::app) fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    pub(in crate::app) fn select_last(a: &mut App, n: usize) {
        let k = a.scene.doc.objects.len() as u32;
        a.scene.selected = (k - n as u32..k).collect();
    }

    /// The unit square about the world origin: Ix = Iy = 1/3, about its centroid 1/12; a
    /// second square at x = 2..3 adds by the parallel-axis theorem; a circle's (exact
    /// NURBS) centroidal moment is pi r^4 / 4. Nothing is added and no Undo is recorded.
    #[test]
    fn area_moments_closed_forms() {
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n1,1,0\n");
        select_last(&mut a, 1);
        let (n, u) = (a.scene.doc.objects.len(), undos(&a));
        typed(&mut a, "AreaMoments\n");
        let world = "Area moments of inertia about the world axes:";
        let cen = "Area moments of inertia about the centroid:";
        assert!(near(value(&a, "Area = ", ""), 1.0), "{}", text(&a));
        assert!(near(value(&a, world, "Ix = "), 1.0 / 3.0));
        assert!(near(value(&a, world, "Iz = "), 2.0 / 3.0));
        assert!(near(value(&a, cen, "Iy = "), 1.0 / 12.0));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n, u));
        typed(&mut a, "Rectangle\n2,0,0\n3,1,0\n");
        select_last(&mut a, 2);
        typed(&mut a, "AreaMoments\n");
        assert!(text(&a).contains("for 2 objects"), "{}", text(&a));
        // Iy about the world: 1/3 + (1/12 + 2.5^2) = 6.6667.
        assert!(near(
            value(&a, world, "Iy = "),
            1.0 / 3.0 + 1.0 / 12.0 + 6.25
        ));
        assert!(near(value(&a, world, "Ix = "), 2.0 / 3.0));
        typed(&mut a, "Circle\n0,0,0\n2\n");
        select_last(&mut a, 1);
        typed(&mut a, "AreaMoments\n");
        let pi = std::f64::consts::PI;
        assert!(
            near(value(&a, cen, "Ix = "), pi * 16.0 / 4.0),
            "{}",
            text(&a)
        );
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        select_last(&mut a, 1);
        typed(&mut a, "AreaMoments\n");
        assert!(text(&a).ends_with(": open curve"), "{}", text(&a));
    }

    /// A box solid is measured by OCCT on its exact master: a 2x3x4 box's six faces have
    /// area 52, centroid at the box centre, and (summing each face's own and shifted
    /// moments) Ix = 493/3, Iz = 289/3 about it.
    #[cfg(feature = "exact")]
    #[test]
    fn area_moments_of_a_solid() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,3,0\n4\n");
        select_last(&mut a, 1);
        typed(&mut a, "AreaMoments\n");
        let cen = "Area moments of inertia about the centroid:";
        assert!(near(value(&a, "Area = ", ""), 52.0), "{}", text(&a));
        assert!(
            text(&a).contains("Area Centroid = 1,1.5,2 "),
            "{}",
            text(&a)
        );
        assert!(near(value(&a, cen, "Ix = "), 493.0 / 3.0), "{}", text(&a));
        assert!(near(value(&a, cen, "Iz = "), 289.0 / 3.0), "{}", text(&a));
    }

    /// VolumeMoments: a 2x3x4 solid box about its centroid Ix = 24 (9 + 16) / 12 = 50,
    /// Iy = 40, Iz = 26; the same box as a closed mesh gives the same; a sphere r=2 has
    /// I = 2/5 m r^2 (OCCT on the exact sphere); an open surface is refused by name; two
    /// boxes combine by the parallel-axis theorem. No document change, no Undo step.
    #[cfg(feature = "exact")]
    #[test]
    fn volume_moments_closed_forms() {
        let mut a = app();
        let cen = "Volume moments of inertia about the centroid:";
        typed(&mut a, "Box\n0,0,0\n2,3,0\n4\n");
        select_last(&mut a, 1);
        let (n, u) = (a.scene.doc.objects.len(), undos(&a));
        typed(&mut a, "VolumeMoments\n");
        assert!(near(value(&a, "Volume = ", ""), 24.0), "{}", text(&a));
        for (l, w) in [("Ix = ", 50.0), ("Iy = ", 40.0), ("Iz = ", 26.0)] {
            assert!(near(value(&a, cen, l), w), "{l} {}", text(&a));
        }
        // About the world: Iz = 26 + 24 (1 + 2.25) = 104.
        let world = "Volume moments of inertia about the world axes:";
        assert!(near(value(&a, world, "Iz = "), 104.0));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n, u));
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=3\nZCount=4\n10,0,0\n12,3,0\n4\n",
        );
        select_last(&mut a, 1);
        typed(&mut a, "VolumeMoments\n");
        for (l, w) in [("Ix = ", 50.0), ("Iy = ", 40.0), ("Iz = ", 26.0)] {
            assert!(near(value(&a, cen, l), w), "mesh {l} {}", text(&a));
        }
        // Both boxes: centroid x = 6, Iy about it = 2 (40 + 24 * 25) = 1280.
        select_last(&mut a, 2);
        typed(&mut a, "VolumeMoments\n");
        assert!(text(&a).contains("for 2 objects"), "{}", text(&a));
        assert!(near(value(&a, cen, "Iy = "), 1280.0), "{}", text(&a));
        typed(&mut a, "Sphere\n0,0,20\n2\n");
        select_last(&mut a, 1);
        typed(&mut a, "VolumeMoments\n");
        let m = 4.0 / 3.0 * std::f64::consts::PI * 8.0;
        let i = value(&a, cen, "Ix = ");
        assert!((i - 0.4 * m * 4.0).abs() < 1e-8 * i, "{i} {}", text(&a));
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        select_last(&mut a, 1);
        typed(&mut a, "VolumeMoments\n");
        assert!(text(&a).ends_with(": not a closed solid"), "{}", text(&a));
    }

    /// Hydrostatics: a 2x3x4 box floating at z = 1 displaces 6 with its buoyancy at
    /// (1,1.5,0.5); with Symmetric=Yes the half box y = 0..1.5 reads the same whole hull
    /// (buoyancy on the symmetry plane); a waterline below the hull is refused; nothing
    /// is added and no Undo step is recorded. Options stick for the next run.
    #[cfg(feature = "exact")]
    #[test]
    fn hydrostatics_of_a_box() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,3,0\n4\n");
        let (n, u) = (a.scene.doc.objects.len(), undos(&a));
        typed(&mut a, "Hydrostatics\n");
        assert!(text(&a).ends_with("Longitude=X ):"), "{}", text(&a));
        typed(&mut a, "WaterLineElevation=1\n");
        assert!(text(&a).contains("WaterLineElevation=1 "), "{}", text(&a));
        select_last(&mut a, 1);
        typed(&mut a, "\n");
        assert!(
            near(value(&a, "Volume displacement = ", ""), 6.0),
            "{}",
            text(&a)
        );
        assert!(
            text(&a).contains("Center of buoyancy = 1,1.5,0.5"),
            "{}",
            text(&a)
        );
        assert!(near(value(&a, "Wetted surface area = ", ""), 16.0));
        assert!(near(value(&a, "Water plane area = ", ""), 6.0));
        assert!(
            text(&a).contains("Center of floatation = 1,1.5,1"),
            "{}",
            text(&a)
        );
        assert!(near(value(&a, "Waterline length = ", ""), 2.0));
        assert!(near(value(&a, "Maximum waterline beam = ", ""), 3.0));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n, u));
        // With Symmetric=Yes the half box y = 0..1.5 is the whole hull's half.
        typed(&mut a, "Hydrostatics\nSymmetric=Yes\n");
        a.tool_cancel();
        typed(&mut a, "Box\n0,0,10\n2,1.5,10\n4\n");
        typed(&mut a, "Hydrostatics\nWaterLineElevation=11\n");
        assert!(text(&a).contains("Symmetric=Yes"), "sticky: {}", text(&a));
        select_last(&mut a, 1);
        typed(&mut a, "\n");
        assert!(
            near(value(&a, "Volume displacement = ", ""), 6.0),
            "{}",
            text(&a)
        );
        assert!(
            text(&a).contains("Center of buoyancy = 1,0,10.5"),
            "{}",
            text(&a)
        );
        assert!(near(value(&a, "Wetted surface area = ", ""), 16.0));
        assert!(near(value(&a, "Maximum waterline beam = ", ""), 3.0));
        typed(
            &mut a,
            "Hydrostatics\nSymmetric=No\nWaterLineElevation=-5\n",
        );
        select_last(&mut a, 1);
        typed(&mut a, "\n");
        assert!(
            text(&a).ends_with("nothing is below the waterline"),
            "{}",
            text(&a)
        );
    }

    /// Domain: the stored interval is reported -- a curve whose knots are 2..5 (as a
    /// reparameterised curve stores them) reads "2 to 5"; a single surface's U and V
    /// intervals are not swapped (distinct by construction); SubCrv is refused by name;
    /// nothing changes and no Undo step is recorded.
    #[test]
    fn domain_reports_the_stored_intervals() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,4,0\n");
        let k = a.scene.doc.objects.len() - 1;
        if let Geometry::Curve(c) = &mut a.scene.doc.objects[k].geometry {
            let n = c.knots.len();
            assert_eq!(n, 2, "{c:?}");
            c.knots = vec![2.0, 5.0];
        }
        select_last(&mut a, 1);
        let u = undos(&a);
        typed(&mut a, "Domain\n");
        assert!(text(&a).ends_with("Curve domain: 2 to 5"), "{}", text(&a));
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        let k = a.scene.doc.objects.len() - 1;
        let g = &mut a.scene.doc.objects[k].geometry;
        let Geometry::Brep { faces, .. } = g else {
            panic!("{g:?}")
        };
        let s = &mut faces[0].surface;
        s.knots[0] = s.knots[0].iter().map(|k| 10.0 + k).collect();
        s.knots[1] = s.knots[1].iter().map(|k| -20.0 + k).collect();
        let d = |s: &crate::document::NurbsSurface, i: usize| {
            (s.knots[i][s.order[i] - 2], s.knots[i][s.count[i] - 1])
        };
        let ((u0, u1), (v0, v1)) = (d(s, 0), d(s, 1));
        let want = format!(
            "U domain: {} to {}; V domain: {} to {}",
            fmt_g(u0, 10),
            fmt_g(u1, 10),
            fmt_g(v0, 10),
            fmt_g(v1, 10)
        );
        assert!(u0 >= 10.0 && v1 <= -10.0);
        select_last(&mut a, 1);
        let u = u + 1;
        typed(&mut a, "Domain\n");
        assert!(text(&a).ends_with(&want), "{} / {want}", text(&a));
        a.scene.selected.clear();
        typed(&mut a, "Domain\nSubCrv\n");
        assert!(text(&a).contains("Domain: SubCrv is not implemented yet"));
        a.tool_cancel();
        assert_eq!(undos(&a), u);
    }
}
