//! Install-location policy for the managed per-user launcher (OURS).
//!
//! Pure and string based, so every rule is unit-tested on any host. The Windows
//! side (`install`, `install_dialog`) only gathers [`Facts`] and shows dialogs.
//! Paths are handled as Windows paths: `\` or `/` separators, drive or UNC roots,
//! ASCII case-insensitive comparison.

use serde::{Deserialize, Serialize};

/// Name of the folder created inside the folder the user picks.
pub const SUBFOLDER: &str = "Narwhal3D";
/// Per-user record of a non-default install directory, inside the private cache root.
pub const RECORD: &str = "install-location-v1.json";
/// Headroom beyond the launcher, its update and its rollback copy.
pub const MARGIN_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Remote,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Existing {
    Absent,
    /// A directory that already holds the managed launcher.
    OurInstall,
    /// Anything else: a file, a link, an empty or unrelated folder.
    Unrelated,
}

/// Everything the policy needs, gathered by platform code.
#[derive(Clone, Debug)]
pub struct Facts {
    /// Resolved install directory (output of [`resolve`]).
    pub candidate: String,
    /// Folders the install must not be inside, with a human label.
    pub forbidden: Vec<(String, &'static str)>,
    /// Per-machine roots (Program Files, Windows, ProgramData).
    pub per_machine: Vec<String>,
    pub existing: Existing,
    /// A probe directory could be created next to the candidate without elevation.
    pub writable: bool,
    pub free_bytes: u64,
    pub launcher_bytes: u64,
    pub drive: DriveKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    /// Acceptable only after the user explicitly confirms the text.
    Confirm(String),
    Refuse(String),
}

/// Normalized absolute Windows path, or `None` if it is not an absolute drive or
/// UNC path, contains `.`/`..`, or uses a device namespace.
pub fn normalize(path: &str) -> Option<String> {
    let path = path.replace('/', "\\");
    let path = if let Some(rest) = path.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = path.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        path
    };
    let (root, rest) = if let Some(rest) = path.strip_prefix("\\\\") {
        let mut parts = rest.split('\\').filter(|p| !p.is_empty());
        let server = parts.next()?;
        let share = parts.next()?;
        if server == "." || server == "?" || server.contains(':') || share.contains(':') {
            return None;
        }
        let consumed: Vec<&str> = parts.collect();
        (format!("\\\\{server}\\{share}"), consumed)
    } else {
        let bytes = path.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || bytes[2] != b'\\'
        {
            return None;
        }
        let drive = path[..2].to_ascii_uppercase();
        (
            drive,
            path[3..].split('\\').filter(|p| !p.is_empty()).collect(),
        )
    };
    let mut out = root;
    for part in &rest {
        if *part == "." || *part == ".." || part.contains(':') {
            return None;
        }
        out.push('\\');
        out.push_str(part.trim_end_matches([' ', '.']));
    }
    if rest.is_empty() && !out.starts_with("\\\\") {
        out.push('\\');
    }
    Some(out)
}

fn components(path: &str) -> Vec<String> {
    path.split('\\')
        .filter(|p| !p.is_empty())
        .map(|p| p.to_ascii_lowercase())
        .collect()
}

/// `child` equals `parent` or lies beneath it (both normalized).
pub fn within(child: &str, parent: &str) -> bool {
    let (Some(child), Some(parent)) = (normalize(child), normalize(parent)) else {
        return false;
    };
    let (child, parent) = (components(&child), components(&parent));
    child.len() >= parent.len() && child[..parent.len()] == parent[..]
}

/// The install directory for a folder the user picked: the picked folder itself
/// if it is already named [`SUBFOLDER`], otherwise `picked\SUBFOLDER`.
pub fn resolve(picked: &str) -> Result<String, String> {
    let picked = normalize(picked)
        .ok_or_else(|| format!("\"{picked}\" is not an absolute local or network folder."))?;
    let last = picked.rsplit('\\').next().unwrap_or_default();
    if last.eq_ignore_ascii_case(SUBFOLDER) {
        return Ok(picked);
    }
    Ok(if picked.ends_with('\\') {
        format!("{picked}{SUBFOLDER}")
    } else {
        format!("{picked}\\{SUBFOLDER}")
    })
}

/// Bytes needed: the launcher, a downloaded update and the rollback copy, plus margin.
pub fn required_bytes(launcher_bytes: u64) -> Option<u64> {
    launcher_bytes.checked_mul(3)?.checked_add(MARGIN_BYTES)
}

pub fn assess(facts: &Facts) -> Verdict {
    let Some(candidate) = normalize(&facts.candidate) else {
        return Verdict::Refuse(format!(
            "\"{}\" is not an absolute folder path.",
            facts.candidate
        ));
    };
    if facts
        .per_machine
        .iter()
        .any(|root| within(&candidate, root))
    {
        return Verdict::Refuse(format!(
            "{candidate} is a per-machine location. Installing there needs administrator \
             rights, and Narwhal 3D never elevates silently. Choose a folder you own, \
             for example inside your user folder."
        ));
    }
    if let Some((_, label)) = facts
        .forbidden
        .iter()
        .find(|(root, _)| within(&candidate, root))
    {
        return Verdict::Refuse(format!(
            "{candidate} is inside {label}. Choose a permanent folder instead."
        ));
    }
    if facts.existing == Existing::Unrelated {
        return Verdict::Refuse(format!(
            "{candidate} already exists and is not a Narwhal 3D install. Choose another \
             folder; existing files are never overwritten."
        ));
    }
    if !facts.writable {
        return Verdict::Refuse(format!(
            "Your account cannot create folders here without administrator rights: {candidate}"
        ));
    }
    match required_bytes(facts.launcher_bytes) {
        Some(needed) if facts.free_bytes >= needed => {}
        needed => {
            return Verdict::Refuse(format!(
                "Not enough free space for {candidate}: {} MB needed, {} MB free.",
                needed.unwrap_or(u64::MAX) / (1024 * 1024),
                facts.free_bytes / (1024 * 1024)
            ))
        }
    }
    match facts.drive {
        DriveKind::Fixed => Verdict::Accept,
        DriveKind::Remote => Verdict::Confirm(format!(
            "{candidate} is on a network location. Narwhal 3D will not start while it is \
             unreachable. Install there anyway?"
        )),
        DriveKind::Removable => Verdict::Confirm(format!(
            "{candidate} is on a removable drive. Narwhal 3D will not start while the drive \
             is disconnected. Install there anyway?"
        )),
        DriveKind::Unknown => Verdict::Confirm(format!(
            "The drive type of {candidate} could not be determined. Install there anyway?"
        )),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u32,
    directory: String,
}

pub fn encode_record(directory: &str) -> Result<Vec<u8>, String> {
    let directory = normalize(directory).ok_or("install directory is not absolute")?;
    serde_json::to_vec(&Record {
        schema: 1,
        directory,
    })
    .map_err(|e| e.to_string())
}

/// The recorded install directory. Anything malformed is refused, never guessed.
pub fn decode_record(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > 16 * 1024 {
        return Err("install-location record is too large".into());
    }
    let record: Record = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if record.schema != 1 {
        return Err(format!("unknown install-location schema {}", record.schema));
    }
    let directory = normalize(&record.directory)
        .filter(|d| *d == record.directory)
        .ok_or("install-location record holds a non-canonical path")?;
    let last = directory.rsplit('\\').next().unwrap_or_default();
    if !last.eq_ignore_ascii_case(SUBFOLDER) && !last.eq_ignore_ascii_case("Install") {
        return Err("install-location record does not name an install folder".into());
    }
    Ok(directory)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(candidate: &str) -> Facts {
        Facts {
            candidate: candidate.into(),
            forbidden: vec![
                (r"C:\Users\a\Downloads".into(), "your Downloads folder"),
                (
                    r"C:\Users\a\AppData\Local\Temp".into(),
                    "the temporary folder",
                ),
                (
                    r"C:\Users\a\AppData\Local\Narwhal3D-Portable".into(),
                    "the cache",
                ),
            ],
            per_machine: vec![
                r"C:\Program Files".into(),
                r"C:\Program Files (x86)".into(),
                r"C:\Windows".into(),
                r"C:\ProgramData".into(),
            ],
            existing: Existing::Absent,
            writable: true,
            free_bytes: 10 << 30,
            launcher_bytes: 1 << 30,
            drive: DriveKind::Fixed,
        }
    }

    #[test]
    fn normalize_accepts_drive_unc_and_verbatim_forms() {
        assert_eq!(normalize(r"c:/Apps//X\").as_deref(), Some(r"C:\Apps\X"));
        assert_eq!(normalize(r"\\?\D:\Tools").as_deref(), Some(r"D:\Tools"));
        assert_eq!(
            normalize(r"\\?\UNC\srv\share\x").as_deref(),
            Some(r"\\srv\share\x")
        );
        assert_eq!(normalize(r"\\srv\share").as_deref(), Some(r"\\srv\share"));
        assert_eq!(normalize(r"E:\").as_deref(), Some(r"E:\"));
        assert_eq!(normalize(r"C:\Apps\x. ").as_deref(), Some(r"C:\Apps\x"));
    }

    #[test]
    fn normalize_refuses_relative_dotted_and_device_paths() {
        for bad in [
            r"Apps\X",
            r"C:Apps",
            r"\Apps",
            r"C:\Apps\..\Windows",
            r"C:\Apps\.\x",
            r"\\.\C:\x",
            r"\\?\GLOBALROOT",
            r"\\srv",
            r"\\c:\program files",
            r"C:\a\b:stream",
            "",
        ] {
            assert_eq!(normalize(bad), None, "{bad}");
        }
    }

    #[test]
    fn within_is_component_wise_and_case_insensitive() {
        assert!(within(r"c:\program files\x", r"C:\Program Files"));
        assert!(within(r"C:\Program Files", r"C:\Program Files"));
        assert!(!within(r"C:\Program Files Extra\x", r"C:\Program Files"));
        assert!(!within(r"C:\Program", r"C:\Program Files"));
        assert!(!within(r"D:\Program Files\x", r"C:\Program Files"));
        assert!(!within(r"\\c\program files", r"C:\Program Files"));
        assert!(within(r"\\srv\share\a", r"\\SRV\Share"));
    }

    #[test]
    fn resolve_appends_subfolder_once() {
        assert_eq!(resolve(r"D:\Apps").unwrap(), r"D:\Apps\Narwhal3D");
        assert_eq!(resolve(r"D:\").unwrap(), r"D:\Narwhal3D");
        assert_eq!(resolve(r"D:\Apps\narwhal3d").unwrap(), r"D:\Apps\narwhal3d");
        assert!(resolve("relative").is_err());
    }

    #[test]
    fn ordinary_fixed_folder_is_accepted() {
        assert_eq!(assess(&facts(r"D:\Apps\Narwhal3D")), Verdict::Accept);
        let mut reinstall = facts(r"D:\Apps\Narwhal3D");
        reinstall.existing = Existing::OurInstall;
        assert_eq!(assess(&reinstall), Verdict::Accept);
    }

    fn refused(f: &Facts, needle: &str) {
        match assess(f) {
            Verdict::Refuse(text) => assert!(text.contains(needle), "{text}"),
            other => panic!("expected refusal containing {needle:?}, got {other:?}"),
        }
    }

    #[test]
    fn per_machine_locations_are_refused_without_elevation() {
        for path in [
            r"C:\Program Files\Narwhal3D",
            r"c:\program files (x86)\Narwhal3D",
            r"C:\Windows\Narwhal3D",
            r"C:\ProgramData\Narwhal3D",
        ] {
            refused(&facts(path), "administrator");
        }
    }

    #[test]
    fn downloads_temp_and_cache_are_refused() {
        refused(&facts(r"C:\Users\a\Downloads\Narwhal3D"), "Downloads");
        refused(
            &facts(r"C:\Users\a\AppData\Local\Temp\x\Narwhal3D"),
            "temporary",
        );
        refused(
            &facts(r"C:\Users\a\AppData\Local\Narwhal3D-Portable\Narwhal3D"),
            "cache",
        );
        assert_eq!(
            assess(&facts(r"C:\Users\a\DownloadsArchive\Narwhal3D")),
            Verdict::Accept
        );
    }

    #[test]
    fn unrelated_existing_folder_is_refused() {
        let mut f = facts(r"D:\Apps\Narwhal3D");
        f.existing = Existing::Unrelated;
        refused(&f, "not a Narwhal 3D install");
    }

    #[test]
    fn unwritable_folder_is_refused() {
        let mut f = facts(r"D:\Locked\Narwhal3D");
        f.writable = false;
        refused(&f, "administrator rights");
    }

    #[test]
    fn free_space_must_cover_launcher_update_and_rollback() {
        let mut f = facts(r"D:\Apps\Narwhal3D");
        f.free_bytes = required_bytes(f.launcher_bytes).unwrap();
        assert_eq!(assess(&f), Verdict::Accept);
        f.free_bytes -= 1;
        refused(&f, "free space");
        f.launcher_bytes = u64::MAX;
        f.free_bytes = u64::MAX;
        refused(&f, "free space");
        assert_eq!(required_bytes(10), Some(30 + MARGIN_BYTES));
    }

    #[test]
    fn network_removable_and_unknown_drives_need_confirmation() {
        for kind in [DriveKind::Remote, DriveKind::Removable, DriveKind::Unknown] {
            let mut f = facts(r"E:\Narwhal3D");
            f.drive = kind;
            assert!(matches!(assess(&f), Verdict::Confirm(_)), "{kind:?}");
        }
    }

    #[test]
    fn refusals_take_precedence_over_confirmation() {
        let mut f = facts(r"C:\Program Files\Narwhal3D");
        f.drive = DriveKind::Remote;
        refused(&f, "administrator");
    }

    #[test]
    fn record_round_trips_and_refuses_tampering() {
        let bytes = encode_record(r"d:/Apps/Narwhal3D").unwrap();
        assert_eq!(decode_record(&bytes).unwrap(), r"D:\Apps\Narwhal3D");
        for bad in [
            r#"{"schema":2,"directory":"D:\\Apps\\Narwhal3D"}"#,
            r#"{"schema":1,"directory":"Apps\\Narwhal3D"}"#,
            r#"{"schema":1,"directory":"D:/Apps/Narwhal3D"}"#,
            r#"{"schema":1,"directory":"D:\\Windows"}"#,
            r#"{"schema":1,"directory":"D:\\Apps\\Narwhal3D","x":1}"#,
            "not json",
        ] {
            assert!(decode_record(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(decode_record(&vec![b' '; 16 * 1024 + 1]).is_err());
        assert!(encode_record("relative").is_err());
    }
}
