//! Windows x86_64 native-library identity checks and ZIP helpers shared by the exact
//! release (`windows_exact`) and the `windows-release identity` probe. The legacy
//! portable-ZIP assembler and verifier were retired with the Python-hosted bundle.
//!
//! Every check here is cross-host static evidence: PE headers, export/import
//! tables and hashes. Semantic execution of the native
//! libraries happens only when this runs on Windows (`cfg(windows)`), and is
//! "not yet qualified on Windows" for this Rust port until a Windows build runs it.
use crate::{geometry_artifact_receipt, pure_gate};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::OnceLock,
};

use crate::release_common::strings;
pub use crate::release_common::{
    contains, is_regular, normalized, sha256_file, source_inventory, ui_core_contract,
    ui_core_exports, ui_core_identity, ui_core_source_receipt, utf16le, validate_preview_version,
    verify_ui_core_source, Scratch, APPLICATION_CORE_ABI, APPLICATION_CORE_EXPORTS,
    APPLICATION_CORE_HISTORY_ABI, HOST_BUILD_FEATURES_MARKER, R,
};
pub const APPLICATION_CORE_REGISTRY_ABI: u64 = 1;
pub const APPLICATION_CORE_OBSERVATION_ABI: u64 = 1;
pub const APPLICATION_CORE_REGISTRY_EXPORTS: [&str; 4] = [
    "narwhal_object_observation_abi",
    "narwhal_object_registry_abi",
    "narwhal_object_registry_json",
    "narwhal_object_registry_observe",
];
pub const GEOMETRY_REQUIRED_OCCT_IMPORT_PREFIXES: [&str; 10] = [
    "tkbo-",
    "tkbrep-",
    "tkernel-",
    "tkg3d-",
    "tkgeomalgo-",
    "tkgeombase-",
    "tkmath-",
    "tkprim-",
    "tkshhealing-",
    "tktopalgo-",
];
pub const PLATFORM_CORE_EXPORTS: [&str; 5] = [
    "narwhal_platform_core_abi_version",
    "narwhal_platform_dialog_result_copy_v1",
    "narwhal_platform_dialog_result_discard_v1",
    "narwhal_platform_file_dialog_v1",
    "narwhal_platform_message_box_v1",
];
pub const PLATFORM_REQUIRED_IMPORTS: [&str; 2] = ["comdlg32.dll", "user32.dll"];
pub const FORBIDDEN_LAUNCH_DLLS: [&str; 1] = ["shell32.dll"];
pub const FORBIDDEN_LAUNCH_IMPORTS: [&str; 11] = [
    "createprocessa",
    "createprocessw",
    "createprocessasusera",
    "createprocessasuserw",
    "createprocesswithlogonw",
    "createprocesswithtokenw",
    "shellexecutea",
    "shellexecutew",
    "shellexecuteexa",
    "shellexecuteexw",
    "winexec",
];
pub const AUTOMATION_EXPORTS: [&str; 3] = [
    "narwhal_workflow_abi",
    "narwhal_workflow_api_revision",
    "narwhal_workflow_json",
];
pub const PURE_CORE_CONSTANT_EXPORTS: [(&str, u32); 10] = [
    ("narwhal_pure_core_abi_version", 1),
    ("narwhal_pure_core_parse_abi", 2),
    ("narwhal_pure_core_calc_abi2", 2),
    ("narwhal_pure_core_bearing_abi2", 2),
    ("narwhal_pure_core_coords_owned_abi1", 1),
    ("narwhal_pure_core_svgpath_owned_version", 14),
    ("narwhal_pure_core_alias_identity", 1),
    ("narwhal_pure_core_dxf_owned_abi_version", 2),
    ("narwhal_pure_core_dxf_reader24_abi_version", 1),
    ("narwhal_pure_core_divide_abi_version", 1),
];
/// Additive pure-core owners required by name (no constant-leaf claim).
pub const PURE_CORE_ADDITIVE_EXPORTS: [&str; 35] = [
    "narwhal_pure_core_curve_curve_record_hits",
    "narwhal_pure_core_nearest_on_polyline",
    "narwhal_pure_core_line_samples",
    "narwhal_pure_core_polyline_samples",
    "narwhal_pure_core_polycurve_samples",
    "narwhal_pure_core_brep_edge_samples",
    "narwhal_pure_core_remove_join_cv_v1",
    "narwhal_pure_core_offset_fit",
    "narwhal_pure_core_surface_offset",
    "narwhal_pure_core_surface_grid",
    "narwhal_pure_core_surface_display_params",
    "narwhal_pure_core_dxf_approx_points",
    "narwhal_pure_core_planar_area_centroid",
    "narwhal_pure_core_curve_plane_v1",
    "narwhal_pure_core_surface_mass_total_v1",
    "narwhal_pure_core_combine_centroids_v1",
    "narwhal_pure_core_angle_between_v1",
    "narwhal_pure_core_divide_abi_version",
    "narwhal_pure_core_divide_polyline_v1",
    "narwhal_pure_core_sweep_style_v1",
    "narwhal_pure_core_sweep1_route_v1",
    "narwhal_pure_core_sweep_pipe_plan_v1",
    "narwhal_pure_core_sweep_pipe_circle_v1",
    "narwhal_pure_core_sweep_transforms_v1",
    "narwhal_pure_core_sweep1_frames_v1",
    "narwhal_pure_core_sweep2_frames_v1",
    "narwhal_pure_core_conic_net_v1",
    "narwhal_pure_core_curve_input_reference_v1",
    "narwhal_pure_core_curve_input_segment_v1",
    "narwhal_pure_core_curve_input_edge_owner_v1",
    "narwhal_pure_core_curve_input_edge_source_v1",
    "narwhal_pure_core_curve_input_edge_v1",
    "narwhal_pure_core_curve_input_pick_v1",
    "narwhal_pure_core_curve_input_observe_v1",
    "narwhal_pure_core_curve_input_order_v1",
];
pub const WELCOME_MARKERS: [&[u8]; 7] = [
    b"--runtime is required",
    b"--bootstrap is required",
    b"NARWHAL3D_WELCOME_REQUEST",
    b"NARWHAL3D_VERSION",
    b"releases?per_page=20",
    b"download sha256 does not match",
    b"Update ZIP expands beyond the safe limit",
];
fn ui_core_constant_exports() -> Vec<(String, u32)> {
    ui_core_contract()["windows_constant_exports"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(u64::MAX) as u32))
        .collect()
}
fn pure_metadata_tuple(name: &str) -> Vec<String> {
    strings(&pure_gate::metadata()[name]["$tuple"])
}
pub fn pure_core_parse_exports() -> Vec<String> {
    pure_metadata_tuple("PURE_CORE_PARSE_EXPORTS")
}
pub fn pure_core_retirement_exports() -> Vec<String> {
    pure_metadata_tuple("PURE_CORE_RETIREMENT_EXPORTS")
}

fn components(relative: &str) -> Vec<&str> {
    relative.split('/').filter(|p| !p.is_empty()).collect()
}
/// All regular files below `root`, sorted by path components; a symlink anywhere fails.
pub fn walk_files(root: &Path) -> R<Vec<String>> {
    fn visit(base: &Path, dir: &Path, out: &mut Vec<String>) -> R<()> {
        let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let relative = path
                .strip_prefix(base)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if kind.is_symlink() {
                return Err(format!("Windows package contains a symlink: {relative}"));
            }
            if kind.is_dir() {
                visit(base, &path, out)?;
            } else if kind.is_file() {
                out.push(relative);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out)?;
    out.sort_by(|a, b| components(a).cmp(&components(b)));
    Ok(out)
}

/// Exports/imports of a PE32+ x86-64 DLL, read without trusting a host-side PE tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeIdentity {
    pub machine: String,
    /// Sorted, duplicates kept (a duplicate name is an identity defect).
    pub exports: Vec<String>,
    pub dependencies: Vec<String>,
    pub import_symbols: BTreeMap<String, Vec<String>>,
}
impl PeIdentity {
    pub fn record(&self) -> Value {
        json!({"machine": self.machine, "exports": self.exports,
               "dependencies": self.dependencies})
    }
}

struct Pe<'a> {
    data: &'a [u8],
    name: String,
    size_of_headers: u32,
    sections: Vec<(u32, u32, u32, u32)>,
}
impl Pe<'_> {
    fn u16(&self, offset: usize) -> R<u16> {
        self.data
            .get(offset..offset + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| format!("truncated PE structure in {}", self.name))
    }
    fn u32(&self, offset: usize) -> R<u32> {
        self.data
            .get(offset..offset + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .ok_or_else(|| format!("truncated PE structure in {}", self.name))
    }
    fn u64(&self, offset: usize) -> R<u64> {
        self.data
            .get(offset..offset + 8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
            .ok_or_else(|| format!("truncated PE structure in {}", self.name))
    }
    fn rva_offset(&self, rva: u32, needed: u32) -> R<usize> {
        let (rva, needed) = (rva as u64, needed as u64);
        let len = self.data.len() as u64;
        if rva < self.size_of_headers as u64 && rva + needed <= len {
            return Ok(rva as usize);
        }
        for &(virtual_address, span, raw_offset, raw_size) in &self.sections {
            let virtual_address = virtual_address as u64;
            if rva >= virtual_address {
                let delta = rva - virtual_address;
                if delta + needed <= raw_size as u64 && delta < span as u64 {
                    let offset = raw_offset as u64 + delta;
                    if offset + needed <= len {
                        return Ok(offset as usize);
                    }
                }
            }
        }
        Err(format!(
            "{} contains an unmapped PE RVA 0x{rva:x}",
            self.name
        ))
    }
    fn c_string(&self, rva: u32) -> R<String> {
        let offset = self.rva_offset(rva, 1)?;
        let end = (offset + 4096).min(self.data.len());
        let length = self.data[offset..end]
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| format!("{} contains an unterminated PE name", self.name))?;
        let bytes = &self.data[offset..offset + length];
        if !bytes.is_ascii() {
            return Err(format!("{} contains a non-ASCII PE name", self.name));
        }
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

pub fn inspect_pe(data: &[u8], name: &str, constant_exports: &[(&str, u32)]) -> R<PeIdentity> {
    inspect_pe_image(data, name, constant_exports, true)
}

/// [`inspect_pe`] for a DLL (`require_dll`) or any x86-64 image, executables included.
pub fn inspect_pe_image(
    data: &[u8],
    name: &str,
    constant_exports: &[(&str, u32)],
    require_dll: bool,
) -> R<PeIdentity> {
    if data.len() < 0x40 || &data[..2] != b"MZ" {
        return Err(format!("{name} lacks a complete DOS header"));
    }
    let mut pe = Pe {
        data,
        name: name.to_owned(),
        size_of_headers: 0,
        sections: Vec::new(),
    };
    let pe_offset = pe.u32(0x3c)? as usize;
    if pe_offset < 0x40
        || pe_offset + 24 > data.len()
        || &data[pe_offset..pe_offset + 4] != b"PE\0\0"
    {
        return Err(format!("{name} lacks a valid PE signature"));
    }
    let machine = pe.u16(pe_offset + 4)?;
    let section_count = pe.u16(pe_offset + 6)? as usize;
    let optional_size = pe.u16(pe_offset + 20)? as usize;
    let characteristics = pe.u16(pe_offset + 22)?;
    let optional = pe_offset + 24;
    if machine != 0x8664 || pe.u16(optional)? != 0x20b {
        return Err(format!("{name} is not an x86-64 PE32+ image"));
    }
    if characteristics & 0x0002 == 0 || (require_dll && characteristics & 0x2000 == 0) {
        return Err(format!("{name} is not marked as an executable DLL"));
    }
    if optional_size < 128 || optional + optional_size > data.len() || section_count == 0 {
        return Err(format!("{name} has a truncated optional/section header"));
    }
    pe.size_of_headers = pe.u32(optional + 60)?;
    let directories = optional + 112;
    let export_rva = pe.u32(directories)?;
    let export_size = pe.u32(directories + 4)?;
    let import_rva = pe.u32(directories + 8)?;
    let import_size = pe.u32(directories + 12)?;
    let section_table = optional + optional_size;
    for index in 0..section_count {
        let entry = section_table + index * 40;
        let virtual_size = pe.u32(entry + 8)?;
        let virtual_address = pe.u32(entry + 12)?;
        let raw_size = pe.u32(entry + 16)?;
        let raw_offset = pe.u32(entry + 20)?;
        pe.sections.push((
            virtual_address,
            virtual_size.max(raw_size),
            raw_offset,
            raw_size,
        ));
    }
    let mut exports = Vec::new();
    if !require_dll && export_rva == 0 {
        // an executable without exports: imports only
    } else if export_rva == 0 || export_size < 40 {
        return Err(format!("{name} has no PE export directory"));
    } else {
        let export_offset = pe.rva_offset(export_rva, 40)?;
        let export_count = pe.u32(export_offset + 24)?;
        let export_names_rva = pe.u32(export_offset + 32)?;
        if export_count > 65536 {
            return Err(format!("{name} has an unreasonable PE export count"));
        }
        let names_offset = pe.rva_offset(export_names_rva, export_count * 4)?;
        for index in 0..export_count as usize {
            exports.push(pe.c_string(pe.u32(names_offset + 4 * index)?)?);
        }
        exports.sort();

        // OURS: cross-host qualification accepts only a direct x86-64 constant-return
        // leaf for ABI version exports. Unknown code generation fails closed; this is
        // not execution or native Windows acceptance.
        for &(symbol, expected) in constant_exports {
            if exports.iter().filter(|e| *e == symbol).count() != 1 {
                return Err(format!("{name} lacks exactly one {symbol} export"));
            }
            let functions = pe.u32(export_offset + 20)?;
            let functions_rva = pe.u32(export_offset + 28)?;
            let ordinals_rva = pe.u32(export_offset + 36)?;
            for index in 0..export_count {
                let name_rva =
                    pe.u32(pe.rva_offset(export_names_rva.wrapping_add(4 * index), 4)?)?;
                if pe.c_string(name_rva)? != symbol {
                    continue;
                }
                let ordinal =
                    pe.u16(pe.rva_offset(ordinals_rva.wrapping_add(2 * index), 2)?)? as u32;
                if ordinal >= functions {
                    return Err(format!("invalid {symbol} export ordinal"));
                }
                let function_rva =
                    pe.u32(pe.rva_offset(functions_rva.wrapping_add(4 * ordinal), 4)?)?;
                if export_rva <= function_rva
                    && (function_rva as u64) < export_rva as u64 + export_size as u64
                {
                    return Err(format!("forwarded {symbol} ABI is not qualified"));
                }
                let offset = pe.rva_offset(function_rva, 6)?;
                let mut leaf = vec![0xb8u8];
                leaf.extend(expected.to_le_bytes());
                leaf.push(0xc3);
                if data[offset..offset + 6] != leaf[..] {
                    return Err(format!(
                        "{symbol} ABI is wrong or not a qualified constant-return leaf"
                    ));
                }
            }
        }
    }

    if import_rva == 0 || import_size < 20 {
        return Err(format!("{name} has no PE import directory"));
    }
    let mut imports = BTreeMap::new();
    let mut descriptor = pe.rva_offset(import_rva, 20)?;
    let mut terminated = false;
    for _ in 0..(import_size / 20).min(4096) {
        let original_thunk = pe.u32(descriptor)?;
        let timestamp = pe.u32(descriptor + 4)?;
        let forwarder = pe.u32(descriptor + 8)?;
        let name_rva = pe.u32(descriptor + 12)?;
        let first_thunk = pe.u32(descriptor + 16)?;
        descriptor += 20;
        if [original_thunk, timestamp, forwarder, name_rva, first_thunk] == [0; 5] {
            terminated = true;
            break;
        }
        let dll = pe.c_string(name_rva)?.to_lowercase();
        let thunk_rva = if original_thunk != 0 {
            original_thunk
        } else {
            first_thunk
        };
        let mut symbols = Vec::new();
        let mut ended = false;
        for index in 0..65536u32 {
            let value = pe.u64(pe.rva_offset(thunk_rva.wrapping_add(index * 8), 8)?)?;
            if value == 0 {
                ended = true;
                break;
            }
            if value & (1 << 63) != 0 {
                symbols.push(format!("ordinal:{}", value & 0xffff));
            } else {
                symbols.push(pe.c_string((value as u32).wrapping_add(2))?);
            }
        }
        if !ended {
            return Err(format!("{name} has an unterminated PE import thunk"));
        }
        symbols.sort();
        imports.insert(dll, symbols);
    }
    if !terminated {
        return Err(format!("{name} has an unterminated PE import directory"));
    }
    if imports.is_empty() {
        return Err(format!("{name} has an empty PE import directory"));
    }
    Ok(PeIdentity {
        machine: "pe32plus-x86-64".into(),
        exports,
        dependencies: imports.keys().cloned().collect(),
        import_symbols: imports,
    })
}

pub fn inspect_pe_dll(path: &Path, constant_exports: &[(&str, u32)]) -> R<PeIdentity> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let data = fs::read(path).map_err(|e| format!("cannot read Windows DLL {name}: {e}"))?;
    inspect_pe(&data, &name, constant_exports)
}

fn count(identity: &PeIdentity, name: &str) -> usize {
    identity.exports.iter().filter(|e| *e == name).count()
}

pub fn check_geometry_core(identity: &PeIdentity) -> R<()> {
    static MSVC: OnceLock<Regex> = OnceLock::new();
    let msvc = MSVC.get_or_init(|| Regex::new(r"^\?\?_F[A-Za-z0-9_?$@]+@@QEAAXXZ$").unwrap());
    let (public, generated): (Vec<&String>, Vec<&String>) = identity
        .exports
        .iter()
        .partition(|n| n.starts_with("narwhal_geometry_core_"));
    let mut public_sorted: Vec<&str> = public.iter().map(|s| s.as_str()).collect();
    public_sorted.sort();
    let mut expected: Vec<&str> = geometry_artifact_receipt::EXPORTS.to_vec();
    expected.sort();
    if public_sorted != expected {
        return Err(format!(
            "Windows geometry-core public exports differ: {public_sorted:?}"
        ));
    }
    if !generated.iter().all(|n| msvc.is_match(n)) {
        return Err(format!(
            "Windows geometry-core has unexpected non-ABI exports: {generated:?}"
        ));
    }
    let missing: Vec<&str> = GEOMETRY_REQUIRED_OCCT_IMPORT_PREFIXES
        .iter()
        .copied()
        .filter(|prefix| {
            !identity
                .dependencies
                .iter()
                .any(|d| d.starts_with(prefix) && d.ends_with(".dll"))
        })
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Windows geometry core lacks hashed pinned-OCCT imports: {}",
            missing.join(", ")
        ));
    }
    let unpinned: Vec<&str> = identity
        .dependencies
        .iter()
        .filter(|d| d.to_lowercase().starts_with("tk") && !d.contains('-'))
        .map(String::as_str)
        .collect();
    if !unpinned.is_empty() {
        return Err(format!(
            "Windows geometry core imports unpinned OCCT DLL names: {}",
            unpinned.join(", ")
        ));
    }
    Ok(())
}
pub fn verify_geometry_core_identity(path: &Path) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &[])?;
    check_geometry_core(&identity)?;
    Ok(identity)
}

pub fn check_platform_core(identity: &PeIdentity) -> R<()> {
    if identity.exports != PLATFORM_CORE_EXPORTS {
        return Err(format!(
            "Windows platform-core exports differ: {:?}",
            identity.exports
        ));
    }
    let missing: Vec<&str> = PLATFORM_REQUIRED_IMPORTS
        .iter()
        .copied()
        .filter(|d| !identity.dependencies.iter().any(|x| x == d))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Windows platform core lacks native dialog imports: {}",
            missing.join(", ")
        ));
    }
    let mut found: BTreeSet<String> = identity
        .dependencies
        .iter()
        .filter(|d| FORBIDDEN_LAUNCH_DLLS.contains(&d.as_str()))
        .cloned()
        .collect();
    for symbol in identity.import_symbols.values().flatten() {
        let lower = symbol.to_lowercase();
        if FORBIDDEN_LAUNCH_IMPORTS.contains(&lower.as_str()) {
            found.insert(lower);
        }
    }
    if !found.is_empty() {
        return Err(format!(
            "Windows platform core imports forbidden shell/process launch API: {}",
            found.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}
pub fn verify_platform_core_identity(path: &Path) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &[])?;
    check_platform_core(&identity)?;
    Ok(identity)
}

pub fn check_automation_core(identity: &PeIdentity) -> R<()> {
    let found: BTreeSet<&str> = identity.exports.iter().map(String::as_str).collect();
    if found != AUTOMATION_EXPORTS.into_iter().collect() {
        return Err("Windows automation library lacks the exact workflow ABI".into());
    }
    Ok(())
}
pub fn verify_automation_core_identity(path: &Path) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &[])?;
    check_automation_core(&identity)?;
    Ok(identity)
}

/// Static cross-host evidence only; State88 is executed by the Windows build
/// probe and bound through the source receipt, not inferred from PE opcodes.
pub fn verify_ui_core_identity(path: &Path) -> R<PeIdentity> {
    let constants = ui_core_constant_exports();
    let constants: Vec<(&str, u32)> = constants.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let identity = inspect_pe_dll(path, &constants)?;
    if identity.exports != ui_core_exports() {
        return Err(
            "Windows ui-core lacks the exact editor/popup/transcript/content ABI exports".into(),
        );
    }
    Ok(identity)
}

pub fn application_core_expected_exports() -> Vec<String> {
    let mut expected: Vec<String> = APPLICATION_CORE_EXPORTS
        .iter()
        .chain(APPLICATION_CORE_REGISTRY_EXPORTS.iter())
        .map(|s| s.to_string())
        .collect();
    expected.sort();
    expected
}
pub const APPLICATION_CORE_CONSTANT_EXPORTS: [(&str, u32); 10] = [
    ("narwhal_session_abi", APPLICATION_CORE_ABI as u32),
    ("narwhal_history_abi", APPLICATION_CORE_HISTORY_ABI as u32),
    ("narwhal_load_jobs_abi", 1),
    ("narwhal_save_jobs_abi", 2),
    ("narwhal_runtime_hash_abi", 1),
    ("narwhal_clipboard_envelope_abi", 1),
    ("narwhal_recent_files_abi", 1),
    ("narwhal_admission_abi", 1),
    (
        "narwhal_object_registry_abi",
        APPLICATION_CORE_REGISTRY_ABI as u32,
    ),
    (
        "narwhal_object_observation_abi",
        APPLICATION_CORE_OBSERVATION_ABI as u32,
    ),
];
pub fn verify_application_core_identity(path: &Path) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &APPLICATION_CORE_CONSTANT_EXPORTS)?;
    let expected = application_core_expected_exports();
    if identity.exports != expected {
        let found: BTreeSet<&String> = identity.exports.iter().collect();
        let wanted: BTreeSet<&String> = expected.iter().collect();
        let missing: Vec<&&String> = wanted.difference(&found).collect();
        let unexpected: Vec<&&String> = found.difference(&wanted).collect();
        let detail = if missing.is_empty() && unexpected.is_empty() {
            "duplicate export names".to_owned()
        } else {
            format!("missing {missing:?}, unexpected {unexpected:?}")
        };
        return Err(format!(
            "Windows application core lacks the exact session/history/registry ABI exports ({detail})"
        ));
    }
    Ok(identity)
}

/// Native semantic probe hook: `(probe name, library)`.
pub type PureProbe<'a> = dyn Fn(&str, &Path) -> R<()> + 'a;

pub fn real_pure_probe(name: &str, library: &Path) -> R<()> {
    pure_gate::probe(&json!({"library": library.to_string_lossy(), "name": name})).map(|_| ())
}

pub fn check_pure_core_exports(identity: &PeIdentity) -> R<()> {
    if pure_core_parse_exports()
        .iter()
        .any(|name| count(identity, name) != 1)
    {
        return Err("Windows pure-core lacks required parser ABI exports".into());
    }
    if pure_core_retirement_exports()
        .iter()
        .any(|name| count(identity, name) != 1)
    {
        return Err("Windows pure-core lacks required retirement ABI exports".into());
    }
    for name in PURE_CORE_ADDITIVE_EXPORTS {
        if count(identity, name) != 1 {
            return Err(format!(
                "Windows pure-core lacks additive curve record/nearest export: {name}"
            ));
        }
    }
    Ok(())
}

/// Owned exports cross-host; semantic execution only on native Windows.
pub fn verify_pure_core_identity_with(
    path: &Path,
    execute: bool,
    probe: &PureProbe,
) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &PURE_CORE_CONSTANT_EXPORTS)?;
    check_pure_core_exports(&identity)?;
    if execute {
        probe("PURE_CORE_PARSE_PROBE", path)?;
        probe("PURE_CORE_RETIREMENT_PROBE", path)?;
    }
    Ok(identity)
}
pub fn pure_core_record_with(path: &Path, execute: bool, probe: &PureProbe) -> R<Value> {
    let identity = verify_pure_core_identity_with(path, execute, probe)?;
    // No claim of semantic execution in a cross-host manifest.
    Ok(
        json!({"abi": 1, "parse_abi": 2, "machine": identity.machine,
              "exports": identity.exports}),
    )
}
pub fn pure_core_record(path: &Path) -> R<Value> {
    pure_core_record_with(path, cfg!(windows), &real_pure_probe)
}

pub type Archive = zip::ZipArchive<fs::File>;

/// Every member below one expected root, no traversal/symlink, every CRC valid.
pub fn safe_zip_members(archive: &mut Archive, expected_root: &str) -> R<()> {
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let name = entry.name().to_owned();
        let parts = components(&name);
        if name.starts_with('/')
            || parts.contains(&"..")
            || parts.is_empty()
            || parts[0] != expected_root
        {
            return Err(format!("unsafe/unexpected ZIP path: {name}"));
        }
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(format!("ZIP contains a symlink: {name}"));
        }
        std::io::copy(&mut entry, &mut std::io::sink())
            .map_err(|_| format!("ZIP CRC failed: {name}"))?;
    }
    Ok(())
}

/// Extract an already-validated archive into `destination`.
pub fn extract_all(archive: &mut Archive, destination: &Path) -> R<()> {
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let target = destination.join(components(entry.name()).join("/"));
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut file = fs::File::create(&target).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut file).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn open_zip(path: &Path) -> R<Archive> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).map_err(|e| format!("bad ZIP {}: {e}", path.display()))
}

#[cfg(test)]
#[path = "windows_release_tests.rs"]
pub(crate) mod tests;
