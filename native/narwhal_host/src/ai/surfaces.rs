// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal_surface_samples` on the native host (MEASURED narwhal3d/ai_modeling.py
//! `sample_surface`): the object's single untrimmed exact surface (openNURBS, never its
//! NURBS form or a mesh), the workflow session's sample plan, pure_core's exact
//! `surface_samples_v1` evaluation of the source surface record, a stale-context check,
//! and the workflow session's assembled result.

use super::reads::Facts;
use super::rpc;
use narwhal_host_document as hd;
use narwhal_pure_core::surface_offset::{
    narwhal_pure_core_surface_samples_v1, MAX_SURFACE_SAMPLES,
};
use serde_json::{json, Value};

/// pure_core's exact evaluation: 12 doubles per raw `(u, v)` pair, or a refusal.
fn evaluate(record: &[u8], raw_uvs: &[f64]) -> Result<Vec<f64>, String> {
    let pairs = raw_uvs.len() / 2;
    if raw_uvs.is_empty() || !raw_uvs.len().is_multiple_of(2) {
        return Err("invalid_surface_sample_pairs".into());
    }
    if pairs > MAX_SURFACE_SAMPLES {
        return Err("surface_sample_limit_exceeded".into());
    }
    let mut out = vec![0.0f64; 12 * pairs];
    // SAFETY: every pointer spans exactly the length passed with it; the buffers are
    // distinct allocations.
    let code = unsafe {
        narwhal_pure_core_surface_samples_v1(
            record.as_ptr(),
            record.len(),
            raw_uvs.as_ptr(),
            pairs,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    match code {
        0 => Ok(out),
        1 => Err("surface_samples_declined".into()),
        -2 => Err("surface_samples_out_of_domain_or_nonfinite".into()),
        -3 => Err("surface_samples_size_refused".into()),
        c => Err(format!("surface samples export failed with status {c}")),
    }
}

/// The result, or the reason the Blender host would answer `surface_samples_unavailable`.
pub(super) fn surface_samples(
    handle: u64,
    doc: &hd::Document,
    before: &Value,
    after: impl Fn() -> Value,
    args: &Value,
) -> Result<Value, String> {
    let f = Facts::of(before, doc);
    let oid = args["object_id"].as_str().ok_or("object_not_found")?;
    let id = hd::Id::parse_uuid(oid)
        .filter(|id| doc.object(*id).is_some())
        .ok_or("object_not_found")?;
    let snap = doc
        .surface_snapshot(id)
        .map_err(|e| e.message().to_string())?;
    let plan = rpc(
        handle,
        &json!({"op":"surface_sample_plan",
            "arguments":{"object_id":oid,"uv_pairs":args["uv_pairs"]},
            "domain_u":snap.domain_u,"domain_v":snap.domain_v}),
    )?;
    let raw_uvs: Vec<f64> = plan["raw_uvs"]
        .as_array()
        .ok_or("surface_sample_plan_missing")?
        .iter()
        .map(|x| x.as_f64().ok_or("surface_sample_plan_missing"))
        .collect::<Result<_, _>>()?;
    let raw = evaluate(&snap.archive, &raw_uvs)?;
    if after() != *before {
        return Err("surface_sample_context_stale".into());
    }
    rpc(
        handle,
        &json!({"op":"surface_samples_assemble","object_id":oid,
            "domain_u":snap.domain_u,"domain_v":snap.domain_v,
            "normalized_uvs":plan["normalized_uvs"],"raw_samples":raw,"units":f.units}),
    )
}
