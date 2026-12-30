//! Contracts of the Windows exact native-host release (`windows_exact`): a package built
//! from synthetic PE images verifies, and each defect is refused by name.
use super::*;
use crate::windows_release::tests::pe;

const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
const VERSION: &str = "0.5.0";
const SYSTEM: &[(&str, &[&str])] = &[("KERNEL32.dll", &["Sleep"])];

fn exe(imports: &[(&str, &[&str])], marker: &[u8]) -> Vec<u8> {
    let mut data = pe(&[], imports);
    data[0x96..0x98].copy_from_slice(&0x0022u16.to_le_bytes()); // executable, not a DLL
    data.extend_from_slice(marker);
    if marker == HOST_BUILD_FEATURES_MARKER {
        data.extend_from_slice(crate::release_common::HOSTDOC_GEOMETRY_CORE_MARKER);
    }
    data
}

fn put(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

struct Inputs {
    scratch: Scratch,
}
impl Inputs {
    fn new(host: Vec<u8>) -> Self {
        let scratch = Scratch::new(&std::env::temp_dir(), "nw-windows-exact-test-").unwrap();
        let s = &scratch.0;
        put(&s.join("dist/narwhal-host.exe"), &host);
        put(
            &s.join("dist/narwhal_geometry_core.dll"),
            &pe(&[("narwhal_geometry_core_abi_version", 4)], SYSTEM),
        );
        put(
            &s.join("dist/narwhal-converter-supervisor.exe"),
            &exe(SYSTEM, b""),
        );
        put(&s.join("dist/BUILD-INFO"), b"source test\n");
        let mut welcome = exe(SYSTEM, b"");
        for marker in WELCOME_MARKERS {
            welcome.extend_from_slice(marker);
        }
        put(&s.join("welcome.exe"), &welcome);
        put(&s.join("brep_writer.exe"), &exe(SYSTEM, HELPER_PROTOCOL));
        for name in crate::release_common::HOST_HELPERS {
            put(
                &s.join("helpers").join(format!("{name}.exe")),
                &exe(SYSTEM, b"narwhal-library-core 1"),
            );
        }
        put(&s.join("src/narwhal3d/icons/box.png"), b"\x89PNG");
        for file in [
            "LICENSE",
            "THIRD_PARTY_NOTICES",
            "licenses/GPL-3.0-or-later.txt",
            "native/application_core/OPENNURBS_LICENSE",
        ] {
            put(&s.join("src").join(file), file.as_bytes());
        }
        Inputs { scratch }
    }
    fn assemble(&self) -> R<(PathBuf, PathBuf)> {
        let s = &self.scratch.0;
        assemble(&AssembleArgs {
            dist: s.join("dist"),
            welcome: s.join("welcome.exe"),
            exact_save_helper: s.join("brep_writer.exe"),
            helpers: s.join("helpers"),
            source_root: s.join("src"),
            version: VERSION.into(),
            source_revision: REVISION.into(),
            source_date_epoch: 1_700_000_000,
            output_dir: s.join("out"),
        })
    }
}

fn good_host() -> Vec<u8> {
    exe(
        &[
            ("KERNEL32.dll", &["Sleep"]),
            (
                "narwhal_geometry_core.dll",
                &["narwhal_geometry_core_abi_version"],
            ),
        ],
        HOST_BUILD_FEATURES_MARKER,
    )
}

const EXPECTED: Expected = Expected {
    version: VERSION,
    revision: REVISION,
};

#[test]
fn an_exact_package_assembles_and_verifies_as_directory_and_zip() {
    let inputs = Inputs::new(good_host());
    let (package, archive) = inputs.assemble().unwrap();
    let report = verify(&package, &EXPECTED).unwrap();
    assert_eq!(report["files"], json!(required_files().len() + 3));
    verify(&archive, &EXPECTED).unwrap();
    assert_eq!(
        fs::read_to_string(package.join(LAUNCHER)).unwrap(),
        LAUNCHER_TEXT
    );
}

fn refused(error: R<Value>, needle: &str) {
    let error = error.expect_err("defect accepted");
    assert!(error.contains(needle), "{error:?} does not name {needle:?}");
}

#[test]
fn a_host_without_the_exact_marker_is_refused() {
    let host = exe(&[("narwhal_geometry_core.dll", &["x"])], b"");
    let error = Inputs::new(host)
        .assemble()
        .expect_err("partial host accepted");
    assert!(error.contains("not an exact + dialogs"), "{error}");
}

#[test]
fn a_mingw_runtime_import_that_is_not_shipped_is_refused() {
    let host = exe(
        &[
            ("narwhal_geometry_core.dll", &["x"]),
            ("libstdc++-6.dll", &["y"]),
        ],
        HOST_BUILD_FEATURES_MARKER,
    );
    let error = Inputs::new(host)
        .assemble()
        .expect_err("unshipped DLL accepted");
    assert!(error.contains("imports libstdc++-6.dll"), "{error}");
}

#[test]
fn a_host_that_does_not_link_the_geometry_core_is_refused() {
    let host = exe(SYSTEM, HOST_BUILD_FEATURES_MARKER);
    let error = Inputs::new(host)
        .assemble()
        .expect_err("host without geometry core accepted");
    assert!(
        error.contains("does not link the shipped geometry core"),
        "{error}"
    );
}

#[test]
fn every_tampering_after_assembly_is_refused_by_name() {
    let inputs = Inputs::new(good_host());
    let (package, archive) = inputs.assemble().unwrap();
    let edit = |relative: &str, data: &[u8], check: &dyn Fn()| {
        let path = package.join(relative);
        let original = fs::read(&path).ok();
        put(&path, data);
        check();
        match original {
            Some(bytes) => fs::write(&path, bytes).unwrap(),
            None => fs::remove_file(&path).unwrap(),
        }
        verify(&package, &EXPECTED).unwrap();
    };
    edit("app/extra.txt", b"x", &|| {
        refused(verify(&package, &EXPECTED), "manifest does not match")
    });
    edit("app/LICENSE", b"changed", &|| {
        refused(verify(&package, &EXPECTED), "manifest does not match")
    });
    edit("app/narwhal3d/observer.pyd", b"x", &|| {
        refused(verify(&package, &EXPECTED), "interpreter payload")
    });
    edit("app/blender/x.txt", b"x", &|| {
        refused(verify(&package, &EXPECTED), "interpreter payload")
    });
    edit(LAUNCHER, b"@echo off\r\nnarwhal-host.exe\r\n", &|| {
        refused(verify(&package, &EXPECTED), "not the welcome launcher")
    });
    edit(WELCOME, &exe(SYSTEM, b""), &|| {
        refused(verify(&package, &EXPECTED), "launch/request contract")
    });
    edit(HELPER, &exe(SYSTEM, b"brep_writer ONBREP 2"), &|| {
        refused(verify(&package, &EXPECTED), "ONBREP 1 protocol")
    });
    edit(GEOMETRY, b"MZ not a PE", &|| {
        refused(verify(&package, &EXPECTED), "DOS header")
    });
    // every cross-platform helper is required by name (none can silently drop out)
    for name in crate::release_common::HOST_HELPERS {
        let path = package.join(format!("{BIN}/{name}.exe"));
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        refused(
            verify(&package, &EXPECTED),
            &format!("missing regular file: {BIN}/{name}.exe"),
        );
        fs::write(&path, original).unwrap();
    }
    let icon = package.join("app/narwhal3d/icons/box.png");
    let png = fs::read(&icon).unwrap();
    fs::remove_file(&icon).unwrap();
    refused(verify(&package, &EXPECTED), "holds no PNG");
    fs::write(&icon, png).unwrap();
    edit(
        &format!("{BIN}/narwhal-library-core.exe"),
        &exe(SYSTEM, b""),
        &|| {
            refused(
                verify(&package, &EXPECTED),
                "narwhal-library-core 1 protocol",
            )
        },
    );
    let path = package.join(SUPERVISOR);
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    refused(verify(&package, &EXPECTED), "missing regular file");
    fs::write(&path, original).unwrap();
    refused(
        verify(
            &package,
            &Expected {
                version: "0.5.1",
                revision: REVISION,
            },
        ),
        "manifest identity",
    );
    let sidecar = archive.with_file_name(format!(
        "{}.sha256",
        archive.file_name().unwrap().to_string_lossy()
    ));
    fs::write(&sidecar, "0  wrong\n").unwrap();
    refused(verify(&archive, &EXPECTED), "sidecar does not match");
}

#[test]
fn package_and_asset_names_are_the_ones_the_updater_matches() {
    // native/welcome `asset_matches_platform`: `narwhal_3d-*-windows-x86_64.zip` (portable)
    // and `narwhal_3d-*-windows-x86_64-setup.exe` (installer); `-exact` matches neither.
    assert_eq!(package_name("0.5.0"), "Narwhal_3D-0.5.0-Windows-x86_64");
    let setup = format!("{}-Setup.exe", package_name("0.5.0")).to_ascii_lowercase();
    assert!(setup.ends_with("-windows-x86_64-setup.exe"));
}
