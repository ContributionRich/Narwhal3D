// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows only: the per-user registry (for [`crate::assoc`]) and the Start-menu shortcut,
//! through the Win32 registry functions and the Shell's `IShellLinkW`.
#![cfg(windows)]
use core::ffi::c_void;
use std::path::Path;

type Hkey = *mut c_void;
const HKEY_CURRENT_USER: Hkey = 0x8000_0001_usize as Hkey;
const KEY_ALL_ACCESS: u32 = 0xF003F;
const REG_SZ: u32 = 1;

#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(
        k: Hkey,
        sub: *const u16,
        r: u32,
        class: *mut u16,
        opt: u32,
        sam: u32,
        sa: *mut c_void,
        out: *mut Hkey,
        disp: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(k: Hkey, sub: *const u16, opt: u32, sam: u32, out: *mut Hkey) -> i32;
    fn RegSetValueExW(k: Hkey, name: *const u16, r: u32, ty: u32, data: *const u8, n: u32) -> i32;
    fn RegQueryValueExW(
        k: Hkey,
        name: *const u16,
        r: *mut u32,
        ty: *mut u32,
        data: *mut u8,
        n: *mut u32,
    ) -> i32;
    fn RegDeleteValueW(k: Hkey, name: *const u16) -> i32;
    fn RegDeleteTreeW(k: Hkey, sub: *const u16) -> i32;
    fn RegDeleteKeyW(k: Hkey, sub: *const u16) -> i32;
    fn RegQueryInfoKeyW(
        k: Hkey,
        class: *mut u16,
        nclass: *mut u32,
        r: *mut u32,
        subkeys: *mut u32,
        a: *mut u32,
        b: *mut u32,
        values: *mut u32,
        c: *mut u32,
        d: *mut u32,
        e: *mut u32,
        t: *mut c_void,
    ) -> i32;
    fn RegCloseKey(k: Hkey) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn name_ptr(name: &Option<Vec<u16>>) -> *const u16 {
    name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr())
}

struct Key(Hkey);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}
fn open(key: &str) -> Option<Key> {
    let mut h = std::ptr::null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            0,
            KEY_ALL_ACCESS,
            &mut h,
        )
    };
    (rc == 0).then_some(Key(h))
}

/// `HKEY_CURRENT_USER`.
pub struct CurrentUser;

impl crate::assoc::Registry for CurrentUser {
    fn get(&self, key: &str, name: Option<&str>) -> Option<String> {
        let k = open(key)?;
        let name = name.map(wide);
        let (mut ty, mut n) = (0u32, 0u32);
        let p = name_ptr(&name);
        let q = |buf: *mut u8, ty: &mut u32, n: &mut u32| unsafe {
            RegQueryValueExW(k.0, p, std::ptr::null_mut(), ty, buf, n)
        };
        if q(std::ptr::null_mut(), &mut ty, &mut n) != 0 || ty != REG_SZ {
            return None;
        }
        let mut buf = vec![0u16; (n as usize).div_ceil(2)];
        if q(buf.as_mut_ptr().cast(), &mut ty, &mut n) != 0 {
            return None;
        }
        buf.truncate(n as usize / 2);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        Some(String::from_utf16_lossy(&buf))
    }
    fn set(&mut self, key: &str, name: Option<&str>, value: &str) -> Result<(), String> {
        let mut h = std::ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(key).as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                KEY_ALL_ACCESS,
                std::ptr::null_mut(),
                &mut h,
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(format!("registry {key}: error {rc}"));
        }
        let k = Key(h);
        let data = wide(value);
        let name = name.map(wide);
        let rc = unsafe {
            RegSetValueExW(
                k.0,
                name_ptr(&name),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        (rc == 0)
            .then_some(())
            .ok_or_else(|| format!("registry {key}: error {rc}"))
    }
    fn delete_value(&mut self, key: &str, name: Option<&str>) {
        if let Some(k) = open(key) {
            let name = name.map(wide);
            unsafe { RegDeleteValueW(k.0, name_ptr(&name)) };
        }
    }
    fn delete_tree(&mut self, key: &str) {
        let w = wide(key);
        unsafe {
            RegDeleteTreeW(HKEY_CURRENT_USER, w.as_ptr());
            RegDeleteKeyW(HKEY_CURRENT_USER, w.as_ptr());
        }
    }
    fn delete_if_empty(&mut self, key: &str) {
        let Some(k) = open(key) else { return };
        let (mut subkeys, mut values) = (0u32, 0u32);
        let n = std::ptr::null_mut();
        let rc = unsafe {
            RegQueryInfoKeyW(
                k.0,
                std::ptr::null_mut(),
                n,
                n,
                &mut subkeys,
                n,
                n,
                &mut values,
                n,
                n,
                n,
                std::ptr::null_mut(),
            )
        };
        drop(k);
        if rc == 0 && subkeys == 0 && values == 0 {
            unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, wide(key).as_ptr()) };
        }
    }
}

#[link(name = "shell32")]
extern "system" {
    fn SHChangeNotify(event: i32, flags: u32, a: *const c_void, b: *const c_void);
}
/// Tells Explorer that file associations changed.
pub fn associations_changed() {
    unsafe { SHChangeNotify(0x0800_0000, 0, std::ptr::null(), std::ptr::null()) };
    // SHCNE_ASSOCCHANGED
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);
const SHELL: [u8; 8] = [0xC0, 0, 0, 0, 0, 0, 0, 0x46];
const CLSID_SHELL_LINK: Guid = Guid(0x0002_1401, 0, 0, SHELL);
const IID_ISHELL_LINK_W: Guid = Guid(0x0002_14F9, 0, 0, SHELL);
const IID_IPERSIST_FILE: Guid = Guid(0x0000_010B, 0, 0, SHELL);

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(r: *mut c_void, model: u32) -> i32;
    fn CoCreateInstance(
        c: *const Guid,
        outer: *mut c_void,
        ctx: u32,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> i32;
}

/// The `index`-th method of a COM object's interface table.
unsafe fn method<F: Copy>(obj: *mut c_void, index: usize) -> F {
    let table = *(obj as *const *const usize);
    std::mem::transmute_copy(&*table.add(index))
}
type Release = unsafe extern "system" fn(*mut c_void) -> u32;

/// Writes a shell shortcut `lnk` that starts `launch` (program, arguments, working folder).
pub fn create_shortcut(
    lnk: &Path,
    launch: &crate::launch::Launch,
    description: &str,
) -> Result<(), String> {
    let fail = |what: &str, hr: i32| Err(format!("shortcut {what}: 0x{:08x}", hr as u32));
    unsafe {
        CoInitializeEx(std::ptr::null_mut(), 2); // apartment-threaded; repeat calls are fine
        let mut link = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_SHELL_LINK,
            std::ptr::null_mut(),
            1,
            &IID_ISHELL_LINK_W,
            &mut link,
        );
        if hr < 0 {
            return fail("create", hr);
        }
        type SetStr = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
        type SetIcon = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;
        type Query = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
        type Save = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;
        let t = wide(&launch.exe.display().to_string());
        let dir = wide(&launch.dir.display().to_string());
        let mut hr = method::<SetStr>(link, 20)(link, t.as_ptr()); // SetPath
        if hr >= 0 {
            hr = method::<SetStr>(link, 11)(link, wide(&launch.args).as_ptr()); // SetArguments
        }
        if hr >= 0 {
            hr = method::<SetStr>(link, 9)(link, dir.as_ptr()); // SetWorkingDirectory
        }
        if hr >= 0 {
            hr = method::<SetStr>(link, 7)(link, wide(description).as_ptr()); // SetDescription
        }
        if hr >= 0 {
            hr = method::<SetIcon>(link, 17)(link, t.as_ptr(), 0); // SetIconLocation
        }
        let mut file = std::ptr::null_mut();
        if hr >= 0 {
            hr = method::<Query>(link, 0)(link, &IID_IPERSIST_FILE, &mut file);
        }
        if hr >= 0 {
            hr = method::<Save>(file, 6)(file, wide(&lnk.display().to_string()).as_ptr(), 1);
            method::<Release>(file, 2)(file);
        }
        method::<Release>(link, 2)(link);
        if hr < 0 {
            return fail("save", hr);
        }
    }
    Ok(())
}
