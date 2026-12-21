// SPDX-License-Identifier: GPL-3.0-or-later
// Linux-only test interposer: observe real fsync calls without replacing successful I/O.
use std::ffi::{c_char, c_int, c_void};
use std::io::Write;
extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn __errno_location() -> *mut c_int;
}
#[no_mangle]
pub unsafe extern "C" fn fsync(fd: c_int) -> c_int {
    let real: unsafe extern "C" fn(c_int) -> c_int =
        std::mem::transmute(dlsym(-1isize as *mut c_void, c"fsync".as_ptr()));
    let path = std::fs::read_link(format!("/proc/self/fd/{fd}"));
    if let (Ok(path), Ok(folder), Ok(log)) = (
        path,
        std::env::var("NARWHAL_SYNC_FOLDER"),
        std::env::var("NARWHAL_SYNC_LOG"),
    ) {
        if path.starts_with(&folder) {
            if let Ok(mut out) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
            {
                let _ = writeln!(out, "{}", path.display());
            }
            if std::env::var_os("NARWHAL_SYNC_FAIL_DIRECTORY").is_some()
                && path == std::path::Path::new(&folder)
            {
                *__errno_location() = 5; // EIO
                return -1;
            }
        }
    }
    real(fd)
}

#[no_mangle]
pub unsafe extern "C" fn rename(source: *const c_char, target: *const c_char) -> c_int {
    let real: unsafe extern "C" fn(*const c_char, *const c_char) -> c_int =
        std::mem::transmute(dlsym(-1isize as *mut c_void, c"rename".as_ptr()));
    let result = real(source, target);
    if result == 0 {
        if let (Ok(folder), Ok(log)) = (
            std::env::var("NARWHAL_SYNC_FOLDER"),
            std::env::var("NARWHAL_SYNC_LOG"),
        ) {
            let target = std::ffi::CStr::from_ptr(target).to_string_lossy();
            if std::path::Path::new(target.as_ref()).starts_with(folder) {
                if let Ok(mut out) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(log)
                {
                    let _ = writeln!(out, "rename:{target}");
                }
            }
        }
    }
    result
}
