//! UI-bundle isolated export and drift-safe snapshot assembly.
//!
//! Rust owns the isolation environment, the Blender subprocess admission, the
//! source/asset copy, JSON publication and the drift decision. The recursive
//! Python inventory helpers and Blender itself stay host compatibility
//! boundaries; this module never embeds their algorithms as strings.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const UI_MARKER: &str = "UI DATA EXPORTED:";
const MAX_FILE: usize = 16 * 1024 * 1024;
const MAX_TOTAL: usize = 128 * 1024 * 1024;
const MAX_PROBE: usize = 256 * 1024 * 1024;
const MAX_EXPORT_OUTPUT: usize = 8 * 1024 * 1024;
const EXPORT_TIMEOUT: Duration = Duration::from_secs(240);
const PROBE_TIMEOUT: Duration = Duration::from_secs(120);

const PLAYGROUND_FILES: [&str; 12] = [
    "app.js",
    "style.css",
    "welcome.js",
    "welcome.css",
    "dialogs.js",
    "dialogs.css",
    "fonts/Inter.woff2",
    "fonts/OFL-1.1.txt",
    "fonts/Ubuntu-Light.ttf",
    "fonts/UFL.txt",
    "fonts/README.md",
    "references/workspace-light.png",
];

const PREVIEW_ROOTS: [(&str, &str); 2] = [
    ("scripts/ui_bundle/index.html", "index.html"),
    ("docs/UI_DESIGNER_BUNDLE.md", "README.md"),
];

const SURFACES: [(&str, &[&str]); 12] = [
    (
        "shell/layout",
        &[
            "ui.py",
            "views.py",
            "uiscale.py",
            "theme_bindings.py",
            "design.py",
        ],
    ),
    (
        "menus/toolbars/flyouts/tooltips",
        &[
            "menubar.py",
            "menubar_resource_data.py",
            "toolbars.py",
            "toolbar_data.py",
            "flyout_icon_data.py",
        ],
    ),
    (
        "console/history/autocomplete/options",
        &[
            "cmdbar.py",
            "command_history.py",
            "shell_input.py",
            "textfield.py",
            "options.py",
        ],
    ),
    (
        "viewports/title menus/navigation/grid/selection/gumball",
        &[
            "views.py",
            "viewport_menu_data.py",
            "navigate.py",
            "grid_render.py",
            "select.py",
            "gumball.py",
            "preview.py",
        ],
    ),
    (
        "right/Layers",
        &["rightpanel.py", "layers.py", "layer_commands.py"],
    ),
    (
        "right/Properties",
        &["rightpanel.py", "object_properties.py"],
    ),
    (
        "right/Display",
        &[
            "rightpanel.py",
            "native_display_modes.py",
            "display_commands.py",
        ],
    ),
    ("right/Bug Report", &["bugreport.py", "textfield.py"]),
    (
        "right/AI chat",
        &[
            "ai_assistant.py",
            "ai_transport.py",
            "textfield.py",
            "ui.py",
        ],
    ),
    (
        "right/AI settings popup",
        &["ai_settings_popup.py", "glyphs.py", "preferences.py"],
    ),
    (
        "status/snaps/units/filters",
        &["statusbar.py", "osnap.py", "units.py"],
    ),
    (
        "dialogs/preferences/files/print/color",
        &[
            "shell_popup.py",
            "preferences.py",
            "filedialog.py",
            "printdialog.py",
            "colordialog.py",
        ],
    ),
];

const NATIVE_ROOTS: [&str; 4] = [
    "native/welcome",
    "native/pure_core",
    "native/selection_core",
    "native/platform_core",
];

/// The export child receives only this allowlist, never the caller's environment.
pub fn clean_env(home: &Path) -> BTreeMap<String, String> {
    let home = home.to_string_lossy().into_owned();
    BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), home.clone()),
        ("LANG".into(), "C.UTF-8".into()),
        ("XDG_CONFIG_HOME".into(), format!("{home}/config")),
        ("XDG_DATA_HOME".into(), format!("{home}/data")),
        ("XDG_CACHE_HOME".into(), format!("{home}/cache")),
        ("PYTHONDONTWRITEBYTECODE".into(), "1".into()),
        ("NARWHAL3D_NO_DIALOGS".into(), "1".into()),
        ("NARWHAL3D_THEME".into(), "light".into()),
    ])
}

pub fn sha_hex(data: &[u8]) -> String {
    crate::sha(data)
}

/// Frozen JSON publication shape: two-space indent, sorted keys, final newline.
pub fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| format!("serialize JSON: {e}"))?;
    fs::write(path, format!("{text}\n")).map_err(|e| format!("write {}: {e}", path.display()))
}

fn safe_rel(rel: &str) -> Result<(), String> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\\')
        || rel.contains(':')
        || rel
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(format!("unsafe/excluded bundle path: {rel}"));
    }
    Ok(())
}

fn no_symlink(path: &Path, root: &Path) -> Result<(), String> {
    let mut at = path;
    while at != root {
        match fs::symlink_metadata(at) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("symlink input refused: {}", path.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("inspect {}: {e}", at.display())),
            Ok(_) => {}
        }
        match at.parent() {
            Some(parent) => at = parent,
            None => break,
        }
    }
    Ok(())
}

fn copy_input(
    root: &Path,
    stage: &Path,
    rel: &str,
    destination: &str,
    data: &[u8],
    inputs: &mut Map<String, Value>,
) -> Result<(), String> {
    safe_rel(rel)?;
    safe_rel(destination)?;
    if data.len() > MAX_FILE {
        return Err(format!("oversized input: {rel}"));
    }
    let target = stage.join(destination);
    if let Some(parent) = target.parent() {
        no_symlink(parent, stage)?;
    }
    no_symlink(&root.join(rel), root)?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    fs::write(&target, data).map_err(|e| format!("write {}: {e}", target.display()))?;
    inputs.insert(
        rel.to_string(),
        json!({"bundle_path":destination,"sha256":sha_hex(data),"bytes":data.len()}),
    );
    Ok(())
}

fn asset_destination(rel: &str) -> String {
    if let Some(tail) = rel.strip_prefix("narwhal3d/icons/") {
        format!("assets/icons/{tail}")
    } else if rel.starts_with("artwork/") {
        // Frozen Python mapping keeps the artwork/ segment (`assets/artwork/...`);
        // dropping it collides artwork originals with runtime icons.
        format!("assets/{rel}")
    } else {
        format!("assets/branding/{}", rel.rsplit('/').next().unwrap_or(rel))
    }
}

fn preview_targets() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = PREVIEW_ROOTS
        .iter()
        .map(|(src, dst)| (src.to_string(), dst.to_string()))
        .collect();
    out.extend(PLAYGROUND_FILES.iter().map(|name| {
        (
            format!("scripts/ui_bundle/{name}"),
            format!("playground/{name}"),
        )
    }));
    out
}

/// A single source/asset snapshot gathered by the compatibility probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub sources: BTreeMap<String, Vec<u8>>,
    pub assets: BTreeMap<String, Vec<u8>>,
    pub preview: BTreeMap<String, Vec<u8>>,
    pub symbols: Value,
}

impl Snapshot {
    fn from_packet(value: &Value) -> Result<Snapshot, String> {
        fn decode_map(field: &str, value: &Value) -> Result<BTreeMap<String, Vec<u8>>, String> {
            let object = value[field]
                .as_object()
                .ok_or_else(|| format!("inventory packet has no {field} map"))?;
            object
                .iter()
                .map(|(rel, encoded)| {
                    safe_rel(rel)?;
                    let text = encoded
                        .as_str()
                        .ok_or_else(|| format!("{field} entry {rel} is not base64 text"))?;
                    let bytes = STANDARD
                        .decode(text)
                        .map_err(|e| format!("invalid base64 for {rel}: {e}"))?;
                    if bytes.len() > MAX_FILE {
                        return Err(format!("oversized input: {rel}"));
                    }
                    Ok((rel.clone(), bytes))
                })
                .collect()
        }
        let symbols = value["symbols"].clone();
        if !symbols.is_object() {
            return Err("inventory packet has no symbols map".into());
        }
        Ok(Snapshot {
            sources: decode_map("sources", value)?,
            assets: decode_map("assets", value)?,
            preview: decode_map("preview", value)?,
            symbols,
        })
    }

    fn all_bytes(&self) -> BTreeMap<&str, &[u8]> {
        let mut out = BTreeMap::new();
        for (rel, data) in &self.sources {
            out.insert(rel.as_str(), data.as_slice());
        }
        for (rel, data) in &self.assets {
            out.insert(rel.as_str(), data.as_slice());
        }
        for (rel, data) in &self.preview {
            out.insert(rel.as_str(), data.as_slice());
        }
        out
    }
}

fn read_capped(mut reader: impl Read, cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    while out.len() <= cap {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n.min(cap + 1 - out.len())]),
            Err(_) => break,
        }
    }
    out
}

fn bounded_wait(
    mut child: Child,
    timeout: Duration,
    cap: usize,
    label: &str,
) -> Result<(Vec<u8>, Vec<u8>, ExitStatus), String> {
    let mut stdout = child.stdout.take().ok_or("stdout pipe missing")?;
    let mut stderr = child.stderr.take().ok_or("stderr pipe missing")?;
    let out_thread = thread::spawn(move || read_capped(&mut stdout, cap));
    let err_thread = thread::spawn(move || read_capped(&mut stderr, cap));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("{label} wait failed: {e}"))?
        {
            break status;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err(format!("{label} timed out after {}s", timeout.as_secs()));
        }
        thread::sleep(Duration::from_millis(20));
    };
    let stdout = out_thread
        .join()
        .map_err(|_| format!("{label} stdout reader failed"))?;
    let stderr = err_thread
        .join()
        .map_err(|_| format!("{label} stderr reader failed"))?;
    Ok((stdout, stderr, status))
}

fn tail(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let start = text.len() - limit;
    let mut at = start;
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    &text[at..]
}

/// Gather the inventory through the narrow Python compatibility adapter.
pub fn real_probe(root: &Path, python: &str) -> Result<Snapshot, String> {
    let script = root.join("scripts/build_ui_bundle.py");
    let script = script
        .to_str()
        .ok_or("inventory probe path is not UTF-8")?
        .to_string();
    let child = Command::new(python)
        .args(["-B", &script, "--emit-inventory"])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("missing inventory helper: {e}"))?;
    let (stdout, stderr, status) =
        bounded_wait(child, PROBE_TIMEOUT, MAX_PROBE, "inventory probe")?;
    if !status.success() {
        return Err(format!(
            "inventory helper failed: {}",
            tail(&String::from_utf8_lossy(&stderr), 2000)
        ));
    }
    let value = crate::strict_json::parse(&stdout)
        .map_err(|e| format!("malformed inventory packet: {e}"))?;
    Snapshot::from_packet(&value)
}

static HOME_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn isolated_home() -> Result<PathBuf, String> {
    for _ in 0..64 {
        let n = HOME_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("narwhal-ui-home-{}-{n}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("isolated home: {e}")),
        }
    }
    Err("isolated home: no unique temporary directory".into())
}

/// Admit a Blender export: exit zero and the explicit marker are both required.
pub fn validate_export(
    ok: bool,
    stdout: &str,
    stderr: &str,
    out: &Path,
) -> Result<(Value, String), String> {
    if !ok || !stdout.contains(UI_MARKER) {
        return Err(format!(
            "UI export failed (no fallback data):\n{}{}",
            tail(stdout, 2500),
            tail(stderr, 1500)
        ));
    }
    let marker = stdout
        .lines()
        .find(|line| line.starts_with(UI_MARKER))
        .unwrap_or(UI_MARKER)
        .to_string();
    let bytes = fs::read(out.join("ui_data.json")).map_err(|e| format!("ui_data.json: {e}"))?;
    let data = crate::strict_json::parse(&bytes).map_err(|e| format!("ui_data.json: {e}"))?;
    Ok((data, marker))
}

pub fn real_export(out: &Path, root: &Path) -> Result<(Value, String), String> {
    fs::create_dir_all(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let home = isolated_home()?;
    let result = (|| {
        let blender = root.join("tools/blender-patched/blender");
        let script = root.join("scripts/ui_bundle_export.py");
        let out_arg = out
            .to_str()
            .ok_or("export destination is not UTF-8")?
            .to_string();
        let script_arg = script
            .to_str()
            .ok_or("export script path is not UTF-8")?
            .to_string();
        let child = Command::new(&blender)
            .args([
                "-b",
                "--factory-startup",
                "--python-exit-code",
                "1",
                "--python",
                &script_arg,
                "--",
                &out_arg,
            ])
            .current_dir(root)
            .env_clear()
            .envs(clean_env(&home))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("missing Blender export helper: {e}"))?;
        let (stdout, stderr, status) =
            bounded_wait(child, EXPORT_TIMEOUT, MAX_EXPORT_OUTPUT, "UI export")?;
        validate_export(
            status.success(),
            &String::from_utf8_lossy(&stdout),
            &String::from_utf8_lossy(&stderr),
            out,
        )
    })();
    let _ = fs::remove_dir_all(&home);
    result
}

fn walk_python(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_symlink() {
            return Err(format!("symlink input refused: {}", path.display()));
        }
        if path.is_dir() {
            if name != "__pycache__" {
                walk_python(root, &path, out)?;
            }
        } else if name.ends_with(".py") {
            out.push(
                path.strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    Ok(())
}

fn utc_now() -> String {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = elapsed.as_secs() as i64;
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}+00:00",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        elapsed.subsec_micros()
    )
}

fn coverage_value(root: &Path, snapshot: &Snapshot, data: &Value) -> Result<Value, String> {
    let mut outside = Vec::new();
    walk_python(root, &root.join("narwhal3d"), &mut outside)?;
    outside.retain(|rel| !snapshot.sources.contains_key(rel));
    outside.sort();
    let inspector: Vec<&Value> = data["inspector_tabs"]
        .as_array()
        .ok_or("export data has no inspector_tabs")?
        .iter()
        .collect();
    let surfaces: Map<String, Value> = SURFACES
        .iter()
        .map(|(name, files)| {
            (
                name.to_string(),
                Value::Array(
                    files
                        .iter()
                        .map(|file| Value::String(format!("source/narwhal3d/{file}")))
                        .collect(),
                ),
            )
        })
        .collect();
    let tabs: Vec<Value> = inspector.iter().map(|tab| tab["name"].clone()).collect();
    // Fail closed on malformed export data (the Python producer indexed these
    // keys directly); never fabricate a zero count.
    let categories = data["categories"]
        .as_array()
        .ok_or("export data has no categories")?
        .len();
    let menus = data["menus"]
        .as_array()
        .ok_or("export data has no menus")?
        .len();
    Ok(json!({
        "surfaces": surfaces,
        "native_ui_sources": NATIVE_ROOTS,
        "source_count": snapshot.sources.len(),
        "asset_count": snapshot.assets.len(),
        "source_rule": "UI entry points + recursive local Python imports + reviewed public sources of named native UI crates; source only, not runnable app",
        "package_modules_outside_closure": outside,
        "screenshots": {"status": "reference included", "files": ["playground/references/workspace-light.png"], "reason": "Inspected blank application UI-report capture; no user document or VM imagery"},
        "fonts": {"actual": "Blender blf font_id 0; runtime-supplied UI font", "source": "source/narwhal3d/ui.py:_DEFAULT_FONT_ID",
                  "packaged": "Inter.woff2 from Blender source (OFL-1.1) and Ubuntu-Light.ttf from egui default fonts (UFL), original files and license notices included",
                  "playground": "Matching font files; browser and BLF/egui rasterization can differ"},
        "mocks": ["browser interactions", "sample document/layers/properties", "AI transcript/status/model discovery", "bug draft", "viewport grid"],
        "editable_preview": ["all authored menus and submenus", "all category tools and flyouts", "five inspector panels", "AI settings", "welcome New/Recent/Open/About/loading", "Print Setup", "overlap picker", "units and tolerance", "Fillet Radius", "Gumball and all three context menus", "viewport tab menus", "View preferences", "file/color/save prompts as OS-layout approximations"],
                "browser_validation": "Run source/scripts/ui_bundle/test_preview.cjs against an extracted package; receipts are separate from source-backed layout coverage",
                        "source_only": ["CAD geometry and command execution", "unmodeled command-specific dialogs/operators: inspect source_symbols.json"],
        "excluded": ["credentials and environment values", "preferences and recent files", "user models", "bug report content", "VM captures", "More_Data", "vendor/runtime", "compiled artifacts", "old design packs"],
        "categories": categories,
        "menus": menus,
        "inspector_tabs": tabs,
    }))
}

fn stage_files(stage: &Path) -> Result<(Map<String, Value>, usize), String> {
    let mut out = Map::new();
    let mut total = 0usize;
    let mut stack = vec![stage.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("read {}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())?
                .file_type()
                .is_symlink()
            {
                return Err(format!("symlink in stage: {}", path.display()));
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(stage)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = fs::read(&path).map_err(|e| format!("read {rel}: {e}"))?;
                if bytes.len() > MAX_FILE {
                    return Err(format!("oversized staged file: {rel}"));
                }
                total += bytes.len();
                out.insert(rel, json!({"sha256":sha_hex(&bytes),"bytes":bytes.len()}));
            }
        }
    }
    if total > MAX_TOTAL {
        return Err("bundle size limit exceeded".into());
    }
    Ok((out, total))
}

pub type ProbeFn = dyn Fn(&Path, &str) -> Result<Snapshot, String>;
pub type ExportFn = dyn Fn(&Path, &Path) -> Result<(Value, String), String>;

/// Orchestrate one prepare pass. `check_drift` is the single publication gate.
pub fn prepare_with(
    stage: &Path,
    root: &Path,
    python: &str,
    probe: &ProbeFn,
    export: &ExportFn,
) -> Result<Value, String> {
    let before = probe(root, python)?;
    let mut inputs = Map::new();
    for (rel, data) in &before.sources {
        copy_input(
            root,
            stage,
            rel,
            &format!("source/{rel}"),
            data,
            &mut inputs,
        )?;
    }
    for (rel, data) in &before.assets {
        copy_input(root, stage, rel, &asset_destination(rel), data, &mut inputs)?;
    }
    for (key, dst) in preview_targets() {
        let data = before
            .preview
            .get(&key)
            .ok_or_else(|| format!("required input missing: {key}"))?;
        copy_input(root, stage, &key, &dst, data, &mut inputs)?;
    }
    let export_dir = stage.join("data");
    let (data, marker) = export(&export_dir, root)?;
    write_json(&stage.join("data/source_symbols.json"), &before.symbols)?;
    write_json(
        &stage.join("data/coverage.json"),
        &coverage_value(root, &before, &data)?,
    )?;

    let after = probe(root, python)?;
    if before.sources != after.sources
        || before.assets != after.assets
        || before.preview != after.preview
    {
        return Err("working source/assets changed during export; wait for Main and retry".into());
    }
    let current = after.all_bytes();
    for (rel, record) in &inputs {
        let bytes = current
            .get(rel.as_str())
            .ok_or_else(|| format!("required input missing: {rel}"))?;
        if sha_hex(bytes) != record["sha256"] {
            return Err(format!("input changed during export: {rel}"));
        }
    }

    let (files, _) = stage_files(stage)?;
    write_json(
        &stage.join("MANIFEST.json"),
        &json!({
            "schema": 1,
            "created_utc": utc_now(),
            "provenance": "Exact working-tree bytes, NOT a commit snapshot. Inputs rechecked after export.",
            "files": files,
            "inputs": inputs,
        }),
    )?;
    Ok(json!({"inputs":inputs,"export_marker":marker}))
}

pub fn prepare(stage: &Path, root: &Path, python: &str) -> Result<Value, String> {
    prepare_with(stage, root, python, &real_probe, &real_export)
}

pub fn dispatch(request: &Value) -> Result<Value, String> {
    let root = PathBuf::from(request["root"].as_str().ok_or("source root missing")?);
    let stage = PathBuf::from(request["stage"].as_str().ok_or("stage directory missing")?);
    let python = request["python"]
        .as_str()
        .ok_or("python executable missing")?;
    prepare(&stage, &root, python)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    static TAG: AtomicUsize = AtomicUsize::new(0);

    fn tmpdir() -> PathBuf {
        let n = TAG.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "narwhal-ui-orchestrator-test-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn fixture(root: &Path) -> Snapshot {
        let source = "narwhal3d/ui_drift.py";
        let asset = "narwhal3d/icons/v4-panel-ai-assistant.png";
        let preview = "scripts/ui_bundle/app.js";
        fs::create_dir_all(root.join("narwhal3d")).unwrap();
        fs::write(root.join(source), b"# original\n").unwrap();
        let mut sources = BTreeMap::new();
        sources.insert(source.to_string(), b"# original\n".to_vec());
        let mut assets = BTreeMap::new();
        assets.insert(asset.to_string(), b"PNG fixture".to_vec());
        let mut preview_map = BTreeMap::new();
        preview_map.insert(preview.to_string(), b"\"use strict\";".to_vec());
        for name in PLAYGROUND_FILES {
            let rel = format!("scripts/ui_bundle/{name}");
            preview_map.insert(rel, format!("fixture {name}").into_bytes());
        }
        preview_map.insert(
            "scripts/ui_bundle/index.html".into(),
            b"<html></html>".to_vec(),
        );
        preview_map.insert("docs/UI_DESIGNER_BUNDLE.md".into(), b"# bundle".to_vec());
        Snapshot {
            sources,
            assets,
            preview: preview_map,
            symbols: json!({source:[{"name":"f","line":1,"end_line":1,"kind":"FunctionDef"}]}),
        }
    }

    fn fake_export(out: &Path, _root: &Path) -> Result<(Value, String), String> {
        fs::create_dir_all(out).unwrap();
        let value = json!({"categories":[],"menus":[],"inspector_tabs":[{"name":"AI settings"}]});
        fs::write(
            out.join("ui_data.json"),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
        Ok((value, "UI DATA EXPORTED: 3 fixtures".to_string()))
    }

    #[test]
    fn clean_env_is_an_explicit_allowlist() {
        let env = clean_env(Path::new("/isolated"));
        assert_eq!(env.len(), 9);
        assert!(!env.contains_key("API_KEY"));
        assert!(!env.contains_key("OPENAI_API_KEY"));
        assert!(!env.contains_key("PYTHONPATH"));
        assert!(!env.contains_key("NARWHAL3D_SETTINGS_FILE"));
        assert_eq!(env["HOME"], "/isolated");
        assert_eq!(env["NARWHAL3D_THEME"], "light");
        assert_eq!(env["PYTHONDONTWRITEBYTECODE"], "1");
        assert_eq!(env["PATH"], "/usr/bin:/bin");
    }

    #[test]
    fn write_json_is_sorted_indented_and_terminated() {
        let tmp = tmpdir();
        let path = tmp.join("nested/out.json");
        write_json(&path, &json!({"b":2,"a":1})).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\n  \"a\": 1,\n  \"b\": 2\n}\n"
        );
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn export_requires_zero_exit_and_marker() {
        let tmp = tmpdir();
        let out = tmp.join("data");
        fs::create_dir_all(&out).unwrap();
        fs::write(
            out.join("ui_data.json"),
            b"{\"categories\":[],\"menus\":[],\"inspector_tabs\":[]}",
        )
        .unwrap();
        assert!(validate_export(false, "UI DATA EXPORTED: ok", "", &out).is_err());
        assert!(validate_export(true, "no marker", "", &out).is_err());
        let (_, marker) =
            validate_export(true, "other\nUI DATA EXPORTED: 1 files\n", "", &out).unwrap();
        assert_eq!(marker, "UI DATA EXPORTED: 1 files");
        assert!(validate_export(true, "UI DATA EXPORTED: ok", "", Path::new("/missing")).is_err());
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn missing_or_malformed_helper_fails_closed() {
        let tmp = tmpdir();
        assert!(real_probe(&tmp, "/no/such/python").is_err());
        let fake = tmp.join("fake-python");
        fs::write(&fake, b"#!/bin/sh\necho not-json\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let err = real_probe(&tmp, fake.to_str().unwrap()).unwrap_err();
        assert!(err.contains("malformed inventory packet"), "{err}");
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn child_timeout_fails_closed_by_name() {
        let child = Command::new("sh")
            .args(["-c", "sleep 5"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let err =
            bounded_wait(child, Duration::from_millis(50), 1024, "fixture child").unwrap_err();
        assert!(err.contains("fixture child timed out"), "{err}");
    }

    #[test]
    fn prepare_refuses_drift_then_accepts_restored_snapshot() {
        let tmp = tmpdir();
        let root = tmp.join("root");
        let before = fixture(&root);
        let source = "narwhal3d/ui_drift.py";
        let calls = Cell::new(0);
        let first_snapshot = before.clone();
        let probe = move |_root: &Path, _python: &str| -> Result<Snapshot, String> {
            let n = calls.get();
            calls.set(n + 1);
            if n == 0 {
                Ok(first_snapshot.clone())
            } else {
                let mut changed = first_snapshot.clone();
                changed.sources.insert(
                    "narwhal3d/created_during_export.py".to_string(),
                    b"# new source from Main\n".to_vec(),
                );
                Ok(changed)
            }
        };
        let stage = tmp.join("stage");
        fs::create_dir_all(&stage).unwrap();
        let refused = prepare_with(&stage, &root, "python3", &probe, &fake_export).unwrap_err();
        assert!(
            refused.contains("working source/assets changed during export"),
            "{refused}"
        );
        assert!(
            !stage.join("MANIFEST.json").exists(),
            "drift must not publish a partial receipt"
        );
        let stable_snapshot = before.clone();
        let stable = move |_root: &Path, _python: &str| Ok::<_, String>(stable_snapshot.clone());
        let reply = prepare_with(&stage, &root, "python3", &stable, &fake_export).unwrap();
        assert!(stage.join("MANIFEST.json").exists());
        assert!(stage.join("data/source_symbols.json").exists());
        let inputs = reply["inputs"].as_object().unwrap();
        assert!(inputs.contains_key(source));
        assert!(inputs.contains_key("narwhal3d/icons/v4-panel-ai-assistant.png"));
        assert!(inputs.contains_key("scripts/ui_bundle/app.js"));
        assert_eq!(reply["export_marker"], "UI DATA EXPORTED: 3 fixtures");
        let manifest: Value =
            serde_json::from_slice(&fs::read(stage.join("MANIFEST.json")).unwrap()).unwrap();
        assert_eq!(manifest["schema"], 1);
        assert_eq!(
            manifest["provenance"],
            "Exact working-tree bytes, NOT a commit snapshot. Inputs rechecked after export."
        );
        let coverage: Value =
            serde_json::from_slice(&fs::read(stage.join("data/coverage.json")).unwrap()).unwrap();
        assert_eq!(coverage["source_count"], 1);
        assert_eq!(coverage["asset_count"], 1);
        assert_eq!(coverage["inspector_tabs"][0], "AI settings");
        assert!(coverage["surfaces"]["right/AI settings popup"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "source/narwhal3d/ai_settings_popup.py"));
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn safe_rel_refuses_traversal_and_absolute_paths() {
        for rel in [
            "../escape",
            "/absolute",
            "a/../../escape",
            "a\\b",
            "C:/escape",
            "a//b",
        ] {
            assert!(safe_rel(rel).is_err(), "{rel}");
        }
        assert!(safe_rel("source/narwhal3d/ui.py").is_ok());
    }

    #[test]
    fn asset_destinations_match_the_frozen_python_mapping() {
        // Frozen literals from the retired Python `asset_destination` producer.
        assert_eq!(
            asset_destination("narwhal3d/icons/v4-panel-ai-assistant.png"),
            "assets/icons/v4-panel-ai-assistant.png"
        );
        assert_eq!(
            asset_destination("artwork/icons/3dface.png"),
            "assets/artwork/icons/3dface.png"
        );
        assert_eq!(
            asset_destination("artwork/Logo/narwhal.png"),
            "assets/artwork/Logo/narwhal.png"
        );
        assert_eq!(
            asset_destination("launch/narwhal3d.png"),
            "assets/branding/narwhal3d.png"
        );
        assert_eq!(
            asset_destination("blender_patches/narwhal3d_app_icon.svg"),
            "assets/branding/narwhal3d_app_icon.svg"
        );
        // The paired generated-panel-library files exist under both icon roots;
        // their bundle destinations must not collide and overwrite each other.
        assert_ne!(
            asset_destination("artwork/icons/generated-panel-library.png"),
            asset_destination("narwhal3d/icons/generated-panel-library.png")
        );
    }

    #[test]
    fn inventory_packet_without_symbols_map_fails_closed() {
        let packet = json!({"sources": {}, "assets": {}, "preview": {}});
        let err = Snapshot::from_packet(&packet).unwrap_err();
        assert!(err.contains("symbols map"), "{err}");
        let packet = json!({"sources": {}, "assets": {}, "preview": {}, "symbols": {}});
        assert!(Snapshot::from_packet(&packet).is_ok());
    }

    #[test]
    fn coverage_requires_categories_and_menus_arrays() {
        let tmp = tmpdir();
        let root = tmp.join("root");
        let snapshot = fixture(&root);
        let missing = coverage_value(
            &root,
            &snapshot,
            &json!({"inspector_tabs": [{"name": "AI settings"}]}),
        )
        .unwrap_err();
        assert!(missing.contains("categories"), "{missing}");
        let coverage = coverage_value(
            &root,
            &snapshot,
            &json!({"categories": [{}], "menus": [{}, {}], "inspector_tabs": []}),
        )
        .unwrap();
        assert_eq!(coverage["categories"], 1);
        assert_eq!(coverage["menus"], 2);
        fs::remove_dir_all(tmp).unwrap();
    }
}
