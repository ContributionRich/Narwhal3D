// SPDX-License-Identifier: GPL-3.0-or-later
//! Supervised exact replay: the recipes geometry_core builds only under a memory/time
//! supervisor (`REPLAY_FLAG_SUPERVISED`: Cap closure trees and drafted extrusions) run in a
//! private worker process, never in the host. This is the native host's counterpart of the
//! Blender app's `cap_worker.py` (`native_replay` mode): the same Rust supervisor
//! (`narwhal-converter-supervisor --serve`) and lease (`application_core::run_leased`),
//! with this binary itself as the worker (`--geometry-worker`). There is no in-process
//! fallback: without a supervisor the recipe is refused by name.
//!
//! IGES files (#970) are read by the same worker: OCCT's reader may fault on a damaged file,
//! and a fault, a deadline or the memory limit there is a refusal here.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// MEASURED `cap_worker.py`: TIMEOUT 30 s, MEMORY_MIB 4096, MAX_INPUT 32 MiB.
const TIMEOUT_MS: u64 = 30_000;
const MEMORY_MIB: u64 = 4096;
const MAX_INPUT: usize = 32 * 1024 * 1024;
/// OURS. Shorter in the unit tests: some damaged files are read without end.
const IGES_TIMEOUT_MS: u64 = if cfg!(test) { 10_000 } else { 120_000 };
const IGES_MEMORY_MIB: u64 = 8192;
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

/// Replays `recipe` in the supervised worker; its exact BinTools bytes.
pub fn replay(recipe: &str) -> Result<Vec<u8>, String> {
    if recipe.len() > MAX_INPUT {
        return Err("supervised replay: the recipe is too large".into());
    }
    leased(
        "exact Cap / tapered extrusion",
        (TIMEOUT_MS, MEMORY_MIB),
        |dir| std::fs::write(dir.join("recipe.json"), recipe),
        |dir| {
            let out = std::fs::read(dir.join("result.brep")).map_err(|e| e.to_string())?;
            if out.is_empty() || out.len() > MAX_INPUT {
                return Err("supervised replay: the result size is out of range".into());
            }
            Ok(out)
        },
    )
    .map_err(|e| format!("supervised replay: {e}"))
}

/// Runs one request in the worker: `input` fills the request directory, `output` reads the
/// result from it.
fn leased(
    what: &str,
    (timeout_ms, memory_mib): (u64, u64),
    input: impl FnOnce(&Path) -> std::io::Result<()>,
    output: impl FnOnce(&Path) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let supervisor = supervisor().ok_or_else(|| {
        format!(
            "{what} needs the geometry supervisor \
             (narwhal-converter-supervisor), which was not found"
        )
    })?;
    let worker = worker().ok_or("the supervised geometry worker executable was not found")?;
    let dir = std::env::temp_dir().join(format!(
        "narwhal-geometry-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let result = (|| -> Result<Vec<u8>, String> {
        input(&dir).map_err(|e| e.to_string())?;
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
        output(&dir)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// `host_document`'s IGES reader ([`narwhal_host_document::IgesReader`]) in the supervised
/// worker: a file OCCT faults on, there or in the display of what was read, is refused.
pub fn read_iges(path: &Path, unit_mm: f64) -> Result<Vec<u8>, String> {
    leased(
        "reading IGES",
        (IGES_TIMEOUT_MS, IGES_MEMORY_MIB),
        |dir| {
            // A copy: the worker reads one fixed name, whatever bytes are in the path.
            std::fs::copy(path, dir.join(IGES_INPUT))?;
            std::fs::write(dir.join("unit_mm"), unit_mm.to_string())
        },
        |dir| std::fs::read(dir.join("result.iges")).map_err(|e| e.to_string()),
    )
    .map_err(|e| iges_refusal(&e))
}

const IGES_INPUT: &str = "input.igs";

/// The reason to show for a failed lease: geometry_core's own refusal as it stands, else what
/// ended the worker.
fn iges_refusal(error: &str) -> String {
    if error == "cap_timeout" || error == "cap_supervisor_timeout" {
        return format!(
            "the file is damaged or too large: it was not read within {} s",
            IGES_TIMEOUT_MS / 1000
        );
    }
    match error.strip_prefix("cap_worker_refused: ") {
        Some(own) if serde_json::from_str::<Value>(own).is_ok_and(|v| v["reason"].is_string()) => {
            own.into()
        }
        Some(why) => {
            format!("the file is damaged or too large: the IGES reader stopped on it ({why})")
        }
        None => error.into(),
    }
}

/// The worker's side of [`read_iges`].
fn serve_iges(dir: &Path) -> Result<(), String> {
    use narwhal_host_document as hd;
    let unit = std::fs::read_to_string(dir.join("unit_mm")).map_err(|e| e.to_string())?;
    let unit = unit.parse().map_err(|_| "bad length unit")?;
    let packed = hd::iges_read(&dir.join(IGES_INPUT), unit)?;
    // What the host does next with the pieces, done here first: a damaged shape that OCCT
    // can write may still end the process when it is measured or meshed.
    let shown = hd::Document::new()
        .and_then(|d| d.iges_document(Path::new(IGES_INPUT), &|_, _| Ok(packed.clone())));
    if let Ok(doc) = shown {
        let _ = crate::authority::display_cache(&doc);
        for master in doc.objects().filter_map(|o| o.master.as_ref()) {
            let bound = |i: usize| master.summary["bounds"][i].as_f64().unwrap_or(0.0);
            let size = (0..3).map(|i| bound(i + 3) - bound(i)).fold(1e-3, f64::max);
            let source = crate::exact::Source::Master(master.bintools.to_vec());
            let _ = crate::exact::tessellate("", &source, size / 1000.0);
        }
    }
    std::fs::write(dir.join("result.iges"), packed).map_err(|e| e.to_string())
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
        let done = (|| -> Result<(), String> {
            if dir.join(IGES_INPUT).exists() {
                return serve_iges(&dir);
            }
            let recipe =
                std::fs::read_to_string(dir.join("recipe.json")).map_err(|e| e.to_string())?;
            let bytes = crate::exact::replay_flags(&recipe, REPLAY_FLAG_SUPERVISED)?;
            std::fs::write(dir.join("result.brep"), bytes).map_err(|e| e.to_string())
        })();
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
    fn an_iges_refusal_names_its_reason() {
        let own = r#"{"object":null,"reason":"it could not be read as IGES"}"#;
        assert_eq!(iges_refusal(&format!("cap_worker_refused: {own}")), own);
        assert_eq!(
            iges_refusal("cap_worker_refused: signal 11"),
            "the file is damaged or too large: the IGES reader stopped on it (signal 11)"
        );
        assert!(iges_refusal("cap_timeout").ends_with("within 10 s"));
        assert_eq!(iges_refusal("no supervisor"), "no supervisor");
    }
}
