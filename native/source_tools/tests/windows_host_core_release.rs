//! Build-recipe and patcher-composition admission for Windows host_core + native_startup (#480).
//! Real Windows MSVC compilation and Blender linking remain a release gate.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

fn source_root() -> PathBuf {
    env::var_os("NARWHAL_SOURCE_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .to_owned()
        })
}

fn admit(script: &str) -> Result<(), &'static str> {
    for required in [
        "\"apply_host_core.rs\"",
        "\"apply_native_startup.rs\"",
        "function Invoke-HostCorePatch([switch]$Check)",
        "function Invoke-NativeStartupPatch([switch]$Check)",
        "'..\\creator\\symbols_unix.map'",
        "(Join-Path $PatchDirectory 'apply_host_core.rs'), '-o', $HostCoreTool)",
        "(Join-Path $PatchDirectory 'apply_native_startup.rs'), '-o', $NativeStartupTool)",
        "native\\host_core\\Cargo.toml",
        "narwhal_host_core.lib",
        "-DNARWHAL_HOST_CORE_ARCHIVE=",
        "$env:NARWHAL_HOST_CORE_ARCHIVE = $HostCoreArchiveCmake",
        "\nInvoke-HostCorePatch\n",
        "\nInvoke-NativeStartupPatch\n",
        "\nInvoke-HostCorePatch -Check\n",
        "\nInvoke-NativeStartupPatch -Check\n",
        "NARWHAL_HOST_CORE_PILOT_V1",
        "NARWHAL_NATIVE_STARTUP_V1",
        "NARWHAL3D_NATIVE_STARTUP",
    ] {
        if !script.contains(required) {
            return Err(required);
        }
    }
    let host_patch = script.find("\nInvoke-HostCorePatch\n").unwrap();
    let startup_patch = script.find("\nInvoke-NativeStartupPatch\n").unwrap();
    let configure = script
        .find("make.bat 2022 x64 release ninja nobuild")
        .ok_or("cmake configure")?;
    let compile = script
        .find("$RuntimeBuildRunner =")
        .ok_or("runtime build runner")?;
    let host_check = script.find("\nInvoke-HostCorePatch -Check\n").unwrap();
    let startup_check = script.find("\nInvoke-NativeStartupPatch -Check\n").unwrap();
    let provenance = script
        .find("$ProvenanceArguments =")
        .ok_or("provenance arguments")?;
    let resume = script
        .find("'require current compiled runtime before resuming packaging'")
        .ok_or("resume admission")?;
    let record = script
        .find("$RecordArguments =")
        .ok_or("record admission")?;
    if !(host_patch < startup_patch
        && startup_patch < configure
        && configure < compile
        && compile < host_check
        && host_check < startup_check
        && startup_check < provenance
        && provenance < resume
        && resume < record)
    {
        return Err("host_core/startup patch/configure/build/check/record order");
    }
    Ok(())
}

fn extract_quoted_block(text: &str, start_marker: &str, end_marker: &str) -> Vec<String> {
    let start = text
        .find(start_marker)
        .unwrap_or_else(|| panic!("missing marker: {start_marker}"))
        + start_marker.len();
    let rest = &text[start..];
    let end = rest
        .find(end_marker)
        .unwrap_or_else(|| panic!("missing end marker after {start_marker}"));
    let mut out = Vec::new();
    let mut slice = &rest[..end];
    while let Some(open) = slice.find('"') {
        let after_open = &slice[open + 1..];
        let close = after_open.find('"').expect("unterminated quoted string");
        out.push(after_open[..close].to_owned());
        slice = &after_open[close + 1..];
    }
    out
}

#[test]
fn windows_host_core_and_startup_build_and_resume_are_fail_closed() {
    let script =
        fs::read_to_string(source_root().join("scripts/build_windows_blender_engineering.ps1"))
            .unwrap()
            .replace("\r\n", "\n");
    assert_eq!(admit(&script), Ok(()));
}

#[test]
fn windows_host_core_old_recipe_and_missing_hooks_are_rejected() {
    let script =
        fs::read_to_string(source_root().join("scripts/build_windows_blender_engineering.ps1"))
            .unwrap()
            .replace("\r\n", "\n");
    for missing in [
        "\"apply_host_core.rs\"",
        "\"apply_native_startup.rs\"",
        "\nInvoke-HostCorePatch\n",
        "\nInvoke-NativeStartupPatch\n",
        "\nInvoke-HostCorePatch -Check\n",
        "\nInvoke-NativeStartupPatch -Check\n",
        "-DNARWHAL_HOST_CORE_ARCHIVE=",
        "NARWHAL3D_NATIVE_STARTUP",
    ] {
        assert!(script.contains(missing), "expected {missing}");
        assert!(
            admit(&script.replacen(missing, "", 1)).is_err(),
            "mutation survived: {missing}"
        );
    }
    let swapped = script
        .replacen("\nInvoke-HostCorePatch\n", "\n__TMP_HOST_CORE__\n", 1)
        .replacen(
            "\nInvoke-NativeStartupPatch\n",
            "\nInvoke-HostCorePatch\n",
            1,
        )
        .replacen("\n__TMP_HOST_CORE__\n", "\nInvoke-NativeStartupPatch\n", 1);
    assert_ne!(swapped, script);
    assert!(
        admit(&swapped).is_err(),
        "swapped host_core/native_startup patch order must be rejected"
    );
}

#[test]
fn windows_host_core_provenance_inputs_match_linux_build_script() {
    let root = source_root();
    let win = fs::read_to_string(root.join("scripts/build_windows_blender_engineering.ps1"))
        .unwrap()
        .replace("\r\n", "\n");
    let linux = fs::read_to_string(root.join("scripts/build_blender_linux.sh"))
        .unwrap()
        .replace("\r\n", "\n");

    let win_inputs = extract_quoted_block(&win, "$HostCoreInputPaths = @(", "\n)");
    let linux_inputs: Vec<String> = extract_quoted_block(&linux, "HOST_CORE_INPUTS=(", "\n)")
        .into_iter()
        .map(|entry| {
            entry
                .strip_prefix("$ROOT_DIR/")
                .unwrap_or_else(|| panic!("unexpected Linux host_core input: {entry}"))
                .to_owned()
        })
        .collect();

    assert!(
        !linux_inputs.is_empty(),
        "Linux HOST_CORE_INPUTS must not be empty"
    );
    assert_eq!(
        win_inputs, linux_inputs,
        "Windows $HostCoreInputPaths must match Linux HOST_CORE_INPUTS exactly"
    );
    for rel in &win_inputs {
        assert!(
            root.join(rel).is_file(),
            "provenance input missing on disk: {rel}"
        );
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("{prefix}_{}_{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compile_patcher(src: &Path, out: &Path) {
    let rustup_ok = Command::new("rustup")
        .args(["run", "1.95.0", "rustc", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let output = if rustup_ok {
        Command::new("rustup")
            .args(["run", "1.95.0", "rustc", "--edition", "2024"])
            .arg(src)
            .arg("-o")
            .arg(out)
            .output()
            .expect("invoke rustup rustc")
    } else {
        Command::new("rustc")
            .args(["--edition", "2024"])
            .arg(src)
            .arg("-o")
            .arg(out)
            .output()
            .expect("invoke rustc")
    };
    assert!(
        output.status.success(),
        "failed to compile {}: {}",
        src.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn windows_host_core_and_native_startup_patchers_compose_on_fixture() {
    let root = source_root();
    let tmp = TempDir::new("narwhal_win_patchers");
    let suffix = env::consts::EXE_SUFFIX;
    let host_bin = tmp.0.join(format!("apply_host_core{suffix}"));
    let startup_bin = tmp.0.join(format!("apply_native_startup{suffix}"));
    compile_patcher(&root.join("blender_patches/apply_host_core.rs"), &host_bin);
    compile_patcher(
        &root.join("blender_patches/apply_native_startup.rs"),
        &startup_bin,
    );

    let sb = tmp.0.join("source/blender");
    fs::create_dir_all(sb.join("windowmanager/intern")).unwrap();
    fs::create_dir_all(tmp.0.join("source/creator")).unwrap();
    let fixture_files = [
        (
            "source/blender/windowmanager/intern/wm_event_system.cc",
            "#include \"WM_api.hh\"\nvoid wm_event_do_handlers(bContext *C)\n{\n}\n      CTX_wm_window_set(C, &win);\n\n#ifdef WITH_XR_OPENXR\n      if (event->type == EVT_XR_ACTION) {\n",
        ),
        (
            "source/blender/windowmanager/intern/wm_files.cc",
            "#include \"WM_api.hh\"\nbool WM_file_read(bContext *C,\n                  const char *filepath,\n                  const bool use_scripts_autoexec_check,\n                  ReportList *reports)\n{\n}\nvoid wm_homefile_read_ex(bContext *C,\n                         const wmHomeFileRead_Params *params_homefile,\n                         ReportList *reports,\n                         wmFileReadPost_Params **r_params_file_read_post)\n{\n}\n",
        ),
        (
            "source/blender/windowmanager/intern/wm_window.cc",
            "#include \"WM_api.hh\"\nvoid wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n}\nvoid wm_window_close(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n}\n",
        ),
        (
            "source/blender/windowmanager/intern/wm.cc",
            "#include \"WM_api.hh\"\nvoid wm_close_and_free(bContext *C, wmWindowManager *wm)\n{\n}\n",
        ),
        (
            "source/blender/windowmanager/intern/wm_init_exit.cc",
            "#include \"WM_api.hh\"\nvoid WM_init(bContext *C, int argc, const char **argv)\n{\n  wm_homefile_read_ex(C, &read_homefile_params, nullptr, &params_file_read_post);\n  BLT_lang_set(nullptr);\n}\nvoid WM_exit_ex(bContext *C, const bool do_python_exit, const bool do_user_exit_actions)\n{\n}\nvoid WM_exit(bContext *C, const int exit_code)\n{\n}\n",
        ),
        (
            "source/blender/windowmanager/WM_api.hh",
            "void WM_exit(bContext *C, int exit_code) ATTR_NORETURN;\n",
        ),
        (
            "source/blender/windowmanager/CMakeLists.txt",
            "set(SRC\n  intern/wm_event_system.cc\n  intern/wm_files.cc\n  intern/wm_init_exit.cc\n)\nblender_add_lib_nolist(bf_windowmanager \"${SRC}\" \"${INC}\" \"${INC_SYS}\" \"${LIB}\")\n",
        ),
        (
            "source/creator/symbols_unix.map",
            "{\nglobal:\n  /* Essential symbols for the program to start and exit. */\nlocal:\n  *;\n};\n",
        ),
    ];
    for (rel, content) in fixture_files {
        fs::write(tmp.0.join(rel), content).unwrap();
    }

    let run = |bin: &Path, check: bool| {
        let mut cmd = Command::new(bin);
        cmd.arg(&sb);
        if check {
            cmd.arg("--check");
        }
        cmd.output().expect("run patcher")
    };

    let out = run(&host_bin, false);
    assert!(
        out.status.success(),
        "apply_host_core failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(run(&host_bin, true).status.success());
    // Mutation RED: skipping apply_native_startup must fail --check.
    assert!(
        !run(&startup_bin, true).status.success(),
        "apply_native_startup --check must fail before apply"
    );
    let out = run(&startup_bin, false);
    assert!(
        out.status.success(),
        "apply_native_startup failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(run(&startup_bin, true).status.success());
    assert!(run(&host_bin, true).status.success());
}
