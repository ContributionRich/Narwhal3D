// SPDX-License-Identifier: GPL-3.0-or-later
//! DXF export classification of a curve object (export_commands._dxf_entities): openNURBS
//! (cpp/display.inc `nhd_curve_dxf`) explodes a polycurve and classifies each segment as
//! rhino3dm's IsLinear / TryGetPolyline / IsArc do; the caller writes LINE / POLYLINE /
//! CIRCLE / ARC exactly, or approximates an `Other` segment from its own archive.
#![allow(unsafe_code)] // pure_core's DXF C ABIs (approximation, plan, writer)
use crate::{ffi, Document, Error, Id, Result};

/// One segment of a curve, as the DXF export reads it.
#[derive(Clone, Debug, PartialEq)]
pub enum CurvePart {
    /// Linear and open.
    Line([f64; 3], [f64; 3]),
    /// `IsPolyline` with more than one point; `points` as openNURBS lists them.
    Polyline { closed: bool, points: Vec<[f64; 3]> },
    /// `IsArc` (a full circle when `circle`): the arc plane's origin and z axis, the
    /// radius, and the curve's start and end points.
    Arc {
        circle: bool,
        origin: [f64; 3],
        z: [f64; 3],
        radius: f64,
        start: [f64; 3],
        end: [f64; 3],
    },
    /// Any other curve: closed flag, domain and its openNURBS archive (Encode record).
    Other {
        closed: bool,
        domain: [f64; 2],
        record: Vec<u8>,
    },
}

struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        if n > self.0.len() {
            return Err(Error::new("truncated DXF curve classification"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4")))
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().expect("8")))
    }
    fn p(&mut self) -> Result<[f64; 3]> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }
}

/// Decode `nhd_curve_dxf` output.
pub fn parse(bytes: &[u8]) -> Result<Vec<CurvePart>> {
    let mut r = Reader(bytes);
    let n = r.u32()?;
    let mut out = Vec::new();
    for _ in 0..n {
        out.push(match r.u8()? {
            0 => CurvePart::Line(r.p()?, r.p()?),
            1 => {
                let closed = r.u8()? != 0;
                let k = r.u32()? as usize;
                let points = (0..k).map(|_| r.p()).collect::<Result<_>>()?;
                CurvePart::Polyline { closed, points }
            }
            t @ (2 | 3) => CurvePart::Arc {
                circle: t == 2,
                origin: r.p()?,
                z: r.p()?,
                radius: r.f64()?,
                start: r.p()?,
                end: r.p()?,
            },
            4 => {
                let closed = r.u8()? != 0;
                let domain = [r.f64()?, r.f64()?];
                let len = r.u32()? as usize;
                CurvePart::Other {
                    closed,
                    domain,
                    record: r.take(len)?.to_vec(),
                }
            }
            k => return Err(Error::new(format!("unknown DXF curve part {k}"))),
        });
    }
    Ok(out)
}

impl Document {
    /// The DXF parts of a curve object, or None when the object is not a curve.
    pub fn curve_dxf_parts(&self, id: Id) -> Result<Option<Vec<CurvePart>>> {
        if !matches!(self.display(id)?, crate::display::DisplayGeometry::Curve(_)) {
            return Ok(None);
        }
        parse(&ffi::curve_dxf(&self.geometry_archive(id)?)?).map(Some)
    }
}

const DXF_APPROX_UNREAD: &str = "not written: DXF approximation reads a 3-D NURBS curve, arc or line that evaluates, and this curve is not one";
const DXF_APPROX_NOT_FINITE: &str =
    "not written: DXF approximation refused a curve whose points or chords are not finite";

/// One DXF entity before planning (export_commands._dxf_entities' dicts).
#[derive(Clone, Debug, PartialEq)]
pub enum Entity {
    Line([f64; 3], [f64; 3]),
    Circle([f64; 3], f64),
    /// centre, radius, start and end degrees.
    Arc([f64; 3], f64, f64, f64),
    Polyline(Vec<[f64; 3]>, bool),
}

/// Python `x % 360.0`.
fn py_mod360(x: f64) -> f64 {
    let r = x % 360.0;
    if r == 0.0 {
        0.0
    } else if r < 0.0 {
        r + 360.0
    } else {
        r
    }
}

fn approx(record: &[u8], tol: f64, t0: f64, t1: f64) -> std::result::Result<Vec<[f64; 3]>, String> {
    use narwhal_pure_core::dxf_approx::narwhal_pure_core_dxf_approx_points as f;
    let mut cap = 4096usize;
    for _ in 0..2 {
        let mut out = vec![0.0f64; 3 * cap];
        let mut count = 0usize;
        // SAFETY: `record` and `out` are live for the call; `out` holds 3 * cap doubles.
        let code = unsafe {
            f(
                record.as_ptr(),
                record.len(),
                tol,
                t0,
                t1,
                out.as_mut_ptr(),
                cap,
                &mut count,
            )
        };
        match code {
            0 => {
                return Ok(out[..3 * count]
                    .chunks(3)
                    .map(|c| [c[0], c[1], c[2]])
                    .collect())
            }
            1 => return Err(DXF_APPROX_UNREAD.into()),
            2 => return Err(DXF_APPROX_NOT_FINITE.into()),
            4 if count > cap => cap = count,
            c => return Err(format!("DXF approximation protocol status {c}")),
        }
    }
    Err("DXF approximation room protocol".into())
}

/// `(entities, exact)` for one curve's parts (export_commands._dxf_entities, k = 1), or the
/// refusal message of a segment the approximation refuses.
pub fn entities(parts: &[CurvePart], tol: f64) -> std::result::Result<(Vec<Entity>, bool), String> {
    let mut out = Vec::new();
    let mut exact = true;
    for part in parts {
        match part {
            CurvePart::Line(a, b) => out.push(Entity::Line(*a, *b)),
            CurvePart::Polyline { closed, points } => {
                let mut pts = points.clone();
                if *closed && pts.len() > 2 {
                    pts.pop();
                }
                out.push(Entity::Polyline(pts, *closed));
            }
            CurvePart::Arc {
                circle,
                origin,
                z,
                radius,
                start,
                end,
            } if (z[2].abs() - 1.0).abs() < 1e-12 => {
                if *circle {
                    out.push(Entity::Circle(*origin, *radius));
                } else {
                    let mut a0 = (start[1] - origin[1])
                        .atan2(start[0] - origin[0])
                        .to_degrees();
                    let mut a1 = (end[1] - origin[1]).atan2(end[0] - origin[0]).to_degrees();
                    if z[2] < 0.0 {
                        std::mem::swap(&mut a0, &mut a1); // clockwise from +Z: DXF runs CCW
                    }
                    out.push(Entity::Arc(*origin, *radius, py_mod360(a0), py_mod360(a1)));
                }
            }
            CurvePart::Arc { .. } => return Err(
                "an arc out of the World XY plane reached the DXF approximation without its record"
                    .into(),
            ),
            CurvePart::Other {
                closed,
                domain,
                record,
            } => {
                let mut pts = approx(record, tol, domain[0], domain[1])?;
                if *closed && pts.len() > 2 {
                    pts.pop();
                }
                out.push(Entity::Polyline(pts, *closed));
                exact = false;
            }
        }
    }
    Ok((out, exact))
}

/// What the DXF export plan (pure_core dxf_export_plan) decided.
struct Plan {
    exportable: bool,
    coord_scale: f64,
    /// (name, packed colour), in plan order.
    layers: Vec<(String, i64)>,
    /// (layer, true colour) per written item, in item order.
    items: Vec<(String, i64)>,
    message: String,
}

/// One object for the plan: (uuid, kind, exact, entity count, name, layer, layer rgb,
/// display rgb 0..1, reason).
type PlanItem = (
    [u8; 16],
    u32,
    bool,
    u64,
    String,
    String,
    [u8; 3],
    [f64; 3],
    String,
);

fn plan(items: &[PlanItem], unit: &str, tol: f64, path: &str) -> Result<Plan> {
    use narwhal_pure_core::dxf_export_plan as p;
    let ptr = |s: &str| {
        if s.is_empty() {
            std::ptr::null()
        } else {
            s.as_ptr()
        }
    };
    let rows: Vec<p::DxfExportItemV1> = items
        .iter()
        .map(
            |(uuid, kind, exact, n, name, layer, lrgb, rgb, why)| p::DxfExportItemV1 {
                abi_version: p::ABI_VERSION,
                record_size: std::mem::size_of::<p::DxfExportItemV1>() as u32,
                uuid: *uuid,
                kind: *kind,
                exact: u32::from(*exact),
                entity_count: *n,
                name: ptr(name),
                name_len: name.len() as u64,
                layer: ptr(layer),
                layer_len: layer.len() as u64,
                layer_rgb: [lrgb[0], lrgb[1], lrgb[2], 0],
                reserved: 0,
                display_rgb: *rgb,
                reason: ptr(why),
                reason_len: why.len() as u64,
            },
        )
        .collect();
    let req = p::DxfExportPlanPrepareV1 {
        abi_version: p::ABI_VERSION,
        record_size: std::mem::size_of::<p::DxfExportPlanPrepareV1>() as u32,
        items: if rows.is_empty() {
            std::ptr::null()
        } else {
            rows.as_ptr()
        },
        item_count: rows.len() as u64,
        items_byte_len: (rows.len() * std::mem::size_of::<p::DxfExportItemV1>()) as u64,
        unit: ptr(unit),
        unit_len: unit.len() as u64,
        unit_mode: 1,
        reserved: [0; 7],
        tolerance: tol,
        path: ptr(path),
        path_len: path.len() as u64,
    };
    let mut token = 0u64;
    // SAFETY: every pointer in `req` and `rows` borrows a live string or vector.
    let rc = unsafe { p::narwhal_dxf_export_plan_prepare_v1(&req, &mut token) };
    match rc {
        p::INVALID => return Err(Error::new("DXF export plan rejected invalid input")),
        p::LIMIT => return Err(Error::new("DXF export plan resource limit exceeded")),
        p::OK if token != 0 => {}
        rc => return Err(Error::new(format!("DXF export plan prepare failed ({rc})"))),
    }
    // SAFETY: a length query writes nothing; the second call writes `need` bytes.
    let bytes = unsafe {
        let need = p::narwhal_dxf_export_plan_read_v1(token, std::ptr::null_mut(), 0);
        let mut out = vec![0u8; need.max(0) as usize];
        let got = p::narwhal_dxf_export_plan_read_v1(token, out.as_mut_ptr(), out.len());
        p::narwhal_dxf_export_plan_release_v1(token);
        if need <= 0 || got != need {
            return Err(Error::new(format!(
                "DXF export plan read failed ({got} != {need})"
            )));
        }
        out
    };
    unpack(&bytes).ok_or_else(|| Error::new("DXF export plan payload invalid"))
}

fn unpack(v: &[u8]) -> Option<Plan> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(v.get(i..i + 4)?.try_into().ok()?));
    let u64_at = |i: usize| Some(u64::from_le_bytes(v.get(i..i + 8)?.try_into().ok()?));
    let text = |i: usize, n: usize| String::from_utf8(v.get(i..i + n)?.to_vec()).ok();
    // Header "<IIQqqddIIQIIII".
    let coord_scale = f64::from_bits(u64_at(32)?);
    let exportable = u32_at(48)? != 0;
    let (layers_n, items_n, diags_n) = (u32_at(64)?, u32_at(68)?, u32_at(72)?);
    let mut pos = 80usize;
    let mut layers = Vec::new();
    for _ in 0..layers_n {
        let size = u32_at(pos + 4)? as usize;
        let color = u32_at(pos + 16)?;
        let len = u32_at(pos + 20)? as usize;
        layers.push((text(pos + 24, len)?, i64::from(color)));
        pos += size;
    }
    let mut items = Vec::new();
    for _ in 0..items_n {
        let size = u32_at(pos + 4)? as usize;
        let true_color = u32_at(pos + 40)?;
        let len = u32_at(pos + 44)? as usize;
        items.push((text(pos + 48, len)?, i64::from(true_color)));
        pos += size;
    }
    for _ in 0..diags_n {
        pos += u32_at(pos + 4)? as usize;
    }
    if u32_at(pos + 8)? != 4 {
        return None;
    }
    let (ulen, mlen) = (u32_at(pos + 16)? as usize, u32_at(pos + 20)? as usize);
    let message = text(pos + 24 + ulen, mlen)?;
    Some(Plan {
        exportable,
        coord_scale,
        layers,
        items,
        message,
    })
}

/// The DXF bytes (pure_core's owned writer, dxf_writer.build_dxf_bytes).
fn encode(
    entities: &[(Entity, String, i64)],
    layers: &[(String, i64)],
    unit: &str,
) -> Result<Vec<u8>> {
    use narwhal_pure_core::dxf as d;
    let mut names: Vec<u8> = Vec::new();
    let mut lengths: Vec<i64> = Vec::new();
    let mut handles: std::collections::HashMap<String, i64> = Default::default();
    let mut handle = |s: &str, names: &mut Vec<u8>, lengths: &mut Vec<i64>| -> i64 {
        *handles.entry(s.to_string()).or_insert_with(|| {
            names.extend_from_slice(s.as_bytes());
            lengths.push(s.len() as i64);
            lengths.len() as i64 - 1
        })
    };
    let layer_rows: Vec<d::DxfOwnedLayer> = layers
        .iter()
        .map(|(n, c)| d::DxfOwnedLayer {
            name: handle(n, &mut names, &mut lengths),
            color: *c,
        })
        .collect();
    let mut nums = Vec::new();
    let mut rows = Vec::new();
    for (e, layer, color) in entities {
        let lid = handle(layer, &mut names, &mut lengths);
        let (kind, count, closed) = match e {
            Entity::Line(a, b) => {
                nums.extend_from_slice(a);
                nums.extend_from_slice(b);
                (0, 0, 0)
            }
            Entity::Circle(c, r) => {
                nums.extend_from_slice(c);
                nums.push(*r);
                (1, 0, 0)
            }
            Entity::Arc(c, r, a0, a1) => {
                nums.extend_from_slice(c);
                nums.extend_from_slice(&[*r, *a0, *a1]);
                (2, 0, 0)
            }
            Entity::Polyline(pts, closed) => {
                pts.iter().for_each(|p| nums.extend_from_slice(p));
                (3, pts.len() as i64, i64::from(*closed))
            }
        };
        rows.push(d::DxfOwnedEntity {
            kind,
            name: lid,
            color: *color,
            points: count,
            closed,
            true_color: 1,
            label: lid,
        });
    }
    let input = d::DxfOwnedInput {
        version: 2,
        names: names.as_ptr(),
        names_len: names.len(),
        lengths: lengths.as_ptr(),
        names_count: lengths.len(),
        layers: layer_rows.as_ptr(),
        layer_count: layer_rows.len(),
        entities: rows.as_ptr(),
        entity_count: rows.len(),
        nums: nums.as_ptr(),
        nums_len: nums.len(),
        unit: unit.as_ptr(),
        unit_len: unit.len(),
        unit_mode: 1,
    };
    let mut diag = [0i64; 3];
    let mut size = 0usize;
    // SAFETY: `input` borrows live vectors; diag holds 3 values.
    let rc =
        unsafe { d::narwhal_pure_core_dxf_owned_capacity(&input, &mut size, diag.as_mut_ptr()) };
    if rc != 0 || size == 0 {
        return Err(Error::new(format!("DXF writer failed ({rc}, {diag:?})")));
    }
    let mut out = vec![0u8; size];
    let (mut written, mut encoding) = (-1i64, -1i64);
    // SAFETY: as above; `out` holds `size` bytes.
    let rc = unsafe {
        d::narwhal_pure_core_dxf_owned_encode(
            &input,
            out.as_mut_ptr(),
            out.len(),
            &mut written,
            &mut encoding,
            diag.as_mut_ptr(),
        )
    };
    if rc != 0 || written <= 0 || written as usize > out.len() || encoding != 0 {
        return Err(Error::new(format!("DXF writer failed ({rc}, {diag:?})")));
    }
    out.truncate(written as usize);
    Ok(out)
}

impl Document {
    /// Export `ids` to DXF (export_commands._export_dxf): curves as exact LINE / POLYLINE /
    /// CIRCLE / ARC, any other curve as a POLYLINE within `tolerance` (None: the document's
    /// absolute tolerance); other objects are skipped and a refused approximation is named.
    /// Returns the plan's message (the app's), or the plan's refusal as the error.
    pub fn export_dxf(
        &self,
        ids: &[Id],
        path: &std::path::Path,
        tolerance: Option<f64>,
    ) -> Result<String> {
        let unit = crate::io::unit_name(self.units().0);
        let tol = tolerance.unwrap_or(self.units().1);
        let mut items: Vec<PlanItem> = Vec::new();
        let mut groups = Vec::new();
        for &id in ids {
            let o = self
                .object(id)
                .ok_or_else(|| Error::new("no such object"))?;
            let name = if o.attributes.name.is_empty() {
                "object"
            } else {
                &o.attributes.name
            };
            let skipped = |kind, why: String| {
                (
                    id.0,
                    kind,
                    false,
                    0,
                    name.to_string(),
                    String::new(),
                    [0; 3],
                    [0.0; 3],
                    why,
                )
            };
            let Some(parts) = self.curve_dxf_parts(id)? else {
                items.push(skipped(
                    narwhal_pure_core::dxf_export_plan::ITEM_SKIPPED,
                    String::new(),
                ));
                continue;
            };
            let (es, exact) = match entities(&parts, tol) {
                Ok(v) => v,
                Err(why) => {
                    items.push(skipped(
                        narwhal_pure_core::dxf_export_plan::ITEM_REFUSED,
                        why,
                    ));
                    continue;
                }
            };
            let (layer, lrgb) = match self.layer(o.attributes.layer) {
                Some(l) => (
                    if l.name.is_empty() {
                        "0".to_string()
                    } else {
                        l.name.clone()
                    },
                    [l.color[0], l.color[1], l.color[2]],
                ),
                None => ("0".to_string(), [0; 3]),
            };
            let c = self.object_color(id, None)?;
            let rgb = [c[0], c[1], c[2]].map(|v| f64::from(v) / 255.0);
            items.push((
                id.0,
                narwhal_pure_core::dxf_export_plan::ITEM_WRITTEN,
                exact,
                es.len() as u64,
                name.to_string(),
                layer,
                lrgb,
                rgb,
                String::new(),
            ));
            groups.push(es);
        }
        let plan = plan(&items, unit, tol, &path.display().to_string())?;
        if !plan.exportable {
            return Err(Error::new(plan.message));
        }
        let k = plan.coord_scale;
        let s = |p: &[f64; 3]| p.map(|v| if k != 1.0 { v * k } else { v });
        let mut out = Vec::new();
        for (es, (layer, color)) in groups.into_iter().zip(&plan.items) {
            for e in es {
                let e = match e {
                    Entity::Line(a, b) => Entity::Line(s(&a), s(&b)),
                    Entity::Circle(c, r) => Entity::Circle(s(&c), if k != 1.0 { r * k } else { r }),
                    Entity::Arc(c, r, a0, a1) => {
                        Entity::Arc(s(&c), if k != 1.0 { r * k } else { r }, a0, a1)
                    }
                    Entity::Polyline(p, c) => Entity::Polyline(p.iter().map(s).collect(), c),
                };
                out.push((e, layer.clone(), *color));
            }
        }
        let bytes = encode(&out, &plan.layers, unit)?;
        let tmp = path.with_file_name(format!(
            "{}.saving-{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("export.dxf"),
            std::process::id()
        ));
        std::fs::write(&tmp, &bytes)
            .and_then(|()| std::fs::rename(&tmp, path))
            .map_err(|e| Error::new(format!("could not export {}: {e}", path.display())))?;
        Ok(plan.message)
    }
}

impl Document {
    /// Exact native-host DXF route (R2018 Natural). No curve approximation or mesh
    /// fallback is permitted; the older `export_dxf` remains the explicit app-parity API.
    pub fn export_dxf_exact(&self, ids: &[Id], path: &std::path::Path) -> Result<String> {
        use narwhal_pure_core::dxf_export as d;
        let mut scheme = d::ExportScheme::R2018Natural.options();
        scheme.unit = d::ExportUnit::parse(crate::io::unit_name(self.units().0))
            .ok_or_else(|| Error::new("DXF exact export: unsupported document units"))?;
        scheme.curves_only = true;
        let mut layers = std::collections::BTreeMap::new();
        let mut objects = Vec::new();
        for &id in ids {
            let object = self
                .object(id)
                .ok_or_else(|| Error::new("no such object"))?;
            let parts = self.curve_dxf_parts(id)?.ok_or_else(|| {
                Error::new(format!(
                    "DXF exact export: object {} is not a curve",
                    id.to_uuid_string()
                ))
            })?;
            let mut segments = Vec::new();
            for part in parts {
                let curve = match part {
                    CurvePart::Line(start, end) => d::DxfCurve::Line { start, end },
                    CurvePart::Polyline { closed, mut points } => {
                        if closed && points.len() > 2 {
                            points.pop();
                        }
                        d::DxfCurve::Polyline { points, closed }
                    }
                    CurvePart::Arc {
                        circle,
                        origin,
                        z,
                        radius,
                        start,
                        end,
                    } => {
                        if circle {
                            d::DxfCurve::Circle {
                                center: origin,
                                normal: z,
                                radius,
                            }
                        } else {
                            d::DxfCurve::Arc {
                                center: origin,
                                normal: z,
                                radius,
                                start_deg: arc_angle_deg(origin, z, start),
                                end_deg: arc_angle_deg(origin, z, end),
                            }
                        }
                    }
                    CurvePart::Other { record, closed, .. } => {
                        let crate::display::DisplayGeometry::Curve(c) =
                            crate::display::decode(&record)?
                        else {
                            return Err(Error::new("DXF exact export: unsupported curve archive"));
                        };
                        let mut knots = c.knots.clone();
                        let first = *knots
                            .first()
                            .ok_or_else(|| Error::new("DXF exact export: empty knot vector"))?;
                        let last = *knots
                            .last()
                            .ok_or_else(|| Error::new("DXF exact export: empty knot vector"))?;
                        knots.insert(0, first);
                        knots.push(last);
                        let mut control_points = Vec::new();
                        let mut weights = Vec::new();
                        for cv in c.cvs.chunks_exact(4) {
                            let w = cv[3];
                            if !w.is_finite() || w <= 0.0 {
                                return Err(Error::new(
                                    "DXF exact export: unsupported nonpositive NURBS weight",
                                ));
                            }
                            control_points.push([cv[0] / w, cv[1] / w, cv[2] / w]);
                            weights.push(w);
                        }
                        d::DxfCurve::Spline(d::DxfSpline {
                            degree: c.order - 1,
                            knots,
                            control_points,
                            weights,
                            closed,
                        })
                    }
                };
                segments.push(curve);
            }
            let layer = self
                .layer(object.attributes.layer)
                .ok_or_else(|| Error::new("DXF exact export: missing layer"))?;
            let color = d::LayerColor::Rgb([layer.color[0], layer.color[1], layer.color[2]]);
            layers.insert(layer.name.clone(), color);
            let rgb = self.object_color(id, None)?;
            objects.push(d::DxfExportObject {
                layer: layer.name.clone(),
                color: Some(d::LayerColor::Rgb([rgb[0], rgb[1], rgb[2]])),
                geometry: d::DxfGeometry::Curve(d::DxfCurve::PolyCurve { segments }),
            });
        }
        if objects.is_empty() {
            return Err(Error::new("DXF exact export: no curves selected"));
        }
        let report = d::export_dxf(&d::DxfExportInput {
            layers: layers
                .into_iter()
                .map(|(name, color)| d::DxfLayer { name, color })
                .collect(),
            objects,
            scheme,
        })
        .map_err(|e| Error::new(format!("DXF exact export: {}", e.message())))?;
        if report.approximated_count != 0 {
            return Err(Error::new(
                "DXF exact export: unsupported curve would require approximation",
            ));
        }
        let tmp = path.with_file_name(format!(
            "{}.saving-{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("export.dxf"),
            std::process::id()
        ));
        std::fs::write(&tmp, &report.dxf_bytes)
            .and_then(|()| std::fs::rename(&tmp, path))
            .map_err(|e| Error::new(format!("could not export {}: {e}", path.display())))?;
        Ok(format!(
            "Exported {} exact DXF entities to {} (R2018, {}).",
            report.entity_count,
            path.display(),
            crate::io::unit_name(self.units().0)
        ))
    }
}

/// The angle of `p` about `origin` in the frame `pure_core::dxf_export` reads arc
/// angles in: World XY for a normal parallel to +/-Z, otherwise the arc plane's own
/// axes (the same `up x z` construction as its `plane_axes`).
fn arc_angle_deg(origin: [f64; 3], z: [f64; 3], p: [f64; 3]) -> f64 {
    let d = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
    let n = (z[0] * z[0] + z[1] * z[1] + z[2] * z[2]).sqrt();
    if n == 0.0 || (z[0] == 0.0 && z[1] == 0.0) {
        return d[1].atan2(d[0]).to_degrees();
    }
    let z = [z[0] / n, z[1] / n, z[2] / n];
    let up = if z[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let x = cross(up, z);
    let xl = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
    let x = [x[0] / xl, x[1] / xl, x[2] / xl];
    let y = cross(z, x);
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    dot(d, y).atan2(dot(d, x)).to_degrees()
}

#[cfg(test)]
mod arc_angle_tests {
    /// A tilted arc's angles are measured in its own plane, not World XY: a point on
    /// the plane's x axis is 0 degrees and one on its y axis is 90 degrees.
    #[test]
    fn tilted_arc_angles_use_the_arc_plane_frame() {
        let z = [1.0, 0.0, 0.0]; // plane YZ: up=(0,0,1), x = up x z = (0,1,0), y = z x x = (0,0,1)
        assert!((super::arc_angle_deg([0.0; 3], z, [0.0, 2.0, 0.0]) - 0.0).abs() < 1e-12);
        assert!((super::arc_angle_deg([0.0; 3], z, [0.0, 0.0, 2.0]) - 90.0).abs() < 1e-12);
        // World XY for a horizontal normal, either sign.
        assert!(
            (super::arc_angle_deg([0.0; 3], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]) - 90.0).abs()
                < 1e-12
        );
    }
}
