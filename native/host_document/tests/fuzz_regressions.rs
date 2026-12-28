// SPDX-License-Identifier: GPL-3.0-or-later
//! Reproducers found by `examples/fuzz_3dm.rs` (#1267). Each must be refused quickly, in little
//! memory and without a crash. A reproducer is opened in a child process (this test
//! binary again), so a crash of the unfixed reader is one failed test.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::{testing, Document};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CHILD_FILE: &str = "NARWHAL_FUZZ_REGRESSION_FILE";
const CHILD_XML: &str = "NARWHAL_FUZZ_REGRESSION_XML_LEVELS";
const OPENED: &str = "reproducer: opened";
const REFUSED: &str = "reproducer: refused";
/// Every reproducer is smaller than 100 KB. Both limits are needed: a damaged count is a failed
/// allocation (and a crash after it) under the small one, and a long wait under the large one.
const MEMORY_LIMITS_KIB: [u32; 2] = [1024 * 1024, 4 * 1024 * 1024];
const STACK_BYTES: &str = "524288";
const TIME_LIMIT: Duration = Duration::from_secs(3);

fn reproducer(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/fuzz")
        .join(name)
}

/// The child half: does nothing in an ordinary test run.
#[test]
fn child_opens_one_file() {
    if let Ok(levels) = std::env::var(CHILD_XML) {
        let read = testing::reads_nested_xml(levels.parse().unwrap()).unwrap();
        println!("{}", if read { OPENED } else { REFUSED });
        return;
    }
    let Some(file) = std::env::var_os(CHILD_FILE) else {
        return;
    };
    match Document::open_3dm(Path::new(&file)) {
        Ok(doc) => {
            for object in doc.objects() {
                let _ = doc.geometry_archive(object.id);
            }
            println!("{OPENED}");
        }
        Err(e) => println!("{REFUSED}: {e}"),
    }
}

fn open_in_child(file: &Path) -> bool {
    assert!(file.is_file(), "missing reproducer {}", file.display());
    in_child(CHILD_FILE, file)
}

/// Runs `child_opens_one_file` in a limited child process with `key` = `value`. Returns whether
/// the input was opened (else refused); panics on a crash, on the time limit and when the
/// memory limit is exceeded.
fn in_child(key: &str, value: &Path) -> bool {
    let results = MEMORY_LIMITS_KIB.map(|limit| in_limited_child(key, value, limit));
    assert_eq!(results[0], results[1], "{}", value.display());
    results[0]
}

fn in_limited_child(key: &str, value: &Path, memory_limit_kib: u32) -> bool {
    let exe = std::env::current_exe().unwrap();
    let mut command = if cfg!(unix) {
        let mut c = Command::new("sh");
        c.arg("-c")
            .arg(format!(
                "ulimit -c 0; ulimit -v {memory_limit_kib}; exec \"$0\" \"$@\""
            ))
            .arg(exe);
        c
    } else {
        Command::new(exe)
    };
    let start = Instant::now();
    let mut child = command
        .args(["--exact", "child_opens_one_file", "--nocapture"])
        .args(["--test-threads", "1"])
        .env(key, value)
        // A small stack: a recursion without a limit overflows it early.
        .env("RUST_MIN_STACK", STACK_BYTES)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > TIME_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{} took more than {TIME_LIMIT:?}", value.display());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}: {}\n{}",
        value.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let opened = text.contains(OPENED);
    assert!(opened || text.contains(REFUSED), "no result:\n{text}");
    opened
}

/// All files in tests/data/fuzz: a new reproducer needs no code here. Each must be refused: an
/// opened document without its damaged object is a loss of data.
#[test]
fn every_reproducer_is_refused_within_the_limits() {
    if !require_opennurbs() {
        return;
    }
    let mut files: Vec<_> = std::fs::read_dir(reproducer(""))
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|f| f.extension().is_some_and(|e| e == "3dm"))
        .collect();
    files.sort();
    assert!(files.len() >= 8, "reproducers missing: {files:?}");
    let failed: Vec<_> = files
        .iter()
        .filter(|f| !std::panic::catch_unwind(|| open_in_child(f)).is_ok_and(|opened| !opened))
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Objects in objects: each level is a recursive call in openNURBS, so a small file with
/// thousands of levels overflowed the stack. A few levels must still open.
#[test]
fn deeply_nested_objects_are_refused() {
    if !require_opennurbs() {
        return;
    }
    let scratch = Scratch::new("nested");
    let write = |levels: u16| {
        let file = scratch.file(&format!("nested-{levels}.3dm"));
        let path = file.clone();
        // The writer is recursive too: it gets a large stack.
        std::thread::Builder::new()
            .stack_size(512 << 20)
            .spawn(move || testing::write_nested_fixture(&path, levels).unwrap())
            .unwrap()
            .join()
            .unwrap();
        file
    };
    assert!(open_in_child(&write(20)), "20 levels were refused");
    let deep = write(4000);
    assert!(!open_in_child(&deep), "4000 levels were opened");
}

/// The same for XML nodes, the form of the render settings in a document.
#[test]
fn deeply_nested_xml_is_refused() {
    if !require_opennurbs() {
        return;
    }
    assert!(in_child(CHILD_XML, Path::new("20")), "20 levels refused");
    assert!(
        !in_child(CHILD_XML, Path::new("20000")),
        "20000 levels read"
    );
}
