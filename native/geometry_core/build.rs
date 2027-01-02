use std::collections::BTreeMap;
use std::env;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const EXPECTED_VERSION: (u32, u32, u32) = (8, 0, 1);
const EXPECTED_COMMIT: &str = "b8f597c677811d1f9f4d8a97f5ae2825c0353a42";
const SOURCE_MARKERS: &[(&str, &str)] = &[
    (
        "adm/cmake/version.cmake",
        "e2c38b918e40bdeedeac86d505471fb92a73461d45242b621304c951a931b63c",
    ),
    (
        "adm/templates/Standard_Version.hxx.in",
        "6a26704341ca9870d91ec0daced4ee5d0049c4bbed1800f7399952c0057c9557",
    ),
    (
        "src/ModelingData/TKBRep/BinTools/BinTools.hxx",
        "ad18702f1a6f241f4665c5c9b7161a5603de5708ea1a8ce04c8a85211bea13ff",
    ),
    (
        "OCCT_LGPL_EXCEPTION.txt",
        "04580a884ea6cea294402649ff7b5cbb167d47462d1340a4ed33e550db10a81b",
    ),
];

const REQUIRED_HEADERS: &[&str] = &[
    "BinTools.hxx",
    "BRepAdaptor_Surface.hxx",
    "BRepCheck_Analyzer.hxx",
    "BRepGProp.hxx",
    "BRepPrimAPI_MakeBox.hxx",
    "BRep_Tool.hxx",
    "GProp_GProps.hxx",
    "GeomAbs_SurfaceType.hxx",
    "Standard_Failure.hxx",
    "Standard_Version.hxx",
    "TopAbs_ShapeEnum.hxx",
    "TopExp.hxx",
    "NCollection_IndexedMap.hxx",
    "TopTools_ShapeMapHasher.hxx",
    "TopoDS.hxx",
];

const REQUIRED_LIBRARIES: &[&str] = &[
    "TKBin",
    "TKFillet",
    "TKOffset",
    "TKDESTEP",
    "TKDEIGES",
    "TKXSBase",
    "TKDE",
    "TKBool",
    "TKHLR",
    "TKMesh",
    "TKBO",
    "TKMesh",
    "TKShHealing",
    "TKGeomAlgo",
    "TKPrim",
    "TKTopAlgo",
    "TKBRep",
    "TKGeomBase",
    "TKG3d",
    "TKG2d",
    "TKMath",
    "TKernel",
];

const SHA256_INITIAL: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];
const SHA256_ROUND: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn required_directory(variable: &str) -> PathBuf {
    let value = env::var_os(variable).unwrap_or_else(|| {
        panic!("{variable} must be set explicitly; implicit OCCT discovery is forbidden")
    });
    let path = fs::canonicalize(&value).unwrap_or_else(|error| {
        panic!(
            "{variable}={} is not usable: {error}",
            Path::new(&value).display()
        )
    });
    assert!(
        path.is_dir(),
        "{variable}={} is not a directory",
        path.display()
    );
    path
}

fn sha256_hex(input: &[u8]) -> String {
    let bit_length = (input.len() as u64).wrapping_mul(8);
    let mut padded = input.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_length.to_be_bytes());

    let mut state = SHA256_INITIAL;
    for chunk in padded.chunks_exact(64) {
        let mut words = [0_u32; 64];
        for (index, bytes) in chunk.chunks_exact(4).enumerate() {
            words[index] = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let sum1 = h
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ ((!e) & g))
                .wrapping_add(SHA256_ROUND[index])
                .wrapping_add(words[index]);
            let sum0 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
                .wrapping_add((a & b) ^ (a & c) ^ (b & c));
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(sum1);
            d = c;
            c = b;
            b = a;
            a = sum0.wrapping_add(sum1);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }

    let mut output = String::with_capacity(64);
    for word in state {
        write!(&mut output, "{word:08x}").expect("writing to String cannot fail");
    }
    output
}

fn read_checked(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

fn normalized_source_marker(bytes: &[u8]) -> Vec<u8> {
    let mut normalized = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            normalized.push(b'\n');
            index += 2;
        } else {
            normalized.push(bytes[index]);
            index += 1;
        }
    }
    normalized
}

fn verify_source_markers(source_dir: &Path) {
    for (relative, expected_hash) in SOURCE_MARKERS {
        let path = source_dir.join(relative);
        let actual_hash = sha256_hex(&normalized_source_marker(&read_checked(&path)));
        assert_eq!(
            &actual_hash,
            expected_hash,
            "OCCT source marker mismatch for {}; expected official V8_0_1 peeled commit {EXPECTED_COMMIT}",
            path.display()
        );
    }
}

fn resolve_head(git_dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let Some(reference) = head.strip_prefix("ref: ") else {
        return Some(head.to_owned());
    };
    if let Ok(value) = fs::read_to_string(git_dir.join(reference)) {
        return Some(value.trim().to_owned());
    }
    let packed = fs::read_to_string(git_dir.join("packed-refs")).ok()?;
    packed.lines().find_map(|line| {
        let (hash, name) = line.split_once(' ')?;
        (name == reference).then(|| hash.to_owned())
    })
}

fn verify_optional_checkout_identity(source_dir: &Path) {
    let git_path = source_dir.join(".git");
    if !git_path.is_dir() {
        return;
    }
    if let Some(head) = resolve_head(&git_path) {
        assert_eq!(
            head, EXPECTED_COMMIT,
            "OCCT checkout HEAD is not official V8_0_1 peeled commit {EXPECTED_COMMIT}"
        );
    }
}

fn cmake_version_value(contents: &str, key: &str) -> Option<u32> {
    for line in contents.lines() {
        let tokens = line
            .split(|character: char| {
                character.is_whitespace() || character == '(' || character == ')'
            })
            .filter(|token| !token.is_empty())
            .collect::<Vec<_>>();
        if tokens.len() == 3 && tokens[0] == "set" && tokens[1] == key {
            return tokens[2].parse().ok();
        }
    }
    None
}

fn generate_version_header(source_dir: &Path, include_dir: &Path) {
    let version_path = source_dir.join("adm/cmake/version.cmake");
    let version_text = fs::read_to_string(&version_path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", version_path.display()));
    let actual = (
        cmake_version_value(&version_text, "OCC_VERSION_MAJOR"),
        cmake_version_value(&version_text, "OCC_VERSION_MINOR"),
        cmake_version_value(&version_text, "OCC_VERSION_MAINTENANCE"),
    );
    assert_eq!(
        actual,
        (
            Some(EXPECTED_VERSION.0),
            Some(EXPECTED_VERSION.1),
            Some(EXPECTED_VERSION.2)
        ),
        "official OCCT version source must say 8.0.1"
    );

    let template_path = source_dir.join("adm/templates/Standard_Version.hxx.in");
    let mut generated = fs::read_to_string(&template_path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", template_path.display()));
    for (placeholder, value) in [
        ("@OCCT_VERSION_DATE@", "official V8_0_1"),
        ("@OCC_VERSION_MAJOR@", "8"),
        ("@OCC_VERSION_MINOR@", "0"),
        ("@OCC_VERSION_MAINTENANCE@", "1"),
        (
            "@SET_OCC_VERSION_DEVELOPMENT@",
            "// Official release: OCC_VERSION_DEVELOPMENT is intentionally undefined.",
        ),
    ] {
        generated = generated.replace(placeholder, value);
    }
    assert!(
        !generated.contains('@')
            && generated.contains("#define OCC_VERSION_MAJOR 8")
            && generated.contains("#define OCC_VERSION_MINOR 0")
            && generated.contains("#define OCC_VERSION_MAINTENANCE 1")
            && generated.contains("#define OCC_VERSION_COMPLETE \"8.0.1\""),
        "generated Standard_Version.hxx does not identify OCCT 8.0.1"
    );
    fs::write(include_dir.join("Standard_Version.hxx"), generated)
        .expect("cannot write generated Standard_Version.hxx");
}

fn collect_headers(directory: &Path, output: &mut Vec<PathBuf>) {
    let mut entries = fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("cannot traverse {}: {error}", directory.display()))
        .map(|entry| entry.expect("cannot read OCCT source directory entry"))
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .unwrap_or_else(|error| panic!("cannot inspect {}: {error}", path.display()));
        if file_type.is_dir() {
            collect_headers(&path, output);
        } else if file_type.is_file()
            && matches!(
                path.extension().and_then(OsStr::to_str),
                Some("hxx" | "lxx" | "gxx")
            )
        {
            output.push(path);
        }
    }
}

fn install_header(source: &Path, destination: &Path) {
    #[cfg(unix)]
    {
        if std::os::unix::fs::symlink(source, destination).is_ok() {
            return;
        }
    }
    fs::copy(source, destination).unwrap_or_else(|error| {
        panic!(
            "cannot copy OCCT header {} to {}: {error}",
            source.display(),
            destination.display()
        )
    });
}

fn flatten_headers(source_dir: &Path, out_dir: &Path) -> PathBuf {
    let source_tree = source_dir.join("src");
    assert!(
        source_tree.is_dir(),
        "OCCT source root has no src directory"
    );
    let include_dir = out_dir.join("occt-include");
    if include_dir.exists() {
        fs::remove_dir_all(&include_dir).expect("cannot replace flattened OCCT include directory");
    }
    fs::create_dir(&include_dir).expect("cannot create flattened OCCT include directory");

    let mut discovered = Vec::new();
    collect_headers(&source_tree, &mut discovered);
    assert!(
        !discovered.is_empty(),
        "OCCT source tree contains no headers"
    );
    let mut by_basename = BTreeMap::<String, PathBuf>::new();
    for source in discovered {
        let basename = source
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or_else(|| panic!("non-UTF-8 OCCT header basename: {}", source.display()))
            .to_owned();
        if let Some(previous) = by_basename.get(&basename) {
            assert!(
                read_checked(previous) == read_checked(&source),
                "OCCT flattening collision: {} and {} have basename {basename} but different contents",
                previous.display(),
                source.display()
            );
            continue;
        }
        by_basename.insert(basename, source);
    }
    assert!(
        !by_basename.contains_key("Standard_Version.hxx"),
        "source unexpectedly contains generated Standard_Version.hxx"
    );
    for (basename, source) in by_basename {
        install_header(&source, &include_dir.join(basename));
    }
    generate_version_header(source_dir, &include_dir);
    include_dir
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Naming {
    Gnu,
    Msvc,
    /// Mach-O: only the unversioned `lib<name>.dylib` link name, so the versioned
    /// copies (`lib<name>.8.0.dylib`, ...) next to it are not ambiguous.
    Dylib,
}

fn is_shared_library_name(name: &str, stable_name: &str, naming: Naming) -> bool {
    if naming == Naming::Dylib {
        return name == format!("lib{stable_name}.dylib");
    }
    if naming == Naming::Msvc {
        let prefix = format!("{stable_name}-");
        return name.starts_with(&prefix) && name.to_ascii_lowercase().ends_with(".dll");
    }
    let prefix = format!("lib{stable_name}-");
    let plain_prefix = format!("lib{stable_name}.so");
    (name.starts_with(&prefix) && name.contains(".so")) || name.starts_with(&plain_prefix)
}

fn discover_shared_library(directory: &Path, stable_name: &str, naming: Naming) -> PathBuf {
    let mut matches = fs::read_dir(directory)
        .unwrap_or_else(|error| {
            panic!(
                "cannot read OCCT library directory {}: {error}",
                directory.display()
            )
        })
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| {
            let Some(name) = path.file_name().and_then(OsStr::to_str) else {
                return false;
            };
            is_shared_library_name(name, stable_name, naming)
        })
        .collect::<Vec<_>>();
    matches.sort();
    match matches.as_slice() {
        [only] => only.clone(),
        [] => panic!(
            "missing OCCT shared library {stable_name}: expected exactly one {} in {}",
            if naming == Naming::Msvc {
                format!("{stable_name}-*.dll")
            } else if naming == Naming::Dylib {
                format!("lib{stable_name}.dylib")
            } else {
                format!("lib{stable_name}-*.so* or lib{stable_name}.so*")
            },
            directory.display()
        ),
        many => panic!(
            "ambiguous OCCT shared library {stable_name} in {}: {}",
            directory.display(),
            many.iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn run(command: &mut Command, description: &str) {
    let status = command
        .status()
        .unwrap_or_else(|error| panic!("failed to invoke {description}: {error}"));
    assert!(status.success(), "{description} failed with {status}");
}

/// A cross build can compile and link the header consumers but cannot execute them.
fn consumers_runnable(host: Option<&str>, target: Option<&str>) -> bool {
    host.is_some() && host == target
}

fn run_header_smoke_gnu(out_dir: &Path) {
    const CONSUMER: &str = r#"#include <narwhal_geometry_core.h>
int main(void) {
#ifdef __cplusplus
  NarwhalBrepInspectionV1 inspection{};
  NarwhalLocalMoveCertificateV3 certificate{};
  NarwhalEditSessionHandle handle{};
  NarwhalJoinReportV1 join_report{};
  unsigned char buffer[8]{};
#else
  NarwhalBrepInspectionV1 inspection = {0};
  NarwhalLocalMoveCertificateV3 certificate = {0};
  NarwhalEditSessionHandle handle = 0;
  NarwhalJoinReportV1 join_report = {0};
  unsigned char buffer[8] = {0};
#endif
  (void)narwhal_geometry_core_cap_exact_v1(buffer, sizeof(buffer), 1e-6, buffer, sizeof(buffer));
  (void)narwhal_geometry_core_verify_cap_v1(buffer, sizeof(buffer), buffer, sizeof(buffer), buffer, sizeof(buffer), 1e-6);
  const uint32_t abi = narwhal_geometry_core_abi_version();
  const uint64_t caps = narwhal_geometry_core_capabilities();
  (void)narwhal_geometry_core_make_box_brep(1.0, 2.0, 3.0, buffer, sizeof(buffer));
  (void)narwhal_geometry_core_inspect_brep(buffer, sizeof(buffer), &inspection);
  (void)narwhal_geometry_core_move_component_brep(
      buffer, sizeof(buffer), NARWHAL_GEOMETRY_COMPONENT_FACE, 1,
      1.0, 0.0, 0.0, buffer, sizeof(buffer), &certificate);
  (void)narwhal_geometry_core_edit_session_import(buffer, sizeof(buffer), &handle);
  (void)narwhal_geometry_core_edit_session_move_mode(
      handle, NARWHAL_GEOMETRY_VALIDATION_LIVE,
      NARWHAL_GEOMETRY_COMPONENT_FACE, 1, 1.0, 0.0, 0.0,
      buffer, sizeof(buffer), &certificate);
  (void)narwhal_geometry_core_edit_session_move(
      handle, NARWHAL_GEOMETRY_COMPONENT_FACE, 1, 1.0, 0.0, 0.0,
      buffer, sizeof(buffer), &certificate);
  (void)narwhal_geometry_core_edit_session_release(handle);
  (void)narwhal_geometry_core_join_exact_v1(buffer, sizeof(buffer), 0.02, buffer, sizeof(buffer));
  (void)narwhal_geometry_core_join_mapped_v1(buffer, sizeof(buffer), 0.02, buffer, sizeof(buffer), &join_report);
  (void)narwhal_geometry_core_verify_join_v1(buffer, sizeof(buffer), buffer, sizeof(buffer), 0.02);
  if (sizeof(join_report) != 3096 || offsetof(NarwhalJoinReportV1, closed) != 2072
      || NARWHAL_GEOMETRY_CAP_JOIN_EXACT != (UINT64_C(1) << 9)
      || NARWHAL_GEOMETRY_CAP_CAP_EXACT != (UINT64_C(1) << 10)) return 2;
  return (abi == NARWHAL_GEOMETRY_CORE_ABI_VERSION && caps != 0) ? 0 : 1;
}
"#;
    const PROVIDER: &str = r#"#include <narwhal_geometry_core.h>
uint32_t narwhal_geometry_core_abi_version(void) { return NARWHAL_GEOMETRY_CORE_ABI_VERSION; }
uint64_t narwhal_geometry_core_capabilities(void) { return NARWHAL_GEOMETRY_CAP_TOPOLOGY_LOCAL_MOVE | NARWHAL_GEOMETRY_CAP_JOIN_EXACT | NARWHAL_GEOMETRY_CAP_CAP_EXACT; }
int64_t narwhal_geometry_core_make_box_brep(double a, double b, double c, uint8_t *o, size_t n) {
  (void)a; (void)b; (void)c; (void)o; (void)n; return NARWHAL_GEOMETRY_ERROR_BUFFER_TOO_SMALL;
}
int32_t narwhal_geometry_core_inspect_brep(const uint8_t *i, size_t n, NarwhalBrepInspectionV1 *o) {
  (void)i; (void)n; (void)o; return NARWHAL_GEOMETRY_ERROR_MALFORMED_BREP;
}
int64_t narwhal_geometry_core_move_component_brep(
    const uint8_t *i, size_t n, uint32_t k, uint64_t x, double dx, double dy, double dz,
    uint8_t *o, size_t c, NarwhalLocalMoveCertificateV3 *q) {
  (void)i; (void)n; (void)k; (void)x; (void)dx; (void)dy; (void)dz; (void)o; (void)c; (void)q;
  return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
int32_t narwhal_geometry_core_edit_session_import(
    const uint8_t *i, size_t n, NarwhalEditSessionHandle *h) {
  (void)i; (void)n; *h = UINT64_C(0x100000001); return NARWHAL_GEOMETRY_OK;
}
int64_t narwhal_geometry_core_edit_session_move_mode(
    NarwhalEditSessionHandle h, uint32_t m, uint32_t k, uint64_t x,
    double dx, double dy, double dz, uint8_t *o, size_t c,
    NarwhalLocalMoveCertificateV3 *q) {
  (void)h; (void)m; (void)k; (void)x; (void)dx; (void)dy; (void)dz; (void)o; (void)c; (void)q;
  return NARWHAL_GEOMETRY_ERROR_BUFFER_TOO_SMALL;
}
int64_t narwhal_geometry_core_edit_session_move(
    NarwhalEditSessionHandle h, uint32_t k, uint64_t x,
    double dx, double dy, double dz, uint8_t *o, size_t c,
    NarwhalLocalMoveCertificateV3 *q) {
  return narwhal_geometry_core_edit_session_move_mode(
      h, NARWHAL_GEOMETRY_VALIDATION_COMMIT, k, x, dx, dy, dz, o, c, q);
}
int32_t narwhal_geometry_core_edit_session_release(NarwhalEditSessionHandle h) {
  (void)h; return NARWHAL_GEOMETRY_OK;
}
int64_t narwhal_geometry_core_cap_exact_v1(const uint8_t *i, size_t n, double t, uint8_t *o, size_t c) {
  (void)i; (void)n; (void)t; (void)o; (void)c; return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
int32_t narwhal_geometry_core_verify_cap_v1(const uint8_t *i, size_t n, const uint8_t *s, size_t m, const uint8_t *o, size_t c, double t) {
  (void)i; (void)n; (void)s; (void)m; (void)o; (void)c; (void)t; return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
int64_t narwhal_geometry_core_join_exact_v1(const uint8_t *i, size_t n, double t, uint8_t *o, size_t c) {
  (void)i; (void)n; (void)t; (void)o; (void)c; return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
int64_t narwhal_geometry_core_join_mapped_v1(const uint8_t *i, size_t n, double t, uint8_t *o, size_t c, NarwhalJoinReportV1 *r) {
  (void)r; return narwhal_geometry_core_join_exact_v1(i, n, t, o, c);
}
int32_t narwhal_geometry_core_verify_join_v1(const uint8_t *i, size_t n, const uint8_t *o, size_t c, double t) {
  (void)i; (void)n; (void)o; (void)c; (void)t; return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
"#;
    let include_dir = fs::canonicalize("include").expect("cannot locate public include directory");
    let consumer_c = out_dir.join("header_smoke.c");
    let consumer_cpp = out_dir.join("header_smoke.cpp");
    let provider_c = out_dir.join("header_smoke_provider.c");
    fs::write(&consumer_c, CONSUMER).expect("cannot write C header smoke consumer");
    fs::write(&consumer_cpp, CONSUMER).expect("cannot write C++ header smoke consumer");
    fs::write(&provider_c, PROVIDER).expect("cannot write header smoke provider");

    let cc = env::var_os("CC").unwrap_or_else(|| "cc".into());
    let cxx = env::var_os("CXX").unwrap_or_else(|| "c++".into());
    let ar = env::var_os("AR").unwrap_or_else(|| "ar".into());
    let provider_object = out_dir.join("header_smoke_provider.o");
    run(
        Command::new(&cc)
            .arg("-std=c11")
            .arg("-Wall")
            .arg("-Wextra")
            .arg("-Werror")
            .arg("-fPIC")
            .arg("-I")
            .arg(&include_dir)
            .arg("-c")
            .arg(&provider_c)
            .arg("-o")
            .arg(&provider_object),
        "C public-header smoke provider compile",
    );
    let static_provider = out_dir.join("libnarwhal_header_smoke.a");
    run(
        Command::new(&ar)
            .arg("crs")
            .arg(&static_provider)
            .arg(&provider_object),
        "public-header smoke static archive",
    );
    let shared_provider = out_dir.join("libnarwhal_header_smoke_shared.so");
    let mut shared_command = Command::new(&cc);
    shared_command.arg("-shared");
    run(
        shared_command
            .arg(&provider_object)
            .arg("-o")
            .arg(&shared_provider),
        "public-header smoke shared library",
    );

    let host = env::var("HOST").ok();
    let target = env::var("TARGET").ok();
    let runnable = consumers_runnable(host.as_deref(), target.as_deref());
    if !runnable {
        println!("cargo:warning=cross build: public-header consumers are linked but not executed");
    }
    for (language, compiler, source) in [("c", &cc, &consumer_c), ("cpp", &cxx, &consumer_cpp)] {
        let standard = if language == "c" {
            "-std=c11"
        } else {
            "-std=c++17"
        };
        let static_executable = out_dir.join(format!("header_smoke_{language}_static"));
        run(
            Command::new(compiler)
                .arg(standard)
                .arg("-Wall")
                .arg("-Wextra")
                .arg("-Werror")
                .arg("-I")
                .arg(&include_dir)
                .arg(source)
                .arg(&static_provider)
                .arg("-o")
                .arg(&static_executable),
            "public-header static consumer link",
        );
        if runnable {
            run(
                &mut Command::new(&static_executable),
                "public-header static consumer run",
            );
        }

        let shared_executable = out_dir.join(format!("header_smoke_{language}_shared"));
        run(
            Command::new(compiler)
                .arg(standard)
                .arg("-Wall")
                .arg("-Wextra")
                .arg("-Werror")
                .arg("-I")
                .arg(&include_dir)
                .arg(source)
                .arg(&shared_provider)
                .arg(format!("-Wl,-rpath,{}", out_dir.display()))
                .arg("-o")
                .arg(&shared_executable),
            "public-header shared consumer link",
        );
        if runnable {
            run(
                &mut Command::new(&shared_executable),
                "public-header shared consumer run",
            );
        }
    }
}

fn parse_dumpbin_exports(output: &str) -> Vec<String> {
    let mut exports = Vec::new();
    let mut in_table = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("ordinal") && trimmed.contains("hint") && trimmed.contains("name") {
            in_table = true;
            continue;
        }
        if !in_table {
            continue;
        }
        let fields = trimmed.split_whitespace().collect::<Vec<_>>();
        if fields.len() < 4
            || !fields[0].bytes().all(|byte| byte.is_ascii_digit())
            || !fields[1].bytes().all(|byte| byte.is_ascii_hexdigit())
            || !fields[2].bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            continue;
        }
        let name = fields[3];
        if name != "[NONAME]" && name.is_ascii() && !name.contains(char::is_whitespace) {
            exports.push(name.to_owned());
        }
    }
    exports.sort();
    exports.dedup();
    exports
}

fn command_output(command: &mut Command, description: &str) -> String {
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("failed to invoke {description}: {error}"));
    assert!(
        output.status.success(),
        "{description} failed with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap_or_else(|error| panic!("{description} emitted non-UTF-8 output: {error}"))
}

fn msvc_import_library(dll: &Path, stable_name: &str, out_dir: &Path) -> PathBuf {
    let dumpbin = env::var_os("DUMPBIN").unwrap_or_else(|| "dumpbin.exe".into());
    let output = command_output(
        Command::new(dumpbin)
            .arg("/nologo")
            .arg("/exports")
            .arg(dll),
        "MSVC dumpbin export inspection",
    );
    let exports = parse_dumpbin_exports(&output);
    assert!(
        !exports.is_empty(),
        "OCCT DLL {} exposes no named exports",
        dll.display()
    );
    let dll_name = dll
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_else(|| panic!("non-UTF-8 OCCT DLL basename: {}", dll.display()));
    let def = out_dir.join(format!("{stable_name}.def"));
    let mut contents = format!("LIBRARY \"{dll_name}\"\r\nEXPORTS\r\n");
    for symbol in exports {
        writeln!(&mut contents, "    {symbol}").expect("writing import definition cannot fail");
    }
    fs::write(&def, contents).expect("cannot write deterministic OCCT import definition");
    let library = out_dir.join(format!("{stable_name}.lib"));
    let librarian = env::var_os("NARWHAL_MSVC_LIB").unwrap_or_else(|| "lib.exe".into());
    run(
        Command::new(librarian)
            .arg("/nologo")
            .arg("/BREPRO")
            .arg("/MACHINE:X64")
            .arg(format!("/DEF:{}", def.display()))
            .arg(format!("/OUT:{}", library.display())),
        "deterministic MSVC OCCT import-library generation",
    );
    library
}

fn run_header_smoke_msvc(out_dir: &Path) {
    const CONSUMER: &str = r#"#include <narwhal_geometry_core.h>
int main(void) {
#ifdef __cplusplus
  NarwhalBrepInspectionV1 inspection{};
  NarwhalLocalMoveCertificateV3 certificate{};
  NarwhalEditSessionHandle handle{};
  NarwhalJoinReportV1 join_report{};
  unsigned char buffer[8]{};
#else
  NarwhalBrepInspectionV1 inspection = {0};
  NarwhalLocalMoveCertificateV3 certificate = {0};
  NarwhalEditSessionHandle handle = 0;
  NarwhalJoinReportV1 join_report = {0};
  unsigned char buffer[8] = {0};
#endif
  (void)narwhal_geometry_core_cap_exact_v1(buffer, sizeof(buffer), 1e-6, buffer, sizeof(buffer));
  (void)narwhal_geometry_core_verify_cap_v1(buffer, sizeof(buffer), buffer, sizeof(buffer), buffer, sizeof(buffer), 1e-6);
  const uint32_t abi = narwhal_geometry_core_abi_version();
  const uint64_t caps = narwhal_geometry_core_capabilities();
  (void)narwhal_geometry_core_make_box_brep(1.0, 2.0, 3.0, buffer, sizeof(buffer));
  (void)narwhal_geometry_core_inspect_brep(buffer, sizeof(buffer), &inspection);
  (void)narwhal_geometry_core_move_component_brep(buffer, sizeof(buffer),
      NARWHAL_GEOMETRY_COMPONENT_FACE, 1, 1.0, 0.0, 0.0,
      buffer, sizeof(buffer), &certificate);
  (void)narwhal_geometry_core_edit_session_import(buffer, sizeof(buffer), &handle);
  (void)narwhal_geometry_core_edit_session_move_mode(handle,
      NARWHAL_GEOMETRY_VALIDATION_LIVE, NARWHAL_GEOMETRY_COMPONENT_FACE, 1,
      1.0, 0.0, 0.0, buffer, sizeof(buffer), &certificate);
  (void)narwhal_geometry_core_edit_session_move(handle,
      NARWHAL_GEOMETRY_COMPONENT_FACE, 1, 1.0, 0.0, 0.0,
      buffer, sizeof(buffer), &certificate);
  (void)narwhal_geometry_core_edit_session_release(handle);
  (void)narwhal_geometry_core_join_exact_v1(buffer, sizeof(buffer), 0.02, buffer, sizeof(buffer));
  (void)narwhal_geometry_core_join_mapped_v1(buffer, sizeof(buffer), 0.02, buffer, sizeof(buffer), &join_report);
  (void)narwhal_geometry_core_verify_join_v1(buffer, sizeof(buffer), buffer, sizeof(buffer), 0.02);
#ifdef __cplusplus
  static_assert(sizeof(join_report) == 3096, "join report size");
  static_assert(offsetof(NarwhalJoinReportV1, closed) == 2072, "join closed offset");
  static_assert(NARWHAL_GEOMETRY_CAP_JOIN_EXACT == (UINT64_C(1) << 9), "join capability");
  static_assert(NARWHAL_GEOMETRY_CAP_CAP_EXACT == (UINT64_C(1) << 10), "cap capability");
#else
  _Static_assert(sizeof(join_report) == 3096, "join report size");
  _Static_assert(offsetof(NarwhalJoinReportV1, closed) == 2072, "join closed offset");
  _Static_assert(NARWHAL_GEOMETRY_CAP_JOIN_EXACT == (UINT64_C(1) << 9), "join capability");
  _Static_assert(NARWHAL_GEOMETRY_CAP_CAP_EXACT == (UINT64_C(1) << 10), "cap capability");
#endif
  return (abi == NARWHAL_GEOMETRY_CORE_ABI_VERSION && caps != 0) ? 0 : 1;
}
"#;
    const PROVIDER: &str = r#"#include <narwhal_geometry_core.h>
uint32_t narwhal_geometry_core_abi_version(void) { return NARWHAL_GEOMETRY_CORE_ABI_VERSION; }
uint64_t narwhal_geometry_core_capabilities(void) { return NARWHAL_GEOMETRY_CAP_TOPOLOGY_LOCAL_MOVE | NARWHAL_GEOMETRY_CAP_JOIN_EXACT | NARWHAL_GEOMETRY_CAP_CAP_EXACT; }
int64_t narwhal_geometry_core_make_box_brep(double a, double b, double c, uint8_t *o, size_t n) {
  (void)a; (void)b; (void)c; (void)o; (void)n; return NARWHAL_GEOMETRY_ERROR_BUFFER_TOO_SMALL;
}
int32_t narwhal_geometry_core_inspect_brep(const uint8_t *i, size_t n, NarwhalBrepInspectionV1 *o) {
  (void)i; (void)n; (void)o; return NARWHAL_GEOMETRY_ERROR_MALFORMED_BREP;
}
int64_t narwhal_geometry_core_move_component_brep(const uint8_t *i, size_t n, uint32_t k,
    uint64_t x, double dx, double dy, double dz, uint8_t *o, size_t c,
    NarwhalLocalMoveCertificateV3 *q) {
  (void)i; (void)n; (void)k; (void)x; (void)dx; (void)dy; (void)dz; (void)o; (void)c; (void)q;
  return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
int32_t narwhal_geometry_core_edit_session_import(const uint8_t *i, size_t n,
    NarwhalEditSessionHandle *h) {
  (void)i; (void)n; *h = UINT64_C(0x100000001); return NARWHAL_GEOMETRY_OK;
}
int64_t narwhal_geometry_core_edit_session_move_mode(NarwhalEditSessionHandle h, uint32_t m,
    uint32_t k, uint64_t x, double dx, double dy, double dz, uint8_t *o, size_t c,
    NarwhalLocalMoveCertificateV3 *q) {
  (void)h; (void)m; (void)k; (void)x; (void)dx; (void)dy; (void)dz; (void)o; (void)c; (void)q;
  return NARWHAL_GEOMETRY_ERROR_BUFFER_TOO_SMALL;
}
int64_t narwhal_geometry_core_edit_session_move(NarwhalEditSessionHandle h, uint32_t k,
    uint64_t x, double dx, double dy, double dz, uint8_t *o, size_t c,
    NarwhalLocalMoveCertificateV3 *q) {
  return narwhal_geometry_core_edit_session_move_mode(h, NARWHAL_GEOMETRY_VALIDATION_COMMIT,
      k, x, dx, dy, dz, o, c, q);
}
int32_t narwhal_geometry_core_edit_session_release(NarwhalEditSessionHandle h) {
  (void)h; return NARWHAL_GEOMETRY_OK;
}
int64_t narwhal_geometry_core_cap_exact_v1(const uint8_t *i, size_t n, double t, uint8_t *o, size_t c) {
  (void)i; (void)n; (void)t; (void)o; (void)c; return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
int32_t narwhal_geometry_core_verify_cap_v1(const uint8_t *i, size_t n, const uint8_t *s, size_t m, const uint8_t *o, size_t c, double t) {
  (void)i; (void)n; (void)s; (void)m; (void)o; (void)c; (void)t; return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
int64_t narwhal_geometry_core_join_exact_v1(const uint8_t *i, size_t n, double t, uint8_t *o, size_t c) {
  (void)i; (void)n; (void)t; (void)o; (void)c; return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
int64_t narwhal_geometry_core_join_mapped_v1(const uint8_t *i, size_t n, double t, uint8_t *o, size_t c, NarwhalJoinReportV1 *r) {
  (void)r; return narwhal_geometry_core_join_exact_v1(i, n, t, o, c);
}
int32_t narwhal_geometry_core_verify_join_v1(const uint8_t *i, size_t n, const uint8_t *o, size_t c, double t) {
  (void)i; (void)n; (void)o; (void)c; (void)t; return NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED;
}
"#;
    // `canonicalize` adds a `\\?\` prefix on Windows. `cl.exe /I` does not
    // consistently accept that extended form, and Cargo already runs this
    // build script from the crate root.
    let include_dir = env::current_dir()
        .expect("cannot locate geometry-core crate directory")
        .join("include");
    assert!(
        include_dir.is_dir(),
        "cannot locate public include directory"
    );
    let consumer_c = out_dir.join("header_smoke.c");
    let consumer_cpp = out_dir.join("header_smoke.cpp");
    let provider_c = out_dir.join("header_smoke_provider.c");
    fs::write(&consumer_c, CONSUMER).expect("cannot write C header smoke consumer");
    fs::write(&consumer_cpp, CONSUMER).expect("cannot write C++ header smoke consumer");
    fs::write(&provider_c, PROVIDER).expect("cannot write header smoke provider");
    let compiler = env::var_os("CC").unwrap_or_else(|| "cl.exe".into());
    let cxx = env::var_os("CXX").unwrap_or_else(|| "cl.exe".into());
    let librarian = env::var_os("NARWHAL_MSVC_LIB").unwrap_or_else(|| "lib.exe".into());
    let provider_object = out_dir.join("header_smoke_provider.obj");
    run(
        Command::new(&compiler)
            .arg("/nologo")
            .arg("/std:c11")
            .arg("/W4")
            .arg("/WX")
            .arg("/MD")
            .arg(format!("/I{}", include_dir.display()))
            .arg("/c")
            .arg(&provider_c)
            .arg(format!("/Fo{}", provider_object.display())),
        "MSVC C public-header provider compile",
    );
    let static_provider = out_dir.join("narwhal_header_smoke.lib");
    run(
        Command::new(&librarian)
            .arg("/nologo")
            .arg("/BREPRO")
            .arg(format!("/OUT:{}", static_provider.display()))
            .arg(&provider_object),
        "MSVC public-header static archive",
    );
    let shared_provider = out_dir.join("narwhal_header_smoke_shared.dll");
    let shared_import = out_dir.join("narwhal_header_smoke_shared.lib");
    let mut shared = Command::new(&compiler);
    shared
        .arg("/nologo")
        .arg("/std:c11")
        .arg("/W4")
        .arg("/WX")
        .arg("/MD")
        .arg("/LD")
        .arg(format!("/I{}", include_dir.display()))
        .arg(&provider_c)
        .arg(format!("/Fe{}", shared_provider.display()))
        .arg("/link")
        .arg("/BREPRO")
        .arg(format!("/IMPLIB:{}", shared_import.display()));
    for symbol in [
        "narwhal_geometry_core_abi_version",
        "narwhal_geometry_core_capabilities",
        "narwhal_geometry_core_make_box_brep",
        "narwhal_geometry_core_inspect_brep",
        "narwhal_geometry_core_move_component_brep",
        "narwhal_geometry_core_edit_session_import",
        "narwhal_geometry_core_edit_session_move_mode",
        "narwhal_geometry_core_edit_session_move",
        "narwhal_geometry_core_edit_session_release",
        "narwhal_geometry_core_cap_exact_v1",
        "narwhal_geometry_core_verify_cap_v1",
        "narwhal_geometry_core_join_exact_v1",
        "narwhal_geometry_core_join_mapped_v1",
        "narwhal_geometry_core_verify_join_v1",
    ] {
        shared.arg(format!("/EXPORT:{symbol}"));
    }
    run(&mut shared, "MSVC public-header shared provider link");
    for (language, compiler, source) in
        [("c", &compiler, &consumer_c), ("cpp", &cxx, &consumer_cpp)]
    {
        let standard = if language == "c" {
            "/std:c11"
        } else {
            "/std:c++17"
        };
        for (kind, provider) in [("static", &static_provider), ("shared", &shared_import)] {
            let executable = out_dir.join(format!("header_smoke_{language}_{kind}.exe"));
            run(
                Command::new(compiler)
                    .arg("/nologo")
                    .arg(standard)
                    .arg("/W4")
                    .arg("/WX")
                    .arg("/MD")
                    .arg(format!("/I{}", include_dir.display()))
                    .arg(source)
                    .arg(provider)
                    .arg(format!("/Fe{}", executable.display()))
                    .arg("/link")
                    .arg("/BREPRO"),
                "MSVC public-header consumer link",
            );
            run(
                &mut Command::new(&executable),
                "MSVC public-header consumer run",
            );
        }
    }
}

/// Set to `1` to type-check the Rust side without building OCCT or the C++
/// adapter (for example on a target without a C++ toolchain). Linking is
/// poisoned, so `cargo build`/`cargo test` in this mode fail loudly.
const CHECK_ONLY_ENV: &str = "NARWHAL_GEOMETRY_CHECK_ONLY";
const CHECK_ONLY_POISON: &str = "narwhal-geometry-check-only-cannot-link";

fn check_only_directives(value: Option<&str>) -> Option<Vec<String>> {
    if value != Some("1") {
        return None;
    }
    Some(vec![
        format!("cargo:rustc-link-lib=dylib={CHECK_ONLY_POISON}"),
        format!("cargo:warning={CHECK_ONLY_ENV}=1: C++ adapter not built; this output cannot link"),
    ])
}

const PATCH_SERIES: &str = "occt_patches/mitcad-occt-8.0.1.series";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OcctKernel {
    Official,
    Patched,
}

/// The files the patch series creates (`--- /dev/null` hunks), in series order.
fn series_added_files(series: &str) -> Vec<String> {
    let mut added = Vec::new();
    let mut lines = series.lines();
    while let Some(line) = lines.next() {
        if line == "--- /dev/null" {
            if let Some(path) = lines.next().and_then(|next| next.strip_prefix("+++ b/")) {
                if !added.iter().any(|known| known == path) {
                    added.push(path.to_owned());
                }
            }
        }
    }
    added
}

/// Which kernel to build against: the `patched-occt` feature decides, and the
/// source must agree. `present` of `added` series-created files exist in it.
fn occt_kernel(feature: bool, present: usize, added: usize) -> Result<OcctKernel, String> {
    if added == 0 {
        return Err(
            "the OCCT patch series creates no files; cannot tell patched from official source"
                .into(),
        );
    }
    match (feature, present) {
        (false, 0) => Ok(OcctKernel::Official),
        (true, n) if n == added => Ok(OcctKernel::Patched),
        (false, _) => Err(format!(
            "OCCT source has {present} of the {added} files the occt_patches series creates; \
             build with --features patched-occt (and the patched libraries), or use the official source"
        )),
        (true, _) => Err(format!(
            "feature patched-occt needs OCCT source with the whole occt_patches series applied; \
             it has {present} of the {added} files the series creates"
        )),
    }
}

fn main() {
    println!("cargo:rerun-if-changed=cpp/occt_adapter.cpp");
    println!("cargo:rerun-if-changed=cpp/canonical_walked.inc");
    println!("cargo:rerun-if-changed=cpp/sweep_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/patch_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/freeform_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/preparation_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/join_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/delete_faces.inc");
    println!("cargo:rerun-if-changed=cpp/merge_edges.inc");
    println!("cargo:rerun-if-changed=cpp/join_edges.inc");
    println!("cargo:rerun-if-changed=cpp/rebuild_edges.inc");
    println!("cargo:rerun-if-changed=cpp/kernel_cmds.inc");
    println!("cargo:rerun-if-changed=cpp/view_lines.inc");
    println!("cargo:rerun-if-changed=cpp/edge_continuity.inc");
    println!("cargo:rerun-if-changed=cpp/face_edit.inc");
    println!("cargo:rerun-if-changed=cpp/connect_srf.inc");
    println!("cargo:rerun-if-changed=cpp/connect_srf_curved.inc");
    println!("cargo:rerun-if-changed=cpp/solid_edit.inc");
    println!("cargo:rerun-if-changed=cpp/inside_solid.inc");
    println!("cargo:rerun-if-changed=cpp/surface_queries.inc");
    println!("cargo:rerun-if-changed=cpp/push_pull.inc");
    println!("cargo:rerun-if-changed=cpp/part_transform.inc");
    println!("cargo:rerun-if-changed=cpp/face_points.inc");
    println!("cargo:rerun-if-changed=cpp/surface_split.inc");
    println!("cargo:rerun-if-changed=cpp/polyhedron_edit.inc");
    println!("cargo:rerun-if-changed=cpp/surface_fillet.inc");
    println!("cargo:rerun-if-changed=cpp/make_volume.inc");
    println!("cargo:rerun-if-changed=cpp/split_isocurve_witness.inc");
    println!("cargo:rerun-if-changed=cpp/surface_quality.inc");
    println!("cargo:rerun-if-changed=cpp/master_codec_oracle.inc");
    println!("cargo:rerun-if-changed=cpp/meshed_master_oracle.inc");
    println!("cargo:rerun-if-changed=cpp/document_test_fixtures.inc");
    println!("cargo:rerun-if-changed=cpp/shape_probes.inc");
    println!("cargo:rerun-if-changed=cpp/local_move_oracle.inc");
    println!("cargo:rerun-if-changed=cpp/moments.inc");
    println!("cargo:rerun-if-changed=cpp/sub_objects.inc");
    println!("cargo:rerun-if-changed=cpp/cap_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/exact_budget.inc");
    println!("cargo:rerun-if-changed=cpp/exact_conversion.inc");
    println!("cargo:rerun-if-changed=cpp/boolean_cleanup.inc");
    println!("cargo:rerun-if-changed=cpp/face_integral.inc");
    println!("cargo:rerun-if-changed=cpp/recipe_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/recipe_profiles.inc");
    println!("cargo:rerun-if-changed=cpp/recipe_composite.inc");
    println!("cargo:rerun-if-changed=cpp/step_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/iges_adapter.inc");
    println!("cargo:rerun-if-changed=cpp/recipe_surfaces.inc");
    println!("cargo:rerun-if-changed=cpp/recipe_bevels.inc");
    println!("cargo:rerun-if-changed=cpp/display_mesh.inc");
    println!("cargo:rerun-if-changed=cpp/document_master.inc");
    println!("cargo:rerun-if-changed=include/narwhal_geometry_core.h");
    println!("cargo:rerun-if-env-changed=NARWHAL_OCCT_SOURCE_DIR");
    println!("cargo:rerun-if-env-changed=NARWHAL_OCCT_LIB_DIR");
    println!("cargo:rerun-if-env-changed={CHECK_ONLY_ENV}");
    if let Some(lines) = check_only_directives(env::var(CHECK_ONLY_ENV).ok().as_deref()) {
        for line in lines {
            println!("{line}");
        }
        return;
    }

    let source_dir = required_directory("NARWHAL_OCCT_SOURCE_DIR");
    let library_dir = required_directory("NARWHAL_OCCT_LIB_DIR");
    println!(
        "cargo:rerun-if-changed={}",
        source_dir.join("src").display()
    );
    for (relative, _) in SOURCE_MARKERS {
        println!(
            "cargo:rerun-if-changed={}",
            source_dir.join(relative).display()
        );
    }

    verify_source_markers(&source_dir);
    // OCCT built with the occt_patches series (README there) is chosen by the
    // `patched-occt` feature, never inferred: the source must agree with the
    // feature in both directions, because patched headers are not ABI-compatible
    // with the official libraries.
    println!("cargo:rerun-if-changed={PATCH_SERIES}");
    println!("cargo::rustc-check-cfg=cfg(occt_patched)");
    let series = fs::read_to_string(PATCH_SERIES)
        .unwrap_or_else(|error| panic!("cannot read {PATCH_SERIES}: {error}"));
    let added = series_added_files(&series);
    let present = added
        .iter()
        .filter(|relative| source_dir.join(relative).is_file())
        .count();
    let kernel = occt_kernel(
        env::var_os("CARGO_FEATURE_PATCHED_OCCT").is_some(),
        present,
        added.len(),
    )
    .unwrap_or_else(|message| {
        panic!(
            "{message} (NARWHAL_OCCT_SOURCE_DIR={})",
            source_dir.display()
        )
    });
    let patched = kernel == OcctKernel::Patched;
    if patched {
        // the patched tree is V8_0_1 plus the series, so its own HEAD is not the
        // official commit; the series' added files above identify it instead
        println!("cargo:rustc-cfg=occt_patched");
    } else {
        verify_optional_checkout_identity(&source_dir);
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo did not provide OUT_DIR"));
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let mach_o = env::var("CARGO_CFG_TARGET_VENDOR").as_deref() == Ok("apple");
    let naming = if msvc {
        Naming::Msvc
    } else if mach_o {
        Naming::Dylib
    } else {
        Naming::Gnu
    };
    if msvc {
        run_header_smoke_msvc(&out_dir);
    } else {
        run_header_smoke_gnu(&out_dir);
    }
    let include_dir = flatten_headers(&source_dir, &out_dir);
    for header in REQUIRED_HEADERS {
        let path = include_dir.join(header);
        assert!(
            path.is_file(),
            "required OCCT header is missing after flattening: {}",
            path.display()
        );
    }

    if env::var("TARGET").as_deref() == Ok(MINGW_TARGET) {
        link_mingw_static(&library_dir, &include_dir, &out_dir, patched);
        return;
    }
    let libraries = REQUIRED_LIBRARIES
        .iter()
        .map(|name| discover_shared_library(&library_dir, name, naming))
        .collect::<Vec<_>>();
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=narwhal_occt_adapter");
    if msvc {
        let object = out_dir.join("narwhal_occt_adapter.obj");
        let archive = out_dir.join("narwhal_occt_adapter.lib");
        let compiler = env::var_os("CXX").unwrap_or_else(|| "cl.exe".into());
        let librarian = env::var_os("NARWHAL_MSVC_LIB").unwrap_or_else(|| "lib.exe".into());
        run(
            Command::new(compiler)
                .arg("/nologo")
                .arg("/std:c++17")
                .arg("/O2")
                .arg("/EHsc")
                .arg("/MD")
                .arg("/W4")
                .arg("/permissive-")
                .args(patched.then_some("/DNARWHAL_OCCT_PATCHED=1"))
                .arg(format!("/I{}", include_dir.display()))
                .arg("/c")
                .arg("cpp/occt_adapter.cpp")
                .arg(format!("/Fo{}", object.display())),
            "MSVC OCCT adapter compile",
        );
        run(
            Command::new(librarian)
                .arg("/nologo")
                .arg("/BREPRO")
                .arg(format!("/OUT:{}", archive.display()))
                .arg(&object),
            "deterministic MSVC OCCT adapter archive",
        );
        for (stable_name, dll) in REQUIRED_LIBRARIES.iter().zip(&libraries) {
            let _ = msvc_import_library(dll, stable_name, &out_dir);
            println!("cargo:rustc-link-lib=dylib={stable_name}");
        }
    } else {
        let object = out_dir.join("occt_adapter.o");
        let archive = out_dir.join("libnarwhal_occt_adapter.a");
        let compiler = env::var_os("CXX").unwrap_or_else(|| "c++".into());
        let archiver = env::var_os("AR").unwrap_or_else(|| "ar".into());
        run(
            Command::new(compiler)
                .arg("-std=c++17")
                .arg("-O2")
                .arg("-fPIC")
                .arg("-fvisibility=hidden")
                .arg("-Wall")
                .arg("-Wextra")
                .arg("-Wpedantic")
                .args(patched.then_some("-DNARWHAL_OCCT_PATCHED=1"))
                .arg("-I")
                .arg(&include_dir)
                .arg("-c")
                .arg("cpp/occt_adapter.cpp")
                .arg("-o")
                .arg(&object),
            "system C++ compiler",
        );
        run(
            Command::new(archiver).arg("crs").arg(&archive).arg(&object),
            "system archiver",
        );
        // Mach-O targets ship libc++ as the platform C++ runtime and resolve
        // bundled libraries relative to the loading image.
        let (cxx_runtime, origin) = if mach_o {
            ("c++", "@loader_path")
        } else {
            ("stdc++", "$ORIGIN")
        };
        println!("cargo:rustc-link-lib=dylib={cxx_runtime}");
        for library in libraries {
            println!("cargo:rustc-link-arg={}", library.display());
        }
        println!("cargo:rustc-link-arg=-Wl,-rpath,{origin}/occt");
        if mach_o {
            // Mach-O records a dylib's install name in every image linked against it;
            // without this it is the absolute build path, which no installed copy has.
            println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/libnarwhal_geometry_core.dylib");
        }
    }
}

const MINGW_TARGET: &str = "x86_64-pc-windows-gnu";

/// The static OCCT archive for `stable_name` (MinGW names it lib<name>.a).
fn mingw_static_library(directory: &Path, stable_name: &str) -> PathBuf {
    let path = directory.join(format!("lib{stable_name}.a"));
    assert!(
        path.is_file(),
        "missing static OCCT library {} (build OCCT with BUILD_LIBRARY_TYPE=Static)",
        path.display()
    );
    path
}

/// Windows (MinGW-w64, UCRT): OCCT is linked statically, with libstdc++, into the one
/// narwhal_geometry_core.dll, so the DLL ships no OCCT or MinGW runtime DLLs and every C++
/// exception stays inside one module (native/narwhal_host_bundle/WINDOWS.md).
fn link_mingw_static(library_dir: &Path, include_dir: &Path, out_dir: &Path, patched: bool) {
    let compiler = env::var_os("CXX").unwrap_or_else(|| "x86_64-w64-mingw32-g++".into());
    let archiver = env::var_os("AR").unwrap_or_else(|| "x86_64-w64-mingw32-ar".into());
    let object = out_dir.join("occt_adapter.o");
    let archive = out_dir.join("libnarwhal_occt_adapter.a");
    run(
        Command::new(compiler)
            .args([
                "-std=c++17",
                "-O2",
                "-Wa,-mbig-obj",
                "-DOCCT_STATIC_BUILD",
                "-D_USE_MATH_DEFINES",
            ])
            .args(patched.then_some("-DNARWHAL_OCCT_PATCHED=1"))
            .arg("-I")
            .arg(include_dir)
            .arg("-c")
            .arg("cpp/occt_adapter.cpp")
            .arg("-o")
            .arg(&object),
        "MinGW OCCT adapter compile",
    );
    let _ = fs::remove_file(&archive);
    run(
        Command::new(archiver).arg("crs").arg(&archive).arg(&object),
        "MinGW archiver",
    );
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=narwhal_occt_adapter");
    // Every OCCT archive the build produced, in one group: static toolkits reference each
    // other in both directions.
    let mut archives: Vec<PathBuf> = REQUIRED_LIBRARIES
        .iter()
        .map(|name| mingw_static_library(library_dir, name))
        .collect();
    for entry in fs::read_dir(library_dir).expect("cannot read OCCT library directory") {
        let path = entry.expect("OCCT library directory entry").path();
        let name = path.file_name().and_then(OsStr::to_str).unwrap_or("");
        if name.starts_with("libTK") && name.ends_with(".a") && !archives.contains(&path) {
            archives.push(path);
        }
    }
    println!("cargo:rustc-link-arg=-Wl,--start-group");
    for path in &archives {
        println!("cargo:rerun-if-changed={}", path.display());
        println!("cargo:rustc-link-arg={}", path.display());
    }
    // rustc links with gcc, not g++: name libstdc++ itself, statically. The system import
    // libraries go after the archives as link arguments too, so the group's references to
    // the C runtime and Win32 resolve (rustc places `rustc-link-lib` before link args, and links with -nodefaultlibs).
    println!("cargo:rustc-link-arg=-Wl,-Bstatic");
    println!("cargo:rustc-link-arg=-lstdc++");
    println!("cargo:rustc-link-arg=-Wl,-Bdynamic");
    println!("cargo:rustc-link-arg=-Wl,--end-group");
    for system in [
        "ws2_32", "wsock32", "advapi32", "user32", "psapi", "mingw32", "mingwex", "msvcrt",
        "mingwex", "kernel32",
    ] {
        println!("cargo:rustc-link-arg=-l{system}");
    }
}

#[cfg(test)]
mod build_tests {
    use super::{
        check_only_directives, consumers_runnable, is_shared_library_name,
        normalized_source_marker, occt_kernel, parse_dumpbin_exports, series_added_files,
        Naming::*, OcctKernel, CHECK_ONLY_POISON,
    };

    #[test]
    fn check_only_is_opt_in_and_poisons_linking() {
        assert_eq!(check_only_directives(None), None);
        assert_eq!(check_only_directives(Some("0")), None);
        assert_eq!(check_only_directives(Some("")), None);
        let lines = check_only_directives(Some("1")).unwrap();
        assert!(lines.contains(&format!("cargo:rustc-link-lib=dylib={CHECK_ONLY_POISON}")));
    }

    #[test]
    fn patched_kernel_is_chosen_by_the_feature_and_must_match_the_source() {
        assert_eq!(occt_kernel(false, 0, 14), Ok(OcctKernel::Official));
        assert_eq!(occt_kernel(true, 14, 14), Ok(OcctKernel::Patched));
        // patched source without the feature, official source with it, and a
        // partly patched source are all refused, never guessed
        assert!(occt_kernel(false, 14, 14).is_err());
        assert!(occt_kernel(false, 1, 14).is_err());
        assert!(occt_kernel(true, 0, 14).is_err());
        assert!(occt_kernel(true, 13, 14).is_err());
        assert!(occt_kernel(true, 0, 0).is_err());
    }

    #[test]
    fn series_added_files_are_the_dev_null_hunks() {
        let series = "#### PATCH 0001-a.patch x\n--- a/src/A.cxx\n+++ b/src/A.cxx\n\
                      --- /dev/null\n+++ b/src/New.hxx\n@@ -0,0 +1 @@\n\
                      --- /dev/null\n+++ b/src/New.hxx\n--- /dev/null\n+++ b/src/Two.cxx\n";
        assert_eq!(series_added_files(series), ["src/New.hxx", "src/Two.cxx"]);
        // run_tests.sh runs this binary from the repository root
        let crate_dir = option_env!("CARGO_MANIFEST_DIR").unwrap_or("native/geometry_core");
        let real = std::fs::read_to_string(format!("{crate_dir}/{}", super::PATCH_SERIES))
            .expect("the patch series is readable from the repository root");
        let added = series_added_files(&real);
        assert_eq!(added.len(), 14, "{added:?}");
        assert!(added
            .iter()
            .any(|path| path.ends_with("ChFiKPart_ComputeData_FilCoaxial.hxx")));
    }

    #[test]
    fn header_consumers_run_only_on_the_build_host() {
        let linux = "x86_64-unknown-linux-gnu";
        assert!(consumers_runnable(Some(linux), Some(linux)));
        assert!(!consumers_runnable(
            Some(linux),
            Some("aarch64-apple-darwin")
        ));
        assert!(!consumers_runnable(None, None));
    }

    #[test]
    fn platform_library_names_are_strict() {
        assert!(is_shared_library_name("libTKBin-abc.so.8", "TKBin", Gnu));
        assert!(is_shared_library_name("libTKBin.so", "TKBin", Gnu));
        assert!(!is_shared_library_name("TKBin-abc.dll", "TKBin", Gnu));
        assert!(!is_shared_library_name("libTKBin.dylib", "TKBin", Gnu));
        assert!(is_shared_library_name("TKBin-42544f47.dll", "TKBin", Msvc));
        assert!(is_shared_library_name("TKBin-42544f47.DLL", "TKBin", Msvc));
        assert!(!is_shared_library_name("TKBin.dll", "TKBin", Msvc));
        assert!(is_shared_library_name("libTKBin.dylib", "TKBin", Dylib));
        assert!(!is_shared_library_name(
            "libTKBin.8.0.dylib",
            "TKBin",
            Dylib
        ));
        assert!(!is_shared_library_name(
            "libTKBin.8.0.1.dylib",
            "TKBin",
            Dylib
        ));
        assert!(!is_shared_library_name("libTKBinL.dylib", "TKBin", Dylib));
        assert!(!is_shared_library_name("libTKBin.so", "TKBin", Dylib));
        assert!(!is_shared_library_name(
            "TKBinL-42544f47.dll",
            "TKBin",
            Msvc
        ));
    }

    #[test]
    fn source_markers_are_identical_across_git_line_endings() {
        assert_eq!(normalized_source_marker(b"one\ntwo\n"), b"one\ntwo\n");
        assert_eq!(normalized_source_marker(b"one\r\ntwo\r\n"), b"one\ntwo\n");
        assert_eq!(normalized_source_marker(b"one\rtwo\n"), b"one\rtwo\n");
    }

    #[test]
    fn dumpbin_parser_keeps_named_decorated_exports_deterministically() {
        let fixture = r#"
    ordinal hint RVA      name
          2    1 00002A80 ??0BinDrivers_DocumentStorageDriver@@QEAA@XZ
          1    0 00001D40 PLUGINFACTORY
          3    2 00000000 [NONAME]
    Summary
        1000 .data
"#;
        assert_eq!(
            parse_dumpbin_exports(fixture),
            vec![
                "??0BinDrivers_DocumentStorageDriver@@QEAA@XZ".to_owned(),
                "PLUGINFACTORY".to_owned(),
            ]
        );
    }
}
