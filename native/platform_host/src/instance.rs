// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-user single-instance mailbox. OS file locks elect exactly one receiver on
//! Linux and Windows; a crashed process releases its lock. Never unlink the lock
//! file (unlinking a locked inode permits two leaders). Requests are atomically
//! published in the private user directory; acknowledged only after host dispatch.
//! No shell, network listener, UTF-8 path conversion, or background worker needed.
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_PATH_BYTES: usize = 128 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(0);

pub enum Role {
    Primary(Receiver),
    Secondary(Sender),
}
pub struct Receiver {
    _lock: File,
    session: String,
    directory: PathBuf,
}
pub struct Sender {
    directory: PathBuf,
}
pub struct Request {
    pub path: Option<PathBuf>,
    file: PathBuf,
}

/// Directory must be the local user's private application directory (or a private
/// test directory). A persistent empty lock file is intentional, not stale state.
/// [`claim`] in the first of `directories` that works, returning the one used. A real
/// HOME can hold an instance folder this user cannot write (MEASURED 2026-12-23: a
/// read-only `instance.lock`, as a `sudo` launch leaves root-owned, made every later
/// launch exit "Single instance: Permission denied" behind a welcome that only said
/// "closed during startup (status 1)"). Every launch walks the same list, so a primary
/// and its secondaries still meet in the same folder. The last error is returned when
/// none works.
pub fn claim_first(directories: &[PathBuf]) -> io::Result<(Role, PathBuf)> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no instance directory");
    for directory in directories {
        match claim(directory) {
            Ok(role) => return Ok((role, directory.clone())),
            Err(e) => {
                eprintln!(
                    "[narwhal-host] instance folder {} unusable ({e}); trying the next",
                    directory.display()
                );
                last = e;
            }
        }
    }
    Err(last)
}

pub fn claim(directory: &Path) -> io::Result<Role> {
    fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("instance.lock"))?;
    match lock.try_lock() {
        Ok(()) => {
            let session = format!(
                "{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_nanos(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            );
            let draft = directory.join(format!("session-{session}.tmp"));
            fs::write(&draft, session.as_bytes())?;
            // Windows rename does not replace an existing destination. Only the
            // elected primary publishes this pointer; senders retry its brief gap.
            match fs::remove_file(directory.join("session")) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            fs::rename(draft, directory.join("session"))?;
            Ok(Role::Primary(Receiver {
                _lock: lock,
                session,
                directory: directory.into(),
            }))
        }
        Err(TryLockError::WouldBlock) => Ok(Role::Secondary(Sender {
            directory: directory.into(),
        })),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

impl Sender {
    /// Returns only after the receiver dispatches the request. A timeout is a named
    /// error, never permission to open a competing primary instance.
    pub fn forward(&self, path: Option<&Path>, timeout: Duration) -> io::Result<()> {
        let start = Instant::now();
        loop {
            let remaining = timeout.saturating_sub(start.elapsed());
            match self.forward_once(path, remaining) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted && start.elapsed() < timeout => {}
                result => return result,
            }
        }
    }
    fn forward_once(&self, path: Option<&Path>, timeout: Duration) -> io::Result<()> {
        let start = Instant::now();
        let session = loop {
            match fs::read_to_string(self.directory.join("session")) {
                Ok(v) => break v,
                Err(e) if e.kind() == io::ErrorKind::NotFound && start.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e),
            }
        };
        if session.is_empty()
            || session.len() > 128
            || !session.bytes().all(|c| c.is_ascii_digit() || c == b'-')
        {
            return Err(invalid("invalid instance session"));
        }
        let bytes = path.map(encode).transpose()?.unwrap_or_default();
        if bytes.len() > MAX_PATH_BYTES {
            return Err(invalid("file path exceeds mailbox budget"));
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let name = format!(
            "{session}-{}-{stamp}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        let draft = self.directory.join(format!("{name}.tmp"));
        let request = self.directory.join(format!("{name}.request"));
        let ack = request.with_extension("ack");
        let result = (|| {
            let mut f = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&draft)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&draft, &request)?;
            loop {
                if fs::read_to_string(self.directory.join("session"))
                    .ok()
                    .as_deref()
                    != Some(session.as_str())
                {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "instance session changed",
                    ));
                }
                match fs::read(&ack) {
                    Ok(v) if v == b"accepted" => return Ok(()),
                    Ok(_) => return Err(invalid("invalid instance acknowledgement")),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                if start.elapsed() >= timeout {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "running instance did not acknowledge file request",
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })();
        let _ = fs::remove_file(draft);
        let _ = fs::remove_file(request);
        let _ = fs::remove_file(ack);
        result
    }
}
impl Receiver {
    /// One bounded request per host loop turn. Requests remain queued while the
    /// host is showing a save prompt; it must not replace that prompt with another.
    pub fn receive(&self) -> io::Result<Option<Request>> {
        for item in fs::read_dir(&self.directory)? {
            let path = item?.path();
            if path.extension().is_none_or(|e| e != "request") {
                continue;
            }
            // A sender killed before cleanup must never replay into a new session.
            if !path.file_name().is_some_and(|n| {
                n.to_string_lossy()
                    .starts_with(&format!("{}-", self.session))
            }) {
                continue;
            }
            let f = File::open(&path)?;
            if f.metadata()?.len() > MAX_PATH_BYTES as u64 {
                fs::remove_file(&path)?;
                return Err(invalid("oversized file request"));
            }
            let mut bytes = Vec::new();
            f.take(MAX_PATH_BYTES as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > MAX_PATH_BYTES {
                return Err(invalid("oversized file request"));
            }
            let decoded = if bytes.is_empty() {
                None
            } else {
                Some(decode(&bytes)?)
            };
            return Ok(Some(Request {
                path: decoded,
                file: path,
            }));
        }
        Ok(None)
    }
}
impl Request {
    /// Host has dispatched the path (including an unsaved-work question or a named
    /// open/import error). It has not promised that the user will approve opening.
    pub fn acknowledge(self) -> io::Result<()> {
        let ack = self.file.with_extension("ack");
        // Publish the complete acknowledgement, never expose an empty file to sender.
        let draft = self.file.with_extension("ack-tmp");
        fs::write(&draft, b"accepted")?;
        fs::remove_file(self.file)?;
        fs::rename(draft, ack)
    }
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
#[cfg(unix)]
fn encode(path: &Path) -> io::Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    Ok(path.as_os_str().as_bytes().to_vec())
}
#[cfg(unix)]
fn decode(bytes: &[u8]) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Ok(std::ffi::OsString::from_vec(bytes.into()).into())
}
#[cfg(windows)]
fn encode(path: &Path) -> io::Result<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    Ok(path
        .as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect())
}
#[cfg(windows)]
fn decode(bytes: &[u8]) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    if !bytes.len().is_multiple_of(2) {
        return Err(invalid("invalid Windows file path"));
    }
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    Ok(std::ffi::OsString::from_wide(&units).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn directory(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "nw-instance-{tag}-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn b6_stale_request_does_not_replay_after_primary_restart() {
        let d = directory("stale");
        let Role::Primary(first) = claim(&d).unwrap() else {
            panic!("primary")
        };
        let old = first.session.clone();
        drop(first);
        // Simulate a sender killed before cleaning its request after a primary crash.
        fs::write(
            d.join(format!("{old}-abandoned.request")),
            encode(Path::new("old.3dm")).unwrap(),
        )
        .unwrap();
        let Role::Primary(next) = claim(&d).unwrap() else {
            panic!("primary")
        };
        assert!(
            next.receive().unwrap().is_none(),
            "never replay a previous session's path"
        );
        drop(next);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn b6_native_path_roundtrip() {
        for p in [
            PathBuf::from("a space/曲面 é.3dm"),
            PathBuf::from(r"C:\a space\曲面 é.3dm"),
        ] {
            assert_eq!(decode(&encode(&p).unwrap()).unwrap(), p);
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let p = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 255, b'x']));
            assert_eq!(decode(&encode(&p).unwrap()).unwrap(), p);
        }
    }
    #[test]
    fn b6_only_one_receiver_and_lock_released_after_drop() {
        let d = directory("lock");
        let Role::Primary(first) = claim(&d).unwrap() else {
            panic!("primary")
        };
        assert!(matches!(claim(&d).unwrap(), Role::Secondary(_)));
        drop(first);
        // A child that another test is spawning can hold a forked copy of the lock
        // descriptor until its exec closes it (CLOEXEC): allow that brief window.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let next = loop {
            match claim(&d).unwrap() {
                Role::Primary(next) => break next,
                Role::Secondary(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
                Role::Secondary(_) => panic!("released lock"),
            }
        };
        drop(next);
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn b6_secondary_process() {
        let Some(d) = std::env::var_os("NW_INSTANCE_TEST_CHILD") else {
            return;
        };
        let Role::Secondary(sender) = claim(Path::new(&d)).unwrap() else {
            panic!("must not start second instance")
        };
        sender
            .forward(
                Some(Path::new("/a space/曲面 é.3dm")),
                Duration::from_secs(5),
            )
            .unwrap();
    }
    #[test]
    fn b6_second_process_forwards_and_exits_zero() {
        let d = directory("process");
        let Role::Primary(receiver) = claim(&d).unwrap() else {
            panic!("primary")
        };
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "instance::tests::b6_secondary_process",
                "--nocapture",
            ])
            .env("NW_INSTANCE_TEST_CHILD", &d)
            .spawn()
            .unwrap();
        let start = Instant::now();
        let request = loop {
            if let Some(r) = receiver.receive().unwrap() {
                break r;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(
            request.path.as_deref(),
            Some(Path::new("/a space/曲面 é.3dm"))
        );
        request.acknowledge().unwrap();
        assert!(child.wait().unwrap().success());
        assert!(receiver.receive().unwrap().is_none());
        drop(receiver);
        fs::remove_dir_all(d).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn realenv_unwritable_instance_folder_falls_back_and_secondaries_follow() {
        use std::os::unix::fs::PermissionsExt;
        let bad = directory("ro");
        let lock = bad.join("instance.lock");
        fs::write(&lock, b"").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o444)).unwrap();
        if OpenOptions::new().write(true).open(&lock).is_ok() {
            // Running as root: permissions cannot make the folder unusable.
            fs::remove_dir_all(bad).unwrap();
            return;
        }
        let good = directory("fallback");
        let list = [bad.clone(), good.clone()];
        let (Role::Primary(primary), used) = claim_first(&list).unwrap() else {
            panic!("primary")
        };
        assert_eq!(used, good, "the unusable folder is skipped");
        let (role, used) = claim_first(&list).unwrap();
        assert!(
            matches!(role, Role::Secondary(_)),
            "a second launch finds the first"
        );
        assert_eq!(used, good);
        drop(primary);
        assert!(
            claim_first(std::slice::from_ref(&bad)).is_err(),
            "no usable folder is an error"
        );
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(bad).unwrap();
        fs::remove_dir_all(good).unwrap();
    }
    #[test]
    fn b6_unresponsive_primary_is_error_not_second_instance() {
        let d = directory("timeout");
        let Role::Primary(receiver) = claim(&d).unwrap() else {
            panic!("primary")
        };
        let Role::Secondary(sender) = claim(&d).unwrap() else {
            panic!("secondary")
        };
        assert_eq!(
            sender
                .forward(Some(Path::new("x.3dm")), Duration::from_millis(20))
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(receiver.receive().unwrap().is_none());
        drop(receiver);
        fs::remove_dir_all(d).unwrap();
    }
}
