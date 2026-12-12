// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: bounded, read-only curve control-net and knot pagination with explicit
//! openNURBS knot conventions and per-object revision pinning.
//!
//! Curves above the 64-control-point / 70-knot single-shot inspection cap are
//! paged without raising the unbounded inspection limit. Subsequent pages
//! require a matching per-object revision token so a caller can never assemble
//! a mutated curve from mixed pages. Any local encoded-document fingerprint
//! supplied by the host is mixed into an opaque one-way digest and never echoed
//! in tool output.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_PAGE_LIMIT: usize = 32;
pub const MAX_START: usize = 10_000;
pub const MAX_CONTROL_POINTS: usize = 10_000;
pub const MAX_DEGREE: u32 = 11;
/// Stay below `Conversation::results`'s 16,384-byte `tool_result_budget`
/// (with `ToolResult` wrapper overhead) as well as the 48 KiB MCP context cap.
pub const MAX_CONTEXT_BYTES: usize = 14 * 1024;

pub const COORDINATES: &str = "homogeneous_xw_yw_zw_w";
pub const KNOT_CONVENTION: &str = "openNURBS_omit_two_superfluous_end_knots";
const REVISION_PREFIX: &str = "cdp1:";
const REVISION_DOMAIN: &[u8] = b"narwhal-curve-detail-v1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PageKind {
    ControlPoints,
    Knots,
}

impl PageKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ControlPoints => "control_points",
            Self::Knots => "knots",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurveDetailInput {
    pub object_id: String,
    pub degree: u32,
    pub closed: bool,
    pub control_points: Vec<[f64; 4]>,
    pub knots: Vec<f64>,
    pub page_kind: PageKind,
    pub start: usize,
    pub limit: usize,
    #[serde(default)]
    pub revision_token: Option<String>,
    /// Optional host-local 64-hex SHA-256 of the persisted document Encode
    /// image. Mixed into the opaque revision token; never returned raw.
    #[serde(default)]
    pub document_fingerprint: Option<String>,
}

/// Validate a caller-supplied revision token format (ASCII token, 1..=128 bytes).
pub fn valid_revision_token(token: &str) -> bool {
    (1..=128).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':'))
}

fn valid_local_fingerprint(fp: &str) -> bool {
    fp.len() == 64 && fp.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_curve_geometry(input: &CurveDetailInput) -> Result<String, &'static str> {
    if !crate::catalog::uuid(&input.object_id) {
        return Err("invalid_object_id");
    }
    if !(1..=MAX_DEGREE).contains(&input.degree) {
        return Err("invalid_curve_degree");
    }
    let degree = input.degree as usize;
    let cp_count = input.control_points.len();
    if cp_count < degree.saturating_add(1) || cp_count > MAX_CONTROL_POINTS {
        return Err("invalid_control_point_count");
    }
    let expected_knots = cp_count
        .checked_add(degree)
        .and_then(|n| n.checked_sub(1))
        .ok_or("invalid_knot_count")?;
    if input.knots.len() != expected_knots {
        return Err("invalid_knot_count");
    }
    for point in &input.control_points {
        if !point.iter().all(|v| v.is_finite()) {
            return Err("invalid_control_point");
        }
        let Some(&w) = point.get(3) else {
            return Err("invalid_control_point");
        };
        if w <= 0.0 {
            return Err("invalid_control_point_weight");
        }
    }
    let mut prev_knot: Option<f64> = None;
    for &knot in &input.knots {
        if !knot.is_finite() {
            return Err("invalid_knot_value");
        }
        if let Some(prev) = prev_knot
            && knot < prev
        {
            return Err("non_monotonic_knots");
        }
        prev_knot = Some(knot);
    }
    if let Some(fp) = input.document_fingerprint.as_deref()
        && !valid_local_fingerprint(fp)
    {
        return Err("invalid_document_fingerprint");
    }
    Ok(input.object_id.to_ascii_lowercase())
}

fn canonical_f64_bytes(value: f64) -> [u8; 8] {
    let normalized = if value == 0.0 { 0.0_f64 } else { value };
    normalized.to_bits().to_le_bytes()
}

/// Derive a deterministic, opaque per-object revision token from the curve's
/// exact NURBS definition (and optional host-local document fingerprint).
/// Never echoes any raw local document digest.
pub fn compute_revision_token(input: &CurveDetailInput) -> Result<String, &'static str> {
    let object_id = validate_curve_geometry(input)?;
    let mut hasher = Sha256::new();
    hasher.update(REVISION_DOMAIN);
    hasher.update(object_id.as_bytes());
    hasher.update(&[0u8]);
    hasher.update(&input.degree.to_le_bytes());
    hasher.update(&[u8::from(input.closed)]);
    hasher.update(&(input.control_points.len() as u64).to_le_bytes());
    hasher.update(&(input.knots.len() as u64).to_le_bytes());
    for point in &input.control_points {
        for &coord in point {
            hasher.update(&canonical_f64_bytes(coord));
        }
    }
    for &knot in &input.knots {
        hasher.update(&canonical_f64_bytes(knot));
    }
    if let Some(fp) = input.document_fingerprint.as_deref() {
        hasher.update(&[1u8]);
        hasher.update(fp.to_ascii_lowercase().as_bytes());
    } else {
        hasher.update(&[0u8]);
    }
    let digest = hasher.finalize();
    let mut token = String::with_capacity(REVISION_PREFIX.len() + 32);
    token.push_str(REVISION_PREFIX);
    for byte in digest.iter().take(16) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        if let Some(&hi) = HEX.get((byte >> 4) as usize) {
            token.push(hi as char);
        }
        if let Some(&lo) = HEX.get((byte & 0x0f) as usize) {
            token.push(lo as char);
        }
    }
    Ok(token)
}

/// Build one bounded curve-detail page using the production byte budget
/// (`MAX_CONTEXT_BYTES`).
pub fn build_page(input: CurveDetailInput) -> Result<Value, &'static str> {
    build_page_with_budget(input, MAX_CONTEXT_BYTES)
}

/// Build one bounded curve-detail page under an explicit byte budget
/// (clamped to `<= MAX_CONTEXT_BYTES`).
pub fn build_page_with_budget(
    input: CurveDetailInput,
    max_output_bytes: usize,
) -> Result<Value, &'static str> {
    if max_output_bytes == 0 || max_output_bytes > MAX_CONTEXT_BYTES {
        return Err("invalid_byte_budget");
    }
    if input.start > MAX_START || !(1..=MAX_PAGE_LIMIT).contains(&input.limit) {
        return Err("invalid_curve_detail_page_arguments");
    }
    let object_id = validate_curve_geometry(&input)?;
    let current_token = compute_revision_token(&input)?;

    if let Some(supplied) = input.revision_token.as_deref() {
        if !valid_revision_token(supplied) {
            return Err("invalid_curve_detail_page_arguments");
        }
        if supplied != current_token {
            return Err("stale_revision_token");
        }
    } else if input.start > 0 {
        return Err("revision_token_required");
    }

    let total_items = match input.page_kind {
        PageKind::ControlPoints => input.control_points.len(),
        PageKind::Knots => input.knots.len(),
    };
    let page_start = input.start;
    if page_start >= total_items {
        return Err("start_out_of_range");
    }

    let requested_end = total_items.min(page_start.saturating_add(input.limit));
    let mut items: Vec<Value> = Vec::with_capacity(requested_end.saturating_sub(page_start));
    let mut truncated = false;

    for idx in page_start..requested_end {
        let entry = match input.page_kind {
            PageKind::ControlPoints => {
                let Some(pt) = input.control_points.get(idx) else {
                    return Err("start_out_of_range");
                };
                json!({"index": idx, "point": [pt[0], pt[1], pt[2], pt[3]]})
            }
            PageKind::Knots => {
                let Some(&val) = input.knots.get(idx) else {
                    return Err("start_out_of_range");
                };
                json!({"index": idx, "value": val})
            }
        };
        items.push(entry);
        let candidate_end = page_start.saturating_add(items.len());
        let candidate_truncated = candidate_end < requested_end;
        let candidate = build_envelope(
            &object_id,
            &current_token,
            &input,
            page_start,
            &items,
            total_items,
            candidate_truncated,
        );
        if crate::groups::ascii_escaped_json_len(&candidate) > max_output_bytes {
            items.pop();
            truncated = true;
            break;
        }
    }

    if items.is_empty() {
        return Err("page_byte_budget_exceeded");
    }

    let envelope = build_envelope(
        &object_id,
        &current_token,
        &input,
        page_start,
        &items,
        total_items,
        truncated,
    );
    if crate::groups::ascii_escaped_json_len(&envelope) > max_output_bytes {
        return Err("page_byte_budget_exceeded");
    }
    Ok(envelope)
}

fn build_envelope(
    object_id: &str,
    revision_token: &str,
    input: &CurveDetailInput,
    page_start: usize,
    items: &[Value],
    total_items: usize,
    truncated: bool,
) -> Value {
    let returned_count = items.len();
    let end_index = page_start.saturating_add(returned_count);
    let complete = end_index == total_items && !truncated;
    let next_start = if complete {
        Value::Null
    } else {
        json!(end_index)
    };
    json!({
        "available": true,
        "object_id": object_id,
        "revision_token": revision_token,
        "degree": input.degree,
        "closed": input.closed,
        "control_point_count": input.control_points.len(),
        "knot_count": input.knots.len(),
        "coordinates": COORDINATES,
        "knot_convention": KNOT_CONVENTION,
        "page_kind": input.page_kind.as_str(),
        "start": page_start,
        "limit": input.limit,
        "returned_count": returned_count,
        "next_start": next_start,
        "complete": complete,
        "truncated": truncated,
        "geometry_changed": false,
        "items": items,
    })
}

/// Minimal FIPS 180-4 SHA-256 for deterministic opaque revision tokens without
/// adding external crate dependencies.
struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_bytes: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0u8; 64],
            buffer_len: 0,
            total_bytes: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        let mut offset = 0usize;
        while offset < data.len() {
            let space = 64usize.saturating_sub(self.buffer_len);
            let take = space.min(data.len().saturating_sub(offset));
            if let (Some(dst), Some(src)) = (
                self.buffer.get_mut(self.buffer_len..self.buffer_len + take),
                data.get(offset..offset + take),
            ) {
                dst.copy_from_slice(src);
            }
            self.buffer_len += take;
            offset += take;
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.update(&[0x80]);
        let zero_pad = if self.buffer_len <= 56 {
            56 - self.buffer_len
        } else {
            64 - self.buffer_len + 56
        };
        let zeros = [0u8; 64];
        let mut remaining = zero_pad;
        while remaining > 0 {
            let chunk = remaining.min(zeros.len());
            if let Some(slice) = zeros.get(..chunk) {
                self.update(slice);
            }
            remaining -= chunk;
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            if let Some(dst) = out.get_mut(i * 4..i * 4 + 4) {
                dst.copy_from_slice(&word.to_be_bytes());
            }
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            let base = i * 4;
            if let Some(chunk) = block.get(base..base + 4)
                && let Ok(arr) = <[u8; 4]>::try_from(chunk)
                && let Some(slot) = w.get_mut(i)
            {
                *slot = u32::from_be_bytes(arr);
            }
        }
        for i in 16..64 {
            let (Some(&w15), Some(&w2), Some(&w16), Some(&w7)) =
                (w.get(i - 15), w.get(i - 2), w.get(i - 16), w.get(i - 7))
            else {
                continue;
            };
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            if let Some(slot) = w.get_mut(i) {
                *slot = w16.wrapping_add(s0).wrapping_add(w7).wrapping_add(s1);
            }
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let (Some(&ki), Some(&wi)) = (Self::K.get(i), w.get(i)) else {
                continue;
            };
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        let deltas = [a, b, c, d, e, f, g, h];
        for (slot, delta) in self.state.iter_mut().zip(deltas) {
            *slot = slot.wrapping_add(delta);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "123e4567-e89b-12d3-a456-426614174000";

    fn fixture_curve(page_kind: PageKind, start: usize, limit: usize) -> CurveDetailInput {
        let control_points: Vec<[f64; 4]> = (0..100)
            .map(|i| [i as f64, (i % 3) as f64, 0.0, 1.0])
            .collect();
        // openNURBS omits 2 superfluous end knots: 100 + 3 - 1 = 102 knots.
        let mut knots = Vec::with_capacity(102);
        knots.extend([0.0, 0.0, 0.0]);
        for k in 1..=96 {
            knots.push(k as f64);
        }
        knots.extend([97.0, 97.0, 97.0]);
        CurveDetailInput {
            object_id: UUID.into(),
            degree: 3,
            closed: false,
            control_points,
            knots,
            page_kind,
            start,
            limit,
            revision_token: None,
            document_fingerprint: Some("a".repeat(64)),
        }
    }

    #[test]
    fn sha256_matches_fips_180_4_abc_vector() {
        let mut h = Sha256::new();
        h.update(b"abc");
        let digest = h.finalize();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn revision_token_is_opaque_and_sensitive_to_geometry_and_document_fingerprint() {
        let base = fixture_curve(PageKind::ControlPoints, 0, 32);
        let t1 = compute_revision_token(&base).unwrap();
        assert!(t1.starts_with("cdp1:"));
        assert_eq!(t1.len(), 37);
        assert!(!t1.contains(&"a".repeat(16)));

        let mut moved = base.clone();
        moved.control_points[50][1] += 0.25;
        assert_ne!(compute_revision_token(&moved).unwrap(), t1);

        let mut re_fingerprinted = base.clone();
        re_fingerprinted.document_fingerprint = Some("b".repeat(64));
        assert_ne!(compute_revision_token(&re_fingerprinted).unwrap(), t1);
    }

    #[test]
    fn rejects_invalid_knot_counts_non_monotonic_knots_and_non_positive_weights() {
        let mut bad_knots = fixture_curve(PageKind::Knots, 0, 32);
        bad_knots.knots.push(97.0); // 103 != 102
        assert_eq!(build_page(bad_knots), Err("invalid_knot_count"));

        let mut decreasing = fixture_curve(PageKind::Knots, 0, 32);
        decreasing.knots[10] = 0.5;
        assert_eq!(build_page(decreasing), Err("non_monotonic_knots"));

        let mut zero_weight = fixture_curve(PageKind::ControlPoints, 0, 32);
        zero_weight.control_points[0][3] = 0.0;
        assert_eq!(build_page(zero_weight), Err("invalid_control_point_weight"));
    }
}
