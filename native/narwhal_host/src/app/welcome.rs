// SPDX-License-Identifier: GPL-3.0-or-later
//! P-H9: the welcome window's request channel, consumed by the native host.
//!
//! The welcome (native/welcome) supervises narwhal-host with `--native-host` and
//! publishes one atomic, line-oriented request file named by
//! `NARWHAL3D_WELCOME_REQUEST` (vocabulary: `narwhal_startup::request`). This is the
//! native twin of `launch/bootstrap.py::_welcome_request`: claim by rename so a newer
//! publication survives, the final choice wins, `open` opens a recent model,
//! `open-dialog` runs Open, `new` runs New and then sets the admitted unit with a clean
//! baseline. A `.closed` marker beside the request ends polling.

use super::{App, Changed};
use std::path::{Path, PathBuf};

/// The stderr line the welcome waits for before it fades out (welcome READY_MARKER).
pub const READY_MARKER: &str = "[narwhal3d] first presentation released (ui-ready)";

/// The opt-out for a direct start (scripted runs that must not show the welcome).
pub const NO_WELCOME_ENV: &str = "NARWHAL3D_NO_WELCOME";

/// The welcome entry's file name beside narwhal-host.
pub const WELCOME_ENTRY: &str = if cfg!(windows) {
    "narwhal-welcome.exe"
} else {
    "narwhal-welcome"
};

/// Startup window at launch. Today's app always starts through the welcome
/// (narwhal3d.sh -> narwhal-welcome, docs/NATIVE_STARTUP.md), which shows its window
/// (recent files, New/Open, units) and fades out on [`READY_MARKER`]. narwhal-host
/// started DIRECTLY by a user (no request channel, at most a document argument) hands
/// over to the welcome beside it: `(welcome, its arguments)` =
/// `narwhal-welcome --runtime <this host> --native-host -- [document]`, as the welcome's
/// own native start (welcome launch.rs `native_start`). `None` (start as asked) when the
/// welcome started us (`started_by_welcome`), on any `--` option (headless, scripted
/// and test runs), with [`NO_WELCOME_ENV`] set, or when no welcome is installed beside
/// the host.
pub fn welcome_handover(
    args: &[std::ffi::OsString],
    started_by_welcome: bool,
    opted_out: bool,
    host: &Path,
) -> Option<(PathBuf, Vec<std::ffi::OsString>)> {
    if started_by_welcome || opted_out {
        return None;
    }
    if args.len() > 1 || args.iter().any(|a| a.as_encoded_bytes().starts_with(b"-")) {
        return None;
    }
    let welcome = host.parent()?.join(WELCOME_ENTRY);
    if !welcome.is_file() {
        return None;
    }
    let mut out: Vec<std::ffi::OsString> = vec![
        "--runtime".into(),
        host.as_os_str().to_owned(),
        "--native-host".into(),
        "--".into(),
    ];
    out.extend(args.iter().cloned());
    Some((welcome, out))
}

/// The welcome request file, polled from the event loop.
pub struct WelcomeChannel {
    path: PathBuf,
    admitted: Vec<String>,
    done: bool,
}

impl WelcomeChannel {
    /// From the environment the welcome sets; `None` when not started by the welcome.
    pub fn from_env() -> Option<Self> {
        let path = std::env::var_os("NARWHAL3D_WELCOME_REQUEST")?;
        let units = std::env::var("NARWHAL3D_WELCOME_UNITS").unwrap_or_default();
        Some(Self::new(PathBuf::from(path), &units))
    }

    pub fn new(path: PathBuf, admitted_units: &str) -> Self {
        Self {
            path,
            admitted: admitted_units
                .split(',')
                .filter(|u| !u.is_empty())
                .map(str::to_owned)
                .collect(),
            done: false,
        }
    }

    fn closed(&self) -> PathBuf {
        self.path.with_extension("closed")
    }

    /// One poll: the request lines if a new request was published. Polling stops once
    /// the welcome has closed and nothing is left.
    pub fn poll(&mut self) -> Option<Vec<String>> {
        if self.done {
            return None;
        }
        if self.path.is_file() {
            let mut claimed = self.path.clone().into_os_string();
            claimed.push(".reading");
            let claimed = PathBuf::from(claimed);
            let read = std::fs::rename(&self.path, &claimed)
                .and_then(|()| std::fs::read_to_string(&claimed));
            let _ = std::fs::remove_file(&claimed);
            return match read {
                Ok(text) => Some(text.lines().map(str::to_owned).collect()),
                Err(e) => {
                    eprintln!("[narwhal3d] welcome request will retry: {e}");
                    None
                }
            };
        }
        let closed = self.closed();
        if closed.is_file() {
            let _ = std::fs::remove_file(closed);
            self.done = true;
        }
        None
    }

    /// [`poll`](Self::poll), and whether this window should take the keyboard now:
    /// a published request or the close both hide the welcome window, which held it.
    pub fn poll_keyboard(&mut self) -> (Option<Vec<String>>, bool) {
        let was_done = self.done;
        let lines = self.poll();
        let take = lines.is_some() || (!was_done && self.done);
        (lines, take)
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// The `-Units` name the welcome offers as the document unit code.
fn unit_code(name: &str) -> Option<u32> {
    Some(match name {
        "Millimeters" => 2,
        "Centimeters" => 3,
        "Meters" => 4,
        "Inches" => 8,
        "Feet" => 9,
        _ => return None,
    })
}

impl App {
    /// Carries out one welcome request through the real command paths.
    pub fn welcome_request(&mut self, lines: &[String], admitted: &WelcomeChannel) -> Changed {
        let action = lines.first().map(String::as_str).unwrap_or("");
        let arg = lines.get(1).map(String::as_str);
        match (action, arg) {
            ("open", Some(path)) if !path.is_empty() => self.request_file(PathBuf::from(path)),
            ("open-dialog", _) => self.type_text("Open\n"),
            ("new", unit) => {
                let unit = unit.unwrap_or("");
                let Some(code) =
                    unit_code(unit).filter(|_| admitted.admitted.iter().any(|u| u == unit))
                else {
                    eprintln!(
                        "[narwhal3d] welcome refused unit {unit:?}: not in NARWHAL3D_WELCOME_UNITS"
                    );
                    return Changed::default();
                };
                let before = self.history.authority.as_ref().map(|a| a.doc.edit_state());
                let was_dirty = self.is_dirty();
                let c = self.type_text("New\n");
                // New may be held by the unsaved-changes question: units apply only after it
                // actually replaced the document.
                if was_dirty && self.doc_prompt.is_some() {
                    let _ = before;
                    return c;
                }
                let tolerance = self
                    .history
                    .authority
                    .as_ref()
                    .map_or(0.001, |a| a.doc.units().1);
                let c = self.apply_units(code, false, tolerance);
                self.mark_clean();
                c
            }
            _ => {
                eprintln!("[narwhal3d] welcome request refused: {lines:?}");
                Changed::default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nw-welcome-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_direct_start_hands_over_to_the_welcome_beside_the_host() {
        let d = dir("handover");
        let host = d.join("narwhal-host");
        let os = |v: &[&str]| v.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        // No welcome installed: start as asked.
        assert!(welcome_handover(&[], false, false, &host).is_none());
        std::fs::write(d.join(WELCOME_ENTRY), b"").unwrap();
        let (welcome, args) = welcome_handover(&[], false, false, &host).expect("handover");
        assert_eq!(welcome, d.join(WELCOME_ENTRY));
        assert_eq!(
            args,
            vec![
                std::ffi::OsString::from("--runtime"),
                host.clone().into_os_string(),
                "--native-host".into(),
                "--".into()
            ]
        );
        let (_, args) = welcome_handover(&os(&["m.3dm"]), false, false, &host).unwrap();
        assert_eq!(args.last().unwrap(), "m.3dm", "the document is forwarded");
        // Started by the welcome, opted out, or a scripted/headless run: no handover.
        assert!(welcome_handover(&[], true, false, &host).is_none());
        assert!(welcome_handover(&[], false, true, &host).is_none());
        assert!(welcome_handover(&os(&["--headless"]), false, false, &host).is_none());
        assert!(welcome_handover(&os(&["a.3dm", "b.3dm"]), false, false, &host).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The final published choice is claimed once; `.closed` ends polling.
    #[test]
    fn channel_claims_once_and_stops_when_closed() {
        let d = dir("channel");
        let req = d.join("welcome.request");
        let mut ch = WelcomeChannel::new(req.clone(), "Millimeters,Inches");
        assert_eq!(ch.poll(), None);
        std::fs::write(&req, "new\nInches\n").unwrap();
        assert_eq!(ch.poll(), Some(vec!["new".into(), "Inches".into()]));
        assert!(!req.exists(), "claimed");
        assert_eq!(ch.poll(), None, "consumed once");
        std::fs::write(d.join("welcome.closed"), "").unwrap();
        assert_eq!(ch.poll(), None);
        assert!(ch.is_done());
        std::fs::write(&req, "open-dialog\n").unwrap();
        assert_eq!(ch.poll(), None, "no polling after the welcome closed");
        std::fs::remove_dir_all(d).unwrap();
    }

    /// New + unit from the welcome: a fresh clean document in that unit; a unit the
    /// welcome did not admit changes nothing.
    #[test]
    fn new_in_inches_sets_units_and_stays_clean() {
        let mut a = app();
        let ch = WelcomeChannel::new(PathBuf::from("/nonexistent"), "Millimeters,Inches");
        a.welcome_request(&["new".into(), "Inches".into()], &ch);
        let units = a.history.authority.as_ref().map(|x| x.doc.units().0);
        assert_eq!(units, Some(8), "Inches");
        assert!(!a.is_dirty(), "a clean baseline after New");
        a.welcome_request(&["new".into(), "Feet".into()], &ch);
        let units = a.history.authority.as_ref().map(|x| x.doc.units().0);
        assert_eq!(units, Some(8), "Feet is not admitted here");
    }

    /// Open from Recent goes through the real open path (a missing file is reported).
    #[test]
    fn open_recent_uses_the_open_path() {
        let mut a = app();
        let ch = WelcomeChannel::new(PathBuf::from("/nonexistent"), "");
        let d = dir("open");
        let missing = d.join("gone.3dm");
        a.welcome_request(&["open".into(), missing.display().to_string()], &ch);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("gone.3dm"), "{t}");
        std::fs::remove_dir_all(d).unwrap();
    }
}
