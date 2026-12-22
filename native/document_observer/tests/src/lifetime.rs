//! Isolated Linux lifetime qualification, then ordinary production-admission tests.
//!
//! The initial subprocesses explicitly exercise the native capability under qualification
//! (AFTER ordinary pinned-host admission), not a production activation or invented proof.
//! Only observed GREEN/RED results issue a lifetime receipt. The unmodified public suites
//! then must pass production admission against that receipt before it can be staged.

/// Environment of every lifetime child. The scratch adapter builds its Observer
/// WITHOUT the receipt's compact proof, so the compact Linux default would refuse it
/// by name. All lifetime children explicitly use the legacy row route; compact
/// behavior is independently qualified against the same binary pair.
pub fn lifetime_child_env(core: &str) -> [(&'static str, String); 3] {
    [
        ("NARWHAL_APPLICATION_CORE", core.to_string()),
        ("NARWHAL_HISTORY_CORE", core.to_string()),
        ("NARWHAL_COMPACT_OBSERVER", "0".to_string()),
    ]
}

use crate::{
    qualify_cmd::{LinuxCompileInputs, ParseOutcome, default_lock_dir, linux_compile_command},
    staging::{self, lifetime_checks_json, sha256_file},
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub const LIFETIME_USAGE: &str = "\
Usage: observer-qualify-lifetime [OPTIONS]

Isolated Linux lifetime qualification, then ordinary production-admission tests.

Options:
  --root <PATH>            Repository root (default: current directory)
  --receipt <PATH>         Ordinary build qualification receipt (required)
  --library <PATH>         Ordinary qualified observer library (required)
  --python <PATH>          Target CPython 3.13 executable (required)
  --python-include <PATH>  CPython 3.13 include directory (required)
  --core <PATH>            Paired application-core shared library (required)
  --rust-check <PATH>      Rust observation_check binary (required)
  --output <PATH>          Fresh output directory (required)
  --stage-dev              Stage the lifetime-qualified pair into artifacts/document-observer/linux-x86_64
  --sdk-source <stock|snapshot>  Host SDK source (default: stock)
  -h, --help               Show this help message
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifetimeArgs {
    pub root: PathBuf,
    pub receipt: PathBuf,
    pub library: PathBuf,
    pub python: PathBuf,
    pub python_include: PathBuf,
    pub core: PathBuf,
    pub rust_check: PathBuf,
    pub output: PathBuf,
    pub stage_dev: bool,
    pub sdk_source: String,
}

pub fn parse_lifetime_args(raw: &[String]) -> Result<ParseOutcome<LifetimeArgs>, String> {
    let mut root: Option<PathBuf> = None;
    let mut receipt: Option<PathBuf> = None;
    let mut library: Option<PathBuf> = None;
    let mut python: Option<PathBuf> = None;
    let mut python_include: Option<PathBuf> = None;
    let mut core: Option<PathBuf> = None;
    let mut rust_check: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut stage_dev = false;
    let mut sdk_source = "stock".to_string();

    let mut i = 0;
    while i < raw.len() {
        let flag = raw[i].as_str();
        let next_str = |idx: &mut usize, name: &str| -> Result<String, String> {
            *idx += 1;
            raw.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {name}"))
        };
        match flag {
            "-h" | "--help" => return Ok(ParseOutcome::Help(LIFETIME_USAGE.to_string())),
            "--root" => root = Some(PathBuf::from(next_str(&mut i, "--root")?)),
            "--receipt" => receipt = Some(PathBuf::from(next_str(&mut i, "--receipt")?)),
            "--library" => library = Some(PathBuf::from(next_str(&mut i, "--library")?)),
            "--python" => python = Some(PathBuf::from(next_str(&mut i, "--python")?)),
            "--python-include" => {
                python_include = Some(PathBuf::from(next_str(&mut i, "--python-include")?))
            }
            "--core" => core = Some(PathBuf::from(next_str(&mut i, "--core")?)),
            "--rust-check" => rust_check = Some(PathBuf::from(next_str(&mut i, "--rust-check")?)),
            "--output" => output = Some(PathBuf::from(next_str(&mut i, "--output")?)),
            "--stage-dev" => stage_dev = true,
            "--sdk-source" => {
                let val = next_str(&mut i, "--sdk-source")?;
                if !matches!(val.as_str(), "stock" | "snapshot") {
                    return Err(format!(
                        "invalid --sdk-source {val:?} (choose from 'stock', 'snapshot')"
                    ));
                }
                sdk_source = val;
            }
            other => return Err(format!("unrecognized argument: {other}")),
        }
        i += 1;
    }

    let req = |opt: Option<PathBuf>, name: &str| -> Result<PathBuf, String> {
        opt.ok_or_else(|| format!("the following argument is required: {name}"))
    };
    Ok(ParseOutcome::Parsed(LifetimeArgs {
        root: match root {
            Some(r) => r,
            None => {
                env::current_dir().map_err(|err| format!("failed to get current_dir: {err}"))?
            }
        },
        receipt: req(receipt, "--receipt")?,
        library: req(library, "--library")?,
        python: req(python, "--python")?,
        python_include: req(python_include, "--python-include")?,
        core: req(core, "--core")?,
        rust_check: req(rust_check, "--rust-check")?,
        output: req(output, "--output")?,
        stage_dev,
        sdk_source,
    }))
}

fn unique_dir(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = SERIAL.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{prefix}{pid}-{stamp}-{seq}"));
        if !candidate.exists() {
            fs::create_dir(&candidate)
                .map_err(|err| format!("failed to create {}: {err}", candidate.display()))?;
            return Ok(candidate);
        }
    }
    Err(format!(
        "failed to create unique dir under {}",
        parent.display()
    ))
}

#[cfg(unix)]
fn status_returncode(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    if let Some(code) = status.code() {
        code
    } else if let Some(sig) = status.signal() {
        -sig
    } else {
        -1
    }
}

#[cfg(not(unix))]
fn status_returncode(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

fn execute_logged(root: &Path, argv: &[String], log: &Path) -> Result<i32, String> {
    let (program, rest) = argv
        .split_first()
        .ok_or_else(|| "empty command".to_string())?;
    let output = Command::new(program)
        .args(rest)
        .current_dir(root)
        .output()
        .map_err(|err| format!("failed to execute {program}: {err}"))?;
    let mut combined = output.stdout;
    combined.extend_from_slice(&output.stderr);
    fs::write(log, &combined)
        .map_err(|err| format!("failed to write log {}: {err}", log.display()))?;
    Ok(status_returncode(output.status))
}

const ADMISSION_SNIPPET: &str = "\
def qualify_candidate(args, check):
    from narwhal3d import native_document_observer as loader
    from unittest.mock import patch
    ordinary = loader.load_candidate(args.library, args.receipt)
    module = sys.modules[loader._MODULE]
    capability = loader.Observer(module, lifetime=True)
    check(capability.master_lifetime() is not None, 'isolated pinned Linux native qualification entry points')
    routing = patch.object(loader, 'load_observer', return_value=capability)
    routing.start()
    return capability, module
";

const COPY_PROBE_BODY: &str = "\
import argparse
from lifetime_fixture import bootstrap
bootstrap()
from narwhal3d import native_document_observer as loader
import rhino3dm as r
p=argparse.ArgumentParser();p.add_argument('--library');p.add_argument('--receipt');args,_=p.parse_known_args()
loader.load_candidate(args.library,args.receipt)
n=sys.modules[loader._MODULE]
g=r.Sphere(r.Point3d(0,0,0),2).ToBrep()
g.SetUserString('qualification','copy')
n.lease_bind(g,'isolated-copy-qualification')
c=r.GeometryBase.Duplicate(g)
assert n.lease_count(g)==2 and n.lease_count(c)==2, 'saved original wheel Duplicate retains lease'
print('passed')
";

pub fn run_lifetime(args: &LifetimeArgs) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("Windows lifetime NOT_QUALIFIED; no proof or installation produced".into());
    }
    if args.output.exists() {
        return Err(format!(
            "output directory already exists: {}",
            args.output.display()
        ));
    }
    fs::create_dir_all(&args.output)
        .map_err(|err| format!("failed to create {}: {err}", args.output.display()))?;

    let root = fs::canonicalize(&args.root).unwrap_or_else(|_| args.root.clone());
    let here = root.join("native/document_observer");
    let receipt_text = fs::read_to_string(&args.receipt)
        .map_err(|err| format!("failed to read receipt: {err}"))?;
    let mut record: Value = serde_json::from_str(&receipt_text)
        .map_err(|err| format!("invalid receipt JSON: {err}"))?;

    let core_parent = args
        .core
        .parent()
        .ok_or_else(|| "invalid --core path".to_string())?;
    let lib_parent = args
        .library
        .parent()
        .ok_or_else(|| "invalid --library path".to_string())?;

    // Anchor 1 (validate-stock):
    staging::validate(
        &root,
        core_parent,
        "linux-x86_64",
        Some(lib_parent),
        Some(&args.core),
        &args.sdk_source,
    )?;

    // Anchor 2 (host-binding-stock):
    let expected_host = staging::selected_host("linux-x86_64", &args.sdk_source)?;
    let record_host_sha = record
        .get("host")
        .and_then(|h| h.get("sha256"))
        .and_then(Value::as_str)
        .ok_or_else(|| "receipt missing host.sha256".to_string())?
        .to_string();
    if record_host_sha != expected_host {
        return Err("observer pair was not qualified against the selected SDK host".into());
    }
    if record.get("master_lifetime").is_some() {
        return Err("start with a fresh ordinary build qualification, not a lifetime proof".into());
    }

    let expected_rust_check = record
        .get("rust_check_sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| "receipt missing rust_check_sha256".to_string())?;
    if sha256_file(&args.rust_check)? != expected_rust_check {
        return Err("Rust decoder differs from ordinary qualification".into());
    }

    let mut watched = vec![
        here.join("observer.cpp"),
        here.join("lifetime_fixture.py"),
        here.join("test_master_lifetime.py"),
        here.join("test_master_lifetime_product.py"),
        here.join("test_master_lifetime_admission.py"),
        root.join("native/document_observer/tests/src/lifetime.rs"),
        root.join("native/document_observer/tests/src/staging.rs"),
        root.join("narwhal3d/native_document_observer.py"),
        root.join("narwhal3d/kernel/__init__.py"),
        root.join("narwhal3d/model.py"),
    ];
    watched.push(lib_parent.join("libnarwhal_document_observer.so"));
    for rel in [
        "Cargo.toml",
        "Cargo.lock",
        "build.rs",
        "native_sdk.cpp",
        "observer_abi.h",
        "src/lib.rs",
    ] {
        watched.push(here.join(rel));
    }
    let mut frozen = BTreeMap::new();
    for path in &watched {
        frozen.insert(path.to_string_lossy().into_owned(), sha256_file(path)?);
    }

    let core_resolved = fs::canonicalize(&args.core).unwrap_or_else(|_| args.core.clone());
    let core_env = core_resolved.to_string_lossy().into_owned();
    let mut logs = Map::new();

    let run_step = |logs: &mut Map<String, Value>,
                    label: &str,
                    script: &Path,
                    cur_library: &Path,
                    cur_receipt: &Path,
                    flags: &[String],
                    red: Option<&str>,
                    crash: bool|
     -> Result<(), String> {
        let is_admission = script.file_name().and_then(|n| n.to_str())
            == Some("test_master_lifetime_admission.py");
        let mut cmd = Command::new("timeout");
        cmd.args(["--kill-after=5s", "120s"])
            .arg(&args.python)
            .arg("-B")
            .arg(script);
        if !is_admission {
            cmd.arg("--library")
                .arg(cur_library)
                .arg("--receipt")
                .arg(cur_receipt)
                .args(flags);
        }
        cmd.envs(lifetime_child_env(&core_env));
        let output = cmd
            .output()
            .map_err(|err| format!("failed to run {label}: {err}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let log_path = args.output.join(format!("{label}.log"));
        fs::write(&log_path, &text)
            .map_err(|err| format!("failed to write {}: {err}", log_path.display()))?;
        let rc = status_returncode(output.status);
        let good = if let Some(witness) = red {
            if crash {
                rc == -11 && text.contains("explicit loader close request exercised")
            } else {
                rc == 1 && text.contains(&format!("AssertionError: {witness}"))
            }
        } else {
            let mut ok = rc == 0;
            if !is_admission {
                ok = ok && (text.contains("passed") || text.contains("PASS explicit unload"));
            }
            ok
        };
        if !good {
            return Err(format!(
                "{label} unexpected result {rc}: {}",
                log_path.display()
            ));
        }
        let status_label = if red.is_some() { "RED" } else { "GREEN" };
        logs.insert(
            label.to_string(),
            json!({
                "status": status_label,
                "returncode": rc,
                "log_sha256": sha256_file(&log_path)?,
            }),
        );
        println!("{label} {status_label}");
        Ok(())
    };

    let here_py = here
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('\'', "\\'");
    let prefix = format!("import sys\nsys.path.insert(0,'{here_py}')\n");

    let make_probe = |name: &str, anchor: &str, replacement: &str| -> Result<PathBuf, String> {
        let src = fs::read_to_string(here.join(name))
            .map_err(|err| format!("failed to read {name}: {err}"))?;
        if src.matches(anchor).count() != 1 {
            return Err("qualification probe anchor changed".into());
        }
        let patched = src.replacen(anchor, &format!("{ADMISSION_SNIPPET}\n{replacement}"), 1);
        let dest = args.output.join(name);
        fs::write(&dest, format!("{prefix}{patched}"))
            .map_err(|err| format!("failed to write probe {name}: {err}"))?;
        Ok(dest)
    };
    let native_probe = make_probe(
        "test_master_lifetime.py",
        "observer,n=admitted_observer(a,check)",
        "observer,n=qualify_candidate(a,check)",
    )?;
    let product_probe = make_probe(
        "test_master_lifetime_product.py",
        "observer, native = admitted_observer(args, admission_check)",
        "observer, native = qualify_candidate(args, admission_check)",
    )?;

    run_step(
        &mut logs,
        "control",
        &native_probe,
        &args.library,
        &args.receipt,
        &[
            "--output".into(),
            args.output.join("native").to_string_lossy().into_owned(),
        ],
        None,
        false,
    )?;
    run_step(
        &mut logs,
        "history",
        &product_probe,
        &args.library,
        &args.receipt,
        &[
            "--output".into(),
            args.output
                .join("product.json")
                .to_string_lossy()
                .into_owned(),
        ],
        None,
        false,
    )?;
    for (mutation, witness) in [
        (
            "unconditional-retention",
            "20 pruned redo cycles bound retained master count",
        ),
        (
            "premature-eviction",
            "legitimate native owner still resolves exact master",
        ),
    ] {
        run_step(
            &mut logs,
            &format!("mutation-{mutation}"),
            &native_probe,
            &args.library,
            &args.receipt,
            &[
                "--cycles".into(),
                "20".into(),
                "--mutation".into(),
                mutation.into(),
                "--output".into(),
                args.output.join(mutation).to_string_lossy().into_owned(),
            ],
            Some(witness),
            false,
        )?;
    }
    for (mutation, witness) in [
        (
            "rollback-owner",
            "opaque rollback payload explicitly owns master",
        ),
        (
            "publication-clear",
            "legitimate native owner retains master",
        ),
        ("drop-shared", "legitimate native owner retains master"),
    ] {
        run_step(
            &mut logs,
            &format!("history-{mutation}"),
            &product_probe,
            &args.library,
            &args.receipt,
            &[
                "--cycles".into(),
                "20".into(),
                "--mutation".into(),
                mutation.into(),
                "--output".into(),
                args.output
                    .join(format!("{mutation}.json"))
                    .to_string_lossy()
                    .into_owned(),
            ],
            Some(witness),
            false,
        )?;
    }
    run_step(
        &mut logs,
        "capability",
        &here.join("test_master_lifetime_admission.py"),
        &args.library,
        &args.receipt,
        &[],
        None,
        false,
    )?;

    let cpp_source = fs::read_to_string(here.join("observer.cpp"))
        .map_err(|err| format!("failed to read observer.cpp: {err}"))?;
    let source_tree = PathBuf::from(
        record
            .get("source_tree")
            .and_then(Value::as_str)
            .ok_or_else(|| "receipt missing source_tree".to_string())?,
    );
    let pic_inputs_obj = record
        .get("pic_inputs")
        .and_then(Value::as_object)
        .ok_or_else(|| "receipt missing pic_inputs".to_string())?;
    let archives: Vec<PathBuf> = pic_inputs_obj.keys().map(PathBuf::from).collect();
    let lock_dir = default_lock_dir();

    let anchors = [
        (
            "copy",
            "return host_userdata_class;",
            "return ON_UserData::ClassId();",
        ),
        ("unload", "if(pinned->count(address))return;", "return;"),
    ];
    for (label, old, new) in anchors {
        if cpp_source.matches(old).count() != 1 {
            return Err("native mutation anchor changed".into());
        }
        let directory = args.output.join(label);
        fs::create_dir(&directory)
            .map_err(|err| format!("failed to create {}: {err}", directory.display()))?;
        let candidate = directory.join("observer.cpp");
        fs::write(&candidate, cpp_source.replacen(old, new, 1))
            .map_err(|err| format!("failed to write candidate cpp: {err}"))?;
        let mutated_library = directory.join("_narwhal_document_observer.so");
        crate::qualify_cmd::build_native_variant(&root, &candidate, &source_tree, &archives)?;
        let build_cmd = linux_compile_command(&LinuxCompileInputs {
            candidate_source: &candidate,
            library: &mutated_library,
            python_include: &args.python_include,
            source_tree: &source_tree,
            archives: &archives,
            root: &root,
            lock_dir: &lock_dir,
            mode_override: None,
        });
        if execute_logged(&root, &build_cmd, &directory.join("build.log"))? != 0 {
            return Err("native mutation build failure".into());
        }
        let observer_cmd = vec![
            args.python.to_string_lossy().into_owned(),
            "-B".into(),
            root.join("spike/test_document_registry_observer.py")
                .to_string_lossy()
                .into_owned(),
            "--library".into(),
            mutated_library.to_string_lossy().into_owned(),
            "--rust-check".into(),
            args.rust_check.to_string_lossy().into_owned(),
        ];
        if execute_logged(&root, &observer_cmd, &directory.join("observer.log"))? != 0 {
            return Err("ordinary native mutation observer control failed".into());
        }
        let mut mutated_record = record.clone();
        if let Some(obj) = mutated_record.as_object_mut() {
            obj.insert(
                "entries".into(),
                json!([{
                    "label": "control",
                    "status": "GREEN",
                    "sha256": sha256_file(&mutated_library)?,
                    "native_abi_sha256": sha256_file(&directory.join("libnarwhal_document_observer.so"))?,
                }]),
            );
        }
        let mutated_receipt = directory.join("build.json");
        let rendered = serde_json::to_string(&mutated_record)
            .map_err(|err| format!("failed to serialize mutated receipt: {err}"))?;
        fs::write(&mutated_receipt, rendered)
            .map_err(|err| format!("failed to write mutated receipt: {err}"))?;

        let mut flags = vec![
            "--cycles".into(),
            "20".into(),
            "--output".into(),
            directory.join("result").to_string_lossy().into_owned(),
        ];
        if label == "unload" {
            flags.push("--unload-child".into());
        }
        let probe = if label == "copy" {
            let p = directory.join("copy_probe.py");
            fs::write(&p, format!("{prefix}{COPY_PROBE_BODY}"))
                .map_err(|err| format!("failed to write copy_probe.py: {err}"))?;
            p
        } else {
            native_probe.clone()
        };
        run_step(
            &mut logs,
            &format!("mutation-{label}"),
            &probe,
            &mutated_library,
            &mutated_receipt,
            &flags,
            Some("saved original wheel Duplicate retains lease"),
            label == "unload",
        )?;
        if label == "copy" {
            run_step(
                &mut logs,
                "restored-copy",
                &probe,
                &args.library,
                &args.receipt,
                &[],
                None,
                false,
            )?;
        }
    }

    for (path_str, digest) in &frozen {
        if sha256_file(Path::new(path_str))? != *digest {
            return Err("qualification inputs changed".into());
        }
    }

    let source_sha = record
        .get("source_sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| "receipt missing source_sha256".to_string())?
        .to_string();
    let loader_sha = record
        .get("integration")
        .and_then(|v| v.get("loader_sha256"))
        .and_then(Value::as_str)
        .ok_or_else(|| "receipt missing integration.loader_sha256".to_string())?
        .to_string();

    // Anchor 3 (proof-host-stock):
    let proof_host_sha256 = record_host_sha.clone();
    let proof = json!({
        "abi": 1,
        "platform": "linux-x86_64",
        "library_sha256": sha256_file(&args.library)?,
        "native_abi_sha256": sha256_file(&lib_parent.join("libnarwhal_document_observer.so"))?,
        "host_sha256": proof_host_sha256,
        "source_sha256": source_sha,
        "loader_sha256": loader_sha,
        "checks": lifetime_checks_json(),
        "qualified_inputs": frozen,
        "evidence": logs,
    });
    if let Some(obj) = record.as_object_mut() {
        obj.insert("master_lifetime".into(), proof);
    }
    let qualified = args.output.join("build.json");
    let rendered = serde_json::to_string_pretty(&record)
        .map_err(|err| format!("failed to serialize lifetime receipt: {err}"))?;
    fs::write(&qualified, format!("{rendered}\n"))
        .map_err(|err| format!("failed to write qualified build.json: {err}"))?;

    // Mandatory second phase: unmodified tests and actual production admission.
    run_step(
        &mut logs,
        "production-native",
        &here.join("test_master_lifetime.py"),
        &args.library,
        &qualified,
        &[
            "--output".into(),
            args.output
                .join("production-native")
                .to_string_lossy()
                .into_owned(),
        ],
        None,
        false,
    )?;
    run_step(
        &mut logs,
        "production-product",
        &here.join("test_master_lifetime_product.py"),
        &args.library,
        &qualified,
        &[
            "--output".into(),
            args.output
                .join("production-product.json")
                .to_string_lossy()
                .into_owned(),
        ],
        None,
        false,
    )?;

    let logs_rendered = serde_json::to_string_pretty(&Value::Object(logs))
        .map_err(|err| format!("failed to serialize results.json: {err}"))?;
    fs::write(
        args.output.join("results.json"),
        format!("{logs_rendered}\n"),
    )
    .map_err(|err| format!("failed to write results.json: {err}"))?;

    for (path_str, digest) in &frozen {
        if sha256_file(Path::new(path_str))? != *digest {
            return Err("qualification inputs changed before publication".into());
        }
    }

    if args.stage_dev {
        let destination = root.join("artifacts/document-observer/linux-x86_64");
        if root.join("narwhal3d/native/document-observer").exists() {
            return Err(
                "packaged observer shadows development discovery; refusing ambiguous staging"
                    .into(),
            );
        }
        let dest_parent = destination
            .parent()
            .ok_or_else(|| "invalid destination path".to_string())?;
        fs::create_dir_all(dest_parent)
            .map_err(|err| format!("failed to create {}: {err}", dest_parent.display()))?;
        let pair = args.output.join("qualified-pair");
        fs::create_dir(&pair)
            .map_err(|err| format!("failed to create {}: {err}", pair.display()))?;
        let lib_name = args
            .library
            .file_name()
            .ok_or_else(|| "invalid library filename".to_string())?;
        fs::copy(&args.library, pair.join(lib_name))
            .map_err(|err| format!("failed to copy library: {err}"))?;
        fs::copy(
            lib_parent.join("libnarwhal_document_observer.so"),
            pair.join("libnarwhal_document_observer.so"),
        )
        .map_err(|e| e.to_string())?;
        fs::copy(&qualified, pair.join("build.json"))
            .map_err(|err| format!("failed to copy qualified build.json: {err}"))?;
        let assembly = unique_dir(dest_parent, ".lifetime-assembly-")?;
        let stage_res = (|| -> Result<Option<PathBuf>, String> {
            // Anchor 4 (stage-stock):
            staging::stage(
                &root,
                core_parent,
                &assembly,
                "linux-x86_64",
                Some(&pair),
                Some(&args.core),
                &args.sdk_source,
            )?;
            let staged = assembly.join("narwhal3d/native/document-observer");
            let backup = if destination.exists() {
                let b = unique_dir(dest_parent, "preserved-before-lifetime-")?;
                fs::remove_dir(&b)
                    .map_err(|err| format!("failed to prepare backup slot: {err}"))?;
                fs::rename(&destination, &b)
                    .map_err(|err| format!("failed to preserve prior observer dir: {err}"))?;
                Some(b)
            } else {
                None
            };
            if let Err(err) = fs::rename(&staged, &destination) {
                if let Some(ref b) = backup
                    && !destination.exists()
                {
                    let _ = fs::rename(b, &destination);
                }
                return Err(format!("failed to activate lifetime observer: {err}"));
            }
            Ok(backup)
        })();
        let _ = fs::remove_dir_all(&assembly);
        let backup = stage_res?;
        let backup_str = backup
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "None".into());
        println!(
            "STAGED_LIFETIME {} BACKUP {backup_str}",
            destination.display()
        );
    }

    println!("QUALIFIED_LIFETIME_RECEIPT {}", qualified.display());
    Ok(())
}
