//! Pure-core admission, closure, frozen-capture audit, and startup-source contracts
//! migrated from `spike/test_pure_core_packaging.py` and `spike/test_native_admission_owned.py`.
use narwhal_source_tools::{pure_abi as abi, pure_gate as gate, *};
use serde_json::{json, Value};
#[cfg(target_os = "linux")]
use std::collections::BTreeMap;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
};

const ROUND23_ADDED_EXPORTS: &[&str] = &[
    "narwhal_pure_core_vector_encode_v1",
    "narwhal_pure_core_vector_len_v1",
    "narwhal_pure_core_vector_copy_v1",
    "narwhal_pure_core_vector_free_v1",
    "narwhal_pure_core_vector_validate_v1",
    "narwhal_pure_core_dxf_owned_abi_version",
    "narwhal_pure_core_dxf_owned_colors",
    "narwhal_pure_core_dxf_owned_units",
    "narwhal_pure_core_dxf_owned_capacity",
    "narwhal_pure_core_dxf_owned_encode",
    "narwhal_pure_core_tween_plan_v1",
    "narwhal_pure_core_tween_knots_v1",
    "narwhal_pure_core_tween_lengths_v1",
];

const ROUND24_ADDED_EXPORTS: &[&str] = &[
    "narwhal_pure_core_ear_clip_display",
    "narwhal_pure_core_earclip_signed_area_v1",
    "narwhal_pure_core_control_point_curve_preview",
    "narwhal_pure_core_preview_sample_v1",
    "narwhal_pure_core_dxf_reader24_abi_version",
    "narwhal_pure_core_dxf_reader24_decode",
];

const ROUND23_NATIVE_FILES: &[&str] = &[
    "native/pure_core/tests/dxf_owned.h",
    "native/pure_core/tests/dxf_owned.rs",
    "native/pure_core/tests/encoder_legacy_abi.rs",
    "native/pure_core/tests/fixtures/dxf_legacy23.txt",
    "native/pure_core/tests/fixtures/dxf_writer23/all-aci.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/capture.json",
    "native/pure_core/tests/fixtures/dxf_writer23/color-sentinel.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/decoder-mixed.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/decoder-no-layers.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/empty.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/key-alias.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/latin1.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/mixed-closed.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/poly-one.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/poly-open.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/poly-zero.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/random-coordinates.bin",
    "native/pure_core/tests/fixtures/dxf_writer23/random-floats.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/short-poly-chain.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/signed-exponents.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/spline-closed.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/unicode-frame.utf8",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Angstroms.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Centimeters.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Decimeters.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Dekameters.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Feet.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Gigameters.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Hectometers.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Inches.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Kilometers.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Meters.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Microinches.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Microns.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Miles.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Millimeters.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Mils.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Nanometers.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-UnknownUnit.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-Yards.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-default.dxf",
    "native/pure_core/tests/fixtures/dxf_writer23/units-empty.dxf",
    "native/pure_core/tests/fixtures/encoder_legacy23_provenance.txt",
    "native/pure_core/tests/fixtures/tween_host23.json",
    "native/pure_core/tests/fixtures/tween_lengths23.txt",
    "native/pure_core/tests/fixtures/tween_original23.txt",
    "native/pure_core/tests/fixtures/tween_provenance23.txt",
    "native/pure_core/tests/fixtures/vector23_golden.txt",
    "native/pure_core/tests/fixtures/vector23_provenance.txt",
    "native/pure_core/tests/fixtures/vector23_titles.txt",
    "native/pure_core/tests/fixtures/vector_legacy23.txt",
    "native/pure_core/tests/obj_legacy_abi.rs",
    "native/pure_core/tests/tween_golden.rs",
    "native/pure_core/tests/tween_v1.h",
    "native/pure_core/tests/vector23_api.h",
    "native/pure_core/tests/vector23_golden.rs",
];

const ROUND24_NATIVE_FILES: &[&str] = &[
    "native/pure_core/tests/data/preview24_linux.tsv",
    "native/pure_core/tests/data/preview24_windows_msvc.tsv",
    "native/pure_core/tests/data/preview24_windows_msvc.provenance.json",
    "native/pure_core/tests/data/preview24_provenance.txt",
    "native/pure_core/tests/dxf_reader24.h",
    "native/pure_core/tests/dxf_reader24.rs",
    "native/pure_core/tests/earclip24_api.h",
    "native/pure_core/tests/earclip24_golden.rs",
    "native/pure_core/tests/fixtures/dxf_reader24/README.md",
    "native/pure_core/tests/fixtures/dxf_reader24/capture.json",
    "native/pure_core/tests/fixtures/dxf_reader24/corpus.bin",
    "native/pure_core/tests/fixtures/dxf_reader24/manifest.tsv",
    "native/pure_core/tests/fixtures/earclip24_original.txt",
    "native/pure_core/tests/fixtures/earclip24_provenance.json",
    "native/pure_core/tests/fixtures/earclip24_safety.json",
    "native/pure_core/tests/preview24_api.h",
    "native/pure_core/tests/preview24_golden.rs",
];

const ROUND24_MODULES: &[&str] = &["native/pure_core/src/preview_primitives.rs"];

const ROUND20_HOST_SUITES: &[&str] = &[
    "spike/test_native_nearest.py",
    "spike/test_native_display_samples.py",
    "spike/test_native_curve_samples.py",
    "spike/test_native_arclength.py",
    "spike/test_coil_owned.py",
    "spike/test_interpolate.py",
    "spike/test_stl_import_boundary.py",
    "spike/test_catenary.py",
    "spike/test_catenary_owned.py",
    "spike/test_native_obj.py",
    "spike/test_dxf_writer_owned.py",
    "spike/test_native_admission_owned.py",
];

fn root() -> PathBuf {
    std::env::var_os("NARWHAL_SOURCE_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(gate::project_root)
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "pure-admission-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn lib_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "narwhal_pure_core.dll"
    } else {
        "libnarwhal_pure_core.so"
    }
}

fn library() -> PathBuf {
    static LIB: OnceLock<PathBuf> = OnceLock::new();
    LIB.get_or_init(|| {
        if let Some(p) = std::env::var_os("NARWHAL_PURE_CORE") {
            return PathBuf::from(p);
        }
        if let Some(target_dir) = std::env::var_os("CARGO_TARGET_DIR") {
            let candidate = PathBuf::from(target_dir)
                .join("release")
                .join(lib_filename());
            if candidate.is_file() {
                return candidate;
            }
        }
        let target = std::env::temp_dir().join(format!(
            "source-tools-admission-build-{}",
            std::process::id()
        ));
        let args = vec![
            "cargo".into(),
            "build".into(),
            "--release".into(),
            "--locked".into(),
            "--offline".into(),
            "-j2".into(),
            "--manifest-path".into(),
            root()
                .join("native/pure_core/Cargo.toml")
                .display()
                .to_string(),
            "--target-dir".into(),
            target.display().to_string(),
        ];
        let (code, out, err) = gate::execute(&args, &root(), None, None, 300).unwrap();
        assert_eq!(code, 0, "{out}{err}");
        target.join("release").join(lib_filename())
    })
    .clone()
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
struct ElfExport {
    entry_offset: usize,
    value: u64,
    size: u64,
    sec_addr: u64,
    sec_offset: u64,
}

#[cfg(target_os = "linux")]
fn elf_export_entries(data: &[u8]) -> BTreeMap<String, ElfExport> {
    let u16_at = |o: usize| u16::from_le_bytes(data[o..o + 2].try_into().unwrap());
    let u32_at = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(data[o..o + 8].try_into().unwrap());
    assert_eq!(&data[0..4], b"\x7fELF", "expected ELF binary");
    let shoff = u64_at(40) as usize;
    let shentsize = u16_at(58) as usize;
    let shnum = u16_at(60) as usize;
    let mut sections = Vec::with_capacity(shnum);
    for i in 0..shnum {
        let base = shoff + i * shentsize;
        let sh_type = u32_at(base + 4);
        let sh_addr = u64_at(base + 16);
        let sh_offset = u64_at(base + 24);
        let sh_size = u64_at(base + 32);
        let sh_link = u32_at(base + 40) as usize;
        let sh_entsize = u64_at(base + 56) as usize;
        sections.push((sh_type, sh_addr, sh_offset, sh_size, sh_link, sh_entsize));
    }
    let mut out = BTreeMap::new();
    for &(sh_type, _, dynsym_off, dynsym_size, str_idx, entsize) in &sections {
        if sh_type != 11 || entsize == 0 {
            continue;
        }
        let (_, _, str_off, str_size, _, _) = sections[str_idx];
        let strtab = &data[str_off as usize..(str_off + str_size) as usize];
        let mut off = dynsym_off as usize;
        let end = (dynsym_off + dynsym_size) as usize;
        while off + entsize <= end {
            let st_name = u32_at(off) as usize;
            let st_shndx = u16_at(off + 6) as usize;
            let st_value = u64_at(off + 8);
            let st_size = u64_at(off + 16);
            if st_name < strtab.len() && st_shndx > 0 && st_shndx < sections.len() {
                let nul = strtab[st_name..].iter().position(|&b| b == 0).unwrap_or(0);
                if let Ok(name) = std::str::from_utf8(&strtab[st_name..st_name + nul]) {
                    if !name.is_empty() {
                        let (_, sec_addr, sec_offset, _, _, _) = sections[st_shndx];
                        out.insert(
                            name.to_owned(),
                            ElfExport {
                                entry_offset: off,
                                value: st_value,
                                size: st_size,
                                sec_addr,
                                sec_offset,
                            },
                        );
                    }
                }
            }
            off += entsize;
        }
    }
    out
}

fn assert_parser_intact_and_retirement_refused(lib_path: &Path) {
    let root = root();
    let meta = gate::metadata();
    let parser = abi::probe(&root, lib_path, "PURE_CORE_PARSE_PROBE")
        .expect("parser probe must remain intact while retirement export is faulted");
    assert_eq!(parser, meta["PURE_CORE_PARSE_IDENTITY"]);
    let err = abi::probe(&root, lib_path, "PURE_CORE_RETIREMENT_PROBE")
        .expect_err("retirement probe must refuse faulted library");
    assert!(!err.is_empty());
}

#[test]
fn matching_real_library_has_stable_parser_retirement_and_joint_semantics() {
    let root = root();
    let lib = library();
    let meta = gate::metadata();
    let parser = abi::probe(&root, &lib, "PURE_CORE_PARSE_PROBE").unwrap();
    assert_eq!(parser, meta["PURE_CORE_PARSE_IDENTITY"]);
    let retirement = abi::probe(&root, &lib, "PURE_CORE_RETIREMENT_PROBE").unwrap();
    assert_eq!(retirement, meta["PURE_CORE_RETIREMENT_IDENTITY"]);
    assert_eq!(meta["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"], 26);
    assert_eq!(strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"]).len(), 30);
    let joint = abi::probe(&root, &lib, "PURE_CORE_REMOVE_JOIN_PROBE").unwrap();
    assert_eq!(joint["retained_data"], true);
    assert_eq!(joint["refusals_no_write"], true);
}

#[test]
fn stale_round23_and_round24_missing_exports_refused_with_parser_intact() {
    let original = fs::read(library()).unwrap();
    let meta = gate::metadata();
    let retirement_exports: BTreeSet<String> = strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"])
        .into_iter()
        .collect();
    assert_eq!(ROUND23_ADDED_EXPORTS.len(), 13);
    for name in ROUND23_ADDED_EXPORTS.iter().chain(ROUND24_ADDED_EXPORTS) {
        assert!(
            retirement_exports.contains(*name),
            "missing from PURE_CORE_RETIREMENT_EXPORTS: {name}"
        );
    }
    let round24_new: Vec<&str> = ROUND24_ADDED_EXPORTS
        .iter()
        .copied()
        .filter(|name| {
            !matches!(
                *name,
                "narwhal_pure_core_ear_clip_display"
                    | "narwhal_pure_core_control_point_curve_preview"
            )
        })
        .collect();
    assert_eq!(round24_new.len(), 4);

    let mut groups: Vec<Vec<&str>> = Vec::new();
    for name in ROUND23_ADDED_EXPORTS {
        groups.push(vec![*name]);
    }
    groups.push(ROUND23_ADDED_EXPORTS.to_vec());
    for name in ROUND24_ADDED_EXPORTS {
        groups.push(vec![*name]);
    }
    groups.push(round24_new);

    let scratch = Scratch::new();
    #[cfg(target_os = "linux")]
    let entries = elf_export_entries(&original);

    for (idx, missing) in groups.iter().enumerate() {
        let mut data = original.clone();
        for name in missing {
            #[cfg(target_os = "linux")]
            {
                let entry = entries
                    .get(*name)
                    .unwrap_or_else(|| panic!("ELF export missing: {name}"));
                data[entry.entry_offset + 4] &= 0x0f;
            }
            #[cfg(not(target_os = "linux"))]
            {
                let mut needle = name.as_bytes().to_vec();
                needle.push(0);
                let offsets: Vec<usize> = data
                    .windows(needle.len())
                    .enumerate()
                    .filter_map(|(i, w)| (w == needle).then_some(i))
                    .collect();
                assert!(!offsets.is_empty(), "export string anchor missing: {name}");
                for off in offsets {
                    let last = off + name.len() - 1;
                    data[last] = if data[last] == b'_' { b'0' } else { b'_' };
                }
            }
        }
        let ext = if cfg!(target_os = "windows") {
            "dll"
        } else {
            "so"
        };
        let copied = scratch.0.join(format!("stale-{idx}.{ext}"));
        fs::write(&copied, &data).unwrap();
        assert_parser_intact_and_retirement_refused(&copied);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn no_write_round23_and_round24_exports_and_wrong_abi_versions_refused() {
    let original = fs::read(library()).unwrap();
    assert_eq!(u16::from_le_bytes(original[18..20].try_into().unwrap()), 62);
    let entries = elf_export_entries(&original);
    let scratch = Scratch::new();

    let no_write_exports: Vec<String> = [
        "vector_encode_v1",
        "vector_len_v1",
        "vector_copy_v1",
        "vector_validate_v1",
        "dxf_owned_colors",
        "dxf_owned_units",
        "dxf_owned_capacity",
        "dxf_owned_encode",
        "tween_plan_v1",
        "tween_knots_v1",
        "tween_lengths_v1",
    ]
    .into_iter()
    .map(|suffix| format!("narwhal_pure_core_{suffix}"))
    .chain(
        ROUND24_ADDED_EXPORTS
            .iter()
            .copied()
            .filter(|name| !name.ends_with("abi_version"))
            .map(str::to_owned),
    )
    .collect();

    for (idx, symbol) in no_write_exports.iter().enumerate() {
        let mut data = original.clone();
        let entry = entries
            .get(symbol)
            .unwrap_or_else(|| panic!("missing ELF symbol {symbol}"));
        assert!(entry.size >= 3, "{symbol} too small to patch");
        let offset = (entry.sec_offset + entry.value - entry.sec_addr) as usize;
        data[offset..offset + 3].copy_from_slice(b"\x31\xc0\xc3");
        let copied = scratch.0.join(format!("no-write-{idx}.so"));
        fs::write(&copied, &data).unwrap();
        assert_parser_intact_and_retirement_refused(&copied);
    }

    for (idx, (target_sym, redirect_sym)) in [
        (
            "narwhal_pure_core_dxf_owned_abi_version",
            "narwhal_pure_core_abi_version",
        ),
        (
            "narwhal_pure_core_dxf_reader24_abi_version",
            "narwhal_pure_core_dxf_owned_abi_version",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut data = original.clone();
        let dst = entries[target_sym];
        let src = entries[redirect_sym];
        data[dst.entry_offset + 8..dst.entry_offset + 16].copy_from_slice(&src.value.to_le_bytes());
        data[dst.entry_offset + 16..dst.entry_offset + 24].copy_from_slice(&src.size.to_le_bytes());
        let copied = scratch.0.join(format!("abi-redirect-{idx}.so"));
        fs::write(&copied, &data).unwrap();
        assert_parser_intact_and_retirement_refused(&copied);
    }
}

fn check_round20_closure(root: &Path, meta: &Value, public: &Value) -> Result<(), String> {
    let closure = gate::closure(root, &root.join("native/pure_core"), meta, public)?;
    let expected_files: BTreeSet<String> = strings(&meta["RUST_INTEGRATION_FILES"])
        .into_iter()
        .collect();
    if closure.into_iter().collect::<BTreeSet<_>>() != expected_files {
        return Err("RUST_INTEGRATION_FILES closure mismatch".into());
    }
    // Derived from the tree, never pinned: one suite per
    // native/pure_core/tests/*.rs, each listed once.
    let suites = strings(&meta["RUST_INTEGRATION_SUITES"]);
    let unique: BTreeSet<String> = suites.iter().cloned().collect();
    if unique.len() != suites.len() {
        return Err("RUST_INTEGRATION_SUITES lists a suite twice".into());
    }
    let on_disk: BTreeSet<String> = fs::read_dir(root.join("native/pure_core/tests"))
        .map_err(|e| e.to_string())?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "rs").then(|| path.file_stem()?.to_str().map(str::to_owned))?
        })
        .collect();
    if unique != on_disk {
        return Err(format!(
            "RUST_INTEGRATION_SUITES differs from native/pure_core/tests/*.rs: listed-only {:?}, disk-only {:?}",
            unique.difference(&on_disk).collect::<Vec<_>>(),
            on_disk.difference(&unique).collect::<Vec<_>>()
        ));
    }
    for suite in [
        "coords_message_golden",
        "legacy_v1_cases",
        "interpolate32_properties",
        "curve_construction_host_cases",
        "options29_engine",
        "options29_ffi",
        "options29_prompt",
        "options29_prompt_ffi",
        "options29_registration",
        "options_coerce_prompt",
        "preview_compute_truncatedcone",
        "preview_compute_tube",
    ] {
        if !suites.iter().any(|s| s == suite) {
            return Err(format!("missing integration suite: {suite}"));
        }
    }
    let pytests: BTreeSet<String> = strings(&meta["PURE_CORE_PYTESTS"]).into_iter().collect();
    let public_set: BTreeSet<String> = strings(&public["NATIVE_FILES"])
        .into_iter()
        .chain(strings(&public["TEST_FILES"]))
        .collect();
    for host in ROUND20_HOST_SUITES {
        if !pytests.contains(*host) {
            return Err(format!("missing host suite from PURE_CORE_PYTESTS: {host}"));
        }
        if !public_set.contains(*host) {
            return Err(format!("missing host suite from public manifest: {host}"));
        }
        if !root.join(host).is_file() {
            return Err(format!("missing host suite file on disk: {host}"));
        }
    }
    Ok(())
}

#[test]
fn round20_public_closure_retains_host_suites() {
    let root = root();
    let meta = gate::metadata();
    let public = config();
    check_round20_closure(&root, &meta, &public).unwrap();
    for host in ROUND20_HOST_SUITES {
        let mut trimmed = meta.clone();
        trimmed["PURE_CORE_PYTESTS"] = json!(strings(&meta["PURE_CORE_PYTESTS"])
            .into_iter()
            .filter(|p| p != host)
            .collect::<Vec<_>>());
        assert!(
            check_round20_closure(&root, &trimmed, &public).is_err(),
            "host omission survived: {host}"
        );
    }
    let listed = strings(&meta["RUST_INTEGRATION_SUITES"]);
    let mut doubled = meta.clone();
    doubled["RUST_INTEGRATION_SUITES"] = json!(listed
        .iter()
        .cloned()
        .chain(std::iter::once(listed[0].clone()))
        .collect::<Vec<_>>());
    assert!(
        check_round20_closure(&root, &doubled, &public).is_err(),
        "duplicate suite survived"
    );
    let mut dropped = meta.clone();
    dropped["RUST_INTEGRATION_SUITES"] = json!(listed[1..].to_vec());
    assert!(
        check_round20_closure(&root, &dropped, &public).is_err(),
        "unlisted on-disk suite survived"
    );
}

fn check_round22_obj_routes(
    root: &Path,
    meta: &Value,
    narwhal_files: &[String],
) -> Result<(), String> {
    if !root.join("narwhal3d/native_obj.py").is_file() {
        return Err("missing narwhal3d/native_obj.py".into());
    }
    if !narwhal_files.iter().any(|p| p == "narwhal3d/native_obj.py") {
        return Err("narwhal3d/native_obj.py missing from recursive_files".into());
    }
    let pytests: BTreeSet<String> = strings(&meta["PURE_CORE_PYTESTS"]).into_iter().collect();
    for host in [
        "spike/test_catenary.py",
        "spike/test_catenary_owned.py",
        "spike/test_native_obj.py",
    ] {
        if !pytests.contains(host) {
            return Err(format!("missing host from PURE_CORE_PYTESTS: {host}"));
        }
    }
    if meta["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] != 26 {
        return Err("retirement_abi differs".into());
    }
    let exports: BTreeSet<String> = strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"])
        .into_iter()
        .collect();
    for export in [
        "narwhal_pure_core_catenary_plan_v2",
        "narwhal_pure_core_obj_encode_into",
    ] {
        if !exports.contains(export) {
            return Err(format!("missing retirement export: {export}"));
        }
    }
    Ok(())
}

#[test]
fn round22_required_obj_adapter_and_host_routes_are_public() {
    let root = root();
    let meta = gate::metadata();
    let public = config();
    let narwhal_files = recursive_files(&root, "narwhal3d", &public).unwrap();
    check_round22_obj_routes(&root, &meta, &narwhal_files).unwrap();

    for missing in [
        "narwhal_pure_core_catenary_plan_v2",
        "narwhal_pure_core_obj_encode_into",
    ] {
        let mut m = meta.clone();
        m["PURE_CORE_RETIREMENT_EXPORTS"] = json!(strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"])
            .into_iter()
            .filter(|e| e != missing)
            .collect::<Vec<_>>());
        assert!(check_round22_obj_routes(&root, &m, &narwhal_files).is_err());
    }
    let mut wrong_abi = meta.clone();
    wrong_abi["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] = json!(22);
    assert!(check_round22_obj_routes(&root, &wrong_abi, &narwhal_files).is_err());
    assert!(check_round22_obj_routes(&root, &meta, &[]).is_err());
    let mut missing_host = meta.clone();
    missing_host["PURE_CORE_PYTESTS"] = json!(strings(&meta["PURE_CORE_PYTESTS"])
        .into_iter()
        .filter(|f| f != "spike/test_catenary_owned.py")
        .collect::<Vec<_>>());
    assert!(check_round22_obj_routes(&root, &missing_host, &narwhal_files).is_err());
}

#[test]
fn independent_binary_stl_capture_needs_no_public_audit_exception() {
    let root = root();
    let meta = gate::metadata();
    let public = config();
    let path = "native/pure_core/tests/fixtures/stl_prefix_headers.bin";
    let data = fs::read(root.join(path)).unwrap();
    assert_eq!(data.len(), 40960);
    assert_eq!(
        sha(&data),
        "c8ca18b3fb9048eb7a6a116e7aafdb7d36361ceded90aa2abd58de851df00b8a"
    );
    let entries = Entries::from([(path.to_owned(), ("100644".into(), data.clone()))]);
    assert!(audit_entries(&root, &entries, false, &public).is_empty());
    assert!(strings(&meta["RUST_INTEGRATION_FILES"])
        .iter()
        .any(|p| p == path));
    let mut damaged = data;
    damaged[0] ^= 1;
    assert_ne!(
        sha(&damaged),
        "c8ca18b3fb9048eb7a6a116e7aafdb7d36361ceded90aa2abd58de851df00b8a"
    );
}

fn check_round23_closure(
    root: &Path,
    meta: &Value,
    public: &Value,
    narwhal_files: &[String],
) -> Result<(), String> {
    let closure: BTreeSet<String> =
        gate::closure(root, &root.join("native/pure_core"), meta, public)?
            .into_iter()
            .collect();
    let native_files: BTreeSet<String> = strings(&public["NATIVE_FILES"]).into_iter().collect();
    for path in ROUND23_NATIVE_FILES {
        if !closure.contains(*path) || !native_files.contains(*path) {
            return Err(format!("missing ROUND23 native file: {path}"));
        }
    }
    let suites: BTreeSet<String> = strings(&meta["RUST_INTEGRATION_SUITES"])
        .into_iter()
        .collect();
    for suite in [
        "dxf_owned",
        "vector23_golden",
        "tween_golden",
        "obj_legacy_abi",
        "encoder_legacy_abi",
    ] {
        if !suites.contains(suite) {
            return Err(format!("missing ROUND23 suite: {suite}"));
        }
    }
    let pytests: BTreeSet<String> = strings(&meta["PURE_CORE_PYTESTS"]).into_iter().collect();
    let test_files: BTreeSet<String> = strings(&public["TEST_FILES"]).into_iter().collect();
    for host in [
        "spike/test_dxf_writer_owned.py",
        "spike/test_native_admission_owned.py",
    ] {
        if !pytests.contains(host) || !test_files.contains(host) {
            return Err(format!("missing ROUND23 host: {host}"));
        }
    }
    for module in [
        "narwhal3d/native_dxf.py",
        "narwhal3d/native_vector_export.py",
    ] {
        if !narwhal_files.iter().any(|p| p == module) {
            return Err(format!("missing ROUND23 module: {module}"));
        }
    }
    if meta["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] != 26 {
        return Err("retirement_abi differs".into());
    }
    let exports: BTreeSet<String> = strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"])
        .into_iter()
        .collect();
    for name in ROUND23_ADDED_EXPORTS {
        if !exports.contains(*name) {
            return Err(format!("missing ROUND23 export: {name}"));
        }
    }
    Ok(())
}

#[test]
fn round23_sources_headers_data_hosts_and_required_exports_are_public() {
    let root = root();
    let meta = gate::metadata();
    let public = config();
    let narwhal_files = recursive_files(&root, "narwhal3d", &public).unwrap();
    check_round23_closure(&root, &meta, &public, &narwhal_files).unwrap();

    for host in [
        "spike/test_dxf_writer_owned.py",
        "spike/test_native_admission_owned.py",
    ] {
        let mut m = meta.clone();
        m["PURE_CORE_PYTESTS"] = json!(strings(&meta["PURE_CORE_PYTESTS"])
            .into_iter()
            .filter(|p| p != host)
            .collect::<Vec<_>>());
        assert!(check_round23_closure(&root, &m, &public, &narwhal_files).is_err());
    }
    for export in ROUND23_ADDED_EXPORTS {
        let mut m = meta.clone();
        m["PURE_CORE_RETIREMENT_EXPORTS"] = json!(strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"])
            .into_iter()
            .filter(|e| e != export)
            .collect::<Vec<_>>());
        assert!(check_round23_closure(&root, &m, &public, &narwhal_files).is_err());
    }
}

#[test]
fn exact_dxf_capture_audit_preserves_path_hash_and_raw_secret_guards() {
    let root = root();
    let public = config();
    let expected_paths: BTreeSet<String> = ROUND23_NATIVE_FILES
        .iter()
        .filter(|p| p.contains("/dxf_writer23/"))
        .map(|s| (*s).to_owned())
        .collect();
    let frozen_keys: BTreeSet<String> = public["FROZEN_DXF23_FILES"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(frozen_keys, expected_paths);

    for path in &expected_paths {
        let data = fs::read(root.join(path)).unwrap();
        let ok_entries = Entries::from([(path.clone(), ("100644".into(), data.clone()))]);
        assert!(
            audit_entries(&root, &ok_entries, false, &public).is_empty(),
            "{path}"
        );
        let sym_entries = Entries::from([(path.clone(), ("120000".into(), data.clone()))]);
        assert!(
            !audit_entries(&root, &sym_entries, false, &public).is_empty(),
            "symlink survived: {path}"
        );
        let mut changed = data.clone();
        changed[0] ^= 1;
        let bad_entries = Entries::from([(path.clone(), ("100644".into(), changed))]);
        let problems = audit_entries(&root, &bad_entries, false, &public);
        assert!(
            problems
                .iter()
                .any(|e| e.contains("provenance hash mismatch")),
            "{path}: {problems:?}"
        );
        assert_ne!(
            frozen_scan("frozen_dxf23_scan", "unregistered.dxf", &data, &public).unwrap(),
            frozen_scan("frozen_dxf23_scan", path, &data, &public).unwrap()
        );
    }

    let path = "native/pure_core/tests/fixtures/dxf_writer23/units-default.dxf";
    let data = fs::read(root.join(path)).unwrap();
    let unregistered = Entries::from([(
        format!("{path}.unregistered"),
        ("100644".into(), data.clone()),
    )]);
    assert!(!audit_entries(&root, &unregistered, false, &public).is_empty());

    let secret = bytes(&seq(&public["SECRET_MARKERS"])[0]);
    let mut with_secret = data;
    with_secret.extend_from_slice(&secret);
    let mut repinned = public.clone();
    repinned["FROZEN_DXF23_FILES"][path] =
        json!({"$tuple": [with_secret.len(), sha(&with_secret)]});
    let secret_entries = Entries::from([(path.to_owned(), ("100644".into(), with_secret))]);
    let errors = audit_entries(&root, &secret_entries, false, &repinned);
    assert!(
        errors.iter().any(|e| e.contains("possible secret marker")),
        "raw secret survived valid pin: {errors:?}"
    );
}

fn check_round24_closure(
    root: &Path,
    meta: &Value,
    public: &Value,
    narwhal_files: &[String],
) -> Result<(), String> {
    let closure: BTreeSet<String> =
        gate::closure(root, &root.join("native/pure_core"), meta, public)?
            .into_iter()
            .collect();
    let native_files: BTreeSet<String> = strings(&public["NATIVE_FILES"]).into_iter().collect();
    let required_modules: BTreeSet<String> = strings(&meta["RUST_REQUIRED_MODULE_FILES"])
        .into_iter()
        .collect();
    for path in ROUND24_NATIVE_FILES {
        if !closure.contains(*path) || !native_files.contains(*path) {
            return Err(format!("missing ROUND24 native file: {path}"));
        }
    }
    for module in ROUND24_MODULES {
        if !native_files.contains(*module) || !required_modules.contains(*module) {
            return Err(format!("missing ROUND24 required module: {module}"));
        }
    }
    let suites: BTreeSet<String> = strings(&meta["RUST_INTEGRATION_SUITES"])
        .into_iter()
        .collect();
    for suite in ["earclip24_golden", "preview24_golden", "dxf_reader24"] {
        if !suites.contains(suite) {
            return Err(format!("missing ROUND24 suite: {suite}"));
        }
    }
    let pytests: BTreeSet<String> = strings(&meta["PURE_CORE_PYTESTS"]).into_iter().collect();
    let test_files: BTreeSet<String> = strings(&public["TEST_FILES"]).into_iter().collect();
    for host in [
        "spike/test_preview24_boundaries.py",
        "spike/test_dxf_reader24_boundaries.py",
    ] {
        if !pytests.contains(host) || !test_files.contains(host) {
            return Err(format!("missing ROUND24 host: {host}"));
        }
    }
    if !test_files.contains("spike/dxf_reader24_fixtures.py") {
        return Err("missing spike/dxf_reader24_fixtures.py from TEST_FILES".into());
    }
    for module in [
        "narwhal3d/native_preview.py",
        "narwhal3d/native_dxf_reader.py",
        "narwhal3d/dxf_reader.py",
    ] {
        if !narwhal_files.iter().any(|p| p == module) {
            return Err(format!("missing ROUND24 Python module: {module}"));
        }
    }
    let exports: BTreeSet<String> = strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"])
        .into_iter()
        .collect();
    for name in ROUND23_ADDED_EXPORTS.iter().chain(ROUND24_ADDED_EXPORTS) {
        if !exports.contains(*name) {
            return Err(format!("missing retirement export: {name}"));
        }
    }
    if meta["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] != 26 {
        return Err("retirement_abi differs".into());
    }
    if exports.len() != 30 {
        return Err(format!(
            "expected 30 retirement exports, got {}",
            exports.len()
        ));
    }
    Ok(())
}

#[test]
fn round24_header_data_producer_and_host_closure_is_real() {
    let root = root();
    let meta = gate::metadata();
    let public = config();
    let narwhal_files = recursive_files(&root, "narwhal3d", &public).unwrap();
    check_round24_closure(&root, &meta, &public, &narwhal_files).unwrap();

    for missing in ROUND24_ADDED_EXPORTS {
        let mut m = meta.clone();
        m["PURE_CORE_RETIREMENT_EXPORTS"] = json!(strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"])
            .into_iter()
            .filter(|e| e != missing)
            .collect::<Vec<_>>());
        assert!(check_round24_closure(&root, &m, &public, &narwhal_files).is_err());
    }
    for missing in [
        "spike/test_preview24_boundaries.py",
        "spike/test_dxf_reader24_boundaries.py",
    ] {
        let mut m = meta.clone();
        m["PURE_CORE_PYTESTS"] = json!(strings(&meta["PURE_CORE_PYTESTS"])
            .into_iter()
            .filter(|p| p != missing)
            .collect::<Vec<_>>());
        assert!(check_round24_closure(&root, &m, &public, &narwhal_files).is_err());
    }
    let mut no_support = public.clone();
    no_support["TEST_FILES"] = json!(strings(&public["TEST_FILES"])
        .into_iter()
        .filter(|p| p != "spike/dxf_reader24_fixtures.py")
        .collect::<Vec<_>>());
    assert!(check_round24_closure(&root, &meta, &no_support, &narwhal_files).is_err());

    let no_dxf_reader: Vec<String> = narwhal_files
        .iter()
        .filter(|p| p.as_str() != "narwhal3d/dxf_reader.py")
        .cloned()
        .collect();
    assert!(check_round24_closure(&root, &meta, &public, &no_dxf_reader).is_err());

    let mut no_modules = meta.clone();
    no_modules["RUST_REQUIRED_MODULE_FILES"] = json!([]);
    assert!(check_round24_closure(&root, &no_modules, &public, &narwhal_files).is_err());

    let mut wrong_abi = meta.clone();
    wrong_abi["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] = json!(23);
    assert!(check_round24_closure(&root, &wrong_abi, &public, &narwhal_files).is_err());
}

fn check_dxf_legacy_closure(root: &Path, meta: &Value, public: &Value) -> Result<(), String> {
    let paths = [
        "native/pure_core/tests/dxf_legacy_abi.rs",
        "native/pure_core/tests/dxf_legacy_abi.h",
        "native/pure_core/tests/fixtures/dxf_legacy_abi/README.md",
        "native/pure_core/tests/fixtures/dxf_legacy_abi/analytic.dxf",
        "native/pure_core/tests/fixtures/dxf_legacy_abi/analytic.packed",
        "native/pure_core/tests/fixtures/dxf_legacy_abi/empty.packed",
        "native/pure_core/tests/fixtures/dxf_legacy_abi/specification.json",
    ];
    let closure: BTreeSet<String> =
        gate::closure(root, &root.join("native/pure_core"), meta, public)?
            .into_iter()
            .collect();
    let native_files: BTreeSet<String> = strings(&public["NATIVE_FILES"]).into_iter().collect();
    for path in paths {
        if !closure.contains(path) || !native_files.contains(path) {
            return Err(format!("missing dxf_legacy_abi file: {path}"));
        }
    }
    if !strings(&meta["RUST_INTEGRATION_SUITES"])
        .iter()
        .any(|s| s == "dxf_legacy_abi")
    {
        return Err("missing dxf_legacy_abi integration suite".into());
    }
    Ok(())
}

#[test]
fn dxf_legacy_decoder_coverage_is_in_rust_and_public() {
    let root = root();
    let meta = gate::metadata();
    let public = config();
    check_dxf_legacy_closure(&root, &meta, &public).unwrap();
    let mut trimmed = meta.clone();
    trimmed["RUST_INTEGRATION_SUITES"] = json!(strings(&meta["RUST_INTEGRATION_SUITES"])
        .into_iter()
        .filter(|s| s != "dxf_legacy_abi")
        .collect::<Vec<_>>());
    assert!(check_dxf_legacy_closure(&root, &trimmed, &public).is_err());
}

#[test]
fn joint_source_closure_requires_remove_join_cv() {
    let meta = gate::metadata();
    let public = config();
    let name = "native/pure_core/src/remove_join_cv.rs";
    assert!(strings(&meta["RUST_REQUIRED_MODULE_FILES"])
        .iter()
        .any(|p| p == name));
    assert!(strings(&public["NATIVE_FILES"]).iter().any(|p| p == name));
    assert!(strings(&public["REQUIRED"]).iter().any(|p| p == name));
}

#[test]
fn import_fixture_respects_qualified_library_and_root_default() {
    let source = fs::read_to_string(root().join("spike/test_import.py")).unwrap();
    let start = source
        .find("PURE_LIB = ")
        .expect("PURE_LIB assignment missing in spike/test_import.py");
    let snippet = &source[start..start.saturating_add(240).min(source.len())];
    assert!(
        snippet.contains("os.environ.get(\"NARWHAL_PURE_CORE\") or"),
        "PURE_LIB must honor NARWHAL_PURE_CORE override: {snippet}"
    );
    assert!(
        snippet.contains("\"native\", \"pure_core\", \"target\"")
            && snippet.contains("\"x86_64-unknown-linux-gnu\"")
            && snippet.contains("\"release\"")
            && snippet.contains("\"libnarwhal_pure_core.so\""),
        "PURE_LIB default path drifted: {snippet}"
    );
}

#[test]
fn startup_admission_source_guards_and_mutations() {
    let source = fs::read_to_string(root().join("launch/check_native.py")).unwrap();
    gate::verify_startup_admission_source(&source).unwrap();

    // Exact Join omission in check() must fail.
    let anchor = "    check_geometry_consumers()\n";
    assert_eq!(source.matches(anchor).count(), 1);
    assert!(
        gate::verify_startup_admission_source(&source.replacen(anchor, "    pass\n", 1)).is_err()
    );

    // Pure consumer omission or post-print ordering must fail.
    let pure_anchor = "    check_pure_consumers()\n";
    assert_eq!(source.matches(pure_anchor).count(), 1);
    assert!(
        gate::verify_startup_admission_source(&source.replacen(pure_anchor, "    pass\n", 1))
            .is_err()
    );
    let print_anchor =
        "    print('[narwhal3d] required native startup checks passed', flush=True)\n";
    assert_eq!(source.matches(print_anchor).count(), 1);
    for call_anchor in [pure_anchor, anchor] {
        let reordered = source.replacen(call_anchor, "", 1).replacen(
            print_anchor,
            &format!("{print_anchor}{call_anchor}"),
            1,
        );
        assert!(
            gate::verify_startup_admission_source(&reordered).is_err(),
            "post-print ordering survived: {call_anchor}"
        );
    }

    // Developer script imports, check_pure_core, test_join, and dxf_reader.read_dxf must fail.
    for forbidden in [
        "\nfrom scripts import check_pure_core\n",
        "\nfrom spike import helper\n",
        "\n# check_pure_core\n",
        "\ndxf_reader.read_dxf(b'')\n",
    ] {
        let mut mutated = source.clone();
        mutated.push_str(forbidden);
        assert!(
            gate::verify_startup_admission_source(&mutated).is_err(),
            "forbidden startup snippet survived: {forbidden:?}"
        );
    }

    // Removing any ROUND24 or nearest direct runtime consumer must fail.
    for call in [
        "native_tessellate.ear_clip",
        "native_tessellate.signed_area",
        "native_bspline.control_point_curve_polyline",
        "native_preview.rectangle",
        "native_preview.ring",
        "native_dxf_reader.decode_dxf",
        "native_nearest.PackedCurve",
        "native_nearest.search",
        "native_nearest.pack",
    ] {
        assert!(source.contains(call), "missing anchor {call}");
        let mutated = source.replace(call, &call.replacen('.', ".unused_", 1));
        assert!(
            gate::verify_startup_admission_source(&mutated).is_err(),
            "removed runtime consumer survived: {call}"
        );
    }

    // A consumer that survives only as text is not a call: renaming the real call
    // while the original spelling remains in a comment, a string, a docstring or
    // behind another receiver must still fail (the former AST `Call` contract).
    for call in [
        "native_tessellate.ear_clip",
        "native_bspline.control_point_curve_polyline",
        "native_preview.rectangle",
        "native_dxf_reader.decode_dxf",
        "native_nearest.search",
    ] {
        let renamed = source.replace(call, &call.replacen('.', ".unused_", 1));
        for decoy in [
            format!("\n# {call}(\n"),
            format!("\n_DECOY = '{call}('\n"),
            format!("\n_DECOY = \"\"\"\n{call}(\n\"\"\"\n"),
            format!("\n_DECOY = rb'{call}('\n"),
            format!("\nholder.{call}()\n"),
        ] {
            let mut mutated = renamed.clone();
            mutated.push_str(&decoy);
            assert!(
                gate::verify_startup_admission_source(&mutated).is_err(),
                "text-only consumer was admitted: {decoy:?}"
            );
        }
    }

    // Developer imports stay refused however the whitespace is written.
    for forbidden in [
        "\nfrom  scripts import x\n",
        "\nfrom\tspike.helper import y\n",
    ] {
        let mut mutated = source.clone();
        mutated.push_str(forbidden);
        assert!(
            gate::verify_startup_admission_source(&mutated).is_err(),
            "forbidden startup import survived: {forbidden:?}"
        );
    }

    // Formatting is not semantics: a real call written with extra spaces is
    // still the required consumer.
    let spaced = source.replacen(
        "native_preview.rectangle(",
        "native_preview . rectangle (",
        1,
    );
    gate::verify_startup_admission_source(&spaced).unwrap();

    // Removing any exact Join geometry symbol or reintroducing test_join must fail.
    for sym in [
        "join_exact_available",
        "join_breps",
        "from_recipe",
        "is_airtight",
        "face_types",
        "volume",
    ] {
        let mutated = source.replace(sym, "unused_geom_sym");
        assert!(
            gate::verify_startup_admission_source(&mutated).is_err(),
            "removed geometry symbol survived: {sym}"
        );
    }
    let with_test_join = source.replacen(
        "def check_geometry_consumers():\n",
        "def check_geometry_consumers():\n    test_join()\n",
        1,
    );
    assert!(gate::verify_startup_admission_source(&with_test_join).is_err());
}
