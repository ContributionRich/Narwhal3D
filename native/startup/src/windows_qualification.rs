//! Windows MSVC & NTFS qualification tests for native runtime packaging (#237).
//!
//! Status: NOT YET QUALIFIED ON WINDOWS. The `cfg(windows)` parts have never been run on
//! a Windows host by this project's gates; on Linux only the portable parts execute.
//!
//! Exercises:
//! - Spaces + Unicode installation roots (`Temp Dir 日本語 café`),
//! - Missing, corrupt, wrong-architecture (x86 / ARM64), non-DLL, debug-CRT,
//!   wrong-ABI, and missing-export DLL refusals,
//! - Compiler/CRT provenance receipt verification,
//! - Transactional upgrade, failed-upgrade preservation, explicit rollback, and
//!   clean shutdown (proving `FreeLibrary` releases NTFS file locks).

#[cfg(windows)]
use crate::admission;
use crate::admission::{library_file, REQUIRED};
#[cfg(windows)]
use crate::fixtures::{build_stub, Stub};
#[cfg(windows)]
use crate::pe::{self, IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_I386};
use crate::pe::{build_minimal_pe_fixture, IMAGE_FILE_MACHINE_AMD64};
use crate::windows_packaging::{
    rollback_candidate, sha256_file_hex, upgrade_candidate, upgrade_candidate_with_post_verify,
    verify_and_admit_installed_candidate, ArtifactRecord, CompilerIdentity, CrtIdentity,
    WindowsBridgeReceipt, EXPECTED_CRT_LINKAGE, RECEIPT_SCHEMA, WINDOWS_PLATFORM,
    WINDOWS_TARGET_TRIPLE,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn unicode_scratch(tag: &str) -> PathBuf {
    let base = std::env::temp_dir()
        .join(format!("narwhal-win237-{tag}-{}", std::process::id()))
        .join("Temp Dir \u{65e5}\u{672c}\u{8a9e} caf\u{00e9}");
    let _ = fs::remove_dir_all(base.parent().unwrap());
    fs::create_dir_all(&base).unwrap();
    base
}

fn rustc_version_string() -> String {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(rustc).arg("--version").output().unwrap();
    assert!(output.status.success(), "rustc --version failed");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn system_crt_identity() -> CrtIdentity {
    #[cfg(windows)]
    {
        let sys32 =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
                .join("System32");
        let ucrt = sha256_file_hex(&sys32.join("ucrtbase.dll")).unwrap();
        let vcruntime = sha256_file_hex(&sys32.join("vcruntime140.dll")).unwrap();
        CrtIdentity {
            linkage: EXPECTED_CRT_LINKAGE.to_owned(),
            ucrtbase_sha256: ucrt,
            vcruntime140_sha256: vcruntime,
        }
    }
    #[cfg(not(windows))]
    {
        CrtIdentity {
            linkage: EXPECTED_CRT_LINKAGE.to_owned(),
            ucrtbase_sha256: "1".repeat(64),
            vcruntime140_sha256: "2".repeat(64),
        }
    }
}

fn stage_complete_candidate(root: &Path, version: &str) -> WindowsBridgeReceipt {
    let native_dir = root.join("narwhal3d").join("native");
    fs::create_dir_all(&native_dir).unwrap();
    let mut artifacts = Vec::new();
    for core in REQUIRED {
        let file_name = library_file(core.stem);
        let full = native_dir.join(&file_name);
        #[cfg(windows)]
        {
            build_stub(&full, &Stub::complete(&core));
            let info = pe::validate_windows_x64_dll(&full).unwrap();
            assert_eq!(info.machine, IMAGE_FILE_MACHINE_AMD64);
        }
        #[cfg(not(windows))]
        {
            let bytes = build_minimal_pe_fixture(
                IMAGE_FILE_MACHINE_AMD64,
                true,
                &["kernel32.dll", "vcruntime140.dll"],
            );
            fs::write(&full, bytes).unwrap();
        }
        let size = fs::metadata(&full).unwrap().len();
        let digest = sha256_file_hex(&full).unwrap();
        artifacts.push(ArtifactRecord {
            relative_path: format!("narwhal3d/native/{file_name}"),
            kind: "dll".to_owned(),
            size,
            sha256: digest,
            pe_machine: "x86_64".to_owned(),
        });
    }
    let receipt = WindowsBridgeReceipt {
        schema: RECEIPT_SCHEMA,
        platform: WINDOWS_PLATFORM.to_owned(),
        target_triple: WINDOWS_TARGET_TRIPLE.to_owned(),
        candidate_version: version.to_owned(),
        compiler: CompilerIdentity {
            rustc_version: rustc_version_string(),
            msvc_cl_version: "19.44".to_owned(),
        },
        crt: system_crt_identity(),
        artifacts,
    };
    fs::write(root.join("windows-bridge-receipt.json"), receipt.to_json()).unwrap();
    receipt
}

#[test]
fn unicode_spaces_install_upgrade_rollback_and_clean_shutdown() {
    let base = unicode_scratch("lifecycle");
    let live = base.join("Narwhal3D Candidate");
    let v1_receipt = stage_complete_candidate(&live, "0.4.15-win.1");

    // 1. Fresh installed candidate under spaces + Unicode path passes receipt & admission.
    verify_and_admit_installed_candidate(&live, &v1_receipt).unwrap();

    // 1b. A receipt that omits a required native core is refused even if the DLL is on disk.
    let mut incomplete_receipt = v1_receipt.clone();
    incomplete_receipt.artifacts.pop();
    let err = verify_and_admit_installed_candidate(&live, &incomplete_receipt).unwrap_err();
    assert!(err.contains("receipt omits required native core"), "{err}");

    // 2. Failed upgrade (tampered SHA-256 / corrupt PE) is refused BEFORE swap; v1 stays intact.
    let bad_stage = base.join("staged-bad");
    let mut bad_receipt = stage_complete_candidate(&bad_stage, "0.4.15-win.bad");
    let first_dll = bad_stage
        .join("narwhal3d")
        .join("native")
        .join(library_file(REQUIRED[0].stem));
    fs::write(&first_dll, b"corrupt-pe-payload").unwrap();
    bad_receipt.artifacts[0].size = fs::metadata(&first_dll).unwrap().len();
    bad_receipt.artifacts[0].sha256 = sha256_file_hex(&first_dll).unwrap();
    let err = upgrade_candidate(&live, &bad_stage, &bad_receipt).unwrap_err();
    assert!(
        err.contains("upgrade refused before swap") && err.contains("corrupt PE"),
        "{err}"
    );
    // Live v1 is untouched and still passes verification + admission.
    verify_and_admit_installed_candidate(&live, &v1_receipt).unwrap();

    // 3. Valid upgrade to v2 succeeds and passes post-swap verification at the live path.
    let v2_stage = base.join("staged-v2");
    let v2_receipt = stage_complete_candidate(&v2_stage, "0.4.15-win.2");
    let rollback_dir = upgrade_candidate(&live, &v2_stage, &v2_receipt).unwrap();
    verify_and_admit_installed_candidate(&live, &v2_receipt).unwrap();

    // 4. Explicit rollback from v2 back to v1 restores v1 and removes discarded v2.
    rollback_candidate(&live, &rollback_dir, &v1_receipt).unwrap();
    verify_and_admit_installed_candidate(&live, &v1_receipt).unwrap();
    assert!(!rollback_dir.exists());

    // 5. Clean shutdown proof: on Windows NTFS, removing the entire tree succeeds only
    //    when every LoadLibraryExW handle has been released via FreeLibrary.
    fs::remove_dir_all(base.parent().unwrap()).unwrap();
    assert!(!live.exists());
}

#[test]
fn upgrade_preserves_preexisting_rollback_on_verification_failure_and_cleans_after_success() {
    let base = unicode_scratch("stale-rollback");
    let live = base.join("Narwhal3D Candidate");
    let v1_receipt = stage_complete_candidate(&live, "0.4.15-win.1");
    fs::write(live.join("version.txt"), "v1").unwrap();

    // First upgrade v1 -> v2 creates `.rollback` containing v1.
    let v2_stage = base.join("staged-v2");
    let v2_receipt = stage_complete_candidate(&v2_stage, "0.4.15-win.2");
    fs::write(v2_stage.join("version.txt"), "v2").unwrap();
    let rollback_dir = upgrade_candidate(&live, &v2_stage, &v2_receipt).unwrap();
    assert_eq!(fs::read_to_string(live.join("version.txt")).unwrap(), "v2");
    assert_eq!(
        fs::read_to_string(rollback_dir.join("version.txt")).unwrap(),
        "v1"
    );

    // Case A: Gate 1 failure leaves both live (v2) and pre-existing `.rollback` (v1) intact.
    let bad_v3_stage = base.join("staged-v3-bad");
    let mut bad_v3_receipt = stage_complete_candidate(&bad_v3_stage, "0.4.15-win.3-bad");
    bad_v3_receipt.artifacts[0].sha256 = "0".repeat(64);
    let err = upgrade_candidate(&live, &bad_v3_stage, &bad_v3_receipt).unwrap_err();
    assert!(err.contains("upgrade refused before swap"), "{err}");
    assert_eq!(fs::read_to_string(live.join("version.txt")).unwrap(), "v2");
    assert_eq!(
        fs::read_to_string(rollback_dir.join("version.txt")).unwrap(),
        "v1"
    );
    verify_and_admit_installed_candidate(&rollback_dir, &v1_receipt).unwrap();

    // Case B: Gate 2 (post-swap verification) failure restores BOTH live (v2) AND the
    // pre-existing `.rollback` (v1), leaving no `.rollback.stale` directory behind.
    let fail_post_stage = base.join("staged-v3-post-fail");
    let fail_post_receipt = stage_complete_candidate(&fail_post_stage, "0.4.15-win.3-post-fail");
    fs::write(fail_post_stage.join("version.txt"), "v3-bad-post").unwrap();
    let err =
        upgrade_candidate_with_post_verify(&live, &fail_post_stage, &fail_post_receipt, |_, _| {
            Err("simulated post-swap failure".to_owned())
        })
        .unwrap_err();
    assert!(
        err.contains("post-swap verification failed (rolled back)")
            && err.contains("simulated post-swap failure"),
        "{err}"
    );
    assert_eq!(fs::read_to_string(live.join("version.txt")).unwrap(), "v2");
    assert_eq!(
        fs::read_to_string(rollback_dir.join("version.txt")).unwrap(),
        "v1"
    );
    verify_and_admit_installed_candidate(&live, &v2_receipt).unwrap();
    verify_and_admit_installed_candidate(&rollback_dir, &v1_receipt).unwrap();
    let stale_rollback = base.join("Narwhal3D Candidate.rollback.stale");
    assert!(!stale_rollback.exists());

    // Case C: Subsequent valid upgrade v2 -> v3 succeeds, replaces `.rollback` with v2,
    // and deletes `.rollback.stale` only after Gate 2 passes.
    let v3_stage = base.join("staged-v3");
    let v3_receipt = stage_complete_candidate(&v3_stage, "0.4.15-win.3");
    fs::write(v3_stage.join("version.txt"), "v3").unwrap();
    let new_rollback = upgrade_candidate(&live, &v3_stage, &v3_receipt).unwrap();
    assert_eq!(new_rollback, rollback_dir);
    assert_eq!(fs::read_to_string(live.join("version.txt")).unwrap(), "v3");
    assert_eq!(
        fs::read_to_string(rollback_dir.join("version.txt")).unwrap(),
        "v2"
    );
    assert!(!stale_rollback.exists());
    verify_and_admit_installed_candidate(&live, &v3_receipt).unwrap();
    verify_and_admit_installed_candidate(&rollback_dir, &v2_receipt).unwrap();

    fs::remove_dir_all(base.parent().unwrap()).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_dll_policy_refuses_missing_wrong_arch_non_dll_debug_crt_and_bad_abi() {
    let base = unicode_scratch("refusals");
    let root = base.join("Installed App");
    let native = root.join("narwhal3d").join("native");
    fs::create_dir_all(&native).unwrap();
    let pure = admission::PURE;
    let dll_path = native.join(library_file(pure.stem));

    // 1. Missing DLL
    let err = admission::admit(&pure, &root, None, None).unwrap_err();
    assert!(err.contains("no library at"), "{err}");

    // 2. Wrong architecture: 32-bit x86 PE
    fs::write(
        &dll_path,
        build_minimal_pe_fixture(IMAGE_FILE_MACHINE_I386, true, &["kernel32.dll"]),
    )
    .unwrap();
    let err = admission::admit(&pure, &root, None, None).unwrap_err();
    assert!(
        err.contains("wrong architecture") && err.contains("x86"),
        "{err}"
    );

    // 3. Wrong architecture: ARM64 PE
    fs::write(
        &dll_path,
        build_minimal_pe_fixture(IMAGE_FILE_MACHINE_ARM64, true, &["kernel32.dll"]),
    )
    .unwrap();
    let err = admission::admit(&pure, &root, None, None).unwrap_err();
    assert!(
        err.contains("wrong architecture") && err.contains("arm64"),
        "{err}"
    );

    // 4. Non-DLL PE (.exe header)
    fs::write(
        &dll_path,
        build_minimal_pe_fixture(IMAGE_FILE_MACHINE_AMD64, false, &["kernel32.dll"]),
    )
    .unwrap();
    let err = admission::admit(&pure, &root, None, None).unwrap_err();
    assert!(err.contains("not a DLL"), "{err}");

    // 5. Debug CRT DLL
    fs::write(
        &dll_path,
        build_minimal_pe_fixture(
            IMAGE_FILE_MACHINE_AMD64,
            true,
            &["kernel32.dll", "ucrtbased.dll"],
        ),
    )
    .unwrap();
    let err = admission::admit(&pure, &root, None, None).unwrap_err();
    assert!(
        err.contains("forbidden debug CRT") && err.contains("ucrtbased.dll"),
        "{err}"
    );

    // 6. Incompatible ABI (real compiled Windows MSVC DLL)
    let mut wrong_abi = Stub::complete(&pure);
    wrong_abi.abi = pure.abi + 9;
    build_stub(&dll_path, &wrong_abi);
    let err = admission::admit(&pure, &root, None, None).unwrap_err();
    assert!(
        err.contains(&format!(
            "ABI version {}, expected {}",
            pure.abi + 9,
            pure.abi
        )),
        "{err}"
    );

    // 7. Missing required export (real compiled Windows MSVC DLL)
    let missing_sym = *pure.exports.last().unwrap();
    let mut partial = Stub::complete(&pure);
    partial.exports.retain(|name| *name != missing_sym);
    build_stub(&dll_path, &partial);
    let err = admission::admit(&pure, &root, None, None).unwrap_err();
    assert!(
        err.contains(&format!("lacks required export {missing_sym}")),
        "{err}"
    );

    // 8. Valid real compiled Windows MSVC DLL under spaces + Unicode path succeeds,
    //    and immediate deletion proves clean FreeLibrary teardown.
    build_stub(&dll_path, &Stub::complete(&pure));
    assert_eq!(
        admission::admit(&pure, &root, None, None),
        Ok(dll_path.clone())
    );
    fs::remove_dir_all(base.parent().unwrap()).unwrap();
}
