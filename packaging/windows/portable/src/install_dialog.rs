//! First-install location prompt (Windows only). Policy lives in `location`.
//!
//! Keyboard behaviour comes from the native dialogs: in the first prompt Enter
//! accepts the default location (default button), Esc cancels the install and Tab
//! moves through the buttons in visual order. The folder picker is the standard
//! Windows folder dialog; cancelling it returns to the first prompt.
use crate::cache::Cache;
use crate::location::{self, DriveKind, Existing, Facts, Verdict};
use std::ffi::c_void;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::{fs, io, ptr};
use windows_sys::core::GUID;
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
// GetDriveTypeW results (WinBase.h); kept local to avoid another windows-sys feature.
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Downloads, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86,
    FOLDERID_Windows, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDNO, IDYES, MB_DEFBUTTON1, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONQUESTION,
    MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_YESNO, MB_YESNOCANCEL,
};

const TITLE: &str = "Install Narwhal 3D";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn message(text: &str, style: u32) -> i32 {
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(text).as_ptr(),
            wide(TITLE).as_ptr(),
            style | MB_SETFOREGROUND,
        )
    }
}

/// Ask where to install. `Ok(None)` means the user cancelled: nothing was written.
pub fn choose(cache: &Cache, source: &Path) -> io::Result<Option<PathBuf>> {
    let default = crate::install::default_directory(cache);
    let launcher_bytes = fs::metadata(source)?.len();
    loop {
        let answer = message(
            &format!(
                "Narwhal 3D will be installed for your account in:\n\n{}\n\n\
                 Yes \u{2014} install here (Enter)\n\
                 No \u{2014} choose another folder\u{2026}\n\
                 Cancel \u{2014} do not install (Esc)",
                default.display()
            ),
            MB_YESNOCANCEL | MB_ICONQUESTION | MB_DEFBUTTON1,
        );
        match answer {
            IDYES => return Ok(Some(default)),
            IDNO => {}
            // IDCANCEL (Esc, Cancel, close box) and a failed dialog (0) both cancel.
            _ => return Ok(None),
        }
        // Picker cancelled: back to the first prompt.
        while let Some(picked) = pick_folder()? {
            let candidate = match location::resolve(&picked.to_string_lossy()) {
                Ok(candidate) => candidate,
                Err(text) => {
                    message(&text, MB_OK | MB_ICONERROR);
                    continue;
                }
            };
            let facts = gather(cache, source, &picked, &candidate, launcher_bytes)?;
            match location::assess(&facts) {
                Verdict::Accept => return Ok(Some(PathBuf::from(candidate))),
                Verdict::Confirm(text) => {
                    if message(&text, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES {
                        return Ok(Some(PathBuf::from(candidate)));
                    }
                }
                Verdict::Refuse(text) => {
                    message(&text, MB_OK | MB_ICONERROR);
                }
            }
        }
    }
}

fn gather(
    cache: &Cache,
    source: &Path,
    picked: &Path,
    candidate: &str,
    launcher_bytes: u64,
) -> io::Result<Facts> {
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let mut forbidden = vec![
        (text(&std::env::temp_dir()), "the temporary folder"),
        (text(cache.root()), "the launcher's private cache"),
    ];
    if let Ok(downloads) = crate::windows::known_folder(&FOLDERID_Downloads) {
        forbidden.push((text(&downloads), "your Downloads folder"));
    }
    if let Some(parent) = fs::canonicalize(source)?.parent() {
        forbidden.push((text(parent), "the folder the downloaded launcher runs from"));
    }
    let per_machine = [
        FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86,
        FOLDERID_Windows,
        FOLDERID_ProgramData,
    ]
    .iter()
    .filter_map(|id| crate::windows::known_folder(id).ok())
    .map(|p| text(&p))
    .collect();
    let candidate_path = Path::new(candidate);
    let existing = match fs::symlink_metadata(candidate_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Existing::Absent,
        Err(e) => return Err(e),
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {
            match fs::symlink_metadata(candidate_path.join(crate::install::LAUNCHER)) {
                Ok(launcher) if launcher.is_file() => Existing::OurInstall,
                _ => Existing::Unrelated,
            }
        }
        Ok(_) => Existing::Unrelated,
    };
    // The install directory is created inside `picked` (or is `picked` itself),
    // so probe creation there with the current, unelevated token.
    let probe_parent = if candidate_path == picked {
        picked.parent().unwrap_or(picked)
    } else {
        picked
    };
    let probe = probe_parent.join(format!(".narwhal-probe-{}", std::process::id()));
    let writable = fs::create_dir(&probe).is_ok() && fs::remove_dir(&probe).is_ok();
    let free_bytes = fs2::available_space(probe_parent).unwrap_or(0);
    Ok(Facts {
        candidate: candidate.to_string(),
        forbidden,
        per_machine,
        existing,
        writable,
        free_bytes,
        launcher_bytes,
        drive: drive_kind(candidate),
    })
}

fn drive_kind(candidate: &str) -> DriveKind {
    let Some(normal) = location::normalize(candidate) else {
        return DriveKind::Unknown;
    };
    if normal.starts_with("\\\\") {
        return DriveKind::Remote;
    }
    let root: Vec<u16> = format!("{}\\", &normal[..2])
        .encode_utf16()
        .chain(Some(0))
        .collect();
    match unsafe { GetDriveTypeW(root.as_ptr()) } {
        DRIVE_FIXED => DriveKind::Fixed,
        DRIVE_REMOTE => DriveKind::Remote,
        DRIVE_REMOVABLE => DriveKind::Removable,
        _ => DriveKind::Unknown,
    }
}

// IFileOpenDialog through its vtable (windows-sys exposes no COM interfaces).
const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_IFILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const ERROR_CANCELLED_HRESULT: i32 = 0x800704C7u32 as i32;

unsafe fn slot(obj: *mut c_void, index: usize) -> usize {
    let table = *(obj as *const *const usize);
    *table.add(index)
}
unsafe fn release(obj: *mut c_void) {
    let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(slot(obj, 2));
    f(obj);
}

/// Standard folder picker. `Ok(None)` when the user cancels it.
fn pick_folder() -> io::Result<Option<PathBuf>> {
    unsafe {
        let init = CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let result = pick_folder_com();
        if init >= 0 {
            CoUninitialize();
        }
        result
    }
}

unsafe fn pick_folder_com() -> io::Result<Option<PathBuf>> {
    let check = |hr: i32, what: &str| {
        if hr < 0 {
            Err(io::Error::other(format!("{what} failed: {hr:#x}")))
        } else {
            Ok(())
        }
    };
    let mut dialog: *mut c_void = ptr::null_mut();
    check(
        CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IFILE_OPEN_DIALOG,
            &mut dialog,
        ),
        "folder dialog creation",
    )?;
    let result = (|| {
        // IFileDialog: GetOptions 10, SetOptions 9, SetTitle 17, Show 3, GetResult 20.
        let get_options: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 =
            std::mem::transmute(slot(dialog, 10));
        let mut options = 0u32;
        check(get_options(dialog, &mut options), "folder dialog options")?;
        let set_options: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
            std::mem::transmute(slot(dialog, 9));
        check(
            set_options(
                dialog,
                options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
            ),
            "folder dialog options",
        )?;
        let set_title: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
            std::mem::transmute(slot(dialog, 17));
        let title = wide("Choose where to install Narwhal 3D");
        let _ = set_title(dialog, title.as_ptr());
        let show: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
            std::mem::transmute(slot(dialog, 3));
        let shown = show(dialog, ptr::null_mut());
        if shown == ERROR_CANCELLED_HRESULT {
            return Ok(None);
        }
        check(shown, "folder dialog")?;
        let get_result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(slot(dialog, 20));
        let mut item: *mut c_void = ptr::null_mut();
        check(get_result(dialog, &mut item), "folder dialog result")?;
        // IShellItem::GetDisplayName is slot 5.
        let display: unsafe extern "system" fn(*mut c_void, i32, *mut *mut u16) -> i32 =
            std::mem::transmute(slot(item, 5));
        let mut name: *mut u16 = ptr::null_mut();
        let hr = display(item, SIGDN_FILESYSPATH, &mut name);
        release(item);
        check(hr, "folder path")?;
        let mut length = 0;
        while *name.add(length) != 0 {
            length += 1;
        }
        let path = std::ffi::OsString::from_wide(std::slice::from_raw_parts(name, length));
        CoTaskMemFree(name.cast());
        Ok(Some(PathBuf::from(path)))
    })();
    release(dialog);
    result
}
