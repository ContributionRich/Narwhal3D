//! An AI export's file: STEP or a .3dm of the selected objects, written ONLY to a NEW
//! destination the person picked (MEASURED ai_modeling.py `export_with_local_destination`).
//!
//! The exporter writes into a private staging folder beside the destination, then the
//! staged file is hard-linked into place, so an existing file -- even one another process
//! creates mid-export -- is never replaced. STEP comes from the exact masters
//! (`export_step`); a .3dm is today's `_export_3dm` (`export_3dm`): model units, every
//! layer, the selected objects with their attributes and exact embedded geometry.

use narwhal_host_document as hd;
use std::path::Path;

/// The export format an AI request names (`step` or `three_dm`, export_action.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Step,
    ThreeDm,
}

impl Format {
    pub fn of_request(format: &serde_json::Value) -> Self {
        if format == "step" {
            Self::Step
        } else {
            Self::ThreeDm
        }
    }
    /// The destination's extension (no dot).
    pub fn extension(self) -> &'static str {
        match self {
            Self::Step => "step",
            Self::ThreeDm => "3dm",
        }
    }
    /// The save dialog's filter label (MEASURED ai_modeling.py).
    pub fn filter_label(self) -> &'static str {
        match self {
            Self::Step => "STEP exact geometry",
            Self::ThreeDm => "3dm selected objects",
        }
    }
    /// The filter label for an extension the picker is asked about.
    pub fn label_for_extension(ext: &str) -> &'static str {
        if ext.eq_ignore_ascii_case("step") {
            Self::Step.filter_label()
        } else {
            Self::ThreeDm.filter_label()
        }
    }
}

/// Writes `ids` as `format` to `path` only if `path` does not exist, never replacing a
/// file. (outcome, bytes) with the session's outcome names.
pub fn write_new(
    doc: &hd::Document,
    ids: &[hd::Id],
    path: &Path,
    format: Format,
) -> (&'static str, u64) {
    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(format.extension()));
    if !ext_ok {
        return ("failed", 0);
    }
    if path.symlink_metadata().is_ok() {
        return ("existing_destination", 0);
    }
    let Some(parent) = path.parent().filter(|p| p.is_dir()) else {
        return ("failed", 0);
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let folder = parent.join(format!(".narwhal-ai-export-{}-{nanos}", std::process::id()));
    if std::fs::create_dir(&folder).is_err() {
        return ("failed", 0);
    }
    let staged = folder.join(format!("export.{}", format.extension()));
    let written = match format {
        Format::Step => doc.export_step(ids, &staged).is_ok(),
        Format::ThreeDm => doc.export_3dm(ids, &staged).is_ok(),
    };
    let r = if !written {
        ("failed", 0)
    } else {
        match std::fs::metadata(&staged).map(|m| m.len()) {
            Ok(n) if n > 0 && n <= 1_073_741_824 => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600));
                }
                match std::fs::hard_link(&staged, path) {
                    Ok(()) => ("exported", n),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        ("existing_destination", 0)
                    }
                    Err(_) => ("failed", 0),
                }
            }
            _ => ("failed", 0),
        }
    };
    let _ = std::fs::remove_dir_all(&folder);
    r
}
