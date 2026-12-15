//! Source-pinned UI-core qualification gate (`source_tools ui-gate`).
//!
//! Replaces `scripts/check_ui_core.py`: owns Cargo orchestration, filesystem provenance,
//! source receipts (`ui-core-source.json`), and isolated C-ABI probing via `libloading`.
//! Never installs or deploys.
use crate::{pure_gate, sha};
use libloading::Library;
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::BTreeMap,
    ffi::{c_void, CString},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const UI_CORE_LIBRARY_LINUX: &str = "libnarwhal_ui_core.so";
pub const UI_CORE_SOURCE_RECEIPT: &str = "ui-core-source.json";
pub const DEFAULT_TARGET: &str = "/var/tmp/nwug/target";
pub const RUST_TOOLCHAIN: &str = "1.95.0";
pub const MIN_MEM_AVAILABLE_KB: u64 = 5 * 1024 * 1024;

pub const UI_CORE_EXPORTS: &[&str] = &[
    "narwhal_editor_abi",
    "narwhal_editor_close",
    "narwhal_editor_edit",
    "narwhal_editor_read",
    "narwhal_popup_abi",
    "narwhal_popup_apply",
    "narwhal_popup_destroy",
    "narwhal_popup_guards",
    "narwhal_popup_hit",
    "narwhal_popup_panel",
    "narwhal_popup_rows",
    "narwhal_transcript_abi",
    "narwhal_transcript_apply",
    "narwhal_transcript_capabilities",
    "narwhal_transcript_close",
    "narwhal_transcript_read",
    "narwhal_transcript_release",
    "narwhal_transcript_stats",
    "narwhal_ui_ai_panel_abi",
    "narwhal_ui_ai_panel_anchored_offset_v1",
    "narwhal_ui_ai_panel_chrome_v1",
    "narwhal_ui_ai_panel_click_v1",
    "narwhal_ui_ai_panel_review_event_v1",
    "narwhal_ui_ai_panel_tables_v1",
    "narwhal_ui_ai_panel_transcript_event_v1",
    "narwhal_ui_ai_panel_transcript_layout_v1",
    "narwhal_ui_ai_panel_transcript_view_v1",
    "narwhal_ui_click_policy_v1",
    "narwhal_ui_cmdbar_abi",
    "narwhal_ui_cmdbar_apply",
    "narwhal_ui_cmdbar_hit",
    "narwhal_ui_cmdbar_read",
    "narwhal_ui_color_convert",
    "narwhal_ui_completion_abi",
    "narwhal_ui_completion_apply",
    "narwhal_ui_completion_hit",
    "narwhal_ui_completion_read",
    "narwhal_ui_content_abi",
    "narwhal_ui_content_read",
    "narwhal_ui_curve_pass_abi",
    "narwhal_ui_curve_pass_call",
    "narwhal_ui_curve_pass_create",
    "narwhal_ui_curve_pass_destroy",
    "narwhal_ui_draw_list_abi",
    "narwhal_ui_draw_list_begin",
    "narwhal_ui_draw_list_blend",
    "narwhal_ui_draw_list_clip_pop",
    "narwhal_ui_draw_list_clip_push",
    "narwhal_ui_draw_list_discard",
    "narwhal_ui_draw_list_finish",
    "narwhal_ui_draw_list_image",
    "narwhal_ui_draw_list_line_width",
    "narwhal_ui_draw_list_lines",
    "narwhal_ui_draw_list_projected",
    "narwhal_ui_draw_list_rect",
    "narwhal_ui_draw_list_text",
    "narwhal_ui_draw_list_text_clip",
    "narwhal_ui_draw_list_text_raw",
    "narwhal_ui_draw_list_tris",
    "narwhal_ui_draw_list_validate",
    "narwhal_ui_glyph_abi",
    "narwhal_ui_glyph_batch",
    "narwhal_ui_glyph_bounds",
    "narwhal_ui_grid_render_abi",
    "narwhal_ui_grid_render_parameters",
    "narwhal_ui_grid_settings_abi",
    "narwhal_ui_grid_settings_call",
    "narwhal_ui_grid_settings_create",
    "narwhal_ui_grid_settings_destroy",
    "narwhal_ui_grip_visibility_abi",
    "narwhal_ui_grip_visibility_create",
    "narwhal_ui_grip_visibility_destroy",
    "narwhal_ui_grip_visibility_update",
    "narwhal_ui_group_candidates_v1",
    "narwhal_ui_hover_highlight_abi",
    "narwhal_ui_hover_highlight_snapshot",
    "narwhal_ui_keymap_policy_abi",
    "narwhal_ui_keymap_policy_eval_v1",
    "narwhal_ui_keymap_policy_tables_v1",
    "narwhal_ui_layers_panel_abi",
    "narwhal_ui_layers_panel_filter",
    "narwhal_ui_layers_panel_hit",
    "narwhal_ui_layers_panel_interact",
    "narwhal_ui_layers_panel_layout",
    "narwhal_ui_library_panel_abi",
    "narwhal_ui_library_panel_call",
    "narwhal_ui_library_panel_create",
    "narwhal_ui_library_panel_destroy",
    "narwhal_ui_modal_abi",
    "narwhal_ui_modal_guard",
    "narwhal_ui_modal_plan",
    "narwhal_ui_nav_abi",
    "narwhal_ui_nav_is_competitor",
    "narwhal_ui_nav_map",
    "narwhal_ui_nav_mmb_message",
    "narwhal_ui_nav_rmb_step",
    "narwhal_ui_nav_tables",
    "narwhal_ui_object_properties_abi",
    "narwhal_ui_object_properties_call",
    "narwhal_ui_orbit_pivot_abi",
    "narwhal_ui_orbit_pivot_resolve",
    "narwhal_ui_orbit_pivot_step",
    "narwhal_ui_picture_ghost_abi",
    "narwhal_ui_picture_ghost_layout",
    "narwhal_ui_pointer_abi",
    "narwhal_ui_pointer_plan",
    "narwhal_ui_popup_paint_abi",
    "narwhal_ui_popup_paint_snapshot",
    "narwhal_ui_popup_rect_intersect",
    "narwhal_ui_popup_region_rect",
    "narwhal_ui_preview_pass_abi",
    "narwhal_ui_preview_pass_build",
    "narwhal_ui_preview_pass_color",
    "narwhal_ui_rebuild_popup_abi",
    "narwhal_ui_rebuild_popup_call",
    "narwhal_ui_rebuild_popup_create",
    "narwhal_ui_rebuild_popup_destroy",
    "narwhal_ui_report_panel_abi",
    "narwhal_ui_report_panel_chip_rows_v1",
    "narwhal_ui_report_panel_interact_v1",
    "narwhal_ui_report_panel_layout_v1",
    "narwhal_ui_report_panel_text_op_v1",
    "narwhal_ui_route_abi",
    "narwhal_ui_route_console",
    "narwhal_ui_scale_compute",
    "narwhal_ui_selection_drag_eval_v1",
    "narwhal_ui_selection_gesture_abi",
    "narwhal_ui_sidebar_layout_abi",
    "narwhal_ui_sidebar_layout_query",
    "narwhal_ui_snap_marker_abi",
    "narwhal_ui_snap_marker_build",
    "narwhal_ui_statusbar_abi",
    "narwhal_ui_statusbar_eval",
    "narwhal_ui_sweep_marker_abi",
    "narwhal_ui_sweep_marker_create",
    "narwhal_ui_sweep_marker_destroy",
    "narwhal_ui_sweep_marker_hit",
    "narwhal_ui_sweep_marker_snapshot",
    "narwhal_ui_text_caret_xy",
    "narwhal_ui_text_index_at",
    "narwhal_ui_text_layout_abi",
    "narwhal_ui_text_metrics_create",
    "narwhal_ui_text_metrics_destroy",
    "narwhal_ui_text_metrics_set_epoch",
    "narwhal_ui_text_metrics_stats",
    "narwhal_ui_text_selection_rects",
    "narwhal_ui_text_wrap_spans",
    "narwhal_ui_theme_abi",
    "narwhal_ui_theme_query",
    "narwhal_ui_toolbar_abi",
    "narwhal_ui_toolbar_apply",
    "narwhal_ui_toolbar_hit",
    "narwhal_ui_toolbar_query",
    "narwhal_ui_toolbar_read",
    "narwhal_ui_trim_drag_plan_v1",
    "narwhal_ui_trim_excluded_v1",
    "narwhal_ui_view_math",
    "narwhal_ui_view_scene_extent",
    "narwhal_ui_viewport_chrome_abi",
    "narwhal_ui_viewport_chrome_apply",
    "narwhal_ui_viewport_chrome_cycle_tab",
    "narwhal_ui_viewport_chrome_hit",
    "narwhal_ui_viewport_chrome_read",
    "narwhal_ui_workspace_bounds",
];

/// Feature ABI queries that must each report version 1.
pub const UI_CORE_FEATURE_ABIS: &[&str] = &[
    "narwhal_ui_glyph_abi",
    "narwhal_ui_grid_render_abi",
    "narwhal_ui_sidebar_layout_abi",
    "narwhal_ui_snap_marker_abi",
    "narwhal_ui_picture_ghost_abi",
    "narwhal_ui_preview_pass_abi",
    "narwhal_ui_grip_visibility_abi",
    "narwhal_ui_hover_highlight_abi",
    "narwhal_ui_popup_paint_abi",
    "narwhal_ui_keymap_policy_abi",
    "narwhal_ui_cmdbar_abi",
    "narwhal_ui_completion_abi",
    "narwhal_ui_curve_pass_abi",
    "narwhal_ui_library_panel_abi",
    "narwhal_ui_object_properties_abi",
    "narwhal_ui_grid_settings_abi",
    "narwhal_ui_orbit_pivot_abi",
    "narwhal_ui_rebuild_popup_abi",
    "narwhal_ui_report_panel_abi",
    "narwhal_ui_sweep_marker_abi",
    "narwhal_ui_layers_panel_abi",
    "narwhal_ui_pointer_abi",
    "narwhal_ui_text_layout_abi",
    "narwhal_ui_theme_abi",
    "narwhal_ui_ai_panel_abi",
    "narwhal_ui_statusbar_abi",
    "narwhal_ui_nav_abi",
    "narwhal_ui_toolbar_abi",
    "narwhal_ui_viewport_chrome_abi",
    "narwhal_ui_selection_gesture_abi",
];

pub const UI_CORE_REQUIRED_SOURCE: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "LICENSE",
    "README.md",
    "POPUP.md",
    "TRANSCRIPT.md",
    "ROUTING.md",
    "narwhal_ui_core.h",
    "gen_unicode.py",
    "transcript_unicode.py",
    "src/lib.rs",
    "src/editor.rs",
    "src/unicode16.rs",
    "src/allocation_tests.rs",
    "src/layout_algorithm.rs",
    "src/layout_contract.rs",
    "src/popup.rs",
    "src/popup_ffi.rs",
    "src/popup_tests.rs",
    "src/transcript.rs",
    "src/transcript_ffi.rs",
    "src/transcript_tests.rs",
    "src/content.rs",
    "src/routing.rs",
    "src/routing_ffi.rs",
    "src/routing_tests.rs",
    "src/modal_ffi.rs",
    "src/selection_gesture.rs",
    "src/selection_gesture_ffi.rs",
    "src/selection_gesture_tests.rs",
    "src/glyphs.rs",
    "src/glyphs_ffi.rs",
    "src/grid_render.rs",
    "src/grid_render_ffi.rs",
    "src/grid_render_tests.rs",
    "src/sidebar_layout.rs",
    "src/sidebar_layout_ffi.rs",
    "src/sidebar_layout_tests.rs",
    "src/grid_settings.rs",
    "src/grid_settings_ffi.rs",
    "src/grid_settings_tests.rs",
    "src/ui_snap_marker.rs",
    "tests/ui_snap_marker.rs",
    "src/ui_picture_ghost.rs",
    "src/ui_grip_visibility_model.rs",
    "tests/ui_grip_visibility_model.rs",
    "src/ui_hover_highlight_snapshot.rs",
    "tests/ui_hover_highlight_snapshot.rs",
    "src/ui_sweep_marker_draw_hit.rs",
    "tests/ui_sweep_marker_draw_hit.rs",
    "src/keymap_policy.rs",
    "src/keymap_policy_ffi.rs",
    "src/keymap_policy_tests.rs",
    "src/ai_panel.rs",
    "src/ai_panel_ffi.rs",
    "src/ai_panel_tests.rs",
    "tests/data/ai_panel_trace.json",
    "tests/data/ai_panel_trace.provenance.json",
    "src/cmdbar.rs",
    "src/cmdbar_ffi.rs",
    "src/cmdbar_tests.rs",
    "src/completion.rs",
    "src/completion_ffi.rs",
    "src/completion_tests.rs",
    "src/curve_pass.rs",
    "src/curve_pass_ffi.rs",
    "src/curve_pass_tests.rs",
    "src/library_panel.rs",
    "src/library_panel_ffi.rs",
    "src/library_panel_tests.rs",
    "src/statusbar.rs",
    "src/statusbar_ffi.rs",
    "src/statusbar_tests.rs",
    "src/object_properties.rs",
    "src/object_properties_ffi.rs",
    "src/object_properties_tests.rs",
    "src/orbit_pivot.rs",
    "src/orbit_pivot_ffi.rs",
    "src/orbit_pivot_tests.rs",
    "src/rebuild_popup.rs",
    "src/rebuild_popup_ffi.rs",
    "src/rebuild_popup_tests.rs",
    "src/report_panel.rs",
    "src/report_panel_ffi.rs",
    "src/report_panel_tests.rs",
    "src/ui_preview_pass_consumer.rs",
    "src/layers_panel.rs",
    "src/layers_panel_ffi.rs",
    "src/layers_panel_tests.rs",
    "src/text_metrics.rs",
    "src/text_metrics_ffi.rs",
    "src/draw_list.rs",
    "src/theme.rs",
    "src/theme_ffi.rs",
    "src/navigation.rs",
    "src/navigation_ffi.rs",
    "src/navigation_tests.rs",
    "src/view_math.rs",
    "src/toolbar.rs",
    "src/toolbar_ffi.rs",
    "src/toolbar_tests.rs",
    "src/viewport_chrome.rs",
    "src/viewport_chrome_ffi.rs",
    "src/viewport_chrome_tests.rs",
    "src/ui_popup_paint_workspace_snapshot.rs",
    "src/content_data/content.json",
    "tests/content13.rs",
    "tests/content13_host.rs",
    "tests/content13_mutations.rs",
    "tests/data/content13_golden.json",
    "tests/data/content13_provenance.json",
    "tests/theme_parity.rs",
    "tests/ui_picture_ghost.rs",
    "tests/ui_preview_pass_consumer.rs",
    "tests/data/theme_parity_golden.json",
    "tests/data/theme_parity_provenance.json",
    "tests/host_ui31_integrity.rs",
    "tests/data/host_ui31.json",
    "tests/data/host_ui31.provenance.json",
    "tests/editor27_golden.rs",
    "tests/unicode28_golden.rs",
    "tests/popup28_native.rs",
    "tests/ui_popup_paint_workspace_snapshot.rs",
    "tests/support/popup28_fixture.rs",
    "tests/data/popup28_golden.bin",
    "tests/data/popup28_golden.provenance.json",
    "tests/data/unicode28_golden.txt",
    "tests/data/unicode28_golden.provenance.json",
    "tests/support/editor27_fixture.rs",
    "tests/support/golden27_sha256.rs",
    "tests/data/editor27_golden.bin",
    "tests/data/editor27_golden.provenance.json",
    "tests/data/keymap_policy_trace.json",
    "tests/data/keymap_policy_trace.provenance.json",
    "tests/data/curve_pass_golden.json",
    "tests/data/curve_pass_golden.provenance.json",
    "tests/data/statusbar370_golden.json",
    "tests/data/statusbar370_provenance.json",
    "tests/data/rebuild_popup_golden.json",
    "tests/data/rebuild_popup_golden.provenance.json",
    "tests/data/report_panel_golden.json",
    "tests/data/report_panel_golden.provenance.json",
    "tests/data/selection_gesture_trace.json",
    "tests/data/selection_gesture_trace.provenance.json",
    "tests/data/layers_panel_golden.json",
    "tests/data/layers_panel_golden.provenance.json",
    "tests/data/pointer_plan_golden.json",
    "tests/data/pointer_plan_golden.provenance.json",
];

pub fn expected_identity() -> Value {
    json!({
        "content_abi": 1,
        "editor_abi": 1,
        "exports": UI_CORE_EXPORTS,
        "popup_abi": 1,
        "state_bytes": 88,
        "transcript_abi": 1,
        "transcript_capabilities": 7,
        "transcript_reply_bytes": 56,
        "transcript_request_bytes": 40,
    })
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

pub fn ensure_regular_file(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| format!("missing regular ui-core file: {}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!("missing regular ui-core file: {}", path.display()));
    }
    Ok(())
}

pub fn file_digest(path: &Path) -> Result<String, String> {
    ensure_regular_file(path)?;
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(sha(&bytes))
}

/// Complete SHA-256 inventory of `native/ui_core`, refusing missing required inputs
/// and any symlinked file or directory; ignores only `.git`, `target`, and `__pycache__`.
pub fn source_inventory(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let native_dir = root.join("native");
    let crate_dir = native_dir.join("ui_core");
    for name in UI_CORE_REQUIRED_SOURCE {
        let p = crate_dir.join(name);
        if !p.is_file() || is_symlink(&p) {
            return Err(format!(
                "missing ui-core source input: {}; source NOT qualified",
                p.display()
            ));
        }
    }
    for dir in [&native_dir, &crate_dir] {
        if is_symlink(dir) {
            return Err(format!("unreviewed source symlink: {}", dir.display()));
        }
    }
    let mut out = BTreeMap::new();
    walk_crate(&crate_dir, &crate_dir, &mut out)?;
    Ok(out)
}

fn walk_crate(
    crate_dir: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let mut entries = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("cannot read dir entry: {e}"))?;
        entries.push(entry);
    }
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        if meta.file_type().is_dir()
            && matches!(name_str.as_ref(), ".git" | "target" | "__pycache__")
        {
            continue;
        }
        if meta.file_type().is_symlink() {
            return Err(format!("unreviewed source symlink: {}", path.display()));
        }
        if meta.file_type().is_dir() {
            walk_crate(crate_dir, &path, out)?;
        } else if meta.file_type().is_file() {
            let rel = path
                .strip_prefix(crate_dir)
                .map_err(|e| format!("path strip error: {e}"))?;
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let key = format!("native/ui_core/{rel_posix}");
            let bytes =
                fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            out.insert(key, sha(&bytes));
        }
    }
    Ok(())
}

pub fn verify_receipt(dir: &Path, root: &Path, library_name: &str) -> Result<Value, String> {
    let receipt_path = dir.join(UI_CORE_SOURCE_RECEIPT);
    let binary_path = dir.join(library_name);
    ensure_regular_file(&receipt_path)?;
    ensure_regular_file(&binary_path)?;
    let raw = fs::read_to_string(&receipt_path)
        .map_err(|e| format!("cannot read source receipt: {e}"))?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| format!("malformed ui-core source receipt: {e}"))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| "ui-core source receipt must be a JSON object".to_string())?;
    if obj.len() != 2 || !obj.contains_key("inputs") || !obj.contains_key("sha256") {
        return Err("ui-core source receipt schema must have exact keys inputs and sha256".into());
    }
    let receipt_inputs = obj
        .get("inputs")
        .and_then(Value::as_object)
        .ok_or_else(|| "ui-core source receipt inputs must be an object".to_string())?;
    let receipt_sha = obj
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| "ui-core source receipt sha256 must be a string".to_string())?;
    let actual_inputs = source_inventory(root)?;
    if receipt_inputs.len() != actual_inputs.len()
        || actual_inputs
            .iter()
            .any(|(k, v)| receipt_inputs.get(k).and_then(Value::as_str) != Some(v.as_str()))
    {
        return Err("ui-core source receipt inputs do not match current source".into());
    }
    let actual_sha = file_digest(&binary_path)?;
    if receipt_sha != actual_sha {
        return Err("ui-core source receipt sha256 does not match library binary".into());
    }
    Ok(parsed)
}

pub fn check_unchanged(root: &Path, library: &Path, receipt: &Value) -> Result<(), String> {
    ensure_regular_file(library)?;
    let actual_inputs = source_inventory(root)?;
    let expected_inputs = json!(actual_inputs);
    if receipt.get("inputs") != Some(&expected_inputs) {
        return Err("ui-core sources changed during qualification".into());
    }
    let actual_sha = file_digest(library)?;
    if receipt.get("sha256").and_then(Value::as_str) != Some(actual_sha.as_str()) {
        return Err("ui-core binary changed during qualification".into());
    }
    Ok(())
}

pub fn check_memavailable_kb(meminfo: &str) -> Result<u64, String> {
    let available = meminfo
        .lines()
        .find_map(|row| {
            row.strip_prefix("MemAvailable:")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|num| num.parse::<u64>().ok())
        })
        .ok_or_else(|| "cannot parse MemAvailable from /proc/meminfo".to_string())?;
    if available < MIN_MEM_AVAILABLE_KB {
        return Err("need 4 GiB desktop reserve + 1 GiB compiler allowance".into());
    }
    Ok(available)
}

pub fn heavy_build_lock_path(lock_dir: Option<&std::ffi::OsStr>) -> PathBuf {
    lock_dir
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("narwhal3d-heavy-build.lock")
}

pub trait GateHost {
    fn check_platform(&self) -> Result<(), String>;
    fn acquire_build_slot(&self) -> Result<Box<dyn Any>, String>;
    fn run_cargo(
        &self,
        step: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<(), String>;
    fn probe_abi(&self, library: &Path) -> Result<Value, String>;
    fn atomic_replace(&self, from: &Path, to: &Path) -> Result<(), String> {
        fs::rename(from, to).map_err(|e| format!("atomic receipt replace failed: {e}"))
    }
}

pub struct SystemHost;

impl GateHost for SystemHost {
    fn check_platform(&self) -> Result<(), String> {
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return Err(
                "host build requires Linux x86_64; use the platform release builder".into(),
            );
        }
        Ok(())
    }

    fn acquire_build_slot(&self) -> Result<Box<dyn Any>, String> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            use std::time::{Duration, Instant};
            unsafe extern "C" {
                fn flock(fd: i32, operation: i32) -> i32;
            }
            const LOCK_EX: i32 = 2;
            const LOCK_NB: i32 = 4;
            let lock_path = heavy_build_lock_path(std::env::var_os("NARWHAL_LOCK_DIR").as_deref());
            if let Some(parent) = lock_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&lock_path)
                .map_err(|e| {
                    format!("cannot open heavy-build lock {}: {e}", lock_path.display())
                })?;
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
                if rc == 0 {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err("ui-core heavy-build slot busy; nothing launched".into());
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            let meminfo = fs::read_to_string("/proc/meminfo")
                .map_err(|e| format!("cannot read /proc/meminfo: {e}"))?;
            check_memavailable_kb(&meminfo)?;
            Ok(Box::new(file))
        }
        #[cfg(not(unix))]
        {
            Err("host build slot requires Linux/POSIX flock".into())
        }
    }

    fn run_cargo(
        &self,
        step: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        println!("==> {}", args.join(" "));
        let (code, out, err) = pure_gate::execute(args, cwd, Some(env), None, 190)?;
        if !out.is_empty() {
            print!("{out}");
        }
        if !err.is_empty() {
            eprint!("{err}");
        }
        if code != 0 {
            return Err(format!("ui-core cargo {step} failed with exit code {code}"));
        }
        Ok(())
    }

    fn probe_abi(&self, library: &Path) -> Result<Value, String> {
        ensure_regular_file(library)?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let req = json!({
            "op": "ui_abi_probe",
            "library": library.to_string_lossy(),
        });
        let payload = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        let cwd = library.parent().unwrap_or_else(|| Path::new("."));
        let args = vec![exe.to_string_lossy().into_owned(), "rpc".into()];
        let (status, out, err) = pure_gate::execute(&args, cwd, None, Some(&payload), 30)?;
        if status != 0 {
            return Err(format!(
                "ui-core ABI probe subprocess failed ({status}): {err}"
            ));
        }
        let reply: Value = serde_json::from_str(out.trim())
            .map_err(|e| format!("invalid ui-core ABI probe JSON: {e} ({err})"))?;
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            let msg = reply
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown probe error");
            return Err(format!("ui-core ABI probe refused: {msg}"));
        }
        let identity = reply
            .get("value")
            .cloned()
            .ok_or_else(|| "ui-core ABI probe missing value".to_string())?;
        if identity != expected_identity() {
            return Err(format!(
                "ui-core ABI/State88/transcript/export evidence differs: {identity}"
            ));
        }
        Ok(identity)
    }
}

pub fn abi_probe(library: &Path, host: &dyn GateHost) -> Result<Value, String> {
    ensure_regular_file(library)?;
    let identity = host.probe_abi(library)?;
    if identity != expected_identity() {
        return Err(format!(
            "ui-core ABI/State88/transcript/export evidence differs: {identity}"
        ));
    }
    Ok(identity)
}

pub fn verify_library(root: &Path, library: &Path, host: &dyn GateHost) -> Result<Value, String> {
    source_inventory(root)?;
    let dir = library
        .parent()
        .ok_or_else(|| format!("invalid library path: {}", library.display()))?;
    let name = library
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("invalid library file name: {}", library.display()))?;
    let receipt = verify_receipt(dir, root, name)?;
    let identity = abi_probe(library, host)?;
    check_unchanged(root, library, &receipt)?;
    if verify_receipt(dir, root, name)? != receipt {
        return Err("ui-core source receipt changed during qualification".into());
    }
    Ok(identity)
}

pub fn abi_only(library: &Path, host: &dyn GateHost) -> Result<Value, String> {
    let before = file_digest(library)?;
    let identity = abi_probe(library, host)?;
    if file_digest(library)? != before {
        return Err("ui-core binary changed during ABI probe".into());
    }
    Ok(identity)
}

fn make_temp_dir(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    for _ in 0..64 {
        let id = SERIAL.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{prefix}{}-{id}", std::process::id()));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot create temp dir: {e}")),
        }
    }
    Err("unable to allocate unique temporary directory".into())
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_receipt_atomic(path: &Path, receipt: &Value, host: &dyn GateHost) -> Result<(), String> {
    if is_symlink(path) {
        return Err(format!(
            "refusing symlink source receipt: {}",
            path.display()
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid receipt path: {}", path.display()))?;
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let tmp = parent.join(format!(
        ".{}.tmp-{}-{}",
        UI_CORE_SOURCE_RECEIPT,
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let mut text = serde_json::to_string_pretty(receipt).map_err(|e| e.to_string())?;
    text.push('\n');
    let write_res = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()));
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write temporary receipt: {e}"));
    }
    let replace_res = host.atomic_replace(&tmp, path);
    if replace_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    replace_res
}

fn memory_bound_prefix(env: &BTreeMap<String, String>) -> Vec<String> {
    let mode = env
        .get("NARWHAL_MEMORY_BOUND")
        .map(String::as_str)
        .unwrap_or("auto");
    let use_systemd = match mode {
        "systemd" => true,
        "rlimit" | "none" => false,
        _ => {
            cfg!(target_os = "linux")
                && std::process::Command::new("systemd-run")
                    .args([
                        "--user",
                        "--scope",
                        "-p",
                        "MemoryMax=1G",
                        "-p",
                        "MemorySwapMax=0",
                        "true",
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
        }
    };
    if use_systemd {
        vec![
            "systemd-run".into(),
            "--user".into(),
            "--scope".into(),
            "-p".into(),
            "MemoryMax=1G".into(),
            "-p".into(),
            "MemorySwapMax=0".into(),
        ]
    } else {
        Vec::new()
    }
}

fn resolve_for_containment(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    let mut tail = Vec::new();
    let mut cur = path.to_path_buf();
    while !cur.exists() {
        let Some(name) = cur.file_name() else {
            return path.to_path_buf();
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return path.to_path_buf();
        };
        cur = parent.to_path_buf();
    }
    let mut resolved = fs::canonicalize(&cur).unwrap_or(cur);
    for comp in tail.into_iter().rev() {
        resolved.push(comp);
    }
    resolved
}

pub fn build_gate(
    root: &Path,
    target: &Path,
    host: &dyn GateHost,
) -> Result<(PathBuf, Value), String> {
    host.check_platform()?;
    let root_canon = resolve_for_containment(root);
    let target_abs = if target.is_absolute() {
        target.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(target)
    };
    let target_cmp = resolve_for_containment(&target_abs);
    if target_cmp == root_canon
        || target_cmp.starts_with(&root_canon)
        || root_canon.starts_with(&target_cmp)
    {
        return Err("ui-core target must be outside, and not contain, the source checkout".into());
    }
    source_inventory(&root_canon)?;
    let _slot = host.acquire_build_slot()?;
    let before = source_inventory(&root_canon)?;
    fs::create_dir_all(&target_abs)
        .map_err(|e| format!("cannot create target dir {}: {e}", target_abs.display()))?;
    let release_dir = target_abs.join("release");
    let library = release_dir.join(UI_CORE_LIBRARY_LINUX);
    let receipt_path = release_dir.join(UI_CORE_SOURCE_RECEIPT);
    if is_symlink(&library) || is_symlink(&receipt_path) {
        return Err("refusing symlink ui-core build output".into());
    }
    if receipt_path.exists() {
        fs::remove_file(&receipt_path)
            .map_err(|e| format!("cannot invalidate old source receipt: {e}"))?;
    }
    let tmp_parent = target_abs.parent().unwrap_or(&target_abs);
    let tmp_guard = TempDirGuard(make_temp_dir(tmp_parent, "tmp-")?);
    let mut env: BTreeMap<String, String> = std::env::vars().collect();
    env.insert("CARGO_BUILD_JOBS".into(), "1".into());
    env.insert("CARGO_INCREMENTAL".into(), "0".into());
    env.insert(
        "CARGO_TARGET_DIR".into(),
        target_abs.to_string_lossy().into_owned(),
    );
    env.insert("TMPDIR".into(), tmp_guard.0.to_string_lossy().into_owned());
    env.remove("CARGO_BUILD_TARGET");

    let mut prefix = memory_bound_prefix(&env);
    prefix.extend([
        "timeout".into(),
        "--kill-after=5s".into(),
        "180s".into(),
        "cargo".into(),
        format!("+{RUST_TOOLCHAIN}"),
    ]);
    let manifest = root_canon
        .join("native/ui_core/Cargo.toml")
        .to_string_lossy()
        .into_owned();
    let target_str = target_abs.to_string_lossy().into_owned();
    let cargo_tail = [
        "--manifest-path".to_string(),
        manifest.clone(),
        "--locked".to_string(),
        "--offline".to_string(),
        "--target-dir".to_string(),
        target_str,
        "-j".to_string(),
        "1".to_string(),
    ];

    let mut fmt_cmd = prefix.clone();
    fmt_cmd.extend([
        "fmt".into(),
        "--manifest-path".into(),
        manifest,
        "--check".into(),
    ]);
    host.run_cargo("fmt", &fmt_cmd, &root_canon, &env)?;

    let mut clippy_cmd = prefix.clone();
    clippy_cmd.push("clippy".into());
    clippy_cmd.extend(cargo_tail.iter().cloned());
    clippy_cmd.extend([
        "--all-targets".into(),
        "--".into(),
        "-D".into(),
        "warnings".into(),
    ]);
    host.run_cargo("clippy", &clippy_cmd, &root_canon, &env)?;

    let mut test_cmd = prefix.clone();
    test_cmd.push("test".into());
    test_cmd.extend(cargo_tail.iter().cloned());
    test_cmd.push("--release".into());
    host.run_cargo("test", &test_cmd, &root_canon, &env)?;

    let mut build_cmd = prefix;
    build_cmd.push("build".into());
    build_cmd.extend(cargo_tail);
    build_cmd.push("--release".into());
    host.run_cargo("build", &build_cmd, &root_canon, &env)?;

    drop(tmp_guard);
    ensure_regular_file(&library)?;
    let receipt = json!({
        "inputs": before,
        "sha256": file_digest(&library)?,
    });
    let identity = abi_probe(&library, host)?;
    check_unchanged(&root_canon, &library, &receipt)?;
    write_receipt_atomic(&receipt_path, &receipt, host)?;
    Ok((library, identity))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    pub source_root: PathBuf,
    pub target_dir: Option<PathBuf>,
    pub library: Option<PathBuf>,
    pub abi_only: bool,
}

pub fn parse_args(args: &[String], default_root: PathBuf) -> Result<CliArgs, String> {
    let mut source_root = default_root;
    let mut target_dir: Option<PathBuf> = None;
    let mut library: Option<PathBuf> = None;
    let mut abi_only = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--source-root" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--source-root requires a value".to_string())?;
                source_root = PathBuf::from(v);
            }
            "--target-dir" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--target-dir requires a value".to_string())?;
                target_dir = Some(PathBuf::from(v));
            }
            "--library" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--library requires a value".to_string())?;
                library = Some(PathBuf::from(v));
            }
            "--abi-only" => abi_only = true,
            other => return Err(format!("unknown ui-gate argument: {other}")),
        }
        i += 1;
    }
    if abi_only && library.is_none() {
        return Err("--abi-only requires --library".into());
    }
    if library.is_some() && target_dir.is_some() {
        return Err("--target-dir is only for source builds".into());
    }
    Ok(CliArgs {
        source_root,
        target_dir,
        library,
        abi_only,
    })
}

pub fn run_cli_with_host(args: &[String], host: &dyn GateHost) -> Result<String, String> {
    let parsed = parse_args(args, pure_gate::project_root())?;
    let root = fs::canonicalize(&parsed.source_root).unwrap_or(parsed.source_root);
    let mut lines = Vec::new();
    let (label, library, identity) = if let Some(lib_arg) = parsed.library {
        // Keep absolute without resolving symlinks so symlink validation is never bypassed.
        let lib_path = if lib_arg.is_absolute() {
            lib_arg
        } else {
            std::env::current_dir()
                .map_err(|e| e.to_string())?
                .join(lib_arg)
        };
        if parsed.abi_only {
            let id = abi_only(&lib_path, host)?;
            (
                "UI CORE ABI ONLY PASSED; source NOT qualified",
                lib_path,
                id,
            )
        } else {
            let id = verify_library(&root, &lib_path, host)?;
            (
                "UI CORE SOURCE RECEIPT + ABI VERIFIED; build/tests not rerun",
                lib_path,
                id,
            )
        }
    } else {
        let target = parsed
            .target_dir
            .unwrap_or_else(|| PathBuf::from(DEFAULT_TARGET));
        let (lib_path, id) = build_gate(&root, &target, host)?;
        (
            "UI CORE SOURCE GATE PASSED (host development only)",
            lib_path,
            id,
        )
    };
    let id_json = serde_json::to_string(&identity).map_err(|e| e.to_string())?;
    lines.push(format!("{label} {} {id_json}", library.display()));
    if !parsed.abi_only {
        if let Some(parent) = library.parent() {
            lines.push(format!(
                "Source manifest: {}",
                parent.join(UI_CORE_SOURCE_RECEIPT).display()
            ));
        }
    }
    Ok(lines.join("\n"))
}

pub fn main(args: &[String]) -> i32 {
    match run_cli_with_host(args, &SystemHost) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err(e) => {
            eprintln!("UI CORE GATE FAILED: {e}");
            2
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TranscriptRequest {
    op: u32,
    flags: u32,
    revision: u64,
    a: i64,
    b: i64,
    c: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TranscriptReply {
    handle: u64,
    revision: u64,
    len: u64,
    token: u64,
    count: u64,
    bytes: u64,
    kind: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct EditorState {
    handle: u64,
    revision: u64,
    text_revision: u64,
    length: u64,
    caret: u64,
    anchor: i64,
    max_chars: i64,
    flags: u64,
    change_start: u64,
    change_end: u64,
    inserted: u64,
}

/// Direct C-ABI probe of a compiled `narwhal_ui_core` shared library.
/// Intended to run inside an isolated `narwhal-source-tools rpc` subprocess.
pub fn probe_ui_library(library: &Path) -> Result<Value, String> {
    ensure_regular_file(library)?;
    if std::mem::size_of::<TranscriptRequest>() != 40
        || std::mem::size_of::<TranscriptReply>() != 56
    {
        return Err("ui-core transcript Request40/Reply56 layout mismatch".into());
    }
    if std::mem::size_of::<EditorState>() != 88 {
        return Err("ui-core editor State must be 88 bytes".into());
    }
    let lib = unsafe { Library::new(library) }
        .map_err(|e| format!("cannot load {}: {e}", library.display()))?;

    for &name in UI_CORE_EXPORTS {
        let cname = CString::new(name).map_err(|e| e.to_string())?;
        let sym: Result<libloading::Symbol<*const c_void>, _> =
            unsafe { lib.get(cname.as_bytes_with_nul()) };
        if sym.is_err() {
            return Err(format!("missing required ui-core export: {name}"));
        }
    }

    let get_u32_fn = |name: &str| -> Result<u32, String> {
        let cname = CString::new(name).map_err(|e| e.to_string())?;
        let f: libloading::Symbol<unsafe extern "C" fn() -> u32> = unsafe {
            lib.get(cname.as_bytes_with_nul())
                .map_err(|e| format!("missing {name}: {e}"))?
        };
        Ok(unsafe { f() })
    };

    let editor_abi = get_u32_fn("narwhal_editor_abi")?;
    let popup_abi = get_u32_fn("narwhal_popup_abi")?;
    let transcript_abi = get_u32_fn("narwhal_transcript_abi")?;
    if editor_abi != 1 || popup_abi != 1 || transcript_abi != 1 {
        return Err("ui-core editor/popup/transcript ABI mismatch".into());
    }

    let transcript_caps: u64 = unsafe {
        let f: libloading::Symbol<unsafe extern "C" fn() -> u64> = lib
            .get(b"narwhal_transcript_capabilities\0")
            .map_err(|e| format!("missing narwhal_transcript_capabilities: {e}"))?;
        f()
    };
    if transcript_caps != 7 {
        return Err("ui-core transcript capabilities mismatch".into());
    }

    // Editor State88 create/read/close witness.
    type EditorEditFn =
        unsafe extern "C" fn(u64, u32, i64, u32, *const u32, usize, *mut EditorState, usize) -> u32;
    type EditorReadFn = unsafe extern "C" fn(u64, u64, usize, *mut u32, usize) -> u32;
    type EditorCloseFn = unsafe extern "C" fn(u64) -> u32;
    let editor_edit: libloading::Symbol<EditorEditFn> = unsafe {
        lib.get(b"narwhal_editor_edit\0")
            .map_err(|e| format!("missing narwhal_editor_edit: {e}"))?
    };
    let editor_read: libloading::Symbol<EditorReadFn> = unsafe {
        lib.get(b"narwhal_editor_read\0")
            .map_err(|e| format!("missing narwhal_editor_read: {e}"))?
    };
    let editor_close: libloading::Symbol<EditorCloseFn> = unsafe {
        lib.get(b"narwhal_editor_close\0")
            .map_err(|e| format!("missing narwhal_editor_close: {e}"))?
    };
    let mut state = EditorState::default();
    let text = [65u32];
    if unsafe {
        editor_edit(
            0,
            0,
            0,
            0,
            text.as_ptr(),
            1,
            &mut state,
            std::mem::size_of::<EditorState>(),
        )
    } != 0
    {
        return Err("ui-core rejected editor State88 create".into());
    }
    if state.handle == 0 {
        return Err("ui-core returned no editor handle".into());
    }
    let mut ed_out = [0u32; 1];
    let ed_read_ok = state.length == 1
        && state.revision != 0
        && state.text_revision != 0
        && unsafe { editor_read(state.handle, state.text_revision, 0, ed_out.as_mut_ptr(), 1) }
            == 0
        && ed_out[0] == 65;
    let ed_close_rc = unsafe { editor_close(state.handle) };
    if ed_close_rc != 0 {
        return Err("ui-core editor close failed".into());
    }
    if !ed_read_ok {
        return Err("ui-core editor State88/read contract differs".into());
    }

    // Transcript fixed binary witness from TRANSCRIPT.md.
    type TranscriptApplyFn = unsafe extern "C" fn(
        u64,
        *const TranscriptRequest,
        usize,
        *const u8,
        usize,
        *mut TranscriptReply,
        usize,
    ) -> u32;
    type TranscriptReadFn = unsafe extern "C" fn(u64, u64, u64, *mut u8, usize, *mut usize) -> u32;
    type TranscriptReleaseFn = unsafe extern "C" fn(u64, u64) -> u32;
    type TranscriptCloseFn = unsafe extern "C" fn(u64) -> u32;
    type TranscriptStatsFn = unsafe extern "C" fn(*mut u64, usize) -> u32;

    let tr_apply: libloading::Symbol<TranscriptApplyFn> = unsafe {
        lib.get(b"narwhal_transcript_apply\0")
            .map_err(|e| format!("missing narwhal_transcript_apply: {e}"))?
    };
    let tr_read: libloading::Symbol<TranscriptReadFn> = unsafe {
        lib.get(b"narwhal_transcript_read\0")
            .map_err(|e| format!("missing narwhal_transcript_read: {e}"))?
    };
    let tr_release: libloading::Symbol<TranscriptReleaseFn> = unsafe {
        lib.get(b"narwhal_transcript_release\0")
            .map_err(|e| format!("missing narwhal_transcript_release: {e}"))?
    };
    let tr_close: libloading::Symbol<TranscriptCloseFn> = unsafe {
        lib.get(b"narwhal_transcript_close\0")
            .map_err(|e| format!("missing narwhal_transcript_close: {e}"))?
    };
    let tr_stats: libloading::Symbol<TranscriptStatsFn> = unsafe {
        lib.get(b"narwhal_transcript_stats\0")
            .map_err(|e| format!("missing narwhal_transcript_stats: {e}"))?
    };

    let check_stats = |expected: [u64; 4]| -> Result<(), String> {
        let mut s = [0u64; 4];
        if unsafe { tr_stats(s.as_mut_ptr(), 4) } != 0 || s != expected {
            return Err("ui-core transcript ownership/snapshot stats differ".into());
        }
        Ok(())
    };
    let tr_call =
        |handle: u64, req: TranscriptRequest, data: &[u8]| -> Result<TranscriptReply, String> {
            let mut out = TranscriptReply::default();
            let ptr = if data.is_empty() {
                std::ptr::null()
            } else {
                data.as_ptr()
            };
            if unsafe {
                tr_apply(
                    handle,
                    &req,
                    std::mem::size_of::<TranscriptRequest>(),
                    ptr,
                    data.len(),
                    &mut out,
                    std::mem::size_of::<TranscriptReply>(),
                )
            } != 0
            {
                return Err(format!("ui-core transcript apply failed: {}", req.op));
            }
            Ok(out)
        };

    let payload_words: [u32; 8] = [2, 3, 65, 0, 0x1f40b, 2, 0xd800, 66];
    let mut payload = Vec::with_capacity(32);
    for w in payload_words {
        payload.extend_from_slice(&w.to_le_bytes());
    }

    check_stats([0, 0, 0, 0])?;
    let create_req = TranscriptRequest {
        op: 0,
        flags: 2,
        revision: 0,
        a: 4,
        b: 0,
        c: 0,
    };
    let mut dummy_reply = TranscriptReply::default();
    for (req_sz, rep_sz) in [(39usize, 56usize), (40, 55)] {
        if unsafe {
            tr_apply(
                0,
                &create_req,
                req_sz,
                std::ptr::null(),
                0,
                &mut dummy_reply,
                rep_sz,
            )
        } != 1
        {
            return Err("ui-core transcript accepted a wrong struct size".into());
        }
    }
    check_stats([0, 0, 0, 0])?;
    let created = tr_call(0, create_req, &[])?;
    if created.handle == 0 {
        return Err("ui-core transcript returned no handle".into());
    }
    let h = created.handle;
    let body_res: Result<(), String> = (|| {
        if (
            created.revision,
            created.len,
            created.token,
            created.count,
            created.bytes,
            created.kind,
        ) != (1, 0, 0, 0, 0, 0)
        {
            return Err("ui-core transcript create reply differs".into());
        }
        let appended = tr_call(
            h,
            TranscriptRequest {
                op: 1,
                flags: 0,
                revision: created.revision,
                a: 0,
                b: 0,
                c: 0,
            },
            &payload,
        )?;
        if (
            appended.handle,
            appended.revision,
            appended.len,
            appended.token,
            appended.count,
            appended.bytes,
            appended.kind,
        ) != (h, 2, 2, 0, 0, 0, 0)
        {
            return Err("ui-core transcript append reply differs".into());
        }
        let snapshot = tr_call(
            h,
            TranscriptRequest {
                op: 4,
                flags: 0,
                revision: appended.revision,
                a: 0,
                b: 2,
                c: 1,
            },
            &[],
        )?;
        if snapshot.token == 0 {
            return Err("ui-core transcript returned no snapshot".into());
        }
        let snap_res: Result<(), String> = (|| {
            if (
                snapshot.handle,
                snapshot.revision,
                snapshot.len,
                snapshot.count,
                snapshot.bytes,
                snapshot.kind,
            ) != (h, 2, 2, 2, payload.len() as u64, 1)
            {
                return Err("ui-core transcript projection reply differs".into());
            }
            check_stats([1, 1, 5, payload.len() as u64])?;
            let mut out = vec![0u8; payload.len()];
            let mut needed = 0usize;
            if unsafe {
                tr_read(
                    h,
                    snapshot.token,
                    snapshot.revision,
                    out.as_mut_ptr(),
                    out.len(),
                    &mut needed,
                )
            } != 0
                || needed != payload.len()
                || out != payload
            {
                return Err("ui-core transcript projection bytes differ".into());
            }
            Ok(())
        })();
        let rel_rc = unsafe { tr_release(h, snapshot.token) };
        if rel_rc != 0 {
            return Err("ui-core transcript snapshot release failed".into());
        }
        snap_res?;
        check_stats([1, 0, 5, 0])?;
        Ok(())
    })();
    let close_rc = unsafe { tr_close(h) };
    if close_rc != 0 {
        return Err("ui-core transcript close failed".into());
    }
    body_res?;
    check_stats([0, 0, 0, 0])?;

    // Content ABI + projection witness.
    let content_abi = get_u32_fn("narwhal_ui_content_abi")?;
    if content_abi != 1 {
        return Err("ui-core content ABI mismatch".into());
    }
    type ContentReadFn =
        unsafe extern "C" fn(u32, *const u8, usize, *mut u8, usize, *mut usize) -> u32;
    let content_read: libloading::Symbol<ContentReadFn> = unsafe {
        lib.get(b"narwhal_ui_content_read\0")
            .map_err(|e| format!("missing narwhal_ui_content_read: {e}"))?
    };
    let content_input = br#"{"rows":{"t":"tuple","v":[]}}"#;
    let content_expected = br#"{"t":"tuple","v":[]}"#;
    let mut needed = 0usize;
    if unsafe {
        content_read(
            4,
            content_input.as_ptr(),
            content_input.len(),
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    } != 0
        || needed != content_expected.len()
    {
        return Err("ui-core content sizing differs".into());
    }
    let mut content_out = vec![0u8; content_expected.len()];
    if unsafe {
        content_read(
            4,
            content_input.as_ptr(),
            content_input.len(),
            content_out.as_mut_ptr(),
            content_out.len(),
            &mut needed,
        )
    } != 0
        || needed != content_expected.len()
        || content_out != content_expected
    {
        return Err("ui-core content projection differs".into());
    }
    if unsafe {
        content_read(
            99,
            content_input.as_ptr(),
            content_input.len(),
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    } == 0
    {
        return Err("ui-core content accepted an unknown operation".into());
    }

    for &sym in UI_CORE_FEATURE_ABIS {
        if get_u32_fn(sym)? != 1 {
            return Err(format!("ui-core ABI mismatch: {sym}"));
        }
    }

    Ok(expected_identity())
}
