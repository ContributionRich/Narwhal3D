//! Build source-bound native helpers in the pinned portable Linux container.
//!
//! `narwhal-source-tools linux-native-build --crate C --source-root R --output O
//! --seed-target T --occt-source S --occt-libs L [--jobs N] [--test]`
//!
//! Build orchestration only (the Rust port of the retired
//! `scripts/build_linux_native.py`, same behaviour): preserves prior compiler
//! targets, uses no network, and writes receipts after checking that every source
//! input stayed unchanged. Probe semantics live in `pure_gate`, `ui_core_probe`
//! and `geometry_artifact_receipt`; this module only sequences them.
use crate::{geometry_artifact_receipt, pure_gate, windows_release::ui_core_source_receipt};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

type R<T> = Result<T, String>;

pub const IMAGE: &str = "quay.io/pypa/manylinux_2_28_x86_64@sha256:1e7b8460ad8fb3fb0fbe1cd818845159ac896b4fd17452d56e892c291f3b97a8";

/// Crate -> the release artifacts it stages into `<output>/bin`.
pub const COMPONENTS: [(&str, &[&str]); 15] = [
    ("welcome", &["narwhal-welcome"]),
    ("pure_core", &["libnarwhal_pure_core.so"]),
    ("geometry_core", &["libnarwhal_geometry_core.so"]),
    ("platform_core", &["libnarwhal_platform_core.so"]),
    ("selection_core", &["libnarwhal_selection_core.so"]),
    ("cdr_core", &["libnarwhal_cdr_core.so"]),
    ("cdr_multiversion", &["narwhal-cdr-multiversion"]),
    ("document_core", &["narwhal-document-core"]),
    ("library_core", &["narwhal-library-core"]),
    ("application_core", &["libnarwhal_application_core.so"]),
    ("ui_core", &["libnarwhal_ui_core.so"]),
    ("converter_supervisor", &["narwhal-converter-supervisor"]),
    (
        "automation_core",
        &["libnarwhal_automation.so", "narwhal-automation"],
    ),
    ("picture_trace", &["narwhal-picture-trace"]),
    ("picture_pdf", &["narwhal-picture-pdf"]),
];

/// The pure-core probes run on a fresh release build, in receipt order.
pub const PURE_CORE_PROBES: [(&str, &str); 17] = [
    ("pure_core_parser", "PURE_CORE_PARSE_PROBE"),
    ("pure_core_retirement", "PURE_CORE_RETIREMENT_PROBE"),
    ("pure_core_nearest_batch", "PURE_CORE_NEAREST_BATCH_PROBE"),
    ("pure_core_curve_hits", "PURE_CORE_CURVE_HITS_PROBE"),
    (
        "pure_core_curve_record_hits",
        "PURE_CORE_CURVE_RECORD_HITS_PROBE",
    ),
    (
        "pure_core_polyline_nearest",
        "PURE_CORE_POLYLINE_NEAREST_PROBE",
    ),
    ("pure_core_nurbs_record", "PURE_CORE_NURBS_RECORD_PROBE"),
    ("pure_core_line_samples", "PURE_CORE_LINE_SAMPLES_PROBE"),
    (
        "pure_core_polyline_samples",
        "PURE_CORE_POLYLINE_SAMPLES_PROBE",
    ),
    (
        "pure_core_polycurve_samples",
        "PURE_CORE_POLYCURVE_SAMPLES_PROBE",
    ),
    ("pure_core_remove_join_cv", "PURE_CORE_REMOVE_JOIN_PROBE"),
    ("pure_core_offset_fit", "PURE_CORE_OFFSET_FIT_PROBE"),
    ("pure_core_dxf_approx", "PURE_CORE_DXF_APPROX_PROBE"),
    ("pure_core_surface_offset", "PURE_CORE_SURFACE_OFFSET_PROBE"),
    ("pure_core_planar_area", "PURE_CORE_PLANAR_AREA_PROBE"),
    ("pure_core_surface_grid", "PURE_CORE_SURFACE_GRID_PROBE"),
    (
        "pure_core_surface_display",
        "PURE_CORE_SURFACE_DISPLAY_PROBE",
    ),
];

pub fn components(crate_: &str) -> Option<&'static [&'static str]> {
    COMPONENTS
        .iter()
        .find(|(name, _)| *name == crate_)
        .map(|(_, artifacts)| *artifacts)
}

pub fn digest(path: &Path) -> R<String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> R<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if path.is_dir() {
            // A symlink to a directory is listed as a directory and never descended.
            if !kind.is_symlink()
                && !matches!(name.to_str(), Some(".git" | "target" | "__pycache__"))
            {
                visit(root, &path, out)?;
            }
        } else if kind.is_symlink() {
            return Err(format!("unreviewed source symlink: {}", path.display()));
        } else {
            out.insert(relative(root, &path), digest(&path)?);
        }
    }
    Ok(())
}

/// Every source input of a crate, `relative path -> sha256`.
pub fn inventory(root: &Path, crate_: &str) -> R<BTreeMap<String, String>> {
    if crate_ == "geometry_core" {
        return geometry_artifact_receipt::source_inventory(root);
    }
    let mut roots = vec![root.join("native").join(crate_)];
    match crate_ {
        // The icon, and the path crates for Recent-file previews and the startup entry.
        "welcome" => roots.extend(
            [
                "launch/narwhal3d.png",
                "native/document_core",
                "native/startup",
            ]
            .map(|p| root.join(p)),
        ),
        "cdr_multiversion" => roots.push(root.join("native/vendor/tracedraw")),
        // Path crates compiled into the library (Cargo.toml); their bytes are inputs too.
        "application_core" => roots.extend(
            [
                "native/command_core",
                "native/pure_core",
                "native/startup",
                "native/app_paths",
            ]
            .map(|p| root.join(p)),
        ),
        _ => {}
    }
    let mut out = BTreeMap::new();
    for base in roots {
        if base.is_file() {
            out.insert(relative(root, &base), digest(&base)?);
        } else if base.is_dir() {
            visit(root, &base, &mut out)?;
        } else {
            return Err(format!("missing input: {}", base.display()));
        }
    }
    Ok(out)
}

pub struct Args {
    pub crate_: String,
    pub source_root: PathBuf,
    pub output: PathBuf,
    pub seed_target: PathBuf,
    pub occt_source: PathBuf,
    pub occt_libs: PathBuf,
    pub jobs: u32,
    pub test: bool,
}

pub fn parse_args(args: &[String]) -> R<Args> {
    let mut map: BTreeMap<&str, String> = BTreeMap::new();
    let mut test = false;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--test" => test = true,
            "--crate" | "--source-root" | "--output" | "--seed-target" | "--occt-source"
            | "--occt-libs" | "--jobs" => {
                let value = args.get(i + 1).ok_or(format!("{flag} needs a value"))?;
                map.insert(flag, value.clone());
                i += 1;
            }
            _ => return Err(format!("unknown argument: {flag}")),
        }
        i += 1;
    }
    let mut take = |flag: &str| map.remove(flag).ok_or(format!("{flag} is required"));
    let crate_ = take("--crate")?;
    if components(&crate_).is_none() {
        return Err(format!("unknown --crate {crate_}"));
    }
    let paths = [
        "--source-root",
        "--output",
        "--seed-target",
        "--occt-source",
        "--occt-libs",
    ]
    .map(|f| take(f).map(PathBuf::from));
    let [source_root, output, seed_target, occt_source, occt_libs] = paths;
    let jobs = match map.remove("--jobs") {
        Some(j) => j.parse().map_err(|_| format!("bad --jobs {j}"))?,
        None => 2,
    };
    if !(1..=4).contains(&jobs) {
        return Err("jobs must be 1..4".into());
    }
    Ok(Args {
        crate_,
        source_root: source_root?,
        output: output?,
        seed_target: seed_target?,
        occt_source: occt_source?,
        occt_libs: occt_libs?,
        jobs,
        test,
    })
}

fn absolute(path: &Path) -> R<PathBuf> {
    if let Ok(p) = fs::canonicalize(path) {
        return Ok(p);
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    Ok(cwd.join(path))
}

/// The exact `podman run` argv for one crate build.
pub fn container_command(
    a: &Args,
    root: &Path,
    target: &Path,
    home: &Path,
    occt_source: &Path,
    occt_libs: &Path,
) -> Vec<String> {
    let mode = if a.test { "test" } else { "build" };
    let mut c: Vec<String> = [
        "podman",
        "run",
        "--rm",
        "--name",
        &format!("narwhal048-native-{}", a.crate_),
        "--timeout=1800",
        "--pull=never",
        "--network=none",
        "--read-only",
        &format!("--cpus={}", a.jobs),
        "--memory=4g",
        "--memory-swap=4g",
        "--pids-limit=512",
        "--security-opt",
        "label=disable",
        "--security-opt",
        "no-new-privileges",
        "--tmpfs",
        "/tmp:rw,size=512m",
        "--tmpfs",
        "/cargohome:rw,size=32m",
    ]
    .map(String::from)
    .to_vec();
    for (source, destination, access) in [
        (root.to_path_buf(), "/proj", "ro"),
        (target.to_path_buf(), "/target", "rw"),
        (home.join(".rustup"), "/rustup", "ro"),
        (home.join(".cargo/registry"), "/cargohome/registry", "ro"),
        (home.join(".cargo/git"), "/cargohome/git", "ro"),
        (occt_source.to_path_buf(), "/occt-source", "ro"),
        (occt_libs.to_path_buf(), "/occt-libs", "ro"),
    ] {
        c.push("-v".into());
        c.push(format!("{}:{destination}:{access}", source.display()));
    }
    for value in [
        "PATH=/rustup/toolchains/1.95.0-x86_64-unknown-linux-gnu/bin:/opt/rh/gcc-toolset-14/root/usr/bin:/usr/local/bin:/usr/bin:/bin",
        "CARGO_HOME=/cargohome", "RUSTUP_HOME=/rustup", "CARGO_TARGET_DIR=/target",
        "CARGO_NET_OFFLINE=true", "CARGO_INCREMENTAL=0", "HOME=/tmp/home",
        "NARWHAL_OCCT_SOURCE_DIR=/occt-source", "NARWHAL_OCCT_LIB_DIR=/occt-libs",
        "LD_LIBRARY_PATH=/occt-libs", "LC_ALL=C", "TZ=UTC",
    ] {
        c.push("-e".into());
        c.push(value.into());
    }
    c.extend(
        [
            "-w".to_string(),
            format!("/proj/native/{}", a.crate_),
            IMAGE.into(),
            "cargo".into(),
            mode.into(),
        ]
        .into_iter()
        .chain(["--release", "--frozen", "--offline", "--jobs"].map(String::from))
        .chain([a.jobs.to_string()]),
    );
    c
}

fn write_json(path: &Path, value: &Value, pretty: bool) -> R<()> {
    let text = if pretty {
        serde_json::to_string_pretty(value)
    } else {
        serde_json::to_string(value)
    }
    .map_err(|e| e.to_string())?;
    fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

/// Probe a freshly built pure-core library with every pinned probe.
pub fn probe_pure_core(library: &Path, root: &Path) -> R<Map<String, Value>> {
    let metadata = pure_gate::metadata();
    let mut out = Map::new();
    for (key, name) in PURE_CORE_PROBES {
        let mut request = json!({"library": library, "name": name, "root": root});
        let identity = format!("{}_IDENTITY", name.trim_end_matches("_PROBE"));
        if let Some(expected) = metadata.get(&identity) {
            request["expected_identity"] = expected.clone();
        }
        out.insert(key.into(), pure_gate::probe(&request)?);
    }
    Ok(out)
}

/// Copy the built artifacts into `<output>/bin` and write the source-bound receipts.
/// Refuses to replace a previously staged artifact with different bytes.
pub fn stage(
    crate_: &str,
    target: &Path,
    out: &Path,
    before: &BTreeMap<String, String>,
    geometry_probe: Option<&Value>,
) -> R<()> {
    let bin = out.join("bin");
    fs::create_dir_all(&bin).map_err(|e| e.to_string())?;
    for name in components(crate_).ok_or(format!("unknown crate {crate_}"))? {
        let (source, destination) = (target.join("release").join(name), bin.join(name));
        if destination.exists() && digest(&destination)? != digest(&source)? {
            return Err(format!(
                "refusing to overwrite previously staged {}",
                destination.display()
            ));
        }
        fs::copy(&source, &destination).map_err(|e| format!("{}: {e}", source.display()))?;
    }
    if crate_ == "geometry_core" {
        let lib = bin.join("libnarwhal_geometry_core.so");
        let receipt = geometry_artifact_receipt::metadata()["source_receipt"]
            .as_str()
            .ok_or("geometry source receipt name missing")?
            .to_string();
        write_json(
            &bin.join(receipt),
            &json!({"inputs": before, "sha256": digest(&lib)?,
                    "geometry_core": geometry_probe.ok_or("geometry probe missing")?}),
            false,
        )?;
    }
    if crate_ == "ui_core" {
        let lib = bin.join("libnarwhal_ui_core.so");
        write_json(
            &bin.join(ui_core_source_receipt()),
            &json!({"inputs": before, "sha256": digest(&lib)?}),
            false,
        )?;
    }
    Ok(())
}

pub fn run(a: &Args) -> R<PathBuf> {
    let root = absolute(&a.source_root)?;
    let out = absolute(&a.output)?;
    if out == root || out.starts_with(&root) {
        return Err("output must be outside source".into());
    }
    for path in [&root, &a.seed_target, &a.occt_source, &a.occt_libs] {
        if !path.is_dir() {
            return Err(format!("missing input directory: {}", path.display()));
        }
    }
    let (occt_source, occt_libs) = (absolute(&a.occt_source)?, absolute(&a.occt_libs)?);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let target = out.join(format!("{}-target", a.crate_));
    if !target.exists() {
        let status = Command::new("cp")
            .args(["-a", "--reflink=auto"])
            .arg(&a.seed_target)
            .arg(&target)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("seeding the target failed".into());
        }
    }
    let before = inventory(&root, &a.crate_)?;
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME unset")?);
    let mode = if a.test { "test" } else { "build" };
    let command = container_command(a, &root, &target, &home, &occt_source, &occt_libs);
    let log = out.join(format!("{}-{mode}.log", a.crate_));
    let stream = fs::File::create(&log).map_err(|e| e.to_string())?;
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .stdout(stream.try_clone().map_err(|e| e.to_string())?)
        .stderr(stream)
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", command[0]))?;
    let deadline = std::time::Instant::now() + Duration::from_secs(1830);
    let code = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status.code().unwrap_or(-1);
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{}: container build timed out", a.crate_));
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let after = inventory(&root, &a.crate_)?;
    let receipt_path = out.join(format!("{}-{mode}-receipt.json", a.crate_));
    let mut receipt = json!({"command": command, "inputs": before,
        "source_unchanged": before == after, "returncode": code, "log_sha256": digest(&log)?});
    write_json(&receipt_path, &receipt, true)?;
    if code != 0 || before != after {
        return Err(format!(
            "{}: failed or source changed; inspect {}",
            a.crate_,
            log.display()
        ));
    }
    if !a.test {
        let library = |name: &str| target.join("release").join(name);
        if a.crate_ == "geometry_core" {
            let interpreter = occt_libs
                .ancestors()
                .nth(4)
                .ok_or("occt-libs has no runtime root")?
                .join("bin/python3.13");
            let ld = occt_libs.to_string_lossy().into_owned();
            let mut env: Map<String, Value> =
                std::env::vars().map(|(k, v)| (k, v.into())).collect();
            env.insert("LD_LIBRARY_PATH".into(), ld.into());
            env.insert("PYTHONDONTWRITEBYTECODE".into(), "1".into());
            let probe = geometry_artifact_receipt::dispatch(&json!({
                "action": "probe", "library": library("libnarwhal_geometry_core.so"),
                "python": interpreter, "probe_root": root, "environment": env}))?;
            receipt["geometry_core"] = probe;
            write_json(&receipt_path, &receipt, true)?;
        }
        if a.crate_ == "pure_core" {
            for (k, v) in probe_pure_core(&library("libnarwhal_pure_core.so"), &root)? {
                receipt[k] = v;
            }
            write_json(&receipt_path, &receipt, true)?;
        }
        stage(
            &a.crate_,
            &target,
            &out,
            &before,
            receipt.get("geometry_core"),
        )?;
    }
    Ok(receipt_path)
}

pub fn cli(args: &[String]) -> R<()> {
    let a = parse_args(args)?;
    let receipt = run(&a)?;
    let mode = if a.test { "test" } else { "build" };
    println!("{} {mode}: passed; receipt {}", a.crate_, receipt.display());
    Ok(())
}
