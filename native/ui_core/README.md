# Persistent shared editor core — development ABI 1

> **Note.** References below to a Python or Blender host, tooling or test are historical: that code has been removed, and the application is now the native Rust host only.

**Editor, popup and transcript require native support. Layout is not activated.**
The shared `narwhal3d.textfield.TextField` uses a persistent Rust owner. Missing or
incompatible libraries and unsupported input/interpreter domains fail explicitly;
there is no Python editing, popup-state or transcript-storage fallback.

[POPUP.md](POPUP.md) specifies popup ABI 1 and the lazy BLF callback boundary.
[TRANSCRIPT.md](TRANSCRIPT.md) specifies transcript ABI 1, its sequence and standalone
policies, and the AppState integration. Historical fallback/handover receipts in
those documents do not override the current mandatory-native application policy.
Editor ABI 1 / State88 and the unqualified editor-layout paths below are unchanged.

The source/package contract requires every export listed in `UI_CORE_EXPORTS` (`scripts/build_linux_native.py`); the source policy derives that list from the `#[no_mangle]` functions in `src/`, so no count is pinned here.
Source integration, ABI checks and focused receipts are not final installed-runtime,
cross-platform GUI or release acceptance. Those require matching source inventories
and their own qualification. Editing this README changes the source inventory and
invalidates an older source-pinned receipt; do not relabel old evidence as current.

## Ownership and compatibility

`Editor` entries live in a process-local mutex-protected registry. Handles are
monotonic, nonzero, never recycled or pointers. Close is explicit and also performed
by a Python weakref finalizer. Copy/deepcopy clone the Rust entry under a new handle;
mutations cannot cross between fields. Stale/closed handles are rejected. Objects
are UI-thread-confined (as the previous model was); the registry serializes FFI
access but the Python facade does not promise concurrent compound operations.

Rust stores `Vec<u32>` so indices match Python code points rather than UTF-8 bytes.
Normalization, printable classification, limits, edits, selection transitions and
line movement use the qualified algorithms from pure_core, not its adapter. Raw
assignment preserves controls and lone surrogates; set_text/insert normalize them.
The Unicode 15.1 classifier is retained from the qualified port. Unicode 16.0 was
generated from CPython 3.14 (Unicode 16) `str.isprintable` and is frozen data (the
generator was retired with the Python app, git bd0af766f). The adapter supports Unicode 15.1 and 16.0 and rejects other versions
rather than substituting a nearby table or another implementation. Frozen classifier
DATA and focused tests cover the supported versions; this document does not certify
a particular installed interpreter or platform.

Python keeps an immutable text cache and a fixed native state projection, not a
second writable editing authority. Each mutation returns a revision and, when text
changes, the old `[change_start, change_end)` plus inserted count. A fresh cache
is updated from those Rust-authored bounds and a revision-checked native range read.
The host cannot decide an edit from that cache. If more than one edit occurred
without reading text, it reads the current full text instead of replaying edits.
Movement needs one scalar FFI call, zero text transfer, and no native allocation.
The native text revision does not change on movement/selection/configuration.

The public constructor, attributes and methods remain available, including subclasses
and independent shallow/deep copies. `set_text`/`insert` apply `str` coercion;
multiline/selection flags apply `bool`; `set_caret` applies `int` and clamps.
`max_chars` accepts integer-index values, including bool, within signed 64-bit bounds.
Fractional movement retains caret-plus-delta truncation and selection collapse by sign.

Direct text assignment is raw but must leave caret/anchor in range. Invalid direct
positions, non-string raw text, fractional limits and out-of-domain limits are rejected
before native mutation. Failed index coercion no longer partially changes the anchor.
User coercion callbacks can have their own side effects; those are not rolled back.
There is no ownership handover or second Python editor. Huge method movement integers
saturate within the native domain; unsupported attribute values fail explicitly.

Python is required here for ctypes, GC integration, arbitrary Python object semantics
and the existing immutable-string caller API. Editing algorithms remain in Rust.
Clipboard, font measurement, drawing and event handling are outside this core.

## Loader / failures

- Development override: `NARWHAL_UI_CORE_LIBRARY=/absolute/path/to/library`.
- Default: beside `native_textfield.py`, under `native/`, with platform name
  `libnarwhal_ui_core.so` or `narwhal_ui_core.dll`.
- Source-development discovery also checks `artifacts/ui-core/<platform>/` when
  the adjacent default slot is absent; it is another native slot, not a fallback engine.
- Missing default/configured library, bad ABI or missing required export: explicit error.
  The loader never constructs a Python replacement.
- Mutation/read failure or malformed projection: stop using that owner and raise;
  never return an empty replacement field, silently fall back or retry an edit.
- No library reload while handles live. The library object is kept by each owner
  and finalizer. A forged reply may leave an unreachable allocation in a broken
  library; do not trust its purported handle enough to close another field.

The internal `_native`, `_backend_reason` and traffic counters exist for focused
qualification, not as a new public TextField API.

## Typed C ABI

`narwhal_ui_core.h` is the authoritative declaration. ABI getter returns `1`.
All integers and u32 code points are native-endian. `State` is exactly **88 bytes**
on the qualified 64-bit targets. Input/output buffers must be valid, aligned and
exclusively accessible during a call; arbitrary invalid pointers cannot be checked.
The Python adapter makes an aligned ctypes u32 input allocation from encoded text.
Lengths/counts are code points, output_bytes is bytes. Buffers belong to the caller;
no Rust pointer or allocation is exported. Do not alias input/output buffers.

Every edit, create and clone supplies a full State buffer; anything other than the
exact size is rejected **before mutation**. There is no sizing retry for mutations.
Read is pure, checks the text revision and range, and copies exactly count code
points. Insufficient/wrong counts do not change the document. A consumer must check
status and bounds before allocation or reading. The adapter validates projections
before using their lengths/change ranges. Malformed replies are terminal, not replay.

State fields: handle; operation revision; text revision; length; caret; anchor
(`-1` means None); max_chars (meaningful only with flag 2); flags; change_start;
change_end; inserted. Flags: multiline=1, has_limit=2, boolean_result=4,
Unicode16=8 (otherwise Unicode15.1). Revisions start at 1, never wrap.

| Op | Meaning | value / input flags / payload |
|---|---|---|
| 0 | create | limit; multiline=1, has_limit=2, Unicode16=8; text |
| 1 | set_text | text |
| 2 | insert | text; boolean result |
| 3, 4 | backspace, delete | none |
| 5, 6 | set_caret, move | index/delta; select=1 |
| 7, 8 | home, end | select=1 |
| 9 | select_all | none |
| 10 | independent clone | returns new handle |
| 11 | raw text assignment | text; reject invalidated indices |
| 12 | raw caret assignment | in-range value |
| 13 | raw anchor assignment | in-range value; None=1 |
| 14 | multiline assignment | value 0 or 1 |
| 15 | limit assignment | value; None=1 |
| 16 | delete_selection | boolean result; clear even collapsed anchor |

Cut obtains immutable selected text before deleting the selection; no text output
buffer can fail after the cut has mutated. Empty cut retains the existing anchor.

Status: 0 success, 1 bad descriptor/argument, 2 stale/closed handle or read revision,
3 bound/range, 4 poisoned registry. Returned native errors do not mutate an entry.
OURS resource limits: 16,777,216 code points per text/input, 65,536 live handles,
u64 handle/revision exhaustion refused. Oversized text operations raise before native
entry; an unbounded Python route is not available. Genuine allocation exhaustion
can abort the process like other native allocators; these are not hostile
process isolation boundaries. No application callbacks run under the native mutex.

## Layout: host-substring metric provider ABI (activated, #213, #364)

The Python layout twins in `narwhal3d/textfield.py` (`wrap_spans`, `caret_xy`,
`index_at`, `selection_rects`, `_wrap_paragraph`, `_clamp`) and the Python text-fit
helpers (`_clip_text`, `_fit_panel_text`, `_sidebar_wrap_line`, `_rail_label_lines`,
`_measure_tab`, `printdialog.wrap`) are retired; all production callers route through
`narwhal3d/native_text_layout.py` (`NativeTextLayoutSession` / `SingleLineTextLayout`)
and fail closed when `narwhal_ui_core` or the Text Layout ABI is missing.
`native/ui_core/tests/text_metrics_layout.rs` compares results against frozen
pre-retirement DATA in `native/ui_core/tests/data/host_ui31.json` and
`native/ui_core/tests/data/text_fit_golden.json`, and `spike/test_ui_core_editor.py`
retains the host-adapter boundary smoke.

`layout_algorithm.rs`, `text_metrics.rs` and `text_metrics_ffi.rs` expose Text Layout
ABI 1 (`narwhal_ui_text_layout_abi`, `narwhal_ui_text_metrics_create`,
`narwhal_ui_text_metrics_set_epoch`, `narwhal_ui_text_metrics_stats`,
`narwhal_ui_text_metrics_destroy`, `narwhal_ui_text_wrap_spans`,
`narwhal_ui_text_caret_xy`, `narwhal_ui_text_index_at`,
`narwhal_ui_text_selection_rects`, `narwhal_ui_text_ellipsize`,
`narwhal_ui_text_wrap_words`): an exact-substring metric cache with an explicit
complete 8-field epoch (font instance, font revision, size, DPI scale, style revision,
shaping epoch, text revision and wrap width). Each component invalidates the cache on
`set_epoch`; mismatched epochs fail closed with status `2` without invoking host
callbacks or returning stale metrics; a provider failure or non-finite width latches
for that epoch and never invokes the callback twice. No sum of individual glyph widths
substitutes for shaping. Cache memory is bounded and callbacks run outside the mutex.
`narwhal3d/native_text_layout.py` provides the Python adapter and BLF validation hook.
`layout_contract.rs` remains cfg(test) for mutation coverage.
The patched runtime now exports a native BLF provider with exactly the
`NarwhalTextMeasure` ABI (`WM_narwhal_text_measure`, see `docs/NATIVE_PAINTER.md`);
callers may pass its address instead of a Python callback.

## Draw lists (Draw-list ABI 1, #214)

`draw_list.rs` encodes and fully validates the versioned byte lists that the patched
runtime's native painter paints without calling Python (`narwhal_ui_draw_list_abi`,
`_begin`, `_clip_push`, `_clip_pop`, `_rect`, `_tris`, `_lines`, `_text`, `_finish`,
`_discard`, `_validate`). Any invalid call latches; `finish` then fails, so a partial
list is never produced. The format, limits and painter contract are in
`docs/NATIVE_PAINTER.md`.

## Build / focused qualification

From repository root, with at least 4 GiB available desktop RAM, one worker:

```sh
flock -w 60 "${NARWHAL_LOCK_DIR:-/tmp}/narwhal3d-heavy-build.lock" cargo test --manifest-path native/ui_core/Cargo.toml --target-dir /tmp/narwhal-ui-core -j 1
flock -w 60 "${NARWHAL_LOCK_DIR:-/tmp}/narwhal3d-heavy-build.lock" cargo build --release --manifest-path native/ui_core/Cargo.toml --target-dir /tmp/narwhal-ui-core -j 1
NARWHAL_UI_CORE_LIBRARY=/tmp/narwhal-ui-core/release/libnarwhal_ui_core.so python3 -B spike/test_ui_core_editor.py
NARWHAL_UI_CORE_LIBRARY=/tmp/narwhal-ui-core/release/libnarwhal_ui_core.so python3 -B spike/test_ui_core_popup_failure.py
NARWHAL_UI_CORE_LIBRARY=/tmp/narwhal-ui-core/release/libnarwhal_ui_core.so python3 -B spike/test_ui_core_mutations.py
scripts/source_tools.sh ui-gate --target-dir /tmp/narwhal-ui-core
NARWHAL_UI_CORE_LIBRARY=/tmp/narwhal-ui-core/release/libnarwhal_ui_core.so python3 -B spike/test_textfield.py
```

The mutation driver takes its own compiler lock; do not wrap the driver in that lock.
It mutates disposable external copies, records logs there, restores the copies and
runs controls. No shared source is transiently broken. Caller audits run unchanged
suites and count actual native constructions. Layer acceptance uses unchanged AST
function bodies with redraw stubbed, **not real Blender events**.

## License / provenance

GPL-3.0-or-later, matching the source pure_core crate; LICENSE is the repository GPLv3
text. No new third-party crate/dependency. Editing and test-only layout algorithms
originate in `native/pure_core/src/textfield_model.rs` and `text_layout.rs`; historical
qualified tests remain read-only. Classifier generation/provenance is identified in
the source and above. Main retains responsibility for public notices/allowlists.
The public integration review is in
`docs/reviews/2026-10-31-ui-regressions.md`; popup qualification receipts and
limitations are retained in [POPUP.md](POPUP.md).

## Captured editor acceptance in Rust

`tests/editor27_golden.rs` drives the public editor FFI through all 12 original
500-step traces (6,000 transitions). Independently captured fixtures and exact
count/hash guards are mandatory source inputs. The Python editor suite keeps
59 captured steps for all 11 live adapter routes, alongside ownership/coercion/
transport checks. Layout and popup host acceptance remain in place. See
[the retirement scope](../../docs/RUST_RETIREMENT_27.md); no native ABI changes.

## Unicode and popup acceptance in Rust

`tests/unicode28_golden.rs` replays all 272 independently captured classifier
digests: both Unicode15.1/16.0 versions, all1114112codepoints each including
surrogates. Actual Python version dispatch retains a two-version chunk0 smoke.
`tests/popup28_native.rs` replays all900captured events, native numeric panel and
row layout, hit/guard/state projections and action tokens. Complete actual Python
event/callback/hit and host-owned row metadata coverage remains for all900events;
only redundant numeric acceptance/data was retired there. Original absolute
seven-place float criteria, source/provenance hashes and hard corpus guards remain.
The existing source gate requires these Rust test targets and fixture inputs.
No production UI ABI or exports change.

## Required authored UI content

Content/menu ownership adds `narwhal_ui_content_abi` and
`narwhal_ui_content_read` (content ABI1): 20 exports, retaining all
18 editor/popup/transcript exports and their existing ABI/lifetime contracts.
Command-line modal routing adds `narwhal_ui_route_abi` and
`narwhal_ui_route_console` (route ABI1) and the modal owner plan/release guard add
`narwhal_ui_modal_abi`, `narwhal_ui_modal_plan`, `narwhal_ui_modal_guard` (modal ABI1,
[ROUTING.md](ROUTING.md)), pointer-claim / shell-chrome / pending-menu routing adds
`narwhal_ui_pointer_abi`, `narwhal_ui_pointer_plan` (pointer ABI1, `#365`), and batch panel glyph geometry adds
`narwhal_ui_glyph_abi`, `narwhal_ui_glyph_batch`, `narwhal_ui_glyph_bounds`
(glyph ABI1), and bounded command-bar layout & immutable revisioned draw/hit-test
snapshots add `narwhal_ui_cmdbar_abi`, `narwhal_ui_cmdbar_apply`,
`narwhal_ui_cmdbar_read`, `narwhal_ui_cmdbar_hit` (cmdbar ABI1, `#212`), and command-bar
mouse text selection adds `narwhal_ui_cmdbar_select_abi`, `_press`, `_drag`, `_release`,
`_clear`, `_range`, `_row_span` and `narwhal_ui_text_word_bounds` (selection ABI1, `#1028`).

Exact host-substring text metrics/layout adds
`narwhal_ui_text_layout_abi`, `narwhal_ui_text_metrics_create`,
`narwhal_ui_text_metrics_set_epoch`, `narwhal_ui_text_metrics_stats`,
`narwhal_ui_text_metrics_destroy`, `narwhal_ui_text_wrap_spans`,
`narwhal_ui_text_caret_xy`, `narwhal_ui_text_index_at`,
`narwhal_ui_text_selection_rects`, `narwhal_ui_text_ellipsize`,
`narwhal_ui_text_wrap_words` (text layout ABI1), and bounded completion popup layout
& immutable revisioned draw/hit-test snapshots add `narwhal_ui_completion_abi`,
`narwhal_ui_completion_apply`, `narwhal_ui_completion_read`, `narwhal_ui_completion_hit`,
`narwhal_ui_completion_step` (arrow-key highlight walk over the drawn rows, #362)
(completion ABI1, `#212`), interface scale/DPI/sRGB/theme computation adds
`narwhal_ui_theme_abi`, `narwhal_ui_scale_compute`, `narwhal_ui_color_convert`,
`narwhal_ui_theme_query` (theme ABI1, `#386`), keymap/shortcut-competition policy adds
`narwhal_ui_keymap_policy_abi`, `narwhal_ui_keymap_policy_eval_v1`,
`narwhal_ui_keymap_policy_tables_v1` (keymap-policy ABI1, `#366`), viewport curve-pass
fold/dirty policy + zoom re-tessellation scheduling add `narwhal_ui_curve_pass_abi`,
`narwhal_ui_curve_pass_create`, `narwhal_ui_curve_pass_destroy`, `narwhal_ui_curve_pass_call`
(curve-pass ABI1, `#387`), CPlane grid parameter/coverage/fade/ink math adds
`narwhal_ui_grid_render_abi`, `narwhal_ui_grid_render_parameters` (grid-render ABI1,
`#477`), the viewport view cube's projected face polygons, 3x3 cell hit test,
snapped view quaternion and complete Rust-authored draw list add
`narwhal_ui_view_cube_abi`, `narwhal_ui_view_cube_layout`,
`narwhal_ui_view_cube_hit`, `narwhal_ui_view_cube_draw`,
`narwhal_ui_view_cube_enabled`, `narwhal_ui_view_cube_set_enabled`
(view-cube ABI1, `#1097`; the pointer plan claims the cube before viewport
selection). The cube is off by default until View options enables it; a host
paints only the returned NWDL bytes (native wgpu or a thin GPU adapter) and
calls its own axis-view operator for a face-centre click. Additive alongside the
cube, the viewport axis orientation gizmo's depth-sorted six-endpoint layout,
endpoint hit test, target axis-view quaternion (with aligned-axis flip) and
complete Rust-authored draw list add `narwhal_ui_view_gizmo_abi`,
`narwhal_ui_view_gizmo_layout`, `narwhal_ui_view_gizmo_hit`,
`narwhal_ui_view_gizmo_draw`, `narwhal_ui_view_gizmo_enabled`,
`narwhal_ui_view_gizmo_set_enabled` (view-gizmo ABI1, `#1307`; its own
`PTR_VIEW_GIZMO`/`ViewGizmo` claim and `GIZMO_DRAG` capture, separate from the
cube's). The gizmo is off by default until its independent View-options switch
is enabled; a host paints only the returned NWDL bytes (native wgpu or a thin
GPU adapter) and calls its own axis-view operator using the returned target
quaternion. The left tool palette layout/hit tests (sidebar grid, flyout corner,
floating flyout toolbar, tooltip boxes) add `narwhal_ui_sidebar_layout_abi`,
`narwhal_ui_sidebar_layout_query` (sidebar-layout ABI1, A4), while Library panel policy adds `narwhal_ui_library_panel_abi`,
`narwhal_ui_library_panel_create`, `narwhal_ui_library_panel_destroy`,
`narwhal_ui_library_panel_call` (library-panel ABI1): the complete export list, including the 17 painter draw-list exports, is `UI_CORE_EXPORTS`, including nine AI panel ABI1 exports for review events, transcript focus/scroll, chrome and anchored layout.
Cursor snap marker outline/label placement adds `narwhal_ui_snap_marker_abi`,
`narwhal_ui_snap_marker_build` (snap-marker ABI1, `#822`).
Picture placement ghost corners/UVs/outline add `narwhal_ui_picture_ghost_abi`,
`narwhal_ui_picture_ghost_layout` (picture-ghost ABI1, `#823`).
Grip visibility / automatic single-selection / suppression / marker classification adds
`narwhal_ui_grip_visibility_abi`, `narwhal_ui_grip_visibility_create`, `narwhal_ui_grip_visibility_destroy`,
`narwhal_ui_grip_visibility_update` (grip-visibility ABI1, `#825`).
Popup paint snapshots + workspace region bounds add `narwhal_ui_popup_paint_abi`,
`narwhal_ui_popup_paint_snapshot`, `narwhal_ui_popup_rect_intersect`, `narwhal_ui_popup_region_rect`,
`narwhal_ui_workspace_bounds` (popup-paint ABI1, `#829`).
Revisioned sweep orientation marker draw/hit snapshots add `narwhal_ui_sweep_marker_abi`,
`narwhal_ui_sweep_marker_create`, `narwhal_ui_sweep_marker_destroy`, `narwhal_ui_sweep_marker_snapshot`,
`narwhal_ui_sweep_marker_hit` (sweep-marker ABI1, `#828`).
Gumball widget handle geometry, solid shading and picking add `narwhal_ui_gumball_widget_abi`,
`narwhal_ui_gumball_build`, `narwhal_ui_gumball_pick`, `narwhal_ui_gumball_shade`
(gumball-widget ABI1, A4 #1; the Python twin in `gumball.py` is retired).
Right-dock band/tab boxes, Display panel boxes and their hit tests add `narwhal_ui_right_dock_abi`,
`narwhal_ui_right_dock_layout`, `narwhal_ui_right_dock_hit`, `narwhal_ui_display_panel_layout`
(right-dock ABI1, A4 #2; the Python twin in `rightpanel.py` is retired).
Print dialog layout, open-list placement, hit test, notes box, page sheet and preview
polylines add `narwhal_ui_print_dialog_abi`, `narwhal_ui_print_dialog_call` (print-dialog
ABI1, A4 #3; the Python twin in `printdialog.py` is retired).
AI settings popup layout, open-list placement, hit test, list keys, Tab order, field scroll
offset and ensure-visible scroll add `narwhal_ui_ai_settings_popup_abi`,
`narwhal_ui_ai_settings_popup_call` (AI-settings-popup ABI1, A4 #4; the Python twin in
`ai_settings_popup.py` is retired).
The Gumball subobject drag's prospective BRep wireframe adds `narwhal_ui_brep_preview_abi`,
`narwhal_ui_brep_preview_wireframe` (BRep preview ABI1, `#827`; the Python twin
`ui._brep_preview_wireframe` is retired).
Viewport hover highlight choice precedence, validity masks and geometry assembly add
`narwhal_ui_hover_highlight_abi`, `narwhal_ui_hover_highlight_snapshot` (hover-highlight ABI1, `#826`).
Command preview-pass ordered stroke geometry + layer-colour decision add
`narwhal_ui_preview_pass_abi`, `narwhal_ui_preview_pass_color`,
`narwhal_ui_preview_pass_build` (preview-pass ABI1, `#824`).
`narwhal_ui_library_panel_call` (library-panel ABI1), selection drag gesture, trim drag, and click-select policy add
`narwhal_ui_selection_gesture_abi`, `narwhal_ui_selection_drag_eval_v1`,
`narwhal_ui_trim_drag_plan_v1`, `narwhal_ui_click_policy_v1`,
`narwhal_ui_group_candidates_v1`, `narwhal_ui_trim_excluded_v1` (selection-gesture ABI1,
`#385`), and Layers panel layout/scroll/filter/interaction add
`narwhal_ui_layers_panel_abi`, `narwhal_ui_layers_panel_layout`, `narwhal_ui_layers_panel_hit`,
`narwhal_ui_layers_panel_filter`, `narwhal_ui_layers_panel_interact` (layers-panel ABI1, `#374`), and left-press claim order, shell-chrome pointer events and pending-menu release add
`narwhal_ui_pointer_abi` and its plan export (pointer ABI1, `#365`): the complete export list, including the 17 painter draw-list exports, is `UI_CORE_EXPORTS`, including nine AI panel ABI1 exports for review events, transcript focus/scroll, chrome and anchored layout.
Four data facades now transport Rust-owned authored DATA and menu expansion with
minimal ctypes glue. Independently frozen typed pre-conversion fixtures preserve
macro/icon variants, ordering, casefold behavior and six registry cases. Missing
or old libraries fail closed; no Python content/formula fallback exists. Startup
probes require content ABI and actual bounded typed projection.

This is not per-frame numeric shell transport. Numeric shell changes and unrelated
source tooling are not active. Interleaved NVIDIA frame-time ranges overlapped
(original mean 8.802 ms, candidate 8.956 ms); no startup speedup or broad performance
parity is claimed. Safety admission remains required. Linux host and portable
qualification are separate; no new actual Windows/MSVC qualification is
implied by source/package contract checks.
