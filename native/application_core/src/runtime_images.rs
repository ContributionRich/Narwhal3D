//! SHA256 identity of the runtime binaries this process really loaded or would load.
//!
//! Stat fields only guard the cache; they are never part of the identity another process
//! compares. A replaced, removed or concurrently changed binary fails closed. This detects
//! replacement; it is not attestation against a malicious host or patched memory.
use crate::runtime_hash::digest_open;
use std::{
    collections::HashMap,
    fs::File,
    io,
    path::{Path, PathBuf},
};

pub(crate) const MAX_BINARY_HASHES: usize = 512;

/// `Io` keeps a missing/unreadable file distinguishable from a detected change.
#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    Io(String),
    Changed(String),
}
impl Failure {
    fn io(path: &Path, error: io::Error) -> Self {
        Self::Io(format!(
            "cannot inspect runtime binary {}: {error}",
            path.display()
        ))
    }
}

/// Device, inode, size, modification and metadata-change time. ctime and inode catch a
/// normal replacement even when size and modification time are preserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub modified: i128,
    pub changed: i128,
}

#[cfg(unix)]
fn stamp_of(data: &std::fs::Metadata) -> Stamp {
    use std::os::unix::fs::MetadataExt;
    let nanos = |seconds: i64, rest: i64| i128::from(seconds) * 1_000_000_000 + i128::from(rest);
    Stamp {
        device: data.dev(),
        inode: data.ino(),
        size: data.size(),
        modified: nanos(data.mtime(), data.mtime_nsec()),
        changed: nanos(data.ctime(), data.ctime_nsec()),
    }
}
#[cfg(unix)]
fn stamp_path(path: &Path) -> io::Result<Stamp> {
    Ok(stamp_of(&std::fs::metadata(path)?))
}
#[cfg(unix)]
fn stamp_file(file: &File) -> io::Result<Stamp> {
    Ok(stamp_of(&file.metadata()?))
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void};
    #[link(name = "System")]
    unsafe extern "C" {
        pub fn _dyld_image_count() -> u32;
        pub fn _dyld_get_image_name(index: u32) -> *const c_char;
        pub fn _dyld_get_image_header(index: u32) -> *const c_void;
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    pub struct BasicInfo {
        pub creation: i64,
        pub access: i64,
        pub write: i64,
        pub change: i64,
        pub attributes: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct FileInfo {
        pub attributes: u32,
        pub times: [u32; 6],
        pub volume: u32,
        pub size: [u32; 2],
        pub links: u32,
        pub index: [u32; 2],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetFileInformationByHandleEx(
            file: *mut c_void,
            class: i32,
            info: *mut c_void,
            size: u32,
        ) -> i32;
        pub fn GetFileInformationByHandle(file: *mut c_void, info: *mut FileInfo) -> i32;
        pub fn GetCurrentProcess() -> *mut c_void;
        pub fn K32EnumProcessModules(
            process: *mut c_void,
            modules: *mut *mut c_void,
            size: u32,
            needed: *mut u32,
        ) -> i32;
        pub fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
    }
}
/// The real ChangeTime: Windows creation time is not a change time, and the CRT's stat and
/// fstat were measured to disagree on it for one unchanged DLL.
#[cfg(windows)]
fn stamp_file(file: &File) -> io::Result<Stamp> {
    use std::os::windows::io::AsRawHandle;
    let mut basic = windows::BasicInfo::default();
    let mut info = windows::FileInfo::default();
    let handle = file.as_raw_handle();
    // SAFETY: a live handle and correctly sized, exclusively borrowed output structures.
    let ok = unsafe {
        windows::GetFileInformationByHandleEx(
            handle,
            0,
            std::ptr::from_mut(&mut basic).cast(),
            size_of::<windows::BasicInfo>() as u32,
        ) != 0
            && windows::GetFileInformationByHandle(handle, &mut info) != 0
    };
    if !ok {
        return Err(io::Error::last_os_error());
    }
    let wide = |pair: [u32; 2]| u64::from(pair[0]) << 32 | u64::from(pair[1]);
    Ok(Stamp {
        device: info.volume.into(),
        inode: wide(info.index),
        size: wide(info.size),
        modified: basic.write.into(),
        changed: basic.change.into(),
    })
}
#[cfg(windows)]
fn stamp_path(path: &Path) -> io::Result<Stamp> {
    stamp_file(&File::open(path)?)
}

/// Absolute path with links resolved; the file must exist.
fn resolve(path: &Path) -> Result<PathBuf, Failure> {
    let real = path.canonicalize().map_err(|e| Failure::io(path, e))?;
    #[cfg(windows)]
    {
        let text = real.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{rest}")));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(real)
}

fn file_name(path: &str) -> String {
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    path.rsplit(separators)
        .next()
        .unwrap_or(path)
        .to_lowercase()
}
fn starts_with_any(name: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|prefix| name.starts_with(prefix))
}
pub(crate) fn kernel_library(path: &str) -> bool {
    starts_with_any(&file_name(path), &["libtk", "tk", "libtbb", "tbb"])
}
pub(crate) fn threading_library(path: &str) -> bool {
    starts_with_any(&file_name(path), &["libtbb", "tbb"])
}
#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn runtime_image(path: &str) -> bool {
    kernel_library(path)
        || starts_with_any(
            &file_name(path),
            &[
                "_rhino3dm.",
                "ocp.",
                "libnarwhal_geometry_core.",
                "narwhal_geometry_core.",
            ],
        )
}

/// Paths in a `/proc/self/maps` text. A removed or replaced runtime image is refused;
/// unrelated deleted mappings (scratch files) do not affect identity. Only the inode is
/// compared: maps and stat device numbers were measured to differ for one unchanged image.
#[cfg(any(target_os = "linux", test))]
fn mapped_paths(
    maps: &str,
    inode_of: impl Fn(&str) -> io::Result<u64>,
) -> Result<Vec<String>, Failure> {
    let mut paths = std::collections::BTreeSet::new();
    for line in maps.lines() {
        let (Some(at), Some(inode)) = (line.find('/'), line.split_ascii_whitespace().nth(4)) else {
            continue;
        };
        let mut path = &line[at..];
        if let Some(removed) = path.strip_suffix(" (deleted)") {
            path = removed;
            if runtime_image(path) {
                return Err(Failure::Changed(format!(
                    "loaded runtime library was removed: {path}"
                )));
            }
        }
        if runtime_image(path) && !paths.contains(path) {
            let current = inode_of(path).map_err(|e| Failure::io(Path::new(path), e))?;
            if inode.parse() != Ok(current) {
                return Err(Failure::Changed(format!(
                    "loaded runtime library was replaced: {path}"
                )));
            }
        }
        paths.insert(path.to_owned());
    }
    Ok(paths.into_iter().collect())
}

/// Compare a Darwin image's current on-disk identity with the vnode identity the kernel
/// reports for the loaded image. Non-runtime images are not stat'ed: most system libraries
/// live only in the dyld shared cache and have no file on disk.
#[cfg(any(target_os = "macos", test))]
fn check_macos_image(
    path: &str,
    mapped: Option<(u64, u64)>,
    current: impl FnOnce(&str) -> io::Result<(u64, u64)>,
) -> Result<(), Failure> {
    if !runtime_image(path) {
        return Ok(());
    }
    let Some((dev, ino)) = mapped else {
        return Err(Failure::Changed(format!(
            "loaded runtime library has no file identity: {path}"
        )));
    };
    match current(path) {
        Ok((current_dev, current_ino)) if (current_dev, current_ino) == (dev, ino) => Ok(()),
        Ok(_) => Err(Failure::Changed(format!(
            "loaded runtime library was replaced: {path}"
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Failure::Changed(format!(
            "loaded runtime library was removed: {path}"
        ))),
        Err(error) => Err(Failure::io(Path::new(path), error)),
    }
}

/// Kernel-reported vnode identity of one loaded Mach-O image. A shared-cache image has no
/// file identity (dev and inode are zero), which is reported as `None`.
#[cfg(target_os = "macos")]
fn macos_image_identity(index: u32, path: &str) -> Result<Option<(u64, u64)>, Failure> {
    // SAFETY: `index` came from `_dyld_image_count()` in this process.
    let header = unsafe { macos::_dyld_get_image_header(index) };
    if header.is_null() {
        return Err(Failure::Changed(format!(
            "loaded runtime library has no header: {path}"
        )));
    }
    let mut info: libc::proc_regionwithpathinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_regionwithpathinfo>() as libc::c_int;
    // SAFETY: the current process is live and `info` is a writable buffer of `size` bytes.
    let read = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDREGIONPATHINFO,
            header.addr() as u64,
            (&mut info as *mut libc::proc_regionwithpathinfo).cast(),
            size,
        )
    };
    if read != size {
        return Err(Failure::Io(format!(
            "cannot inspect loaded runtime library {path}: proc_pidinfo returned {read}"
        )));
    }
    let stat = info.prp_vip.vip_vi.vi_stat;
    let identity = (u64::from(stat.vst_dev), stat.vst_ino);
    Ok((identity != (0, 0)).then_some(identity))
}

/// The operating system's loader inventory, never a search of any path variable.
#[cfg(target_os = "linux")]
pub(crate) fn loaded_library_paths() -> Result<Vec<String>, Failure> {
    use std::os::unix::fs::MetadataExt;
    let maps = Path::new("/proc/self/maps");
    let text = std::fs::read(maps).map_err(|e| Failure::io(maps, e))?;
    mapped_paths(&String::from_utf8_lossy(&text), |path| {
        Ok(std::fs::metadata(path)?.ino())
    })
}
#[cfg(windows)]
pub(crate) fn loaded_library_paths() -> Result<Vec<String>, Failure> {
    let failed = |what: &str| {
        Failure::Io(format!(
            "cannot {what} runtime libraries: {}",
            io::Error::last_os_error()
        ))
    };
    let pointer = size_of::<*mut std::ffi::c_void>();
    let mut modules = vec![std::ptr::null_mut(); 256];
    let count = loop {
        let mut needed = 0u32;
        // SAFETY: the buffer holds exactly the byte count passed; `needed` is a live u32.
        if unsafe {
            windows::K32EnumProcessModules(
                windows::GetCurrentProcess(),
                modules.as_mut_ptr(),
                (modules.len() * pointer) as u32,
                &mut needed,
            )
        } == 0
        {
            return Err(failed("enumerate"));
        }
        let count = needed as usize / pointer;
        if count <= modules.len() {
            break count;
        }
        modules.resize(count + 1, std::ptr::null_mut());
    };
    let mut paths = std::collections::BTreeSet::new();
    let mut name = vec![0u16; 32768];
    for module in &modules[..count] {
        // SAFETY: `name` is writable for the capacity passed.
        let size =
            unsafe { windows::GetModuleFileNameW(*module, name.as_mut_ptr(), name.len() as u32) }
                as usize;
        if size == 0 || size >= name.len() {
            return Err(failed("identify"));
        }
        paths.insert(String::from_utf16_lossy(&name[..size]));
    }
    Ok(paths.into_iter().collect())
}
/// Darwin lists loaded Mach-O images through dyld, then verifies each runtime image
/// against the vnode identity of its mapped header region (`PROC_PIDREGIONPATHINFO`),
/// analogous to `/proc/self/maps` inode checks on Linux.
#[cfg(target_os = "macos")]
pub(crate) fn loaded_library_paths() -> Result<Vec<String>, Failure> {
    use std::ffi::CStr;
    use std::os::unix::fs::MetadataExt;

    // SAFETY: dyld exposes the immutable loaded-image table for the current process.
    let count = unsafe { macos::_dyld_image_count() };
    if count == 0 {
        return Err(Failure::Changed(
            "loaded runtime library inventory is empty".into(),
        ));
    }
    let mut paths = std::collections::BTreeSet::new();
    for index in 0..count {
        // SAFETY: `index` is below the count returned by dyld; the name is a C string.
        let name = unsafe { macos::_dyld_get_image_name(index) };
        if name.is_null() {
            return Err(Failure::Changed(format!(
                "loaded runtime library {index} has no path"
            )));
        }
        let path = unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        let mapped = if runtime_image(&path) {
            macos_image_identity(index, &path)?
        } else {
            None
        };
        check_macos_image(&path, mapped, |path| {
            let meta = std::fs::metadata(path)?;
            Ok((meta.dev(), meta.ino()))
        })?;
        paths.insert(path);
    }
    Ok(paths.into_iter().collect())
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn loaded_library_paths() -> Result<Vec<String>, Failure> {
    Err(Failure::Changed(
        "runtime library identity is unsupported on this platform".into(),
    ))
}

/// One process's bounded hash cache and the first bytes seen for each loaded image.
#[derive(Default)]
pub(crate) struct Images {
    hashes: HashMap<PathBuf, (Stamp, String, u64)>,
    loaded: HashMap<PathBuf, String>,
    tick: u64,
    /// Files actually read (cache misses).
    pub(crate) reads: u64,
}
impl Images {
    /// (resolved path, SHA256 of its current bytes).
    pub(crate) fn binary(&mut self, path: &Path) -> Result<(PathBuf, String), Failure> {
        self.binary_with(path, stamp_file)
    }
    fn binary_with(
        &mut self,
        path: &Path,
        stamp_open: impl Fn(&File) -> io::Result<Stamp>,
    ) -> Result<(PathBuf, String), Failure> {
        let path = resolve(path)?;
        let before = stamp_path(&path).map_err(|e| Failure::io(&path, e))?;
        self.tick += 1;
        let tick = self.tick;
        if let Some((stamp, hash, used)) = self.hashes.get_mut(&path)
            && *stamp == before
        {
            *used = tick;
            return Ok((path, hash.clone()));
        }
        let changed = |when: &str| {
            Failure::Changed(format!(
                "runtime binary changed {when} hashing: {}",
                path.display()
            ))
        };
        let file = File::open(&path).map_err(|e| Failure::io(&path, e))?;
        if stamp_open(&file).map_err(|e| Failure::io(&path, e))? != before {
            return Err(changed("before"));
        }
        self.reads += 1;
        let hash = digest_open(&file, before.size)
            .map_err(|status| {
                Failure::Changed(format!(
                    "native runtime SHA256 refused {} (status {status})",
                    path.display()
                ))
            })?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if stamp_open(&file).map_err(|e| Failure::io(&path, e))? != before
            || stamp_path(&path).map_err(|e| Failure::io(&path, e))? != before
        {
            return Err(changed("while"));
        }
        self.hashes
            .insert(path.clone(), (before, hash.clone(), tick));
        while self.hashes.len() > MAX_BINARY_HASHES {
            let oldest = self.hashes.iter().min_by_key(|(_, entry)| entry.2);
            let oldest = oldest
                .map(|(key, _)| key.clone())
                .expect("cache over bound");
            self.hashes.remove(&oldest);
        }
        Ok((path, hash))
    }
    /// (path, first observed SHA256, current SHA256): a process still mapping an old image
    /// must not impersonate a fresh one after the file was replaced.
    pub(crate) fn loaded(&mut self, path: &Path) -> Result<(PathBuf, String, String), Failure> {
        let (path, current) = self.binary(path)?;
        let original = self.loaded.entry(path.clone()).or_insert(current.clone());
        Ok((path, original.clone(), current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("nw-images-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    }
    // SHA256 of b"abc", FIPS 180-2 appendix B.1.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn exact_digest_through_a_link_and_no_warm_reread() {
        let root = folder("exact");
        let file = root.join("decoder.so");
        std::fs::write(&file, b"abc").unwrap();
        let mut images = Images::default();
        assert_eq!(images.binary(&file), Ok((file.clone(), ABC.into())));
        #[cfg(unix)]
        {
            let alias = root.join("alias.so");
            std::os::unix::fs::symlink(&file, &alias).unwrap();
            assert_eq!(images.binary(&alias), Ok((file.clone(), ABC.into())));
        }
        assert_eq!(images.reads, 1);
        assert!(matches!(
            images.binary(&root.join("absent.so")),
            Err(Failure::Io(_))
        ));
    }

    #[test]
    fn same_size_same_mtime_rewrite_and_replacement_are_seen() {
        let root = folder("rewrite");
        let file = root.join("kernel.so");
        std::fs::write(&file, b"abc").unwrap();
        let mut images = Images::default();
        images.loaded(&file).unwrap();
        let mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
        // A coarse filesystem clock must not hide the metadata change under test.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&file, b"xyz").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let (_, original, current) = images.loaded(&file).unwrap();
        assert_eq!(original, ABC, "a loaded image is never relabelled");
        assert_ne!(current, ABC, "the rewritten bytes are read again");
        let fresh = Images::default().loaded(&file).unwrap();
        assert_eq!((&fresh.1, &fresh.2), (&current, &current));
        // Identical bytes in another inode are the same identity for another process.
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, b"abc").unwrap();
        assert_eq!(images.binary(&file).unwrap().1, ABC);
    }

    #[test]
    fn every_stamp_field_guards_the_cache() {
        let root = folder("stamp");
        let file = root.join("a.so");
        std::fs::write(&file, b"abc").unwrap();
        let real = stamp_path(&file).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let data = std::fs::metadata(&file).unwrap();
            assert_eq!((real.device, real.inode), (data.dev(), data.ino()));
        }
        for edit in [
            |s: &mut Stamp| s.device += 1,
            |s: &mut Stamp| s.inode += 1,
            |s: &mut Stamp| s.modified += 1,
            |s: &mut Stamp| s.changed += 1,
        ] {
            let mut images = Images::default();
            let mut stale = real;
            edit(&mut stale);
            images
                .hashes
                .insert(file.clone(), (stale, "0".repeat(64), 0));
            assert_eq!(images.binary(&file).unwrap().1, ABC);
        }
    }

    #[test]
    fn a_change_before_or_during_hashing_is_refused() {
        let root = folder("during");
        let file = root.join("a.so");
        std::fs::write(&file, b"abc").unwrap();
        for wrong in [0, 1] {
            let calls = std::cell::Cell::new(0);
            let result = Images::default().binary_with(&file, |open| {
                let mut stamp = stamp_file(open)?;
                stamp.modified += i128::from(calls.get() == wrong);
                calls.set(calls.get() + 1);
                Ok(stamp)
            });
            assert!(matches!(result, Err(Failure::Changed(_))), "{wrong}");
        }
    }

    #[test]
    fn the_cache_is_bounded_and_drops_the_least_recently_used() {
        let root = folder("bound");
        let file = root.join("a.so");
        std::fs::write(&file, b"abc").unwrap();
        let mut images = Images::default();
        let stamp = stamp_path(&file).unwrap();
        images.tick = 10_000;
        for i in 0..MAX_BINARY_HASHES {
            images.hashes.insert(
                PathBuf::from(format!("/f/{i}")),
                (stamp, String::new(), i as u64),
            );
        }
        images.binary(&file).unwrap();
        assert_eq!(images.hashes.len(), MAX_BINARY_HASHES);
        assert!(!images.hashes.contains_key(Path::new("/f/0")));
        assert!(images.hashes.contains_key(&file));
    }

    #[test]
    fn linux_inventory_refuses_removed_or_replaced_runtime_images() {
        let line = |inode: u64, path: &str| format!("1000-2000 r-xp 0000 01:02 {inode} {path}\n");
        let inode = |_: &str| Ok(7);
        let kernel = "/fixture dir/libTKBRep.so";
        let maps = line(7, kernel) + "7000-8000 rw-p 0000 00:00 0 [heap]\n" + &line(7, kernel);
        assert_eq!(mapped_paths(&maps, inode), Ok(vec![kernel.to_owned()]));
        // Another device number for the same inode is the same image.
        let other = line(7, kernel).replace("01:02", "ffff:ffff");
        assert_eq!(mapped_paths(&other, inode), Ok(vec![kernel.to_owned()]));
        assert!(matches!(
            mapped_paths(&line(8, kernel), inode),
            Err(Failure::Changed(_))
        ));
        for name in [
            "libTKBRep.so",
            "libtbb.so.12",
            "_rhino3dm.so",
            "OCP.so",
            "libnarwhal_geometry_core.so",
        ] {
            let removed = line(7, &format!("/fixture/{name} (deleted)"));
            assert!(
                matches!(mapped_paths(&removed, inode), Err(Failure::Changed(_))),
                "{name}"
            );
        }
        let scratch = line(9, "/tmp/scratch (deleted)");
        assert_eq!(
            mapped_paths(&scratch, inode),
            Ok(vec!["/tmp/scratch".to_owned()])
        );
    }

    #[cfg(any(target_os = "macos", test))]
    #[test]
    fn macos_inventory_classifies_dylib_runtime_images() {
        for name in [
            "/fixture/libTKBRep.dylib",
            "/fixture/libTKernel.dylib",
            "/fixture/libtbb.12.dylib",
            "/fixture/libtbbmalloc.dylib",
            "/fixture/libnarwhal_geometry_core.dylib",
            "/fixture/OCP.dylib",
            "/fixture/_rhino3dm.dylib",
            "/fixture/OCP.cpython-313-darwin.so",
            "/fixture/_rhino3dm.cpython-313-darwin.so",
        ] {
            assert!(runtime_image(name), "{name}");
        }
        for name in [
            "/usr/lib/libSystem.B.dylib",
            "/System/Library/Frameworks/AppKit.framework/AppKit",
            "/fixture/libfoo.dylib",
            "/fixture/geometry_core_proxy.dylib",
        ] {
            assert!(!runtime_image(name), "{name}");
        }
    }

    #[cfg(any(target_os = "macos", test))]
    #[test]
    fn macos_inventory_refuses_removed_or_replaced_runtime_images() {
        let path = "/fixture/libTKBRep.dylib";
        assert_eq!(
            check_macos_image(path, Some((7, 11)), |_| Ok((7, 11))),
            Ok(())
        );
        assert!(matches!(
            check_macos_image(path, Some((7, 11)), |_| Ok((8, 11))),
            Err(Failure::Changed(_))
        ));
        assert!(matches!(
            check_macos_image(path, Some((7, 11)), |_| Ok((7, 12))),
            Err(Failure::Changed(_))
        ));
        assert!(matches!(
            check_macos_image(path, Some((7, 11)), |_| Err(io::Error::from(
                io::ErrorKind::NotFound
            ))),
            Err(Failure::Changed(message)) if message.contains("removed")
        ));
        assert!(matches!(
            check_macos_image(path, None, |_| Ok((7, 11))),
            Err(Failure::Changed(message)) if message.contains("no file identity")
        ));
        assert!(matches!(
            check_macos_image(path, Some((7, 11)), |_| Err(io::Error::from(
                io::ErrorKind::PermissionDenied
            ))),
            Err(Failure::Io(_))
        ));
        // Shared-cache system images have no on-disk vnode and are not runtime images.
        assert_eq!(
            check_macos_image("/usr/lib/libSystem.B.dylib", None, |_| Err(
                io::Error::from(io::ErrorKind::NotFound)
            )),
            Ok(())
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_loaded_image_identity_matches_stat() {
        use std::ffi::CStr;
        use std::os::unix::fs::MetadataExt;

        let own = std::env::current_exe().unwrap();
        // SAFETY: dyld exposes the immutable loaded-image table for this process.
        let count = unsafe { macos::_dyld_image_count() };
        let mut found = false;
        for index in 0..count {
            // SAFETY: `index` is below dyld's image count.
            let name = unsafe { macos::_dyld_get_image_name(index) };
            if name.is_null() {
                continue;
            }
            let path = unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned();
            if Path::new(&path).file_name() != own.file_name() {
                continue;
            }
            let mapped = macos_image_identity(index, &path).unwrap();
            let meta = std::fs::metadata(&path).unwrap();
            assert_eq!(mapped, Some((meta.dev(), meta.ino())), "{path}");
            found = true;
        }
        assert!(found, "own executable {own:?} not in dyld image names");
    }

    #[test]
    fn the_real_process_inventory_is_readable() {
        let own = std::env::current_exe().unwrap();
        let paths = loaded_library_paths().unwrap();
        assert!(
            paths
                .iter()
                .any(|p| Path::new(p).file_name() == own.file_name()),
            "{paths:?}"
        );
    }
}
