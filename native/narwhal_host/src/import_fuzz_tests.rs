//! Damaged-file import: every file format the host imports or opens, written from known
//! objects, then read back truncated (at regular steps) and with corrupted bytes. Each read
//! runs in a CHILD copy of this test binary, so a reader fault (a segfault in a C++ reader)
//! is seen as the child's death instead of killing the suite. Expected for every damaged
//! copy: a refusal by name or a partial import -- never a crash, an abort or a hang.
//! The good files still import exactly (STEP keeps its analytic faces).

use crate::app::tests::{app, typed};
use crate::authority::Authority;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CHILD_ENV: &str = "NW_IMPORT_FUZZ_FILE";
/// A damaged copy that takes longer than this to refuse counts as a hang.
const CHILD_LIMIT: Duration = Duration::from_secs(120);

/// The child side: import (and for .3dm/.narwhal also open) the file named by
/// [`CHILD_ENV`], print the outcome, exit normally. Does nothing in a normal run.
#[test]
fn import_fuzz_child() {
    let Some(path) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    let path = PathBuf::from(path);
    let mut a = Authority::new().unwrap();
    let imported = a.import_message(&path);
    println!("FUZZ-IMPORT {:?}", imported.as_ref().map(|_| ()));
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if ext == "3dm" || ext == "narwhal" {
        let opened = Authority::open(&path);
        println!(
            "FUZZ-OPEN {:?}",
            opened.as_ref().map(|_| ()).map_err(|e| e.clone())
        );
    }
}

/// How a child read of one file ended: `None` when it refused or imported, else the fault.
fn run_child(path: &Path) -> Option<String> {
    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe)
        .args([
            "--exact",
            "import_fuzz_tests::import_fuzz_child",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(CHILD_ENV, path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return if status.success() {
                None
            } else {
                Some(format!("{status}"))
            };
        }
        if start.elapsed() > CHILD_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            return Some("hang".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// xorshift64: deterministic corruption positions and bytes.
fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// Truncations at `steps` regular cuts, plus byte corruptions of growing size, plus a
/// zeroed block in the middle.
fn damaged(good: &[u8], steps: usize, corruptions: usize) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let step = (good.len() / steps).max(1);
    let mut at = step;
    while at < good.len() {
        out.push((format!("cut{at}"), good[..at].to_vec()));
        at += step;
    }
    let mut seed = 0x9e37_79b9_7f4a_7c15u64 ^ good.len() as u64;
    for k in 0..corruptions {
        let mut bad = good.to_vec();
        for _ in 0..=(k % 16) * 4 {
            let i = (next(&mut seed) as usize) % bad.len();
            bad[i] = next(&mut seed) as u8;
        }
        out.push((format!("flip{k}"), bad));
    }
    let mut zero = good.to_vec();
    let (a, b) = (
        good.len() / 3,
        (2 * good.len() / 3).min(good.len() / 3 + 4096),
    );
    zero[a..b].fill(0);
    out.push(("zero".into(), zero));
    out
}

/// Every import format, from known exact solids and curves: a damaged copy never crashes
/// the reader. Reports the fault count per format; asserts zero.
#[cfg(feature = "exact")]
#[test]
fn damaged_imports_are_refused_never_a_crash() {
    if std::env::var_os(CHILD_ENV).is_some() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("nw-import-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = app();
    typed(&mut a, "Box\n0,0,0\n3,2,0\n4\n");
    typed(&mut a, "Cylinder\n10,1,0\n1.5\n6\n");
    let solids: Vec<_> = a
        .scene
        .doc
        .objects
        .iter()
        .map(|o| narwhal_host_document::Id(o.id))
        .collect();
    typed(&mut a, "Line\n30,0,0\n32,2,0\n");
    typed(&mut a, "Line\n40,0,0\n45,3,0\n");
    let curves: Vec<_> = a.scene.doc.objects[solids.len()..]
        .iter()
        .map(|o| narwhal_host_document::Id(o.id))
        .collect();
    assert_eq!((solids.len(), curves.len()), (2, 2));
    let auth = a.history.authority.as_mut().unwrap();
    let mut files: Vec<PathBuf> = Vec::new();
    for ext in ["step", "3dm", "stl", "obj"] {
        let p = dir.join(format!("solids.{ext}"));
        auth.export(&solids, &p).unwrap();
        files.push(p);
    }
    for ext in ["dxf", "svg"] {
        let p = dir.join(format!("curves.{ext}"));
        auth.export(&curves, &p).unwrap();
        files.push(p);
    }
    let p = dir.join("solids.narwhal");
    auth.save(&p).unwrap();
    files.push(p);

    // The good STEP file still imports exactly: a box of planes and a true cylinder.
    let mut fresh = Authority::new().unwrap();
    assert_eq!(fresh.import(&files[0]).unwrap(), 2);
    let ids = fresh.doc.object_ids();
    let mut summaries: Vec<String> = ids
        .iter()
        .map(|id| fresh.doc.exact_solid_summary(*id).unwrap())
        .collect();
    summaries.sort();
    assert_eq!(
        summaries,
        [
            "3 faces: Plane 2, Cylinder 1, closed",
            "6 faces: Plane 6, closed"
        ]
    );

    let mut report = Vec::new();
    let mut faults = Vec::new();
    for good in &files {
        assert_eq!(run_child(good), None, "{}: the good file", good.display());
        let bytes = std::fs::read(good).unwrap();
        let ext = good.extension().unwrap().to_str().unwrap().to_string();
        let variants = damaged(&bytes, 24, 24);
        let mut bad = 0;
        for (name, data) in &variants {
            let p = dir.join(format!("{name}.{ext}"));
            std::fs::write(&p, data).unwrap();
            if let Some(fault) = run_child(&p) {
                bad += 1;
                faults.push(format!("{ext} {name}: {fault}"));
            }
            let _ = std::fs::remove_file(&p);
        }
        report.push(format!("{ext}: {bad}/{} faults", variants.len()));
    }
    eprintln!("IMPORT-FUZZ {}", report.join("; "));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(faults.is_empty(), "{report:?}\n{faults:#?}");
}
