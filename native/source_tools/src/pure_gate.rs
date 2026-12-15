//! Pure-core qualification: Rust owns process bounds, build order, evidence and reports.
use crate::*;
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
pub fn metadata() -> Value {
    serde_json::from_str(include_str!("pure_gate_config.json")).expect("pure gate metadata")
}
pub fn project_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}
fn environment(v: &Value) -> Option<BTreeMap<String, String>> {
    v.as_object().map(|m| {
        m.iter()
            .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.into())))
            .collect()
    })
}
/// Bounded process group, drained pipes, bounded diagnostics; never waits for interactive input.
fn terminate(child: &mut std::process::Child) {
    #[cfg(unix)]
    unsafe {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        kill(-(child.id() as i32), 9);
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &child.id().to_string()])
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}
pub fn execute(
    args: &[String],
    cwd: &Path,
    env: Option<&BTreeMap<String, String>>,
    input: Option<&[u8]>,
    seconds: u64,
) -> Result<(i32, String, String), String> {
    if args.is_empty() {
        return Err("empty command".into());
    }
    let mut command = Command::new(&args[0]);
    command
        .args(&args[1..])
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(env) = env {
        command.env_clear().envs(env);
    }
    command.env("GIT_EDITOR", "true");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run {:?}: {e}", args[0]))?;
    let (send, receive) = std::sync::mpsc::channel();
    for (kind, pipe) in [
        (
            0,
            Box::new(child.stdout.take().unwrap()) as Box<dyn Read + Send>,
        ),
        (
            1,
            Box::new(child.stderr.take().unwrap()) as Box<dyn Read + Send>,
        ),
    ] {
        let send = send.clone();
        thread::spawn(move || {
            let mut b = Vec::new();
            let result = pipe
                .take(8 * 1024 * 1024 + 1)
                .read_to_end(&mut b)
                .map_err(|e| e.to_string());
            let _ = send.send((kind, b, result));
        });
    }
    let mut stdin = child.stdin.take().unwrap();
    let data = input.unwrap_or_default().to_vec();
    let send = send.clone();
    thread::spawn(move || {
        let result = stdin
            .write_all(&data)
            .map(|()| 0)
            .map_err(|e| format!("child stdin write failed: {e}"));
        drop(stdin);
        let _ = send.send((2, Vec::new(), result));
    });
    let begin = Instant::now();
    let mut status = None;
    let mut streams = [None, None, None];
    loop {
        while let Ok((kind, b, result)) = receive.try_recv() {
            if let Err(e) = result {
                terminate(&mut child);
                return Err(e);
            }
            if b.len() > 8 * 1024 * 1024 {
                terminate(&mut child);
                return Err("process output limit exceeded".into());
            }
            streams[kind] = Some(b);
        }
        if status.is_none() {
            status = child.try_wait().map_err(|e| e.to_string())?;
        }
        if status.is_some() && streams.iter().all(Option::is_some) {
            break;
        }
        if begin.elapsed() > Duration::from_secs(seconds) {
            terminate(&mut child);
            return Err(format!(
                "process timed out after {seconds}s: {}",
                args.join(" ")
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok((
        status.unwrap().code().unwrap_or(-1),
        String::from_utf8_lossy(streams[0].as_ref().unwrap()).into_owned(),
        String::from_utf8_lossy(streams[1].as_ref().unwrap()).into_owned(),
    ))
}

fn read_u64(v: &Value, key: &str, default: u64) -> u64 {
    v[key].as_u64().unwrap_or(default)
}
pub fn probe(request: &Value) -> Result<Value, String> {
    let library = request["library"].as_str().ok_or("library missing")?;
    let name = request["name"].as_str().ok_or("probe name missing")?;
    let selected = Path::new(library);
    if !selected.is_file() || selected.is_symlink() {
        return Err(format!(
            "missing regular pure-core {} library: {library}",
            if name == "PURE_CORE_RETIREMENT_PROBE" {
                "retirement"
            } else {
                "ABI"
            }
        ));
    }

    let root = request["root"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(project_root);
    let child = json!({"op":"pure_abi_probe","root":root,"library":library,"name":name});
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let args = vec![executable.to_string_lossy().into_owned(), "rpc".into()];
    let env = environment(&request["environment"]);
    let (status, out, err) = execute(
        &args,
        &root,
        env.as_ref(),
        Some(&serde_json::to_vec(&child).unwrap()),
        read_u64(
            request,
            "timeout_seconds",
            if matches!(name, "PURE_CORE_PARSE_PROBE" | "PURE_CORE_RETIREMENT_PROBE") {
                30
            } else {
                60
            },
        )
        .clamp(1, 60),
    )?;
    let expected = crate::pure_abi::identity(&root, name)?;
    let identity = decode_probe_reply(status, &out, &err, &expected).map_err(|e| {
        format!(
            "required {} probe refused: {e}",
            if name == "PURE_CORE_RETIREMENT_PROBE" {
                "retirement"
            } else {
                "pure-core"
            }
        )
    })?;
    if request
        .get("expected_identity")
        .is_some_and(|v| v != &identity)
    {
        return Err(format!(
            "pure ABI evidence differs: expected {}, got {identity}",
            request["expected_identity"]
        ));
    }
    Ok(identity)
}
fn cargo(c: &Value, crate_: &Path, flags: &[&str]) -> Vec<String> {
    let mut args = vec![
        "cargo".into(),
        format!("+{}", c["RUST_TOOLCHAIN"].as_str().unwrap()),
    ];
    args.extend(flags.iter().map(|s| s.to_string()));
    args.extend([
        "--manifest-path".into(),
        crate_.join("Cargo.toml").to_string_lossy().into_owned(),
    ]);
    args
}
fn run_checked(
    root: &Path,
    args: &[String],
    label: &str,
    request: &Value,
) -> Result<String, String> {
    let (code, out, err) = execute(
        args,
        root,
        environment(&request["environment"]).as_ref(),
        None,
        1800,
    )?;
    if code != 0 {
        return Err(format!("{label} failed:\n{out}{err}"));
    }
    Ok(format!("{out}{err}"))
}
fn executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        true
    }
}
pub fn python(root: &Path, fallback: &str) -> String {
    let runtime =
        if let Some(s) = std::env::var_os("NARWHAL_RUNTIME_ROOT").filter(|s| !s.is_empty()) {
            PathBuf::from(s)
        } else if executable_file(&root.join("tools/blender-patched/blender")) {
            root.join("tools/blender-patched")
        } else {
            root.join("tools/blender-5.2.2-linux-x64")
        };
    let path = runtime.join("5.2/python/bin/python3.13");
    if path.is_file() {
        path.to_string_lossy().into_owned()
    } else {
        fallback.into()
    }
}
fn files(root: &Path) -> Result<BTreeSet<String>, String> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeSet<String>) -> Result<(), String> {
        for e in fs::read_dir(path).map_err(|e| e.to_string())? {
            let p = e.map_err(|e| e.to_string())?.path();
            if p.is_symlink() {
                return Err(format!("symlink in Rust fixture closure: {}", p.display()));
            }
            if p.is_dir() {
                walk(root, &p, out)?
            } else if p.is_file() {
                out.insert(format!(
                    "native/pure_core/{}",
                    p.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/")
                ));
            }
        }
        Ok(())
    }
    let mut out = BTreeSet::new();
    walk(root, &root.join("tests"), &mut out)?;
    Ok(out)
}
pub fn closure(
    _root: &Path,
    crate_: &Path,
    c: &Value,
    public: &Value,
) -> Result<Vec<String>, String> {
    let expected: BTreeSet<_> = strings(&c["RUST_INTEGRATION_FILES"]).into_iter().collect();
    let actual = files(crate_)?;
    let modules: BTreeSet<_> = strings(&c["RUST_REQUIRED_MODULE_FILES"])
        .into_iter()
        .collect();
    let selected: BTreeSet<_> = strings(&public["NATIVE_FILES"]).into_iter().collect();
    let missing: BTreeSet<_> = expected
        .union(&modules)
        .filter(|p| !selected.contains(*p))
        .cloned()
        .chain(
            modules
                .iter()
                .filter(|p| {
                    !crate_
                        .join(p.strip_prefix("native/pure_core/").unwrap_or(p))
                        .is_file()
                })
                .cloned(),
        )
        .chain(expected.symmetric_difference(&actual).cloned())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Rust integration source/fixture public closure differs: {missing:?}"
        ));
    }
    Ok(expected.into_iter().collect())
}
/// Each required integration target needs its actual compiler artifact and an unfiltered pass.
pub fn clippy_evidence(result: &Value) -> Result<(), String> {
    if result["status"] != "ok" || result["ran"] != true {
        Err("clippy did not run with -D warnings; a skipped clippy must fail the gate".into())
    } else {
        Ok(())
    }
}
fn pass_summary(text: &str, zero_allowed: bool) -> Result<u64, String> {
    let summaries: Vec<_> = text
        .lines()
        .filter(|l| l.starts_with("test result:"))
        .collect();
    let regex = Regex::new(r"^test result: ok\.\s+(\d+) passed; 0 failed; 0 ignored; 0 measured; 0 filtered out(?:; finished in [^\r\n]+)?$").unwrap();
    if summaries.len() == 1 {
        if let Some(n) = regex
            .captures(summaries[0])
            .and_then(|v| v[1].parse::<u64>().ok())
        {
            if n > 0 || zero_allowed {
                return Ok(n);
            }
        }
    }
    Err(format!(
        "missing unique unfiltered passing test summary:\n{text}"
    ))
}

pub fn execution_evidence(text: &str, suite: &str) -> Result<u64, String> {
    let artifact = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .any(|a| {
            a["reason"] == "compiler-artifact"
                && a["target"]["name"] == suite
                && a["target"]["kind"] == json!(["test"])
                && a["profile"]["test"] == true
                && a["executable"].as_str().is_some_and(|s| !s.is_empty())
        });
    if !artifact {
        return Err(format!(
            "required Rust integration suite {suite} lacks compiled/executed evidence:\n{text}"
        ));
    }
    pass_summary(text, false).map_err(|e| format!("required Rust integration suite {suite}: {e}"))
}

struct TestArtifact {
    name: String,
    integration: bool,
    path: PathBuf,
    record: Value,
}

// Validate the entire inventory before any harness runs: successful suites must
// never compensate for a missing, substituted or unsupported target.
fn test_artifacts(text: &str, crate_: &Path, c: &Value) -> Result<Vec<TestArtifact>, String> {
    let manifest: toml::Value =
        toml::from_str(&fs::read_to_string(crate_.join("Cargo.toml")).map_err(|e| e.to_string())?)
            .map_err(|e| format!("test manifest: {e}"))?;
    let unit_name = manifest
        .get("lib")
        .and_then(|v| v.get("name"))
        .or_else(|| manifest.get("package").and_then(|v| v.get("name")))
        .and_then(toml::Value::as_str)
        .ok_or("unit target name missing from manifest")?
        .replace('-', "_");
    let expected: BTreeSet<_> = strings(&c["RUST_INTEGRATION_SUITES"]).into_iter().collect();
    let mut integrations = BTreeSet::new();
    let mut units = BTreeSet::new();
    let mut paths = BTreeSet::new();
    #[cfg(unix)]
    let mut identities = BTreeSet::new();
    let mut artifacts = Vec::new();
    for record in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        if record["reason"] != "compiler-artifact" {
            continue;
        }
        if record["profile"]["test"] != true {
            if !record["executable"].is_null() {
                return Err("unsupported non-test executable in Cargo test artifacts".into());
            }
            continue;
        }
        let name = record["target"]["name"]
            .as_str()
            .ok_or("test artifact target name missing")?
            .to_owned();
        let kinds = record["target"]["kind"]
            .as_array()
            .ok_or("test artifact target kind missing")?;
        let integration = kinds == &vec![json!("test")];
        if integration {
            if !expected.contains(&name) || !integrations.insert(name.clone()) {
                return Err(format!(
                    "unexpected or duplicate integration artifact: {name}"
                ));
            }
        } else if name == unit_name
            && !kinds.is_empty()
            && kinds.iter().all(|k| {
                matches!(
                    k.as_str(),
                    Some("lib" | "rlib" | "cdylib" | "dylib" | "staticlib" | "proc-macro")
                )
            })
        {
            if !units.insert(name.clone()) {
                return Err(format!("duplicate unit artifact: {name}"));
            }
        } else {
            return Err(format!("unsupported test target {name}, kind {kinds:?}"));
        }
        let executable = record["executable"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("test artifact {name} has no executable"))?;
        let path = PathBuf::from(executable);
        let basename = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let basename = basename
            .strip_suffix(std::env::consts::EXE_SUFFIX)
            .unwrap_or(basename);
        let prefix = format!("{}-", name.replace('-', "_"));
        let hash = basename.strip_prefix(&prefix).unwrap_or("");
        if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "unexpected executable basename for {name}: {executable}"
            ));
        }
        if !path.is_absolute() || path.is_symlink() || !executable_file(&path) {
            return Err(format!(
                "missing regular executable test artifact {name}: {executable}"
            ));
        }
        let canonical = fs::canonicalize(&path).map_err(|e| e.to_string())?;
        if !paths.insert(canonical.clone()) {
            return Err(format!(
                "duplicate/substituted executable path: {executable}"
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::metadata(&canonical).map_err(|e| e.to_string())?;
            if !identities.insert((metadata.dev(), metadata.ino())) {
                return Err(format!(
                    "duplicate/substituted executable file: {executable}"
                ));
            }
        }
        artifacts.push(TestArtifact {
            name,
            integration,
            path: canonical,
            record,
        });
    }
    let missing: Vec<_> = expected.difference(&integrations).collect();
    if !missing.is_empty() || units.is_empty() {
        return Err(format!(
            "incomplete Cargo test artifacts: missing integrations {missing:?}, unit artifacts {}",
            units.len()
        ));
    }
    artifacts.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(artifacts)
}
// MEASURED: full review of these two suites found only process-local patches,
// in-memory reference geometry, read-only library loads and isolated ABI probes.
// Re-review side effects before adding a suite or changing this allowlist.
const ADAPTER_REFERENCE_SUITES: [&str; 2] =
    ["spike/test_native_intersect.py", "spike/test_offset_fit.py"];
const ADAPTER_REFERENCE_WORKERS: usize = 2;

fn adapter_suite(
    python: &str,
    suite: &str,
    root: &Path,
    env: &BTreeMap<String, String>,
    seconds: u64,
) -> Result<f64, String> {
    let begin = Instant::now();
    let (code, out, err) = execute(
        &[python.into(), suite.into()],
        root,
        Some(env),
        None,
        seconds,
    )
    .map_err(|e| format!("pure-core suite {suite} failed: {e}"))?;
    if code != 0 {
        return Err(format!(
            "pure-core suite {suite} failed ({code}):\n{out}{err}"
        ));
    }
    Ok(begin.elapsed().as_secs_f64())
}

fn adapter(root: &Path, c: &Value, library: &Path, request: &Value) -> Result<Value, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let python = python(root, request["python"].as_str().unwrap_or("python3"));
    let mut env =
        environment(&request["environment"]).unwrap_or_else(|| std::env::vars().collect());
    env.insert(
        "NARWHAL_PURE_CORE".into(),
        library.to_string_lossy().into_owned(),
    );
    let manifest = strings(&c["PURE_CORE_PYTESTS"]);
    if manifest.iter().collect::<BTreeSet<_>>().len() != manifest.len() {
        return Err("duplicate suite in pure-core adapter manifest".into());
    }
    let heavy: Vec<_> = manifest
        .iter()
        .enumerate()
        .filter(|(_, suite)| ADAPTER_REFERENCE_SUITES.contains(&suite.as_str()))
        .collect();
    let mut parallel_env = env.clone();
    // No shared .pyc writes, and no nested native thread pools in this group.
    for (key, value) in [
        ("PYTHONDONTWRITEBYTECODE", "1"),
        ("OMP_NUM_THREADS", "1"),
        ("OPENBLAS_NUM_THREADS", "1"),
        ("MKL_NUM_THREADS", "1"),
        ("RAYON_NUM_THREADS", "1"),
        ("NUMEXPR_NUM_THREADS", "1"),
    ] {
        parallel_env.insert(key.into(), value.into());
    }
    let seconds = read_u64(request, "adapter_timeout_seconds", 1800).clamp(1, 1800);
    let next = AtomicUsize::new(0);
    let active = AtomicUsize::new(0);
    let maximum = AtomicUsize::new(0);
    let workers = ADAPTER_REFERENCE_WORKERS.min(heavy.len());
    let mut results = thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..workers {
            handles.push(scope.spawn(|| {
                let mut results = Vec::new();
                loop {
                    let job = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(index, suite)) = heavy.get(job) else {
                        break;
                    };
                    maximum.fetch_max(
                        active.fetch_add(1, Ordering::Relaxed) + 1,
                        Ordering::Relaxed,
                    );
                    let result = adapter_suite(&python, suite, root, &parallel_env, seconds);
                    active.fetch_sub(1, Ordering::Relaxed);
                    results.push((index, result));
                }
                results
            }));
        }
        let mut results = Vec::new();
        let mut panicked = false;
        // Join every worker even after a process failure or a worker panic.
        for handle in handles {
            match handle.join() {
                Ok(done) => results.extend(done),
                Err(_) => panicked = true,
            }
        }
        if panicked {
            Err("pure-core adapter worker panicked".to_string())
        } else {
            Ok(results)
        }
    })?;
    results.sort_by_key(|(index, _)| *index);
    let mut elapsed = vec![None; manifest.len()];
    let mut completed = BTreeSet::new();
    let mut errors = Vec::new();
    for (index, result) in results {
        if !completed.insert(index) {
            errors.push(format!(
                "duplicate pure-core adapter execution: {}",
                manifest[index]
            ));
        }
        match result {
            Ok(seconds) => elapsed[index] = Some(seconds),
            Err(error) => errors.push(error),
        }
    }
    if heavy.iter().any(|(index, _)| !completed.contains(index)) {
        errors.push("missing pure-core adapter reference execution".into());
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    // All heavy workers have joined. Everything else retains sequential dispatch
    // and its original environment and relative manifest order, including mutations.
    for (index, suite) in manifest.iter().enumerate() {
        if ADAPTER_REFERENCE_SUITES.contains(&suite.as_str()) {
            continue;
        }
        elapsed[index] = Some(adapter_suite(&python, suite, root, &env, seconds)?);
    }
    let timings: Vec<_> = manifest.iter().zip(elapsed).map(|(suite, seconds)| {
        json!({"suite":suite,"seconds":seconds.unwrap(),"parallel_reference":ADAPTER_REFERENCE_SUITES.contains(&suite.as_str())})
    }).collect();
    Ok(
        json!({"status":"ok","suites":manifest.len(),"manifest":manifest,"command":"dedicated pure-core Python suites","suite_timings":timings,"concurrency":{"worker_limit":ADAPTER_REFERENCE_WORKERS,"workers_used":workers,"max_parallel_suites":maximum.load(Ordering::Relaxed),"parallel_manifest":heavy.iter().map(|(_, suite)| *suite).collect::<Vec<_>>(),"sequential_suites":manifest.len()-heavy.len()}}),
    )
}

pub fn step(
    root: &Path,
    crate_: &Path,
    c: &Value,
    public: &Value,
    name: &str,
    library: &Path,
    request: &Value,
) -> Result<Value, String> {
    Ok(match name {
        "fmt" => {
            run_checked(
                root,
                &cargo(c, crate_, &["fmt", "--check"]),
                "cargo fmt --check",
                request,
            )?;
            json!({"status":"ok","command":"cargo fmt --check"})
        }
        "clippy" => {
            let mut args = cargo(
                c,
                crate_,
                &["clippy", "--all-targets", "--locked", "--offline"],
            );
            args.extend(["--".into(), "-D".into(), "warnings".into()]);
            run_checked(root, &args, "cargo clippy -D warnings", request)?;
            json!({"status":"ok","ran":true,"command":"cargo clippy -D warnings"})
        }
        "tests" => {
            let closure = closure(root, crate_, c, public)?;
            let text = run_checked(
                root,
                &cargo(
                    c,
                    crate_,
                    &[
                        "test",
                        "--no-run",
                        "--message-format=json",
                        "--offline",
                        "--locked",
                    ],
                ),
                "cargo test --no-run",
                request,
            )?;
            let artifacts = test_artifacts(&text, crate_, c)?;
            let mut execution_request = request.clone();
            let mut env =
                environment(&request["environment"]).unwrap_or_else(|| std::env::vars().collect());
            env.insert(
                "CARGO_MANIFEST_DIR".into(),
                fs::canonicalize(crate_)
                    .map_err(|e| e.to_string())?
                    .display()
                    .to_string(),
            );
            execution_request["environment"] = json!(env);
            let mut evidence = serde_json::Map::new();
            let mut unit_evidence = serde_json::Map::new();
            let mut total = 0;
            for artifact in &artifacts {
                // No filters or --list: each artifact has its own actual process result.
                let output = run_checked(
                    crate_,
                    &[artifact.path.display().to_string()],
                    &format!("Rust test target {}", artifact.name),
                    &execution_request,
                )?;
                let passed = if artifact.integration {
                    execution_evidence(&format!("{}\n{output}", artifact.record), &artifact.name)?
                } else {
                    pass_summary(&output, false)?
                };
                total += passed;
                let entry = json!({"compiled":true,"passed":passed,"executable":artifact.path});
                if artifact.integration {
                    evidence.insert(artifact.name.clone(), entry);
                } else {
                    unit_evidence.insert(artifact.name.clone(), entry);
                }
            }
            let docs = run_checked(
                root,
                &cargo(c, crate_, &["test", "--doc", "--offline", "--locked"]),
                "cargo test --doc",
                request,
            )?;
            let doc_passed = pass_summary(&docs, true)?;
            json!({"status":"ok","passed":total+doc_passed,"command":"cargo test","integration_suites":evidence,"public_fixture_closure":closure,"unit_suites":unit_evidence,"executions":artifacts.len(),"cargo_invocations":2,"doc_passed":doc_passed})
        }
        "release_build" => {
            let target = c["LINUX_TARGET"].as_str().unwrap();
            run_checked(
                root,
                &cargo(
                    c,
                    crate_,
                    &[
                        "build",
                        "--release",
                        "--locked",
                        "--offline",
                        "--target",
                        target,
                    ],
                ),
                "cargo build --release (Linux)",
                request,
            )?;
            if !library.is_file() {
                return Err(format!(
                    "release build produced no library at {}",
                    library.display()
                ));
            }
            json!({"status":"ok","artifact":library,"command":"cargo build --release"})
        }
        "direct_abi" => {
            for key in ["PURE_CORE_PARSE_PROBE", "PURE_CORE_RETIREMENT_PROBE"] {
                probe(&json!({"library":library,"name":key}))?;
            }
            let mut report = probe(&json!({"library":library,"name":"PURE_CORE_DIRECT_ABI"}))?;
            report["command"] = "Rust typed C ABI probe".into();
            report
        }
        "adapter" => adapter(root, c, library, request)?,
        "windows_check" => {
            let target = c["WINDOWS_TARGET"].as_str().unwrap();
            let tool = c["RUST_TOOLCHAIN"].as_str().unwrap();
            let installed = execute(
                &[
                    "rustup".into(),
                    "target".into(),
                    "list".into(),
                    "--toolchain".into(),
                    tool.into(),
                    "--installed".into(),
                ],
                root,
                environment(&request["environment"]).as_ref(),
                None,
                60,
            )
            .ok()
            .filter(|v| v.0 == 0)
            .map(|v| v.1.split_whitespace().any(|s| s == target));
            if installed == Some(false) {
                json!({"status":"skipped","reason":"Windows GNU target not installed"})
            } else {
                let (code, out, err) = execute(
                    &cargo(
                        c,
                        crate_,
                        &["check", "--locked", "--offline", "--target", target],
                    ),
                    root,
                    environment(&request["environment"]).as_ref(),
                    None,
                    1800,
                )?;
                if code != 0 {
                    if installed.is_none()
                        && (out.contains("target not installed")
                            || err.contains("target not installed")
                            || out.contains("component not installed")
                            || err.contains("component not installed"))
                    {
                        json!({"status":"skipped","reason":"Windows GNU target not installed"})
                    } else {
                        return Err(format!("cargo check (Windows GNU) failed:\n{out}{err}"));
                    }
                } else {
                    json!({"status":"ok","command":"cargo check --target x86_64-pc-windows-gnu"})
                }
            }
        }
        key => {
            let key = match key {
                "nearest_batch" => "PURE_CORE_NEAREST_BATCH_PROBE",
                "polyline_nearest" => "PURE_CORE_POLYLINE_NEAREST_PROBE",
                "curve_hits" => "PURE_CORE_CURVE_HITS_PROBE",
                "curve_record_hits" => "PURE_CORE_CURVE_RECORD_HITS_PROBE",
                "nurbs_record" => "PURE_CORE_NURBS_RECORD_PROBE",
                "line_samples" => "PURE_CORE_LINE_SAMPLES_PROBE",
                "polyline_samples" => "PURE_CORE_POLYLINE_SAMPLES_PROBE",
                "polycurve_samples" => "PURE_CORE_POLYCURVE_SAMPLES_PROBE",
                "remove_join_cv" => "PURE_CORE_REMOVE_JOIN_PROBE",
                "offset_fit" => "PURE_CORE_OFFSET_FIT_PROBE",
                "surface_offset" => "PURE_CORE_SURFACE_OFFSET_PROBE",
                "surface_grid" => "PURE_CORE_SURFACE_GRID_PROBE",
                "surface_samples" => "PURE_CORE_SURFACE_SAMPLES_PROBE",
                "surface_display" => "PURE_CORE_SURFACE_DISPLAY_PROBE",
                "svg_unit" => "PURE_CORE_SVG_UNIT_PROBE",
                "dxf_approx" => "PURE_CORE_DXF_APPROX_PROBE",
                "planar_area" => "PURE_CORE_PLANAR_AREA_PROBE",
                _ => return Err(format!("unknown pure-core step: {key}")),
            };
            let identity = probe(&json!({"library":library,"name":key}))?;
            json!({"status":"ok",name:identity,"command":format!("Rust typed C ABI {name} probe")})
        }
    })
}
pub fn dispatch(request: &Value, public: &Value) -> Result<Value, String> {
    let root = PathBuf::from(request["root"].as_str().unwrap_or("."));
    let mut c = metadata();
    if let Some(m) = request["pure_config"].as_object() {
        c.as_object_mut().unwrap().extend(m.clone());
    }
    let crate_ = PathBuf::from(
        request["crate"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| {
                root.join(c["DEFAULT_CRATE"].as_str().unwrap())
                    .to_string_lossy()
                    .into_owned()
            }),
    );
    let library = request["library"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            crate_
                .join("target")
                .join(c["LINUX_TARGET"].as_str().unwrap())
                .join("release")
                .join(c["LIB_FILENAME"].as_str().unwrap())
        });
    match request["action"].as_str().unwrap_or("run") {
        "closure" => Ok(json!(closure(&root, &crate_, &c, public)?)),
        "step" => step(
            &root,
            &crate_,
            &c,
            public,
            request["step"].as_str().ok_or("step missing")?,
            &library,
            request,
        ),
        "python" => Ok(json!(python(
            &root,
            request["fallback"].as_str().unwrap_or("python3")
        ))),
        "run" => {
            if !crate_.join("Cargo.toml").is_file() {
                return Err(format!(
                    "not a pure-core crate (no Cargo.toml): {}",
                    crate_.display()
                ));
            }
            let mut steps = serde_json::Map::new();
            for name in [
                "fmt",
                "clippy",
                "tests",
                "release_build",
                "direct_abi",
                "nearest_batch",
                "polyline_nearest",
                "curve_hits",
                "curve_record_hits",
                "nurbs_record",
                "line_samples",
                "polyline_samples",
                "polycurve_samples",
                "remove_join_cv",
                "offset_fit",
                "dxf_approx",
                "planar_area",
                "surface_offset",
                "surface_grid",
                "surface_samples",
                "surface_display",
                "svg_unit",
                "adapter",
                "windows_check",
            ] {
                let result = step(&root, &crate_, &c, public, name, &library, request)?;
                if name == "clippy" {
                    clippy_evidence(&result)?;
                }
                steps.insert(name.into(), result);
            }
            Ok(
                json!({"gate":"pure-core-source","crate":crate_,"abi_version":c["ABI_VERSION"],"rust_toolchain":c["RUST_TOOLCHAIN"],"python_manifest":c["PURE_CORE_PYTESTS"],"steps":steps,"ok":true}),
            )
        }
        _ => Err("unknown pure-core gate action".into()),
    }
}

pub fn decode_probe_reply(
    status: i32,
    out: &str,
    err: &str,
    expected: &Value,
) -> Result<Value, String> {
    if status != 0 {
        return Err(format!("pure ABI child failed ({status}): {err}"));
    }
    let reply: Value =
        serde_json::from_str(out).map_err(|e| format!("pure ABI child JSON: {e}"))?;
    if reply["ok"] != true {
        return Err(reply["error"]
            .as_str()
            .unwrap_or("pure ABI child refused")
            .into());
    }
    if &reply["value"] != expected {
        return Err(format!(
            "pure ABI evidence differs: expected {expected}, got {}",
            reply["value"]
        ));
    }
    Ok(reply["value"].clone())
}

fn python_top_level_def_body<'a>(source: &'a str, name: &str) -> Result<Vec<&'a str>, String> {
    let header = format!("def {name}(");
    let mut lines = source.lines();
    let mut found = false;
    for line in &mut lines {
        if line.starts_with(&header) {
            found = true;
            break;
        }
    }
    if !found {
        return Err(format!("missing startup admission function: {name}"));
    }
    let mut body = Vec::new();
    for line in lines {
        if !line.is_empty() && !line.starts_with(' ') && !line.starts_with('\t') {
            break;
        }
        body.push(line);
    }
    Ok(body)
}

/// The code of a Python source with every comment and every string literal's
/// contents replaced by spaces. Line breaks and byte offsets are kept, so the
/// line-structured checks below still see the same lines; only text that the
/// Python AST would not parse as code (comments, literal contents) disappears.
/// This replaces the AST view the admission contract used before, so a call
/// written only in a comment or a string is never admitted as a consumer.
pub fn python_code_only(source: &str) -> String {
    let b = source.as_bytes();
    let mut out = b.to_vec();
    let blank = |out: &mut Vec<u8>, i: usize| {
        if out[i] != b'\n' && out[i] != b'\r' {
            out[i] = b' ';
        }
    };
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'#' {
            while i < b.len() && b[i] != b'\n' {
                blank(&mut out, i);
                i += 1;
            }
            continue;
        }
        if c == b'\'' || c == b'"' {
            // Prefix letters (r, b, f, u and pairs) directly before the quote.
            let mut p = i;
            while p > 0 && b"rRbBfFuU".contains(&b[p - 1]) {
                p -= 1;
            }
            let prefix_ok = p == 0 || !(b[p - 1].is_ascii_alphanumeric() || b[p - 1] == b'_');
            let raw = prefix_ok && b[p..i].iter().any(|x| *x == b'r' || *x == b'R');
            let triple = i + 2 < b.len() && b[i + 1] == c && b[i + 2] == c;
            let open = if triple { 3 } else { 1 };
            let mut j = i + open;
            loop {
                if j >= b.len() {
                    break;
                }
                if b[j] == b'\\' && !raw {
                    blank(&mut out, j);
                    if j + 1 < b.len() {
                        blank(&mut out, j + 1);
                    }
                    j += 2;
                    continue;
                }
                if b[j] == b'\\' && raw && j + 1 < b.len() && b[j + 1] == c {
                    // A raw literal still cannot end on an escaped quote.
                    blank(&mut out, j);
                    blank(&mut out, j + 1);
                    j += 2;
                    continue;
                }
                if triple {
                    if j + 2 < b.len() && b[j] == c && b[j + 1] == c && b[j + 2] == c {
                        j += 3;
                        break;
                    }
                } else if b[j] == c || b[j] == b'\n' {
                    j += 1;
                    break;
                }
                blank(&mut out, j);
                j += 1;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Every identifier token of Python code (run `python_code_only` first).
fn python_identifiers(code: &str) -> BTreeSet<&str> {
    let b = code.as_bytes();
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i < b.len() {
        if is_ident_start(b[i]) && (i == 0 || !is_ident(b[i - 1])) {
            let s = i;
            while i < b.len() && is_ident(b[i]) {
                i += 1;
            }
            out.insert(&code[s..i]);
        } else {
            i += 1;
        }
    }
    out
}

/// The `(name, attribute)` pairs of every call `name.attribute(...)` in Python
/// code (run `python_code_only` first) whose receiver is a bare name, as the
/// AST `Call(func=Attribute(value=Name))` contract required: a renamed
/// `name.unused_attribute(` call or an `obj.name.attribute(` chain is not one.
pub fn python_attribute_calls(code: &str) -> BTreeSet<(String, String)> {
    let b = code.as_bytes();
    let skip_ws = |mut k: usize| {
        while k < b.len() && matches!(b[k], b' ' | b'\t' | b'\n' | b'\r' | b'\\') {
            k += 1;
        }
        k
    };
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i < b.len() {
        if !(is_ident_start(b[i]) && (i == 0 || !is_ident(b[i - 1]))) {
            i += 1;
            continue;
        }
        let s = i;
        while i < b.len() && is_ident(b[i]) {
            i += 1;
        }
        let name = &code[s..i];
        let mut back = s;
        while back > 0 && matches!(b[back - 1], b' ' | b'\t' | b'\n' | b'\r' | b'\\') {
            back -= 1;
        }
        if back > 0 && b[back - 1] == b'.' {
            continue;
        }
        let dot = skip_ws(i);
        if dot >= b.len() || b[dot] != b'.' {
            continue;
        }
        let a = skip_ws(dot + 1);
        if a >= b.len() || !is_ident_start(b[a]) {
            continue;
        }
        let mut e = a;
        while e < b.len() && is_ident(b[e]) {
            e += 1;
        }
        let paren = skip_ws(e);
        if paren < b.len() && b[paren] == b'(' {
            out.insert((name.to_owned(), code[a..e].to_owned()));
        }
    }
    out
}

/// Verifies `launch/check_native.py` startup admission contracts without importing
/// developer scripts or test helpers.
pub fn verify_startup_admission_source(source: &str) -> Result<(), String> {
    if source.contains("check_pure_core") {
        return Err("startup admission must not reference check_pure_core".into());
    }
    let code = python_code_only(source);
    for (raw, line) in source.lines().zip(code.lines()) {
        let mut words = line.split_whitespace();
        if words.next() == Some("from") {
            if let Some(module) = words.next() {
                let root = module.split('.').next().unwrap_or("");
                if root == "scripts" || root == "spike" {
                    return Err(format!(
                        "startup admission must not import developer scripts or tests: {}",
                        raw.trim()
                    ));
                }
            }
        }
    }
    let check_body = python_top_level_def_body(&code, "check")?;
    let mut top_calls = Vec::new();
    for line in &check_body {
        if let Some(rest) = line.strip_prefix("    ") {
            if !rest.starts_with(' ') && !rest.starts_with('#') {
                if let Some((callee, _)) = rest.split_once('(') {
                    let callee = callee.trim_end();
                    if !callee.is_empty()
                        && callee
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        top_calls.push(callee);
                    }
                }
            }
        }
    }
    let print_idx = top_calls
        .iter()
        .position(|c| *c == "print")
        .ok_or("startup admission check() missing success print")?;
    for required_call in ["check_pure_consumers", "check_geometry_consumers"] {
        let idx = top_calls
            .iter()
            .position(|c| *c == required_call)
            .ok_or_else(|| format!("startup admission check() missing {required_call}"))?;
        if idx >= print_idx {
            return Err(format!(
                "startup admission must call {required_call} before success print"
            ));
        }
    }
    let geom_code = python_top_level_def_body(&code, "check_geometry_consumers")?.join("\n");
    let geom_names = python_identifiers(&geom_code);
    for symbol in [
        "join_exact_available",
        "join_breps",
        "from_recipe",
        "is_airtight",
        "face_types",
        "volume",
    ] {
        if !geom_names.contains(symbol) {
            return Err(format!(
                "startup geometry admission missing required call: {symbol}"
            ));
        }
    }
    let geom_raw = python_top_level_def_body(source, "check_geometry_consumers")?.join("\n");
    if geom_raw.contains("test_join") {
        return Err("startup geometry admission must not call test_join".into());
    }
    let calls = python_attribute_calls(&code);
    if source.contains("dxf_reader.read_dxf(")
        || calls.contains(&("dxf_reader".to_owned(), "read_dxf".to_owned()))
    {
        return Err("startup admission must not call legacy dxf_reader.read_dxf".into());
    }
    for (module, method) in [
        ("native_tessellate", "ear_clip"),
        ("native_tessellate", "signed_area"),
        ("native_bspline", "control_point_curve_polyline"),
        ("native_preview", "rectangle"),
        ("native_preview", "ring"),
        ("native_dxf_reader", "decode_dxf"),
        ("native_nearest", "PackedCurve"),
        ("native_nearest", "search"),
        ("native_nearest", "pack"),
    ] {
        if !calls.contains(&(module.to_owned(), method.to_owned())) {
            return Err(format!(
                "startup admission missing direct runtime consumer call: {module}.{method}("
            ));
        }
    }
    Ok(())
}
