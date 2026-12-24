// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal_loft_input_report` on the native host (MEASURED narwhal3d/ai_modeling.py
//! `loft_input_report`): per section, the exact curve facts the Blender host gathers
//! (`inspect_object` + `sample_curve` over the openNURBS curve), pinned to the document
//! before and after; the workflow session builds the report. Never reorders, reverses or
//! lofts anything.

use super::reads::{self, Facts};
use super::rpc;
use hd::display::DisplayGeometry;
use narwhal_host_document as hd;
use serde_json::{json, Value};

/// MEASURED ai_modeling.py `inspect_geometry`: a curve's NURBS detail is offered only up
/// to 64 control points and 70 (openNURBS) knots; otherwise `curve_detail_limit`.
const DETAIL_POINTS: usize = 64;
const DETAIL_KNOTS: usize = 70;

/// rhino3dm's Python class name (`type(geom).__name__`) for an openNURBS class.
pub(super) fn type_name(class: &str) -> String {
    match class {
        "ON_InstanceRef" => "InstanceReference".into(),
        c => c.strip_prefix("ON_").unwrap_or(c).to_string(),
    }
}

/// One section's observation, exactly the fields the Blender host sends.
fn observe(doc: &hd::Document, f: &Facts, oid: &str, count: usize) -> Result<Value, String> {
    let Some(id) = hd::Id::parse_uuid(oid).filter(|id| doc.object(*id).is_some()) else {
        return Ok(json!({"object_id":oid,"found":false}));
    };
    let class = doc
        .object(id)
        .map(|o| o.geometry.class.clone())
        .unwrap_or_default();
    let display = doc.display(id);
    let valid = display.is_ok();
    let is_curve = class.contains("Curve") && valid;
    if !is_curve {
        return Ok(
            json!({"object_id":oid,"found":true,"proxy_only":class == "ON_Mesh",
            "geometry_type":type_name(&class),"is_curve":false,"valid":valid}),
        );
    }
    let detail = match &display {
        Ok(DisplayGeometry::Curve(c)) => {
            c.cv_count() <= DETAIL_POINTS && c.knots.len() <= DETAIL_KNOTS
        }
        _ => false,
    };
    let s = reads::sample_curve(
        doc,
        f,
        &json!({"object_id":oid,"sample_count":count,"from_fraction":0.0,"to_fraction":1.0}),
    )?;
    let samples: Vec<Value> = s["samples"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| json!({"fraction":r[0],"point":r[1],"tangent":r[2]}))
        .collect();
    Ok(json!({"object_id":oid,"found":true,"proxy_only":false,
        "geometry_type":type_name(&class),"is_curve":true,"valid":true,
        "closed":s["closed"],"planar":s["planar"],"degree":s["degree"],
        "control_point_count":s["control_point_count"],
        "detail_unavailable":!detail,
        "detail_unavailable_reason":if detail { Value::Null } else { json!("curve_detail_limit") },
        "samples":samples}))
}

/// The report, or the code the Blender host answers when any step fails.
pub(super) fn loft_input_report(
    handle: u64,
    doc: &hd::Document,
    before: &Value,
    after: impl Fn() -> Value,
    args: &Value,
) -> Result<Value, String> {
    let f = Facts::of(before, doc);
    let sections: Vec<String> = args["sections"]
        .as_array()
        .ok_or("invalid_loft_input_report_arguments")?
        .iter()
        .map(|s| s.as_str().unwrap_or("").to_string())
        .collect();
    // MEASURED ai_modeling.py: `sample_count=16` when the call omits it.
    let count = args["sample_count"].as_u64().unwrap_or(16) as usize;
    let observations = sections
        .iter()
        .map(|oid| observe(doc, &f, oid, count))
        .collect::<Result<Vec<_>, _>>()?;
    rpc(
        handle,
        &json!({"op":"loft_input_report","sections":sections,"sample_count":count,
            "before":before,"after":after(),"observations":observations}),
    )
}
