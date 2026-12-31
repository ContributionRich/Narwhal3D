// SPDX-License-Identifier: GPL-3.0-or-later
//! `Narwhal3D.exe`, the top of the Windows portable ZIP. It does exactly what the
//! compatibility script `Narwhal3D.cmd` does (`windows_exact::LAUNCHER_TEXT`):
//!
//! `app\runtime\windows-x86_64\bin\narwhal-welcome.exe --launch --root <here>\app -- ARGS`
//!
//! with the inherited environment and working folder (the script sets neither), and waits
//! for it. The welcome runs the host's preflight and then supervises `narwhal-host.exe`;
//! starting the host directly would skip both. A GUI-subsystem program, so no console
//! window appears; a missing or unstartable welcome is shown in an error dialog.
#![cfg_attr(windows, windows_subsystem = "windows")]
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// `windows_exact::PORTABLE_EXE_MARKER`: verify-exact refuses a top-level exe without it.
pub const MARKER: &str = "narwhal3d-portable-launcher 1";
/// Below the package folder, as in `windows_exact::WELCOME`.
const WELCOME: [&str; 5] = [
    "app",
    "runtime",
    "windows-x86_64",
    "bin",
    "narwhal-welcome.exe",
];

/// The program and arguments for a launcher at `exe` given the user's `args`.
fn plan(exe: &Path, args: impl IntoIterator<Item = OsString>) -> (PathBuf, Vec<OsString>) {
    let root = exe.parent().unwrap_or(Path::new("."));
    let welcome = WELCOME.iter().fold(root.to_path_buf(), |p, c| p.join(c));
    let mut argv: Vec<OsString> = vec![
        "--launch".into(),
        "--root".into(),
        root.join("app").into_os_string(),
        "--".into(),
    ];
    argv.extend(args);
    (welcome, argv)
}

fn fail(message: &str) -> ! {
    let text = format!("{message}\n\nExtract the complete Narwhal 3D folder and run Narwhal3D.exe from it; keep the app folder beside it.\n\n({MARKER})");
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(
                hwnd: *mut core::ffi::c_void,
                text: *const u16,
                caption: *const u16,
                kind: u32,
            ) -> i32;
        }
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (body, title) = (wide(&text), wide("Narwhal 3D cannot start"));
        // MB_OK | MB_ICONERROR
        unsafe { MessageBoxW(core::ptr::null_mut(), body.as_ptr(), title.as_ptr(), 0x10) };
    }
    #[cfg(not(windows))]
    eprintln!("{text}");
    std::process::exit(1)
}

fn main() {
    let exe = std::env::current_exe()
        .unwrap_or_else(|e| fail(&format!("Cannot locate Narwhal3D.exe: {e}")));
    let (welcome, argv) = plan(&exe, std::env::args_os().skip(1));
    if !welcome.is_file() {
        fail(&format!(
            "The Narwhal 3D program files are missing:\n{}",
            welcome.display()
        ));
    }
    match std::process::Command::new(&welcome).args(&argv).status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => fail(&format!("Cannot start {}:\n{e}", welcome.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_starts_the_welcome_like_the_cmd_and_passes_every_argument_after_dashes() {
        let exe = Path::new("P").join("Narwhal3D.exe");
        let (program, argv) = plan(&exe, ["a b.3dm".into(), "--x".into()]);
        assert_eq!(
            program,
            Path::new("P/app/runtime/windows-x86_64/bin/narwhal-welcome.exe")
        );
        let expected: Vec<OsString> = ["--launch", "--root", "P/app", "--", "a b.3dm", "--x"]
            .iter()
            .map(OsString::from)
            .collect();
        assert_eq!(argv, expected);
    }

    #[test]
    fn the_welcome_path_matches_the_cmd_script() {
        // windows_exact::LAUNCHER_TEXT starts %~dp0app\runtime\windows-x86_64\bin\narwhal-welcome.exe
        assert_eq!(
            WELCOME.join("\\"),
            "app\\runtime\\windows-x86_64\\bin\\narwhal-welcome.exe"
        );
    }
}
