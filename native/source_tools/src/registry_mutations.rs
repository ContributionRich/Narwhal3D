//! Isolated compiled-mutation runner for `native/application_core` object registry,
//! observation decoder, witness, live-object, and witness-sharing invariants.
//!
//! Replaces `spike/test_document_registry_mutations.py`. Copies the crate into a
//! private scratch directory, rewrites sibling path dependencies, applies each
//! mutant with exact anchor-count verification, and requires a real RED assertion
//! failure (never a compile error or surviving mutant) plus GREEN baseline and
//! restored runs.

use crate::{
    app_gate::{heavy_lock_path, MIN_MEM_AVAILABLE_KIB},
    pure_gate, sha,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationMode {
    Registry,
    Observation,
    Witness,
    Live,
    Sharing,
}

impl MutationMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Registry => "registry",
            Self::Observation => "observation",
            Self::Witness => "witness",
            Self::Live => "live",
            Self::Sharing => "sharing",
        }
    }

    pub fn relative_source(self) -> &'static str {
        match self {
            Self::Registry | Self::Witness => "src/object_registry.rs",
            Self::Observation => "src/observation.rs",
            Self::Live => "src/live_objects.rs",
            Self::Sharing => "src/object_witness.rs",
        }
    }

    pub fn test_filter(self) -> &'static str {
        match self {
            Self::Observation => "observation::tests",
            Self::Registry | Self::Witness | Self::Live | Self::Sharing => "object_registry::tests",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopeRegion {
    pub start: &'static str,
    pub end: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MutantSpec {
    pub name: &'static str,
    pub old: &'static str,
    pub new: &'static str,
    pub expected_matches: usize,
    pub scope: Option<ScopeRegion>,
}

const DECODE_KIND_SCOPE: ScopeRegion = ScopeRegion {
    start: "fn decode_kind(",
    end: "/// Scheme 1",
};

const DECODE_V2_SCOPE: ScopeRegion = ScopeRegion {
    start: "fn decode_v2(",
    end: "/// Membership index batch",
};

const DECODE_COMPACT_SCOPE: ScopeRegion = ScopeRegion {
    start: "fn decode_compact(",
    end: "#[cfg(test)]",
};

const REGISTRY_MUTANTS: &[MutantSpec] = &[
    MutantSpec {
        name: "duplicate-uuid",
        old: "if index.insert(row.id.clone(), i).is_some() {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "stale-revision",
        old: "if self.revision != revision {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "no-generation",
        old: "let changed = t.rebuild\n                    || o.state.rows != t.state.rows\n                    || (o.state.observation != t.state.observation && !o.live);",
        new: "let changed = false;",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "false-noop-generation",
        old: "let changed = t.rebuild\n                    || o.state.rows != t.state.rows\n                    || (o.state.observation != t.state.observation && !o.live);",
        new: "let changed = true;",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "applied-abort",
        old: "if t.applying {",
        new: "if false {",
        expected_matches: 2,
        scope: None,
    },
    MutantSpec {
        name: "cross-owner-snapshot",
        old: ".get(&snapshot)",
        new: ".get(&snapshot).or_else(|| self.owners.values().find_map(|other| other.snapshots.get(&snapshot)))",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "replacement-order",
        old: "if append {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "zero-payload",
        old: "if row.payload == Some(0) {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "retained-budget",
        old: "*n <= MAX_RETAINED",
        new: "true",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "text-bound",
        old: "if s.len() > MAX_TEXT {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "snapshot-bound",
        old: ">= MAX_SNAPSHOTS",
        new: "> MAX_SNAPSHOTS",
        expected_matches: 1,
        scope: None,
    },
];

const WITNESS_MUTANTS: &[MutantSpec] = &[
    MutantSpec {
        name: "witness-confirmation",
        old: "if t.needs_confirmation {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "payload-reservation-limit",
        old: "if count == 0 || count > MAX_ROWS as u64 {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "payload-reservation-reuse",
        old: "self.next = last;",
        new: "self.next = first;",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-payload-reuse",
        old: "&& old.state.rows[*position].payload == row.payload",
        new: "&& false && old.state.rows[*position].payload == row.payload",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-commit-match",
        old: "if matched != Ok(true) {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-check-invalidation",
        old: "if matched {",
        new: "if true {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-downgrade",
        old: "if o.state.observation.is_some() {\n                    return Err(\"observation_required\");\n                }",
        new: "if false {\n                    return Err(\"observation_required\");\n                }",
        expected_matches: 1,
        scope: None,
    },
];

const LIVE_MUTANTS: &[MutantSpec] = &[
    MutantSpec {
        name: "live-unreported-write",
        old: "if unknown {",
        new: "if false {",
        expected_matches: 2,
        scope: None,
    },
    MutantSpec {
        name: "live-dirty-mark",
        old: "*o.dirty.entry(id).or_default() |= moved;",
        new: "let _ = id;",
        expected_matches: 1,
        scope: None,
    },
];

const SHARING_MUTANTS: &[MutantSpec] = &[
    MutantSpec {
        name: "witness-sharing",
        old: ".filter(|record| record.matches_digest(&object, &digest))",
        new: ".filter(|_| false)",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-geometry-equality",
        old: "hash.update(object.geometry);",
        new: "let _ = object.geometry;",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-attribute-equality",
        old: "hash.update(object.attributes);",
        new: "let _ = object.attributes;",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-state-accounting",
        old: "let mut logical_bytes = frame_bytes;",
        new: "let mut logical_bytes = frame_bytes + data.len();",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-length-frame",
        old: "hash.update((object.geometry.len() as u64).to_le_bytes());",
        new: "let _ = object.geometry.len();",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-name-equality",
        old: "self.name == other.name\n            && self.lengths == lengths(other)\n            && self.digest == fingerprint(other)",
        new: "self.lengths == lengths(other) && self.digest == fingerprint(other)",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "witness-release",
        old: "self.retained.fetch_sub(self.bytes, Ordering::Relaxed);",
        new: "let _ = self.bytes;",
        expected_matches: 1,
        scope: None,
    },
];

const OBSERVATION_MUTANTS: &[MutantSpec] = &[
    MutantSpec {
        name: "observation-protocol",
        old: "if input.take(8)? != expected {",
        new: "if input.take(8)?.is_empty() {",
        expected_matches: 1,
        scope: Some(DECODE_KIND_SCOPE),
    },
    MutantSpec {
        name: "observation-batch",
        old: "if bytes.len() > MAX_BATCH {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_KIND_SCOPE),
    },
    MutantSpec {
        name: "observation-row-limit",
        old: "if count > MAX_ROWS {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_KIND_SCOPE),
    },
    MutantSpec {
        name: "observation-duplicate",
        old: "if !seen.insert(id) {",
        new: "if !seen.insert(id) && false {",
        expected_matches: 1,
        scope: Some(DECODE_KIND_SCOPE),
    },
    MutantSpec {
        name: "observation-empty",
        old: "if geometry.is_empty() || attributes.is_empty() {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_KIND_SCOPE),
    },
    MutantSpec {
        name: "observation-nul",
        old: "if name.contains('\\0') {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_KIND_SCOPE),
    },
    MutantSpec {
        name: "observation-trailing",
        old: "if !input.remaining.is_empty() {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_KIND_SCOPE),
    },
    MutantSpec {
        name: "observation-field-limit",
        old: "if size > max {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "compact-batch",
        old: "if bytes.len() > MAX_BATCH {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_COMPACT_SCOPE),
    },
    MutantSpec {
        name: "compact-row-limit",
        old: "if count > MAX_ROWS {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_COMPACT_SCOPE),
    },
    MutantSpec {
        name: "compact-duplicate",
        old: "if !seen.insert(id) {",
        new: "if !seen.insert(id) && false {",
        expected_matches: 1,
        scope: Some(DECODE_COMPACT_SCOPE),
    },
    MutantSpec {
        name: "compact-nul",
        old: "if name.contains('\\0') {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_COMPACT_SCOPE),
    },
    MutantSpec {
        name: "compact-empty",
        old: "if g == 0 || a == 0 {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_COMPACT_SCOPE),
    },
    MutantSpec {
        name: "compact-trailing",
        old: "if !input.remaining.is_empty() {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_COMPACT_SCOPE),
    },
    MutantSpec {
        name: "compact-scheme",
        old: "if input.u32()? != FINGERPRINT_SCHEME as usize {",
        new: "if input.u32()? != FINGERPRINT_SCHEME as usize && false {",
        expected_matches: 1,
        scope: Some(DECODE_COMPACT_SCOPE),
    },
    MutantSpec {
        name: "compact-flags",
        old: "if input.u32()? != 0 {",
        new: "if input.u32()? != 0 && false {",
        expected_matches: 1,
        scope: Some(DECODE_COMPACT_SCOPE),
    },
    MutantSpec {
        name: "v2-not-dispatched",
        old: "} else if bytes.starts_with(b\"NWOBS02\\0\") {",
        new: "} else if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "v2-unknown-kind-accepted",
        old: "if input.take(1)?[0] != DIGEST_KIND_SHA256 {",
        new: "if input.take(1)?[0] == 255 {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "v2-exact-field-unbounded",
        old: "if size > MAX_ARCHIVE {",
        new: "if false {",
        expected_matches: 1,
        scope: None,
    },
    MutantSpec {
        name: "v2-fingerprint-skips-lengths",
        old: "hash.update(geometry.len().to_le_bytes());",
        new: "",
        expected_matches: 1,
        scope: Some(DECODE_V2_SCOPE),
    },
    MutantSpec {
        name: "v2-fingerprint-skips-attributes",
        old: "hash.update(attributes.sha256());",
        new: "",
        expected_matches: 1,
        scope: Some(DECODE_V2_SCOPE),
    },
    MutantSpec {
        name: "v2-form-changes-fingerprint",
        old: "hash.update(b\"NWOBS02\\0\");",
        new: "hash.update([u8::from(matches!(geometry, Field::Exact(_)))]);",
        expected_matches: 1,
        scope: Some(DECODE_V2_SCOPE),
    },
    MutantSpec {
        name: "v2-empty-field-accepted",
        old: "if geometry.len() == 0 || attributes.len() == 0 {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_V2_SCOPE),
    },
    MutantSpec {
        name: "v2-duplicate",
        old: "if !seen.insert(id) {",
        new: "if !seen.insert(id) && false {",
        expected_matches: 1,
        scope: Some(DECODE_V2_SCOPE),
    },
    MutantSpec {
        name: "v2-trailing",
        old: "if !input.remaining.is_empty() {",
        new: "if false {",
        expected_matches: 1,
        scope: Some(DECODE_V2_SCOPE),
    },
];

pub fn mutants_for(mode: MutationMode) -> &'static [MutantSpec] {
    match mode {
        MutationMode::Registry => REGISTRY_MUTANTS,
        MutationMode::Observation => OBSERVATION_MUTANTS,
        MutationMode::Witness => WITNESS_MUTANTS,
        MutationMode::Live => LIVE_MUTANTS,
        MutationMode::Sharing => SHARING_MUTANTS,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationRow {
    pub name: String,
    pub valid: bool,
    pub returncode: i32,
    pub source_sha256: String,
    pub log: String,
}

impl MutationRow {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "valid": self.valid,
            "returncode": self.returncode,
            "source_sha256": self.source_sha256,
            "log": self.log,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationRunResult {
    pub work_dir: PathBuf,
    pub receipt_path: PathBuf,
    pub rows: Vec<MutationRow>,
}

pub trait MutationOps {
    fn mem_available_kib(&self) -> Result<u64, String>;
    fn memory_bound_prefix(&self, root: &Path, memory_max: &str) -> Result<Vec<String>, String>;
    fn run_test(
        &mut self,
        command: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> Result<(i32, String), String>;
}

pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

pub fn apply_mutant(baseline: &str, spec: &MutantSpec) -> Result<String, String> {
    let normalized = normalize_newlines(baseline);
    if let Some(scope) = spec.scope {
        let begin = normalized
            .find(scope.start)
            .ok_or_else(|| format!("missing scope start {:?} for {}", scope.start, spec.name))?;
        let rel_end = normalized[begin..]
            .find(scope.end)
            .ok_or_else(|| format!("missing scope end {:?} for {}", scope.end, spec.name))?;
        let finish = begin + rel_end;
        let region = &normalized[begin..finish];
        let count = region.matches(spec.old).count();
        if count != spec.expected_matches {
            return Err(format!(
                "stale scoped mutation {}: expected {}, got {}",
                spec.name, spec.expected_matches, count
            ));
        }
        let full_region_count = normalized.matches(region).count();
        if full_region_count != 1 {
            return Err(format!(
                "ambiguous scoped region for {}: {full_region_count}",
                spec.name
            ));
        }
        let mutated_region = region.replace(spec.old, spec.new);
        let mut out = String::with_capacity(normalized.len() + mutated_region.len());
        out.push_str(&normalized[..begin]);
        out.push_str(&mutated_region);
        out.push_str(&normalized[finish..]);
        Ok(out)
    } else {
        let count = normalized.matches(spec.old).count();
        if count != spec.expected_matches {
            return Err(format!(
                "stale mutation {}: expected {}, got {}",
                spec.name, spec.expected_matches, count
            ));
        }
        Ok(normalized.replace(spec.old, spec.new))
    }
}

pub fn is_valid_outcome(negative: bool, returncode: i32, output: &str) -> bool {
    if negative {
        returncode != 0
            && output.contains("test result: FAILED")
            && output.contains("panicked at")
            && output.contains("assertion")
            && !output.contains("could not compile")
    } else {
        returncode == 0 && output.contains("test result: ok.")
    }
}

pub fn build_linux_test_command(
    root: &Path,
    mode: MutationMode,
    ops: &dyn MutationOps,
) -> Result<Vec<String>, String> {
    let lock = heavy_lock_path().to_string_lossy().into_owned();
    // command_core (linked by application_core) now compiles just over 1 GiB in debug.
    let bound = ops.memory_bound_prefix(root, "1536M")?;
    let mut cmd = vec![
        "flock".to_string(),
        "-s".to_string(),
        "-w".to_string(),
        "120".to_string(),
        lock,
    ];
    cmd.extend(bound);
    cmd.extend([
        "timeout".to_string(),
        "--kill-after=5s".to_string(),
        "120s".to_string(),
        "cargo".to_string(),
        "test".to_string(),
        "--offline".to_string(),
        "--lib".to_string(),
        mode.test_filter().to_string(),
        "--".to_string(),
        "--test-threads=1".to_string(),
    ]);
    Ok(cmd)
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("cannot create {}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| format!("cannot read dir entry: {e}"))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("cannot stat {}: {e}", entry.path().display()))?;
        if file_type.is_symlink() {
            return Err(format!(
                "refusing symlink in copied crate: {}",
                entry.path().display()
            ));
        }
        let dest = to.join(entry.file_name());
        if file_type.is_dir() {
            copy_tree(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), &dest).map_err(|e| {
                format!(
                    "cannot copy {} to {}: {e}",
                    entry.path().display(),
                    dest.display()
                )
            })?;
        }
    }
    Ok(())
}

pub fn prepare_isolated_crate(crate_dir: &Path, scratch_root: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(scratch_root)
        .map_err(|e| format!("cannot create scratch {}: {e}", scratch_root.display()))?;
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let work = scratch_root.join(format!(
        "mutations-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&work)
        .map_err(|e| format!("cannot create work dir {}: {e}", work.display()))?;
    copy_tree(&crate_dir.join("src"), &work.join("src"))?;
    copy_tree(&crate_dir.join("tests"), &work.join("tests"))?;
    for name in ["Cargo.toml", "Cargo.lock"] {
        fs::copy(crate_dir.join(name), work.join(name))
            .map_err(|e| format!("cannot copy {name}: {e}"))?;
    }

    let manifest_path = work.join("Cargo.toml");
    let mut manifest = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read copied Cargo.toml: {e}"))?;
    let native_dir = crate_dir
        .parent()
        .ok_or_else(|| "application_core crate has no parent directory".to_string())?;
    // Every sibling path dependency (command_core, startup, platform_host, ...) must
    // point back at the real tree: the copy lives elsewhere, so `../x` would not resolve.
    let mut siblings: Vec<String> = Vec::new();
    let mut rest = manifest.as_str();
    while let Some(at) = rest.find("path = \"../") {
        let tail = &rest[at + "path = \"../".len()..];
        let end = tail
            .find('"')
            .ok_or_else(|| "unterminated path dependency in the copied manifest".to_string())?;
        siblings.push(tail[..end].to_string());
        rest = &tail[end..];
    }
    for sibling in ["command_core", "startup"] {
        if !siblings.iter().any(|s| s == sibling) {
            return Err(format!(
                "expected path dependency path = \"../{sibling}\" in the copied manifest"
            ));
        }
    }
    siblings.sort();
    siblings.dedup();
    for sibling in &siblings {
        if sibling.contains("..") || sibling.contains('\\') {
            return Err(format!("refusing unusual path dependency ../{sibling}"));
        }
        let relative = format!("path = \"../{sibling}\"");
        let sibling_path = native_dir.join(sibling).to_string_lossy().into_owned();
        let quoted = serde_json::to_string(&sibling_path)
            .map_err(|e| format!("cannot quote path {sibling_path}: {e}"))?;
        manifest = manifest.replace(&relative, &format!("path = {quoted}"));
    }
    fs::write(&manifest_path, manifest)
        .map_err(|e| format!("cannot write rewritten Cargo.toml: {e}"))?;
    Ok(work)
}

pub fn run_mode_with_ops(
    root: &Path,
    scratch_root: &Path,
    mode: MutationMode,
    ops: &mut dyn MutationOps,
) -> Result<MutationRunResult, String> {
    let crate_dir = root.join("native/application_core");
    let work = prepare_isolated_crate(&crate_dir, scratch_root)?;
    let relative = mode.relative_source();
    let shared_source_path = crate_dir.join(relative);
    let target_source_path = work.join(relative);
    let shared_baseline_raw = fs::read_to_string(&shared_source_path)
        .map_err(|e| format!("cannot read {}: {e}", shared_source_path.display()))?;
    let baseline = normalize_newlines(&shared_baseline_raw);

    let mutants = mutants_for(mode);
    let mut variants: Vec<(String, String)> = Vec::with_capacity(mutants.len() + 2);
    variants.push(("baseline".to_string(), baseline.clone()));
    for spec in mutants {
        let mutated = apply_mutant(&baseline, spec)?;
        variants.push((spec.name.to_string(), mutated));
    }
    variants.push(("restored".to_string(), baseline.clone()));

    let available = ops.mem_available_kib()?;
    if available < MIN_MEM_AVAILABLE_KIB {
        return Err("need 4 GiB desktop reserve plus compiler allowance".to_string());
    }

    let mut run_env: BTreeMap<String, String> = env::vars().collect();
    run_env.insert(
        "CARGO_TARGET_DIR".to_string(),
        scratch_root
            .join(format!("mutation-build-{}", mode.name()))
            .to_string_lossy()
            .into_owned(),
    );
    run_env.insert("CARGO_BUILD_JOBS".to_string(), "1".to_string());

    let command = build_linux_test_command(root, mode, ops)?;
    let receipt_path = work.join("receipt.json");
    let mut rows = Vec::with_capacity(variants.len());

    for (label, source) in variants {
        fs::write(&target_source_path, &source)
            .map_err(|e| format!("cannot write variant {label}: {e}"))?;
        let (returncode, output) = ops.run_test(&command, &work, &run_env, 180)?;
        let log_name = format!("{label}.log");
        fs::write(work.join(&log_name), &output)
            .map_err(|e| format!("cannot write {log_name}: {e}"))?;
        let negative = label != "baseline" && label != "restored";
        let valid = is_valid_outcome(negative, returncode, &output);
        rows.push(MutationRow {
            name: label.clone(),
            valid,
            returncode,
            source_sha256: sha(source.as_bytes()),
            log: log_name,
        });
        let receipt_rows: Vec<Value> = rows.iter().map(MutationRow::to_json).collect();
        let receipt_json = serde_json::to_string_pretty(&receipt_rows)
            .map_err(|e| format!("cannot serialize receipt: {e}"))?;
        fs::write(&receipt_path, receipt_json)
            .map_err(|e| format!("cannot write receipt.json: {e}"))?;
        let status_word = if negative && valid {
            "RED assertion"
        } else if valid {
            "GREEN"
        } else {
            "UNEXPECTED"
        };
        println!("{label}: {status_word}");
        if !valid {
            return Err(format!(
                "not a qualified mutation outcome; inspect {}.log",
                work.join(&label).display()
            ));
        }
    }

    let current_shared = fs::read_to_string(&shared_source_path)
        .map_err(|e| format!("cannot re-read {}: {e}", shared_source_path.display()))?;
    if current_shared != shared_baseline_raw {
        return Err(
            "shared source changed during mutation run; rerun against current source".into(),
        );
    }

    println!("Evidence: {}", receipt_path.display());
    Ok(MutationRunResult {
        work_dir: work,
        receipt_path,
        rows,
    })
}

pub fn parse_mode(args: &[String]) -> Result<MutationMode, String> {
    let mut selected: Option<MutationMode> = None;
    for arg in args {
        let mode = match arg.as_str() {
            "--observation" => MutationMode::Observation,
            "--witness" => MutationMode::Witness,
            "--live" => MutationMode::Live,
            "--sharing" => MutationMode::Sharing,
            other => return Err(format!("unknown registry-mutations argument: {other}")),
        };
        if selected.replace(mode).is_some() {
            return Err("choose one mutation group".to_string());
        }
    }
    Ok(selected.unwrap_or(MutationMode::Registry))
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    let mode = parse_mode(args)?;
    let root = pure_gate::project_root();
    let scratch_root = root.join("native/application_core/target/main09");
    let mut ops = RealMutationOps;
    run_mode_with_ops(&root, &scratch_root, mode, &mut ops)?;
    Ok(())
}

pub struct RealMutationOps;

impl MutationOps for RealMutationOps {
    fn mem_available_kib(&self) -> Result<u64, String> {
        narwhal_platform_host::available_memory()
            .map(|bytes| bytes / 1024)
            .map_err(|e| format!("cannot read available memory: {e}"))
    }

    fn memory_bound_prefix(&self, root: &Path, memory_max: &str) -> Result<Vec<String>, String> {
        let forced = env::var("NARWHAL_MEMORY_BOUND").unwrap_or_default();
        let forced = forced.trim();
        let use_systemd = match forced {
            "systemd" => true,
            "rlimit" => false,
            "" => Command::new("systemd-run")
                .args(["--user", "--scope", "--quiet", "true"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success()),
            other => {
                return Err(format!(
                    "NARWHAL_MEMORY_BOUND must be one of systemd, rlimit, not {other:?}"
                ));
            }
        };
        if use_systemd {
            Ok(vec![
                "systemd-run".to_string(),
                "--user".to_string(),
                "--scope".to_string(),
                "--quiet".to_string(),
                "-p".to_string(),
                format!("MemoryMax={memory_max}"),
                "-p".to_string(),
                "MemorySwapMax=0".to_string(),
                "--".to_string(),
            ])
        } else {
            let python = pure_gate::python(root, "python3");
            Ok(vec![
                python,
                "-I".to_string(),
                root.join("spike/memory_bound.py")
                    .to_string_lossy()
                    .into_owned(),
                "--max".to_string(),
                memory_max.to_string(),
                "--".to_string(),
            ])
        }
    }

    fn run_test(
        &mut self,
        command: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> Result<(i32, String), String> {
        let (code, out, err) = pure_gate::execute(command, cwd, Some(env), None, timeout_secs)?;
        Ok((code, format!("{out}{err}")))
    }
}
