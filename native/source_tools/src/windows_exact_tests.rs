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

/// A synthetic `Narwhal3D.exe`: marker, GUI subsystem and a root resource directory with
/// one RT_GROUP_ICON (14) entry at RVA 0x1180 (free space of the synthetic section).
fn portable_exe(subsystem: u16, icon_type: u32) -> Vec<u8> {
    let mut data = exe(SYSTEM, PORTABLE_EXE_MARKER);
    data[0x98 + 68..0x98 + 70].copy_from_slice(&subsystem.to_le_bytes());
    data[0x98 + 128..0x98 + 132].copy_from_slice(&0x1180u32.to_le_bytes());
    data[0x98 + 132..0x98 + 136].copy_from_slice(&0x20u32.to_le_bytes());
    let root = 0x1180 - 0x1000 + 0x200;
    data[root + 14..root + 16].copy_from_slice(&1u16.to_le_bytes());
    data[root + 16..root + 20].copy_from_slice(&icon_type.to_le_bytes());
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
        put(&s.join("Narwhal3D.exe"), &portable_exe(2, 14));
        put(&s.join("brep_writer.exe"), &exe(SYSTEM, HELPER_PROTOCOL));
        for name in crate::release_common::HOST_HELPERS {
            let mut marker = b"narwhal-library-core 1".to_vec();
            if name == "narwhal-picture-pdf" {
                marker.extend_from_slice(PDF_CONTAINMENT_MARKER);
            }
            put(
                &s.join("helpers").join(format!("{name}.exe")),
                &exe(SYSTEM, &marker),
            );
        }
        for name in crate::release_common::PDF_RENDERER {
            put(
                &s.join("pdf").join(format!("{name}.exe")),
                &exe(SYSTEM, format!("{name} version %s").as_bytes()),
            );
        }
        for licence in PDF_LICENSES {
            put(
                &s.join("pdf/pdf-licenses")
                    .join(licence.rsplit('/').next().unwrap()),
                licence.as_bytes(),
            );
        }
        put(&s.join("pdf/pdf-source/poppler-24.08.0.tar.xz"), b"poppler");
        put(&s.join("pdf/pdf-source/build_windows_pdf.sh"), b"#!");
        let poppler = sha256_file(&s.join("pdf/pdf-source/poppler-24.08.0.tar.xz")).unwrap();
        put(
            &s.join("pdf/pdf-licenses/SOURCES.lock"),
            format!("# sha256 file url\n{poppler}  poppler-24.08.0.tar.xz  https://x\n").as_bytes(),
        );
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
            launcher: s.join("Narwhal3D.exe"),
            exact_save_helper: s.join("brep_writer.exe"),
            helpers: s.join("helpers"),
            pdf_renderer: s.join("pdf"),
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
    // + manifest, icon, GPL text, and the PDF source tarball and build recipe
    assert_eq!(report["files"], json!(required_files().len() + 5));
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
    edit(PORTABLE_EXE, &portable_exe(3, 14), &|| {
        refused(
            verify(&package, &EXPECTED),
            "not a Windows GUI subsystem program",
        )
    });
    edit(PORTABLE_EXE, &portable_exe(2, 3), &|| {
        refused(verify(&package, &EXPECTED), "no icon group resource")
    });
    edit(PORTABLE_EXE, &exe(SYSTEM, b""), &|| {
        refused(verify(&package, &EXPECTED), "not the portable launcher")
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
    // PDF Pictures: the renderer, its licences and a contained helper are all required
    for relative in crate::release_common::PDF_RENDERER
        .iter()
        .map(|n| format!("{BIN}/{n}.exe"))
        .chain(PDF_LICENSES.iter().map(|s| s.to_string()))
    {
        let path = package.join(&relative);
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        refused(
            verify(&package, &EXPECTED),
            &format!("missing regular file: {relative}"),
        );
        fs::write(&path, original).unwrap();
    }
    // the corresponding source must ship, whole and matching the lock
    for relative in [
        format!("{PDF_SOURCE}/poppler-24.08.0.tar.xz"),
        format!("{PDF_SOURCE}/build_windows_pdf.sh"),
    ] {
        let path = package.join(&relative);
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        refused(
            verify(&package, &EXPECTED),
            &format!("missing regular file: {relative}"),
        );
        fs::write(&path, original).unwrap();
    }
    edit(
        &format!("{PDF_SOURCE}/poppler-24.08.0.tar.xz"),
        b"other",
        &|| {
            refused(
                verify(&package, &EXPECTED),
                "does not match its SOURCES.lock SHA-256",
            )
        },
    );
    edit("app/licenses/pdf/SOURCES.lock", b"# empty\n", &|| {
        refused(
            verify(&package, &EXPECTED),
            "does not include the Poppler source",
        )
    });
    let pdf_helper = format!("{BIN}/narwhal-picture-pdf.exe");
    edit(
        &pdf_helper,
        &exe(SYSTEM, b"narwhal-library-core 1"),
        &|| refused(verify(&package, &EXPECTED), "Job Object containment"),
    );
    let mut refusing = exe(SYSTEM, PDF_CONTAINMENT_MARKER);
    refusing.extend_from_slice(PDF_REFUSAL);
    edit(&pdf_helper, &refusing, &|| {
        refused(verify(&package, &EXPECTED), "Job Object containment")
    });
    let pdftoppm = format!("{BIN}/pdftoppm.exe");
    edit(&pdftoppm, &exe(SYSTEM, b"narwhal"), &|| {
        refused(
            verify(&package, &EXPECTED),
            "not the Poppler pdftoppm renderer",
        )
    });
    for dll in ["WS2_32.dll", "winhttp.dll"] {
        edit(
            &pdftoppm,
            &exe(
                &[("KERNEL32.dll", &["Sleep"]), (dll, &["x"])],
                b"pdftoppm version",
            ),
            &|| refused(verify(&package, &EXPECTED), "must have no network access"),
        );
    }
    // a DLL-linked renderer is refused even when the DLL is shipped beside it
    edit(
        &format!("{BIN}/libpoppler-140.dll"),
        &pe(&[("x", 1)], SYSTEM),
        &|| {
            let path = package.join(&pdftoppm);
            let original = fs::read(&path).unwrap();
            put(
                &path,
                &exe(
                    &[("KERNEL32.dll", &["Sleep"]), ("libpoppler-140.dll", &["x"])],
                    b"pdftoppm version",
                ),
            );
            refused(verify(&package, &EXPECTED), "must be static");
            fs::write(&path, original).unwrap();
        },
    );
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

/// MEASURED (0.5.1): the portable ZIP had no exe at its top. A ZIP without Narwhal3D.exe
/// at the package top (only deeper exes, as in 0.5.1) is refused by name.
#[test]
fn a_zip_without_the_top_level_narwhal3d_exe_is_refused() {
    let inputs = Inputs::new(good_host());
    let (package, _) = inputs.assemble().unwrap();
    let report = verify(&package, &EXPECTED).unwrap();
    assert!(report["imports"].get(PORTABLE_EXE).is_some());
    fs::remove_file(package.join(PORTABLE_EXE)).unwrap();
    let zip = inputs
        .scratch
        .0
        .join("bad")
        .join(format!("{}.zip", package_name(VERSION)));
    fs::create_dir_all(zip.parent().unwrap()).unwrap();
    crate::windows_assemble::write_zip(&package, &zip, 1_700_000_000).unwrap();
    refused(
        verify(&zip, &EXPECTED),
        &format!("missing regular file: {PORTABLE_EXE}"),
    );
}
