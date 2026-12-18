//! Per-user managed executable, separate from version-addressed runtimes.
use crate::{cache::Cache, payload::Payload, shortcut, Limits};
use std::os::windows::ffi::OsStrExt;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};

pub const LAUNCHER: &str = "Narwhal3D.exe";

/// Install directory used when the user accepts the default (and by every install
/// made before the location could be chosen).
pub fn default_directory(cache: &Cache) -> PathBuf {
    cache.root().join("Install")
}

/// The install directory already in use, or `None` on a first install.
/// A recorded choice wins; an unrecorded default install keeps working unchanged.
pub fn current_directory(cache: &Cache) -> io::Result<Option<PathBuf>> {
    let record = cache.root().join(crate::location::RECORD);
    match fs::symlink_metadata(&record) {
        Ok(metadata) => {
            crate::payload::no_link(&metadata)?;
            if !metadata.is_file() {
                return Err(io::Error::other("install-location record is not a file"));
            }
            let mut bytes = Vec::new();
            io::Read::read_to_end(
                &mut io::Read::take(fs::File::open(&record)?, 16 * 1024 + 1),
                &mut bytes,
            )?;
            return crate::location::decode_record(&bytes)
                .map(|d| Some(PathBuf::from(d)))
                .map_err(|e| {
                    io::Error::other(format!("{e}; remove {} to choose again", record.display()))
                });
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let default = default_directory(cache);
    Ok(fs::symlink_metadata(default.join(LAUNCHER))
        .is_ok()
        .then_some(default))
}

/// Persist a non-default choice (synced, published by rename). The default is not
/// recorded, so older launchers and existing installs agree on it.
pub fn record(cache: &Cache, directory: &Path) -> io::Result<()> {
    if directory == default_directory(cache) {
        return Ok(());
    }
    let bytes =
        crate::location::encode_record(&directory.to_string_lossy()).map_err(io::Error::other)?;
    let final_path = cache.root().join(crate::location::RECORD);
    let staged = cache.root().join(format!(
        "{}.{}.stage",
        crate::location::RECORD,
        std::process::id()
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)?;
        io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&staged, &final_path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

pub fn managed(
    cache: &Cache,
    directory: &Path,
    source: &Path,
    current_version: &str,
) -> io::Result<PathBuf> {
    // Creates the directory owned by and private to the current user, or verifies
    // an existing one; never repairs a foreign or inherited ACL.
    crate::windows::private_directory(directory)?;
    let _hold = crate::windows::hold_directory(directory)?;
    crate::windows::verify_private_directory(directory)?;
    let target = directory.join(LAUNCHER);
    let lock = cache.lock("managed-install")?;
    fs2::FileExt::lock_exclusive(&lock)?;
    match fs::symlink_metadata(&target) {
        Ok(metadata) => {
            crate::payload::no_link(&metadata)?;
            if !metadata.is_file() {
                return Err(io::Error::other("managed launcher is not a regular file"));
            }
            if fs::canonicalize(source)? != fs::canonicalize(&target)? {
                let installed = Payload::open(&target, Limits::default())?;
                if crate::update::newer(&installed.manifest().identity.version, current_version) {
                    // A manually downloaded newer copy must never start an older version.
                    // The running managed installation owns updates to the stable target.
                    return Ok(source.to_path_buf());
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos();
            let staged = directory.join(format!("install-{}-{stamp}.stage", std::process::id()));
            crate::update::copy_new(source, &staged)?;
            let result = (|| {
                Payload::open(&staged, Limits::default())?.verify_contents(Limits::default())?;
                let wide = |p: &Path| {
                    p.as_os_str()
                        .encode_wide()
                        .chain(Some(0))
                        .collect::<Vec<_>>()
                };
                if unsafe {
                    MoveFileExW(
                        wide(&staged).as_ptr(),
                        wide(&target).as_ptr(),
                        MOVEFILE_WRITE_THROUGH,
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::remove_file(&staged);
            }
            result?;
        }
        Err(e) => return Err(e),
    }
    Ok(target)
}

pub fn migrate(cache: &Cache, directory: &Path, launcher: &Path) -> io::Result<()> {
    if launcher != directory.join(LAUNCHER) {
        return Ok(());
    }
    let lock = cache.lock("shortcut-migration")?;
    fs2::FileExt::lock_exclusive(&lock)?;
    // A non-default location keys its receipts by directory, so a later install
    // elsewhere is never mistaken for shortcuts that already point at it.
    let scope = if directory == default_directory(cache) {
        String::new()
    } else {
        use sha2::Digest;
        let hash = sha2::Sha256::digest(directory.to_string_lossy().to_lowercase().as_bytes());
        format!(
            "-{:02x}{:02x}{:02x}{:02x}",
            hash[0], hash[1], hash[2], hash[3]
        )
    };
    let mut first_error = None;
    for (kind, name) in [
        (shortcut::LinkTarget::Programs, "programs"),
        (shortcut::LinkTarget::Desktop, "desktop"),
    ] {
        let receipt = cache.root().join(format!("shortcut-{name}-v1{scope}.done"));
        if fs::symlink_metadata(&receipt).is_ok() {
            continue;
        }
        match shortcut::publish(kind, launcher, "Narwhal 3D") {
            Ok(_) => {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(receipt)?
                    .sync_all()?;
            }
            Err(e) => {
                first_error.get_or_insert_with(|| io::Error::other(e.to_string()));
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}
