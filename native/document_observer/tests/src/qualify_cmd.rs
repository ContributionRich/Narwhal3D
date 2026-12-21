//! Observer build/mutation qualification; `--stage-dev` installs a qualified local pair.
//!
//! Orchestrates the external compiler and host tests against the hash-verified rhino3dm
//! sdist tree. Linux builds against PIC openNURBS archives with `g++`; Windows builds
//! against MSVC `/MD` openNURBS and zlib libraries inside a `vcvars64` environment.

use crate::{
    archive::verify_sdist_and_tree,
    staging::{COMPACT_RESOURCE_CONTRACT, SDIST_SHA256, compact_source_paths, sha256_file},
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub const LINUX_LIBRARY: &str = "_narwhal_document_observer.so";
pub const WINDOWS_LIBRARY: &str = "_narwhal_document_observer.pyd";

pub const WINDOWS_SYSTEM_LIBS: &[&str] = &[
    "shlwapi.lib",
    "usp10.lib",
    "shell32.lib",
    "ole32.lib",
    "rpcrt4.lib",
    "advapi32.lib",
    "user32.lib",
    "gdi32.lib",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObserverMutation {
    pub label: &'static str,
    pub old: &'static str,
    pub new: &'static str,
    pub case: &'static str,
}

pub const MUTATIONS: &[ObserverMutation] = &[
    ObserverMutation {
        label: "omit-master-key",
        old: "const auto key = master_key(*geometry);\n                blob(output, key.data(), key.size());",
        new: "u32(output, 0);",
        case: "test_index_and_masters_carry_the_master_key_the_geometry_names",
    },
    ObserverMutation {
        label: "master-key-case-sensitive",
        old: "ON_wString::EqualOrdinal(entry.m_key, wanted, true)",
        new: "ON_wString::EqualOrdinal(entry.m_key, wanted, false)",
        case: "test_index_and_masters_carry_the_master_key_the_geometry_names",
    },
    ObserverMutation {
        label: "masters-lists-everything",
        old: "if (!seen.insert(id).second) continue;",
        new: "if (!seen.insert(id).second) {}",
        case: "test_index_and_masters_carry_the_master_key_the_geometry_names",
    },
    ObserverMutation {
        label: "omit-geometry",
        old: "archive(output, *geometry, raw, fast_crc);",
        new: "u32(output, 0);",
        case: "test_same_uuid_same_count_raw_replacement_detected",
    },
    ObserverMutation {
        label: "omit-attributes",
        old: "archive(output, *attributes, raw, fast_crc);",
        new: "u32(output, 0);",
        case: "test_attributes_user_text_groups_and_plot_weight_roundtrip",
    },
    ObserverMutation {
        label: "omit-name",
        old: "\n            blob(output, name.Array(), name_length);",
        new: "u32(output, 0);",
        case: "test_unicode_name",
    },
    ObserverMutation {
        label: "wrong-identity",
        old: "\n            append(output, id, 36);",
        new: "append(output, \"00000000-0000-0000-0000-000000000001\", 36);",
        case: "test_same_uuid_same_count_raw_replacement_detected",
    },
    ObserverMutation {
        label: "lazy-solidity",
        old: "if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) (void)brep->IsSolid();",
        new: "(void)copy;",
        case: "test_lazy_open_brep_solidity_query_is_not_a_document_edit",
    },
    ObserverMutation {
        label: "lazy-bounds",
        old: "if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) (void)brep->BoundingBox();",
        new: "(void)copy;",
        case: "test_lazy_brep_bounding_box_query_is_not_a_document_edit",
    },
    ObserverMutation {
        label: "userdata-copy",
        old: "target_attributes->MoveUserData(saved_userdata);",
        new: "(void)saved_userdata;",
        case: "test_complete_attribute_copy_is_detached",
    },
    ObserverMutation {
        label: "copy-counter-witness",
        old: "if (chunk.m_typecode == TCODE_OPENNURBS_CLASS_USERDATA_HEADER)",
        new: "if (false)",
        case: "test_userdata_copy_counters_are_not_geometry_changes",
    },
    ObserverMutation {
        label: "crc-witness",
        old: "if (crc && chunk.m_end_offset >= crc)",
        new: "if (false)",
        case: "test_userdata_copy_counters_are_not_geometry_changes",
    },
    ObserverMutation {
        label: "light-refused",
        old: "\n        const unsigned count = model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);",
        new: "\n        if (model->ActiveComponentCount(ON_ModelComponent::Type::RenderLight) != 0) throw std::runtime_error(\"render-light observation not implemented yet\");\n        const unsigned count = model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);",
        case: "test_render_light_is_not_an_object_row",
    },
    ObserverMutation {
        label: "compact-light-refused",
        old: "\n    const unsigned count = model.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);",
        new: "\n    if (model.ActiveComponentCount(ON_ModelComponent::Type::RenderLight) != 0) throw std::runtime_error(\"render-light observation not implemented yet\");\n    const unsigned count = model.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);",
        case: "test_compact_route_observes_a_render_light_document",
    },
    ObserverMutation {
        label: "compact-omit-attributes",
        old: "const uint64_t attributes_length = compact_archive(spool, 8 + geometry_length, *attributes);",
        new: "const uint64_t attributes_length = attributes ? 1 : 0;",
        case: "test_compact_witness_matches_legacy_and_detects_each_change",
    },
    ObserverMutation {
        label: "compact-spool-not-reset",
        old: "else spool_owner->reset();",
        new: "else {}",
        case: "test_compact_witness_matches_legacy_and_detects_each_change",
    },
    ObserverMutation {
        label: "compact-memory-hash-short",
        old: "provider.bytes(window.data(), size, result.data()",
        new: "provider.bytes(window.data(), size ? size - 1 : 0, result.data()",
        case: "test_compact_witness_matches_legacy_and_detects_each_change",
    },
    ObserverMutation {
        label: "object-count-lights",
        old: "return PyLong_FromUnsignedLong(bound->m_model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry));",
        new: "return PyLong_FromUnsignedLong(bound->m_model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry) + bound->m_model->ActiveComponentCount(ON_ModelComponent::Type::RenderLight));",
        case: "test_render_light_is_not_an_object_row",
    },
    ObserverMutation {
        label: "digest-budget-ignored",
        old: "std::min(max_object, large_fields->exact_left)",
        new: "max_object",
        case: "test_fields_past_16_mib_are_carried_as_sha256",
    },
    ObserverMutation {
        label: "digest-field-refused",
        old: "if (!exact_archive(out, object, raw, fast_crc, limit)) digest_field(out, object);",
        new: "if (!exact_archive(out, object, raw, fast_crc, limit)) throw std::runtime_error(\"observation batch limit\");",
        case: "test_fields_past_16_mib_are_carried_as_sha256",
    },
    ObserverMutation {
        label: "digest-length-wrong",
        old: "compact_u64(out, length);",
        new: "compact_u64(out, length + 1);",
        case: "test_fields_past_16_mib_are_carried_as_sha256",
    },
    ObserverMutation {
        label: "digest-copy-kept",
        old: "    if (!exact_archive(out, object, raw, fast_crc, limit)) digest_field(out, object);",
        new: "    auto held = witness_copy(object);\n    if (!exact_archive(out, object, raw, fast_crc, limit)) digest_field(out, object);",
        case: "test_fields_past_16_mib_are_carried_as_sha256",
    },
    ObserverMutation {
        label: "name-limit",
        old: "\n            if (name_length > max_name)",
        new: "if (false)",
        case: "test_oversized_name_refuses",
    },
];

pub const QUALIFY_USAGE: &str = "\
Usage: observer-qualify [OPTIONS]

Observer build/mutation qualification; --stage-dev installs a qualified local pair.

Options:
  --root <PATH>                     Repository root (default: current directory)
  --source-tree <PATH>              Extracted rhino3dm-8.35.0 source tree (required)
  --sdist <PATH>                    Pinned rhino3dm-8.35.0.tar.gz archive (required)
  --pic-build <PATH>                Linux: PIC openNURBS build directory
  --vcvars <PATH>                   Windows: vcvars64.bat
  --opennurbs-lib-dir <PATH>        Windows: directory with opennurbsStatic.lib and zlib.lib built /MD
  --python-lib <PATH>               Windows: python313.lib
  --python <PATH>                   Target CPython 3.13 executable (required)
  --rust-check <PATH>               Rust observation_check binary (required)
  --python-include <PATH>           CPython 3.13 include directory (required)
  --output-root <PATH>              Scratch output directory (required)
  --core <PATH>                     Paired application-core shared library (required)
  --mutations                       Compile and assert RED for every observer mutation
  --stage-dev                       Install the qualified pair into artifacts/document-observer/<platform>
  --compact-bounds-checker <PATH>   Rust model_bounds actual size assertions
  --compact-checker <PATH>          Rust compact-observer-check final-byte oracle
  --compact-fixture <PATH>          Linux compact proof: native model_fixture.cpp real >128MiB
                                    document (observer-gate builds it)
  -h, --help                        Show this help message
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifyArgs {
    pub root: PathBuf,
    pub source_tree: PathBuf,
    pub sdist: PathBuf,
    pub pic_build: Option<PathBuf>,
    pub vcvars: Option<PathBuf>,
    pub opennurbs_lib_dir: Option<PathBuf>,
    pub python_lib: Option<PathBuf>,
    pub python: PathBuf,
    pub rust_check: PathBuf,
    pub python_include: PathBuf,
    pub output_root: PathBuf,
    pub core: PathBuf,
    pub mutations: bool,
    pub stage_dev: bool,
    pub compact_bounds_checker: Option<PathBuf>,
    pub compact_checker: Option<PathBuf>,
    pub compact_fixture: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseOutcome<T> {
    Help(String),
    Parsed(T),
}

pub fn default_lock_dir() -> PathBuf {
    env::var_os("NARWHAL_LOCK_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
}

pub fn heavy_lock_path(lock_dir: &Path) -> String {
    lock_dir
        .join("narwhal3d-heavy-build.lock")
        .to_string_lossy()
        .into_owned()
}

pub fn platform_tag_for(system: &str, machine: &str) -> String {
    let sys_norm = match system {
        "win32" | "windows" => "windows",
        other => other,
    };
    let arch_lower = machine.to_ascii_lowercase();
    let arch_norm = if arch_lower == "amd64" {
        "x86_64"
    } else {
        arch_lower.as_str()
    };
    format!("{sys_norm}-{arch_norm}")
}

pub fn platform_tag() -> String {
    platform_tag_for(env::consts::OS, env::consts::ARCH)
}

fn systemd_scope_available() -> bool {
    Command::new("systemd-run")
        .args([
            "--user",
            "--scope",
            "--quiet",
            "-p",
            "MemoryMax=64M",
            "-p",
            "MemorySwapMax=0",
            "true",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn memory_prefix(root: &Path, memory_max: &str, mode_override: Option<&str>) -> Vec<String> {
    let mode = mode_override
        .map(str::to_string)
        .or_else(|| env::var("NARWHAL_MEMORY_BOUND").ok());
    let use_systemd = match mode.as_deref() {
        Some("systemd") => true,
        Some("rlimit") => false,
        _ => systemd_scope_available(),
    };
    if use_systemd {
        vec![
            "systemd-run".into(),
            "--user".into(),
            "--scope".into(),
            "--quiet".into(),
            "-p".into(),
            format!("MemoryMax={memory_max}"),
            "-p".into(),
            "MemorySwapMax=0".into(),
        ]
    } else {
        vec![
            "python3".into(),
            "-I".into(),
            root.join("spike/memory_bound.py")
                .to_string_lossy()
                .into_owned(),
            "--max".into(),
            memory_max.into(),
            "--".into(),
        ]
    }
}

pub fn bounded_command(
    is_windows: bool,
    root: &Path,
    seconds: u32,
    command: &[String],
    mode_override: Option<&str>,
) -> Vec<String> {
    if is_windows {
        return command.to_vec();
    }
    let mut out = memory_prefix(root, "1024M", mode_override);
    out.extend([
        "timeout".into(),
        "--kill-after=5s".into(),
        format!("{seconds}s"),
    ]);
    out.extend(command.iter().cloned());
    out
}

pub fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = path.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        path.to_string()
    }
}

fn resolve_display(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() || path.has_root() {
            path.to_path_buf()
        } else {
            env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    strip_verbatim_prefix(&resolved.to_string_lossy())
}

pub struct LinuxCompileInputs<'a> {
    pub candidate_source: &'a Path,
    pub library: &'a Path,
    pub python_include: &'a Path,
    pub source_tree: &'a Path,
    pub archives: &'a [PathBuf],
    pub root: &'a Path,
    pub lock_dir: &'a Path,
    pub mode_override: Option<&'a str>,
}

pub fn linux_compile_command(inputs: &LinuxCompileInputs<'_>) -> Vec<String> {
    let mut cmd = vec![
        "flock".into(),
        "-s".into(),
        "-w".into(),
        "120".into(),
        heavy_lock_path(inputs.lock_dir),
    ];
    cmd.extend(memory_prefix(inputs.root, "1024M", inputs.mode_override));
    cmd.extend([
        "timeout".into(),
        "--kill-after=5s".into(),
        "120s".into(),
        "g++".into(),
        "-std=c++17".into(),
        "-O2".into(),
        "-fPIC".into(),
        "-shared".into(),
        "-fvisibility=hidden".into(),
        "-Wl,--exclude-libs,ALL".into(),
        format!("-I{}", resolve_display(inputs.python_include)),
        format!(
            "-I{}",
            resolve_display(&inputs.source_tree.join("src/bindings"))
        ),
        format!(
            "-I{}",
            resolve_display(&inputs.source_tree.join("src/lib/pybind11/include"))
        ),
        format!(
            "-I{}",
            resolve_display(&inputs.root.join("native/document_observer"))
        ),
        resolve_display(inputs.candidate_source),
        "-Wl,--start-group".into(),
    ]);
    for archive in inputs.archives {
        cmd.push(resolve_display(archive));
    }
    cmd.extend([
        "-Wl,--end-group".into(),
        "-lpthread".into(),
        format!("-L{}", resolve_display(inputs.library.parent().unwrap())),
        "-lnarwhal_document_observer".into(),
        "-Wl,-rpath,$ORIGIN".into(),
        "-o".into(),
        resolve_display(inputs.library),
    ]);
    cmd
}

/// Receipts store archives in a sorted map; their first key need not be the SDK
/// archive. Locate its root by identity rather than depending on caller order.
pub fn native_pic_directory(archives: &[PathBuf]) -> Result<&Path, String> {
    archives
        .iter()
        .find(|p| p.file_name().is_some_and(|n| n == "libopennurbsStatic.a"))
        .and_then(|p| p.parent())
        .ok_or_else(|| "PIC openNURBS archive required".into())
}

/// Build the SDK half from the SAME variant source as the shim. Compact mutations
/// must execute in the Rust-owned ABI, not a stale control library loaded by rpath.
pub fn build_native_variant(
    root: &Path,
    candidate: &Path,
    sdk: &Path,
    archives: &[PathBuf],
) -> Result<(), String> {
    let directory = candidate.parent().ok_or("candidate parent required")?;
    let crate_dir = directory.join("native-abi");
    fs::create_dir_all(crate_dir.join("src")).map_err(|e| e.to_string())?;
    let source = root.join("native/document_observer");
    for name in [
        "Cargo.lock",
        "build.rs",
        "native_sdk.cpp",
        "observer_abi.h",
        "src/lib.rs",
    ] {
        fs::copy(source.join(name), crate_dir.join(name)).map_err(|e| e.to_string())?;
    }
    // Qualification builds only the library, without repository-relative dev dependencies.
    let manifest = fs::read_to_string(source.join("Cargo.toml")).map_err(|e| e.to_string())?;
    fs::write(
        crate_dir.join("Cargo.toml"),
        manifest.split("[dev-dependencies]").next().unwrap(),
    )
    .map_err(|e| e.to_string())?;
    fs::copy(candidate, crate_dir.join("observer.cpp")).map_err(|e| e.to_string())?;
    let pic = native_pic_directory(archives)?;
    let target = directory
        .parent()
        .ok_or("variant parent required")?
        .join("native-target");
    let output = Command::new("cargo")
        .args(["build", "--offline", "--lib", "--manifest-path"])
        .arg(crate_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .env("NARWHAL_OBSERVER_SDK", sdk)
        .env("NARWHAL_OBSERVER_PIC", pic)
        .env("CARGO_BUILD_JOBS", "4")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_INCREMENTAL", "0")
        .output()
        .map_err(|e| e.to_string())?;
    let mut log = output.stdout;
    log.extend(output.stderr);
    fs::write(directory.join("native-build.log"), log).map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("native ABI build failed, not a mutation kill".into());
    }
    fs::copy(
        target.join("debug/libnarwhal_document_observer.so"),
        directory.join("libnarwhal_document_observer.so"),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn win_join(base: &str, rel: &str) -> String {
    let trimmed = base.trim_end_matches(['\\', '/']);
    let rel_norm = rel.replace('/', "\\");
    format!("{trimmed}\\{rel_norm}")
}

fn win_with_obj_ext(library: &str) -> String {
    if let Some(dot) = library.rfind('.') {
        format!("{}.obj", &library[..dot])
    } else {
        format!("{library}.obj")
    }
}

/// One `cmd.exe` line: `vcvars64` environment, then an MSVC `/MD` build of one variant.
pub fn windows_compile_command(
    candidate_source: &str,
    library: &str,
    vcvars: &str,
    python_include: &str,
    source_tree: &str,
    opennurbs_lib_dir: &str,
    python_lib: &str,
) -> String {
    let flags = [
        "/nologo",
        "/LD",
        "/MD",
        "/O2",
        "/EHsc",
        "/std:c++17",
        "/bigobj",
        "/DNOMINMAX",
        "/DUNICODE",
        "/D_UNICODE",
    ];
    let includes = [
        python_include.to_string(),
        win_join(source_tree, "src\\bindings"),
        win_join(source_tree, "src\\lib\\pybind11\\include"),
        win_join(source_tree, "src\\lib\\opennurbs"),
    ];
    let libraries = [
        win_join(opennurbs_lib_dir, "opennurbsStatic.lib"),
        win_join(opennurbs_lib_dir, "zlib.lib"),
        python_lib.to_string(),
    ];
    let mut parts: Vec<String> = vec![
        "cmd /d /c call".into(),
        format!("\"{vcvars}\""),
        "&&".into(),
        "cl".into(),
    ];
    parts.extend(flags.iter().map(|s| (*s).to_string()));
    parts.extend(includes.iter().map(|p| format!("\"/I{p}\"")));
    parts.push(format!("\"{candidate_source}\""));
    parts.push(format!("\"/Fo{}\"", win_with_obj_ext(library)));
    parts.push("/link".into());
    parts.push(format!("\"/OUT:{library}\""));
    parts.extend(libraries.iter().map(|p| format!("\"{p}\"")));
    parts.extend(WINDOWS_SYSTEM_LIBS.iter().map(|s| (*s).to_string()));
    parts.join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkInputPaths {
    pub archives: Vec<PathBuf>,
    pub needed: Vec<PathBuf>,
}

pub fn link_inputs(args: &QualifyArgs, is_windows: bool) -> Result<LinkInputPaths, String> {
    let archives = if is_windows {
        let on_dir = args
            .opennurbs_lib_dir
            .as_ref()
            .ok_or_else(|| "missing --opennurbs-lib-dir".to_string())?;
        let py_lib = args
            .python_lib
            .as_ref()
            .ok_or_else(|| "missing --python-lib".to_string())?;
        vec![
            on_dir.join("opennurbsStatic.lib"),
            on_dir.join("zlib.lib"),
            py_lib.clone(),
        ]
    } else {
        let pic = args
            .pic_build
            .as_ref()
            .ok_or_else(|| "missing --pic-build".to_string())?;
        vec![
            pic.join("libopennurbsStatic.a"),
            pic.join("android_uuid/libandroid_uuid.a"),
            pic.join("freetype263/libopennurbs_public_freetype.a"),
            pic.join("zlib/libzlib.a"),
        ]
    };
    let mut needed = archives.clone();
    needed.push(args.python_include.join("Python.h"));
    needed.push(args.source_tree.join("src/bindings/bindings.h"));
    if is_windows {
        let vcvars = args
            .vcvars
            .as_ref()
            .ok_or_else(|| "missing --vcvars".to_string())?;
        needed.push(vcvars.clone());
    }
    Ok(LinkInputPaths { archives, needed })
}

pub fn parse_qualify_args(
    raw: &[String],
    is_windows: bool,
) -> Result<ParseOutcome<QualifyArgs>, String> {
    let mut root: Option<PathBuf> = None;
    let mut source_tree: Option<PathBuf> = None;
    let mut sdist: Option<PathBuf> = None;
    let mut pic_build: Option<PathBuf> = None;
    let mut vcvars: Option<PathBuf> = None;
    let mut opennurbs_lib_dir: Option<PathBuf> = None;
    let mut python_lib: Option<PathBuf> = None;
    let mut python: Option<PathBuf> = None;
    let mut rust_check: Option<PathBuf> = None;
    let mut python_include: Option<PathBuf> = None;
    let mut output_root: Option<PathBuf> = None;
    let mut core: Option<PathBuf> = None;
    let mut mutations = false;
    let mut stage_dev = false;
    let mut compact_bounds_checker: Option<PathBuf> = None;
    let mut compact_checker: Option<PathBuf> = None;
    let mut compact_fixture: Option<PathBuf> = None;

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
            "-h" | "--help" => return Ok(ParseOutcome::Help(QUALIFY_USAGE.to_string())),
            "--root" => root = Some(next_val(&mut i, "--root")?),
            "--source-tree" => source_tree = Some(next_val(&mut i, "--source-tree")?),
            "--sdist" => sdist = Some(next_val(&mut i, "--sdist")?),
            "--pic-build" => pic_build = Some(next_val(&mut i, "--pic-build")?),
            "--vcvars" => vcvars = Some(next_val(&mut i, "--vcvars")?),
            "--opennurbs-lib-dir" => {
                opennurbs_lib_dir = Some(next_val(&mut i, "--opennurbs-lib-dir")?)
            }
            "--python-lib" => python_lib = Some(next_val(&mut i, "--python-lib")?),
            "--python" => python = Some(next_val(&mut i, "--python")?),
            "--rust-check" => rust_check = Some(next_val(&mut i, "--rust-check")?),
            "--python-include" => python_include = Some(next_val(&mut i, "--python-include")?),
            "--output-root" => output_root = Some(next_val(&mut i, "--output-root")?),
            "--core" => core = Some(next_val(&mut i, "--core")?),
            "--mutations" => mutations = true,
            "--stage-dev" => stage_dev = true,
            "--compact-bounds-checker" => {
                compact_bounds_checker = Some(next_val(&mut i, "--compact-bounds-checker")?)
            }
            "--compact-checker" => compact_checker = Some(next_val(&mut i, "--compact-checker")?),
            "--compact-fixture" => compact_fixture = Some(next_val(&mut i, "--compact-fixture")?),
            other => return Err(format!("unrecognized argument: {other}")),
        }
        i += 1;
    }

    let req = |opt: Option<PathBuf>, name: &str| -> Result<PathBuf, String> {
        opt.ok_or_else(|| format!("the following argument is required: {name}"))
    };
    let parsed = QualifyArgs {
        root: match root {
            Some(r) => r,
            None => {
                env::current_dir().map_err(|err| format!("failed to get current_dir: {err}"))?
            }
        },
        source_tree: req(source_tree, "--source-tree")?,
        sdist: req(sdist, "--sdist")?,
        pic_build,
        vcvars,
        opennurbs_lib_dir,
        python_lib,
        python: req(python, "--python")?,
        rust_check: req(rust_check, "--rust-check")?,
        python_include: req(python_include, "--python-include")?,
        output_root: req(output_root, "--output-root")?,
        core: req(core, "--core")?,
        mutations,
        stage_dev,
        compact_bounds_checker,
        compact_checker,
        compact_fixture,
    };

    if is_windows {
        if parsed.pic_build.is_some()
            || parsed.vcvars.is_none()
            || parsed.opennurbs_lib_dir.is_none()
            || parsed.python_lib.is_none()
        {
            return Err(
                "Windows qualification requires --vcvars, --opennurbs-lib-dir and --python-lib, not --pic-build"
                    .into(),
            );
        }
    } else if parsed.pic_build.is_none() {
        return Err("Linux qualification requires --pic-build".into());
    }

    Ok(ParseOutcome::Parsed(parsed))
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
    Ok(output.status.code().unwrap_or(-1))
}

#[cfg(windows)]
fn execute_windows_cmd(root: &Path, cmd_line: &str, log: &Path) -> Result<i32, String> {
    use std::os::windows::process::CommandExt;
    // Strip leading "cmd /d /c " so Command::new("cmd") receives "/d /c ..." via raw_arg.
    let rest = cmd_line.strip_prefix("cmd ").unwrap_or(cmd_line);
    let output = Command::new("cmd")
        .raw_arg(rest)
        .current_dir(root)
        .output()
        .map_err(|err| format!("failed to execute cmd.exe: {err}"))?;
    let mut combined = output.stdout;
    combined.extend_from_slice(&output.stderr);
    fs::write(log, &combined)
        .map_err(|err| format!("failed to write log {}: {err}", log.display()))?;
    Ok(output.status.code().unwrap_or(-1))
}

#[cfg(not(windows))]
fn execute_windows_cmd(_root: &Path, _cmd_line: &str, _log: &Path) -> Result<i32, String> {
    Err("Windows compile command cannot run on non-Windows host".into())
}

pub fn check_linux_mem_available() -> Result<(), String> {
    let meminfo = Path::new("/proc/meminfo");
    if !meminfo.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(meminfo)
        .map_err(|err| format!("failed to read /proc/meminfo: {err}"))?;
    let avail_kb = text
        .lines()
        .find_map(|line| {
            line.strip_prefix("MemAvailable:")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|num| num.parse::<u64>().ok())
        })
        .ok_or_else(|| "MemAvailable not found in /proc/meminfo".to_string())?;
    if avail_kb < 5 * 1024 * 1024 {
        return Err("need 4 GiB desktop reserve plus compiler allowance".into());
    }
    Ok(())
}

/// Reads observer source with CRLF folded to LF, as the retired Python qualifier's
/// `read_text()` did: multi-line mutation anchors must match a Windows checkout too.
pub fn read_source_text(path: &Path) -> std::io::Result<String> {
    Ok(fs::read_to_string(path)?.replace("\r\n", "\n"))
}

pub fn run_qualify(args: &QualifyArgs) -> Result<(), String> {
    let is_windows = cfg!(windows);
    if is_windows {
        return Err("native observer ABI qualification is not implemented for Windows; platform remains unqualified".into());
    }
    let root = PathBuf::from(resolve_display(&args.root));
    let source_path = root.join("native/document_observer/observer.cpp");
    let test_path = root.join("spike/test_document_registry_observer.py");

    let inputs = verify_sdist_and_tree(
        &args.sdist,
        &args.source_tree,
        SDIST_SHA256,
        "upstream source mismatch",
    )?;
    fs::create_dir_all(&args.output_root)
        .map_err(|err| format!("failed to create {}: {err}", args.output_root.display()))?;
    let work_raw = unique_dir(&args.output_root, "qualify-")?;
    let work = PathBuf::from(resolve_display(&work_raw));

    let python_resolved = resolve_display(&args.python);
    let probe_out = Command::new(&python_resolved)
        .args([
            "-B",
            "-c",
            "import json,sys,sysconfig,rhino3dm,rhino3dm._rhino3dm as n; \
             print(json.dumps(dict(version=rhino3dm.__version__,extension=n.__file__, \
             cache_tag=sys.implementation.cache_tag,soabi=sysconfig.get_config_var(\"SOABI\"))))",
        ])
        .output()
        .map_err(|err| format!("failed to probe rhino3dm host: {err}"))?;
    if !probe_out.status.success() {
        return Err(format!(
            "rhino3dm host probe failed: {}",
            String::from_utf8_lossy(&probe_out.stderr)
        ));
    }
    let mut host: Map<String, Value> = serde_json::from_slice(&probe_out.stdout)
        .map_err(|err| format!("invalid host probe JSON: {err}"))?;
    if host.get("version").and_then(Value::as_str) != Some("8.35.0") {
        return Err("candidate requires rhino3dm 8.35.0".into());
    }
    let ext_path = host
        .get("extension")
        .and_then(Value::as_str)
        .ok_or_else(|| "host probe missing extension path".to_string())?;
    host.insert(
        "sha256".into(),
        Value::String(sha256_file(Path::new(ext_path))?),
    );

    let mut frozen_paths = vec![
        source_path.clone(),
        test_path.clone(),
        args.core.clone(),
        root.join("native/document_observer/tests/src/qualify_cmd.rs"),
        root.join("native/document_observer/tests/src/staging.rs"),
        root.join("native/document_observer/tests/src/archive.rs"),
        root.join("narwhal3d/native_object_registry.py"),
        root.join("narwhal3d/native_document_observer.py"),
        root.join("spike/test_document_registry_observed_abi.py"),
        root.join("spike/test_document_registry_observer_loader.py"),
    ];

    if let Some(compact_fixture) = &args.compact_fixture {
        if is_windows {
            return Err("compact observer is Linux-only; Windows remains unqualified".into());
        }
        let compact_checker = args.compact_checker.as_ref().ok_or_else(|| {
            "--compact-fixture requires --compact-checker and --compact-bounds-checker".to_string()
        })?;
        let compact_bounds_checker = args.compact_bounds_checker.as_ref().ok_or_else(|| {
            "--compact-fixture requires --compact-checker and --compact-bounds-checker".to_string()
        })?;
        for rel in compact_source_paths(&root)? {
            let p = root.join(rel);
            if !frozen_paths.contains(&p) {
                frozen_paths.push(p);
            }
        }
        for extra in [
            root.join("spike/test_document_registry_compact.py"),
            root.join("native/document_observer/tests/model_fixture.cpp"),
            compact_fixture.clone(),
            compact_checker.clone(),
            compact_bounds_checker.clone(),
            root.join("native/document_observer/test_compact_fixture.h"),
            root.join("native/document_observer/test_compact_host.py"),
            root.join("native/document_observer/tests/Cargo.toml"),
            root.join("native/document_observer/tests/Cargo.lock"),
            root.join("native/document_observer/tests/src/main.rs"),
            root.join("native/document_observer/tests/src/bin/model_bounds.rs"),
            root.join("native/document_observer/tests/src/bin/qualify.rs"),
        ] {
            if !frozen_paths.contains(&extra) {
                frozen_paths.push(extra);
            }
        }
    }

    for rel in [
        "Cargo.toml",
        "Cargo.lock",
        "build.rs",
        "native_sdk.cpp",
        "observer_abi.h",
        "src/lib.rs",
    ] {
        frozen_paths.push(root.join("native/document_observer").join(rel));
    }
    let mut frozen = BTreeMap::new();
    for p in &frozen_paths {
        frozen.insert(p.to_string_lossy().into_owned(), sha256_file(p)?);
    }

    let source = read_source_text(&source_path)
        .map_err(|err| format!("failed to read {}: {err}", source_path.display()))?;
    let links = link_inputs(args, is_windows)?;
    for item in &links.needed {
        if !item.is_file() {
            return Err(format!("missing build input: {}", item.display()));
        }
    }

    let mut variants: Vec<(&str, String, Option<&str>)> = vec![("control", source.clone(), None)];
    if args.mutations {
        for m in MUTATIONS {
            if source.matches(m.old).count() != 1 {
                return Err(format!("nonunique mutation anchor: {}", m.label));
            }
            variants.push((m.label, source.replace(m.old, m.new), Some(m.case)));
        }
        variants.push(("restored", source.clone(), None));
    }

    if !is_windows {
        check_linux_mem_available()?;
    }

    let lock_dir = default_lock_dir();
    let mut entries: Vec<Value> = Vec::with_capacity(variants.len());
    let mut final_library = PathBuf::new();
    let mut final_sha = String::new();

    for (label, text, case) in variants {
        let directory = work.join(label);
        fs::create_dir(&directory)
            .map_err(|err| format!("failed to create {}: {err}", directory.display()))?;
        let candidate_source = directory.join("observer.cpp");
        fs::write(&candidate_source, &text)
            .map_err(|err| format!("failed to write candidate source: {err}"))?;
        let library = directory.join(if is_windows {
            WINDOWS_LIBRARY
        } else {
            LINUX_LIBRARY
        });
        let build_log = directory.join("build.log");
        let build_rc = if is_windows {
            let vcvars = args
                .vcvars
                .as_ref()
                .ok_or_else(|| "missing --vcvars".to_string())?;
            let on_dir = args
                .opennurbs_lib_dir
                .as_ref()
                .ok_or_else(|| "missing --opennurbs-lib-dir".to_string())?;
            let py_lib = args
                .python_lib
                .as_ref()
                .ok_or_else(|| "missing --python-lib".to_string())?;
            let cmd_line = windows_compile_command(
                &resolve_display(&candidate_source),
                &resolve_display(&library),
                &resolve_display(vcvars),
                &resolve_display(&args.python_include),
                &resolve_display(&args.source_tree),
                &resolve_display(on_dir),
                &resolve_display(py_lib),
            );
            execute_windows_cmd(&root, &cmd_line, &build_log)?
        } else {
            build_native_variant(&root, &candidate_source, &args.source_tree, &links.archives)?;
            let cmd = linux_compile_command(&LinuxCompileInputs {
                candidate_source: &candidate_source,
                library: &library,
                python_include: &args.python_include,
                source_tree: &args.source_tree,
                archives: &links.archives,
                root: &root,
                lock_dir: &lock_dir,
                mode_override: None,
            });
            execute_logged(&root, &cmd, &build_log)?
        };
        if build_rc != 0 {
            return Err(format!(
                "build failed, not a mutation kill: {}",
                directory.display()
            ));
        }

        let mut raw_test_cmd = vec![
            python_resolved.clone(),
            "-B".into(),
            test_path.to_string_lossy().into_owned(),
            "--library".into(),
            resolve_display(&library),
            "--rust-check".into(),
            resolve_display(&args.rust_check),
            "--core".into(),
            resolve_display(&args.core),
        ];
        if let Some(case_name) = case {
            raw_test_cmd.push("--case".into());
            raw_test_cmd.push(case_name.into());
        }
        let test_cmd = bounded_command(is_windows, &root, 30, &raw_test_cmd, None);
        let test_log_path = directory.join("test.log");
        let code = execute_logged(&root, &test_cmd, &test_log_path)?;
        let log_text = fs::read_to_string(&test_log_path)
            .map_err(|err| format!("failed to read test log: {err}"))?;
        let status = if case.is_some() {
            if code != 1
                || !log_text.contains("FAIL:")
                || log_text.contains("ERROR:")
                || !log_text.contains("AssertionError")
            {
                return Err(format!(
                    "expected assertion RED, not crash/infrastructure error: {}",
                    directory.display()
                ));
            }
            "assertion RED"
        } else {
            if code != 0 || !(log_text.contains("\nOK\n") || log_text.contains("\r\nOK\r\n")) {
                return Err(format!("control failed: {}", directory.display()));
            }
            "GREEN"
        };
        let lib_sha = sha256_file(&library)?;
        let native_sha = if is_windows {
            None
        } else {
            Some(sha256_file(
                &directory.join("libnarwhal_document_observer.so"),
            )?)
        };
        entries.push(json!({
            "label": label,
            "status": status,
            "library": library.to_string_lossy().into_owned(),
            "sha256": lib_sha,
            "native_abi_sha256": native_sha,
        }));
        final_library = library;
        final_sha = lib_sha;
        println!("{label} {status}");
    }

    if read_source_text(&source_path)
        .map_err(|err| format!("failed to re-read observer.cpp: {err}"))?
        != source
    {
        return Err("production observer source changed during qualification".into());
    }

    let mut pic_inputs = Map::new();
    for p in &links.archives {
        pic_inputs.insert(
            p.to_string_lossy().into_owned(),
            Value::String(sha256_file(p)?),
        );
    }

    let native_sources: Map<String, Value> =
        narwhal_source_tools::windows_assemble::OBSERVER_ABI_SOURCES
            .iter()
            .map(|rel| Ok((rel.to_string(), json!(sha256_file(&root.join(rel))?))))
            .collect::<Result<_, String>>()?;
    let mut receipt = json!({

        "scope": "observer component qualification; not live model/registry integration",
        "upstream_sdist_sha256": SDIST_SHA256,
        "upstream_inputs": inputs,
        "host": Value::Object(host),
        "source_sha256": sha256_file(&source_path)?,
        "native_sources": native_sources,
        "test_sha256": sha256_file(&test_path)?,
        "entries": entries,
        "pic_inputs": Value::Object(pic_inputs),
        "source_tree": args.source_tree.to_string_lossy().into_owned(),
        "rust_check_sha256": sha256_file(&args.rust_check)?,
        "pid": std::process::id(),
    });
    let receipt_path = work.join("receipt.json");
    let write_receipt = |val: &Value| -> Result<(), String> {
        let rendered = serde_json::to_string_pretty(val)
            .map_err(|err| format!("failed to serialize receipt: {err}"))?;
        fs::write(&receipt_path, format!("{rendered}\n"))
            .map_err(|err| format!("failed to write receipt: {err}"))
    };
    write_receipt(&receipt)?;

    let mut integration = Map::new();
    let checks: [(&str, PathBuf, Vec<String>); 2] = [
        (
            "loader",
            root.join("spike/test_document_registry_observer_loader.py"),
            vec![
                "--library".into(),
                final_library.to_string_lossy().into_owned(),
                "--receipt".into(),
                receipt_path.to_string_lossy().into_owned(),
                "--mutations".into(),
            ],
        ),
        (
            "registry",
            root.join("spike/test_document_registry_observed_abi.py"),
            vec![
                "--core".into(),
                resolve_display(&args.core),
                "--observer".into(),
                final_library.to_string_lossy().into_owned(),
                "--receipt".into(),
                receipt_path.to_string_lossy().into_owned(),
                "--mutations".into(),
            ],
        ),
    ];
    for (label, test_script, options) in checks {
        let mut raw_cmd = vec![
            python_resolved.clone(),
            "-B".into(),
            test_script.to_string_lossy().into_owned(),
        ];
        raw_cmd.extend(options);
        let cmd = bounded_command(is_windows, &root, 45, &raw_cmd, None);
        if execute_logged(&root, &cmd, &work.join(format!("{label}.log")))? != 0 {
            return Err(format!("{label} qualification failed: {}", work.display()));
        }
        integration.insert(
            label.into(),
            json!({
                "status": "GREEN",
                "test_sha256": sha256_file(&test_script)?,
            }),
        );
    }

    if let Some(compact_fixture) = &args.compact_fixture {
        let compact_checker = args
            .compact_checker
            .as_ref()
            .ok_or_else(|| "missing --compact-checker".to_string())?;
        let compact_bounds_checker = args
            .compact_bounds_checker
            .as_ref()
            .ok_or_else(|| "missing --compact-bounds-checker".to_string())?;
        let compact_test = root.join("spike/test_document_registry_compact.py");
        let mut compact_cmd = memory_prefix(&root, "8192M", None);
        compact_cmd.extend([
            "timeout".into(),
            "--kill-after=5s".into(),
            "180s".into(),
            python_resolved.clone(),
            "-B".into(),
            compact_test.to_string_lossy().into_owned(),
            "--library".into(),
            final_library.to_string_lossy().into_owned(),
            "--core".into(),
            resolve_display(&args.core),
            "--fixture".into(),
            resolve_display(compact_fixture),
            "--bounds-checker".into(),
            resolve_display(compact_bounds_checker),
        ]);
        if execute_logged(&root, &compact_cmd, &work.join("compact-model.log"))? != 0 {
            return Err(format!(
                "compact actual model qualification failed: {}",
                work.display()
            ));
        }

        let producer_test = root.join("native/document_observer/test_compact_host.py");
        let mut parity_cmd = memory_prefix(&root, "8192M", None);
        parity_cmd.extend([
            "timeout".into(),
            "--kill-after=5s".into(),
            "60s".into(),
            python_resolved.clone(),
            "-B".into(),
            producer_test.to_string_lossy().into_owned(),
            "--library".into(),
            final_library.to_string_lossy().into_owned(),
            "--core".into(),
            resolve_display(&args.core),
            "--checker".into(),
            resolve_display(compact_checker),
            "--case".into(),
            "test_actual_host_parity_and_unchanged".into(),
        ]);
        if execute_logged(
            &root,
            &parity_cmd,
            &work.join("compact-producer-parity.log"),
        )? != 0
        {
            return Err(format!(
                "compact producer parity qualification failed: {}",
                work.display()
            ));
        }
        integration.insert(
            "compact".into(),
            json!({
                "status": "GREEN",
                "test_sha256": sha256_file(&compact_test)?,
                "resource_contract": COMPACT_RESOURCE_CONTRACT,
            }),
        );
        let mut compact_sources = Map::new();
        for rel in compact_source_paths(&root)? {
            let digest = sha256_file(&root.join(&rel))?;
            compact_sources.insert(rel, Value::String(digest));
        }
        if let Some(obj) = receipt.as_object_mut() {
            obj.insert(
                "compact".into(),
                json!({
                    "version": 1,
                    "resource_contract": COMPACT_RESOURCE_CONTRACT,
                    "observer_sha256": final_sha,
                    "native_abi_sha256": sha256_file(&final_library.parent().unwrap().join("libnarwhal_document_observer.so"))?,
                    "core_sha256": sha256_file(&args.core)?,
                    "sources": Value::Object(compact_sources),
                }),
            );
        }
    }

    for p in &frozen_paths {
        let key = p.to_string_lossy().into_owned();
        if frozen.get(&key).map(String::as_str) != Some(sha256_file(p)?.as_str()) {
            return Err("qualified input changed during observer integration checks".into());
        }
    }

    integration.insert(
        "core_sha256".into(),
        Value::String(sha256_file(&args.core)?),
    );
    integration.insert(
        "adapter_sha256".into(),
        Value::String(sha256_file(
            &root.join("narwhal3d/native_object_registry.py"),
        )?),
    );
    integration.insert(
        "loader_sha256".into(),
        Value::String(sha256_file(
            &root.join("narwhal3d/native_document_observer.py"),
        )?),
    );
    if let Some(obj) = receipt.as_object_mut() {
        obj.insert("qualified_inputs".into(), json!(frozen));
        obj.insert("integration".into(), Value::Object(integration));
    }
    write_receipt(&receipt)?;

    if args.stage_dev {
        let tag = platform_tag();
        if !matches!(tag.as_str(), "linux-x86_64" | "windows-x86_64") {
            return Err(
                "only Linux x86_64 and Windows x86_64 pairs have runtime qualification".into(),
            );
        }
        if Some(sha256_file(&source_path)?.as_str())
            != receipt.get("source_sha256").and_then(Value::as_str)
            || Some(sha256_file(&test_path)?.as_str())
                != receipt.get("test_sha256").and_then(Value::as_str)
        {
            return Err("observer inputs changed before staging".into());
        }
        let destination = root.join("artifacts/document-observer").join(&tag);
        let parent = destination
            .parent()
            .ok_or_else(|| "invalid destination path".to_string())?;
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        let staging_dir = unique_dir(parent, ".stage-")?;
        let lib_name = final_library
            .file_name()
            .ok_or_else(|| "invalid library filename".to_string())?;
        fs::copy(&final_library, staging_dir.join(lib_name))
            .map_err(|err| format!("failed to copy library to staging: {err}"))?;
        if !is_windows {
            fs::copy(
                final_library
                    .parent()
                    .unwrap()
                    .join("libnarwhal_document_observer.so"),
                staging_dir.join("libnarwhal_document_observer.so"),
            )
            .map_err(|e| e.to_string())?;
        }
        fs::copy(&receipt_path, staging_dir.join("build.json"))
            .map_err(|err| format!("failed to copy receipt to staging: {err}"))?;
        if sha256_file(&staging_dir.join(lib_name))? != final_sha {
            return Err("staged observer hash mismatch".into());
        }
        let backup = if destination.exists() {
            let b = unique_dir(parent, "preserved-")?;
            fs::remove_dir(&b)
                .map_err(|err| format!("failed to prepare backup slot {}: {err}", b.display()))?;
            fs::rename(&destination, &b)
                .map_err(|err| format!("failed to preserve prior observer dir: {err}"))?;
            Some(b)
        } else {
            None
        };
        if let Err(err) = fs::rename(&staging_dir, &destination) {
            if let Some(b) = backup
                && !destination.exists()
            {
                let _ = fs::rename(&b, &destination);
            }
            return Err(format!("failed to activate staged observer: {err}"));
        }
        println!("STAGED_OBSERVER {}", destination.display());
    }

    println!("OBSERVER_RECEIPT {}", receipt_path.display());
    Ok(())
}
