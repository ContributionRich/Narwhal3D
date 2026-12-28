// SPDX-License-Identifier: GPL-3.0-or-later
//! Supervised exact replay: the recipes geometry_core builds only under a memory/time
//! supervisor (`REPLAY_FLAG_SUPERVISED`: Cap closure trees and drafted extrusions) run in a
//! private worker process, never in the host. This is the native host's counterpart of the
//! Blender app's `cap_worker.py` (`native_replay` mode): the same Rust supervisor
//! (`narwhal-converter-supervisor --serve`) and lease (`application_core::run_leased`),
//! with this binary itself as the worker (`--geometry-worker`). There is no in-process
//! fallback: without a supervisor the recipe is refused by name.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// MEASURED `cap_worker.py`: TIMEOUT 30 s, MEMORY_MIB 4096, MAX_INPUT 32 MiB.
const TIMEOUT_MS: u64 = 30_000;
const MEMORY_MIB: u64 = 4096;
const MAX_INPUT: usize = 32 * 1024 * 1024;
/// geometry_core `REPLAY_FLAG_SUPERVISED`.
pub const REPLAY_FLAG_SUPERVISED: u32 = 1;
pub const WORKER_ARG: &str = "--geometry-worker";

/// Whether geometry_core replays `recipe` only under a supervisor: a `cap` node or an
/// `extrusion` with a non-zero draft anywhere in the tree.
pub fn needs_supervision(recipe: &str) -> bool {
    fn walk(v: &Value) -> bool {
        match v {
            Value::Object(m) => {
                let kind = m.get("kind").and_then(Value::as_str);
                let drafted = kind == Some("extrusion")
                    && match m.get("draft") {
                        None | Some(Value::Null) => false,
                        Some(Value::Bool(b)) => *b,
                        Some(d) => d.as_f64() != Some(0.0),
                    };
                kind == Some("cap") || drafted || m.values().any(walk)
            }
            Value::Array(a) => a.iter().any(walk),
            _ => false,
        }
    }
    (recipe.contains("\"cap\"") || recipe.contains("\"draft\""))
        && serde_json::from_str::<Value>(recipe).is_ok_and(|v| walk(&v))
}

fn executable(p: &Path) -> bool {
    p.is_file()
}

/// `converter_process._supervisor`: `NARWHAL_CONVERTER_SUPERVISOR`, else beside this
/// executable, else the repository's runtime / artifacts copies.
fn supervisor() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NARWHAL_CONVERTER_SUPERVISOR") {
        let p = PathBuf::from(p);
        return executable(&p).then_some(p);
    }
    let name = format!(
        "narwhal-converter-supervisor{}",
        std::env::consts::EXE_SUFFIX
    );
    let exe = std::env::current_exe().ok()?;
    let mut candidates: Vec<PathBuf> = exe
        .ancestors()
        .skip(1)
        .take(3)
        .map(|d| d.join(&name))
        .collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    candidates.push(root.join("runtime/linux-x86_64/bin").join(&name));
    candidates.push(
        root.join("artifacts/converter-supervisor/linux-x86_64")
            .join(&name),
    );
    candidates.into_iter().find(|p| executable(p))
}

/// This host's executable (the worker): `NARWHAL_GEOMETRY_WORKER`, the running binary when
/// it is the host, else the host binary beside a test harness (`target/<profile>/deps/..`).
fn worker() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NARWHAL_GEOMETRY_WORKER") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    // file_stem: the Windows host is `narwhal-host.exe`
    if exe.file_stem()? == "narwhal-host" || exe.file_stem()? == "narwhal_host" {
        return Some(exe);
    }
    let dir = exe.parent()?;
    let dir = if dir.ends_with("deps") {
        dir.parent()?
    } else {
        dir
    };
    ["narwhal-host", "narwhal_host"]
        .iter()
        .map(|n| dir.join(format!("{n}{}", std::env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())
}

/// Why no worker was found, and the remedy: a `cargo test --lib` run builds no
/// `narwhal-host` binary, so a test harness finds none beside it unless the same
/// profile and features were built (`cargo build --bins`) into the same target.
fn worker_missing() -> String {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|e| {
            let d = e.parent()?;
            Some(
                if d.ends_with("deps") { d.parent()? } else { d }
                    .display()
                    .to_string(),
            )
        })
        .unwrap_or_default();
    format!(
        "the supervised geometry worker executable was not found (no narwhal-host in \
         {beside}; build it with the same profile and features via `cargo build --bins`, \
         or set NARWHAL_GEOMETRY_WORKER)"
    )
}

/// MEASURED nothing: OURS. A file import may be large and slow, so its worker gets more
/// time and memory than a recipe replay; a damaged file still ends only that worker.
const IMPORT_TIMEOUT_MS: u64 = 300_000;
const IMPORT_MEMORY_MIB: u64 = 8192;
/// OURS: the largest exact result an import worker may hand back.
const MAX_IMPORT_RESULT: usize = 1 << 30;

/// One request to the worker: the files `request` writes into a private directory, the
/// result file the worker writes there, and its size limit.
fn run(
    what: &str,
    timeout_ms: u64,
    memory_mib: u64,
    request: &[(&str, &[u8])],
    result: &str,
    max_result: usize,
) -> Result<Vec<u8>, String> {
    let supervisor = supervisor().ok_or(format!(
        "{what} needs the geometry supervisor (narwhal-converter-supervisor), which was not found"
    ))?;
    let worker = worker().ok_or_else(worker_missing)?;
    let dir = std::env::temp_dir().join(format!(
        "narwhal-geometry-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let out = (|| -> Result<Vec<u8>, String> {
        for (name, bytes) in request {
            std::fs::write(dir.join(name), bytes).map_err(|e| e.to_string())?;
        }
        // The supervisor clears the environment: pass only what the worker needs to load.
        let environment: BTreeMap<String, String> = ["LD_LIBRARY_PATH", "NARWHAL_OCCT_LIB_DIR"]
            .iter()
            .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
            .collect();
        narwhal_application_core::run_leased(
            &supervisor.to_string_lossy(),
            timeout_ms,
            memory_mib,
            environment,
            vec![worker.to_string_lossy().into_owned(), WORKER_ARG.into()],
            &dir.to_string_lossy(),
        )?;
        let out = std::fs::read(dir.join(result)).map_err(|e| e.to_string())?;
        if out.is_empty() || out.len() > max_result {
            return Err("the result size is out of range".into());
        }
        Ok(out)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// Replays `recipe` in the supervised worker; its exact BinTools bytes.
pub fn replay(recipe: &str) -> Result<Vec<u8>, String> {
    if recipe.len() > MAX_INPUT {
        return Err("supervised replay: the recipe is too large".into());
    }
    run(
        "exact Cap / tapered extrusion",
        TIMEOUT_MS,
        MEMORY_MIB,
        &[("recipe.json", recipe.as_bytes())],
        "result.brep",
        MAX_INPUT,
    )
    .map_err(|e| format!("supervised replay: {e}"))
}

/// The pieces a worker hands back: a u32 count, then each piece as a u64 length and its
/// bytes (little-endian).
fn pack_pieces(pieces: &[Vec<u8>]) -> Vec<u8> {
    let mut out = (pieces.len() as u32).to_le_bytes().to_vec();
    for p in pieces {
        out.extend_from_slice(&(p.len() as u64).to_le_bytes());
        out.extend_from_slice(p);
    }
    out
}

fn unpack_pieces(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let n = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    let mut at = 4usize;
    let mut out = Vec::new();
    for _ in 0..n {
        let len = u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?);
        at += 8;
        let len = usize::try_from(len).ok()?;
        out.push(bytes.get(at..at.checked_add(len)?)?.to_vec());
        at += len;
    }
    (at == bytes.len()).then_some(out)
}

/// The OCCT STEP read ([`narwhal_host_document::read_step_pieces`]) in the supervised
/// worker: a reader fault, a hang or a runaway allocation on a damaged file ends that
/// worker and is refused by name here; the app keeps running. There is no in-process
/// fallback.
pub fn step_import(path: &Path, unit: &str) -> Result<Vec<Vec<u8>>, String> {
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let text = path
        .to_str()
        .ok_or("refused: the STEP file path is not text")?;
    let request = serde_json::json!({"path": text, "unit": unit}).to_string();
    let bytes = run(
        "STEP import",
        IMPORT_TIMEOUT_MS,
        IMPORT_MEMORY_MIB,
        &[("step.json", request.as_bytes())],
        "pieces.bin",
        MAX_IMPORT_RESULT,
    )
    .map_err(|e| format!("refused: the STEP file could not be read ({e})"))?;
    unpack_pieces(&bytes).ok_or_else(|| "refused: the STEP reader returned malformed pieces".into())
}

/// One worker request: a STEP read when the directory holds `step.json`, else a replay.
fn serve_one(dir: &Path) -> Result<(), String> {
    if let Ok(request) = std::fs::read(dir.join("step.json")) {
        let v: Value = serde_json::from_slice(&request).map_err(|e| e.to_string())?;
        let path = v["path"].as_str().ok_or("step.json: no path")?;
        let unit = v["unit"].as_str().ok_or("step.json: no unit")?;
        let pieces = narwhal_host_document::read_step_pieces(Path::new(path), unit)
            .map_err(|e| e.message().to_string())?;
        return std::fs::write(dir.join("pieces.bin"), pack_pieces(&pieces))
            .map_err(|e| e.to_string());
    }
    let recipe = std::fs::read_to_string(dir.join("recipe.json")).map_err(|e| e.to_string())?;
    let bytes = crate::exact::replay_flags(&recipe, REPLAY_FLAG_SUPERVISED)?;
    std::fs::write(dir.join("result.brep"), bytes).map_err(|e| e.to_string())
}

/// The worker loop (`narwhal-host --geometry-worker`): one request directory per stdin
/// line, one `{"ok": ..}` reply line each; any failure ends the worker (MEASURED
/// `cap_worker._serve`: a refused input never shares a worker with a later request).
pub fn serve() -> ! {
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let dir = PathBuf::from(line.trim_end());
        let done = serve_one(&dir);
        let reply = match &done {
            Ok(()) => serde_json::json!({"ok": true}),
            Err(e) => {
                serde_json::json!({"ok": false, "error": e.chars().take(1500).collect::<String>()})
            }
        };
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
        if done.is_err() {
            std::process::exit(1);
        }
    }
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing worker says where it looked and how to build one (a `--lib` run builds
    /// no host binary: eight exact tests failed with only "not found").
    #[test]
    fn a_missing_worker_names_the_directory_and_the_remedy() {
        let m = worker_missing();
        let exe = std::env::current_exe().unwrap();
        let dir = exe.parent().unwrap().parent().unwrap();
        assert!(m.contains(&dir.display().to_string()), "{m}");
        assert!(m.contains("cargo build --bins"), "{m}");
        assert!(m.contains("NARWHAL_GEOMETRY_WORKER"), "{m}");
    }

    #[test]
    fn supervision_is_needed_only_for_cap_and_draft() {
        assert!(needs_supervision(r#"{"kind":"cap","a":{"kind":"box"}}"#));
        assert!(needs_supervision(
            r#"{"kind":"boolean","a":{"kind":"extrusion","draft":5},"b":{}}"#
        ));
        assert!(!needs_supervision(r#"{"kind":"extrusion","draft":0}"#));
        assert!(!needs_supervision(r#"{"kind":"box","name":"cap"}"#));
    }

    #[test]
    fn worker_pieces_round_trip_and_refuse_damage() {
        let pieces = vec![b"abc".to_vec(), Vec::new(), vec![7; 300]];
        let packed = pack_pieces(&pieces);
        assert_eq!(unpack_pieces(&packed), Some(pieces));
        assert_eq!(unpack_pieces(&packed[..packed.len() - 1]), None);
        let mut longer = packed.clone();
        longer.push(0);
        assert_eq!(unpack_pieces(&longer), None);
        assert_eq!(unpack_pieces(&[1, 0, 0]), None);
    }
}
