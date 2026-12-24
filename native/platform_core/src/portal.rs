//! Linux file dialogs through the XDG desktop portal (D-Bus, pure Rust via
//! `ashpd`). The desktop shows its own chooser (KDE, GNOME, ...) and no host
//! program is run. `ashpd` is used directly rather than `rfd`, whose portal
//! backend silently falls back to executing the host `zenity` (owner rule
//! 2026-12-14: nothing may depend on host-installed software).
//!
//! Outcomes: `Ok(Some(..))` chosen, `Ok(None)` cancelled, `Err(Unavailable)`
//! when no session bus or file-chooser portal answers, `Err(Failed)` when the
//! portal reported a failure.
use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
use ashpd::desktop::ResponseError;
use ashpd::WindowIdentifier;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub enum PortalError {
    Unavailable,
    Failed,
}

/// (description, glob patterns) decoded from the shared UTF-16 filter block
/// (`description\0glob;glob\0...\0`).
pub fn decode_filters(block: &[u16]) -> Vec<(String, Vec<String>)> {
    let fields: Vec<String> = block
        .split(|u| *u == 0)
        .map(String::from_utf16_lossy)
        .collect();
    fields
        .chunks(2)
        .filter(|pair| pair.len() == 2 && !pair[0].is_empty() && !pair[1].is_empty())
        .map(|pair| {
            (
                pair[0].clone(),
                pair[1].split(';').map(str::to_owned).collect(),
            )
        })
        .collect()
}

/// 1-based index of the first filter whose glob matches `path` (0 = none),
/// mirroring the Win32 `nFilterIndex` the ABI reports.
pub fn filter_index(path: &Path, filters: &[(String, Vec<String>)]) -> u32 {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    filters
        .iter()
        .position(|(_, globs)| {
            globs.iter().any(|g| {
                let g = g.to_lowercase();
                g == "*"
                    || g == "*.*"
                    || g.strip_prefix('*').is_some_and(|tail| name.ends_with(tail))
            })
        })
        .map_or(0, |i| i as u32 + 1)
}

/// Splits a start path into (folder, file name) the way the chooser wants it.
pub fn split_start(start: &str) -> (Option<PathBuf>, Option<String>) {
    if start.is_empty() {
        return (None, None);
    }
    let path = PathBuf::from(start);
    if path.is_dir() {
        return (Some(path), None);
    }
    let folder = path.parent().filter(|p| p.is_dir()).map(Path::to_path_buf);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    (folder, name)
}

fn classify(error: ashpd::Error) -> PortalError {
    match error {
        ashpd::Error::Response(_) | ashpd::Error::Portal(_) => PortalError::Failed,
        _ => PortalError::Unavailable,
    }
}

fn first_path(files: SelectedFiles) -> Result<Option<String>, PortalError> {
    let uri = files.uris().first().ok_or(PortalError::Failed)?;
    let path = uri.to_file_path().map_err(|_| PortalError::Failed)?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// The chooser's parent window: its raw window handle and (Wayland) display handle.
pub type Parent = (RawWindowHandle, Option<RawDisplayHandle>);

async fn run(
    parent: Option<Parent>,
    save: bool,
    title: &str,
    start: &str,
    filters: &[(String, Vec<String>)],
) -> Result<Option<String>, ashpd::Error> {
    let filters: Vec<FileFilter> = filters
        .iter()
        .map(|(label, globs)| globs.iter().fold(FileFilter::new(label), |f, g| f.glob(g)))
        .collect();
    let (folder, name) = split_start(start);
    // A parented, modal chooser: the desktop gives the focus back to the parent when it
    // closes (an unparented one left the keys with nobody on some compositors).
    let identifier = match &parent {
        Some((w, d)) => WindowIdentifier::from_raw_handle(w, d.as_ref()).await,
        None => None,
    };
    let request = if save {
        SelectedFiles::save_file()
            .identifier(identifier)
            .title(title)
            .modal(true)
            .current_name(name.as_deref())
            .current_folder::<PathBuf>(folder)?
            .filters(filters)
            .send()
            .await?
    } else {
        SelectedFiles::open_file()
            .identifier(identifier)
            .title(title)
            .modal(true)
            .multiple(false)
            .current_folder::<PathBuf>(folder)?
            .filters(filters)
            .send()
            .await?
    };
    match request.response() {
        Ok(files) => Ok(first_path(files).ok().flatten()),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Shows the desktop's file chooser and blocks until it is answered.
pub fn show_file_dialog(
    save: bool,
    title: &str,
    start: &str,
    filters: &[(String, Vec<String>)],
) -> Result<Option<String>, PortalError> {
    show_file_dialog_for(None, save, title, start, filters)
}

/// [`show_file_dialog`] parented to `parent` (X11 or Wayland window).
pub fn show_file_dialog_for(
    parent: Option<Parent>,
    save: bool,
    title: &str,
    start: &str,
    filters: &[(String, Vec<String>)],
) -> Result<Option<String>, PortalError> {
    pollster::block_on(run(parent, save, title, start, filters)).map_err(classify)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(pairs: &[(&str, &str)]) -> Vec<u16> {
        let mut out = Vec::new();
        for (d, g) in pairs {
            out.extend(d.encode_utf16());
            out.push(0);
            out.extend(g.encode_utf16());
            out.push(0);
        }
        out.push(0);
        out
    }

    #[test]
    fn filter_block_round_trips_and_indexes_like_win32() {
        let filters = decode_filters(&block(&[("Models", "*.3dm"), ("Pictures", "*.png;*.JPG")]));
        assert_eq!(
            filters,
            vec![
                ("Models".to_string(), vec!["*.3dm".to_string()]),
                (
                    "Pictures".to_string(),
                    vec!["*.png".to_string(), "*.JPG".to_string()]
                ),
            ]
        );
        assert_eq!(filter_index(Path::new("/x/a.3DM"), &filters), 1);
        assert_eq!(filter_index(Path::new("/x/b.jpg"), &filters), 2);
        assert_eq!(filter_index(Path::new("/x/c.step"), &filters), 0);
        assert!(decode_filters(&[0]).is_empty());
    }

    #[test]
    fn start_path_splits_into_folder_and_name() {
        let dir = std::env::temp_dir();
        assert_eq!(split_start(""), (None, None));
        assert_eq!(
            split_start(&dir.to_string_lossy()),
            (Some(dir.clone()), None)
        );
        let file = dir.join("model.3dm");
        assert_eq!(
            split_start(&file.to_string_lossy()),
            (Some(dir), Some("model.3dm".into()))
        );
    }

    #[test]
    fn missing_session_bus_is_unavailable_not_an_error() {
        // No bus at all: the portal cannot be reached, so the caller must offer
        // its typed-path fallback rather than report a failure.
        std::env::set_var(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/narwhal-bus",
        );
        assert_eq!(
            show_file_dialog(false, "Open", "", &[]),
            Err(PortalError::Unavailable)
        );
    }
}
