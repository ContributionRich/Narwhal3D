// SPDX-License-Identifier: GPL-3.0-or-later
//! Launch the installed runtime and ask that process for its host-core ABI version.
//!
//! An installed candidate holds the executable only. Its shared libraries, Python and scripts
//! come from the build's runtime tree (`<tree>/lib` and `<tree>/5.2`), named by the caller.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::install::qualify_installed_candidate;
use crate::provenance::{ExpectedIdentity, PackagingError, HOST_CORE_ABI_VERSION};

const PROBE_TAG: &str = "NARWHAL_RUNTIME_PROBE";
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(180);
/// `host_core.h` `NH_MALFORMED` and `NH_VERSION_MISMATCH`.
const NH_MALFORMED: i32 = 1;
const NH_VERSION_MISMATCH: i32 = 2;

fn failed(detail: impl Into<String>) -> PackagingError {
    PackagingError::IncompatibleArtifact(format!("installed runtime launch: {}", detail.into()))
}

/// Calls `nh_scene_publish_mesh` in the running executable with an empty result record. The
/// entry point checks the record's version, then its size, before it does anything else, so a
/// record of this ABI version is "malformed" and one of any other version is a mismatch.
fn probe_script() -> String {
    format!(
        "import ctypes as c\n\
         f = c.CDLL(None).nh_scene_publish_mesh\n\
         f.argtypes, f.restype = [c.c_void_p, c.c_void_p], c.c_int32\n\
         call = lambda version: f(None, c.byref((c.c_uint32 * 1024)(version, 0)))\n\
         print('\\n{PROBE_TAG}', call({HOST_CORE_ABI_VERSION}), call({}), flush=True)\n",
        HOST_CORE_ABI_VERSION + 1
    )
}

/// Check the line the probe printed.
pub fn check_probe_output(stdout: &str) -> Result<u32, PackagingError> {
    let mut lines = stdout
        .lines()
        .filter_map(|line| line.strip_prefix(PROBE_TAG));
    let (Some(line), None) = (lines.next(), lines.next()) else {
        return Err(failed("the probe did not report exactly once"));
    };
    let codes: Vec<i32> = line
        .split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect();
    if codes == [NH_MALFORMED, NH_VERSION_MISMATCH] {
        Ok(HOST_CORE_ABI_VERSION)
    } else {
        Err(failed(format!(
            "host-core ABI {HOST_CORE_ABI_VERSION} was not accepted (probe reported{line})"
        )))
    }
}

/// Run `binary` in the background with the probe, with its support files from `runtime_tree`.
pub fn probe_runtime(binary: &Path, runtime_tree: &Path) -> Result<u32, PackagingError> {
    let libraries = runtime_tree.join("lib");
    let resources = runtime_tree.join("5.2");
    for dir in [&libraries, &resources] {
        if !dir.is_dir() {
            return Err(PackagingError::MissingArtifact(format!(
                "runtime tree directory {}",
                dir.display()
            )));
        }
    }
    let home = std::env::temp_dir().join(format!("narwhal-runtime-probe-{}", std::process::id()));
    fs::create_dir_all(&home).map_err(|e| PackagingError::Io(e.to_string()))?;
    let result = run(Command::new(binary)
        .args(["-b", "--factory-startup", "--python-exit-code", "1"])
        .arg("--python-expr")
        .arg(probe_script())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("LD_LIBRARY_PATH", &libraries)
        .env("BLENDER_SYSTEM_RESOURCES", &resources)
        .env("BLENDER_USER_RESOURCES", &home));
    let _ = fs::remove_dir_all(&home);
    check_probe_output(&result?)
}

fn run(command: &mut Command) -> Result<String, PackagingError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| failed(format!("cannot start: {e}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| failed("no output pipe"))?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let deadline = Instant::now() + LAUNCH_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(match other {
                    Err(e) => e.to_string(),
                    _ => format!("no exit within {} s", LAUNCH_TIMEOUT.as_secs()),
                }));
            }
        }
    };
    if !status.success() {
        return Err(failed(status.to_string()));
    }
    let bytes = reader
        .join()
        .map_err(|_| failed("output reader stopped"))?
        .map_err(|e| failed(e.to_string()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Qualify the installed candidate offline, then launch it. Returns the ABI version the
/// running installed executable accepted.
pub fn launch_installed_candidate(
    root: &Path,
    runtime_tree: &Path,
    expected: &ExpectedIdentity,
) -> Result<u32, PackagingError> {
    qualify_installed_candidate(root, expected)?;
    probe_runtime(&root.join("current/bin/blender"), runtime_tree)
}
