//! Portable Narwhal3D document-fragment clipboard envelope codec and schema validator.
//!
//! Owns the full text envelope (`PREFIX + base64(zlib(canonical JSON))`) with streaming
//! pre-allocation decompression bounds (`io::Read::take(limit + 1)`), strict base64/zlib/UTF-8
//! checks, version gating, and complete JSON schema + layer-cycle validation.
//! Geometry/table `CommonObject` archive decode remains in the host SDK adapter.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub const FORMAT: &str = "narwhal3d-document-fragment";
pub const VERSION: u64 = 1;
pub const PREFIX: &str = "application/x-narwhal3d-document-fragment;version=1+zlib+base64,";
pub const MAX_UNCOMPRESSED_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_REQUEST_BYTES: usize = 360 * 1024 * 1024;
pub const MAX_OUTPUT_CAPACITY: usize = 512 * 1024 * 1024;

const ATTRIBUTE_FIELDS: [&str; 8] = [
    "Name",
    "LayerIndex",
    "Visible",
    "ObjectColor",
    "ColorSource",
    "Mode",
    "MaterialIndex",
    "MaterialSource",
];

const ALLOWED_ENUMS: [&str; 3] = ["ObjectColorSource", "ObjectMode", "ObjectMaterialSource"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeError {
    pub code: &'static str,
    pub message: String,
}

impl EnvelopeError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Encode {
        objects: Value,
        layers: Value,
        materials: Value,
        groups: Value,
    },
    Decode {
        text: String,
        #[serde(default)]
        max_uncompressed_bytes: Option<usize>,
    },
}

#[derive(Serialize)]
struct ErrorReply<'a> {
    status: &'static str,
    code: &'a str,
    message: &'a str,
}

#[derive(Serialize)]
struct EncodeOkReply {
    status: &'static str,
    text: String,
}

#[derive(Serialize)]
struct DecodeOkReply {
    status: &'static str,
    document: Value,
}

fn error_json(code: &str, message: &str) -> Vec<u8> {
    serde_json::to_vec(&ErrorReply {
        status: "error",
        code,
        message,
    })
    .unwrap_or_else(|_| {
        b"{\"status\":\"error\",\"code\":\"serialize_error\",\"message\":\"error\"}".to_vec()
    })
}

fn validate_attributes(record: &Value) -> Result<(), EnvelopeError> {
    let Some(obj) = record.as_object() else {
        return Err(EnvelopeError::new(
            "malformed_attributes",
            "malformed object attributes",
        ));
    };
    let Some(fields) = obj.get("fields").and_then(Value::as_object) else {
        return Err(EnvelopeError::new(
            "malformed_attributes",
            "malformed object attributes",
        ));
    };
    for name in ATTRIBUTE_FIELDS {
        let Some(value) = fields.get(name) else {
            return Err(EnvelopeError::new(
                "malformed_attributes",
                format!("object attributes omit {name}"),
            ));
        };
        if let Some(map) = value.as_object()
            && let Some(enum_name) = map.get("enum")
        {
            let Some(enum_str) = enum_name.as_str() else {
                return Err(EnvelopeError::new(
                    "malformed_attributes",
                    format!("unsupported attribute enum {enum_name}"),
                ));
            };
            if !ALLOWED_ENUMS.contains(&enum_str) {
                return Err(EnvelopeError::new(
                    "malformed_attributes",
                    format!("unsupported attribute enum '{enum_str}'"),
                ));
            }
            if !map
                .get("value")
                .is_some_and(|v| v.as_i64().is_some() || v.as_u64().is_some())
            {
                return Err(EnvelopeError::new(
                    "malformed_attributes",
                    format!("invalid {name} enum value"),
                ));
            }
        } else if name == "ObjectColor" {
            let Some(components) = value.as_array() else {
                return Err(EnvelopeError::new(
                    "malformed_attributes",
                    "invalid ObjectColor",
                ));
            };
            if components.len() != 3 && components.len() != 4 {
                return Err(EnvelopeError::new(
                    "malformed_attributes",
                    "invalid ObjectColor",
                ));
            }
            if !components
                .iter()
                .all(|c| c.as_i64().is_some() || c.as_u64().is_some())
            {
                return Err(EnvelopeError::new(
                    "malformed_attributes",
                    "invalid ObjectColor",
                ));
            }
        }
    }
    if let Some(rows_val) = obj.get("user_strings") {
        let Some(rows) = rows_val.as_array() else {
            return Err(EnvelopeError::new(
                "malformed_attributes",
                "malformed object user text",
            ));
        };
        for row in rows {
            let Some(pair) = row.as_array() else {
                return Err(EnvelopeError::new(
                    "malformed_attributes",
                    "malformed object user text row",
                ));
            };
            if pair.len() != 2 {
                return Err(EnvelopeError::new(
                    "malformed_attributes",
                    "malformed object user text row",
                ));
            }
        }
    }
    Ok(())
}

fn validate_layer_parent<'a>(
    key: &'a str,
    layers: &'a Map<String, Value>,
    visiting: &mut BTreeSet<&'a str>,
    visited: &mut BTreeSet<&'a str>,
) -> Result<(), EnvelopeError> {
    if visited.contains(key) {
        return Ok(());
    }
    if !visiting.insert(key) {
        return Err(EnvelopeError::new(
            "layer_parent_cycle",
            "clipboard layers contain a parent cycle",
        ));
    }
    if let Some(parent_key) = layers
        .get(key)
        .and_then(Value::as_object)
        .and_then(|l| l.get("parent"))
        .and_then(Value::as_str)
    {
        validate_layer_parent(parent_key, layers, visiting, visited)?;
    }
    visiting.remove(key);
    visited.insert(key);
    Ok(())
}

pub fn validate_document(value: &Value) -> Result<(), EnvelopeError> {
    let Some(doc) = value.as_object() else {
        return Err(EnvelopeError::new(
            "wrong_format",
            "clipboard document fragment has the wrong format",
        ));
    };
    if doc.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(EnvelopeError::new(
            "wrong_format",
            "clipboard document fragment has the wrong format",
        ));
    }
    let version = doc.get("version");
    if version.and_then(Value::as_u64) != Some(VERSION) {
        let shown = match version {
            Some(v) => v.to_string(),
            None => "None".to_string(),
        };
        return Err(EnvelopeError::new(
            "unsupported_version",
            format!("clipboard document fragment version {shown} is not supported"),
        ));
    }
    let (Some(layers), Some(materials), Some(groups)) = (
        doc.get("layers").and_then(Value::as_object),
        doc.get("materials").and_then(Value::as_object),
        doc.get("groups").and_then(Value::as_object),
    ) else {
        return Err(EnvelopeError::new(
            "malformed_tables",
            "malformed clipboard document tables",
        ));
    };
    let Some(objects) = doc.get("objects").and_then(Value::as_array) else {
        return Err(EnvelopeError::new(
            "empty_objects",
            "clipboard document fragment contains no objects",
        ));
    };
    if objects.is_empty() {
        return Err(EnvelopeError::new(
            "empty_objects",
            "clipboard document fragment contains no objects",
        ));
    }
    for (key, record) in materials {
        if !record.is_object() {
            return Err(EnvelopeError::new(
                "malformed_material",
                format!("malformed {key} archive"),
            ));
        }
    }
    for (key, record) in groups {
        if !record.is_object() {
            return Err(EnvelopeError::new(
                "malformed_group",
                format!("malformed {key} archive"),
            ));
        }
    }
    for (key, record) in layers {
        let Some(layer_obj) = record.as_object() else {
            return Err(EnvelopeError::new(
                "malformed_layer",
                format!("malformed layer '{key}'"),
            ));
        };
        if !layer_obj.get("archive").is_some_and(Value::is_object) {
            return Err(EnvelopeError::new(
                "malformed_layer_archive",
                format!("malformed {key} archive"),
            ));
        }
        if let Some(parent_val) = layer_obj.get("parent")
            && !parent_val.is_null()
        {
            let Some(parent_key) = parent_val.as_str() else {
                return Err(EnvelopeError::new(
                    "missing_layer_parent",
                    format!("layer '{key}' refers to a missing parent"),
                ));
            };
            if !layers.contains_key(parent_key) {
                return Err(EnvelopeError::new(
                    "missing_layer_parent",
                    format!("layer '{key}' refers to a missing parent"),
                ));
            }
        }
        if let Some(mat_val) = layer_obj.get("material")
            && !mat_val.is_null()
        {
            let Some(mat_key) = mat_val.as_str() else {
                return Err(EnvelopeError::new(
                    "missing_layer_material",
                    format!("layer '{key}' refers to a missing material"),
                ));
            };
            if !materials.contains_key(mat_key) {
                return Err(EnvelopeError::new(
                    "missing_layer_material",
                    format!("layer '{key}' refers to a missing material"),
                ));
            }
        }
    }
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for key in layers.keys() {
        validate_layer_parent(key.as_str(), layers, &mut visiting, &mut visited)?;
    }
    for (index, record) in objects.iter().enumerate() {
        let number = index + 1;
        let Some(obj) = record.as_object() else {
            return Err(EnvelopeError::new(
                "malformed_object",
                format!("malformed object {number}"),
            ));
        };
        let Some(layer_key) = obj.get("layer").and_then(Value::as_str) else {
            return Err(EnvelopeError::new(
                "missing_object_layer",
                format!("object {number} refers to a missing layer"),
            ));
        };
        if !layers.contains_key(layer_key) {
            return Err(EnvelopeError::new(
                "missing_object_layer",
                format!("object {number} refers to a missing layer"),
            ));
        }
        if let Some(mat_val) = obj.get("material")
            && !mat_val.is_null()
        {
            let Some(mat_key) = mat_val.as_str() else {
                return Err(EnvelopeError::new(
                    "missing_object_material",
                    format!("object {number} refers to a missing material"),
                ));
            };
            if !materials.contains_key(mat_key) {
                return Err(EnvelopeError::new(
                    "missing_object_material",
                    format!("object {number} refers to a missing material"),
                ));
            }
        }
        if let Some(groups_val) = obj.get("groups") {
            let Some(group_list) = groups_val.as_array() else {
                return Err(EnvelopeError::new(
                    "missing_object_group",
                    format!("object {number} refers to a missing group"),
                ));
            };
            for group_item in group_list {
                let Some(group_key) = group_item.as_str() else {
                    return Err(EnvelopeError::new(
                        "missing_object_group",
                        format!("object {number} refers to a missing group"),
                    ));
                };
                if !groups.contains_key(group_key) {
                    return Err(EnvelopeError::new(
                        "missing_object_group",
                        format!("object {number} refers to a missing group"),
                    ));
                }
            }
        }
        if !obj.get("geometry").is_some_and(Value::is_object) {
            return Err(EnvelopeError::new(
                "malformed_geometry",
                format!("malformed object {number} geometry archive"),
            ));
        }
        let Some(attrs) = obj.get("attributes") else {
            return Err(EnvelopeError::new(
                "malformed_attributes",
                "malformed object attributes",
            ));
        };
        validate_attributes(attrs)?;
    }
    Ok(())
}

/// Streaming zlib decompression with a pre-allocation upper bound (`take(limit + 1)`).
/// Refuses zlib bombs before allocating unbounded memory and rejects truncated streams
/// or trailing unconsumed bytes.
pub fn decompress_zlib_limited(compressed: &[u8], limit: usize) -> Result<Vec<u8>, EnvelopeError> {
    let mut decoder = ZlibDecoder::new(compressed);
    let mut limited = (&mut decoder).take((limit as u64).saturating_add(1));
    let mut out = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = limited.read(&mut chunk).map_err(|_| {
            EnvelopeError::new(
                "malformed_zlib",
                "malformed compressed clipboard document fragment",
            )
        })?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > limit {
            return Err(EnvelopeError::new(
                "too_large",
                "clipboard document fragment is too large",
            ));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    if decoder.total_in() != compressed.len() as u64 {
        return Err(EnvelopeError::new(
            "malformed_zlib",
            "malformed compressed clipboard document fragment",
        ));
    }
    Ok(out)
}

pub fn encode_envelope(
    objects: Value,
    layers: Value,
    materials: Value,
    groups: Value,
) -> Result<String, EnvelopeError> {
    encode_envelope_with(objects, layers, materials, groups, Map::new())
}

/// `encode_envelope` plus `extra` top-level keys, which every reader of this version
/// ignores (the native host carries its lossless document payload this way). An extra key
/// may not replace one of the format's own.
pub fn encode_envelope_with(
    objects: Value,
    layers: Value,
    materials: Value,
    groups: Value,
    extra: Map<String, Value>,
) -> Result<String, EnvelopeError> {
    let mut doc = extra;
    for key in [
        "format",
        "groups",
        "layers",
        "materials",
        "objects",
        "version",
    ] {
        if doc.contains_key(key) {
            return Err(EnvelopeError::new(
                "reserved_key",
                format!("clipboard fragment key '{key}' is reserved"),
            ));
        }
    }
    doc.insert("format".to_string(), Value::String(FORMAT.to_string()));
    doc.insert("groups".to_string(), groups);
    doc.insert("layers".to_string(), layers);
    doc.insert("materials".to_string(), materials);
    doc.insert("objects".to_string(), objects);
    doc.insert("version".to_string(), Value::Number(VERSION.into()));
    let value = Value::Object(doc);
    validate_document(&value)?;
    let raw = serde_json::to_vec(&value)
        .map_err(|_| EnvelopeError::new("serialize_error", "could not build clipboard fragment"))?;
    if raw.len() > MAX_UNCOMPRESSED_BYTES {
        return Err(EnvelopeError::new(
            "too_large",
            "clipboard document fragment is too large",
        ));
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder
        .write_all(&raw)
        .map_err(|_| EnvelopeError::new("compress_error", "could not build clipboard fragment"))?;
    let compressed = encoder
        .finish()
        .map_err(|_| EnvelopeError::new("compress_error", "could not build clipboard fragment"))?;
    let mut text = String::with_capacity(PREFIX.len() + compressed.len().div_ceil(3) * 4);
    text.push_str(PREFIX);
    BASE64_STANDARD.encode_string(&compressed, &mut text);
    Ok(text)
}

pub fn decode_envelope(text: &str) -> Result<Value, EnvelopeError> {
    decode_envelope_with_limit(text, MAX_UNCOMPRESSED_BYTES)
}

pub fn decode_envelope_with_limit(text: &str, limit: usize) -> Result<Value, EnvelopeError> {
    if limit == 0 || limit > MAX_UNCOMPRESSED_BYTES {
        return Err(EnvelopeError::new(
            "invalid_limit",
            "invalid uncompressed size limit",
        ));
    }
    let Some(encoded) = text.strip_prefix(PREFIX) else {
        return Err(EnvelopeError::new(
            "wrong_prefix",
            "clipboard does not contain a Narwhal3D document fragment; text and images are not implemented",
        ));
    };
    if !encoded.is_ascii() {
        return Err(EnvelopeError::new(
            "invalid_base64",
            "malformed Narwhal3D document fragment: invalid base64",
        ));
    }
    let compressed = BASE64_STANDARD.decode(encoded.as_bytes()).map_err(|_| {
        EnvelopeError::new(
            "invalid_base64",
            "malformed Narwhal3D document fragment: invalid base64",
        )
    })?;
    let raw = decompress_zlib_limited(&compressed, limit)?;
    let json_text = std::str::from_utf8(&raw).map_err(|_| {
        EnvelopeError::new(
            "malformed_json",
            "malformed Narwhal3D document fragment: invalid utf-8",
        )
    })?;
    let value: Value = serde_json::from_str(json_text).map_err(|_| {
        EnvelopeError::new(
            "malformed_json",
            "malformed Narwhal3D document fragment: invalid json",
        )
    })?;
    validate_document(&value)?;
    Ok(value)
}

fn dispatch(input: &[u8]) -> Vec<u8> {
    let text = match std::str::from_utf8(input) {
        Ok(s) => s,
        Err(_) => return error_json("invalid_utf8", "request is not valid UTF-8"),
    };
    let request: Request = match serde_json::from_str(text) {
        Ok(r) => r,
        Err(err) => {
            let code = if err.is_syntax() || err.is_eof() {
                "invalid_json"
            } else {
                "invalid_request"
            };
            return error_json(code, "invalid clipboard envelope request");
        }
    };
    match request {
        Request::Encode {
            objects,
            layers,
            materials,
            groups,
        } => match encode_envelope(objects, layers, materials, groups) {
            Ok(text) => serde_json::to_vec(&EncodeOkReply { status: "ok", text })
                .unwrap_or_else(|_| error_json("serialize_error", "could not serialize reply")),
            Err(err) => error_json(err.code, &err.message),
        },
        Request::Decode {
            text,
            max_uncompressed_bytes,
        } => {
            let limit = max_uncompressed_bytes.unwrap_or(MAX_UNCOMPRESSED_BYTES);
            match decode_envelope_with_limit(&text, limit) {
                Ok(document) => serde_json::to_vec(&DecodeOkReply {
                    status: "ok",
                    document,
                })
                .unwrap_or_else(|_| error_json("serialize_error", "could not serialize reply")),
                Err(err) => error_json(err.code, &err.message),
            }
        }
    }
}

fn buffers_overlap(input: *const u8, length: usize, output: *mut u8, capacity: usize) -> bool {
    if length == 0 || capacity == 0 {
        return false;
    }
    let in_start = input as usize;
    let in_end = in_start.saturating_add(length);
    let out_start = output as usize;
    let out_end = out_start.saturating_add(capacity);
    in_start < out_end && out_start < in_end
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_clipboard_envelope_abi() -> u32 {
    1
}

/// Stateless clipboard fragment envelope ABI1 (`encode` / `decode`).
///
/// Returns `-1` with zero writes to `output` on invalid descriptors (null input/output,
/// overlapping input/output buffers, oversized request/capacity).
/// Otherwise returns the required UTF-8 JSON byte length; copies into `output` only when
/// `required <= capacity` (so short-capacity calls perform zero writes and allow safe
/// resize-and-retry). Uses `ptr::copy_nonoverlapping` directly so `MaybeUninit` output
/// buffers are sound.
///
/// # Safety
/// `input` must be valid for `length` readable bytes and `output` must be valid for
/// `capacity` writable bytes for the duration of the call, with no concurrent access.
/// Input and output buffers must not overlap. No caller pointers are retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_clipboard_envelope_json(
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if input.is_null()
        || output.is_null()
        || length > MAX_REQUEST_BYTES
        || capacity > MAX_OUTPUT_CAPACITY
        || buffers_overlap(input, length, output, capacity)
    {
        return -1;
    }
    let bytes = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: non-null, length bounded, non-overlapping with output, caller contract.
        let slice = unsafe { std::slice::from_raw_parts(input, length) };
        dispatch(slice)
    }))
    .unwrap_or_else(|_| error_json("panic", "internal panic"));
    let required = bytes.len();
    if required > MAX_OUTPUT_CAPACITY {
        return -1;
    }
    if required <= capacity {
        // SAFETY: output is non-null, non-overlapping with owned Vec, capacity >= required.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, required);
        }
    }
    required as isize
}
