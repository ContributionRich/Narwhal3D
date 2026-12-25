// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal3d-setup.exe`: a self-contained, per-user Windows installer for the native host
//! bundle (native/narwhal_host_bundle/WINDOWS.md). The bundle is embedded at build time.
//!
//!   narwhal3d-setup.exe [/S] [/D=FOLDER]     install (default %LOCALAPPDATA%\Programs\Narwhal3D)
//!   FOLDER\uninstall.exe [/S]                remove every installed file, the folder, the
//!                                            Start-menu shortcut, the .3dm association
//!                                            and the Apps & Features entry
//!
//! Install adds a per-user Start-menu shortcut and a per-user `.3dm` association (the
//! default only when no other program has one; see `assoc`).
//!
//! No administrator rights, no runtime besides Windows itself. `/S` is silent (no message
//! box); the exit status reports success either way. Uninstall removes only the files it
//! installed: anything else the user put in the folder stays, and so does the folder.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod archive;
#[cfg_attr(not(windows), allow(dead_code))]
mod assoc;
mod files;
#[cfg_attr(not(windows), allow(dead_code))]
mod launch;
mod shell;

use std::path::{Path, PathBuf};

static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));
pub const UNINSTALLER: &str = "uninstall.exe";
const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Narwhal3D";
/// The folders install created for the Start-menu shortcut (see `files::missing_folders`).
#[cfg_attr(not(windows), allow(dead_code))]
const SHORTCUT_FOLDERS: &str = "shortcut-folders.txt";

struct Options {
    silent: bool,
    folder: Option<PathBuf>,
    uninstall: bool,
}

fn options() -> Result<Options, String> {
    let mut o = Options {
        silent: false,
        folder: None,
        uninstall: false,
    };
    for a in std::env::args().skip(1) {
        if a.eq_ignore_ascii_case("/S") {
            o.silent = true;
        } else if a.eq_ignore_ascii_case("/uninstall") {
            o.uninstall = true;
        } else if let Some(d) = a.strip_prefix("/D=") {
            o.folder = Some(PathBuf::from(d));
        } else {
            return Err(format!("unknown option {a:?}"));
        }
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if exe
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(UNINSTALLER))
    {
        o.uninstall = true;
    }
    Ok(o)
}

fn default_folder() -> Result<PathBuf, String> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    Ok(Path::new(&local).join("Programs").join("Narwhal3D"))
}

fn reg(args: &[&str]) -> Result<(), String> {
    let mut cmd = std::process::Command::new("reg.exe");
    cmd.args(args);
    hide_window(&mut cmd);
    let status = cmd.status().map_err(|e| format!("reg.exe: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("reg.exe {} failed", args[0]))
}

fn install(folder: &Path) -> Result<String, String> {
    let payload = archive::unpack(PAYLOAD)?;
    if payload.is_empty() {
        return Err("this setup was built without a payload".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let names: Vec<&str> = payload.iter().map(|(r, _)| r.as_str()).collect();
    let target = launch::for_payload(folder, &names)?;
    files::install(folder, &payload, &exe)?;
    let uninstall = format!("\"{}\"", folder.join(UNINSTALLER).display());
    let location = folder.display().to_string();
    let icon = target.exe.display().to_string();
    for (name, kind, value) in [
        ("DisplayName", "REG_SZ", "Narwhal3D"),
        ("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION")),
        ("UninstallString", "REG_SZ", uninstall.as_str()),
        ("QuietUninstallString", "REG_SZ", &format!("{uninstall} /S")),
        ("InstallLocation", "REG_SZ", location.as_str()),
        ("DisplayIcon", "REG_SZ", icon.as_str()),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
    ] {
        reg(&["add", KEY, "/v", name, "/t", kind, "/d", value, "/f"])?;
    }
    desktop_integration(folder, &target)?;
    Ok(format!("Narwhal3D was installed in {location}."))
}

fn uninstall(folder: &Path) -> Result<String, String> {
    let payload = archive::unpack(PAYLOAD)?;
    files::remove(folder, &payload)?;
    remove_desktop_integration(folder);
    // The entry may already be gone (a second run); that is not an error.
    let _ = reg(&["delete", KEY, "/f"]);
    // %LOCALAPPDATA%\Programs is made by the first per-user install; removed only if empty.
    let parent = default_folder()
        .ok()
        .filter(|d| d == folder)
        .and_then(|d| d.parent().map(Path::to_path_buf));
    remove_self_later(folder, parent.as_deref())?;
    Ok("Narwhal3D was removed.".into())
}

/// `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Narwhal3D.lnk`, the per-user Start menu.
#[cfg_attr(not(windows), allow(dead_code))]
fn shortcut() -> Option<PathBuf> {
    let roaming = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
    Some(
        Path::new(&roaming)
            .join(r"Microsoft\Windows\Start Menu\Programs")
            .join("Narwhal3D.lnk"),
    )
}

#[cfg(windows)]
fn desktop_integration(folder: &Path, target: &launch::Launch) -> Result<(), String> {
    let lnk = shortcut().ok_or("APPDATA is not set")?;
    let made = files::missing_folders(&lnk, Path::exists);
    if let Some(dir) = lnk.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // Recorded so uninstall removes exactly these again (innermost first), when empty.
    let list: String = made
        .iter()
        .rev()
        .map(|d| format!("{}\n", d.display()))
        .collect();
    std::fs::write(folder.join(SHORTCUT_FOLDERS), list).map_err(|e| e.to_string())?;
    shell::create_shortcut(&lnk, target, "Narwhal3D")?;
    let exe = target.exe.display().to_string();
    assoc::install(&mut shell::CurrentUser, &exe, &target.open_command())?;
    shell::associations_changed();
    Ok(())
}
#[cfg(not(windows))]
fn desktop_integration(_: &Path, _: &launch::Launch) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn remove_desktop_integration(folder: &Path) {
    if let Some(lnk) = shortcut() {
        let _ = std::fs::remove_file(lnk);
    }
    let list = folder.join(SHORTCUT_FOLDERS);
    for dir in std::fs::read_to_string(&list).unwrap_or_default().lines() {
        let _ = std::fs::remove_dir(dir); // only when empty
    }
    let _ = std::fs::remove_file(list);
    assoc::uninstall(&mut shell::CurrentUser);
    shell::associations_changed();
}
#[cfg(not(windows))]
fn remove_desktop_integration(_: &Path) {}

/// Windows cannot delete a running program, so a hidden `cmd.exe` deletes this uninstaller
/// and then the folder (only if empty) once it has exited.
#[cfg(windows)]
fn remove_self_later(folder: &Path, parent: Option<&Path>) -> Result<(), String> {
    let exe = folder.join(UNINSTALLER);
    let mut rmdir = format!("rmdir \"{}\" 2>nul", folder.display());
    if let Some(p) = parent {
        rmdir += &format!(" & rmdir \"{}\" 2>nul", p.display());
    }
    let script = format!(
        "for /l %i in (1,1,60) do @(del /f /q \"{0}\" 2>nul & if not exist \"{0}\" (({rmdir}) & exit /b 0) else ping -n 2 127.0.0.1 >nul)",
        exe.display()
    );
    let mut cmd = std::process::Command::new("cmd.exe");
    std::os::windows::process::CommandExt::raw_arg(&mut cmd, format!("/d /q /c \"{script}\""));
    hide_window(&mut cmd);
    // Not inside the folder: a working directory there would keep it from being removed.
    cmd.current_dir(std::env::temp_dir());
    cmd.spawn().map(|_| ()).map_err(|e| format!("cmd.exe: {e}"))
}
#[cfg(not(windows))]
fn remove_self_later(folder: &Path, _parent: Option<&Path>) -> Result<(), String> {
    files::remove_installed(folder, UNINSTALLER)
}

#[cfg(windows)]
fn hide_window(cmd: &mut std::process::Command) {
    std::os::windows::process::CommandExt::creation_flags(cmd, 0x0800_0000); // CREATE_NO_WINDOW
}
#[cfg(not(windows))]
fn hide_window(_: &mut std::process::Command) {}

#[cfg(windows)]
fn tell(text: &str, error: bool) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(w: *mut core::ffi::c_void, t: *const u16, c: *const u16, f: u32) -> i32;
    }
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (t, c) = (wide(text), wide("Narwhal3D Setup"));
    let flags = if error { 0x10 } else { 0x40 }; // MB_ICONERROR / MB_ICONINFORMATION
    unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), flags) };
}
#[cfg(not(windows))]
fn tell(text: &str, _: bool) {
    eprintln!("{text}");
}

fn main() {
    let o = match options() {
        Ok(o) => o,
        Err(e) => {
            tell(&e, true);
            std::process::exit(2)
        }
    };
    let result = (|| {
        if o.uninstall {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let folder = exe.parent().ok_or("no install folder")?.to_path_buf();
            uninstall(o.folder.as_deref().unwrap_or(&folder))
        } else {
            install(&o.folder.map_or_else(default_folder, Ok)?)
        }
    })();
    let ok = result.is_ok();
    if !o.silent || !ok {
        let text = result.unwrap_or_else(|e| format!("Narwhal3D Setup failed: {e}"));
        tell(&text, !ok);
    }
    std::process::exit(if ok { 0 } else { 1 });
}
