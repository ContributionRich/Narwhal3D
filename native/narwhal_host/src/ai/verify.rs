// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal_verify`'s fresh measurement on the native host (MEASURED
//! narwhal3d/automation_tools.py `measure_current_geometry`): only the exact OCCT shape of
//! an honestly tagged brep/extrusion, or an openNURBS curve's exact arc length, is
//! authoritative; a mesh, an untagged or mesh-derived brep, or invalid geometry reports
//! `authoritative_exact_geometry: false`. Every measurement carries the object's revision
//! witness, re-read after measuring: a change in between makes it non-authoritative.

use hd::display::DisplayGeometry;
use narwhal_host_document as hd;
use serde_json::{json, Value};

/// The measurement, or None where the app sends none (no witness, no such object).
pub(super) fn measure_current_geometry(
    doc: &hd::Document,
    oid: &str,
    units: &str,
    witness: impl Fn(&str) -> Option<String>,
) -> Option<Value> {
    let id = hd::Id::parse_uuid(oid)?;
    let wanted = oid.to_ascii_lowercase();
    let tolerance = doc.units().1;
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return None;
    }
    let token = witness(&wanted)?;
    let o = doc.object(id)?;
    let base = json!({"object_id":wanted,"revision_token":token,"units":units,
        "document_tolerance":tolerance});
    let non_authoritative = || {
        let mut v = base.clone();
        v["authoritative_exact_geometry"] = json!(false);
        v["source"] = json!("document_geometry");
        Some(v)
    };
    let Ok(display) = doc.display(id) else {
        return non_authoritative();
    };
    let class = o.geometry.class.as_str();
    let fresh = |mut v: Value| {
        if witness(&wanted).as_deref() != Some(token.as_str()) {
            return non_authoritative();
        }
        v["authoritative_exact_geometry"] = json!(true);
        Some(v)
    };
    if class == "ON_Mesh" {
        return non_authoritative();
    }
    if class == "ON_Brep" || class == "ON_Extrusion" {
        // MEASURED: an honesty problem, or a MESH_DERIVED / UNKNOWN (untagged)
        // declaration, is not authoritative.
        let declared = o.geometry.user_string(hd::REPRESENTATION_KEY);
        let honest = o.master.is_some() == (declared == Some(hd::ANALYTIC_MASTER));
        if !honest || declared.is_none() || declared == Some(hd::MESH_DERIVED) {
            return non_authoritative();
        }
        let from_master = declared == Some(hd::ANALYTIC_MASTER);
        if !from_master && o.master.is_none() && o.geometry.recipe().is_none() {
            return non_authoritative();
        }
        let Ok(shape) = doc.exact_shape_of(id) else {
            return None;
        };
        let m = hd::Master::measure(shape).ok()?;
        let s = &m.summary;
        let airtight = s.get("airtight") == Some(&json!(true));
        // DERIVED: one solid is the airtight shape (the app's fallback without
        // `solid_count`); a shape not from a master must also be an openNURBS solid.
        let brep_solid = hd::geometry_facts(&doc.geometry_archive(id).ok()?)
            .map(|f| f.2)
            .unwrap_or(false);
        let solid = if from_master {
            airtight
        } else {
            brep_solid && airtight
        };
        let b = s.get("bounds").and_then(Value::as_array)?;
        if b.len() != 6 {
            return None;
        }
        let mut v = base.clone();
        v["source"] = json!("occt_master");
        v["solid"] = json!(solid);
        v["airtight"] = json!(airtight);
        v["face_types"] = s.get("face_types").cloned().unwrap_or(json!({}));
        if let Some(vol) = s.get("volume").filter(|x| x.is_number()) {
            v["volume"] = vol.clone();
        }
        v["bounds"] = json!([[b[0], b[1], b[2]], [b[3], b[4], b[5]]]);
        return fresh(v);
    }
    if class.contains("Curve") {
        let DisplayGeometry::Curve(c) = &display else {
            return non_authoritative();
        };
        let (bb, _, _) = hd::geometry_facts(&doc.geometry_archive(id).ok()?).ok()?;
        let length =
            narwhal_pure_core::arclength::nurbs_curve_length(c.order, &c.knots, &c.cvs, c.rational)
                .ok()?;
        let mut v = base.clone();
        v["source"] = json!("document_geometry");
        v["bounds"] = json!([[bb[0], bb[1], bb[2]], [bb[3], bb[4], bb[5]]]);
        v["curve_length"] = json!(length);
        return fresh(v);
    }
    non_authoritative()
}
