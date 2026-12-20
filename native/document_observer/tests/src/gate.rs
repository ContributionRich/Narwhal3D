//! Build/qualify the required Linux document observer from hash-pinned sources.
//!
//! No Blender rebuild, bundled wheel replacement, release/tag change, or Python fallback.
//! Compiler caches stay on disk outside the checkout; all compiler runs are bounded.

use crate::{
    archive::{extract_tar_gz, verify_sdist_and_tree},
    qualify_cmd::{
        ParseOutcome, QualifyArgs, check_linux_mem_available, default_lock_dir, heavy_lock_path,
        memory_prefix, run_qualify,
    },
    staging::{SDIST_SHA256, sha256_file},
};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const SDIST_URL: &str = "https://files.pythonhosted.org/packages/f6/0a/b60de8b663fb898b7a9bc7f8a3b93c5fa32733defccbafb70d0b0bad8e4b/rhino3dm-8.35.0.tar.gz";
pub const MAX_DOWNLOAD_BYTES: u64 = 80 * 1024 * 1024;

pub const SYSTEM_CA_BUNDLES: &[&str] = &[
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/ssl/ca-bundle.pem",
];

pub const GATE_USAGE: &str = "\
Usage: observer-gate [OPTIONS]

Build/qualify the required Linux document observer from hash-pinned sources.

Options:
  --root <PATH>            Repository root (default: current directory)
  --work-dir <PATH>        External work/cache directory (default: $NARWHAL_OBSERVER_WORK or /var/tmp/nw-document-observer)
  --python <PATH>          Target CPython 3.13 executable
  --python-include <PATH>  CPython 3.13 include directory
  --stage-dev              Stage the qualified pair into artifacts/document-observer/linux-x86_64
  --mutations              Compile and observe RED for every observer mutation
  -h, --help               Show this help message
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsTrustPlan {
    pub verify_tls: bool,
    pub check_hostname: bool,
    pub cafile_override: Option<String>,
}

/// Resolve TLS trust store: never unverified; fall back to the first existing system CA bundle
/// only when neither environment nor default trust store paths are configured.
pub fn resolve_ca_bundle(
    env_cafile: Option<&str>,
    env_capath: Option<&str>,
    default_cafile: Option<&str>,
    default_capath: Option<&str>,
    bundles: &[&str],
) -> TlsTrustPlan {
    let has_configured = [env_cafile, env_capath, default_cafile, default_capath]
        .iter()
        .any(|opt| opt.is_some_and(|v| !v.is_empty()));
    let cafile_override = if has_configured {
        None
    } else {
        bundles
            .iter()
            .find(|candidate| Path::new(candidate).is_file())
            .map(|candidate| (*candidate).to_string())
    };
    TlsTrustPlan {
        verify_tls: true,
        check_hostname: true,
        cafile_override,
    }
}

pub fn download_command(url: &str, dest: &Path, trust: &TlsTrustPlan) -> Vec<String> {
    let mut cmd = vec![
        "curl".into(),
        "--fail".into(),
        "--silent".into(),
        "--show-error".into(),
        "--location".into(),
        "--max-time".into(),
        "120".into(),
        "--max-filesize".into(),
        MAX_DOWNLOAD_BYTES.to_string(),
        "--output".into(),
        dest.to_string_lossy().into_owned(),
    ];
    if let Some(cafile) = &trust.cafile_override {
        cmd.push("--cacert".into());
        cmd.push(cafile.clone());
    }
    cmd.push(url.into());
    cmd
}

/// Explicit env, else headers made by `scripts/setup_dev_native.sh`, else a Blender source tree.
pub fn default_python_include(root: &Path, env_override: Option<&str>) -> PathBuf {
    if let Some(explicit) = env_override
        && !explicit.is_empty()
    {
        return PathBuf::from(explicit);
    }
    for rel in [
        "tools/cpython-3.13-include/python3.13",
        "tools/blender-src/lib/linux_x64/python/include/python3.13",
    ] {
        let candidate = root.join(rel);
        if candidate.join("Python.h").is_file() {
            return candidate;
        }
    }
    root.join("tools/cpython-3.13-include/python3.13")
}

pub fn verify_sources(
    archive: &Path,
    tree: &Path,
    expected_sdist_sha: &str,
) -> Result<BTreeMap<String, String>, String> {
    verify_sdist_and_tree(
        archive,
        tree,
        expected_sdist_sha,
        "modified/missing observer dependency",
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRunSpec {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub timeout_seconds: u32,
}

/// One bounded gate command: argv, timeout seconds, and whether it takes the
/// heavy-build lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateStep {
    pub argv: Vec<String>,
    pub seconds: u32,
    pub heavy: bool,
}

/// The compact-proof inputs the gate builds fresh before qualification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactProofSteps {
    pub steps: Vec<GateStep>,
    pub fixture: PathBuf,
    pub checker: PathBuf,
    pub bounds_checker: PathBuf,
}

/// Build the Rust final-byte oracle (`compact-observer-check`) and size checker
/// (`model_bounds`), compile `tests/model_fixture.cpp` against the PIC openNURBS
/// build, and write the >128 MiB fixture document from the pinned source.
pub fn compact_proof_steps(
    root: &Path,
    tree: &Path,
    build: &Path,
    target: &Path,
    work: &Path,
) -> CompactProofSteps {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let fixture_tool = work.join("compact-model-fixture");
    let fixture = work.join("compact-model-fixture.3dm");
    let mut compile: Vec<String> = vec![
        "g++".into(),
        "-std=c++17".into(),
        "-O2".into(),
        format!("-I{}", s(&tree.join("src/lib/opennurbs"))),
        s(&root.join("native/document_observer/tests/model_fixture.cpp")),
        "-Wl,--start-group".into(),
    ];
    compile.extend(
        [
            "libopennurbsStatic.a",
            "android_uuid/libandroid_uuid.a",
            "freetype263/libopennurbs_public_freetype.a",
            "zlib/libzlib.a",
        ]
        .iter()
        .map(|item| s(&build.join(item))),
    );
    compile.extend([
        "-Wl,--end-group".into(),
        "-lpthread".into(),
        "-o".into(),
        s(&fixture_tool),
    ]);
    CompactProofSteps {
        steps: vec![
            GateStep {
                argv: vec![
                    "cargo".into(),
                    "+1.95.0".into(),
                    "build".into(),
                    "--manifest-path".into(),
                    s(&root.join("native/document_observer/tests/Cargo.toml")),
                    "--locked".into(),
                    "--offline".into(),
                    "--target-dir".into(),
                    s(target),
                    "--bin".into(),
                    "compact-observer-check".into(),
                    "--bin".into(),
                    "model_bounds".into(),
                ],
                seconds: 600,
                heavy: true,
            },
            GateStep {
                argv: compile,
                seconds: 180,
                heavy: true,
            },
            // Always fresh from the pinned source.
            GateStep {
                argv: vec![s(&fixture_tool), s(&fixture)],
                seconds: 180,
                heavy: false,
            },
        ],
        fixture,
        checker: target.join("debug/compact-observer-check"),
        bounds_checker: target.join("debug/model_bounds"),
    }
}

pub fn gate_run_spec(
    root: &Path,
    command: &[String],
    seconds: u32,
    heavy: bool,
    lock_dir: &Path,
    mode_override: Option<&str>,
) -> GateRunSpec {
    let mut argv = Vec::new();
    if heavy {
        argv.extend([
            "flock".into(),
            "-w".into(),
            "120".into(),
            heavy_lock_path(lock_dir),
        ]);
    }
    // OURS: the single-job cargo build of application_core (which now links command_core's
    // full engine) peaks above 1 GiB, so the compile step gets a larger bound; every
    // qualified runtime step keeps 1 GiB.
    let limit = if command.first().is_some_and(|c| c == "cargo") {
        "3072M"
    } else {
        "1024M"
    };
    argv.extend(memory_prefix(root, limit, mode_override));
    argv.extend([
        "timeout".into(),
        "--kill-after=5s".into(),
        format!("{seconds}s"),
    ]);
    argv.extend(command.iter().cloned());
    let mut env_map = BTreeMap::new();
    env_map.insert("CARGO_BUILD_JOBS".into(), "1".into());
    env_map.insert("CMAKE_BUILD_PARALLEL_LEVEL".into(), "1".into());
    GateRunSpec {
        argv,
        env: env_map,
        timeout_seconds: seconds + 140,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateArgs {
    pub root: PathBuf,
    pub work_dir: PathBuf,
    pub python: PathBuf,
    pub python_include: PathBuf,
    pub stage_dev: bool,
    pub mutations: bool,
}

pub fn parse_gate_args(raw: &[String]) -> Result<ParseOutcome<GateArgs>, String> {
    let mut root: Option<PathBuf> = None;
    let mut work_dir: Option<PathBuf> = None;
    let mut python: Option<PathBuf> = None;
    let mut python_include: Option<PathBuf> = None;
    let mut stage_dev = false;
    let mut mutations = false;

    let mut i = 0;
    while i < raw.len() {
        let flag = raw[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<PathBuf, String> {
            *idx += 1;
            raw.get(*idx)
                .map(PathBuf::from)
                .ok_or_else(|| format!("missing value for {name}"))
        };
        match flag {
            "-h" | "--help" => return Ok(ParseOutcome::Help(GATE_USAGE.to_string())),
            "--root" => root = Some(next_val(&mut i, "--root")?),
            "--work-dir" => work_dir = Some(next_val(&mut i, "--work-dir")?),
            "--python" => python = Some(next_val(&mut i, "--python")?),
            "--python-include" => python_include = Some(next_val(&mut i, "--python-include")?),
            "--stage-dev" => stage_dev = true,
            "--mutations" => mutations = true,
            other => return Err(format!("unrecognized argument: {other}")),
        }
        i += 1;
    }

    let resolved_root = match root {
        Some(r) => r,
        None => env::current_dir().map_err(|err| format!("failed to get current_dir: {err}"))?,
    };
    let resolved_work = match work_dir {
        Some(w) => w,
        None => env::var_os("NARWHAL_OBSERVER_WORK")
            .filter(|v| !v.is_empty())
            .map_or_else(
                || PathBuf::from("/var/tmp/nw-document-observer"),
                PathBuf::from,
            ),
    };
    let resolved_python = python.unwrap_or_else(|| {
        resolved_root.join("tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13")
    });
    let env_inc = env::var("NARWHAL_PYTHON_INCLUDE").ok();
    let resolved_include = python_include
        .unwrap_or_else(|| default_python_include(&resolved_root, env_inc.as_deref()));

    Ok(ParseOutcome::Parsed(GateArgs {
        root: resolved_root,
        work_dir: resolved_work,
        python: resolved_python,
        python_include: resolved_include,
        stage_dev,
        mutations,
    }))
}

fn run_spec(root: &Path, spec: &GateRunSpec, display_cmd: &[String]) -> Result<(), String> {
    println!("==> {}", display_cmd.join(" "));
    let (program, rest) = spec
        .argv
        .split_first()
        .ok_or_else(|| "empty gate command".to_string())?;
    let status = Command::new(program)
        .args(rest)
        .current_dir(root)
        .envs(&spec.env)
        .status()
        .map_err(|err| format!("failed to run {program}: {err}"))?;
    if !status.success() {
        return Err(format!(
            "command failed with status {:?}: {}",
            status.code(),
            display_cmd.join(" ")
        ));
    }
    Ok(())
}

pub fn run_gate(args: &GateArgs) -> Result<(), String> {
    if !(cfg!(target_os = "linux") && cfg!(target_arch = "x86_64")) {
        return Err(
            "document observer runtime qualification currently covers Linux x86_64 only".into(),
        );
    }
    check_linux_mem_available()?;
    if !args.python.is_file() || !args.python_include.join("Python.h").is_file() {
        return Err(
            "matching bundled Python and CPython3.13 SDK headers required; use --python/--python-include"
                .into(),
        );
    }
    let root = fs::canonicalize(&args.root).unwrap_or_else(|_| args.root.clone());
    fs::create_dir_all(&args.work_dir)
        .map_err(|err| format!("failed to create {}: {err}", args.work_dir.display()))?;
    let work = fs::canonicalize(&args.work_dir).unwrap_or_else(|_| args.work_dir.clone());
    if work.starts_with(&root) {
        return Err("observer dependency/cache directory must be outside the project".into());
    }

    let archive = work.join("rhino3dm-8.35.0.tar.gz");
    if !archive.is_file() {
        let download = work.join("rhino3dm-8.35.0.tar.download");
        let env_cafile = env::var("SSL_CERT_FILE").ok();
        let env_capath = env::var("SSL_CERT_DIR").ok();
        let trust = resolve_ca_bundle(
            env_cafile.as_deref(),
            env_capath.as_deref(),
            None,
            None,
            SYSTEM_CA_BUNDLES,
        );
        let dl_cmd = download_command(SDIST_URL, &download, &trust);
        let (prog, rest) = dl_cmd
            .split_first()
            .ok_or_else(|| "empty download command".to_string())?;
        let status = Command::new(prog)
            .args(rest)
            .status()
            .map_err(|err| format!("failed to execute curl: {err}"))?;
        if !status.success() {
            let _ = fs::remove_file(&download);
            return Err("source download failed".into());
        }
        let size = fs::metadata(&download)
            .map_err(|err| format!("failed to stat download: {err}"))?
            .len();
        if size > MAX_DOWNLOAD_BYTES {
            let _ = fs::remove_file(&download);
            return Err("source archive exceeds pinned download bound".into());
        }
        if sha256_file(&download)? != SDIST_SHA256 {
            let _ = fs::remove_file(&download);
            return Err("downloaded source hash mismatch".into());
        }
        fs::rename(&download, &archive)
            .map_err(|err| format!("failed to move downloaded sdist: {err}"))?;
    }
    if sha256_file(&archive)? != SDIST_SHA256 {
        return Err("cached source archive hash mismatch".into());
    }

    let tree = work.join("rhino3dm-8.35.0");
    if !tree.exists() {
        extract_tar_gz(&archive, &work)?;
    }
    verify_sources(&archive, &tree, SDIST_SHA256)?;

    let build = work.join("on-observe-pic");
    let lock_dir = default_lock_dir();

    let cmake_cfg = vec![
        "cmake".into(),
        "-S".into(),
        tree.join("src/lib/opennurbs")
            .to_string_lossy()
            .into_owned(),
        "-B".into(),
        build.to_string_lossy().into_owned(),
        "-DCMAKE_BUILD_TYPE=Release".into(),
        "-DCMAKE_POSITION_INDEPENDENT_CODE=ON".into(),
        "-DCMAKE_CXX_FLAGS_RELEASE=-O2".into(),
        "-DCMAKE_C_FLAGS_RELEASE=-O2".into(),
        "-DCMAKE_POLICY_VERSION_MINIMUM=3.5".into(),
    ];
    let cfg_spec = gate_run_spec(&root, &cmake_cfg, 180, true, &lock_dir, None);
    run_spec(&root, &cfg_spec, &cmake_cfg)?;

    let cmake_build = vec![
        "cmake".into(),
        "--build".into(),
        build.to_string_lossy().into_owned(),
        "--target".into(),
        "opennurbsStatic".into(),
        "--parallel".into(),
        "1".into(),
    ];
    let build_spec = gate_run_spec(&root, &cmake_build, 900, true, &lock_dir, None);
    run_spec(&root, &build_spec, &cmake_build)?;

    let target_raw = env::var_os("NARWHAL_OBSERVER_PROBE_TARGET")
        .filter(|v| !v.is_empty())
        .map_or_else(|| work.join("target"), PathBuf::from);
    let target = fs::canonicalize(&target_raw).unwrap_or(target_raw);

    let cargo_cmd = vec![
        "cargo".into(),
        "+1.95.0".into(),
        "build".into(),
        "--manifest-path".into(),
        root.join("native/application_core/Cargo.toml")
            .to_string_lossy()
            .into_owned(),
        "--locked".into(),
        "--offline".into(),
        "--target-dir".into(),
        target.to_string_lossy().into_owned(),
        "--example".into(),
        "observation_check".into(),
    ];
    let cargo_spec = gate_run_spec(&root, &cargo_cmd, 180, true, &lock_dir, None);
    run_spec(&root, &cargo_spec, &cargo_cmd)?;

    // Compact NWWIT01 is the Linux default witness transport, so every staging run
    // regenerates its proof: the Rust final-byte oracle and size checker, and the
    // native >128 MiB SDK fixture document (test-only point clouds).
    let compact = compact_proof_steps(&root, &tree, &build, &target, &work);
    for step in &compact.steps {
        let spec = gate_run_spec(&root, &step.argv, step.seconds, step.heavy, &lock_dir, None);
        run_spec(&root, &spec, &step.argv)?;
    }

    let python_resolved = fs::canonicalize(&args.python).unwrap_or_else(|_| args.python.clone());
    let include_resolved =
        fs::canonicalize(&args.python_include).unwrap_or_else(|_| args.python_include.clone());

    let qualify_args = QualifyArgs {
        root: root.clone(),
        source_tree: tree,
        sdist: archive,
        pic_build: Some(build),
        vcvars: None,
        opennurbs_lib_dir: None,
        python_lib: None,
        python: python_resolved,
        rust_check: target.join("debug/examples/observation_check"),
        python_include: include_resolved,
        output_root: work.join("observer-qualification"),
        core: root.join("artifacts/application-core/linux-x86_64/libnarwhal_application_core.so"),
        mutations: args.mutations,
        stage_dev: args.stage_dev,
        compact_bounds_checker: Some(compact.bounds_checker),
        compact_checker: Some(compact.checker),
        compact_fixture: Some(compact.fixture),
    };
    run_qualify(&qualify_args)?;
    println!("DOCUMENT_OBSERVER_GATE_PASSED");
    Ok(())
}
