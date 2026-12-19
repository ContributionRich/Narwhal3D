//! Bounded per-turn tool-schema subset negotiation and data-only schema retrieval.
//!
//! Design choices here are OURS: trusted callers may narrow the declared tool
//! definitions sent to a provider turn, while schema inspection remains pure
//! data and never changes host capability admission or approval gates.

use crate::{catalog, provider::ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Matches `provider::build_request`'s per-request tool definition ceiling.
pub const MAX_SUBSET_TOOLS: usize = 24;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubsetPinMode {
    FullCatalog,
    ExplicitSubset,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompactToolSummary {
    pub name: String,
    pub description: String,
    pub schema_digest: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompactDiscovery {
    pub catalog_digest: String,
    pub tool_count: usize,
    pub tools: Vec<CompactToolSummary>,
    pub enables_tools: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSchemaRecord {
    pub catalog_digest: String,
    pub schema_digest: String,
    pub tool: ToolDefinition,
    pub enables_tool: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TurnSchemaRequest {
    pub tool_subset: Option<Vec<String>>,
    pub expected_catalog_digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TurnSchemaPin {
    pub catalog_digest: String,
    pub subset_revision: u64,
    pub mode: SubsetPinMode,
    pub tool_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
}

impl TurnSchemaPin {
    /// Enforce the negotiated subset before any tool call is accepted or dispatched.
    /// Full-catalog mode preserves compatibility with existing legacy callers.
    pub fn check_call(&self, tool_name: &str) -> Result<(), &'static str> {
        match self.mode {
            SubsetPinMode::FullCatalog => Ok(()),
            SubsetPinMode::ExplicitSubset => {
                if self
                    .allowed_tools
                    .iter()
                    .any(|allowed| allowed == tool_name)
                {
                    Ok(())
                } else {
                    Err("tool_not_negotiated")
                }
            }
        }
    }

    pub fn check_digest(&self, current_catalog_digest: &str) -> Result<(), &'static str> {
        if self.catalog_digest == current_catalog_digest {
            Ok(())
        } else {
            Err("stale_catalog_digest")
        }
    }
}

/// Deterministic SHA-256 digest of a single `ToolDefinition`.
pub fn tool_schema_digest(tool: &ToolDefinition) -> String {
    let mut hasher = Sha256::new();
    hash_tool_definition(&mut hasher, tool);
    hasher.finish_hex()
}

/// Deterministic SHA-256 digest over a slice of `ToolDefinition`s sorted by name.
pub fn catalog_digest_for(tools: &[ToolDefinition]) -> String {
    let mut sorted: Vec<&ToolDefinition> = tools.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut hasher = Sha256::new();
    hasher.update(b"narwhal.tool_catalog.v1\0");
    hasher.update(&(sorted.len() as u64).to_be_bytes());
    for tool in sorted {
        hash_tool_definition(&mut hasher, tool);
    }
    hasher.finish_hex()
}

/// Deterministic SHA-256 digest of the active `catalog::agent_definitions()`.
pub fn catalog_digest() -> String {
    catalog_digest_for(&catalog::agent_definitions())
}

/// Compact discovery over an arbitrary catalog slice, sorted deterministically by name.
pub fn compact_discovery_for(tools: &[ToolDefinition]) -> CompactDiscovery {
    let digest = catalog_digest_for(tools);
    let mut sorted: Vec<&ToolDefinition> = tools.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let summaries = sorted
        .into_iter()
        .map(|tool| CompactToolSummary {
            name: tool.name.clone(),
            description: tool.description.clone(),
            schema_digest: tool_schema_digest(tool),
        })
        .collect::<Vec<_>>();
    CompactDiscovery {
        catalog_digest: digest,
        tool_count: summaries.len(),
        tools: summaries,
        enables_tools: false,
    }
}

/// Compact discovery over the live `catalog::agent_definitions()`.
pub fn compact_discovery() -> CompactDiscovery {
    compact_discovery_for(&catalog::agent_definitions())
}

/// Data-only per-tool schema lookup from an explicit catalog slice. Never enables a tool.
pub fn tool_schema_from(
    tools: &[ToolDefinition],
    name: &str,
    expected_catalog_digest: Option<&str>,
) -> Result<ToolSchemaRecord, &'static str> {
    let current_digest = catalog_digest_for(tools);
    if let Some(expected) = expected_catalog_digest
        && expected != current_digest
    {
        return Err("stale_catalog_digest");
    }
    let tool = tools
        .iter()
        .find(|def| def.name == name)
        .cloned()
        .ok_or("unknown_tool_name")?;
    let schema_digest = tool_schema_digest(&tool);
    Ok(ToolSchemaRecord {
        catalog_digest: current_digest,
        schema_digest,
        tool,
        enables_tool: false,
    })
}

/// Data-only per-tool schema lookup from the existing live agent catalog.
pub fn tool_schema(
    name: &str,
    expected_catalog_digest: Option<&str>,
) -> Result<ToolSchemaRecord, &'static str> {
    let current_digest = catalog_digest();
    if let Some(expected) = expected_catalog_digest
        && expected != current_digest
    {
        return Err("stale_catalog_digest");
    }
    let tool = catalog::agent_definition(name).ok_or("unknown_tool_name")?;
    let schema_digest = tool_schema_digest(&tool);
    Ok(ToolSchemaRecord {
        catalog_digest: current_digest,
        schema_digest,
        tool,
        enables_tool: false,
    })
}

/// Validate requested tool names against `catalog` and return them in deterministic
/// ascending name order. Unknown names and duplicates are refused explicitly.
pub fn resolve_subset_from(
    catalog_tools: &[ToolDefinition],
    requested: &[String],
) -> Result<Vec<ToolDefinition>, &'static str> {
    if requested.len() > MAX_SUBSET_TOOLS {
        return Err("tool_subset_limit");
    }
    let by_name: BTreeMap<&str, &ToolDefinition> = catalog_tools
        .iter()
        .map(|def| (def.name.as_str(), def))
        .collect();
    let mut selected: BTreeMap<&str, ToolDefinition> = BTreeMap::new();
    for name in requested {
        let def = by_name.get(name.as_str()).ok_or("unknown_tool_name")?;
        if selected.insert(def.name.as_str(), (*def).clone()).is_some() {
            return Err("duplicate_tool_name");
        }
    }
    Ok(selected.into_values().collect())
}

/// Validate requested tool names against `catalog::agent_definitions()`.
pub fn resolve_subset(requested: &[String]) -> Result<Vec<ToolDefinition>, &'static str> {
    resolve_subset_from(&catalog::agent_definitions(), requested)
}

#[derive(Clone, Debug)]
pub struct SchemaSession {
    catalog_digest: String,
    subset_revision: u64,
    mode: SubsetPinMode,
    explicit_names: Vec<String>,
}

impl Default for SchemaSession {
    fn default() -> Self {
        Self::new()
    }
}

impl SchemaSession {
    pub fn new() -> Self {
        Self {
            catalog_digest: catalog_digest(),
            subset_revision: 1,
            mode: SubsetPinMode::FullCatalog,
            explicit_names: Vec::new(),
        }
    }

    pub fn with_catalog_digest(catalog_digest: String) -> Self {
        Self {
            catalog_digest,
            subset_revision: 1,
            mode: SubsetPinMode::FullCatalog,
            explicit_names: Vec::new(),
        }
    }

    pub fn catalog_digest(&self) -> &str {
        &self.catalog_digest
    }

    pub fn subset_revision(&self) -> u64 {
        self.subset_revision
    }

    pub fn mode(&self) -> SubsetPinMode {
        self.mode
    }

    pub fn explicit_names(&self) -> &[String] {
        &self.explicit_names
    }

    pub fn reset(&mut self) {
        self.mode = SubsetPinMode::FullCatalog;
        self.explicit_names.clear();
        self.subset_revision = self.subset_revision.saturating_add(1);
    }

    /// Update the session's trusted tool subset for subsequent turns.
    /// Passing `None` restores the full-catalog compatibility default.
    pub fn set_subset(
        &mut self,
        tool_names: Option<Vec<String>>,
        expected_catalog_digest: Option<&str>,
    ) -> Result<(), &'static str> {
        if let Some(expected) = expected_catalog_digest
            && expected != self.catalog_digest
        {
            return Err("stale_catalog_digest");
        }
        match tool_names {
            None => {
                self.mode = SubsetPinMode::FullCatalog;
                self.explicit_names.clear();
                self.subset_revision = self.subset_revision.saturating_add(1);
                Ok(())
            }
            Some(requested) => {
                let resolved = resolve_subset(&requested)?;
                let sorted_names: Vec<String> = resolved.into_iter().map(|def| def.name).collect();
                self.mode = SubsetPinMode::ExplicitSubset;
                self.explicit_names = sorted_names;
                self.subset_revision = self.subset_revision.saturating_add(1);
                Ok(())
            }
        }
    }

    /// Resolve the tool list and schema pin for a new turn without mutating `self`
    /// until the caller commits the turn via `commit_turn_revision`.
    pub fn plan_turn(
        &self,
        reads_allowed: bool,
        turn_override: Option<&[String]>,
        expected_catalog_digest: Option<&str>,
    ) -> Result<(Vec<ToolDefinition>, TurnSchemaPin, u64), &'static str> {
        if let Some(expected) = expected_catalog_digest
            && expected != self.catalog_digest
        {
            return Err("stale_catalog_digest");
        }
        if let Some(requested) = turn_override {
            let resolved = resolve_subset(requested)?;
            if !reads_allowed && !resolved.is_empty() {
                return Err("tools_not_authorized");
            }
            let next_revision = self.subset_revision.saturating_add(1);
            let tools = if reads_allowed { resolved } else { Vec::new() };
            let allowed_tools = tools.iter().map(|t| t.name.clone()).collect();
            let pin = TurnSchemaPin {
                catalog_digest: self.catalog_digest.clone(),
                subset_revision: next_revision,
                mode: SubsetPinMode::ExplicitSubset,
                tool_count: tools.len(),
                allowed_tools,
            };
            return Ok((tools, pin, next_revision));
        }

        if !reads_allowed {
            let pin = TurnSchemaPin {
                catalog_digest: self.catalog_digest.clone(),
                subset_revision: self.subset_revision,
                mode: self.mode,
                tool_count: 0,
                allowed_tools: Vec::new(),
            };
            return Ok((Vec::new(), pin, self.subset_revision));
        }

        match self.mode {
            SubsetPinMode::FullCatalog => {
                let mut tools = catalog::agent_definitions();
                // OURS: keep the legacy FullCatalog admission contract, but bound
                // its provider envelope. Discovery remains available via the host
                // API or an explicit negotiated subset; do not raise the ceiling.
                // One mechanism (#881 + aidr): every SUBSET_ONLY_TOOLS entry,
                // including narwhal_capabilities and narwhal_operations, stays
                // negotiable but is never in the default envelope.
                tools.retain(|tool| !catalog::SUBSET_ONLY_TOOLS.contains(&tool.name.as_str()));
                if tools.len() > MAX_SUBSET_TOOLS {
                    return Err("tool_subset_required");
                }
                let pin = TurnSchemaPin {
                    catalog_digest: self.catalog_digest.clone(),
                    subset_revision: self.subset_revision,
                    mode: SubsetPinMode::FullCatalog,
                    tool_count: tools.len(),
                    allowed_tools: Vec::new(),
                };
                Ok((tools, pin, self.subset_revision))
            }
            SubsetPinMode::ExplicitSubset => {
                let tools = resolve_subset(&self.explicit_names)?;
                let allowed_tools = tools.iter().map(|t| t.name.clone()).collect();
                let pin = TurnSchemaPin {
                    catalog_digest: self.catalog_digest.clone(),
                    subset_revision: self.subset_revision,
                    mode: SubsetPinMode::ExplicitSubset,
                    tool_count: tools.len(),
                    allowed_tools,
                };
                Ok((tools, pin, self.subset_revision))
            }
        }
    }

    pub fn commit_turn_revision(&mut self, revision: u64) {
        if revision > self.subset_revision {
            self.subset_revision = revision;
        }
    }

    pub fn public_summary(&self) -> Value {
        match self.mode {
            SubsetPinMode::FullCatalog => json!({
                "catalog_digest": self.catalog_digest,
                "subset_revision": self.subset_revision,
                "mode": self.mode,
                "tool_count": catalog::agent_definitions().len(),
            }),
            SubsetPinMode::ExplicitSubset => json!({
                "catalog_digest": self.catalog_digest,
                "subset_revision": self.subset_revision,
                "mode": self.mode,
                "tool_count": self.explicit_names.len(),
                "tools": self.explicit_names,
            }),
        }
    }
}

fn hash_tool_definition(hasher: &mut Sha256, tool: &ToolDefinition) {
    hash_len_prefixed(hasher, tool.name.as_bytes());
    hash_len_prefixed(hasher, tool.description.as_bytes());
    let params = serde_json::to_vec(&tool.parameters).unwrap_or_default();
    hash_len_prefixed(hasher, &params);
}

fn hash_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

/// Minimal FIPS 180-4 SHA-256 implementation (no external crate dependency).
struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const INIT: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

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
            state: Self::INIT,
            buffer: [0u8; 64],
            buffer_len: 0,
            total_bits: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        self.total_bits = self
            .total_bits
            .wrapping_add((data.len() as u64).wrapping_mul(8));
        for &byte in data {
            if let Some(slot) = self.buffer.get_mut(self.buffer_len) {
                *slot = byte;
                self.buffer_len += 1;
            }
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
    }

    fn finish_hex(mut self) -> String {
        let total_bits = self.total_bits;
        if let Some(slot) = self.buffer.get_mut(self.buffer_len) {
            *slot = 0x80;
            self.buffer_len += 1;
        }
        if self.buffer_len > 56 {
            for slot in self.buffer.iter_mut().skip(self.buffer_len) {
                *slot = 0;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }
        for slot in self.buffer.iter_mut().take(56).skip(self.buffer_len) {
            *slot = 0;
        }
        let len_bytes = total_bits.to_be_bytes();
        for (dst, src) in self.buffer.iter_mut().skip(56).zip(len_bytes.iter()) {
            *dst = *src;
        }
        let block = self.buffer;
        self.compress(&block);
        let mut hex = String::with_capacity(64);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for word in self.state {
            for byte in word.to_be_bytes() {
                if let Some(&hi) = HEX.get((byte >> 4) as usize) {
                    hex.push(char::from(hi));
                }
                if let Some(&lo) = HEX.get((byte & 0x0f) as usize) {
                    hex.push(char::from(lo));
                }
            }
        }
        hex
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (dst, chunk) in w.iter_mut().take(16).zip(block.chunks_exact(4)) {
            if let Ok(bytes) = <[u8; 4]>::try_from(chunk) {
                *dst = u32::from_be_bytes(bytes);
            }
        }
        for i in 16..64 {
            let w15 = w.get(i - 15).copied().unwrap_or(0);
            let w2 = w.get(i - 2).copied().unwrap_or(0);
            let w16 = w.get(i - 16).copied().unwrap_or(0);
            let w7 = w.get(i - 7).copied().unwrap_or(0);
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            if let Some(dst) = w.get_mut(i) {
                *dst = w16.wrapping_add(s0).wrapping_add(w7).wrapping_add(s1);
            }
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let k = Self::K.get(i).copied().unwrap_or(0);
            let wi = w.get(i).copied().unwrap_or(0);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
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

        for (slot, delta) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(delta);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_test_vectors() {
        let empty = Sha256::new().finish_hex();
        assert_eq!(
            empty,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut abc = Sha256::new();
        abc.update(b"abc");
        assert_eq!(
            abc.finish_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn resolve_subset_sorts_deterministically_and_refuses_unknown_or_duplicate() {
        let subset = resolve_subset(&[
            "narwhal_inspect".to_string(),
            "narwhal_curve_samples".to_string(),
        ])
        .expect("valid subset");
        let names: Vec<&str> = subset.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["narwhal_curve_samples", "narwhal_inspect"]);

        assert_eq!(
            resolve_subset(&["narwhal_inspect".to_string(), "narwhal_unknown".to_string()])
                .unwrap_err(),
            "unknown_tool_name"
        );
        assert_eq!(
            resolve_subset(&["narwhal_inspect".to_string(), "narwhal_inspect".to_string()])
                .unwrap_err(),
            "duplicate_tool_name"
        );
        assert_eq!(
            resolve_subset(&["narwhal_create_box".to_string()]).unwrap_err(),
            "unknown_tool_name"
        );
    }

    #[test]
    fn default_envelope_stays_within_ceiling_and_subset_only_tools_stay_reachable() {
        let all = catalog::agent_definitions();
        let (tools, pin, _) = SchemaSession::new().plan_turn(true, None, None).unwrap();
        assert!(tools.len() <= MAX_SUBSET_TOOLS);
        // 34 agent tools minus 10 explicit subset-only tools.
        assert_eq!(tools.len(), all.len() - catalog::SUBSET_ONLY_TOOLS.len());
        assert_eq!(tools.len(), 24);
        assert!(
            tools
                .iter()
                .any(|t| t.name == crate::revolved_profile_design::TOOL_NAME)
        );
        assert_eq!(pin.tool_count, tools.len());
        assert_eq!(pin.mode, SubsetPinMode::FullCatalog);
        let offered: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        for tool in &all {
            let subset_only = catalog::SUBSET_ONLY_TOOLS.contains(&tool.name.as_str());
            // Every agent tool is offered by default unless explicitly subset-only.
            assert_eq!(
                offered.contains(&tool.name.as_str()),
                !subset_only,
                "{}",
                tool.name
            );
        }
        for name in catalog::SUBSET_ONLY_TOOLS {
            assert!(
                all.iter().any(|t| t.name == *name),
                "{name} not discoverable"
            );
            assert!(compact_discovery().tools.iter().any(|t| t.name == *name));
            let (subset, pin, _) = SchemaSession::new()
                .plan_turn(true, Some(&[(*name).to_string()]), None)
                .unwrap();
            assert_eq!(subset.len(), 1);
            assert_eq!(pin.check_call(name), Ok(()));
        }
    }

    #[test]
    fn compact_discovery_and_tool_schema_are_data_only() {
        let discovery = compact_discovery();
        assert_eq!(discovery.tool_count, 38);
        assert!(!discovery.enables_tools);
        assert_eq!(discovery.catalog_digest.len(), 64);
        assert!(discovery.tools.windows(2).all(|w| w[0].name < w[1].name));

        let record = tool_schema("narwhal_inspect", Some(&discovery.catalog_digest))
            .expect("inspect schema");
        assert!(!record.enables_tool);
        assert_eq!(record.tool.name, "narwhal_inspect");
        assert_eq!(
            tool_schema("narwhal_inspect", Some(&"0".repeat(64))).unwrap_err(),
            "stale_catalog_digest"
        );
        assert_eq!(
            tool_schema("narwhal_not_real", None).unwrap_err(),
            "unknown_tool_name"
        );
    }
}
