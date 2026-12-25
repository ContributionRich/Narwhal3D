// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal_inspect` on the native host (MEASURED narwhal3d/ai_modeling.py `inspect_object`
//! and `inspect_geometry`): an object's attributes and its exact geometry facts. A curve
//! reports its openNURBS form and, when closed and planar, whether a temporary exact
//! solid extrusion of it is airtight (the probe is replayed in OCCT and discarded, never
//! published); a one-face untrimmed brep reports its surface net; a brep or extrusion is
//! measured on its exact OCCT shape (never a display mesh) and refused by name without a
//! recipe; `include_edges` lists the exact shape's edges in an 8 KiB bound.

use super::reads;
use hd::display::DisplayGeometry;
use narwhal_host_document as hd;
use serde_json::{json, Value};

/// MEASURED ai_modeling.py `inspect_geometry`: curve and surface net limits.
const DETAIL_POINTS: usize = 64;
const DETAIL_KNOTS: usize = 70;
const NET_SIDE: usize = 32;
const NET_POINTS: usize = 256;
/// MEASURED ai_modeling.py `inspect_object`: at most 256 edges, 8192 JSON bytes.
const EDGE_ROWS: usize = 256;
const EDGE_BYTES: usize = 8192;

fn homogeneous(cvs: &[f64]) -> Vec<Value> {
    cvs.chunks_exact(4)
        .map(|h| json!([h[0], h[1], h[2], h[3]]))
        .collect()
}

/// Newell normal of the control polygon (the plane of a planar closed curve). DERIVED:
/// `analysis.curve_plane`'s normal up to sign for a planar closed curve.
fn polygon_normal(cvs: &[f64]) -> Option<[f64; 3]> {
    let p: Vec<[f64; 3]> = cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let mut n = [0.0f64; 3];
    for i in 0..p.len() {
        let (a, b) = (p[i], p[(i + 1) % p.len()]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    (len > 0.0 && len.is_finite()).then(|| n.map(|v| v / len))
}

/// The temporary exact solid extrusion (`bridge.extrude_curve(..., solid=True)`) is
/// airtight in OCCT. Any failure is `false`, as the app's probe.
fn profile_usable_for_solid(c: &hd::display::NurbsCurve, tolerance: f64) -> bool {
    let Some(n) = polygon_normal(&c.cvs) else {
        return false;
    };
    let d = (tolerance * 100.0).max(1.0);
    let curve = crate::document::NurbsCurve {
        order: c.order,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
        rational: c.rational,
    };
    let recipe = json!({"kind":"extrusion","profile":crate::app::extrusion_profile(&curve),
        "dir":n.map(|v| v * d),"both":false,"solid":true});
    crate::exact::replay(&recipe.to_string())
        .ok()
        .and_then(|b| hd::Master::measure(b.into()).ok())
        .is_some_and(|m| m.summary.get("airtight") == Some(&json!(true)))
}

/// MEASURED `inspect_geometry` with `probe_profile=True`; `Err` where it raises.
fn geometry(
    doc: &hd::Document,
    id: hd::Id,
    tolerance: f64,
    surface_net: bool,
    curve_net: bool,
) -> Result<Value, &'static str> {
    let o = doc.object(id).ok_or("object_not_found")?;
    let class = o.geometry.class.as_str();
    let display = doc.display(id).map_err(|_| "invalid_geometry")?;
    let archive = doc.geometry_archive(id).map_err(|_| "invalid_geometry")?;
    let (b, _, _) = hd::geometry_facts(&archive).map_err(|_| "invalid_geometry")?;
    let mut facts = json!({"valid":true,"type":super::sections::type_name(class),
        "bounds":[[b[0],b[1],b[2]],[b[3],b[4],b[5]]],"solid":false,"airtight":false});
    if class.contains("Curve") {
        let DisplayGeometry::Curve(c) = &display else {
            return Err("invalid_geometry");
        };
        let s = reads::sample_curve(
            doc,
            &reads::Facts {
                units: String::new(),
                tolerance,
                session: Value::Null,
                fingerprint: Value::Null,
            },
            &json!({"object_id":id.to_uuid_string(),"sample_count":2,
                "from_fraction":0.0,"to_fraction":1.0}),
        )
        .map_err(|_| "invalid_geometry")?;
        facts["closed"] = s["closed"].clone();
        facts["planar"] = s["planar"].clone();
        facts["degree"] = json!(c.order - 1);
        if curve_net {
            facts["nurbs"] = if c.cv_count() <= DETAIL_POINTS && c.knots.len() <= DETAIL_KNOTS {
                json!({"available":true,"degree":c.order - 1,"closed":s["closed"],
                    "points":homogeneous(&c.cvs),"knots":c.knots,
                    "coordinates":"homogeneous_xw_yw_zw_w",
                    "knot_convention":"openNURBS_omit_two_superfluous_end_knots"})
            } else {
                json!({"available":false,"code":"curve_detail_limit",
                    "control_point_count":c.cv_count()})
            };
        }
        if s["closed"] == true && s["planar"] == true {
            facts["profile_usable_for_solid"] = json!(profile_usable_for_solid(c, tolerance));
        }
    }
    if class == "ON_Brep" {
        facts["surface_data"] =
            json!({"available":false,"code":"requires_single_untrimmed_surface"});
        // DERIVED: `IsSurface` of a one-face brep is the host's single untrimmed surface
        // snapshot; a trimmed face's net is never offered.
        let one_face = matches!(&display, DisplayGeometry::Brep { faces, .. } if faces.len() == 1);
        if one_face && doc.surface_snapshot(id).is_ok() {
            let DisplayGeometry::Brep { faces, .. } = &display else {
                unreachable!()
            };
            let s = &faces[0].surface;
            let (nu, nv) = (s.count[0], s.count[1]);
            let (du, dv) = (s.order[0] - 1, s.order[1] - 1);
            let data = json!({"count_u":nu,"count_v":nv,"degree_u":du,"degree_v":dv});
            let mut sd = data.clone();
            sd["available"] = json!(false);
            sd["code"] = json!("surface_detail_limit");
            if nu <= NET_SIDE
                && nv <= NET_SIDE
                && nu * nv <= NET_POINTS
                && (1..=7).contains(&du)
                && (1..=7).contains(&dv)
            {
                sd = data;
                sd["available"] = json!(true);
                if surface_net {
                    let pad = |k: &[f64]| {
                        let mut v = vec![k[0]];
                        v.extend_from_slice(k);
                        v.push(k[k.len() - 1]);
                        v
                    };
                    let rows: Vec<Value> = (0..nu)
                        .map(|u| Value::Array(homogeneous(&s.cvs[u * nv * 4..(u + 1) * nv * 4])))
                        .collect();
                    sd["points"] = Value::Array(rows);
                    sd["knots_u"] = json!(pad(&s.knots[0]));
                    sd["knots_v"] = json!(pad(&s.knots[1]));
                    sd["coordinates"] = json!("homogeneous_xw_yw_zw_w");
                    sd["knot_convention"] = json!("full_including_two_superfluous_end_knots");
                }
            }
            facts["surface_data"] = sd;
        }
    }
    if class == "ON_Brep" || class == "ON_Extrusion" {
        let recipe: Option<Value> = o
            .geometry
            .recipe()
            .and_then(|r| serde_json::from_str(r).ok());
        // DERIVED (host_document audit, the native `kernel.honesty_problem`).
        let declared = o.geometry.user_string(hd::REPRESENTATION_KEY);
        let honest = o.master.is_some() == (declared == Some(hd::ANALYTIC_MASTER));
        let (Some(recipe), true) = (recipe, honest) else {
            return Err("exact_geometry_required");
        };
        let shape = doc
            .exact_shape_of(id)
            .map_err(|_| "exact_geometry_required")?;
        let m = hd::Master::measure(shape).map_err(|_| "exact_geometry_required")?;
        let airtight = m.summary.get("airtight").cloned().unwrap_or(json!(false));
        let bounds = m.summary.get("bounds").and_then(Value::as_array).cloned();
        if let Some(b) = bounds.filter(|b| b.len() == 6) {
            facts["bounds"] = json!([[b[0], b[1], b[2]], [b[3], b[4], b[5]]]);
        }
        facts["airtight"] = airtight.clone();
        facts["solid"] = airtight;
        // DERIVED: the master summary measures a volume only for an airtight shape.
        facts["volume"] = m.summary.get("volume").cloned().unwrap_or(Value::Null);
        facts["face_types"] = m.summary.get("face_types").cloned().unwrap_or(json!({}));
        facts["recipe_kind"] = recipe["kind"].clone();
        if matches!(recipe["kind"].as_str(), Some("fillet" | "chamfer")) {
            if let Some(e) = recipe["edges"].as_array() {
                facts["bevel_edges"] = Value::Array(
                    e.iter()
                        .filter_map(Value::as_i64)
                        .map(Value::from)
                        .collect(),
                );
            }
        }
    }
    Ok(facts)
}

/// Every unique edge of the exact shape (geometry_core `edge_curves_v1`) as its JSON rows.
#[cfg(feature = "exact")]
fn edge_records(shape: &[u8]) -> Option<Vec<Value>> {
    extern "C" {
        fn narwhal_geometry_core_edge_curves_v1(
            data: *const u8,
            length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }
    let call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_edge_curves_v1(shape.as_ptr(), shape.len(), out, cap)
    };
    let n = call(std::ptr::null_mut(), 0);
    if n < 0 {
        return None;
    }
    let mut out = vec![0u8; n as usize];
    if n > 0 && call(out.as_mut_ptr(), out.len()) != n {
        return None;
    }
    serde_json::from_slice(&out).ok()
}
#[cfg(not(feature = "exact"))]
fn edge_records(_: &[u8]) -> Option<Vec<Value>> {
    None
}

/// MEASURED ai_modeling.py `inspect_object` (`surface_net`, `include_edges`, `curve_detail`
/// as there). `revision` is the object's document revision witness when the host has one.
/// `Err` where the app's inspection raises (the caller answers
/// `exact_measurement_unavailable`).
pub(super) fn inspect_object(
    doc: &hd::Document,
    oid: &str,
    surface_net: bool,
    include_edges: bool,
    curve_detail: bool,
    revision: Option<Value>,
) -> Result<Value, &'static str> {
    let Some(id) = hd::Id::parse_uuid(oid).filter(|id| doc.object(*id).is_some()) else {
        return Ok(json!({"object_id":oid,"code":"object_not_found","available":false}));
    };
    let o = doc.object(id).ok_or("object_not_found")?;
    let a = &o.attributes;
    let mut info = json!({"object_id":oid,"name":a.name,
        "attributes":{"layer_id":a.layer.to_uuid_string(),"color":a.color,
            "color_source": if a.color_source == 1 { "ObjectColorSource.ColorFromObject" }
                else { "ObjectColorSource.ColorFromLayer" },
            "visible":a.visible}});
    let facts = geometry(doc, id, doc.units().1, surface_net, curve_detail)?;
    for (k, v) in facts.as_object().into_iter().flatten() {
        info[k] = v.clone();
    }
    if !include_edges {
        return Ok(info);
    }
    if let Some(rev) = &revision {
        info["revision_token"] = rev.clone();
    }
    let class = o.geometry.class.as_str();
    if (class == "ON_Brep" || class == "ON_Extrusion") && info["valid"] == true {
        if let Some(raw) = doc.exact_shape_of(id).ok().and_then(|s| edge_records(&s)) {
            let mut bounded = Vec::new();
            let mut used = 2usize;
            for e in raw.iter().take(EDGE_ROWS) {
                let poles = e["poles"].as_array().cloned().unwrap_or_default();
                let endpoints = match (poles.first(), poles.last()) {
                    (Some(f), Some(l)) => json!([f, l]),
                    _ => json!([]),
                };
                let mut row = json!({"edge_index":e["index"].as_i64().unwrap_or(0),
                    "endpoints":endpoints,"degree":e["degree"].as_i64().unwrap_or(1),
                    "closed":poles.len() >= 2 && poles.first() == poles.last()});
                if let Some(rev) = &revision {
                    row["source_revision"] = rev.clone();
                }
                let cost = row.to_string().len() + usize::from(!bounded.is_empty());
                if used + cost > EDGE_BYTES {
                    break;
                }
                bounded.push(row);
                used += cost;
            }
            info["edge_count"] = json!(raw.len());
            info["edges_truncated"] = json!(bounded.len() < raw.len());
            info["edges"] = Value::Array(bounded);
        }
    }
    Ok(info)
}
