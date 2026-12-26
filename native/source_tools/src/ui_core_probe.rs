//! Executed ui-core packaging probe (formerly the ctypes `UI_CORE_PROBE` in
//! the retired Python Linux builder). The candidate library is loaded in an
//! isolated child (`rpc` op `ui_core_probe_child`) so its dependencies resolve
//! under the caller's environment, and every contract below is executed, not
//! merely looked up: editor State88, transcript Request40/Reply56 ownership,
//! content projection and every additive panel ABI.
use crate::windows_release::{ui_core_exports, ui_core_identity, R};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct EditorState {
    pub handle: u64,
    pub revision: u64,
    pub text_revision: u64,
    pub length: u64,
    pub caret: u64,
    pub anchor: i64,
    pub max_chars: i64,
    pub flags: u64,
    pub change_start: u64,
    pub change_end: u64,
    pub inserted: u64,
}
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct TranscriptRequest {
    pub op: u32,
    pub flags: u32,
    pub revision: u64,
    pub a: i64,
    pub b: i64,
    pub c: i64,
}
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct TranscriptReply {
    pub handle: u64,
    pub revision: u64,
    pub len: u64,
    pub token: u64,
    pub count: u64,
    pub bytes: u64,
    pub kind: u64,
}

/// The C ABI surface the probe drives. `LoadedUi` is the real library; the
/// unit tests drive the same probe through a faulty fake.
pub trait UiLib {
    fn has(&self, name: &str) -> bool;
    fn abi(&self, name: &str) -> R<u32>;
    fn capabilities(&self) -> R<u64>;
    fn editor_edit(&self, handle: u64, text: &[u32], state: &mut EditorState) -> R<u32>;
    fn editor_read(&self, handle: u64, revision: u64, output: &mut [u32]) -> R<u32>;
    fn editor_close(&self, handle: u64) -> R<u32>;
    #[allow(clippy::too_many_arguments)]
    fn transcript_apply(
        &self,
        handle: u64,
        request: &TranscriptRequest,
        request_size: usize,
        data: &[u8],
        reply: &mut TranscriptReply,
        reply_size: usize,
    ) -> R<u32>;
    fn transcript_read(
        &self,
        handle: u64,
        token: u64,
        revision: u64,
        output: &mut [u8],
        needed: &mut usize,
    ) -> R<u32>;
    fn transcript_release(&self, handle: u64, token: u64) -> R<u32>;
    fn transcript_close(&self, handle: u64) -> R<u32>;
    fn transcript_stats(&self, stats: &mut [u64; 4]) -> R<u32>;
    fn content_read(
        &self,
        op: u32,
        input: &[u8],
        output: Option<&mut [u8]>,
        needed: &mut usize,
    ) -> R<u32>;
}

/// Additive ABIs that must each report 1, with their refusal messages.
pub const PANEL_ABIS: [(&str, &str); 35] = [
    ("narwhal_ui_glyph_abi", "glyph"),
    ("narwhal_ui_grid_render_abi", "grid_render"),
    ("narwhal_ui_sidebar_layout_abi", "sidebar_layout"),
    ("narwhal_ui_snap_marker_abi", "snap_marker"),
    ("narwhal_ui_picture_ghost_abi", "picture_ghost"),
    ("narwhal_ui_preview_pass_abi", "preview_pass"),
    ("narwhal_ui_grip_visibility_abi", "grip_visibility"),
    ("narwhal_ui_hover_highlight_abi", "hover_highlight"),
    ("narwhal_ui_popup_paint_abi", "popup_paint"),
    ("narwhal_ui_keymap_policy_abi", "keymap policy"),
    ("narwhal_ui_cmdbar_abi", "cmdbar"),
    ("narwhal_ui_completion_abi", "completion"),
    ("narwhal_ui_curve_pass_abi", "curve_pass"),
    ("narwhal_ui_library_panel_abi", "library_panel"),
    ("narwhal_ui_object_properties_abi", "object_properties"),
    ("narwhal_ui_grid_settings_abi", "grid_settings"),
    ("narwhal_ui_orbit_pivot_abi", "orbit_pivot"),
    ("narwhal_ui_rebuild_popup_abi", "rebuild_popup"),
    ("narwhal_ui_report_panel_abi", "report_panel"),
    ("narwhal_ui_sweep_marker_abi", "sweep_marker"),
    ("narwhal_ui_gumball_widget_abi", "gumball_widget"),
    ("narwhal_ui_gumball_policy_abi", "gumball_policy"),
    ("narwhal_ui_right_dock_abi", "right_dock"),
    ("narwhal_ui_print_dialog_abi", "print_dialog"),
    ("narwhal_ui_ai_settings_popup_abi", "ai_settings_popup"),
    ("narwhal_ui_brep_preview_abi", "brep_preview"),
    ("narwhal_ui_layers_panel_abi", "layers_panel"),
    ("narwhal_ui_pointer_abi", "pointer"),
    ("narwhal_ui_text_layout_abi", "text layout"),
    ("narwhal_ui_theme_abi", "theme"),
    ("narwhal_ui_ai_panel_abi", "ai_panel"),
    ("narwhal_ui_statusbar_abi", "statusbar"),
    ("narwhal_ui_nav_abi", "navigation"),
    ("narwhal_ui_toolbar_abi", "toolbar"),
    ("narwhal_ui_viewport_chrome_abi", "viewport chrome"),
];

/// Fixed binary witness from TRANSCRIPT.md: two raw rows, preserving NUL, a
/// supplementary code point and a lone surrogate.
pub fn transcript_payload() -> Vec<u8> {
    [2u32, 3, 65, 0, 0x1f40b, 2, 0xd800, 66]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}
const CONTENT_INPUT: &[u8] = br#"{"rows":{"t":"tuple","v":[]}}"#;
const CONTENT_EXPECTED: &[u8] = br#"{"t":"tuple","v":[]}"#;

fn ensure(ok: bool, message: &str) -> R<()> {
    if ok {
        Ok(())
    } else {
        Err(message.into())
    }
}
/// Run `body`, then `cleanup`; a cleanup failure wins (Python `finally`).
fn finally<T>(body: R<T>, cleanup: R<()>) -> R<T> {
    cleanup?;
    body
}

fn stats(lib: &dyn UiLib, expected: [u64; 4]) -> R<()> {
    let mut actual = [0u64; 4];
    ensure(
        lib.transcript_stats(&mut actual)? == 0 && actual == expected,
        "ui-core transcript ownership/snapshot stats differ",
    )
}
fn call(
    lib: &dyn UiLib,
    handle: u64,
    request: TranscriptRequest,
    data: &[u8],
) -> R<TranscriptReply> {
    let mut reply = TranscriptReply::default();
    if lib.transcript_apply(handle, &request, 40, data, &mut reply, 56)? != 0 {
        return Err(format!("ui-core transcript apply failed: {}", request.op));
    }
    Ok(reply)
}

fn editor(lib: &dyn UiLib) -> R<()> {
    let mut state = EditorState::default();
    ensure(
        lib.editor_edit(0, &[65], &mut state)? == 0,
        "ui-core rejected editor State88 create",
    )?;
    ensure(state.handle != 0, "ui-core returned no editor handle")?;
    let body = (|| {
        let mut output = [0u32; 1];
        ensure(
            state.length == 1
                && state.revision != 0
                && state.text_revision != 0
                && lib.editor_read(state.handle, state.text_revision, &mut output)? == 0
                && output[0] == 65,
            "ui-core editor State88/read contract differs",
        )
    })();
    let close = lib
        .editor_close(state.handle)
        .and_then(|s| ensure(s == 0, "ui-core editor close failed"));
    finally(body, close)
}

fn transcript(lib: &dyn UiLib) -> R<()> {
    let payload = transcript_payload();
    let n = payload.len() as u64;
    stats(lib, [0, 0, 0, 0])?;
    let request = TranscriptRequest {
        flags: 2,
        a: 4,
        ..Default::default()
    };
    for (request_size, reply_size) in [(39, 56), (40, 55)] {
        let mut reply = TranscriptReply::default();
        ensure(
            lib.transcript_apply(0, &request, request_size, &[], &mut reply, reply_size)? == 1,
            "ui-core transcript accepted a wrong struct size",
        )?;
    }
    stats(lib, [0, 0, 0, 0])?;
    let created = call(lib, 0, request, &[])?;
    ensure(created.handle != 0, "ui-core transcript returned no owner")?;
    let owner = created.handle;
    let body = (|| {
        let c = created;
        ensure(
            (c.revision, c.len, c.token, c.count, c.bytes, c.kind) == (1, 0, 0, 0, 0, 0),
            "ui-core transcript create reply differs",
        )?;
        let appended = call(
            lib,
            owner,
            TranscriptRequest {
                op: 1,
                revision: c.revision,
                ..Default::default()
            },
            &payload,
        )?;
        let a = appended;
        ensure(
            (
                a.handle, a.revision, a.len, a.token, a.count, a.bytes, a.kind,
            ) == (owner, 2, 2, 0, 0, 0, 0),
            "ui-core transcript append reply differs",
        )?;
        let snapshot = call(
            lib,
            owner,
            TranscriptRequest {
                op: 4,
                revision: a.revision,
                b: 2,
                c: 1,
                ..Default::default()
            },
            &[],
        )?;
        ensure(
            snapshot.token != 0,
            "ui-core transcript returned no snapshot",
        )?;
        let s = snapshot;
        let inner = (|| {
            ensure(
                (s.handle, s.revision, s.len, s.count, s.bytes, s.kind) == (owner, 2, 2, 2, n, 1),
                "ui-core transcript projection reply differs",
            )?;
            stats(lib, [1, 1, 5, n])?;
            // Allocate from the known witness, never an untrusted native byte count.
            let mut output = vec![0u8; payload.len()];
            let mut needed = 0usize;
            ensure(
                lib.transcript_read(owner, s.token, s.revision, &mut output, &mut needed)? == 0
                    && needed == payload.len()
                    && output == payload,
                "ui-core transcript projection bytes differ",
            )
        })();
        let release = lib
            .transcript_release(owner, s.token)
            .and_then(|r| ensure(r == 0, "ui-core transcript snapshot release failed"));
        finally(inner, release)?;
        stats(lib, [1, 0, 5, 0])
    })();
    let close = lib
        .transcript_close(owner)
        .and_then(|r| ensure(r == 0, "ui-core transcript owner close failed"));
    finally(body, close)?;
    stats(lib, [0, 0, 0, 0])
}

fn content(lib: &dyn UiLib) -> R<u32> {
    let abi = lib.abi("narwhal_ui_content_abi")?;
    ensure(abi == 1, "ui-core content ABI mismatch")?;
    let mut needed = 0usize;
    ensure(
        lib.content_read(4, CONTENT_INPUT, None, &mut needed)? == 0
            && needed == CONTENT_EXPECTED.len(),
        "ui-core content sizing differs",
    )?;
    let mut output = vec![0u8; CONTENT_EXPECTED.len()];
    ensure(
        lib.content_read(4, CONTENT_INPUT, Some(&mut output), &mut needed)? == 0
            && needed == CONTENT_EXPECTED.len()
            && output == CONTENT_EXPECTED,
        "ui-core content projection differs",
    )?;
    ensure(
        lib.content_read(99, CONTENT_INPUT, None, &mut needed)? != 0,
        "ui-core content accepted an unknown operation",
    )?;
    Ok(abi)
}

/// Execute every ui-core packaging contract; returns the executed identity.
pub fn probe_library(lib: &dyn UiLib) -> R<Map<String, Value>> {
    let exports = ui_core_exports();
    for name in &exports {
        if !lib.has(name) {
            return Err(format!("undefined symbol: {name}"));
        }
    }
    let mut result = Map::new();
    result.insert("exports".into(), json!(exports));
    for name in ["editor", "popup", "transcript"] {
        let abi = lib.abi(&format!("narwhal_{name}_abi"))?;
        result.insert(format!("{name}_abi"), json!(abi));
    }
    ensure(
        ["editor_abi", "popup_abi", "transcript_abi"]
            .iter()
            .all(|k| result[*k] == json!(1)),
        "ui-core editor/popup/transcript ABI mismatch",
    )?;
    let capabilities = lib.capabilities()?;
    result.insert("transcript_capabilities".into(), json!(capabilities));
    ensure(
        capabilities == 7,
        "ui-core transcript capabilities mismatch",
    )?;
    let (request, reply, state) = (
        std::mem::size_of::<TranscriptRequest>(),
        std::mem::size_of::<TranscriptReply>(),
        std::mem::size_of::<EditorState>(),
    );
    result.insert("transcript_request_bytes".into(), json!(request));
    result.insert("transcript_reply_bytes".into(), json!(reply));
    ensure(
        request == 40 && reply == 56,
        "ui-core transcript Request40/Reply56 layout mismatch",
    )?;
    result.insert("state_bytes".into(), json!(state));
    ensure(state == 88, "ui-core editor State must be 88 bytes")?;
    editor(lib)?;
    transcript(lib)?;
    result.insert("content_abi".into(), json!(content(lib)?));
    for (symbol, label) in PANEL_ABIS {
        ensure(
            lib.abi(symbol)? == 1,
            &format!("ui-core {label} ABI mismatch"),
        )?;
    }
    ensure(
        lib.abi("narwhal_ui_selection_gesture_abi")? == 1,
        "ui-core selection gesture ABI mismatch",
    )?;
    Ok(result)
}

/// Compare an executed identity with the packaging contract.
pub fn admit_identity(identity: &Value) -> R<Value> {
    if identity != &Value::Object(ui_core_identity()) {
        return Err(format!(
            "ui-core ABI/State88/transcript/export evidence differs: {identity}"
        ));
    }
    Ok(identity.clone())
}

/// The real library, loaded by path (`libloading`).
pub struct LoadedUi(libloading::Library);
impl LoadedUi {
    pub fn open(path: &Path) -> R<Self> {
        // SAFETY: loading a candidate packaging library is the purpose of this probe;
        // it runs in an isolated child process.
        unsafe { libloading::Library::new(path) }
            .map(Self)
            .map_err(|e| e.to_string())
    }
    fn get<T: Copy>(&self, name: &str) -> R<T> {
        // SAFETY: the symbol types below are the documented narwhal_ui_core.h signatures.
        unsafe { self.0.get::<T>(name.as_bytes()) }
            .map(|s| *s)
            .map_err(|e| e.to_string())
    }
}
type U64Fn = unsafe extern "C" fn(u64) -> u32;
impl UiLib for LoadedUi {
    fn has(&self, name: &str) -> bool {
        self.get::<unsafe extern "C" fn()>(name).is_ok()
    }
    fn abi(&self, name: &str) -> R<u32> {
        let f: unsafe extern "C" fn() -> u32 = self.get(name)?;
        Ok(unsafe { f() })
    }
    fn capabilities(&self) -> R<u64> {
        let f: unsafe extern "C" fn() -> u64 = self.get("narwhal_transcript_capabilities")?;
        Ok(unsafe { f() })
    }
    fn editor_edit(&self, handle: u64, text: &[u32], state: &mut EditorState) -> R<u32> {
        type F = unsafe extern "C" fn(
            u64,
            u32,
            i64,
            u32,
            *const u32,
            usize,
            *mut EditorState,
            usize,
        ) -> u32;
        let f: F = self.get("narwhal_editor_edit")?;
        Ok(unsafe {
            f(
                handle,
                0,
                0,
                0,
                text.as_ptr(),
                text.len(),
                state,
                std::mem::size_of::<EditorState>(),
            )
        })
    }
    fn editor_read(&self, handle: u64, revision: u64, output: &mut [u32]) -> R<u32> {
        type F = unsafe extern "C" fn(u64, u64, usize, *mut u32, usize) -> u32;
        let f: F = self.get("narwhal_editor_read")?;
        Ok(unsafe { f(handle, revision, 0, output.as_mut_ptr(), output.len()) })
    }
    fn editor_close(&self, handle: u64) -> R<u32> {
        let f: U64Fn = self.get("narwhal_editor_close")?;
        Ok(unsafe { f(handle) })
    }
    fn transcript_apply(
        &self,
        handle: u64,
        request: &TranscriptRequest,
        request_size: usize,
        data: &[u8],
        reply: &mut TranscriptReply,
        reply_size: usize,
    ) -> R<u32> {
        type F = unsafe extern "C" fn(
            u64,
            *const TranscriptRequest,
            usize,
            *const u8,
            usize,
            *mut TranscriptReply,
            usize,
        ) -> u32;
        let f: F = self.get("narwhal_transcript_apply")?;
        let input = if data.is_empty() {
            std::ptr::null()
        } else {
            data.as_ptr()
        };
        Ok(unsafe {
            f(
                handle,
                request,
                request_size,
                input,
                data.len(),
                reply,
                reply_size,
            )
        })
    }
    fn transcript_read(
        &self,
        handle: u64,
        token: u64,
        revision: u64,
        output: &mut [u8],
        needed: &mut usize,
    ) -> R<u32> {
        type F = unsafe extern "C" fn(u64, u64, u64, *mut u8, usize, *mut usize) -> u32;
        let f: F = self.get("narwhal_transcript_read")?;
        Ok(unsafe {
            f(
                handle,
                token,
                revision,
                output.as_mut_ptr(),
                output.len(),
                needed,
            )
        })
    }
    fn transcript_release(&self, handle: u64, token: u64) -> R<u32> {
        let f: unsafe extern "C" fn(u64, u64) -> u32 = self.get("narwhal_transcript_release")?;
        Ok(unsafe { f(handle, token) })
    }
    fn transcript_close(&self, handle: u64) -> R<u32> {
        let f: U64Fn = self.get("narwhal_transcript_close")?;
        Ok(unsafe { f(handle) })
    }
    fn transcript_stats(&self, stats: &mut [u64; 4]) -> R<u32> {
        let f: unsafe extern "C" fn(*mut u64, usize) -> u32 =
            self.get("narwhal_transcript_stats")?;
        Ok(unsafe { f(stats.as_mut_ptr(), 4) })
    }
    fn content_read(
        &self,
        op: u32,
        input: &[u8],
        output: Option<&mut [u8]>,
        needed: &mut usize,
    ) -> R<u32> {
        type F = unsafe extern "C" fn(u32, *const u8, usize, *mut u8, usize, *mut usize) -> u32;
        let f: F = self.get("narwhal_ui_content_read")?;
        let (pointer, length) = match output {
            Some(o) => (o.as_mut_ptr(), o.len()),
            None => (std::ptr::null_mut(), 0),
        };
        Ok(unsafe { f(op, input.as_ptr(), input.len(), pointer, length, needed) })
    }
}

/// `rpc` op `ui_core_probe_child`: runs inside the isolated child.
pub fn probe_child(request: &Value) -> R<Value> {
    let library = request["library"].as_str().ok_or("library missing")?;
    let lib = LoadedUi::open(Path::new(library))?;
    Ok(Value::Object(probe_library(&lib)?))
}

/// Spawn the isolated child (`current_exe rpc`) under `env` and return its reply.
pub fn child_rpc(
    request: &Value,
    env: Option<&BTreeMap<String, String>>,
    seconds: u64,
) -> R<Value> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let args = vec![executable.to_string_lossy().into_owned(), "rpc".into()];
    let cwd = crate::pure_gate::project_root();
    let (code, out, err) = crate::pure_gate::execute(
        &args,
        &cwd,
        env,
        Some(&serde_json::to_vec(request).unwrap()),
        seconds,
    )?;
    let reply: Value = out
        .lines()
        .last()
        .and_then(|line| serde_json::from_str(line).ok())
        .ok_or_else(|| format!("native probe child exited {code}: {}", err.trim()))?;
    if reply["ok"] == json!(true) {
        Ok(reply["value"].clone())
    } else {
        Err(reply["error"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("native probe child failed: {}", err.trim())))
    }
}

/// `rpc` op `ui_core_probe`: execute the library in a child and admit its identity.
pub fn probe(request: &Value) -> R<Value> {
    let library = PathBuf::from(request["library"].as_str().ok_or("library missing")?);
    let env: Option<BTreeMap<String, String>> = request["environment"].as_object().map(|m| {
        m.iter()
            .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned())))
            .collect()
    });
    probe_path(&library, env.as_ref())
}

pub fn probe_path(library: &Path, env: Option<&BTreeMap<String, String>>) -> R<Value> {
    let child = json!({"op": "ui_core_probe_child", "library": library.to_string_lossy()});
    let identity = child_rpc(&child, env, 30).map_err(|e| {
        format!("cannot verify ui-core ABI/State88/transcript Request40/Reply56: {e}")
    })?;
    admit_identity(&identity)
}
