//! Geometry-core source receipt and exact Join/Cap admission policy.
//!
//! Rust owns the portable policy that used to live in
//! the retired Python Linux builder: the required-source inventory and its
//! SHA-256 closure, strict receipt parsing, and the literal ABI/export/
//! capability/Join/Cap admission checks. Python callers only transport these
//! requests over the source-tools RPC.
//!
//! The exact Join/Cap semantics themselves are produced by the real SDK host
//! in `launch/check_native.py` (`check_geometry_consumers` /
//! `check_cap_consumers`), whose OCCT/openNURBS calls live behind the Python
//! host APIs. That is why the `probe` action spawns the configured Python
//! interpreter with a minimal host-glue child: it loads the candidate library,
//! reports its ABI/capabilities/exports, and, when a source root is given,
//! runs those two named producers. Rust owns the child orchestration, its
//! 60-second timeout and 8 MiB-per-stream output bound, packet parsing and
//! every admission decision; the child
//! contains no policy and no geometry computation. A synthetic packet fed to
//! `admit_probe` proves offline contract behavior only, never runtime
//! acceptance; production callers use `probe`.

use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub const ABI: u64 = 4;
pub const REQUIRED_CAPABILITIES: u64 = (1 << 13) - 1;
pub const SOURCE_RECEIPT: &str = "geometry-core-source.json";
pub const DEFAULT_LIBRARY: &str = "libnarwhal_geometry_core.so";

pub const EXPORTS: [&str; 73] = [
    "narwhal_geometry_core_abi_version",
    "narwhal_geometry_core_capabilities",
    "narwhal_geometry_core_cap_exact_v1",
    "narwhal_geometry_core_verify_cap_v1",
    "narwhal_geometry_core_nurbs_convert_seam_safe_v1",
    "narwhal_geometry_core_edit_session_import",
    "narwhal_geometry_core_edit_session_move",
    "narwhal_geometry_core_edit_session_move_mode",
    "narwhal_geometry_core_edit_session_release",
    "narwhal_geometry_core_inspect_brep",
    "narwhal_geometry_core_join_exact_v1",
    "narwhal_geometry_core_join_mapped_v1",
    "narwhal_geometry_core_make_box_brep",
    "narwhal_geometry_core_move_component_brep",
    "narwhal_geometry_core_prepare_freeform_v1",
    "narwhal_geometry_core_recipe_replay_v1",
    "narwhal_geometry_core_recipe_replay_batch_v1",
    "narwhal_geometry_core_recipe_replay_batch_item_v1",
    "narwhal_geometry_core_recipe_replay_batch_free_v1",
    "narwhal_geometry_core_resolve_edge_targets_v1",
    "narwhal_geometry_core_display_edge_ids_v1",
    "narwhal_geometry_core_step_export_v1",
    "narwhal_geometry_core_step_compound_export_v1",
    "narwhal_geometry_core_sweep1_freeform_approx_v1",
    "narwhal_geometry_core_sweep1_parallel_v1",
    "narwhal_geometry_core_surface_properties_v1",
    "narwhal_geometry_core_verify_join_v1",
    "narwhal_geometry_core_volume_properties_v1",
    "narwhal_geometry_core_document_differences_v1",
    "narwhal_geometry_core_face_covers_translated_v1",
    "narwhal_geometry_core_shape_facts_v1",
    "narwhal_geometry_core_mass_properties_v1",
    "narwhal_geometry_core_tight_bbox_v1",
    "narwhal_geometry_core_edge_curves_v1",
    "narwhal_geometry_core_step_import_v1",
    "narwhal_geometry_core_distances_v1",
    "narwhal_geometry_core_subshape_distances_v1",
    "narwhal_geometry_core_minimum_distance_v1",
    "narwhal_geometry_core_brep_description_v1",
    "narwhal_geometry_core_visible_outlines_v1",
    "narwhal_geometry_core_extrusion_creases_v1",
    "narwhal_geometry_core_face_summaries_v1",
    "narwhal_geometry_core_face_edge_descriptors_v1",
    "narwhal_geometry_core_nearest_face_v1",
    "narwhal_geometry_core_face_normal_samples_v1",
    "narwhal_geometry_core_shape_from_brep_data_v1",
    "narwhal_geometry_core_wire_from_curve_v1",
    "narwhal_geometry_core_general_transform_v1",
    "narwhal_geometry_core_edge_chain_records_v1",
    "narwhal_geometry_core_display_mesh_v1",
    "narwhal_geometry_core_subobject_topology_v1",
    "narwhal_geometry_core_compound_v1",
    "narwhal_geometry_core_planar_polyhedron_v1",
    "narwhal_geometry_core_subobject_signature_v1",
    "narwhal_geometry_core_face_loops_v1",
    "narwhal_geometry_core_face_plane_v1",
    "narwhal_geometry_core_face_uv_v1",
    "narwhal_geometry_core_planar_normalized_types_v1",
    "narwhal_geometry_core_subshapes_v1",
    "narwhal_geometry_core_incidence_v1",
    "narwhal_geometry_core_part_info_v1",
    "narwhal_geometry_core_schema1_volume_v1",
    "narwhal_geometry_core_binary_format_v1",
    "narwhal_geometry_core_validation_threads_v1",
    "narwhal_geometry_core_kink_parameters_v1",
    "narwhal_geometry_core_edge_ends_v1",
    "narwhal_geometry_core_wire_samples_v1",
    "narwhal_geometry_core_split_curve_report_v1",
    "narwhal_geometry_core_curve_section_v1",
    "narwhal_geometry_core_shape_section_v1",
    "narwhal_geometry_core_split_face_v1",
    "narwhal_geometry_core_bevel_affected_edges_v1",
    "narwhal_geometry_core_bevel_sections_v1",
];

pub const REQUIRED_SOURCE: [&str; 38] = [
    ".gitignore",
    "Cargo.lock",
    "Cargo.toml",
    "README.md",
    "build.rs",
    "cpp/cap_adapter.inc",
    "cpp/document_master.inc",
    "cpp/exact_budget.inc",
    "cpp/exact_conversion.inc",
    "cpp/freeform_adapter.inc",
    "cpp/join_adapter.inc",
    "cpp/occt_adapter.cpp",
    "cpp/preparation_adapter.inc",
    "cpp/recipe_adapter.inc",
    "cpp/recipe_composite.inc",
    "cpp/recipe_bevels.inc",
    "cpp/recipe_profiles.inc",
    "cpp/step_adapter.inc",
    "cpp/recipe_surfaces.inc",
    "cpp/sweep_adapter.inc",
    "include/narwhal_geometry_core.h",
    "src/cap.rs",
    "src/document_master.rs",
    "src/exact_conversion.rs",
    "src/freeform.rs",
    "src/freeform_math.rs",
    "src/height_field.rs",
    "src/join.rs",
    "src/lib.rs",
    "src/preparation.rs",
    "src/recipe.rs",
    "src/recipe_batch.rs",
    "src/recipe_composite.rs",
    "src/recipe_bevels.rs",
    "src/recipe_profiles.rs",
    "src/step.rs",
    "src/recipe_surfaces.rs",
    "src/surfacing.rs",
];

/// Minimal host glue retained because the exact OCCT/openNURBS producers live
/// in `launch/check_native.py` behind Python host APIs. It only loads the
/// candidate library, reports ABI/capabilities/exports and calls the two
/// named SDK producers; all admission policy stays in Rust.
const HOST_PROBE: &str = "import ctypes,json,os,sys,types,runpy\nfrom pathlib import Path\npath,root,exports,required=sys.argv[1:]\nlib=ctypes.CDLL(path)\nfor name in json.loads(exports): getattr(lib,name)\nlib.narwhal_geometry_core_abi_version.restype=ctypes.c_uint32\nlib.narwhal_geometry_core_capabilities.restype=ctypes.c_uint64\nabi=int(lib.narwhal_geometry_core_abi_version()); caps=int(lib.narwhal_geometry_core_capabilities())\nassert abi==4 and caps & int(required)==int(required),(abi,caps)\nresult=dict(abi=abi,capabilities=caps,exports=json.loads(exports))\nif root:\n    os.environ[\"NARWHAL_GEOMETRY_CORE\"]=path\n    package=types.ModuleType(\"narwhal3d\"); package.__path__=[str(Path(root)/\"narwhal3d\")]\n    sys.modules[\"narwhal3d\"]=package\n    namespace=runpy.run_path(str(Path(root)/\"launch/check_native.py\"),run_name=\"geometry_join_admission\")\n    result[\"join_semantics\"]=namespace[\"check_geometry_consumers\"]()\n    result[\"cap_semantics\"]=namespace[\"check_cap_consumers\"]()\nprint(json.dumps(result,sort_keys=True))\n";

const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
/// Bound on each host-child stream (stdout and stderr), matching the
/// source-tools process-output bound in `pure_gate`: the admission packet
/// is a few KiB, so anything larger is refused by name and the child is
/// killed instead of being buffered without limit.
const MAX_PROBE_OUTPUT: usize = 8 * 1024 * 1024;

pub fn join_semantics() -> Value {
    json!({"suite": "exact Join startup", "exact_faces": 3,
           "closed": true, "operand_count": 3, "recipe_verified": true})
}

pub fn cap_semantics() -> Value {
    json!({"suite": "exact Cap startup", "exact_faces": 3,
           "closed": true, "recipe_verified": true, "supervised": true, "shifted_cone": true})
}

pub fn metadata() -> Value {
    json!({
        "abi": ABI,
        "exports": &EXPORTS[..],
        "required_capabilities": REQUIRED_CAPABILITIES,
        "required_source": &REQUIRED_SOURCE[..],
        "source_receipt": SOURCE_RECEIPT,
        "join_semantics": join_semantics(),
        "cap_semantics": cap_semantics(),
    })
}

/// Call-site-specific refusal wording, preserved from the Python policy.
pub struct Messages {
    pub abi: &'static str,
    pub join: &'static str,
    pub cap: &'static str,
}

pub const SOURCE_MESSAGES: Messages = Messages {
    abi: "geometry-core source receipt lacks exact Join qualification",
    join: "geometry-core source receipt lacks exact Join qualification",
    cap: "geometry-core source receipt lacks supervised exact Cap qualification",
};
pub const MANIFEST_MESSAGES: Messages = Messages {
    abi: "geometry-core manifest lacks exact Join evidence",
    join: "geometry-core manifest lacks exact Join evidence",
    cap: "geometry-core manifest lacks supervised exact Cap evidence",
};
pub const PROBE_MESSAGES: Messages = Messages {
    abi: "geometry ABI/export/capability admission differs",
    join: "exact Join SDK admission differs",
    cap: "exact Cap SDK admission differs",
};

fn exports_value() -> Value {
    Value::Array(EXPORTS.iter().map(|e| Value::String((*e).into())).collect())
}

/// Admit one ABI/export/capability (and, when required, exact Join/Cap)
/// packet. Any missing field refuses.
pub fn admit_probe(probe: &Value, require_semantics: bool, msgs: &Messages) -> Result<(), String> {
    let caps_ok = probe["capabilities"]
        .as_u64()
        .is_some_and(|c| c & REQUIRED_CAPABILITIES == REQUIRED_CAPABILITIES);
    if probe["abi"].as_u64() != Some(ABI) || !caps_ok || probe["exports"] != exports_value() {
        return Err(msgs.abi.into());
    }
    if require_semantics {
        if probe["join_semantics"] != join_semantics() {
            return Err(msgs.join.into());
        }
        if probe["cap_semantics"] != cap_semantics() {
            return Err(msgs.cap.into());
        }
    }
    Ok(())
}

fn digest(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    Ok(crate::sha(&bytes))
}

fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
}

fn collect(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .map(|e| e.map(|x| x.path()).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort();
    for path in entries {
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(format!("unreviewed source symlink: {}", path.display()));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if meta.is_dir() {
            if [".git", "target", "__pycache__"].contains(&name.as_str()) {
                continue;
            }
            collect(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(rel, digest(&path)?);
        } else {
            return Err(format!("unreviewed source entry: {}", path.display()));
        }
    }
    Ok(())
}

/// Sorted SHA-256 inventory of `native/geometry_core` under `root`, after
/// checking every required source input is a regular non-symlink file.
pub fn source_inventory(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let crate_dir = root.join("native/geometry_core");
    for name in REQUIRED_SOURCE {
        let path = crate_dir.join(name);
        if !regular_file(&path) {
            return Err(format!("missing geometry-core source: {name}"));
        }
    }
    if !crate_dir.is_dir() {
        return Err(format!("missing input: {}", crate_dir.display()));
    }
    let mut out = BTreeMap::new();
    collect(root, &crate_dir, &mut out)?;
    Ok(out)
}

/// Bind a staged receipt/library pair to the source closure and to the exact
/// Join/Cap admission literals. Returns the parsed receipt record.
pub fn verify_source(directory: &Path, root: &Path, library_name: &str) -> Result<Value, String> {
    let receipt = directory.join(SOURCE_RECEIPT);
    let binary = directory.join(library_name);
    if !regular_file(&receipt) || !regular_file(&binary) {
        return Err("missing regular geometry-core source receipt/library".into());
    }
    let bytes = fs::read(&receipt).map_err(|e| e.to_string())?;
    let record = crate::strict_json::parse(&bytes).map_err(|e| e.to_string())?;
    let inputs = source_inventory(root)?;
    let inputs_value = serde_json::to_value(&inputs).map_err(|e| e.to_string())?;
    if record["inputs"] != inputs_value || record["sha256"].as_str() != Some(&digest(&binary)?) {
        return Err("geometry-core source/binary receipt differs".into());
    }
    admit_probe(&record["geometry_core"], true, &SOURCE_MESSAGES)?;
    Ok(record)
}

/// Admit a packaged manifest record against the current source closure.
pub fn verify_manifest(record: &Value, root: &Path) -> Result<Value, String> {
    let inputs = source_inventory(root)?;
    let inputs_value = serde_json::to_value(&inputs).map_err(|e| e.to_string())?;
    if record["source_inputs"] != inputs_value {
        return Err("geometry-core manifest source inputs differ".into());
    }
    admit_probe(&record["geometry_core"], true, &MANIFEST_MESSAGES)?;
    Ok(json!({"ok": true}))
}

fn absolutize(path: &str) -> String {
    let base = if Path::new(path).is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_default()
    };
    let mut out: Vec<String> = Vec::new();
    for component in base.join(path).components() {
        match component {
            Component::RootDir => out.clear(),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part.to_string_lossy().into_owned()),
            Component::Prefix(_) => {}
        }
    }
    format!("/{}", out.join("/"))
}

fn run_with_timeout(mut command: Command) -> Result<Output, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let (send, receive) = mpsc::channel::<(u8, Vec<u8>)>();
    for (kind, pipe) in [
        (
            0u8,
            Box::new(child.stdout.take().expect("stdout piped")) as Box<dyn Read + Send>,
        ),
        (
            1u8,
            Box::new(child.stderr.take().expect("stderr piped")) as Box<dyn Read + Send>,
        ),
    ] {
        let send = send.clone();
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.take(MAX_PROBE_OUTPUT as u64 + 1).read_to_end(&mut buf);
            let _ = send.send((kind, buf));
        });
    }
    drop(send);
    let start = Instant::now();
    let mut status = None;
    let mut streams: [Option<Vec<u8>>; 2] = [None, None];
    loop {
        while let Ok((kind, buf)) = receive.try_recv() {
            if buf.len() > MAX_PROBE_OUTPUT {
                let _ = child.kill();
                let _ = child.wait();
                return Err("geometry host probe output limit exceeded".into());
            }
            streams[kind as usize] = Some(buf);
        }
        if status.is_none() {
            status = child.try_wait().map_err(|e| e.to_string())?;
        }
        if status.is_some() && streams.iter().all(Option::is_some) {
            break;
        }
        if start.elapsed() >= PROBE_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "timed out after {} seconds",
                PROBE_TIMEOUT.as_secs()
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(Output {
        status: status.unwrap(),
        stdout: streams[0].take().unwrap_or_default(),
        stderr: streams[1].take().unwrap_or_default(),
    })
}

/// Run the actual host probe against the candidate library and admit its
/// packet. With a source root the exact Join/Cap semantics are required.
pub fn probe(request: &Value) -> Result<Value, String> {
    let inner = || -> Result<Value, String> {
        let library = request["library"]
            .as_str()
            .ok_or("geometry library missing")?;
        let python = request["python"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("python3");
        let root = request["probe_root"].as_str().unwrap_or("");
        let mut command = Command::new(python);
        command
            .arg("-I")
            .arg("-c")
            .arg(HOST_PROBE)
            .arg(absolutize(library))
            .arg(if root.is_empty() {
                String::new()
            } else {
                absolutize(root)
            })
            .arg(serde_json::to_string(&exports_value()).map_err(|e| e.to_string())?)
            .arg(REQUIRED_CAPABILITIES.to_string());
        match &request["environment"] {
            Value::Object(env) => {
                command.env_clear();
                for (key, value) in env {
                    let value = value.as_str().ok_or_else(|| {
                        format!("geometry probe environment value for {key} must be text")
                    })?;
                    command.env(key, value);
                }
            }
            Value::Null => {}
            other => {
                return Err(format!(
                    "geometry probe environment must be an object, got {other}"
                ))
            }
        }
        let output = run_with_timeout(command)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            return Err(format!(
                "geometry host probe exited with {}: {}",
                output.status,
                if detail.is_empty() {
                    String::from_utf8_lossy(&output.stdout).trim().to_string()
                } else {
                    detail.to_string()
                }
            ));
        }
        let packet =
            crate::strict_json::parse(output.stdout.trim_ascii()).map_err(|e| e.to_string())?;
        admit_probe(&packet, !root.is_empty(), &PROBE_MESSAGES)?;
        Ok(packet)
    };
    inner().map_err(|e| format!("exact Join/Cap geometry admission failed: {e}"))
}

fn geometry_root(request: &Value) -> Result<PathBuf, String> {
    let value = request["geometry_root"]
        .as_str()
        .or_else(|| request["root"].as_str())
        .ok_or("geometry source root missing")?;
    Ok(PathBuf::from(value))
}

pub fn dispatch(request: &Value) -> Result<Value, String> {
    match request["action"].as_str() {
        Some("metadata") => Ok(metadata()),
        Some("inventory") => {
            let inputs = source_inventory(&geometry_root(request)?)?;
            Ok(serde_json::to_value(&inputs).map_err(|e| e.to_string())?)
        }
        Some("verify_source") => {
            let directory = PathBuf::from(
                request["directory"]
                    .as_str()
                    .ok_or("geometry receipt directory missing")?,
            );
            let library_name = request["library_name"]
                .as_str()
                .unwrap_or(DEFAULT_LIBRARY)
                .to_string();
            verify_source(&directory, &geometry_root(request)?, &library_name)
        }
        Some("verify_manifest") => verify_manifest(&request["record"], &geometry_root(request)?),
        Some("probe") => probe(request),
        Some("admit_probe") => {
            // Offline contract admission only; never a runtime qualification.
            // Production callers use `probe`, which runs the real host child.
            let msgs = match request["context"].as_str() {
                Some("source") => &SOURCE_MESSAGES,
                Some("manifest") => &MANIFEST_MESSAGES,
                _ => &PROBE_MESSAGES,
            };
            let require = request["require_semantics"].as_bool().unwrap_or(true);
            admit_probe(&request["packet"], require, msgs)?;
            Ok(request["packet"].clone())
        }
        other => Err(format!(
            "unknown geometry receipt action: {}",
            other.unwrap_or("")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn good_packet() -> Value {
        let mut probe = serde_json::Map::new();
        probe.insert("abi".into(), json!(ABI));
        probe.insert("capabilities".into(), json!(REQUIRED_CAPABILITIES));
        probe.insert("exports".into(), exports_value());
        probe.insert("join_semantics".into(), join_semantics());
        probe.insert("cap_semantics".into(), cap_semantics());
        Value::Object(probe)
    }

    #[test]
    fn metadata_carries_exact_literals() {
        let m = metadata();
        assert_eq!(m["abi"], 4);
        assert_eq!(m["required_capabilities"], 8191);
        assert_eq!(m["exports"], exports_value());
        assert_eq!(EXPORTS.len(), 73);
        assert_eq!(
            m["join_semantics"],
            json!({"suite": "exact Join startup", "exact_faces": 3, "closed": true, "operand_count": 3, "recipe_verified": true})
        );
        assert_eq!(
            m["cap_semantics"],
            json!({"suite": "exact Cap startup", "exact_faces": 3, "closed": true, "recipe_verified": true, "supervised": true, "shifted_cone": true})
        );
        assert!(REQUIRED_SOURCE.contains(&"cpp/join_adapter.inc"));
        assert!(REQUIRED_SOURCE.contains(&"src/join.rs"));
        assert!(REQUIRED_SOURCE.contains(&"src/cap.rs"));
    }

    fn patched(section: &str, field: &str, replacement: Value) -> Value {
        let mut packet = good_packet();
        packet[section][field] = replacement;
        packet
    }

    #[test]
    fn good_packet_admits_and_each_mutant_refuses() {
        assert!(admit_probe(&good_packet(), true, &PROBE_MESSAGES).is_ok());
        assert!(admit_probe(&good_packet(), false, &PROBE_MESSAGES).is_ok());
        let mut variants: Vec<(String, Value)> = Vec::new();
        for (name, value) in [
            ("abi=3", json!({"abi": 3})),
            ("capabilities=4095", json!({"capabilities": 4095})),
            ("capabilities=2047", json!({"capabilities": 2047})),
            ("capabilities=1023", json!({"capabilities": 1023})),
            ("capabilities=511", json!({"capabilities": 511})),
            ("cap_semantics=null", json!({"cap_semantics": Value::Null})),
            (
                "join_semantics=null",
                json!({"join_semantics": Value::Null}),
            ),
        ] {
            let mut packet = good_packet();
            for (k, v) in value.as_object().unwrap() {
                packet[k] = v.clone();
            }
            variants.push((name.into(), packet));
        }
        let mut truncated = EXPORTS[..EXPORTS.len() - 1].to_vec();
        let mut packet = good_packet();
        packet["exports"] = json!(truncated);
        variants.push(("exports truncated".into(), packet));
        truncated.push(EXPORTS[EXPORTS.len() - 1]);
        truncated.push("narwhal_geometry_core_unexpected_v1");
        let mut packet = good_packet();
        packet["exports"] = json!(truncated);
        variants.push(("exports unexpected".into(), packet));
        for (section, field, replacement) in [
            ("cap_semantics", "supervised", json!(false)),
            ("cap_semantics", "recipe_verified", json!(false)),
            ("cap_semantics", "shifted_cone", json!(false)),
            ("cap_semantics", "closed", json!(false)),
            ("cap_semantics", "exact_faces", json!(4)),
            ("join_semantics", "exact_faces", json!(4)),
            ("join_semantics", "closed", json!(false)),
            ("join_semantics", "operand_count", json!(2)),
            ("join_semantics", "recipe_verified", json!(false)),
        ] {
            let packet = patched(section, field, replacement.clone());
            variants.push((format!("{section}.{field}={replacement}"), packet));
        }
        for (name, packet) in &variants {
            assert!(
                admit_probe(packet, true, &PROBE_MESSAGES).is_err(),
                "variant {name}: {packet}"
            );
        }
    }

    #[test]
    fn every_missing_semantics_field_refuses() {
        for section in ["join_semantics", "cap_semantics"] {
            let fields: Vec<String> = (if section == "join_semantics" {
                join_semantics()
            } else {
                cap_semantics()
            })
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
            for field in &fields {
                let mut packet = good_packet();
                packet[section].as_object_mut().unwrap().remove(field);
                assert!(
                    admit_probe(&packet, true, &PROBE_MESSAGES).is_err(),
                    "{section}.{field}"
                );
                assert!(
                    admit_probe(&packet, false, &PROBE_MESSAGES).is_ok(),
                    "{section}.{field} without semantics"
                );
            }
        }
        for field in [
            "abi",
            "capabilities",
            "exports",
            "join_semantics",
            "cap_semantics",
        ] {
            let mut packet = good_packet();
            packet.as_object_mut().unwrap().remove(field);
            assert!(
                admit_probe(&packet, true, &PROBE_MESSAGES).is_err(),
                "missing {field}"
            );
        }
    }

    #[test]
    fn host_probe_glue_names_the_real_producers() {
        assert!(HOST_PROBE.contains("check_geometry_consumers"));
        assert!(HOST_PROBE.contains("check_cap_consumers"));
        assert!(HOST_PROBE.contains("launch/check_native.py"));
        assert!(HOST_PROBE.contains("narwhal_geometry_core_abi_version"));
        assert!(HOST_PROBE.contains("narwhal_geometry_core_capabilities"));
    }
}
