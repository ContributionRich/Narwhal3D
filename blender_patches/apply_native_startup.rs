//! Native startup hook (#218, blocker A6). Argument is Blender's source/blender directory.
//! Compile with rustc --edition 2024; no external crates or Python required.
//!
//! Installs `WM_narwhal_native_startup` (native/host_core/host/wm_narwhal_startup.cc) and
//! calls it in `WM_init` right after the startup file is read and before Python starts.
//! The hook's profile and admission live in the host_core Rust archive, so this patch
//! requires the host_core patch (its ABI header) and refuses without it.
use std::{
    env, fs,
    path::{Path, PathBuf},
};
const SHIM: &str = include_str!("../native/host_core/host/wm_narwhal_startup.cc");
const HEADER: &str = include_str!("../native/host_core/host/WM_narwhal_startup.hh");
const ABI: &str = include_str!("../native/host_core/include/host_core.h");
const INIT: &str = "windowmanager/intern/wm_init_exit.cc";
const CMAKE: &str = "windowmanager/CMakeLists.txt";
const ABI_HEADER: &str = "windowmanager/narwhal_host_core_abi.h";
const CALL_ANCHOR: &str =
    "  wm_homefile_read_ex(C, &read_homefile_params, nullptr, &params_file_read_post);\n";
const CALL: &str = "WM_narwhal_native_startup(";
fn edits() -> [(&'static str, &'static str, String); 3] {
    [
        (
            INIT,
            "#include \"WM_api.hh\"\n",
            "#include \"WM_api.hh\"\n#include \"WM_narwhal_startup.hh\"\n".into(),
        ),
        (
            INIT,
            CALL_ANCHOR,
            format!(
                "{CALL_ANCHOR}\n  /* NARWHAL_NATIVE_STARTUP_V1: the application's first-session state, before Python. */\n  WM_narwhal_native_startup(CTX_data_main(C));\n"
            ),
        ),
        (
            CMAKE,
            "  intern/wm_init_exit.cc\n",
            "  intern/wm_init_exit.cc\n  intern/wm_narwhal_startup.cc\n  WM_narwhal_startup.hh\n"
                .into(),
        ),
    ]
}
fn regular(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!("not a regular source: {}", path.display()));
    }
    Ok(())
}
fn plan(root: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let abi = root.join(ABI_HEADER);
    if fs::symlink_metadata(&abi).is_err() {
        return Err(format!(
            "native startup requires the host_core patch first: missing {ABI_HEADER}"
        ));
    }
    regular(&abi)?;
    if fs::read_to_string(&abi).map_err(|e| e.to_string())? != ABI {
        return Err(format!(
            "host_core ABI header differs from this tree: {ABI_HEADER}"
        ));
    }
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    for (relative, old, new) in edits() {
        let path = root.join(relative);
        if !files.iter().any(|(p, _)| p == &path) {
            regular(&path)?;
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            files.push((path.clone(), text));
        }
        let text = &mut files.iter_mut().find(|(p, _)| p == &path).unwrap().1;
        if text.matches(new.as_str()).count() == 1 {
            // Installed: the anchor must not appear again outside the installed block.
            if text.replacen(new.as_str(), "", 1).contains(old) {
                return Err(format!("duplicate anchor: {relative}: {old}"));
            }
            continue;
        }
        if text.matches(old).count() != 1 {
            return Err(format!(
                "missing, changed or ambiguous anchor: {relative}: {}",
                old.trim_end()
            ));
        }
        *text = text.replacen(old, &new, 1);
    }
    let init = &files.iter().find(|(p, _)| p.ends_with(INIT)).unwrap().1;
    if init.matches(CALL).count() != 1 {
        return Err(format!("changed or duplicate startup call: {INIT}"));
    }
    for (relative, text) in [
        ("windowmanager/intern/wm_narwhal_startup.cc", SHIM),
        ("windowmanager/WM_narwhal_startup.hh", HEADER),
    ] {
        let path = root.join(relative);
        if fs::symlink_metadata(&path).is_ok() {
            regular(&path)?;
        }
        files.push((path, text.into()));
    }
    Ok(files)
}
fn apply(root: &Path, check: bool) -> Result<(), String> {
    // Validate every anchor before changing any file.
    let files = plan(root)?;
    for (path, text) in &files {
        if check && fs::read_to_string(path).ok().as_deref() != Some(text) {
            return Err(format!(
                "native startup patch missing or changed: {}",
                path.display()
            ));
        }
    }
    if !check {
        for (path, text) in files {
            if fs::read_to_string(&path).ok().as_deref() != Some(&text) {
                fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
    }
    Ok(())
}
fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() || args.len() > 2 || args.len() == 2 && args[1] != "--check" {
        eprintln!("usage: apply_native_startup SOURCE/source/blender [--check]");
        std::process::exit(2);
    }
    if let Err(e) = apply(Path::new(&args[0]), args.len() == 2) {
        eprintln!("native startup: {e}");
        std::process::exit(1);
    }
    println!("native startup patch: OK");
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    // The host_core patch edits the same two files around these anchors.
    const HOST_INCLUDE: (&str, &str) = (
        "#include \"WM_api.hh\"",
        "#include \"WM_narwhal_host_core.hh\"\n#include \"WM_api.hh\"",
    );
    const HOST_CMAKE: (&str, &str) = (
        "  intern/wm_event_system.cc\n",
        "  intern/wm_event_system.cc\n  intern/wm_narwhal_host_core.cc\n  WM_narwhal_host_core.hh\n  narwhal_host_core_abi.h\n",
    );
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = env::temp_dir().join(format!(
                "native-startup-patcher-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("windowmanager/intern")).unwrap();
            fs::write(
                root.join(INIT),
                format!(
                    "#include \"BKE_context.hh\"\n#include \"WM_api.hh\"\n#include \"WM_types.hh\"\nvoid WM_init(bContext *C, int argc, const char **argv)\n{{\n{CALL_ANCHOR}\n  BLT_lang_set(nullptr);\n}}\n"
                ),
            )
            .unwrap();
            fs::write(
                root.join(CMAKE),
                "set(SRC\n  intern/wm_event_system.cc\n  intern/wm_init_exit.cc\n)\n",
            )
            .unwrap();
            fs::write(root.join(ABI_HEADER), ABI).unwrap();
            Self(root)
        }
        fn read(&self, relative: &str) -> String {
            fs::read_to_string(self.0.join(relative)).unwrap()
        }
        fn edit(&self, relative: &str, old: &str, new: &str) {
            let text = self.read(relative);
            assert!(text.contains(old), "{old}");
            fs::write(self.0.join(relative), text.replacen(old, new, 1)).unwrap();
        }
        fn host_core(&self) {
            self.edit(INIT, HOST_INCLUDE.0, HOST_INCLUDE.1);
            self.edit(CMAKE, HOST_CMAKE.0, HOST_CMAKE.1);
        }
        fn snapshot(&self) -> Vec<(String, Option<String>)> {
            [
                INIT,
                CMAKE,
                "windowmanager/intern/wm_narwhal_startup.cc",
                "windowmanager/WM_narwhal_startup.hh",
            ]
            .iter()
            .map(|r| (r.to_string(), fs::read_to_string(self.0.join(r)).ok()))
            .collect()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn idempotence_and_check() {
        let f = Fixture::new();
        assert!(apply(&f.0, true).is_err());
        apply(&f.0, false).unwrap();
        let first = f.snapshot();
        apply(&f.0, true).unwrap();
        apply(&f.0, false).unwrap();
        assert_eq!(first, f.snapshot());
        assert_eq!(f.read("windowmanager/intern/wm_narwhal_startup.cc"), SHIM);
        assert_eq!(f.read("windowmanager/WM_narwhal_startup.hh"), HEADER);
    }
    #[test]
    fn hook_runs_after_the_startup_read_and_before_the_rest_of_init() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let init = f.read(INIT);
        let read = init.find(CALL_ANCHOR).unwrap();
        let call = init
            .find("WM_narwhal_native_startup(CTX_data_main(C));")
            .unwrap();
        let next = init.find("BLT_lang_set(nullptr);").unwrap();
        assert!(read < call && call < next);
        assert_eq!(init.matches(CALL).count(), 1);
        assert!(init.contains("#include \"WM_api.hh\"\n#include \"WM_narwhal_startup.hh\"\n"));
        let cmake = f.read(CMAKE);
        assert!(cmake.contains("  intern/wm_narwhal_startup.cc\n  WM_narwhal_startup.hh\n"));
    }
    #[test]
    fn composes_with_host_core_in_either_order() {
        for host_first in [true, false] {
            let f = Fixture::new();
            if host_first {
                f.host_core();
                apply(&f.0, false).unwrap();
            } else {
                apply(&f.0, false).unwrap();
                f.host_core();
            }
            apply(&f.0, true).unwrap();
            let init = f.read(INIT);
            assert_eq!(init.matches(HOST_INCLUDE.1).count(), 1);
            assert_eq!(init.matches("#include \"WM_api.hh\"").count(), 1);
            assert_eq!(f.read(CMAKE).matches(HOST_CMAKE.1).count(), 1);
        }
    }
    #[test]
    fn requires_the_exact_host_core_abi_header() {
        let f = Fixture::new();
        fs::remove_file(f.0.join(ABI_HEADER)).unwrap();
        let before = f.snapshot();
        let error = apply(&f.0, false).unwrap_err();
        assert!(
            error.contains("requires the host_core patch first"),
            "{error}"
        );
        assert_eq!(before, f.snapshot());
        fs::write(f.0.join(ABI_HEADER), format!("{ABI}// stale\n")).unwrap();
        assert!(
            apply(&f.0, false)
                .unwrap_err()
                .contains("ABI header differs")
        );
        assert_eq!(before, f.snapshot());
    }
    #[test]
    fn missing_or_duplicate_anchor_is_refused_before_any_write() {
        for (relative, old) in [
            (INIT, CALL_ANCHOR),
            (INIT, "#include \"WM_api.hh\"\n"),
            (CMAKE, "  intern/wm_init_exit.cc\n"),
        ] {
            for duplicate in [false, true] {
                let f = Fixture::new();
                let replacement = if duplicate {
                    format!("{old}{old}")
                } else {
                    String::new()
                };
                f.edit(relative, old, &replacement);
                let before = f.snapshot();
                assert!(apply(&f.0, false).is_err(), "{relative} {old} {duplicate}");
                assert_eq!(before, f.snapshot());
            }
        }
    }
    #[test]
    fn stray_call_and_mutated_copies_are_rejected() {
        let f = Fixture::new();
        f.edit(
            INIT,
            "  BLT_lang_set",
            "  WM_narwhal_native_startup(nullptr);\n  BLT_lang_set",
        );
        let before = f.snapshot();
        assert!(apply(&f.0, false).is_err());
        assert_eq!(before, f.snapshot());
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let shim = f.0.join("windowmanager/intern/wm_narwhal_startup.cc");
        fs::write(&shim, format!("{SHIM}// mutated\n")).unwrap();
        assert!(
            apply(&f.0, true)
                .unwrap_err()
                .contains("missing or changed")
        );
        apply(&f.0, false).unwrap();
        assert_eq!(fs::read_to_string(&shim).unwrap(), SHIM);
        // A second installed call is never accepted as installed.
        let init = f.read(INIT);
        fs::write(
            f.0.join(INIT),
            format!("{init}  WM_narwhal_native_startup(CTX_data_main(C));\n"),
        )
        .unwrap();
        assert!(apply(&f.0, true).is_err());
    }
}
