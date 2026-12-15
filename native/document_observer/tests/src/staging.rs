//! Observer packaging admission for the qualification tools.
//!
//! The admission and staging logic lives in one place, `narwhal-source-tools`
//! (`windows_assemble::{validate_observer_for_sdk, stage_observer_for_sdk}`), which
//! the release assemblers use as well. This module only re-exports it under the
//! names the qualify/lifetime/gate tools and their contract tests use.

use narwhal_source_tools::windows_assemble as release;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub use release::OBSERVER_SDIST as SDIST_SHA256;
pub const HOST_LINUX_X86_64: &str = release::OBSERVER_HOSTS[0].1;
pub const HOST_WINDOWS_X86_64: &str = release::OBSERVER_HOSTS[1].1;
pub const SNAPSHOT_HOST_LINUX_X86_64: &str = release::OBSERVER_SNAPSHOT_HOST.1;
pub const LIFETIME_CHECKS: &[(&str, &str)] = &release::OBSERVER_LIFETIME_CHECKS;
pub use release::OBSERVER_COMPACT_RESOURCE_CONTRACT as COMPACT_RESOURCE_CONTRACT;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageResult {
    pub sha256: String,
    pub qualification: String,
}

impl StageResult {
    pub fn to_json(&self) -> Value {
        serde_json::json!({"sha256": self.sha256, "qualification": self.qualification})
    }
}

pub fn hosts() -> BTreeMap<&'static str, &'static str> {
    release::OBSERVER_HOSTS.into_iter().collect()
}

pub fn libraries() -> BTreeMap<&'static str, &'static str> {
    release::OBSERVER_HOSTS
        .iter()
        .map(|(platform, _)| (*platform, release::observer_library(platform)))
        .collect()
}

pub fn cores() -> BTreeMap<&'static str, &'static str> {
    release::OBSERVER_HOSTS
        .iter()
        .map(|(platform, _)| (*platform, release::observer_core(platform)))
        .collect()
}

pub fn selected_host(platform: &str, sdk_source: &str) -> Result<&'static str, String> {
    release::observer_selected_host(platform, sdk_source)
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    narwhal_source_tools::windows_release::sha256_file(path)
}

pub fn lifetime_checks_json() -> Value {
    Value::Object(
        LIFETIME_CHECKS
            .iter()
            .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
            .collect::<Map<_, _>>(),
    )
}

pub fn compact_source_paths(source_root: &Path) -> Result<Vec<String>, String> {
    release::observer_compact_source_paths(source_root)
}

pub fn validate(
    source_root: &Path,
    native_directory: &Path,
    platform: &str,
    observer_directory: Option<&Path>,
    core_path: Option<&Path>,
    sdk_source: &str,
) -> Result<(PathBuf, Value), String> {
    release::validate_observer_for_sdk(
        source_root,
        native_directory,
        platform,
        observer_directory,
        core_path,
        sdk_source,
    )
}

pub fn stage(
    source_root: &Path,
    native_directory: &Path,
    app_root: &Path,
    platform: &str,
    observer_directory: Option<&Path>,
    core_path: Option<&Path>,
    sdk_source: &str,
) -> Result<StageResult, String> {
    let record = release::stage_observer_for_sdk(
        source_root,
        native_directory,
        app_root,
        platform,
        observer_directory,
        core_path,
        sdk_source,
    )?;
    let field = |key: &str| {
        record[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("observer stage record lacks {key}"))
    };
    Ok(StageResult {
        sha256: field("sha256")?,
        qualification: field("qualification")?,
    })
}
