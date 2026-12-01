//! Windows console policy only; never use SW_HIDE (it would hide graphical UI).
use std::process::Command;

pub fn configure(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explicit developer opt-in; stderr remains piped for readiness in either mode.
        let flags = console_flags(std::env::var_os("NARWHAL3D_DEBUG_CONSOLE").as_deref());
        command.creation_flags(flags);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn console_flags(debug: Option<&std::ffi::OsStr>) -> u32 {
    if debug == Some(std::ffi::OsStr::new("1")) {
        0x0000_0010 // CREATE_NEW_CONSOLE
    } else {
        0x0800_0000 // CREATE_NO_WINDOW
    }
}

#[cfg(windows)]
pub fn diagnostics(kind: &str) -> Result<(std::fs::File, std::path::PathBuf), String> {
    let directory = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Narwhal3D")
        .join("logs");
    std::fs::create_dir_all(&directory).map_err(|e| {
        format!(
            "Could not create diagnostics directory {}: {e}",
            directory.display()
        )
    })?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = directory.join(format!("{kind}-{}-{stamp}.log", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("Could not open diagnostics {}: {e}", path.display()))?;
    Ok((file, path))
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_console_policy_requires_explicit_debug_opt_in() {
        assert_eq!(super::console_flags(None), 0x0800_0000);
        assert_eq!(
            super::console_flags(Some(std::ffi::OsStr::new("0"))),
            0x0800_0000
        );
        assert_eq!(
            super::console_flags(Some(std::ffi::OsStr::new("1"))),
            0x0000_0010
        );
    }
    #[test]
    fn producers_keep_console_policy_and_monitoring() {
        let outer = include_str!("../../../packaging/windows/portable/src/main.rs");
        assert!(outer.starts_with("#![cfg_attr(windows, windows_subsystem = \"windows\")]"));
        let source = include_str!("main.rs");
        assert!(source.starts_with("#![cfg_attr(windows, windows_subsystem = \"windows\")]"));
        let preflight = source
            .split("fn preflight(")
            .nth(1)
            .unwrap()
            .split("fn spawn_runtime(")
            .next()
            .unwrap();
        assert!(preflight.contains("child_process::configure(&mut command)"));
        assert!(preflight.contains(".output()"));
        assert!(preflight.contains("output.status.success()"));
        let runtime = source
            .split("fn spawn_runtime(")
            .nth(1)
            .unwrap()
            .split("impl WelcomeApp")
            .next()
            .unwrap();
        assert!(runtime.contains("child_process::configure(&mut command)"));
        assert!(runtime.contains(".stderr(Stdio::piped())"));
        assert!(runtime.contains("readiness.observe(&line)"));
        assert!(runtime.contains("writeln!(diagnostics"));
        assert!(runtime.contains("command.stdout(stdout)"));
    }

    // Runs in a separate test process so the child's actual console attachment is measured.
    #[cfg(windows)]
    #[test]
    fn console_probe_child() {
        if std::env::var_os("NARWHAL_CONSOLE_PROBE").is_none() {
            return;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetConsoleWindow() -> *mut std::ffi::c_void;
        }
        assert!(
            unsafe { GetConsoleWindow() }.is_null(),
            "child acquired a console"
        );
        eprintln!("readiness-and-diagnostics-probe");
    }

    #[cfg(windows)]
    #[test]
    fn windows_child_has_no_console_and_retains_stderr() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "child_process::tests::console_probe_child",
                "--nocapture",
            ])
            .env("NARWHAL_CONSOLE_PROBE", "1")
            .env_remove("NARWHAL3D_DEBUG_CONSOLE");
        super::configure(&mut command);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("readiness-and-diagnostics-probe"));
    }
}
