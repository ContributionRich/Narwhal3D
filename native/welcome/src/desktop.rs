//! Linux desktop integration for a source checkout: the .desktop entry, the
//! project and .3dm file types, and the file-manager thumbnailer. The desktop's
//! own registration tools (xdg-mime, update-mime-database, ...) are invoked
//! when present, exactly as before; their absence is not an error.
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Bytes `xdg-mime` sees in the probe file used to discover the .3dm type.
pub const PROBE_3DM: &[u8] = b"3D Geometry File Format         ";
const PROJECT_TYPE: &str = "application/x-narwhal3d-project";
/// The only desktop entry this app installs.
const DESKTOP_ID: &str = "narwhal3d.desktop";

/// Every location the integration reads or writes.
pub struct Layout {
    pub root: PathBuf,
    pub desktop_template: PathBuf,
    pub app_dir: PathBuf,
    pub desktop_file: PathBuf,
    pub mime_xml: PathBuf,
    pub project_mime_xml: PathBuf,
    pub mime_dir: PathBuf,
    pub thumbnailer_template: PathBuf,
    pub thumbnailer_file: PathBuf,
    /// Document-core candidates, in order (empty entries are skipped).
    pub document_cores: Vec<PathBuf>,
}

impl Layout {
    pub fn new(
        root: &Path,
        platform: &str,
        arch: &str,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, String> {
        let home = PathBuf::from(env("HOME").ok_or("HOME is not set")?);
        let share = home.join(".local/share");
        // The thumbnailer follows XDG_DATA_HOME whenever it is non-empty.
        let data = env("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| share.clone());
        let core = if platform == "windows" {
            "narwhal-document-core.exe"
        } else {
            "narwhal-document-core"
        };
        let pair = format!("{platform}-{arch}");
        let mut document_cores: Vec<PathBuf> = env("NARWHAL_DOCUMENT_CORE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .into_iter()
            .collect();
        document_cores.extend([
            root.join(format!("runtime/{pair}/bin")).join(core),
            root.join(format!("artifacts/document-core/{pair}"))
                .join(core),
            root.join("native/document_core/target/release").join(core),
        ]);
        let app_dir = share.join("applications");
        Ok(Layout {
            root: root.to_path_buf(),
            desktop_template: root.join("launch/narwhal3d.desktop.in"),
            desktop_file: app_dir.join(DESKTOP_ID),
            app_dir,
            mime_xml: root.join("launch/narwhal3d-3dm.xml"),
            project_mime_xml: root.join("launch/narwhal3d-project.xml"),
            mime_dir: share.join("mime"),
            thumbnailer_template: root.join("launch/narwhal3d.thumbnailer.in"),
            thumbnailer_file: data.join("thumbnailers/narwhal3d.thumbnailer"),
            document_cores,
        })
    }
}

/// Where a host tool would run from, or None when it is not installed.
pub type Finder<'a> = &'a dyn Fn(&str) -> Option<PathBuf>;

/// A tool on PATH, as `command -v` finds it.
pub fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn out(line: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

fn quiet(tool: &Path, args: &[&std::ffi::OsStr]) -> bool {
    Command::new(tool)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Replace every `__ROOT__` (all occurrences, every line).
pub fn desktop_entry(template: &str, root: &str) -> String {
    template.replace("__ROOT__", root)
}

/// The thumbnailer: every `__DOCUMENT_CORE__`, and the first `__MIME_TYPES__` on each line.
pub fn thumbnailer(template: &str, core: &str, types: &str) -> String {
    let text = template.replace("__DOCUMENT_CORE__", core);
    map_lines(&text, |line| line.replacen("__MIME_TYPES__", types, 1))
}

/// Add `type;` to the front of every `MimeType=` line unless one already lists it.
pub fn add_mime_type(entry: &str, mime: &str) -> String {
    let listed = entry.lines().any(|line| {
        line.strip_prefix("MimeType=")
            .is_some_and(|rest| rest.contains(&format!("{mime};")))
    });
    if listed {
        return entry.to_string();
    }
    map_lines(entry, |line| match line.strip_prefix("MimeType=") {
        Some(rest) => format!("MimeType={mime};{rest}"),
        None => line.to_string(),
    })
}

fn map_lines(text: &str, f: impl Fn(&str) -> String) -> String {
    let mut result = String::with_capacity(text.len());
    for piece in text.split_inclusive('\n') {
        let (line, end) = match piece.strip_suffix('\n') {
            Some(line) => (line, "\n"),
            None => (piece, ""),
        };
        result.push_str(&f(line));
        result.push_str(end);
    }
    result
}

/// True when a document core's `--capabilities` output lists file previews.
pub fn has_file_previews(capabilities: &str) -> bool {
    capabilities.lines().any(|line| line == "file-preview-v1")
}

/// The thumbnailer's MIME list, including the discovered .3dm type once.
pub fn thumbnail_types(three_dm: Option<&str>) -> String {
    let mut types = format!("{PROJECT_TYPE};application/x-3dm;");
    if let Some(t) = three_dm.filter(|t| !t.is_empty()) {
        if !types.contains(&format!("{t};")) {
            types.push_str(t);
            types.push(';');
        }
    }
    types
}

fn newer(a: &Path, b: &Path) -> bool {
    match (
        a.metadata().and_then(|m| m.modified()),
        b.metadata().and_then(|m| m.modified()),
    ) {
        (Ok(_), Err(_)) => true,
        (Ok(x), Ok(y)) => x > y,
        _ => false,
    }
}

/// Whether a launch should (re)install: no entry yet, or a template changed.
pub fn needs_refresh(layout: &Layout) -> bool {
    !layout.desktop_file.is_file()
        || newer(&layout.desktop_template, &layout.desktop_file)
        || newer(&layout.thumbnailer_template, &layout.desktop_file)
}

fn install_mime_package(layout: &Layout, xml: &Path, find: Finder) {
    if !xml.is_file() {
        return;
    }
    let Some(update) = find("update-mime-database") else {
        return;
    };
    let packages = layout.mime_dir.join("packages");
    if fs::create_dir_all(&packages).is_ok()
        && fs::copy(xml, packages.join(xml.file_name().unwrap())).is_ok()
    {
        quiet(&update, &[layout.mime_dir.as_os_str()]);
    }
}

/// `xdg-mime default narwhal3d.desktop <type>`.
fn set_default(xdg: &Path, mime: &std::ffi::OsStr) {
    quiet(xdg, &["default".as_ref(), DESKTOP_ID.as_ref(), mime]);
}

fn register_project(layout: &Layout, find: Finder) {
    let Some(xdg) = find("xdg-mime") else {
        return;
    };
    install_mime_package(layout, &layout.project_mime_xml, find);
    set_default(&xdg, PROJECT_TYPE.as_ref());
    out("[narwhal3d] .narwhal projects open with Narwhal 3D");
}

fn query_type(xdg: &Path, probe: &Path) -> String {
    Command::new(xdg)
        .args(["query".as_ref(), "filetype".as_ref(), probe.as_os_str()])
        .stderr(Stdio::null())
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim_end_matches('\n')
                .to_string()
        })
        .unwrap_or_default()
}

fn register_3dm(layout: &Layout, find: Finder) -> Option<String> {
    let xdg = find("xdg-mime")?;
    let probe_dir = std::env::temp_dir().join(format!("narwhal3d-probe-{}", std::process::id()));
    fs::create_dir(&probe_dir).ok()?;
    let probe = probe_dir.join("probe.3dm");
    let mut found = String::new();
    if fs::write(&probe, PROBE_3DM).is_ok() {
        found = query_type(&xdg, &probe);
        let unknown =
            found.is_empty() || found == "application/octet-stream" || found == "text/plain";
        if unknown && layout.mime_xml.is_file() && find("update-mime-database").is_some() {
            install_mime_package(layout, &layout.mime_xml, find);
            found = query_type(&xdg, &probe);
        }
    }
    let _ = fs::remove_dir_all(&probe_dir);
    if found.is_empty() || found == "application/octet-stream" {
        return None;
    }
    if let Ok(entry) = fs::read_to_string(&layout.desktop_file) {
        let updated = add_mime_type(&entry, &found);
        if updated != entry {
            let _ = fs::write(&layout.desktop_file, updated);
        }
    }
    set_default(&xdg, found.as_ref());
    out(&format!(
        "[narwhal3d] .3dm files ({found}) open with Narwhal 3D"
    ));
    Some(found)
}

fn preview_core(layout: &Layout) -> Option<PathBuf> {
    layout.document_cores.iter().find_map(|candidate| {
        if !is_executable(candidate) {
            return None;
        }
        let output = Command::new(candidate)
            .arg("--capabilities")
            .stderr(Stdio::null())
            .output()
            .ok()?;
        has_file_previews(&String::from_utf8_lossy(&output.stdout)).then(|| candidate.clone())
    })
}

fn install_thumbnailer(layout: &Layout, three_dm: Option<&str>) {
    let core = preview_core(layout);
    let template = fs::read_to_string(&layout.thumbnailer_template);
    let (Some(core), Ok(template)) = (core, template) else {
        let _ = fs::remove_file(&layout.thumbnailer_file);
        out("[narwhal3d] no document core with file previews; file-manager thumbnails not installed");
        return;
    };
    let Some(parent) = layout.thumbnailer_file.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let text = thumbnailer(
        &template,
        &core.to_string_lossy(),
        &thumbnail_types(three_dm),
    );
    let _ = fs::write(&layout.thumbnailer_file, text);
    out(&format!(
        "[narwhal3d] file-manager thumbnails: {}",
        layout.thumbnailer_file.display()
    ));
}

/// Write the desktop entry, file types and thumbnailer.
pub fn install(layout: &Layout, find: Finder) {
    let Ok(template) = fs::read_to_string(&layout.desktop_template) else {
        eprintln!(
            "[narwhal3d] no desktop template at {}; skipping install",
            layout.desktop_template.display()
        );
        return;
    };
    if fs::create_dir_all(&layout.app_dir).is_err() {
        eprintln!("[narwhal3d] cannot create {}", layout.app_dir.display());
        return;
    }
    let _ = fs::write(
        &layout.desktop_file,
        desktop_entry(&template, &layout.root.to_string_lossy()),
    );
    register_project(layout, find);
    let three_dm = register_3dm(layout, find);
    install_thumbnailer(layout, three_dm.as_deref());
    if let Some(validate) = find("desktop-file-validate") {
        let _ = Command::new(validate).arg(&layout.desktop_file).status();
    }
    if let Some(update) = find("update-desktop-database") {
        quiet(&update, &[layout.app_dir.as_os_str()]);
    }
    out(&format!(
        "[narwhal3d] installed {}",
        layout.desktop_file.display()
    ));
}

/// Remove everything `install` wrote.
pub fn uninstall(layout: &Layout, find: Finder) {
    let packages = layout.mime_dir.join("packages");
    for path in [
        layout.desktop_file.clone(),
        layout.thumbnailer_file.clone(),
        packages.join(layout.project_mime_xml.file_name().unwrap()),
        packages.join(layout.mime_xml.file_name().unwrap()),
    ] {
        let _ = fs::remove_file(path);
    }
    if let Some(update) = find("update-mime-database").filter(|_| layout.mime_dir.is_dir()) {
        quiet(&update, &[layout.mime_dir.as_os_str()]);
    }
    if let Some(update) = find("update-desktop-database").filter(|_| layout.app_dir.is_dir()) {
        quiet(&update, &[layout.app_dir.as_os_str()]);
    }
    out("[narwhal3d] removed the desktop entry, file types and thumbnailer");
}

/// `--desktop install|uninstall|refresh --root R --platform P --arch A`.
pub fn run(args: &[String]) -> Result<(), String> {
    let action = args.first().ok_or("--desktop needs an action")?.clone();
    let mut root = None;
    let mut platform = None;
    let mut arch = None;
    let mut rest = args[1..].iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--root" => root = Some(PathBuf::from(value)),
            "--platform" => platform = Some(value.clone()),
            "--arch" => arch = Some(value.clone()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    let root = root.ok_or("--root is required")?;
    let platform = platform.ok_or("--platform is required")?;
    let arch = arch.ok_or("--arch is required")?;
    let layout = Layout::new(&root, &platform, &arch, |k| std::env::var(k).ok())?;
    match action.as_str() {
        "install" => install(&layout, &on_path),
        "uninstall" => uninstall(&layout, &on_path),
        "refresh" => {
            if needs_refresh(&layout) {
                install(&layout, &on_path)
            }
        }
        other => return Err(format!("unknown desktop action {other}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_substitute_like_the_launcher_did() {
        assert_eq!(
            desktop_entry("Exec=__ROOT__/x %f\nIcon=__ROOT__/i\n", "/r"),
            "Exec=/r/x %f\nIcon=/r/i\n"
        );
        assert_eq!(
            thumbnailer(
                "A=__DOCUMENT_CORE__ __DOCUMENT_CORE__\nM=__MIME_TYPES____MIME_TYPES__\n",
                "/c",
                "t;"
            ),
            "A=/c /c\nM=t;__MIME_TYPES__\n"
        );
    }

    #[test]
    fn mime_type_is_added_once_to_every_mimetype_line() {
        let entry = "Name=N\nMimeType=application/x-narwhal3d-project;\nX=1";
        let added = add_mime_type(entry, "model/x-3dm");
        assert_eq!(
            added,
            "Name=N\nMimeType=model/x-3dm;application/x-narwhal3d-project;\nX=1"
        );
        assert_eq!(add_mime_type(&added, "model/x-3dm"), added);
    }

    #[test]
    fn capabilities_and_types() {
        assert!(has_file_previews("a\nfile-preview-v1\nb"));
        assert!(!has_file_previews("file-preview-v10\nxfile-preview-v1"));
        let base = "application/x-narwhal3d-project;application/x-3dm;";
        assert_eq!(thumbnail_types(None), base);
        assert_eq!(thumbnail_types(Some("application/x-3dm")), base);
        assert_eq!(thumbnail_types(Some("model/x")), format!("{base}model/x;"));
        assert_eq!(PROBE_3DM.len(), 32);
    }

    #[test]
    fn layout_paths_and_refresh_rule() {
        let dir = std::env::temp_dir().join(format!("nw-desktop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("root/launch")).unwrap();
        let home = dir.join("home");
        let h = home.to_string_lossy().into_owned();
        let env = |k: &str| match k {
            "HOME" => Some(h.clone()),
            "XDG_DATA_HOME" => Some("rel".to_string()),
            _ => None,
        };
        let layout = Layout::new(&dir.join("root"), "linux", "x86_64", env).unwrap();
        assert_eq!(
            layout.desktop_file,
            home.join(".local/share/applications/narwhal3d.desktop")
        );
        assert_eq!(
            layout.thumbnailer_file,
            PathBuf::from("rel/thumbnailers/narwhal3d.thumbnailer")
        );
        assert_eq!(layout.document_cores.len(), 3);
        assert!(needs_refresh(&layout), "no entry yet");
        fs::create_dir_all(&layout.app_dir).unwrap();
        fs::write(&layout.desktop_template, "t").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&layout.desktop_file, "d").unwrap();
        assert!(!needs_refresh(&layout));
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&layout.thumbnailer_template, "t").unwrap();
        assert!(needs_refresh(&layout), "a newer template refreshes");
        fs::remove_dir_all(&dir).unwrap();
    }
}
