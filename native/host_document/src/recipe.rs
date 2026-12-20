// SPDX-License-Identifier: GPL-3.0-or-later
//! Recipe JSON (the `Narwhal3D:Recipe` geometry user string) as narwhal3d/kernel writes it:
//! `json.dumps(recipe, sort_keys=True)`. A move composes `xform = matrix @ recipe.xform`
//! (bridge.transform_geometry); a `native_master_ref` names exact bytes by SHA-256 and is
//! embedded (`native_master` + base64 data) when the bytes will not travel with the file.
use crate::{Error, Result};
use base64::Engine;
use serde_json::{Map, Value};

pub const REF_KIND: &str = "native_master_ref";
const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// Python `json.dumps(value, sort_keys=True)` layout: ", " and ": " separators, sorted keys
/// (serde_json's map is ordered). Numbers use serde_json's shortest round-trip form.
pub fn dumps(value: &Value) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn write(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write(v, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push_str(": ");
                write(v, out);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn parse(raw: &str) -> Result<Map<String, Value>> {
    match serde_json::from_str(raw) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(Error::new("the recipe is not a JSON object")),
    }
}

pub(crate) fn mat_mul(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    let mut out = [0.0; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[4 * r + c] = (0..4).map(|k| a[4 * r + k] * b[4 * k + c]).sum();
        }
    }
    out
}

/// The recipe with `xform = matrix @ (recipe.xform or identity)`.
pub fn compose_xform(raw: &str, matrix: &[f64; 16]) -> Result<String> {
    let mut recipe = parse(raw)?;
    let before = match recipe.get("xform") {
        None | Some(Value::Null) => IDENTITY,
        Some(Value::Array(v)) if v.len() == 16 => {
            let mut m = [0.0; 16];
            for (slot, x) in m.iter_mut().zip(v) {
                *slot = x
                    .as_f64()
                    .ok_or_else(|| Error::new("the recipe's xform is not numeric"))?;
            }
            m
        }
        Some(_) => return Err(Error::new("the recipe's xform is not 16 numbers")),
    };
    let after = mat_mul(matrix, &before);
    recipe.insert(
        "xform".into(),
        Value::Array(after.iter().map(|v| Value::from(*v)).collect()),
    );
    Ok(dumps(&Value::Object(recipe)))
}

/// The SHA-256 hex of a top-level `native_master_ref` recipe.
pub fn ref_sha(raw: &str) -> Option<String> {
    if !raw.contains(REF_KIND) {
        return None;
    }
    let recipe = parse(raw).ok()?;
    if recipe.get("kind").and_then(Value::as_str) != Some(REF_KIND) {
        return None;
    }
    recipe
        .get("sha256")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// occt_backend.native_master_recipe: exact BinTools bytes as a top-level `native_master`
/// recipe, so a master with no construction recipe travels in a plain `.3dm`.
pub fn snapshot(bytes: &[u8]) -> String {
    let mut recipe = Map::new();
    recipe.insert("kind".into(), Value::from("native_master"));
    recipe.insert("encoding".into(), Value::from("OCCT BinTools"));
    recipe.insert(
        "data".into(),
        Value::from(base64::engine::general_purpose::STANDARD.encode(bytes)),
    );
    dumps(&Value::Object(recipe))
}

/// The exact bytes of a top-level `native_master` recipe that is only a snapshot (no
/// transform or other key), decoded as stored; `None` for anything else.
pub fn snapshot_bytes(raw: &str) -> Option<Vec<u8>> {
    if !raw.contains("native_master") {
        return None;
    }
    let recipe = parse(raw).ok()?;
    if recipe.get("kind").and_then(Value::as_str) != Some("native_master")
        || recipe
            .get("encoding")
            .and_then(Value::as_str)
            .unwrap_or("OCCT BinTools")
            != "OCCT BinTools"
        || recipe
            .keys()
            .any(|k| !matches!(k.as_str(), "kind" | "encoding" | "data" | "wrapper_type"))
    {
        return None;
    }
    let data = base64::engine::general_purpose::STANDARD
        .decode(recipe.get("data")?.as_str()?)
        .ok()?;
    (!data.is_empty()).then_some(data)
}

/// kernel.compact_recipe: a top-level embedded `native_master` replaced by its verified
/// ref (`sha256` = the bytes' digest, which the caller registers).
pub fn compact(raw: &str, sha256: &str) -> Result<String> {
    let mut recipe = parse(raw)?;
    recipe.remove("data");
    recipe.insert("kind".into(), Value::from(REF_KIND));
    recipe.insert("encoding".into(), Value::from("OCCT BinTools"));
    recipe.insert("sha256".into(), Value::from(sha256));
    Ok(dumps(&Value::Object(recipe)))
}

/// kernel.expand_recipe: the ref replaced by its embedded exact bytes.
pub fn embed(raw: &str, bytes: &[u8]) -> Result<String> {
    let mut recipe = parse(raw)?;
    if recipe
        .get("encoding")
        .and_then(Value::as_str)
        .unwrap_or("OCCT BinTools")
        != "OCCT BinTools"
    {
        return Err(Error::new("native_master_ref has an unsupported encoding"));
    }
    recipe.remove("sha256");
    recipe.insert("kind".into(), Value::from("native_master"));
    recipe.insert(
        "data".into(),
        Value::from(base64::engine::general_purpose::STANDARD.encode(bytes)),
    );
    Ok(dumps(&Value::Object(recipe)))
}
