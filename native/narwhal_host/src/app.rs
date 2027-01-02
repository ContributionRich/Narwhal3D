// SPDX-License-Identifier: GPL-3.0-or-later
//! The host's interaction state, shared by the window and the headless/scripted path:
//! keys and clicks in, document edits and a UI draw state out. No windowing here.

#[cfg(test)]
use crate::cmdline::PROMPT;
use crate::commands::{Effect, Runner, Step};
use crate::document::Geometry;
use crate::edit::{line_curve, History};
use crate::geom;
use crate::mouse::Gesture;
use crate::render::Mode;
use crate::snap::{self, Modes, Snapped};
use crate::tess::P3;
#[allow(unused_imports)]
use crate::ui::{self, Action, Click, HostUi, Marks};
use crate::Scene;
use narwhal_command_core::catalog::Executor;
use narwhal_command_core::engine::Input;
use narwhal_command_core::protocol::StepKind;
use narwhal_host_chrome::{Action as ChromeAction, Input as ChromeInput, PointerButton};
use narwhal_pure_core::pointdisplay as pd;
use narwhal_ui_core::routing::Key;
use std::collections::BTreeSet;

mod ai_panel;
mod annot;
mod apply_crv;
pub(crate) mod auto_cplane;
mod blend_ends;
mod boolean2;
mod cagecmds;
mod clipboard;
mod connect_crv;
mod connect_smash;
mod cplane;
mod ctxmenu;
mod cull_points;
mod curve_boolean;
mod curve_cmds;
mod curves1;
mod curves3;
mod dialogs;
mod dir;
mod docstate;
mod draw_order;
mod edit_text;
mod effects_curves;
mod effects_move_parts;
mod effects_surfaces;
mod effects_sweeps;
mod extend_srf;
mod extract;
mod file_dialogs;
mod file_entry;
mod fit_crv_to_srf;
mod gizmo_input;
mod gradient_view;
mod grips;
mod gumball_face;
#[cfg(all(test, feature = "exact"))]
mod gumball_face_tests;
mod gumball_follow;
mod gumball_menu;
mod gumball_object_frame;
mod hatch_regions;
mod import_styles;
mod input;
mod layouts;
mod object_display_mode;
// SelControlPointRegion (#1935).
mod one_view;
mod pane_controls;
mod paraboloid;
mod planar_bool;
mod sel_cp_region;
mod sel_uv;
// EditPtOn and PtOffSelected (#91).
mod edit_points;
#[cfg(test)]
mod edit_points_tests;
mod soft_transform;
mod sweep_chain;
mod sweep_ends;
#[cfg(test)]
mod text_icon_size_tests;
mod text_mask;
pub use input::{DividerDrag, PointerShape, DIVIDER_GRAB_PX, MIN_VIEW_PX};
mod apply_mesh_uvn;
mod boolean_bg;
#[cfg(all(test, feature = "exact"))]
mod boolean_bg_tests;
mod boss;
mod convert;
mod convert_dots;
#[cfg(all(test, feature = "exact"))]
mod copy_source_tests;
mod crv_along;
mod crv_match;
mod curv_graph;
mod cut_plane;
mod display_cmds;
mod draft_angle;
// EMap / EMapOff (#1820).
mod emap;
// PlaceHole (#1908): `step_cmds`, `place_hole`.
// SphereTangentToThreeSurfaces (#1866): `step_cmds`, `sphere_tangent`.
mod sphere_tangent;
// ThicknessAnalysis / ThicknessAnalysisOff (#1864): `shape_cmds`, `thickness`.
// SplitRefitSurface (#1890), FixedLengthCrvEdit (#1861), Splop (#1880): `step_cmds`.
mod edge_continuity;
#[cfg(all(test, feature = "exact"))]
mod exact_bg_tests;
mod exactcmds;
mod face_edges;
mod fixed_length;
#[cfg(test)]
mod guides_tests;
mod place_hole;
// MeshPatch (#1903), MoveUntrimmedFace (#1872), MoveUntrimmedEdge (#1871): `step_cmds`.
mod mesh_patch;
mod move_untrimmed;
mod show_knots;
mod split_refit;
mod splop;
mod thickness;
// FilletEdge FromTwoPoints (#1704).
mod cliplight;
mod face_colors;
mod face_split_merge;
mod facecmds;
mod fillet_srf_crv;
mod fillet_to_rail;
mod fillet_two_points;
mod fillholes;
// DragCopy (#1860).
mod drag_copy;
mod fin;
mod fit_crv;
mod frame_boxes;
// Fullscreen (#1865).
mod fullscreen;
mod graph_uv;
mod help_options;
#[cfg(all(test, feature = "exact"))]
mod host_bg_tests;
mod insert;
#[cfg(all(test, feature = "exact"))]
mod interaction_kernel_tests;
mod intersect;
mod intersect_self;
mod join_edge;
mod join_meshes;
mod keymap;
#[cfg(test)]
mod keymap_tests;
mod layercmds;
mod layers_edit;
mod library;
mod line_modes;
mod line_through_pt;
mod match_props;
mod measure;
mod merge_srf;
mod mesh_bool;
mod mesh_boundary;
mod mesh_cut;
mod mesh_extrude;
mod mesh_intersect;
mod mesh_repair;
mod mesh_split;
mod meshcmds;
mod moments;
mod move_bg;
mod move_hole;
mod named_view;
mod netsrf;
mod nzcmds;
mod objcmds;
#[cfg(test)]
mod object_text_tests;
mod offset_on_srf;
mod orient_cam;
mod parts;
mod patch;
mod pick_constraint;
mod picture;
mod place_cmds;
mod planar_boolean;
mod popup_keys;
mod previews;
mod print_out;
mod project;
mod rebuild_nonuniform;
mod ref_snap;
mod repeat_info;
mod revert;
mod revolved_hole;
mod round_hole;
mod sel_boundary;
mod sel_chain;
mod selcmds;
mod select_first;
#[cfg(all(test, feature = "exact"))]
mod selection_measure_tests;
mod session_prompt;
mod set_linetype;
mod setcmds;
// SelBlockInstance ... BlockResetScale (#2012-#2017).
mod blockcmds;
// SelVolumeObject (#1739).
mod sel_volume_object;
mod shape_cmds;
mod show_edges;
mod showdir;
mod simplify_crv;
#[cfg(test)]
mod snap_cache_tests;
mod solid_cmds;
mod split_tangents;
mod srf_blend;
mod srf_edges;
mod srf_extrusions;
mod srf_fillet;
mod srf_to_boundary;
mod status_menus;
mod step_cmds;
// Inset, SolidRepair, ReplaceEdge, ModelBasePoint (#1725, #1724, #1714, #1727).
mod selection_filter;
#[cfg(test)]
mod show_z_buffer_tests;
mod solid_edits;
mod step_geom;
mod surface_step;
mod symmetry;
mod tangent;
mod tracecmd;
mod var_handles;
mod var_srf;
pub(crate) mod view_capture;
mod view_session;
mod view_tools;
// WalkAbout (#1889).
mod viewcmds;
mod viewhist;
mod viewport_cmds;
mod walkabout;
mod zoom_edges;
pub use ai_panel::service_ai_capture;
/// `native_master` of an exact shape (its bytes as a recipe).
#[cfg(feature = "exact")]
pub(crate) use effects_surfaces::native_master;
pub use picture::service_capture;
mod ai_settings;
mod history_cplanes;
mod lifecycle;
pub use lifecycle::{startup_jobs, sweep_stages, StartupJob};
mod display_toggles;
#[cfg(test)]
mod gpu_bounded_tests;
mod iges_export;
// SaveAsTemplate and New <template> (#100).
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod load_open_tests;
mod make2d;
mod templates;
// PointCloudContour (#1930).
#[cfg(test)]
mod menu_reach_tests;
mod micro_edges;
#[cfg(test)]
mod open_display_tests;
#[cfg(test)]
mod open_save_tests;
mod pc_contour;
#[cfg(test)]
mod pick_latency;
#[cfg(test)]
mod popup_fit_tests;
mod props;
mod purge_type;
mod push_pull;
mod rail_revolve;
mod rebuild_edges;
mod report;
mod save_bg;
#[cfg(test)]
mod select_visible_tests;
mod shrink_srf;
mod surface_dir_cmds;
// FoldFace, RefitTrim, SolidPtOn (#1726, #1713, #1723).
mod poly_edits;
mod triangulate;
mod units_typed;
mod unsaved;
mod viewmenu;
mod viewnav;
mod viewtabs;
mod welcome;
mod wire_cut;
mod workspaces;
pub use welcome::{welcome_handover, WelcomeChannel, NO_WELCOME_ENV, READY_MARKER, WELCOME_ENTRY};

/// Where copied text goes. The window uses the system clipboard when it can.
pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    fn set(&mut self, text: String);
    /// The clipboard's image as RGBA8 rows, top first (None: no image).
    fn get_image(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        None
    }
    /// Puts an RGBA8 image (rows top first) on the clipboard.
    fn set_image(&mut self, _width: u32, _height: u32, _rgba: Vec<u8>) -> Result<(), String> {
        Err("no system clipboard is available for images".into())
    }
}

/// In-process clipboard (headless runs, tests, or no system clipboard).
#[derive(Default)]
pub struct MemoryClipboard(pub Option<String>);

impl Clipboard for MemoryClipboard {
    fn get(&mut self) -> Option<String> {
        self.0.clone()
    }
    fn set(&mut self, text: String) {
        self.0 = Some(text);
    }
}

/// What the frame needs after an event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub redraw: bool,
    /// Document geometry changed: re-tessellate and re-upload.
    pub geometry: bool,
    /// Display mode or selection changed: re-upload colours.
    pub upload: bool,
}

/// What a running two-corner selection command does with its rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RectSelect {
    Window,
    Crossing,
    Visible,
}

pub struct App {
    pub scene: Scene,
    pub hud: HostUi,
    pub runner: Runner,
    pub history: History,
    pub mode: Mode,
    pub height: u32,
    pub width: u32,
    /// The AI/MCP link, when the launcher handed one over.
    pub automation: Option<crate::automation::Automation>,
    /// Changes when Open replaces the document (revokes an automation session).
    pub generation: u64,
    /// The authority revision the AI link last saw (to notice its edits).
    seen_revision: u64,
    /// Ask with the native file dialog when Open/Save has no typed path (the window
    /// sets it in a `dialogs` build; headless runs keep typed paths).
    pub dialogs: bool,
    /// The file chooser (tests replace it; P-H3).
    pub(crate) file_chooser: FileChooser,
    pub clipboard: Box<dyn Clipboard>,
    /// The Osnap settings (enabled modes, Disable, Project, radius, SnapToLocked).
    pub osnap: narwhal_host_snaps::Settings,
    /// Alt is held (suspends the persistent object snaps).
    pub alt: bool,
    /// Renders the Save preview (the Perspective view) as `(width, height, RGBA rows)`;
    /// the window and headless runs install one. `None`: files are saved without one.
    pub thumbnail: Option<Thumbnailer>,
    cursor: Option<(f64, f64)>,
    /// Where the pointer was when the open popup appeared: until it moves, the row
    /// under it is not highlighted (MEASURED today run9 rmb_hold_edges 03, ctx_edges 05;
    /// Blender activates a menu row only once the pointer moves).
    popup_still: Option<Option<(f64, f64)>>,
    /// A file command waiting to open its system chooser on the next loop turn.
    pub deferred_file: Option<String>,
    deferred_running: bool,
    lock: Option<P3>,
    /// The layer whose new name the next command line is (layer menu Rename).
    renaming: Option<narwhal_host_document::Id>,
    /// (time, row) of the last press on a layer NAME (double-click timing).
    layer_click: (f64, i64),
    /// (time, what) of the last press on a toolbar button or status pane: the second
    /// press of a double-click there is ignored (edge hunt mouse #8).
    pub(crate) chrome_click: (f64, String),
    /// (time, pixel) of the last viewport pick click (double-click on an annotation).
    last_pick: (f64, [f64; 2]),
    /// ExtrudeSrfAlongCrv: the path curve's name and the viewport pixel it was clicked at
    /// (which end of the path the extrusion starts from).
    path_pick: Option<(String, (f64, f64))>,
    /// The selection and document state the Properties Details rows were measured for.
    details_key: Option<(Vec<narwhal_host_document::Id>, usize)>,
    /// What the Properties selection rows were last built for (ids, document revision):
    /// building them asks the exact kernel about every selected solid, far too slow to
    /// repeat on every pointer move (the camera-drag freeze).
    pub(crate) selection_rows_key: Option<(Vec<narwhal_host_document::Id>, u64)>,
    /// SetObjectName / ChangeLayer waiting for their typed answer.
    prop_prompt: Option<&'static str>,
    /// SetObjectDisplayMode's Viewport option while it asks for the mode: All, not Active.
    object_mode_all: bool,
    /// TextMask's options while it asks for them.
    text_mask: text_mask::Ask,
    /// SetObjectName's AppendCounter option (MEASURED default No).
    name_counter: bool,
    /// Hatch's options while it asks them (with `prop_prompt` "Hatch").
    hatch_ask: Option<annot::HatchAsk>,
    /// LayerStateManager / NamedSelections / the recovery offer waiting for typed input.
    doc_prompt: Option<docstate::DocPrompt>,
    /// Exit was allowed (nothing unsaved, or saved/discarded on request).
    exit_approved: bool,
    /// The unsaved-work guard of the document on show (Close / Open / New / Exit).
    doc_guard: unsaved::DocGuard,
    /// The open Properties picker's edits, row by row.
    prop_choices: Vec<props::Choice>,
    /// A running Insert (its prompts and preview).
    inserting: Option<insert::Pending>,
    /// A running Picture (corners being picked).
    picturing: Option<picture::Pending>,
    /// Picture with no file yet: a typed path or Ctrl+V (the clipboard image) answers.
    picture_wait: bool,
    /// What the open modal dialog's answer is for.
    dialog_purpose: Option<dialogs::Purpose>,
    /// A requested view capture (the host renders it: `service_capture`).
    capture: Option<picture::Capture>,
    /// ViewCaptureToFile's options while it asks (`view_capture`).
    capture_draft: picture::Capture,
    /// A running annotation command (Text, Leader, Dim*).
    annotating: Option<annot::Pending>,
    /// The block instance commands (#2012-#2017).
    blockc: blockcmds::State,
    /// Text's Height option, remembered for the session (default 1).
    text_height: f64,
    tooling: Option<measure::Pending>,
    evaluate_options: curves1::EvaluateOptions,
    /// CenterMark options, sticky for the session (#1428).
    center_mark_options: curves1::CenterMarkOptions,
    mesh_extract: curves1::MeshExtractOptions,
    /// SetPt: the options used last (#1431).
    set_pt_options: curves1::SetPtOptions,
    /// The values of the collapse and unweld commands (`curves1::mesh_collapse`).
    mesh_collapse: curves1::mesh_collapse::Options,
    /// OffsetMesh: the options used last.
    offset_mesh: curves1::offset_mesh::Options,
    /// MeshBoolean* DeleteInput, sticky for the session (parity B36).
    mesh_bool_delete: bool,
    /// PlanarDifference / PlanarIntersection DeleteInput, sticky for the session (B36).
    planar_delete_input: bool,
    /// OffsetMultiple: the distance used last.
    offsets_last: Option<f64>,
    crv_tool: Option<curves1::Running>,
    /// Tests: every prompt-line text shown, in order (prompts are not history lines).
    #[cfg(test)]
    pub(crate) prompts_seen: Vec<String>,
    /// Tests: how many object-snap searches ran (`snapped`).
    #[cfg(test)]
    pub(crate) snap_searches: std::cell::Cell<u32>,
    /// Object snap targets kept across pointer moves (rebuilt per changed object).
    pub(crate) snap_cache: std::cell::RefCell<snap::SnapCache>,
    /// `Tangent` of Circle and Arc.
    tangent: Option<tangent::Running>,
    /// Line's host-run curve modes (`line_modes`).
    line_mode: Option<line_modes::Running>,
    crv3: Option<curves3::Running>,
    crv3_sticky: curves3::Sticky,
    cplaning: Option<cplane::Pending>,
    /// OneView (#1755): the mode and its options.
    one_view: one_view::OneView,
    /// PlaneThroughPt / ProjectToCPlane / TweenCurves / BlendCrv (`objcmds`).
    objc: Option<narwhal_command_core::object_cmds::Session>,
    objc_sticky: narwhal_command_core::object_cmds::Sticky,
    /// FilletCorners / RemapCPlane / MakeHole (`shape_cmds`).
    shapec: Option<shape_cmds::Running>,
    shapec_sticky: shape_cmds::Sticky,
    /// MakeHole: the cut solid's layer, for its result (set when the cut starts).
    shapec_layer: Option<narwhal_host_document::Id>,
    /// RoundHole's sticky options.
    roundh_sticky: round_hole::Sticky,
    /// ShowDir's persistent direction display.
    showdir: showdir::ShowDir,
    /// ShowEdges' persistent edge display.
    show_edges: show_edges::ShowEdges,
    /// What the wire styles were last resolved from (`display_toggles`).
    wire_styles_key: Option<(u64, u64, bool, bool, u64, bool)>,
    /// DraftAngleAnalysis' objects and options.
    draft_angle: draft_angle::DraftAngle,
    /// ShowOsnap hid the Osnap panel (#1797).
    osnap_panel_hidden: bool,
    /// NoEcho's state (#1798).
    noecho: display_cmds::NoEcho,
    /// CurvatureGraph's persistent combs (#1443).
    curv_graph: curv_graph::CurvGraph,
    /// ShowKnots' persistent knot markers (#1850).
    show_knots: show_knots::ShowKnots,
    /// AddGuide's construction guides (#91).
    guides: curves1::guides::Guides,
    /// The prompted/measured selection commands (`selcmds`) and their remembered limits.
    selc: Option<selcmds::Running>,
    setc: Option<setcmds::Running>,
    /// The Ortho step in degrees (OrthoAngle; session setting, default 90).
    ortho_angle: f64,
    /// SetActiveViewport / SetMaximizedViewport / SwapView / PerspectiveAngle waiting.
    vpc: Option<viewport_cmds::Running>,
    /// AutoAlignCPlane (#1801): its settings and what it is aligned to.
    auto_cplane: auto_cplane::Auto,
    /// RotateView's sticky Angle in degrees.
    rotate_view_angle: f64,
    /// DragMode (#1528): the plane control-point drags move in, and its prompt waiting.
    drag_plane: view_tools::DragPlane,
    /// WalkAbout (#1889): the walking pane and its step.
    walk: Option<walkabout::Walk>,
    dragmode_wait: bool,
    /// Fullscreen (#1865): the chrome put away while the viewports fill the screen.
    fullscreen: Option<fullscreen::Full>,
    /// Fullscreen (#1865): the window should go fullscreen (`true`) or back; the
    /// windowing loop takes it.
    pub window_fullscreen: Option<bool>,
    /// A command waiting for a typed value (ExtrudeMesh's distance): its line so far.
    line_ask: Option<String>,
    /// ExtrudeMesh (B38.22): the line that started a face/edge pick, and the parts picked.
    extrude_mesh_base: String,
    extrude_mesh_parts: Option<mesh_extrude::Parts>,
    /// Turntable / Shade (#1578, #1579) running, and Turntable's sticky Speed.
    view_session: Option<view_session::ViewSession>,
    turntable_speed: f64,
    /// Repeat (#1611): the command it restarts, and its "Command to repeat:" prompt.
    repeat: Option<repeat_info::Repeating>,
    repeat_ask: bool,
    /// SystemInfo (#1612): the graphics adapter the window draws with (set by main).
    pub gpu_adapter: Option<String>,
    zoomdyn: Option<viewcmds::ZoomDyn>,
    layc: Option<layercmds::Running>,
    cagec: Option<cagecmds::Running>,
    /// The current step prompt of a host session (`*_ask`), shown in the prompt bar
    /// with its options clickable while that session runs (silent-Enter fix).
    ask_prompt: Option<String>,
    selc_sticky: Vec<(u32, narwhal_command_core::selection::Threshold)>,
    /// Setting, attribute and layer commands (`nzcmds`).
    nzc: Option<nzcmds::Running>,
    /// The session's IGES export options (`iges_export`).
    iges: narwhal_host_document::IgesOptions,
    /// ExtractSrf / Contour / MergeEdge (`exactcmds`).
    exc: Option<exactcmds::Running>,
    /// RebuildEdges' Tolerance, kept for the session.
    rebuild_tolerance: f64,
    /// `Select`'s open "Select objects:" prompt (`nzcmds`).
    selecting: bool,
    /// TracePicture (`tracecmd`) and its remembered options.
    tracing: Option<tracecmd::Running>,
    trace_sticky: tracecmd::Sticky,
    /// The AutoSave settings (None: this run never autosaves, e.g. tests).
    pub autosave_settings: Option<narwhal_host_document::autosave::AutosaveSettings>,
    /// The preferences file a real session keeps its settings in (None: tests,
    /// headless runs) and the preferences last loaded or saved there.
    prefs_path: Option<std::path::PathBuf>,
    /// The user's keyboard shortcuts (`None`: the built-in ones).
    keymap: Option<narwhal_ui_core::user_keymap::KeymapDocument>,
    prefs_seen: Option<crate::prefs::Prefs>,
    /// Writes the changed preferences [`Self::sync`] notices, off the UI thread.
    prefs_writer: crate::prefs::Writer,
    /// A failed preferences write was already reported this session: the command line
    /// says so once, not on every later event (the write is still retried).
    prefs_write_warned: bool,
    /// The AI Assistant: its settings, its conversation (started on first Send) and
    /// the transport (None: the native HTTP transport; tests give a fake).
    pub ai_config: crate::ai::AiConfig,
    assistant: Option<crate::ai::Assistant>,
    pub ai_transport: Option<std::sync::Arc<dyn crate::ai::Transport>>,
    /// A model discovery in flight (P-G3) and a replacement discovery (tests).
    ai_discovery: Option<ai_settings::Discovery>,
    /// Build mode is approving a card (no nested automatic approval).
    ai_auto_approving: bool,
    pub ai_discover: Option<ai_settings::DiscoverFn>,
    /// Opens a URL in the browser (the Bug Report's issue page); None: never opened.
    pub url_opener: Option<fn(&str) -> bool>,
    /// The last prefilled GitHub issue page a report offered.
    pub last_issue_url: Option<String>,
    /// The Library tile pressed and not yet released (drag-to-place).
    library_drag: Option<String>,
    /// Library inserts read and placed on a worker (the drop never measures on the UI
    /// thread); committed in order by `library_jobs_poll`.
    library_jobs: std::collections::VecDeque<library::LibraryJob>,
    /// Heavy exact effects (Booleans, FilletEdge/ChamferEdge, Shell, OffsetSrf, Cap,
    /// ExtrudeSrf/ExtrudeCrv/Extrude, Gumball extrude) run on a worker thread (the live
    /// window sets it; tests and headless runs compute them synchronously).
    pub background_exact: bool,
    /// The exact effect computing on its worker ([`App::exact_jobs_poll`] commits it).
    exact_job: Option<boolean_bg::ExactJob>,
    /// [`App::shutdown`] ran: no job is started or committed any more (#233).
    closed: bool,
    /// How long shutdown waits for a cancelled worker before leaving it (#233).
    pub shutdown_wait: std::time::Duration,
    /// Turned Gumball frames' boxes of exact solids, measured on a worker in a live
    /// session (`frame_boxes`).
    frame_boxes: std::cell::RefCell<frame_boxes::FrameBoxes>,
    library_ui: library::LibUi,
    /// Library thumbnails registered with the painter: thumbnail path -> image id.
    library_thumbs: std::collections::BTreeMap<String, u32>,
    /// The catalog has been read since startup (a Library panel restored as the open
    /// panel loads its tiles on the first tick, not only on a tab click).
    library_loaded: bool,
    /// D13: `.narwhal` Save runs on a worker thread (the real app; tests and headless
    /// runs save synchronously, as today's app without `save_queue.install`).
    pub background_saves: bool,
    /// The running background Save.
    save_job: Option<save_bg::SaveJob>,
    /// The running autosave: the document generation and path it follows.
    /// The startup jobs not yet run (#1136), in order.
    startup: std::collections::VecDeque<StartupJob>,
    /// The load in flight (Open or accepted recovery) and what it becomes when ready.
    loading: Option<(crate::load_open::Pending, lifecycle::LoadKind)>,
    /// An Open whose staged file is being read and its exact solids rebuilt on a worker
    /// thread (OCCT sewing of a big file takes minutes; the window keeps drawing).
    hydrating: Option<lifecycle::Hydrating>,
    /// Open polls from the event loop instead of waiting (the live window sets it).
    pub async_open: bool,
    autosave: Option<(
        u64,
        Option<std::path::PathBuf>,
        narwhal_host_document::autosave::Autosave,
    )>,
    /// A left press in an idle viewport, waiting for its release (pick or rectangle).
    press: Option<([f64; 2], narwhal_host_select::Mods)>,
    /// Objects hidden by the last Isolate (Unisolate shows them again).
    isolated: Vec<[u8; 16]>,
    /// Objects locked by IsolateLock (UnisolateLock unlocks them again).
    isolate_locked: Vec<[u8; 16]>,
    /// Per-view camera history for UndoView / RedoView (not a document Undo).
    view_hist: viewhist::ViewHistory,
    /// Objects whose control points are on (PointsOn), by id.
    pub points_on: Vec<[u8; 16]>,
    /// SolidPtOn: the solids in `points_on` whose grips are their vertices, and their
    /// grips cached by the source's fingerprint (`poly_edits`).
    solid_points: Vec<[u8; 16]>,
    /// EditPtOn: the curves in `points_on` whose points are their edit points.
    edit_points: Vec<[u8; 16]>,
    solid_grip_cache: std::sync::Mutex<Vec<([u8; 16], u64, poly_edits::SolidGrips)>>,
    /// FoldFace: the last angle (degrees).
    fold_angle: f64,
    /// Selected sub-objects (Ctrl+Shift picks): object index, kind, part index.
    /// Picked sub-objects: (the object's stable id as a u128, kind, OCCT index). Ids,
    /// not positions, so a pick survives edits that re-list objects and display
    /// rebuilds (the OCCT numbering does not depend on the tessellation).
    pub sel_parts: Vec<(u128, narwhal_host_select::PartKind, u32)>,
    /// NEW (not in the Blender app): which sub-object kinds Ctrl+Shift may pick, as
    /// [vertex, edge, face] (`SubObjectFilter`). All on by default.
    pub part_kinds: [bool; 3],
    /// SelectionFilter (#1741): the object types picks may select (`None`: all).
    pub(crate) sel_type_filter: Option<u16>,
    /// Selected control points: object id and control-point index.
    pub sel_points: Vec<([u8; 16], usize)>,
    /// Exact edge curves picked during a curve command, by synthetic name
    /// (`{owner}#edge{k}`): a surface/solid edge clicked as a curve (Extend
    /// boundary/target, ExtrudeCrv profile, Loft/EdgeSrf sections) resolves here
    /// without adding a document object or an Undo record. Cleared when a new
    /// command starts (`run_name`).
    pub picked_edge_curves: std::collections::HashMap<String, crate::document::NurbsCurve>,
    /// HidePt: hidden control points (object id, point index, the object's point count
    /// when hidden). A changed point count voids an entry (`grips::point_hidden`).
    pub hidden_points: Vec<([u8; 16], usize, usize)>,
    /// CullControlPolygon (#1538): the points on the far side of surfaces are hidden.
    cull: cull_points::Cull,
    /// SoftTransform (#1874): moved points take their neighbours along.
    soft: soft_transform::Soft,
    /// PointsOff on an automatic-grip selection: (that selection, suppressed ids).
    auto_points_off: (Vec<u32>, Vec<[u8; 16]>),
    /// A running direct grip drag (`grips`).
    grip_drag: Option<grips::GripDrag>,
    /// A clipping plane's depth point being dragged.
    clip_depth_drag: Option<cliplight::ClipDepthDrag>,
    /// A Gumball relocation armed by a double-click (`gumball_follow`).
    gum_follow: Option<gumball_follow::GumFollow>,
    /// The last plain click on a Gumball handle (double-click detection).
    gum_last_click: Option<(std::time::Instant, (u32, i32))>,
    /// A running SelWindow / SelCrossing / SelVisible: its first corner once given.
    sel_rect_cmd: Option<(RectSelect, Option<P3>)>,
    /// The pixel of the clicked first corner of a SelWindow / SelCrossing / SelVisible
    /// rectangle: the rubber band is drawn from it, and a release away from it is the
    /// opposite corner (reference help: drag a selection rectangle).
    sel_rect_anchor: Option<[f64; 2]>,
    /// The objects the last command created (SelLast), by name.
    last_created: Vec<String>,
    /// The object ids present when `note_created` last looked (SelLast: whatever
    /// appears after a fresh Undo step -- Paste, Import, host-module commands).
    created_seen: std::collections::HashSet<[u8; 16]>,
    /// After a Gumball drag in a live session: the moved selection (ids), the document
    /// revision the drag left and the box centre the drag's transform carried. While a
    /// moved solid's display facts are still on the worker, the Gumball stays there
    /// instead of vanishing or hopping to a partial box (OURS: Rotate/Scale carry no
    /// display facts across the move).
    gum_carry: Option<(Vec<[u8; 16]>, u64, P3)>,
    /// The selection before the current one (SelPrev) and the current one.
    prev_selection: Vec<String>,
    seen_selection: Vec<String>,
    /// Shift is held (Gumball: Scale3D, 45 degree rotate steps).
    pub shift: bool,
    /// A typed distance / `<angle` lock at the current point prompt (`pick_constraint`).
    pick_lock: Option<pick_constraint::PickLock>,
    /// A one-shot reference snap typed at the current point prompt (`ref_snap`).
    ref_snap: Option<ref_snap::RefState>,
    /// FilletEdge FromTwoPoints: the points picked so far (`fillet_two_points`).
    fillet_two: Option<Vec<P3>>,
    /// The prompt a typed persistent one-shot (`End`, ...) was armed at.
    one_shot_key: Option<(String, usize)>,
    /// A running Gumball drag.
    gum: Option<GumDrag>,
    /// What the last look at the picked face said ([`App::gumball_face_available`]).
    gum_face: std::cell::RefCell<gumball_face::Known>,
    /// A viewport divider being dragged: (vertical line?, its current fraction).
    divider: Option<input::DividerDrag>,
    /// The floating dock panel being moved: the grab point's offset from its corner.
    float_drag: Option<(f64, f64)>,
    /// The floating dock panel being resized: the grab point's offset from its
    /// bottom-right corner.
    float_resize: Option<(f64, f64)>,
    /// A docked-panel width drag: the pointer's offset from the panel's left edge.
    dock_resize: Option<f64>,
    /// A press on a viewport's axis gizmo: a click snaps, a drag orbits that pane.
    gizmo_grab: Option<crate::view_gizmo::Grab>,
    /// Answers the file choosers instead of the desktop's (tests). None: the desktop's.
    pub chooser: Option<file_dialogs::Chooser>,
    /// A system file chooser ran: the window should take the keyboard focus back.
    pub refocus: bool,
    /// A command waiting for its objects (today's first `objects_multi` step): the
    /// command line to run on the selection, and the prompt.
    pick_for: Option<(String, &'static str)>,
    pick_resumed: bool,
    /// Names typed at the running command's object-set step (Python `_pending_multi`'s
    /// typed entries), checked when Enter ends the set.
    typed_set: Vec<String>,
    /// Objects clicked into the running command's object set, in pick order (the selection
    /// itself is kept sorted): Join's Undo option takes the last one back.
    set_picks: Vec<u32>,
    /// Where each object in `set_picks` was clicked (screen): Divide measures from the
    /// end nearer the click (reference help: "Click the curve to start measuring from
    /// the other end").
    set_pick_xy: Vec<(u32, [f64; 2])>,
    /// The raised height point of the Box just made (its pick echo).
    box_top: Option<P3>,
    /// The recent-files store (`<data dir>/recent.json`, shared with today's app and
    /// the welcome window). None: no recent list (tests that do not opt in).
    pub recent_store: Option<std::path::PathBuf>,
    /// The Print dialog's last printed settings (it reopens on them).
    print_settings: Option<narwhal_host_chrome::panels::print_dialog::PrintSettings>,
    /// The Print settings the preferences file keeps (`print_settings`): restored by
    /// the session's first Print, rewritten by every close of the dialog.
    print_saved: Option<serde_json::Map<String, serde_json::Value>>,
    /// The file the next Print writes, without asking (tests and automation; Python
    /// `print_dialog_print(path)`).
    pub(crate) print_target: Option<std::path::PathBuf>,
    /// A clicked Gumball handle waiting for its typed value.
    gum_typed: Option<(
        narwhal_host_gumball::Mode,
        usize,
        narwhal_host_gumball::Frame,
    )>,
    /// The last released Gumball drag's amount (tests).
    #[cfg(test)]
    gum_last: f64,
    /// When Alt went down during a Gumball drag (ms since the drag began).
    gum_alt: Option<std::time::Instant>,
    /// The open "Choose object" menu's candidates and the gesture's modifiers.
    choosing: Option<(
        Vec<narwhal_host_select::Candidate>,
        narwhal_host_select::Mods,
    )>,
    /// The pane whose title menu is open (it uses the choose popup).
    view_menu: Option<usize>,
    /// The title menu shows a submenu ("Pan, Zoom, and Rotate" or "Set View").
    view_menu_sub: Option<viewmenu::Sub>,
    /// The open choose popup is the "+" tab's Add Viewport menu.
    tab_add_menu: bool,
    /// The last left press on a viewport title: when, and which pane (double-click).
    last_title: Option<(std::time::Instant, usize)>,
    /// The unbuilt navigation action already reported in this drag (`viewnav`).
    nav_refused: Option<crate::camera::Nav>,
    /// The open context or middle-button menu's row actions (it uses the choose popup).
    popup_actions: Option<Vec<ctxmenu::Action>>,
    /// The open popup's keyboard-highlighted row, with that popup's anchor.
    popup_row: Option<(usize, [f64; 2])>,
    /// The Gumball menu's settings (relocation, alignment, dragging).
    gum_menu: gumball_menu::State,
}

/// A running Gumball drag.
#[derive(Clone, Debug)]
struct GumDrag {
    drag: narwhal_host_gumball::Drag,
    view: usize,
    kind: u32,
    axis: usize,
    /// The pressed handle's `axis` (its key is `(kind, handle_axis)`): drawn highlighted.
    handle_axis: i32,
    widget: crate::gumball::Widget,
    press: [f64; 2],
    moved: bool,
    total: [f64; 16],
    /// Alt-copy: the drag leaves the originals and transforms copies.
    copy: bool,
    /// DragCopy (#1860): the drag's transform each time the command ran during it; a
    /// copy is left at each when the drag ends.
    stamps: Vec<[f64; 16]>,
    /// Extrude handles: the world extrusion vector so far.
    extrude: Option<P3>,
    /// Extrude handles with a face picked: that face.
    face: Option<gumball_face::FaceDrag>,
    /// The pressed handle's label ("Move x"): today's Undo step is "Gumball <label>".
    label: String,
}

/// A picked WORLD point as today's app echoes it (`coords.format_world`: "w" then the
/// shortest round-trip floats, "w1.5,-2.0,0.0").
pub(crate) fn world_pick_text(p: [f64; 3]) -> String {
    format!("w{:?},{:?},{:?}", p[0], p[1], p[2])
}

/// MEASURED (today's layer_commands): "Created layer 'Layer 01' (index 1)".
fn created_layer_message(
    doc: &narwhal_host_document::Document,
    n: narwhal_host_document::Id,
) -> String {
    let name = doc.layer(n).map(|l| l.name.clone()).unwrap_or_default();
    let index = doc.layers().iter().position(|l| l.id == n).unwrap_or(0);
    format!(
        "Created layer {} (index {index})",
        narwhal_command_core::text::repr(&name)
    )
}

/// Revolve's profile turned by the start angle about the revolve axis (exact).
fn revolve_start_profile(
    doc: &crate::document::Document,
    name: &str,
    start_deg: f64,
    origin: [f64; 3],
    axis: [f64; 3],
) -> Result<serde_json::Value, String> {
    let o = doc
        .objects
        .iter()
        .find(|o| o.id_string() == name)
        .ok_or_else(|| format!("{name}: no longer in the document"))?;
    let Geometry::Curve(c) = &o.geometry else {
        return Err(format!("{name}: not a curve"));
    };
    let mut g = Geometry::Curve(c.clone());
    let m = narwhal_host_gumball::rotation(start_deg.to_radians(), axis, origin);
    geom::transform(&mut g, &m)?;
    let Geometry::Curve(c) = g else {
        return Err(format!("{name}: not a curve"));
    };
    Ok(curve_profile(&c))
}

/// The named curve as a geometry_core recipe profile (`{"ctype": "nurbs", ...}`):
/// its exact NURBS form (openNURBS knots, Euclidean poles, weights).
fn profile_of(doc: &crate::document::Document, name: &str) -> Result<serde_json::Value, String> {
    let o = doc
        .objects
        .iter()
        .find(|o| o.id_string() == name)
        .ok_or_else(|| format!("{name}: no longer in the document"))?;
    let Geometry::Curve(c) = &o.geometry else {
        return Err(format!("{name}: not a curve"));
    };
    Ok(curve_profile(c))
}

/// An extrusion profile: a non-rational degree-1 curve travels as a `polyline` (its poles
/// are exactly its vertices), so each straight segment extrudes to its own PLANE face and
/// a rectangle gives 4 sides + 2 caps, as the reference does (it splits kinky surfaces at
/// creases). A single kinked degree-1 B-spline face would be one creased face. Any other
/// curve is `curve_profile`.
fn extrusion_profile_of(
    doc: &crate::document::Document,
    name: &str,
    picked: &std::collections::HashMap<String, crate::document::NurbsCurve>,
) -> Result<serde_json::Value, String> {
    if let Some(c) = picked.get(name) {
        return Ok(extrusion_profile(c));
    }
    let o = doc
        .objects
        .iter()
        .find(|o| o.id_string() == name)
        .ok_or_else(|| format!("{name}: no longer in the document"))?;
    let Geometry::Curve(c) = &o.geometry else {
        return Err(format!("{name}: not a curve"));
    };
    Ok(extrusion_profile(c))
}

pub(crate) fn extrusion_profile(c: &crate::document::NurbsCurve) -> serde_json::Value {
    let rational = c.cvs.chunks_exact(4).any(|h| (h[3] - 1.0).abs() > 0.0);
    if c.order == 2 && !rational && c.cvs.len() >= 8 {
        let points: Vec<P3> = c.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect();
        return serde_json::json!({"ctype": "polyline", "points": points});
    }
    curve_profile(c)
}

/// A curve's recipe profile BY TYPE (MEASURED `bridge.curve_recipe`): circle, arc and
/// polyline travel as such so OCCT builds analytic results, else the exact NURBS form.
pub(crate) fn curve_profile(c: &crate::document::NurbsCurve) -> serde_json::Value {
    effects_surfaces::typed_profile(c)
}

/// The exact NURBS form of a curve as a recipe profile.
pub(crate) fn nurbs_profile(c: &crate::document::NurbsCurve) -> serde_json::Value {
    let (poles, weights): (Vec<P3>, Vec<f64>) = c
        .cvs
        .chunks_exact(4)
        .map(|h| ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3]))
        .unzip();
    serde_json::json!({"ctype": "nurbs", "degree": c.order - 1, "poles": poles,
        "weights": weights, "knots": c.knots})
}

/// Loft sections oriented consistently (MEASURED bridge.align_loft_sections, the
/// "Automatic" alignment): each curve is reversed when it runs against the one before
/// it (pure_core `should_reverse` on samples of the exact curves). Only orientation
/// changes, exactly. Not done yet: moving a closed curve's seam to the knot nearest the
/// previous seam.
pub(crate) fn align_loft_sections(
    curves: &[crate::document::NurbsCurve],
) -> Vec<crate::document::NurbsCurve> {
    let mut out: Vec<crate::document::NurbsCurve> = Vec::new();
    for c in curves {
        let mut copy = c.clone();
        if let Some(prev) = out.last() {
            let closed = |c: &crate::document::NurbsCurve| {
                let p = crate::tess::sample_curve(c, 0.0);
                p.len() > 2 && {
                    let (a, b) = (p[0], p[p.len() - 1]);
                    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt() <= 1e-9
                }
            };
            let (pc, cc) = (closed(prev), closed(&copy));
            if pc == cc {
                let a = crate::tess::sample_curve(prev, 0.0);
                let b = crate::tess::sample_curve(&copy, 0.0);
                if narwhal_pure_core::surface::should_reverse(&a, &b, pc) {
                    copy = crate::authority::reversed(&copy);
                }
            }
        }
        out.push(copy);
    }
    out
}

/// An exact OCCT solid from a recipe, replayed now: a refusal (or an empty result)
/// changes nothing. Needs the exact build.
/// The exact geometry_core recipe of a solid primitive (MEASURED `bridge.make_*`): the
/// analytic kinds placed by the request's frame; an ellipsoid is a unit `sphere` under
/// diag(a, b, c); `Solid=No` cones are the exact `revolve` of their profile line.
fn primitive_recipe(
    r: &narwhal_command_core::primitives::PrimitiveRequest,
) -> (&'static str, serde_json::Value) {
    use narwhal_command_core::primitives::Shape;
    let s3 = |v: [f64; 3], k: f64| [v[0] * k, v[1] * k, v[2] * k];
    let xf = |kx: f64, ky: f64, kz: f64| {
        geom::from_columns([s3(r.x, kx), s3(r.y, ky), s3(r.z, kz), r.center]).to_vec()
    };
    let at = |u: f64, w: f64| [0, 1, 2].map(|i| r.center[i] + r.x[i] * u + r.z[i] * w);
    let revolve = |r1: f64, r2: f64, h: f64| {
        serde_json::json!({"kind": "revolve",
            "profile": {"ctype": "line", "a": at(r1, 0.0), "b": at(r2, h)},
            "origin": r.center, "axis": r.z, "angle": 360.0})
    };
    match &r.shape {
        Shape::Sphere { radius, surface } => {
            let sphere =
                serde_json::json!({"kind": "sphere", "radius": radius, "xform": xf(1., 1., 1.)});
            // NEW: VM SelLast reports one surface for 4Point, not a solid.
            if *surface {
                (
                    "sphere",
                    serde_json::json!({"kind": "face", "a": sphere, "index": 1}),
                )
            } else {
                ("sphere", sphere)
            }
        }
        Shape::Cone {
            radius,
            height,
            solid: true,
        } => (
            "cone",
            serde_json::json!({"kind": "cone", "radius": radius, "height": height,
                "xform": xf(1., 1., 1.)}),
        ),
        Shape::Cone { radius, height, .. } => ("cone", revolve(*radius, 0.0, *height)),
        // `Solid=No`: the exact revolve of the side line, one cylindrical face, ends open.
        Shape::Cylinder {
            radius,
            height,
            solid: false,
        } => ("cylinder", revolve(*radius, *radius, *height)),
        Shape::Cylinder { radius, height, .. } => (
            "cylinder",
            serde_json::json!({"kind": "cylinder", "radius": radius, "height": height,
                "xform": xf(1., 1., 1.)}),
        ),
        Shape::Torus { major, minor } => (
            "torus",
            serde_json::json!({"kind": "torus", "major": major, "minor": minor,
                "xform": xf(1., 1., 1.)}),
        ),
        Shape::Ellipsoid { a, b, c } => (
            "ellipsoid",
            serde_json::json!({"kind": "sphere", "radius": 1.0, "xform": xf(*a, *b, *c)}),
        ),
        Shape::TruncatedCone {
            radius,
            top,
            height,
            solid: true,
        } => (
            "truncatedcone",
            serde_json::json!({"kind": "truncated_cone", "radius": radius, "top": top,
                "height": height, "xform": xf(1., 1., 1.)}),
        ),
        Shape::TruncatedCone {
            radius,
            top,
            height,
            ..
        } => ("truncatedcone", revolve(*radius, *top, *height)),
        Shape::Tube {
            outer,
            inner,
            height,
        } => (
            "tube",
            serde_json::json!({"kind": "tube", "outer": outer, "inner": inner,
                "height": height, "xform": xf(1., 1., 1.)}),
        ),
        Shape::Polyhedron {
            vertices,
            faces,
            open,
        } => {
            let what = if r.command == narwhal_command_core::engine::CommandId::Pyramid {
                "pyramid"
            } else {
                "truncatedpyramid"
            };
            let faces: Vec<Vec<&Vec<u32>>> = faces.iter().map(|f| vec![f]).collect();
            let mut j = serde_json::json!({"kind": "polyhedron", "vertices": vertices,
                "faces": faces});
            if *open {
                j["open"] = serde_json::Value::Bool(true);
            }
            (what, j)
        }
    }
}

/// A command the host starts by name because it has no catalog row
/// (`catalog::HOST_ONLY`): its id and display name.
fn by_name_command(word: &str) -> Option<(narwhal_command_core::engine::CommandId, &'static str)> {
    let bare = word.trim().trim_start_matches(['_', '-']);
    [
        (
            narwhal_command_core::engine::CommandId::ArcBlend,
            "ArcBlend",
        ),
        (narwhal_command_core::engine::CommandId::Extrude, "Extrude"),
        (
            narwhal_command_core::engine::CommandId::ConvertToSingleSpans,
            "ConvertToSingleSpans",
        ),
        (
            narwhal_command_core::engine::CommandId::MakeNonPeriodic,
            "MakeNonPeriodic",
        ),
        (
            narwhal_command_core::engine::CommandId::MakeUniform,
            "MakeUniform",
        ),
        (
            narwhal_command_core::engine::CommandId::MakePeriodic,
            "MakePeriodic",
        ),
        (
            narwhal_command_core::engine::CommandId::BooleanSplit,
            "BooleanSplit",
        ),
        (
            narwhal_command_core::engine::CommandId::CreateSolid,
            "CreateSolid",
        ),
        (
            narwhal_command_core::engine::CommandId::OrientOnSrf,
            "OrientOnSrf",
        ),
        (narwhal_command_core::engine::CommandId::Pull, "Pull"),
        (
            narwhal_command_core::engine::CommandId::ClosestPt,
            "ClosestPt",
        ),
        (
            narwhal_command_core::engine::CommandId::OffsetNormal,
            "OffsetNormal",
        ),
    ]
    .into_iter()
    .find(|(_, n)| bare.eq_ignore_ascii_case(n))
}

/// A Gumball extrude's exact result (MEASURED ui.py `_extrude_commit` /
/// bridge.gumball_extrude): a curve gives a capped solid when closed and planar (a surface
/// otherwise); a planar surface its ExtrudeSrf solid, or the open sides with Ctrl (open).
/// The originals stay. `names`: the selection, in selection order. The synchronous path
/// and the worker both run this.
fn gumball_built(
    doc: &crate::document::Document,
    names: &[String],
    v: P3,
    open: bool,
) -> Result<boolean_bg::Built, String> {
    let made = names
        .iter()
        .map(|n| {
            let o = doc
                .objects
                .iter()
                .find(|o| &o.id_string() == n)
                .ok_or_else(|| format!("{n}: no longer in the document"))?;
            match &o.geometry {
                Geometry::Curve(c) => exact_solid(
                    "extrusion",
                    serde_json::json!({"kind": "extrusion", "profile": extrusion_profile(c),
                        "dir": v, "both": false, "solid": !open && closed_planar(c)}),
                ),
                Geometry::Solid(_) => effects_surfaces::surface_extrusion(doc, n, v, !open)
                    .and_then(|r| exact_solid("extrusion", r))
                    .and_then(|g| effects_surfaces::closed_if_solid("extrusion", g, !open)),
                _ => Err(format!(
                    "{n}: extruding this kind of object is not implemented in the native host yet"
                )),
            }
        })
        .collect::<Result<Vec<Geometry>, String>>()?;
    Ok(boolean_bg::Built {
        made,
        remove: Vec::new(),
        color: crate::edit::DEFAULT_COLOR,
        extra: None,
        suffix: None,
    })
}

/// FilletEdge / ChamferEdge's exact result (the synchronous path and the worker both
/// run this).
fn bevel_built(
    doc: &crate::document::Document,
    chamfer: bool,
    bevel: &narwhal_command_core::engine::BevelEffect,
) -> Result<boolean_bg::Built, String> {
    let kind = if chamfer { "chamfer" } else { "fillet" };
    let owner = doc
        .objects
        .iter()
        .find(|o| o.id_string() == bevel.owner_name)
        .ok_or("the solid is no longer in the document")?;
    let Geometry::Solid(crate::exact::Source::Recipe(j)) = &owner.geometry else {
        return Err(format!(
            "{kind}: only exact solids with a recipe can be bevelled in the native \
             host yet"
        ));
    };
    let a: serde_json::Value = serde_json::from_str(j).map_err(|e| e.to_string())?;
    let edges: Vec<u64> = bevel.edges.iter().map(|e| e.0).collect();
    // One constant radius on every edge is the plain recipe (`size`). Anything
    // else is a fillet law per edge, which geometry_core replays only with each
    // edge's target signature and end points (bridge.py _build_bevel_recipe).
    // OURS: r0 is the radius at the edge's start vertex (OCCT's first vertex).
    let size = bevel.edges.first().map_or(bevel.default_size, |e| e.1);
    let constant = bevel.edges.iter().all(|e| e.1 == size && e.2 == size);
    let recipe = if constant {
        serde_json::json!({"kind": kind, "a": a, "size": size,
            "edges": edges, "trim_and_join": bevel.trim_and_join})
    } else {
        // A fillet law per edge, or one chamfer distance per edge (geometry_core
        // refuses a chamfer distance that changes along an edge, by name).
        let q = serde_json::json!({"a": a, "edges": edges}).to_string();
        let t = crate::exact::bevel_edge_targets(&q).map_err(|e| format!("{kind}: {e}"))?;
        let radii: Vec<[f64; 2]> = bevel.edges.iter().map(|e| [e.1, e.2]).collect();
        serde_json::json!({"kind": kind, "a": a, "size": bevel.default_size,
            "edges": edges, "edge_targets": t["edge_targets"],
            "edge_radii": radii, "edge_endpoints": t["edge_endpoints"],
            "trim_and_join": bevel.trim_and_join})
    };
    let made = exact_solid(kind, recipe)?;
    let remove = if bevel.replace_input {
        vec![bevel.owner_name.clone()]
    } else {
        Vec::new()
    };
    Ok(boolean_bg::Built {
        made: vec![made],
        remove,
        color: owner.color,
        extra: None,
        suffix: None,
    })
}

/// ExtrudeCrv's exact result (the synchronous path and the worker both run this).
fn extrude_crv_built(
    doc: &crate::document::Document,
    r: &narwhal_command_core::extrude::ExtrudeRequest,
    picked: &std::collections::HashMap<String, crate::document::NurbsCurve>,
    split: &std::collections::HashMap<String, serde_json::Value>,
) -> Result<boolean_bg::Built, String> {
    use narwhal_command_core::extrude as ex;
    let both = r.flags & ex::EXTRUDE_BOTH_SIDES != 0;
    let solid = r.flags & ex::EXTRUDE_SOLID != 0;
    let dir = r.direction.map(|v| v * r.distance);
    // ToBoundary (#51): the last name is the boundary, which ends every extrusion.
    let (curves, boundary) = match r.names.split_last() {
        Some((to, curves)) if r.to_boundary() => {
            let to = effects_surfaces::exact_source("ExtrudeCrv", doc, to)?;
            (curves, Some(to))
        }
        _ => (&r.names[..], None),
    };
    let made: Vec<Geometry> = curves
        .iter()
        .map(|n| {
            if let Some(to) = boundary {
                let c = effects_surfaces::curve_named(doc, n, picked)?;
                let picked_way = r.flags & ex::EXTRUDE_DIRECTION != 0;
                return srf_to_boundary::extruded_curve(
                    "ExtrudeCrv",
                    c,
                    to,
                    r.direction,
                    picked_way,
                    solid,
                )
                .map_err(|e| format!("ExtrudeCrv: {e}"));
            }
            let profile = extrusion_profile_of(doc, n, picked)?;
            exact_solid(
                "extrusion",
                serde_json::json!({"kind": "extrusion",
                    "profile": split.get(n).cloned().unwrap_or(profile),
                    "dir": dir, "both": both, "solid": solid}),
            )
        })
        .collect::<Result<_, String>>()?;
    let remove = if r.flags & ex::EXTRUDE_DELETE_INPUT != 0 {
        // Synthetic picked-edge names are not document objects: never ask
        // the history to remove them. The boundary always stays.
        curves
            .iter()
            .filter(|n| doc.objects.iter().any(|o| &o.id_string() == *n))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    Ok(boolean_bg::Built {
        made,
        remove,
        color: crate::edit::DEFAULT_COLOR,
        extra: None,
        suffix: None,
    })
}

fn exact_solid(what: &str, recipe: serde_json::Value) -> Result<Geometry, String> {
    if !cfg!(feature = "exact") {
        return Err(format!(
            "{what}: needs the exact (OCCT) build of the native host"
        ));
    }
    let s = crate::exact::Source::Recipe(recipe.to_string());
    let d = crate::exact::tessellate(what, &s, 1.0)?;
    if d.faces.is_empty() {
        return Err(format!("{what}: the result is empty"));
    }
    Ok(Geometry::Solid(s))
}

/// A closed curve whose control points are coplanar (the exact curve lies in its
/// control hull, so it is planar).
fn closed_planar(c: &crate::document::NurbsCurve) -> bool {
    let p: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let (Some(a), Some(b)) = (p.first(), p.last()) else {
        return false;
    };
    let sub = |x: P3, y: P3| [x[0] - y[0], x[1] - y[1], x[2] - y[2]];
    let len = |x: P3| (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
    if len(sub(*a, *b)) > 1e-9 {
        return false;
    }
    let size = p.iter().map(|q| len(sub(*q, *a))).fold(0.0, f64::max);
    let mut normal = None;
    for i in 1..p.len() {
        for j in i + 1..p.len() {
            let (u, w) = (sub(p[i], *a), sub(p[j], *a));
            let n = [
                u[1] * w[2] - u[2] * w[1],
                u[2] * w[0] - u[0] * w[2],
                u[0] * w[1] - u[1] * w[0],
            ];
            if len(n) > 1e-9 * size * size {
                normal = Some(n.map(|v| v / len(n)));
                break;
            }
        }
        if normal.is_some() {
            break;
        }
    }
    let Some(n) = normal else { return false };
    p.iter()
        .all(|q| (0..3).map(|i| sub(*q, *a)[i] * n[i]).sum::<f64>().abs() <= 1e-9 * size.max(1.0))
}

/// See [`App::thumbnail`].
pub type Thumbnailer = Box<dyn FnMut(&Scene, Mode) -> Result<(u32, u32, Vec<u8>), String>>;

/// The typed line with the `_` English-name markers dropped from its command word,
/// keeping a leading `'` (nested) and `-` (scripted): `_-Make2D` and `-_Make2D` are
/// `-Make2D`, `'_Zoom` is `'Zoom`. The rest of the line is unchanged.
fn normalize_command_prefix(line: &str) -> String {
    let body = line.trim_start();
    let word_len = body.find(char::is_whitespace).unwrap_or(body.len());
    let (word, rest) = body.split_at(word_len);
    let quote = word.starts_with('\'');
    let word = word.trim_start_matches('\'');
    let marks = word.len() - word.trim_start_matches(['_', '-']).len();
    let (prefix, name) = word.split_at(marks);
    if !prefix.contains('_') || name.is_empty() {
        return line.to_string();
    }
    let dash = if prefix.contains('-') { "-" } else { "" };
    let quote = if quote { "'" } else { "" };
    format!("{quote}{dash}{name}{rest}")
}

/// Catalog commands the host runs itself (structure, control points, selection,
/// clipboard).
pub const HOST_RUN_COMMANDS: &[&str] = &[
    // ApplyCrv (#1555): `step_cmds`, `apply_crv`.
    "ApplyCrv",
    // FitCurveToSurface (#1887): `step_cmds`, `fit_crv_to_srf`.
    "FitCurveToSurface",
    // Draw order (#1660-#1664): `draw_order`.
    "BringToFront",
    "SendToBack",
    "BringForward",
    "SendBackward",
    "ClearDrawOrder",
    // SetObjectDisplayMode (#1757): `object_display_mode`.
    "SetObjectDisplayMode",
    // Selection commands (#1686-#1693).
    "SelLeader",
    "SelDimLinear",
    "SelDimAngular",
    "SelDimRadial",
    // SelDimOrdinate, SelDimCentermark (#1936, #1937): `selcmds`.
    "SelDimOrdinate",
    "SelDimCentermark",
    "SelSelfIntersectingCrv",
    // SelCircle, SelArc, SelNonPlanarCrv (#1834, #1835, #1851): `selcmds`.
    "SelCircle",
    "SelArc",
    "SelNonPlanarCrv",
    // SelEllipse, SelPeriodic, SelRational, SelSingleSpan, SelDegree (#1836, #1852,
    // #1853, #1854, #1837): `selcmds`.
    "SelEllipse",
    "SelPeriodic",
    "SelRational",
    "SelSingleSpan",
    "SelDegree",
    "SelLinetype",
    // SelAnnotationStyle (#1776): `selcmds`.
    "SelAnnotationStyle",
    // LinetypeDisplay, PrintDisplay (#1787, #1788): `display_toggles`.
    "LinetypeDisplay",
    "PrintDisplay",
    "SelNakedMeshEdgePt",
    "SelMeshEdges",
    "SelEdgeLoop",
    "SelConnectedMeshFaces",
    // SelMeshFacesBy* (#1920-#1922): `mesh_extract_cmds`, `sel_mesh`.
    "SelMeshFacesByArea",
    "SelMeshFacesByAspectRatio",
    "SelMeshFacesByDraftAngle",
    "SelMeshFacesByEdgeLength",
    // SelMeshPart, SelControlPointRegion (#1931, #1935).
    "SelMeshPart",
    "SelControlPointRegion",
    // Crv2View, Match, OrientCrvToEdge (#1561-#1563): `step_cmds`, `crv_match`.
    "Crv2View",
    "Match",
    "OrientCrvToEdge",
    // ArraySrf, Bounce, ContinueCurve, MoveCrv (#1523-#1526): `step_cmds`.
    "ArraySrf",
    "Bounce",
    "ContinueCurve",
    "ContinueInterpCrv",
    "MoveCrv",
    "ExtractSrf",
    "Contour",
    // PointCloudContour (#1930): `pc_contour`.
    "PointCloudContour",
    "Section",
    "MergeEdge",
    "JoinEdge",
    // RemoveEdge, MergeAllEdges, ExtractPipedCurve, ConnectSrf (#1701, #1702, #1696, #1694):
    // `srf_edges`.
    "RemoveEdge",
    // UnjoinEdge (#1722): `srf_edges`.
    "UnjoinEdge",
    "MergeAllEdges",
    "ExtractPipedCurve",
    "ConnectSrf",
    // PushPull (#1721): `push_pull`.
    "PushPull",
    // RebuildEdges (#1557): `rebuild_edges`.
    "RebuildEdges",
    "EdgeContinuity",
    // RemoveAllNakedMicroEdges (#1913): `micro_edges`.
    "RemoveAllNakedMicroEdges",
    "DupFaceBorder",
    "UntrimAll",
    "UntrimHoles",
    "MergeAllCoplanarFaces",
    "Untrim",
    "UntrimBorder",
    // RebuildUV, FitSrf, SetSurfaceTangent (#1712, #1711, #1715): `surface_dir_cmds`.
    "RebuildUV",
    "FitSrf",
    "SetSurfaceTangent",
    // Heightfield (#1719): `surface_dir_cmds`.
    "Heightfield",
    "Silhouette",
    // Inset, SolidRepair, ReplaceEdge, ModelBasePoint (#1725, #1724, #1714, #1727):
    // `solid_edits`.
    "Inset",
    "SolidRepair",
    "ReplaceEdge",
    "ModelBasePoint",
    "Make2D",
    // MergeCoplanarFace, SplitFace, CutVolume (#1503-#1505): `face_split_merge`.
    "MergeCoplanarFace",
    "SplitFace",
    "CutVolume",
    // SelVolumeObject (#1739): `sel_volume_object`.
    "SelVolumeObject",
    "Connect",
    "GCon",
    "DeleteFaces",
    // The preselected-faces route (`parts`), typed exactly: never completed to DeleteFaces.
    "DeleteFace",
    "Smash",
    "UnrollSrf",
    "Options",
    "FilletCorners",
    "RemapCPlane",
    "MakeHole",
    // RevolvedHole (#1640): `step_cmds`, `revolved_hole`.
    "RevolvedHole",
    // PlaceHole (#1908): `step_cmds`, `place_hole`.
    "PlaceHole",
    "RoundHole",
    "Boss",
    "Fin",
    "ApplyMeshUVN",
    "IntersectSelf",
    "MatchProperties",
    // MatchAnnotation (#1862): `shape_cmds` / `match_props`.
    "MatchAnnotation",
    "SimplifyCrv",
    "MoveHole",
    "CopyHole",
    "MirrorHole",
    "RotateHole",
    "ArrayHolePolar",
    "OffsetCrvOnSrf",
    "ExtendDynamic",
    "Convert",
    "ShowDir",
    "FilletSrf",
    // FilletSrfToRail (#1639): `step_cmds`, `fillet_to_rail`.
    "FilletSrfToRail",
    // FilletSrfCrv (#1695): `step_cmds`, `fillet_srf_crv`.
    "FilletSrfCrv",
    // ExtrudeSrfToBoundary (#1842): `step_cmds`, `srf_to_boundary`.
    "ExtrudeSrfToBoundary",
    "ChamferSrf",
    // VariableFilletSrf / VariableChamferSrf / VariableOffsetSrf (#1716-#1718): `var_srf`.
    "VariableFilletSrf",
    "VariableChamferSrf",
    "VariableOffsetSrf",
    "NetworkSrf",
    "Patch",
    "ExtrudeCrvAlongCrv",
    "ShowDirOff",
    "ShowEdges",
    "ShowEdgesOff",
    "ShowOsnap",
    "NoEcho",
    "DimRecenterText",
    // TextMask (#1839): `text_mask`.
    "TextMask",
    "DollyZoom",
    "ZoomNaked",
    "ZoomNonManifold",
    "CopyCPlaneToAll",
    "MPlane",
    "DraftAngleAnalysis",
    "DraftAngleAnalysisOff",
    // EMap / EMapOff (#1820): `shape_cmds`, `emap`.
    "EMap",
    "EMapOff",
    // ThicknessAnalysis / ThicknessAnalysisOff (#1864): `shape_cmds`, `thickness`.
    "ThicknessAnalysis",
    "ThicknessAnalysisOff",
    // SphereTangentToThreeSurfaces (#1866): `step_cmds`, `sphere_tangent`.
    "SphereTangentToThreeSurfaces",
    // SplitRefitSurface (#1890), FixedLengthCrvEdit (#1861), Splop (#1880): `step_cmds`.
    "SplitRefitSurface",
    "FixedLengthCrvEdit",
    "Splop",
    "FitCrv",
    "RebuildCrvNonUniform",
    "LineThroughPt",
    "CurvatureGraph",
    "CurvatureGraphOff",
    // ShowKnots (#1850): `show_knots`.
    "ShowKnots",
    "ExtractCurvatureGraph",
    "CreateUVCrv",
    "CutPlane",
    "Help",
    "Text",
    "Leader",
    // Balloon (#1843): `annot`.
    "Balloon",
    "Dim",
    "DimAligned",
    "DimRadius",
    "DimDiameter",
    "DimAngle",
    "DimCurveLength",
    "DimArea",
    "DimVolume",
    "DimRotated",
    "DimOrdinate",
    "Paraboloid",
    "Boolean2Objects",
    "HatchBase",
    // Block, ExplodeBlock: `annot` (host_document create_block / explode).
    "Block",
    "ExplodeBlock",
    // SelBlockInstance ... BlockResetScale (#2012-#2017): `blockcmds`.
    "SelBlockInstance",
    "SelBlockInstanceNamed",
    "SelMirroredBlocks",
    "CreateUniqueBlock",
    "ReplaceBlock",
    "BlockResetScale",
    "Hatch",
    "ImportAnnotationStyles",
    "LayerStateManager",
    "Layout",
    "Layouts",
    "NamedSelections",
    "Workspace",
    "Audit",
    "What",
    "SetObjectName",
    "EditText",
    "ChangeLayer",
    // SetLinetype (#1753): `set_linetype`.
    "SetLinetype",
    "ChangeToCurrentLayer",
    "Osnap",
    "DisableOsnap",
    "Ortho",
    "Planar",
    "Snap",
    "Gumball",
    "HideSwap",
    "LockSwap",
    "Isolate",
    "Unisolate",
    "IsolateLock",
    "UnisolateLock",
    "SynchronizeViews",
    "UndoView",
    "RedoView",
    "ViewCaptureToClipboard",
    // ViewCaptureToFile (#1799): `view_capture`.
    "ViewCaptureToFile",
    "Flip",
    "UnifyMeshNormals",
    "CullDegenerateMeshFaces",
    "RebuildMeshNormals",
    "RebuildMesh",
    // Face colours (#1795): `face_colors`.
    "RemovePerFaceColors",
    "TriangulateMesh",
    "SplitDisjointMesh",
    "ExtrudeMesh",
    "MeshIntersect",
    "MeshRepair",
    "ConvertDots",
    "DupMeshHoleBoundary",
    "ShrinkTrimmedSrf",
    "ShrinkTrimmedSrfToEdge",
    // FoldFace, RefitTrim, SolidPtOn (#1726, #1713, #1723): `poly_edits`.
    "FoldFace",
    "RefitTrim",
    "SolidPtOn",
    // Clipping planes and lights (#1772-#1774, #1777, #1803-#1807): `cliplight`.
    "ClippingPlane",
    "DisableClippingPlane",
    "SelClippingPlane",
    "SelClippingPlaneInViewport",
    "SelLight",
    "PointLight",
    "DirectionalLight",
    "LinearLight",
    "RectangularLight",
    "Spotlight",
    "SetViewToSpotlight",
    "SetSpotlightToView",
    "Group",
    "Ungroup",
    "Explode",
    "PointsOn",
    "PointsOff",
    "EditPtOn",
    "PtOffSelected",
    "HidePt",
    "ShowPt",
    "InvertPt",
    // SelU / SelV / SelUV (#1932-#1934): `sel_uv`.
    "SelU",
    "SelV",
    "SelUV",
    "SelControls",
    // AddNextU/V, AddPrevU/V (#1895-#1898): `grips`.
    "AddNextU",
    "AddNextV",
    "AddPrevU",
    "AddPrevV",
    "SelConnected",
    // SelDim, SelDot, SelHatch (#1733-#1735): `selcmds`.
    "SelDim",
    "SelDot",
    "SelHatch",
    // SelSolid, SelAnnotation, SelNonPlanarSrf, SelKinked (#1831-#1833, #1855): `selcmds`.
    "SelSolid",
    "SelAnnotation",
    "SelNonPlanarSrf",
    "SelKinked",
    // SelSubD, SelOpenSubD, SelClosedSubD (#1923-#1925): `selcmds`.
    "SelSubD",
    "SelOpenSubD",
    "SelClosedSubD",
    // ZoomWindow (#1821): `select_region`.
    "ZoomWindow",
    "SelWindow",
    "SelCrossing",
    "SelVisible",
    "SelRectangular",
    "SelCircular",
    "SelFence",
    "Lasso",
    "SelBrush",
    // DrapePt (#1771): `drape_pt`. Drape (#1770): `drape`.
    "DrapePt",
    "Drape",
    "HatchScale",
    "ScaleTextHeight",
    "SelLast",
    "SelPrev",
    "SelColor",
    "Length",
    "Area",
    "Volume",
    "AreaCentroid",
    "VolumeCentroid",
    "AreaMoments",
    "VolumeMoments",
    "Hydrostatics",
    "Domain",
    "BoundingBox",
    "Distance",
    "Angle",
    "AddToGroup",
    "RemoveFromGroup",
    "SetGroupName",
    "UngroupAll",
    "ChangeDegree",
    "ReducePolyline",
    "Rebuild",
    "Intersect",
    "Project",
    "CrvStart",
    "CrvEnd",
    "ExtractControlPolygon",
    "ExtractPt",
    "ClearUndo",
    "Points",
    "PointsFromUV",
    // DraftAnglePoint (#1900): `draft_angle_point`.
    "DraftAnglePoint",
    // InterpCrvOnSrf (#1558): `curves1`, `interp_on_srf`.
    "InterpCrvOnSrf",
    // ShortPath (#91): `curves1`, `short_path`.
    "ShortPath",
    // ExtendCrvOnSrf (#1559): `curves1`, `extend_crv_on_srf`.
    "ExtendCrvOnSrf",
    "PolygonCount",
    // AddNgonsToMesh, DeleteMeshNgons (#1793, #1794): `curves1`, `mesh_ngons`.
    "AddNgonsToMesh",
    "DeleteMeshNgons",
    "TiltView",
    "LayerBook",
    // ZoomTarget (#1822, `curves1::zoom_target`).
    "ZoomTarget",
    // AddGuide, RemoveGuide (#91): `curves1`, `guides`.
    "AddGuide",
    "RemoveGuide",
    "ShowEnds",
    "MeshPolyline",
    // MeshPatch (#1903), MoveUntrimmedFace (#1872), MoveUntrimmedEdge (#1871): `step_cmds`.
    "MeshPatch",
    "MoveUntrimmedFace",
    "MoveUntrimmedEdge",
    "PlanarMesh",
    "DivideAlongCreases",
    "MeshOutline",
    "MeshTorus",
    "SelBox",
    "PointGrid",
    "SelVolumeSphere",
    "SetActiveViewport",
    "NextViewport",
    "SetMaximizedViewport",
    // OneView (#1755): `view_command`, the MaxViewport toggle.
    "OneView",
    "SwapView",
    "PerspectiveAngle",
    // CameraLens (#1825): `viewport_cmds`.
    "CameraLens",
    "Isometric",
    "SynchronizeCPlanes",
    "AutoAlignCPlane",
    "RotateCamera",
    // OrientCameraToSrf (#1590): `viewport_cmds`, `orient_cam`.
    "OrientCameraToSrf",
    "RotateView",
    "Pan",
    "ExtractMeshEdges",
    "ExtractNonManifoldMeshEdges",
    "BoxEdit",
    "AlignVertices",
    // #1847: another name of AlignVertices (`curves1`).
    "AlignMeshVertices",
    "MatchMeshEdge",
    "TextObject",
    "RepairMesh",
    "LockViewport",
    "FlatShade",
    "ShadeSelected",
    // #1868 (`gradient_view`).
    "GradientView",
    // WalkAbout (#1889): `walkabout`.
    "WalkAbout",
    "ShowZBuffer",
    "DragMode",
    // Fullscreen (#1865), DragCopy (#1860): `fullscreen`, `drag_copy`.
    "Fullscreen",
    "DragCopy",
    "RefreshShade",
    "ClearAllMeshes",
    // #1577-#1579 (`view_session`).
    "MoveTargetToObjects",
    "Turntable",
    // #1741 (`selection_filter`).
    "SelectionFilter",
    "Shade",
    "Lines",
    "EvaluatePt",
    "CloseCrv",
    "MatchCrvDir",
    "InsertKnot",
    "InsertControlPoint",
    "InsertKink",
    "InsertEditPoint",
    "ExtractSubCrv",
    "RemoveKnot",
    "RemoveMultiKnot",
    "SplitKink",
    "EqualizeKnots",
    "ChamferCorners",
    "TCone",
    // ExtractLineTypeSegments (#1888): `curves1::ltseg`.
    "ExtractLineTypeSegments",
    "RemoveControlPoint",
    "Weight",
    "MoveUVN",
    "SetPt",
    "Fair",
    "ModifyRadius",
    "AlignProfiles",
    "SoftEditCrv",
    "SoftMove",
    "HBar",
    "EndBulge",
    "Bend",
    "Maelstrom",
    "Ribbon",
    // RibbonOffset (#1910): `ribbon`.
    "RibbonOffset",
    "DevLoft",
    "Taper",
    "OffsetMultiple",
    "OffsetMesh",
    "Stretch",
    "DeleteSubCrv",
    "InsertLineIntoCrv",
    "CrvSeam",
    "SrfSeam",
    "JoinCopy",
    "FillMeshHoles",
    "DupMeshEdge",
    "ExtractMeshFaces",
    "ExtractConnectedMeshFaces",
    "DeleteMeshFaces",
    "ExtractDuplicateMeshFaces",
    "ExtractMeshFacesByArea",
    "ExtractMeshFacesByAspectRatio",
    "ExtractMeshFacesByDraftAngle",
    "ExtractMeshFacesByEdgeLength",
    "ExtractMeshPart",
    "SwapMeshEdge",
    "FillMeshHole",
    "SplitMeshEdge",
    "InsertPoint",
    "PatchSingleFace",
    "Symmetry",
    "ExtendSrf",
    "MergeSrf",
    "RailRevolve",
    "CurveBoolean",
    "PlanarDifference",
    "PlanarIntersection",
    "PlanarUnion",
    "MergeCrv",
    "Radius",
    // CurvatureCircle (#1849): `curves1`, with Radius.
    "CurvatureCircle",
    "Diameter",
    "Distribute",
    "Dir",
    "ScaleNU",
    "ScalePositions",
    "ScaleByPlane",
    "Shear",
    "ArrayCrv",
    "Flow",
    "FlowAlongSrf",
    "Reparameterize",
    "MakeUniformUV",
    "MeshPlane",
    "MeshCylinder",
    "MeshCone",
    "OrientOnCrv",
    "Align",
    "CheckForUpdates",
    "InterpCrv",
    "Helix",
    "Spiral",
    "Parabola",
    "Parabola3Pt",
    "Hyperbola",
    "HandleCurve",
    "PlaneThroughPt",
    "ProjectToCPlane",
    "TweenCurves",
    "TweenSurfaces",
    "BlendCrv",
    "SelName",
    "SelID",
    "SelGroup",
    "SelKey",
    "SelValue",
    "SelKeyValue",
    "SelLayer",
    "SelChain",
    "CenterMark",
    "SelDup",
    "SelDupAll",
    "SelBadObjects",
    "SelNonManifold",
    "SelOpenMesh",
    "SelClosedMesh",
    "SelBoundary",
    "SelShortCrv",
    "SelSmall",
    "FindText",
    "Zoom",
    "Plan",
    "Grid",
    "SnapSize",
    "GumballAlignment",
    "CageEdit",
    "NamedCPlane",
    "NamedView",
    "OrthoAngle",
    "SetPlanar",
    "Layer",
    "Properties",
    "MatchLayer",
    "CopyToLayer",
    "DupLayer",
    "GetUserText",
    "GetDocumentUserText",
    // SetCurrentAnnotationStyle (#1786): `layercmds`.
    "SetCurrentAnnotationStyle",
    "SetSnap",
    "SetOrtho",
    "ProjectOsnap",
    "SnapToLocked",
    "CullControlPolygon",
    "SoftTransform",
    "Rename",
    "SetUserText",
    "SetDocumentUserText",
    "OptionsImport",
    "OptionsExport",
    "IGESExport",
    "SaveAsTemplate",
    "ShowSelected",
    "UnlockSelected",
    "SetLayerToObject",
    "OneLayerOff",
    "OneLayerOn",
    "SelLayerNumber",
    "Select",
    "TracePicture",
    "CopyToClipboard",
    "Cut",
    "Paste",
    "SrfPtGrid",
    "SrfControlPtGrid",
    "MeshFromLines",
    "RevCloud",
    "3DFace",
    "Mesh",
    "ReduceMesh",
    "MeshToNURB",
    // #1594-#1596 (`meshpick`, `mesh_convert`).
    // ArrayCrvOnSrf (#1646, `xform_cmds`), MeshFromPoints (#1653).
    "ArrayCrvOnSrf",
    "MeshFromPoints",
    // Point clouds: PointCloud (`point_cloud`), SelPtCloud (#1738, `selcmds`).
    "PointCloud",
    "SelPtCloud",
    // ReducePointCloud (#1886, `curves1::reduce_point_cloud`).
    "ReducePointCloud",
    "CollapseMeshVertex",
    "CollapseMeshEdge",
    "CollapseMeshFace",
    "MergeFaces",
    "CollapseMeshFacesByArea",
    "CollapseMeshFacesByEdgeLength",
    "CollapseMeshFacesByAspectRatio",
    "Unweld",
    "UnweldEdge",
    "UnweldVertex",
    "WeldEdge",
    "ExtractRenderMesh",
    // ShrinkWrap (#1885), QuadRemesh (#1883), CreateRegions (#1876): `shrink_wrap`,
    // `create_regions` (curve tools).
    "ShrinkWrap",
    "QuadRemesh",
    "CreateRegions",
    // PolylineOnMesh (#1648), MeshSplit (#1654): `mesh_on_split`.
    "PolylineOnMesh",
    "MeshSplit",
    // IntersectTwoSets (#91): `intersect_two_sets`.
    "IntersectTwoSets",
    // CSec (#1869): `csec`.
    "CSec",
    // MeshTrim (#1744): `mesh_trim`.
    "MeshTrim",
    // Repeat, SystemInfo, About (#1611-#1613): `repeat_info`.
    "Repeat",
    "SystemInfo",
    "About",
    // #1649-#1652, #1746 (`mesh_bool`).
    "MeshBooleanUnion",
    "MeshBooleanDifference",
    "MeshBooleanIntersection",
    "WeldVertices",
    "Stitch",
    // #1678-#1680 (`mesh_bool`, `mesh_cut`).
    "MeshBooleanSplit",
    "SplitMeshWithCurve",
    "MeshSelfIntersect",
    "Revert",
];

/// Keys today has only as toolbar actions (ui.py `TOOLBAR_UI_ACTIONS["options"]`), so
/// they stay out of the autocomplete list like today's. An exact typed `Options` still
/// opens the Options window: a logged native extra (NEW-NATIVE-FEATURES).
pub const TOOLBAR_ONLY_KEYS: &[&str] = &["options"];

/// Chrome command keys the host runs itself (view commands and history), besides the
/// native catalog's.
/// MEASURED today's window (mouse_qa `windows`, 2026-12-22): Blender's title for the
/// never-saved session file with the Narwhal branding patch.
pub const WINDOW_TITLE: &str = "(Unsaved) - Narwhal 3D";

pub const HOST_CHROME_KEYS: &[&str] = &[
    // MEASURED ui.py TOOLBAR_UI_ACTIONS: the Cancel button is what Esc does.
    "cancel",
    "incrementalsave",
    "help",
    "options",
    "optionsimport",
    "optionsexport",
    "viewgizmo",
    "units",
    "print",
    "picture",
    "new",
    "open",
    "revert",
    "save",
    "saveas",
    "saveastemplate",
    "import",
    "export",
    "insert",
    "purge",
    "close",
    "exit",
    "cplane",
    "undo",
    "redo",
    "maxviewport",
    "oneview",
    "4view",
    "setview",
    "setdisplaymode",
    "splitviewporthorizontal",
    "splitviewportvertical",
    "closeviewport",
];

/// RT-03: chrome keys whose EXACT typed name reaches a host handler in `run_name`
/// (selection, clipboard, structure, annotation, curve and measuring dispatchers that
/// run before -- or instead of -- the catalog). Toolbar and menu entries for these
/// keys enter the same handler as the typed name. Keys whose typed route only reaches
/// a different command by prefix completion (Fill -> Fillet, Taper, Mesh) are
/// deliberately absent and stay refused by name. `chrome_availability` tests hold this
/// list truthful against every real toolbar and menu target in both directions.
pub const HOST_DISPATCH_KEYS: &[&str] = &[
    // SetObjectDisplayMode (#1757): `object_display_mode`.
    "setobjectdisplaymode",
    // ApplyCrv (#1555): `step_cmds`, `apply_crv`.
    "applycrv",
    // FitCurveToSurface (#1887): `step_cmds`, `fit_crv_to_srf`.
    "fitcurvetosurface",
    // Selection commands (#1686-#1693).
    "selleader",
    "seldimlinear",
    "seldimangular",
    "seldimradial",
    "seldimordinate",
    "seldimcentermark",
    "selselfintersectingcrv",
    "selcircle",
    "selarc",
    "selnonplanarcrv",
    "selellipse",
    "selperiodic",
    "selrational",
    "selsinglespan",
    "seldegree",
    "sellinetype",
    "selannotationstyle",
    "linetypedisplay",
    "printdisplay",
    "selnakedmeshedgept",
    "selmeshedges",
    "seledgeloop",
    "selconnectedmeshfaces",
    "selmeshfacesbyarea",
    "selmeshfacesbyaspectratio",
    "selmeshfacesbydraftangle",
    "selmeshfacesbyedgelength",
    "selmeshpart",
    "selcontrolpointregion",
    // Crv2View, Match, OrientCrvToEdge (#1561-#1563): `step_cmds`, `crv_match`.
    "crv2view",
    "match",
    "orientcrvtoedge",
    // ArraySrf, Bounce, ContinueCurve (#1523-#1525): `step_cmds`.
    "arraysrf",
    "bounce",
    "continuecurve",
    "continueinterpcrv",
    // LineThroughPt (#352): `line_through_pt`.
    "linethroughpt",
    // Mesh Tools (#1387, #1389, #1390, #1391, #1392): `meshcmds`, `meshpick`.
    "culldegeneratemeshfaces",
    "rebuildmeshnormals",
    "rebuildmesh",
    "removeperfacecolors",
    "dupmeshedge",
    "extractmeshfaces",
    "swapmeshedge",
    "fillmeshhole",
    "splitmeshedge",
    "insertpoint",
    "patchsingleface",
    // ApplyMeshUVN (#1623): `apply_mesh_uvn`.
    "applymeshuvn",
    // HidePt / ShowPt / InvertPt (`grips`), SelControls (`selcmds`).
    "hidept",
    "showpt",
    "invertpt",
    "selu",
    "selv",
    "seluv",
    "selcontrols",
    "addnextu",
    "addnextv",
    "addprevu",
    "addprevv",
    "selconnected",
    "seldim",
    "seldot",
    "selhatch",
    "selsolid",
    "selannotation",
    "selnonplanarsrf",
    "selkinked",
    "selsubd",
    "selopensubd",
    "selclosedsubd",
    "selopenmesh",
    "selclosedmesh",
    // SelRectangular, SelCircular, SelFence, Lasso (#1729-#1732): `select_region`.
    "selrectangular",
    "selcircular",
    "selfence",
    "lasso",
    "selbrush",
    "zoomwindow",
    // DrapePt (#1771): `drape_pt`. Drape (#1770): `drape`.
    "drapept",
    "drape",
    // HatchScale (#1752): `hatch_scale`.
    "hatchscale",
    "hatchbase",
    // Block, ExplodeBlock: `annot`.
    "block",
    "explodeblock",
    // #2012-#2017: `blockcmds`.
    "selblockinstance",
    "selblockinstancenamed",
    "selmirroredblocks",
    "createuniqueblock",
    "replaceblock",
    "blockresetscale",
    "scaletextheight",
    // SelBoundary (#1728): `sel_boundary`.
    "selboundary",
    "symmetry",
    "extendsrf",
    "mergesrf",
    "railrevolve",
    "curveboolean",
    // PlanarUnion (#1642): `planar_boolean`.
    "planarunion",
    "extractsrf",
    "contour",
    "pointcloudcontour",
    "section",
    "mergeedge",
    // JoinEdge (#1545): `join_edge`.
    "joinedge",
    // RemoveEdge, MergeAllEdges, ExtractPipedCurve, ConnectSrf: `srf_edges`.
    "removeedge",
    "unjoinedge",
    "mergealledges",
    "extractpipedcurve",
    "connectsrf",
    // PushPull: `push_pull`.
    "pushpull",
    // RebuildEdges (#1557): `rebuild_edges`.
    "rebuildedges",
    // EdgeContinuity (#1560): `edge_continuity`.
    "edgecontinuity",
    // RemoveAllNakedMicroEdges (#1913): `micro_edges`.
    "removeallnakedmicroedges",
    "dupfaceborder",
    "untrimall",
    "untrimholes",
    "mergeallcoplanarfaces",
    "mergecoplanarface",
    "splitface",
    "untrim",
    "untrimborder",
    // Inset, SolidRepair, ReplaceEdge, ModelBasePoint (#1725, #1724, #1714, #1727).
    "inset",
    "solidrepair",
    "replaceedge",
    "modelbasepoint",
    "silhouette",
    "make2d",
    "connect",
    "gcon",
    "deletefaces",
    "smash",
    "unrollsrf",
    "explode",
    // FilletCorners / RemapCPlane / MakeHole (`shape_cmds`).
    "filletcorners",
    "remapcplane",
    "makehole",
    // RevolvedHole (#1640): `step_cmds`, `revolved_hole`.
    "revolvedhole",
    "placehole",
    // BooleanSplit, started by name (catalog::HOST_ONLY).
    "booleansplit",
    // CreateSolid, started by name (catalog::HOST_ONLY).
    "createsolid",
    // OrientOnSrf, started by name (catalog::HOST_ONLY).
    "orientonsrf",
    // Pull, started by name (catalog::HOST_ONLY).
    "pull",
    // ClosestPt, started by name (catalog::HOST_ONLY).
    "closestpt",
    // OffsetNormal, started by name (catalog::HOST_ONLY).
    "offsetnormal",
    "roundhole",
    // Curve > Curve from objects > Intersect self (#1462).
    "intersectself",
    "intersecttwosets",
    "csec",
    "simplifycrv",
    "movehole",
    "filletsrf",
    // FilletSrfToRail (#1639): `step_cmds`, `fillet_to_rail`.
    "filletsrftorail",
    // FilletSrfCrv (#1695): `step_cmds`, `fillet_srf_crv`.
    "filletsrfcrv",
    // ExtrudeSrfToBoundary (#1842): `step_cmds`, `srf_to_boundary`.
    "extrudesrftoboundary",
    "chamfersrf",
    "variablefilletsrf",
    "variablechamfersrf",
    "variableoffsetsrf",
    "networksrf",
    "extrudecrvalongcrv",
    "copyhole",
    "mirrorhole",
    "rotatehole",
    "arrayholepolar",
    "offsetcrvonsrf",
    "extenddynamic",
    "convert",
    "showdir",
    "showdiroff",
    "showedges",
    "showedgesoff",
    "showosnap",
    "noecho",
    "dimrecentertext",
    "textmask",
    "dollyzoom",
    "zoomnaked",
    "zoomnonmanifold",
    "copycplanetoall",
    "mplane",
    "draftangleanalysis",
    "draftangleanalysisoff",
    "emap",
    "emapoff",
    "thicknessanalysis",
    "thicknessanalysisoff",
    "spheretangenttothreesurfaces",
    "splitrefitsurface",
    "fixedlengthcrvedit",
    "splop",
    "curvaturegraph",
    "curvaturegraphoff",
    "showknots",
    // AddGuide, RemoveGuide (#91): `guides`.
    "addguide",
    "removeguide",
    "matchannotation",
    "fitcrv",
    // RebuildCrvNonUniform (#1633): `rebuild_nonuniform`.
    "rebuildcrvnonuniform",
    // #1287: ConvertToSingleSpans, started by name (catalog::HOST_ONLY).
    "converttosinglespans",
    // Surface > Plane Through Points and Transform > Distribute: ui_core adds these
    // rows only for a registered key (today's app registers both).
    "planethroughpt",
    "distribute",
    // Transform > Scale > Non-uniform scale (#94).
    "scalenu",
    // Transform > Box Edit (#1841): `curves1::box_edit`.
    "boxedit",
    // Transform > Scale > Scale positions (#94).
    "scalepositions",
    "scalebyplane",
    // Transform > Shear (#94).
    "shear",
    // Transform > Array > Along curve (#94).
    "arraycrv",
    // Transform > Flow along curve (#1438), along surface (#94).
    "flow",
    "flowalongsrf",
    // Transform > Align (#94).
    "align",
    // Surface > Adjust closed surface seam (#1372).
    "srfseam",
    // Today's Analyze toolbar buttons Audit / Select bad objects: the host runs both.
    "audit",
    "selbadobjects",
    "cageedit",
    "3view",
    "addtogroup",
    "angle",
    "arcblend",
    "area",
    "areacentroid",
    "boundingbox",
    "paraboloid",
    "orientoncrv",
    "makeuniformuv",
    "boolean2objects",
    "changedegree",
    "changelayer",
    "setlinetype",
    "checkforupdates",
    "clearundo",
    "closecrv",
    "copytoclipboard",
    "crvend",
    "crvseam",
    "crvstart",
    "cut",
    "deletesubcrv",
    "insertlineintocrv",
    "diameter",
    "dim",
    "dimaligned",
    "dimangle",
    "dimdiameter",
    "dimradius",
    "dimrotated",
    "dimordinate",
    "dir",
    "disableosnap",
    "distance",
    "evaluatept",
    "extractcontrolpolygon",
    "extractpt",
    "extractsubcrv",
    // #1371: the Surface toolbar's "Surface from point grid".
    "srfptgrid",
    // #1480: its right-click "Surface from control point grid".
    "srfcontrolptgrid",
    // #1481: Curve > Curve From Objects > Create UV curves.
    "createuvcrv",
    // #1482: Surface > Plane > Cutting plane.
    "cutplane",
    "fillmeshholes",
    "flip",
    "group",
    "gumball",
    "handlecurve",
    "hatch",
    "helix",
    "hideswap",
    "igesexport",
    "insertcontrolpoint",
    "dupmeshholeboundary",
    // InsertEditPoint (#1632): `insert_edit_point`.
    "inserteditpoint",
    "insertkink",
    "insertknot",
    "interpcrv",
    "intersect",
    "invert",
    "isolate",
    "joincopy",
    "importannotationstyles",
    "layerstatemanager",
    "layout",
    "layouts",
    "leader",
    "balloon",
    "length",
    "lines",
    "lockswap",
    "makenonperiodic",
    "makeperiodic",
    "makeuniform",
    "matchcrvdir",
    "namedselections",
    "workspace",
    "ortho",
    "osnap",
    "parabola",
    "paste",
    "points",
    "pointsfromuv",
    // DraftAnglePoint (#1900): `draft_angle_point`.
    "draftanglepoint",
    "interpcrvonsrf",
    "shortpath",
    "extendcrvonsrf",
    "polygoncount",
    "addngonstomesh",
    "deletemeshngons",
    "tiltview",
    // LayerBook (#1546): `layer_book`.
    "layerbook",
    "zoomtarget",
    "showends",
    "meshpolyline",
    "meshpatch",
    "moveuntrimmedface",
    "moveuntrimmededge",
    // MeshFromLines (#1506), RevCloud (#1507), 3DFace (#1509).
    "meshfromlines",
    "revcloud",
    "3dface",
    // Mesh, ReduceMesh, MeshToNURB (`mesh_convert`).
    "mesh",
    "reducemesh",
    "meshtonurb",
    // ArrayCrvOnSrf (#1646, `xform_cmds`), MeshFromPoints (#1653).
    "arraycrvonsrf",
    "meshfrompoints",
    "pointcloud",
    "selptcloud",
    "reducepointcloud",
    "collapsemeshvertex",
    "collapsemeshedge",
    "collapsemeshface",
    "mergefaces",
    "collapsemeshfacesbyarea",
    "collapsemeshfacesbyedgelength",
    "collapsemeshfacesbyaspectratio",
    "unweld",
    "unweldedge",
    "unweldvertex",
    "weldedge",
    "extractrendermesh",
    "shrinkwrap",
    "quadremesh",
    "createregions",
    // #1649, #1652 (`mesh_bool`): the toolbar's Mesh Boolean union and Weld right-click.
    "meshbooleanunion",
    "weldvertices",
    // #1746 (`mesh_bool`): the Mesh Tools and SubD Tools Stitch buttons.
    "stitch",
    "polylineonmesh",
    "meshsplit",
    "meshtrim",
    "repeat",
    "systeminfo",
    "aboutnarwhal3d",
    "meshtorus",
    // DivideAlongCreases (#1582): `curves1::divide_creases`.
    "dividealongcreases",
    // MeshOutline (#1556): `curves1::mesh_outline`.
    "meshoutline",
    // SelBox and SelVolumeSphere (#95): `select_volume`.
    "selbox",
    "pointgrid",
    "selvolumesphere",
    "selvolumeobject",
    // #1491-#1494 (`viewport_cmds`).
    "setactiveviewport",
    "nextviewport",
    "setmaximizedviewport",
    "swapview",
    "perspectiveangle",
    "cameralens",
    // Isometric (#1515), SynchronizeCPlanes (#1516), RotateCamera (#1519): `viewport_cmds`.
    "isometric",
    "synchronizecplanes",
    "autoaligncplane",
    "rotatecamera",
    // OrientCameraToSrf (#1590): `viewport_cmds`, `orient_cam`.
    "orientcameratosrf",
    "rotateview",
    "pan",
    // ExtractMeshEdges (#1517): `curves1::extract_mesh_edges`.
    "extractmeshedges",
    // ExtractNonManifoldMeshEdges (#1672), ExtractMeshPart (#1671).
    "extractnonmanifoldmeshedges",
    "extractmeshpart",
    // AlignVertices (#1518): `curves1::align_vertices`.
    "alignvertices",
    "alignmeshvertices",
    // MatchMeshEdge (#1747): `curves1::match_mesh_edge`.
    "matchmeshedge",
    // TextObject (#1751): `curves1::text_object`.
    "textobject",
    // RepairMesh (#1792): `curves1::repair_mesh`.
    "repairmesh",
    // #1527-#1530 (`view_tools`).
    "lockviewport",
    "dragmode",
    "fullscreen",
    "dragcopy",
    "refreshshade",
    "clearallmeshes",
    "flatshade",
    "shadeselected",
    "gradientview",
    "walkabout",
    "showzbuffer",
    // #1577-#1579 (`view_session`).
    "movetargettoobjects",
    "turntable",
    "selectionfilter",
    "shade",
    "pointsoff",
    "editpton",
    "ptoffselected",
    "pointson",
    "project",
    "radius",
    "curvaturecircle",
    "rebuild",
    "reducepolyline",
    "removefromgroup",
    "selall",
    "selclosedcrv",
    "selclosedpolysrf",
    "selclosedsrf",
    "selcolor",
    "selcrv",
    "selextrusion",
    "sellast",
    "selline",
    "selmesh",
    "selnone",
    "selopencrv",
    "selopenpolysrf",
    "selopensrf",
    "selplanarcrv",
    "selplanarsrf",
    "selpolyline",
    "selpolysrf",
    "selprev",
    "selpt",
    "selsrf",
    "seltrimmedsrf",
    "seluntrimmedsrf",
    "setgroupname",
    "setobjectname",
    "snap",
    "spiral",
    "text",
    "ungroup",
    "ungroupall",
    "unifymeshnormals",
    "unisolate",
    // #1398 IsolateLock, #1402 SynchronizeViews, #1399 UndoView / RedoView, #1401
    // ViewCaptureToClipboard (`viewhist`).
    "isolatelock",
    "unisolatelock",
    "synchronizeviews",
    "undoview",
    "redoview",
    "viewcapturetoclipboard",
    // ViewCaptureToFile (#1799): `view_capture`.
    "viewcapturetofile",
    "volume",
    "volumecentroid",
    "what",
    "bend",
    "maelstrom",
    "taper",
    "offsetmultiple",
    "offsetmesh",
    "stretch",
    "blendcrv",
    "fair",
    "softeditcrv",
    "softmove",
    "hbar",
    "endbulge",
    "ribbon",
    "ribbonoffset",
    "devloft",
    "getdocumentusertext",
    "setcurrentannotationstyle",
    "getusertext",
    "grid",
    "gumballalignment",
    "hyperbola",
    "layer",
    // Properties shows the Properties panel (`layercmds`).
    "properties",
    "namedcplane",
    "namedview",
    "parabola3pt",
    "plan",
    "projectosnap",
    "projecttocplane",
    "removecontrolpoint",
    "removeknot",
    "removemultiknot",
    // SplitKink, EqualizeKnots, ChamferCorners (#1846, #1845, #1840).
    "splitkink",
    "equalizeknots",
    "chamfercorners",
    // TCone (#1829).
    "tcone",
    "extractlinetypesegments",
    "rename",
    "selchain",
    "centermark",
    "seldup",
    "seldupall",
    "select",
    "selgroup",
    "selid",
    "selkey",
    "selkeyvalue",
    "sellayer",
    "sellayernumber",
    "selname",
    "selnonmanifold",
    "selshortcrv",
    "selsmall",
    "findtext",
    "selvalue",
    "setdocumentusertext",
    "setortho",
    "setsnap",
    "setpt",
    "setusertext",
    "showselected",
    "snapsize",
    "snaptolocked",
    // CullControlPolygon (#1538): `cull_points`.
    "cullcontrolpolygon",
    // SoftTransform (#1874): `soft_transform`.
    "softtransform",
    "splitdisjointmesh",
    // ExtrudeMesh, MeshIntersect, MeshRepair (#1743, #1745, #1748), ConvertDots (#1754).
    "extrudemesh",
    "meshintersect",
    "meshrepair",
    "convertdots",
    "shrinktrimmedsrf",
    "shrinktrimmedsrftoedge",
    "rebuilduv",
    "fitsrf",
    "setsurfacetangent",
    "heightfield",
    // FoldFace, RefitTrim, SolidPtOn (#1726, #1713, #1723).
    "foldface",
    "refittrim",
    "solidpton",
    "clippingplane",
    "disableclippingplane",
    "selclippingplane",
    "selclippingplaneinviewport",
    "sellight",
    "pointlight",
    "directionallight",
    "linearlight",
    "rectangularlight",
    "spotlight",
    "setviewtospotlight",
    "setspotlighttoview",
    "tracepicture",
    "triangulatemesh",
    "tweencurves",
    "tweensurfaces",
    "unlockselected",
    "weight",
    "moveuvn",
    "zoom",
];

/// One copy of every named object per transform, in transform-major order, as ONE
/// Undo record. Authority objects are copied from their exact archives (trims,
/// masters and recipes kept); overlay solids transform their recipe.
fn copy_each(
    h: &mut History,
    doc: &mut crate::document::Document,
    names: &[String],
    ms: &[[f64; 16]],
) -> Result<(String, bool), String> {
    let pairs: Vec<(String, [f64; 16])> = ms
        .iter()
        .flat_map(|m| names.iter().map(|n| (n.clone(), *m)))
        .collect();
    copy_pairs(h, doc, &pairs)
}

/// Each named object copied by ITS OWN transform, all as ONE Undo record (`copy_each` with
/// one matrix per object: ScalePositions Copy=Yes).
pub(crate) fn copy_pairs(
    h: &mut History,
    doc: &mut crate::document::Document,
    pairs: &[(String, [f64; 16])],
) -> Result<(String, bool), String> {
    let originals: Vec<_> = pairs
        .iter()
        .filter_map(|(n, m)| {
            let o = doc.objects.iter().find(|o| &o.id_string() == n)?;
            Some((o.id, o.geometry.clone(), o.color, *m))
        })
        .collect();
    let mut copies = Vec::new();
    let mut sources = Vec::new();
    for (id, g, _, m) in &originals {
        let mut g = g.clone();
        geom::transform(&mut g, m)?;
        // Every copy, solid or not, names ITS OWN source (in copy order): the
        // authority pairs added objects with this queue one for one.
        sources.push((narwhal_host_document::Id(*id), *m));
        copies.push(g);
    }
    if let Some(a) = h.authority.as_mut() {
        a.pending_copies = sources;
    }
    let color = originals
        .first()
        .map_or(crate::edit::DEFAULT_COLOR, |o| o.2);
    // MEASURED (today's `_copy_set(ctx, names, xform, self.name)`): each copy is named
    // after the running command ("Mirror1", "Copy1") and reported by that name.
    let base = h
        .authority
        .as_ref()
        .map(|a| a.edit_label.clone())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| "Copy".into());
    let attrs = h.named(&base, vec![None; copies.len()]);
    let shown: Vec<String> = attrs.iter().filter_map(|a| a.name.clone()).collect();
    h.set_new_attrs(attrs, Vec::new());
    let made = h.add_all(doc, copies, color);
    if let Some(a) = h.authority.as_mut() {
        a.pending_copies.clear();
        a.pending_attrs.clear();
    }
    let made = made?;
    let changed = !made.is_empty();
    let shown = if shown.len() == made.len() {
        shown
    } else {
        made
    };
    Ok((shown.join(", "), changed))
}

/// The host's own commands, ahead of the catalog. `SetDisplayMode` is the reference application's command;
/// its interactive `Mode=` prompt is not implemented, so the mode is given on the line.
/// MEASURED (display_commands.py, help SetDisplayMode): option `Viewport=Active|All`
/// sets the active viewport only or every viewport. `Ok((mode, all))`; an unknown
/// trailing word is refused by name, never ignored (V17).
fn host_command(line: &str) -> Option<Result<(Mode, bool), String>> {
    let mut words = line.split_whitespace();
    let name = words.next().unwrap_or("").trim_start_matches(['_', '-']);
    if !name.eq_ignore_ascii_case("SetDisplayMode") {
        return None;
    }
    let (mut mode, mut all) = (None, false);
    for w in words {
        let lower = w.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("viewport=") {
            all = match v {
                "all" => true,
                "active" => false,
                _ => {
                    return Some(Err(format!(
                        "SetDisplayMode: Viewport must be Active or All, not \"{w}\""
                    )))
                }
            };
        } else if mode.is_none() {
            let m = w
                .get(5..)
                .filter(|_| lower.starts_with("mode="))
                .unwrap_or(w);
            mode = Some(match crate::render::parse_mode(m) {
                Ok(m) => m,
                Err(e) => return Some(Err(format!("SetDisplayMode: {e}"))),
            });
        } else {
            return Some(Err(format!(
                "SetDisplayMode: unknown option \"{w}\" (options: Viewport=Active|All)"
            )));
        }
    }
    Some(match mode {
        Some(m) => Ok((m, all)),
        None => Err("SetDisplayMode: type \"SetDisplayMode Wireframe\" or another mode (the Mode prompt is not implemented yet)".into()),
    })
}

/// Clips a pixel segment to a view's rect (Liang-Barsky); `None` when outside.
fn clip(cam: &crate::camera::Camera, a: (f64, f64), b: (f64, f64)) -> Option<[(f64, f64); 2]> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [
        (-dx, a.0 - cam.x0),
        (dx, cam.x0 + cam.width - a.0),
        (-dy, a.1 - cam.y0),
        (dy, cam.y0 + cam.height - a.1),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
        }
    }
    (t0 <= t1).then_some({
        [
            (a.0 + t0 * dx, a.1 + t0 * dy),
            (a.0 + t1 * dx, a.1 + t1 * dy),
        ]
    })
}

/// A file chooser's answer (Python `filedialog` OK / CANCEL / UNAVAILABLE).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Chosen {
    #[cfg_attr(not(feature = "dialogs"), allow(dead_code))]
    Path(std::path::PathBuf),
    #[cfg_attr(not(feature = "dialogs"), allow(dead_code))]
    Cancelled,
    /// No chooser could be shown (no portal, no session bus, a build without
    /// `dialogs`, or NARWHAL3D_NO_DIALOGS): the command asks for a typed name.
    Unavailable,
}

/// Python `filedialog.start_dir`: the current file's folder, else the home folder.
pub(crate) fn start_dir(doc: Option<&std::path::Path>) -> std::path::PathBuf {
    doc.and_then(|p| p.parent())
        .filter(|d| d.is_dir())
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::var_os("HOME").map(Into::into))
        .unwrap_or_default()
}

/// Python `filedialog.unavailable_hint()`.
pub(crate) fn unavailable_hint() -> &'static str {
    if cfg!(windows) {
        "No native Windows file dialog is available -- type the file name."
    } else {
        "No file dialog is available (desktop portal) -- type the file name."
    }
}

/// The unavailable hint plus the typed form of the command (Python keeps the command
/// open for a typed name; the native command line takes it as `<Command> <path>`).
/// More than one face and airtight (MEASURED today `extrude_preview`: such a shape is
/// refused as a whole-polysurface extrusion source).
#[cfg(feature = "exact")]
fn closed_polysurface(src: &crate::exact::Source) -> bool {
    crate::exact::brep_bytes(src)
        .and_then(|b| effects_surfaces::inspect_brep(&b))
        .is_ok_and(|i| i.face_count > 1 && i.airtight == 1)
}
#[cfg(not(feature = "exact"))]
fn closed_polysurface(_: &crate::exact::Source) -> bool {
    false
}

pub(crate) fn typed_hint(command: &str) -> String {
    format!(
        "{} Type \"{} <path>\".",
        unavailable_hint(),
        command.replace(' ', "")
    )
}

#[cfg(all(feature = "dialogs", target_os = "linux"))]
thread_local! {
    /// The main window, the parent of every system file chooser (set by the window
    /// loop): the desktop returns the keyboard focus to it when a chooser closes.
    static DIALOG_PARENT: std::cell::RefCell<Option<narwhal_platform_core::portal::Parent>> =
        const { std::cell::RefCell::new(None) };
}

/// Make `parent` the parent window of the system file choosers (Linux portal).
#[cfg(all(feature = "dialogs", target_os = "linux"))]
pub fn set_dialog_parent(parent: Option<narwhal_platform_core::portal::Parent>) {
    DIALOG_PARENT.with(|p| *p.borrow_mut() = parent);
}

#[cfg(not(all(feature = "dialogs", target_os = "linux")))]
pub fn set_dialog_parent<T>(_: Option<T>) {}

/// The system file chooser. `start` is a folder or a full suggested path.
#[cfg(feature = "dialogs")]
pub(crate) fn choose_file(
    save: bool,
    title: &str,
    start: &std::path::Path,
    filters: &[(&str, &[&str])],
) -> Chosen {
    // Unit tests never open the system chooser: a command sweep (bare Heightfield, say)
    // would otherwise wait on a portal that never answers under a private D-Bus.
    if cfg!(test) || std::env::var_os("NARWHAL3D_NO_DIALOGS").is_some() {
        return Chosen::Unavailable;
    }
    #[cfg(target_os = "linux")]
    {
        use narwhal_platform_core::portal;
        let decoded: Vec<(String, Vec<String>)> = filters
            .iter()
            .map(|(n, exts)| {
                (
                    n.to_string(),
                    exts.iter().map(|e| format!("*.{e}")).collect(),
                )
            })
            .collect();
        let parent = DIALOG_PARENT.with(|p| *p.borrow());
        match portal::show_file_dialog_for(parent, save, title, &start.to_string_lossy(), &decoded)
        {
            Ok(Some(p)) => Chosen::Path(p.into()),
            Ok(None) => Chosen::Cancelled,
            // A portal that answered with a failure, or none at all: no chooser was shown.
            Err(_) => Chosen::Unavailable,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut d = filters.iter().fold(
            rfd::FileDialog::new().set_title(title),
            |d, (name, exts)| d.add_filter(*name, exts),
        );
        if start.is_dir() {
            d = d.set_directory(start);
        } else {
            if let Some(dir) = start.parent().filter(|p| p.is_dir()) {
                d = d.set_directory(dir);
            }
            if let Some(n) = start.file_name() {
                d = d.set_file_name(n.to_string_lossy());
            }
        }
        match if save { d.save_file() } else { d.pick_file() } {
            Some(p) => Chosen::Path(p),
            None => Chosen::Cancelled,
        }
    }
}

#[cfg(not(feature = "dialogs"))]
pub(crate) fn choose_file(_: bool, _: &str, _: &std::path::Path, _: &[(&str, &[&str])]) -> Chosen {
    Chosen::Unavailable
}

pub(crate) type FileChooser = fn(bool, &str, &std::path::Path, &[(&str, &[&str])]) -> Chosen;

/// Print's file: the save chooser for the chosen printer's format, starting at `start`
/// (Python `filedialog.ask_save_path("Print", start, (filter,))`).
fn ask_print_path(choose: FileChooser, destination: usize, start: &std::path::Path) -> Chosen {
    use narwhal_host_chrome::panels::print_dialog::DESTINATIONS;
    let (name, ext) = DESTINATIONS[destination.min(DESTINATIONS.len() - 1)];
    choose(true, "Print", start, &[(name, &[&ext[1..]])])
}

fn unit(v: P3) -> Option<P3> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (n > 1e-12).then(|| v.map(|c| c / n))
}

/// `q` cut to the pane rectangle (Sutherland-Hodgman), as a fan of triangles.
pub(crate) fn clip_tri_to_pane(
    cam: &crate::camera::Camera,
    q: [[f64; 2]; 3],
) -> Vec<[(f64, f64); 3]> {
    let (x0, y0, x1, y1) = (cam.x0, cam.y0, cam.x0 + cam.width, cam.y0 + cam.height);
    let mut poly: Vec<[f64; 2]> = q.to_vec();
    for (axis, lim, keep_le) in [
        (0, x0, false),
        (0, x1 - 1e-6, true),
        (1, y0, false),
        (1, y1 - 1e-6, true),
    ] {
        let inside = |p: &[f64; 2]| {
            if keep_le {
                p[axis] <= lim
            } else {
                p[axis] >= lim
            }
        };
        let mut out = Vec::new();
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            if inside(&a) {
                out.push(a);
            }
            if inside(&a) != inside(&b) {
                let t = (lim - a[axis]) / (b[axis] - a[axis]);
                let mut p = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
                // Exactly on the edge (rounding would leave it a hair outside).
                p[axis] = lim;
                out.push(p);
            }
        }
        poly = out;
        if poly.len() < 3 {
            return Vec::new();
        }
    }
    (1..poly.len() - 1)
        .map(|i| [poly[0], poly[i], poly[i + 1]].map(|p| (p[0], p[1])))
        .collect()
}

impl App {
    /// A host over a NEW authoritative document holding `scene`'s objects (exact OCCT
    /// solids as masters). Without the openNURBS glue there is no document of record:
    /// edits are refused and Save says why.
    pub fn new(scene: Scene, mode: Mode, height: u32) -> Self {
        let made = crate::authority::Authority::new().and_then(|mut a| {
            a.apply(&[], &scene.doc.objects)?;
            Ok(a)
        });
        let (history, why) = match made {
            Ok(a) => (History::with_authority(a), None),
            Err(e) => (History::default(), Some(e)),
        };
        let mut app = Self::with_history(scene, mode, height, history);
        app.mark_clean();
        if let Some(e) = why {
            app.hud.cmd.message(format!(
                "Document: {e}; edits are not saved in this session"
            ));
        }
        app
    }

    /// A host over an opened authoritative document and its display cache.
    pub fn open(
        authority: crate::authority::Authority,
        scene: Scene,
        mode: Mode,
        height: u32,
    ) -> Self {
        let mut app = Self::with_history(scene, mode, height, History::with_authority(authority));
        // Solids handed over beside the file (`--recipe`/`--master`) join the document.
        let extra: Vec<_> = {
            let a = app.history.authority.as_ref().expect("given");
            app.scene
                .doc
                .objects
                .iter()
                .filter(|o| a.doc.object(narwhal_host_document::Id(o.id)).is_none())
                .cloned()
                .collect()
        };
        if !extra.is_empty() {
            let a = app.history.authority.as_mut().expect("given");
            if let Err(e) = a.apply(&[], &extra) {
                app.hud.cmd.message(format!("Document: {e}"));
            }
            let _ = app.history.refresh_all(&mut app.scene.doc);
            app.scene.rebuild();
        }
        app.mark_clean();
        app.restore_saved_layout();
        app
    }

    /// The opened file's saved viewports, if it has them (a malformed layout is reported
    /// and the current views stay).
    fn restore_saved_layout(&mut self) {
        let saved = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.viewport_layout().map(str::to_string));
        // A file written by another host may have no Narwhal layout JSON.
        if saved.is_none() {
            if let Some(a) = &self.history.authority {
                for (pane, stored) in self.scene.views.iter_mut().zip(a.doc.viewport_views()) {
                    if let Some(mode) = Mode::IMPLEMENTED
                        .iter()
                        .find(|m| m.document_id() == stored.display_mode)
                    {
                        pane.mode = *mode;
                    }
                }
            }
        }
        if let Some(j) = saved {
            if let Err(e) = self.scene.restore_layout(&j) {
                self.hud.cmd.message(e);
            }
        }
        self.sync();
    }

    /// The startup document is what the user started from: nothing is unsaved yet.
    fn mark_clean(&mut self) {
        if let Some(a) = self.history.authority.as_mut() {
            let state = a.doc.edit_state();
            a.doc.mark_saved(state);
        }
    }

    fn with_history(mut scene: Scene, mode: Mode, height: u32, history: History) -> Self {
        for v in &mut scene.views {
            v.mode = mode;
        }
        let mut app = Self {
            scene,
            hud: HostUi::new(),
            runner: Runner::new(),
            history,
            mode,
            height,
            width: 0,
            automation: None,
            generation: 0,
            seen_revision: 0,
            dialogs: false,
            file_chooser: choose_file,
            clipboard: Box::new(MemoryClipboard::default()),
            thumbnail: None,
            // SnapToLocked is off by default, as in the narwhal3d app (osnap.py,
            // SnapToLockedCmd); the user's toggle lets snaps reach locked objects.
            osnap: narwhal_host_snaps::Settings::default(),
            alt: false,
            cursor: None,
            popup_still: None,
            deferred_file: None,
            deferred_running: false,
            lock: None,
            renaming: None,
            layer_click: (0.0, -1),
            chrome_click: (0.0, String::new()),
            last_pick: (0.0, [f64::NAN; 2]),
            path_pick: None,
            details_key: None,
            selection_rows_key: None,
            prop_prompt: None,
            object_mode_all: false,
            text_mask: Default::default(),
            name_counter: false,
            hatch_ask: None,
            doc_prompt: None,
            exit_approved: false,
            doc_guard: Default::default(),
            prop_choices: Vec::new(),
            inserting: None,
            picturing: None,
            picture_wait: false,
            dialog_purpose: None,
            capture: None,
            capture_draft: Default::default(),
            annotating: None,
            blockc: Default::default(),
            text_height: 1.0,
            tooling: None,
            evaluate_options: Default::default(),
            center_mark_options: Default::default(),
            mesh_extract: Default::default(),
            set_pt_options: Default::default(),
            mesh_collapse: Default::default(),
            offset_mesh: Default::default(),
            mesh_bool_delete: true,
            planar_delete_input: true,
            offsets_last: None,
            crv_tool: None,
            tangent: None,
            line_mode: None,
            #[cfg(test)]
            prompts_seen: Vec::new(),
            #[cfg(test)]
            snap_searches: Default::default(),
            snap_cache: Default::default(),
            crv3: None,
            crv3_sticky: Default::default(),
            cplaning: None,
            one_view: Default::default(),
            objc: None,
            objc_sticky: Default::default(),
            shapec: None,
            shapec_sticky: Default::default(),
            shapec_layer: None,
            roundh_sticky: Default::default(),
            showdir: Default::default(),
            show_edges: Default::default(),
            wire_styles_key: None,
            draft_angle: Default::default(),
            osnap_panel_hidden: false,
            noecho: Default::default(),
            curv_graph: Default::default(),
            show_knots: Default::default(),
            guides: Default::default(),
            selc: None,
            setc: None,
            ortho_angle: 90.0,
            vpc: None,
            auto_cplane: Default::default(),
            rotate_view_angle: viewport_cmds::ROTATE_STEP,
            drag_plane: Default::default(),
            walk: None,
            dragmode_wait: false,
            fullscreen: None,
            window_fullscreen: None,
            line_ask: None,
            extrude_mesh_base: String::new(),
            extrude_mesh_parts: None,
            view_session: None,
            turntable_speed: view_session::TURNTABLE_SPEED,
            repeat: None,
            repeat_ask: false,
            gpu_adapter: None,
            zoomdyn: None,
            layc: None,
            nzc: None,
            iges: Default::default(),
            exc: None,
            rebuild_tolerance: rebuild_edges::TOLERANCE,
            selecting: false,
            tracing: None,
            trace_sticky: Vec::new(),
            cagec: None,
            ask_prompt: None,
            selc_sticky: Vec::new(),
            autosave_settings: None,
            prefs_path: None,
            keymap: None,
            prefs_writer: Default::default(),
            prefs_write_warned: false,
            prefs_seen: None,
            ai_config: Default::default(),
            assistant: None,
            ai_transport: None,
            ai_discovery: None,
            ai_auto_approving: false,
            ai_discover: None,
            url_opener: None,
            last_issue_url: None,
            library_drag: None,
            library_jobs: Default::default(),
            background_exact: false,
            exact_job: None,
            closed: false,
            shutdown_wait: lifecycle::SHUTDOWN_WAIT,
            frame_boxes: Default::default(),
            library_ui: Default::default(),
            library_thumbs: Default::default(),
            library_loaded: false,
            background_saves: false,
            save_job: None,
            autosave: None,
            startup: Default::default(),
            loading: None,
            hydrating: None,
            async_open: false,
            press: None,
            choosing: None,
            view_menu: None,
            view_menu_sub: None,
            tab_add_menu: false,
            last_title: None,
            nav_refused: None,
            popup_actions: None,
            popup_row: None,
            gum_menu: Default::default(),
            isolated: Vec::new(),
            isolate_locked: Vec::new(),
            view_hist: Default::default(),
            points_on: Vec::new(),
            solid_points: Vec::new(),
            edit_points: Vec::new(),
            solid_grip_cache: Default::default(),
            // OURS: FoldFace's first angle.
            fold_angle: 10.0,
            sel_points: Vec::new(),
            picked_edge_curves: Default::default(),
            hidden_points: Vec::new(),
            cull: Default::default(),
            soft: Default::default(),
            auto_points_off: Default::default(),
            grip_drag: None,
            clip_depth_drag: None,
            gum_follow: None,
            gum_last_click: None,
            sel_rect_cmd: None,
            sel_rect_anchor: None,
            sel_parts: Vec::new(),
            part_kinds: [true; 3],
            sel_type_filter: None,
            last_created: Vec::new(),
            created_seen: std::collections::HashSet::new(),
            gum_carry: None,
            prev_selection: Vec::new(),
            seen_selection: Vec::new(),
            shift: false,
            pick_lock: None,
            ref_snap: None,
            fillet_two: None,
            one_shot_key: None,
            gum: None,
            gum_face: Default::default(),
            gum_typed: None,
            gum_alt: None,
            #[cfg(test)]
            gum_last: 0.0,
            divider: None,
            float_drag: None,
            float_resize: None,
            dock_resize: None,
            gizmo_grab: None,
            chooser: None,
            refocus: false,
            pick_for: None,
            pick_resumed: false,
            typed_set: Vec::new(),
            set_picks: Vec::new(),
            set_pick_xy: Vec::new(),
            box_top: None,
            recent_store: None,
            print_settings: None,
            print_saved: None,
            print_target: None,
        };
        app.width = (app.scene.area[0] + app.scene.area[2]) as u32;
        app.sync();
        app
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.height = height;
        self.width = width;
        self.hud.apply_interface_scale(width, height);
        let [x, y, w, h] = self.hud.bands(width, height).viewport;
        self.scene.set_area(x, y, w, h);
        self.sync();
    }

    /// Turns the application chrome on (menus, toolbars, panels) and re-lays the
    /// viewports into its viewport region. The chrome runs the host's own commands and
    /// the native catalog's; every other entry says it is not implemented (rule 4).
    pub fn enable_chrome(&mut self) -> Result<(), String> {
        let mut keys: BTreeSet<String> = self
            .runner
            .catalog()
            .entries()
            .iter()
            .filter(|e| {
                matches!(e.executor, Executor::Native(id)
                    if crate::commands::NATIVE_HOST_COMMANDS.contains(&id))
            })
            .map(|e| e.key.clone())
            .collect();
        keys.extend(HOST_CHROME_KEYS.iter().map(|k| k.to_string()));
        keys.extend(HOST_DISPATCH_KEYS.iter().map(|k| k.to_string()));
        self.hud.enable_chrome(&keys)?;
        if self.width > 0 {
            self.resize(self.width, self.height);
        }
        Ok(())
    }

    /// Applies a changed interface, text or icon size: the chrome, then the viewports in
    /// the room it leaves them.
    fn relay_chrome(&mut self) {
        self.hud.reapply_interface_scale();
        let [x, y, w, h] = self.hud.bands(self.width, self.height).viewport;
        self.scene.set_area(x, y, w, h);
    }

    /// Menu and toolbar commands use the same history path as keyboard/typed commands.
    /// View > Theme / Interface Scale / Show Unavailable (ui.py `set_shell_theme`,
    /// `set_interface_scale`, `set_show_unavailable`): applied live and saved under the
    /// shared keys. OURS: today's app applies a scale choice after a restart; the
    /// native host can re-lay its chrome at once, so it does.
    fn view_preference(&mut self, key: &str) -> Changed {
        use narwhal_host_chrome::{
            VIEW_ICON_SIZE, VIEW_SCALE, VIEW_SHOW_UNAVAILABLE, VIEW_TEXT_SIZE, VIEW_THEME,
        };
        let size = [VIEW_TEXT_SIZE, VIEW_ICON_SIZE]
            .iter()
            .enumerate()
            .find_map(|(k, pre)| Some((k, key.strip_prefix(pre)?.parse::<i64>().ok()?)));
        use narwhal_ui_core::theme::ThemeId;
        let saved = if let Some(name) = key.strip_prefix(VIEW_THEME) {
            let t = match name {
                "dark" => ThemeId::Dark,
                _ => ThemeId::Light,
            };
            crate::ui::set_theme(t);
            (
                "theme",
                serde_json::Value::from(if t == ThemeId::Dark { "dark" } else { "light" }),
            )
        } else if let Some(p) = key
            .strip_prefix(VIEW_SCALE)
            .and_then(|p| p.parse::<i64>().ok())
        {
            self.hud.scale_percent = Some(p);
            self.relay_chrome();
            ("interface_scale", p.into())
        } else if let Some((k, p)) = size {
            self.hud.size_percents[k] = p;
            self.relay_chrome();
            (crate::prefs::SIZE_KEYS[k], p.into())
        } else if key == VIEW_SHOW_UNAVAILABLE {
            self.hud.show_unavailable = !self.hud.show_unavailable;
            ("show_unavailable", self.hud.show_unavailable.into())
        } else {
            self.hud.cmd.message(format!("{key}: not implemented yet"));
            return Changed {
                redraw: true,
                ..Changed::default()
            };
        };
        self.hud.sync_view_prefs();
        if let Some(path) = self.prefs_path.clone() {
            if let Err(e) = crate::prefs::save_key(&path, saved.0, saved.1) {
                self.report_prefs_write_error(e);
            }
        }
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Changed::default()
        }
    }

    fn run_chrome_command(&mut self, key: &str) -> Changed {
        // MEASURED ui.py `_toolbar_cancel`: Esc for a running command or typed text,
        // else "Cancel: no command is running".
        if key.eq_ignore_ascii_case("cancel") {
            if self.busy().is_none() && self.hud.cmd.text().is_empty() {
                self.hud.cmd.message("Cancel: no command is running");
                self.sync();
                return Changed {
                    redraw: true,
                    ..Default::default()
                };
            }
            return self.key(Key::Esc, 0, "");
        }
        if !key.eq_ignore_ascii_case("undo") && !key.eq_ignore_ascii_case("redo") {
            self.retire_prompts();
        }
        if !key.eq_ignore_ascii_case("undo")
            && !key.eq_ignore_ascii_case("redo")
            && self.runner.active_name().is_some()
        {
            let step = self.runner.feed(Input::Cancel);
            let _ = self.log(step);
        }
        // Today's app echoes no "> name" for a toolbar or menu command; the command's
        // help line shows instead.
        let mut changed = self.run_name(key);
        if changed.geometry {
            // A command that keeps its selection (Flip) asked the next rebuild to keep
            // it; the chrome input that ran this rebuilds once more, so the request
            // stands for that rebuild too (as for the typed command).
            let keeps = !self.scene.keep_after_rebuild.is_empty();
            self.scene.rebuild();
            if keeps {
                self.scene.keep_after_rebuild = self.scene.selected_ids();
            }
            changed.upload = true;
        }
        self.sync();
        changed
    }

    /// A toolbar button with macro / preset answers (`ui.sidebar_click`): a prompting
    /// command starts and each answer is typed at its prompt while it runs; a one-line
    /// host command (`SetView World Top`) takes the answers on its line, and so does
    /// SetDisplayMode, which the catalog knows but the host runs without a prompt.
    fn run_toolbar(&mut self, command: &str, answers: &[String], has_rest: bool) -> Changed {
        let prompts = !command.eq_ignore_ascii_case("SetDisplayMode");
        let mut changed = if prompts && self.runner.resolve(command).is_some() {
            let mut c = self.run_chrome_command(command);
            for answer in answers {
                if self.runner.active_name().is_none() {
                    break;
                }
                let t = self.type_text(&format!("{answer}\n"));
                c.redraw |= t.redraw;
                c.geometry |= t.geometry;
                c.upload |= t.upload;
            }
            c
        } else {
            let mut line = command.to_owned();
            for a in answers {
                line.push(' ');
                line.push_str(a);
            }
            self.run_chrome_command(&line)
        };
        if has_rest {
            self.hud.cmd.message(format!(
                "{command}: the part of this button after the first pick is not replayed yet -- set the remaining options at the prompt"
            ));
        }
        changed.redraw = true;
        changed
    }

    /// A wheel turn at window `(x, y)`. `Some` when the chrome took it (the
    /// pointer is over a panel, bar or menu): the viewport must not zoom.
    pub fn chrome_wheel(&mut self, x: f64, y: f64, notches: f64) -> Option<Changed> {
        let hud = &mut self.hud;
        let chrome = hud.chrome.as_ref()?;
        chrome
            .wheel(x, y, notches, &mut hud.chrome_state)
            .then(|| Changed {
                redraw: true,
                ..Default::default()
            })
    }

    /// Pointer or Escape input for the chrome. `None` when the chrome is off or the
    /// input is not its own (the viewport takes it).
    pub fn chrome_input(&mut self, input: ChromeInput) -> Option<Changed> {
        // An exact effect computing on its worker: panel presses wait (wheel and hover do not).
        if self.exact_job.is_some() && matches!(input, ChromeInput::PointerDown { .. }) {
            return Some(Changed::default());
        }
        let pointer = match input {
            ChromeInput::PointerDown { x, y, .. } => Some([x, y]),
            _ => None,
        };
        let actions = self.hud.chrome.as_mut()?.event(input);
        if actions.is_empty() {
            return None;
        }
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        for a in actions {
            if let Some(c) = self.library_action(&a) {
                changed.geometry |= c.geometry;
                changed.upload |= c.upload;
                continue;
            }
            if let Some(c) = self.ai_action(&a) {
                changed.geometry |= c.geometry;
                changed.upload |= c.upload;
                continue;
            }
            if let Some(c) = self.report_action(&a) {
                if a == ChromeAction::ReportFocus(true) {
                    // A press in the box puts the caret under the pointer (P-F5).
                    let k = pointer.and_then(|[x, y]| {
                        let ly = self.height as f64 - y;
                        self.hud.chrome.as_ref()?.report_caret_at(x, ly)
                    });
                    if let Some(k) = k {
                        self.hud.chrome_state.report.place(k, false);
                    }
                }
                changed.geometry |= c.geometry;
                changed.upload |= c.upload;
                continue;
            }
            let c = match a {
                ChromeAction::RunCommand(key) if key.starts_with("__view_") => {
                    self.view_preference(&key)
                }
                ChromeAction::RunCommand(key) => self.run_chrome_command(&key),
                ChromeAction::RunToolbar {
                    command,
                    answers,
                    has_rest,
                } => self.run_toolbar(&command, &answers, has_rest),
                ChromeAction::NotImplemented(what) => {
                    let msg = match self.toolbar_label(&what) {
                        // MEASURED ui.py NarwhalToolbarButton.execute: an unbuilt
                        // toolbar command logs "<button text> is not implemented yet".
                        Some(label) => format!("{label} is not implemented yet"),
                        None => format!("{what}: not implemented in the native host yet"),
                    };
                    self.hud.cmd.message(msg);
                    Changed::default()
                }
                ChromeAction::Unbound(label) => {
                    // MEASURED ui.py sidebar_click.
                    self.hud
                        .cmd
                        .message(format!("{label}: nothing bound to that button"));
                    Changed::default()
                }
                ChromeAction::MenuNotImplemented(what) => {
                    // MEASURED ui.py NARWHAL_OT_menu_todo.execute.
                    self.hud
                        .cmd
                        .message(format!("{what} is not implemented yet"));
                    Changed::default()
                }
                ChromeAction::SetToolbarTab(t) => {
                    self.hud.chrome_state.active_tab = Some(t);
                    Changed::default()
                }
                ChromeAction::SetDockTab(t) => {
                    self.show_dock(t);
                    if t == narwhal_host_chrome::DockTab::Library {
                        self.library_refresh();
                    }
                    Changed::default()
                }
                ChromeAction::CloseDock => {
                    self.set_dock_open(false);
                    Changed::default()
                }
                ChromeAction::UndockPanel => {
                    self.undock_panel();
                    Changed::default()
                }
                ChromeAction::RedockPanel => {
                    self.set_dock_float(None);
                    Changed::default()
                }
                ChromeAction::FloatResizeGrab { x, y } => {
                    if let Some([fx, fy, fw, fh]) = self.hud.chrome_state.dock_float {
                        self.float_resize = Some((x - (fx + fw), y - (fy + fh)));
                    }
                    Changed::default()
                }
                ChromeAction::DockResizeGrab { x } => {
                    let r = narwhal_host_chrome::Chrome::regions_state(
                        self.width,
                        self.height,
                        &self.hud.chrome_state,
                    );
                    self.dock_resize = Some(x - r.right[0]);
                    Changed::default()
                }
                ChromeAction::FloatGrab { x, y } => {
                    if let Some([fx, fy, ..]) = self.hud.chrome_state.dock_float {
                        self.float_drag = Some((x - fx, y - fy));
                    }
                    Changed::default()
                }
                ChromeAction::SetCurrentLayer(row) => {
                    if let (Some(id), Some(a)) =
                        (self.layer_of(row), self.history.authority.as_mut())
                    {
                        let name = a.doc.layer(id).map(|l| l.name.clone()).unwrap_or_default();
                        let done = a.set_current_layer(id);
                        // MEASURED (today): "Default is the current layer".
                        return Some(self.after_layer_edit(
                            done.map(|_| format!("{name} is the current layer")),
                        ));
                    }
                    Changed::default()
                }
                ChromeAction::ToggleLayerVisible(row) | ChromeAction::ToggleLayerLocked(row) => {
                    let visible = matches!(a, ChromeAction::ToggleLayerVisible(_));
                    self.toggle_layer(row, visible)
                }
                // The swatch opens the arbitrary colour dialog, as the Python app
                // opens a full colour picker (not only a fixed palette).
                ChromeAction::PickLayerColor(row) => {
                    let color = self
                        .hud
                        .chrome_state
                        .layers
                        .iter()
                        .find(|l| l.id == row)
                        .map(|l| l.color);
                    if let (Some(c), Some(_)) = (color, self.layer_of(row)) {
                        self.open_dialog(
                            narwhal_host_chrome::Dialog::Color(
                                narwhal_host_chrome::panels::color_dialog::ColorDialog::new(c),
                            ),
                            dialogs::Purpose::LayerColor(row),
                        );
                    }
                    Changed::default()
                }
                ChromeAction::OpenLayerMenu(row) => {
                    if self.layer_of(row).is_some() {
                        let at = self.layer_menu_at(pointer);
                        return Some(self.open_layer_menu(row, at));
                    }
                    Changed::default()
                }
                ChromeAction::LayerNamePress(row) => return Some(self.layer_name_press(row)),
                ChromeAction::LayerSearchFocus(on) => {
                    self.hud.chrome_state.layer_search_focused = on;
                    Changed::default()
                }
                ChromeAction::NewLayer => return Some(self.layer_title_new()),
                ChromeAction::PropertiesDetails => return Some(self.properties_details()),
                ChromeAction::ToggleDropdown => {
                    let st = &mut self.hud.chrome_state;
                    st.library.menu = None;
                    st.dropdown_open = !st.dropdown_open;
                    Changed::default()
                }
                ChromeAction::DropdownPick(k) => {
                    use narwhal_host_chrome::DockTab;
                    self.hud.chrome_state.dropdown_open = false;
                    match self.hud.chrome_state.dock_tab {
                        DockTab::Library => return self.library_dropdown_pick(k),
                        DockTab::AiAssistant => return Some(self.ai_pick_model(k)),
                        DockTab::BugReport => {
                            let n = narwhal_host_chrome::panels::report::CATEGORIES.len();
                            if k < n {
                                self.hud.chrome_state.report.category = k;
                            }
                        }
                        _ => {}
                    }
                    Changed::default()
                }
                ChromeAction::OpenCurrentLayerMenu => {
                    if let Some(row) = self.hud.chrome_state.current_layer {
                        let at = self.layer_menu_at(pointer);
                        return Some(self.open_layer_menu(row, at));
                    }
                    Changed::default()
                }
                ChromeAction::EditProperty(field) => self.edit_property(field, pointer),
                ChromeAction::ToggleOsnap(k) => {
                    self.toggle_osnap(k);
                    self.save_prefs_quietly();
                    Changed::default()
                }
                ChromeAction::SetDisplayScope(all) => {
                    self.hud.chrome_state.display.all = all;
                    Changed::default()
                }
                ChromeAction::SetDisplayMode(name) => self.display_panel_mode(&name),
                ChromeAction::ActivateViewport(k) => {
                    if k < self.scene.views.len() {
                        self.scene.active = k;
                        self.sync_cplane();
                    }
                    Changed::default()
                }
                ChromeAction::LibraryNextCategory
                | ChromeAction::LibraryAddCurrent
                | ChromeAction::LibraryInsert(_)
                | ChromeAction::LibrarySearchFocus(_)
                | ChromeAction::LibraryMenu(_)
                | ChromeAction::LibraryForm(_)
                | ChromeAction::ReportNextCategory
                | ChromeAction::ReportFocus(_)
                | ChromeAction::ReportToggle(_)
                | ChromeAction::ReportSubmit
                | ChromeAction::AiFocus(_)
                | ChromeAction::AiToggleSettings
                | ChromeAction::AiNextProvider
                | ChromeAction::AiToggleConsent
                | ChromeAction::AiSaveSettings
                | ChromeAction::AiCancelSettings
                | ChromeAction::AiSend
                | ChromeAction::AiNewChat
                | ChromeAction::AiDecide(_)
                | ChromeAction::AiRefreshModels
                | ChromeAction::AiToggleReasoning
                | ChromeAction::AiToggleInsecure
                | ChromeAction::AiToggleBuild
                | ChromeAction::MenuOpened(_)
                | ChromeAction::MenuClosed
                | ChromeAction::Redraw
                | ChromeAction::Consumed => Changed::default(),
            };
            changed.geometry |= c.geometry;
            changed.upload |= c.upload;
        }
        if changed.geometry {
            self.scene.rebuild();
            changed.upload = true;
        }
        self.sync();
        Some(changed)
    }

    /// The viewport commands: `MaxViewport` (toggle, MEASURED help: maximizes the active
    /// viewport), `4View` (MEASURED help: the first run shows the four viewports at the
    /// same size, the next restores the default view angles and CPlanes) and
    /// `SetView [World] Top|Bottom|Front|Back|Right|Left|Perspective` (sets the active view's direction
    /// and projection; the CPlane stays, as the help says for Perspective -- OURS for
    /// the others, whose CPlane reset is an option not modelled here).
    fn view_command(&mut self, line: &str) -> Option<Result<(), String>> {
        let mut words = line.split_whitespace();
        let name = words.next()?.trim_start_matches(['_', '-', '!']);
        let s = &mut self.scene;
        if name.eq_ignore_ascii_case("ViewGizmo") {
            let on = !self.hud.view_gizmo_enabled;
            self.set_view_gizmo(on);
            return Some(Ok(()));
        }
        // OneView (#1755): the CPlane follows the view (`one_view`).
        if name.eq_ignore_ascii_case("OneView") {
            let args: Vec<&str> = words.collect();
            if args.is_empty() {
                // The option prompt (`one_view`, a curve tool); Enter applies.
                let _ = self.curve_tool_command("OneView");
                return Some(Ok(()));
            }
            return Some(self.one_view_command(&args));
        }
        if name.eq_ignore_ascii_case("MaxViewport") {
            s.maximize(!s.maximized);
            return Some(Ok(()));
        }
        // MEASURED (help: viewport_arrangement): the active viewport splits or closes.
        if name.eq_ignore_ascii_case("SplitViewportHorizontal") {
            return Some(s.split_view(true));
        }
        if name.eq_ignore_ascii_case("SplitViewportVertical") {
            return Some(s.split_view(false));
        }
        if name.eq_ignore_ascii_case("CloseViewport") {
            return Some(s.close_view().map_err(|e| format!("CloseViewport: {e}")));
        }
        if name.eq_ignore_ascii_case("3View") {
            s.three_views();
            return Some(Ok(()));
        }
        if name.eq_ignore_ascii_case("4View") {
            if s.views.len() != 4 || s.rects != crate::layout::four() {
                s.four_views();
            } else if s.maximized {
                s.maximize(false);
            } else {
                for (v, n) in s.views.iter_mut().zip(crate::FOUR_VIEWS) {
                    v.camera.set_named(n);
                    v.name = n.to_string();
                }
            }
            return Some(Ok(()));
        }
        if !name.eq_ignore_ascii_case("SetView") {
            return None;
        }
        let first = words.next().unwrap_or("");
        let mut view = first;
        let cplane = first.eq_ignore_ascii_case("CPlane");
        if cplane || view.eq_ignore_ascii_case("World") {
            view = words.next().unwrap_or("");
        }
        // B28.1 MEASURED live: bare SetView asks "Choose coordinate system", and
        // SetView World asks "Choose world view".
        if view.is_empty() {
            let system = (!first.is_empty()).then_some(!cplane);
            self.vpc = Some(viewport_cmds::Running::SetView(system));
            self.vpc_ask();
            return Some(Ok(()));
        }
        if cplane {
            return Some(self.set_view_cplane(view).ok_or_else(|| {
                format!("SetView: CPlane views are Top, Bottom, Left, Right, Front and Back, not {view}")
            }));
        }
        if view.eq_ignore_ascii_case("TwoPointPerspective") {
            return Some(Err(
                "SetView: TwoPointPerspective is not implemented yet".into()
            ));
        }
        let Some(v) = crate::camera::NAMED_VIEWS
            .iter()
            .chain(crate::camera::OPPOSITE_VIEWS.iter())
            .find(|v| v.name.eq_ignore_ascii_case(view))
        else {
            return Some(Err(format!(
                "SetView: type \"SetView World Top|Bottom|Front|Back|Right|Left|Perspective\" ({} is not implemented in the native host yet)",
                if view.is_empty() { "the interactive prompt" } else { view }
            )));
        };
        // #1605 (see `set_pane_world_view`): the world view's CPlane axes, origin kept.
        let k = s.active;
        self.set_pane_world_view(k, v.name);
        self.sync_cplane();
        Some(Ok(()))
    }

    /// `Open <path>`, `Save [<path>]` and `SaveAs <path>` through the authoritative
    /// document (narwhal_host_document). The file dialogs are not implemented yet, so a
    /// missing path is refused by name. Save with no opened document first stores the
    /// host's objects in a new document (refusing what it cannot store exactly).
    fn file_command(&mut self, line: &str) -> Option<Result<String, String>> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let word = word
            .trim_start_matches(['_', '-', '!'])
            .to_ascii_lowercase();
        let path = rest.trim().trim_matches('"');
        let mut path = (!path.is_empty()).then(|| std::path::PathBuf::from(path));
        let untitled = self.doc_file().is_none();
        // file_commands: SaveAs always asks; Save asks only for an Untitled document;
        // Open asks after the unsaved-changes question (unsaved::Replace::Open).
        let request = match word.as_str() {
            "saveas" => Some(self.save_request("Save As")),
            "saveastemplate" if path.is_none() => Some(self.template_request()),
            "save" if untitled => Some(self.save_request("Save")),
            "open" => None,
            // OURS (native extra): an image on the clipboard is offered before the chooser.
            "picture" if path.is_none() && self.clipboard.get_image().is_some() => None,
            w => self.command_request(w),
        };
        // The system chooser blocks the event loop: with no typed path, defer it to
        // after this input finishes, so the echo and help line are drawn (and logged)
        // before the dialog opens (MEASURED today run9 lifecycle/save_cycle 07: "> Open"
        // and Open's help line show while the chooser is up). Test choosers run inline.
        if path.is_none()
            && self.dialogs
            && self.chooser.is_none()
            && !self.deferred_running
            && (request.is_some() || word == "open")
        {
            self.deferred_file = Some(line.to_string());
            return Some(Ok(String::new()));
        }
        if path.is_none() && self.dialogs {
            if let Some(req) = request {
                let name = match word.as_str() {
                    "saveas" => "SaveAs".to_string(),
                    "saveastemplate" => templates::NAME.to_string(),
                    w => format!("{}{}", w[..1].to_ascii_uppercase(), &w[1..]),
                };
                match self.choose_full(req) {
                    Chosen::Path(p) => path = Some(p),
                    // file_commands: "<Command> cancelled".
                    Chosen::Cancelled => return Some(Ok(format!("{name} cancelled"))),
                    Chosen::Unavailable => return Some(Ok(typed_hint(&name))),
                }
            }
        }
        Some(match word.as_str() {
            "open" => self.guard(unsaved::Replace::Open(path)),
            "revert" => self.revert(!line.trim_start().starts_with('-')),
            "new" => match path {
                None => self.guard(unsaved::Replace::New),
                Some(p) => self
                    .template_to_open(&p.to_string_lossy())
                    .and_then(|p| self.guard(unsaved::Replace::Template(p))),
            },
            "close" => self.guard(unsaved::Replace::Close),
            "exit" => self.guard(unsaved::Replace::Exit),
            "save" | "saveas" => self.guarded_save(path, word == "saveas"),
            "saveastemplate" => self.save_as_template(rest, path),
            "incrementalsave" => self.incremental_save(),
            "saveacopy" => self.save_a_copy(),
            "insert" => match path {
                Some(p) => self.begin_insert(p),
                None => Err("Insert: type \"Insert <path>\"".into()),
            },
            "picture" => match path {
                Some(p) => self.begin_picture(p),
                None => self.picture_source(),
            },
            "units" => self.units_command(rest, line.trim_start().starts_with('-')),
            "print" => match path {
                Some(p) => Ok(self.print_typed(&p)),
                None => self.print_command(),
            },
            // #67: `Purge <type>` purges that table only; `Purge Layers=No` (the per-table
            // options, with `=`) goes to `exchange`.
            "purge" if !rest.trim().is_empty() && !rest.contains('=') => self.purge_type(rest),
            "import" | "export" | "purge" => self.exchange(&word, path),
            _ => return None,
        })
    }

    /// Import / Insert / Export / Purge through the authoritative document, ONE Undo step
    /// each (Export changes nothing). A missing path is refused by name (typed runs).
    fn exchange(&mut self, word: &str, path: Option<std::path::PathBuf>) -> Result<String, String> {
        let title = format!("{}{}", word[..1].to_ascii_uppercase(), &word[1..]);
        // Export's CDRVersion option, typed before the path (OURS syntax:
        // `Export CDRVersion=17 <path>`; the app's option defaults to 15).
        let mut cdr_version = "15".to_string();
        let path = match (word, path) {
            ("export", Some(p)) => {
                let text = p.to_string_lossy().into_owned();
                match text.split_once(' ') {
                    Some((option, rest))
                        if option.to_ascii_lowercase().starts_with("cdrversion=") =>
                    {
                        cdr_version = option["cdrversion=".len()..].to_string();
                        if cdr_version != "15" && cdr_version != "17" {
                            return Err(format!(
                                "Export: CDRVersion must be 15 or 17, not {cdr_version}"
                            ));
                        }
                        Some(std::path::PathBuf::from(rest.trim().trim_matches('"')))
                    }
                    _ => Some(p),
                }
            }
            (_, p) => p,
        };
        // Purge's per-table options (reference help), typed on the line:
        // `Purge Layers=No Groups=No`. Every table defaults to Yes.
        let mut tables = narwhal_host_document::PurgeTables::default();
        if let ("purge", Some(p)) = (word, &path) {
            tables = purge_tables(&p.to_string_lossy())?;
        }
        let path = match (word, path) {
            ("purge", _) => std::path::PathBuf::new(),
            (_, Some(p)) => p,
            (_, None) => return Err(format!("{title}: type \"{title} <path>\"")),
        };
        self.ensure_authority()
            .map_err(|e| format!("{title}: {e}"))?;
        let ids: Vec<narwhal_host_document::Id> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| narwhal_host_document::Id(o.id))
            .collect();
        let flat = ["svg", "pdf", "ai", "cdr"].iter().any(|e| {
            path.extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case(e))
        });
        // The document's objects before an Import: the ones after it that are new are
        // what arrived, and today's Import selects them (import_commands `select_by_names`).
        let before: std::collections::HashSet<[u8; 16]> = if word == "import" {
            self.scene.doc.objects.iter().map(|o| o.id).collect()
        } else {
            Default::default()
        };
        let done = if word == "import" {
            self.history.import_message(&path)
        } else if word == "export" && flat && !ids.is_empty() {
            self.export_2d(&path, &cdr_version)
        } else if word == "export" && iges_export::is_iges(&path) {
            self.iges_write(&path)
        } else {
            let a = self.history.authority.as_mut().expect("set above");
            match word {
                "export" if ids.is_empty() => Err("select objects first".into()),
                "export" => a.export(&ids, &path).map(|m| {
                    m.unwrap_or_else(|| {
                        format!("Exported {} object(s) to {}", ids.len(), path.display())
                    })
                }),
                _ => a.purge(tables),
            }
        }
        .map_err(|e| format!("{title}: {e}"))?;
        if word != "export" {
            self.history.refresh_all(&mut self.scene.doc)?;
            self.scene.selected.clear();
            self.scene.rebuild();
            if word == "import" {
                let arrived: Vec<[u8; 16]> = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .map(|o| o.id)
                    .filter(|id| !before.contains(id))
                    .collect();
                self.scene.reselect(&arrived);
                // The command loop rebuilds after a file command; keep them selected.
                self.scene.keep_after_rebuild = arrived;
            }
        }
        Ok(done)
    }

    fn open_file(&mut self, path: Option<std::path::PathBuf>) -> Result<String, String> {
        self.drain_save();
        let path = path.ok_or(
            "Open: type \"Open <path>\" (the file dialog is not implemented in the native host yet)",
        )?;
        // #1310: the file is staged by the load payload executor, hydrated into an owned
        // document and committed against the revision it was requested for.
        self.begin_load(path, lifecycle::LoadKind::Open)
    }

    /// The host revision a load is requested and committed against (#1310).
    pub fn load_revision(&self) -> crate::load_open::Revision {
        crate::load_open::Revision {
            generation: self.generation,
            document: self
                .history
                .authority
                .as_ref()
                .map_or(0, |a| a.doc.revision()),
            objects: self.scene.doc.objects.len() as u64,
        }
    }

    /// Commits a hydrated payload as the document, exactly as today's Open: a fresh
    /// history (no Undo step back to the previous document) and an unmodified document.
    /// Refused, with nothing changed, if the host moved on since the load was requested.
    pub fn commit_loaded(&mut self, h: crate::load_open::Hydrated) -> Result<String, String> {
        self.commit_loaded_with(h, None)
    }

    /// [`App::commit_loaded`] with display data already built off the event loop.
    pub(crate) fn commit_loaded_with(
        &mut self,
        h: crate::load_open::Hydrated,
        display: Option<crate::PreparedDisplay>,
    ) -> Result<String, String> {
        if h.requested != self.load_revision() {
            return Err(
                "Open: the document changed while the file was loading; nothing was opened".into(),
            );
        }
        for line in h.lost {
            self.hud.cmd.message(format!("Open: {line}"));
        }
        let n = h.shown.objects.len();
        self.history = History::with_authority(h.authority);
        match display {
            Some(p) => self.scene.install_document(h.shown, p),
            None => {
                let layout = self.history.authority.as_ref();
                let layout = layout.and_then(|a| a.doc.viewport_layout());
                let cameras = self.scene.empty_window().opened_cameras(layout);
                let display = crate::Scene::prepare_display(&h.shown, &cameras);
                self.scene.install_document(h.shown, display);
            }
        }
        self.generation += 1;
        self.restore_saved_layout();
        Ok(format!("Opened {} ({n} objects)", h.path.display()))
    }

    fn save_file(
        &mut self,
        path: Option<std::path::PathBuf>,
        save_as: bool,
    ) -> Result<String, String> {
        let path = match (path, save_as) {
            (Some(p), _) => p,
            (None, false) => self
                .doc_file()
                .ok_or("Save: type \"Save <path>\" (no file dialog is available here)")?,
            (None, true) => {
                return Err(
                    "SaveAs: type \"SaveAs <path>\" (no file dialog is available here)".into(),
                )
            }
        };
        // MEASURED file_commands._normalise: no extension saves the project; any other
        // extension than .narwhal / .3dm is refused (Export writes those).
        let path = match path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
        {
            None => {
                let mut p = path.into_os_string();
                p.push(".narwhal");
                std::path::PathBuf::from(p)
            }
            Some(e) if e == "narwhal" || e == "3dm" => path,
            Some(e) => {
                let name = path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into());
                return Err(format!(
                    "Save: '{name}': saving as .{e} is not implemented yet -- use .narwhal, \
                     or Export to .3dm .step .ai .pdf .svg"
                ));
            }
        };
        if let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) {
            if !folder.is_dir() {
                return Err(format!(
                    "Save: the folder '{}' does not exist -- nothing was saved",
                    folder.display()
                ));
            }
        }
        self.ensure_authority().map_err(|e| format!("Save: {e}"))?;
        let shot = self.thumbnail.as_mut().map(|f| f(&self.scene, self.mode));
        // An aligned plane shown over a viewport's own is not what is saved.
        self.auto_cplane_lift();
        let layout = self.scene.layout_json();
        self.sync_history_cplanes();
        let a = self.history.authority.as_mut().expect("set above");
        let mut note = String::new();
        match shot {
            Some(Ok((w, h, px))) => {
                if let Err(e) = a.doc.set_preview(w, h, px, false) {
                    note = format!(" (no preview image: {})", e.message());
                }
            }
            Some(Err(e)) => note = format!(" (no preview image: {e})"),
            None => {}
        }
        // The panes (cameras, construction planes, layout) are saved with the document.
        a.doc.set_viewport_layout(&layout);
        a.doc.set_viewport_views(self.scene.document_views());
        if self.background_saves && crate::authority::is_narwhal(&path) {
            return self.start_background_save(path, note);
        }
        // Never written alongside a background save (today's save_queue.drain).
        self.drain_save();
        let a = self.history.authority.as_mut().expect("set above");
        let copy = a
            .save_or_copy(&path)
            .map_err(|e| format!("Save: {}", crate::authority::save_hint(&e, &path)))?;
        if let Some(e) = a.doc.preview_error() {
            note = format!(" ({e})");
        }
        if copy {
            // MEASURED file_commands.write_document: the .3dm route's message (a copy:
            // not added to the recent files, the document keeps its own file).
            return Ok(format!(
                "Exported {} object(s) to {} -- the model's own file is unchanged{note}",
                self.scene.doc.objects.len(),
                path.display()
            ));
        }
        self.history
            .authority
            .as_mut()
            .expect("set above")
            .suggested = None;
        self.recent_add(&path);
        Ok(format!("Saved {}{note}", path.display()))
    }

    /// Makes the host's objects authoritative (a new document holding them as one step)
    /// if no document is yet; what cannot be stored exactly is refused.
    pub fn ensure_authority(&mut self) -> Result<(), String> {
        if self.history.authority.is_none() {
            let mut a = crate::authority::Authority::new()?;
            a.apply(&[], &self.scene.doc.objects)?;
            self.history.authority = Some(a);
        }
        Ok(())
    }

    /// Re-reads the display cache from the authority (after Undo/Redo or an AI batch).
    /// Exact OCCT solids the authority does not hold (given on the command line) stay.
    pub fn refresh_display(&mut self) -> Result<(), String> {
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.selected.clear();
        self.scene.rebuild();
        Ok(())
    }

    /// What the AI link may know about the host this frame.
    pub fn host_facts(&self) -> crate::automation::HostFacts {
        use crate::automation::{Panel, ViewFact};
        let a = self.history.authority.as_ref();
        let cam = self.scene.camera();
        let [origin, xaxis, yaxis, zaxis] = cam.cplane;
        let st = &self.hud.chrome_state;
        crate::automation::HostFacts {
            ui_ready: true,
            document_generation: self.generation,
            title: a
                .and_then(|a| a.doc.path())
                .and_then(|p| p.file_name())
                .map_or("Untitled".into(), |n| n.to_string_lossy().into_owned()),
            current_layer: a.and_then(|a| a.layer().ok()),
            active_command: self.runner.active_name().map(str::to_string),
            command_phase: None,
            cplane: Some(narwhal_host_automation::Frame {
                origin,
                xaxis,
                yaxis,
                zaxis,
            }),
            view: Some(ViewFact {
                name: self.scene.views[self.scene.active].name.clone(),
                projection: if cam.parallel { "ORTHO" } else { "PERSP" },
            }),
            named_views: crate::camera::NAMED_VIEWS
                .iter()
                .map(|v| v.name.to_string())
                .collect(),
            display_modes: vec!["Wireframe".into(), "Shaded".into()],
            panels: narwhal_host_chrome::DockTab::ALL
                .iter()
                .map(|t| Panel {
                    id: t.name().to_ascii_lowercase().replace(' ', "_"),
                    open: self.hud.chrome.is_some() && st.dock_tab == *t,
                    tabs: vec![t.name().to_string()],
                    active_tab: (st.dock_tab == *t).then(|| t.name().to_string()),
                })
                .collect(),
            prompt: self.runner.prompt().map(str::to_string),
            prompt_options: Vec::new(),
            history: self
                .hud
                .cmd
                .transcript()
                .iter()
                .rev()
                .take(20)
                .rev()
                .cloned()
                .collect(),
            selection: Some(self.selected_ids()),
            parts: Some(self.part_facts()),
        }
    }

    /// One frame of the AI link: facts, pump, document changes, queued actions, card.
    pub fn automation_frame(&mut self) -> Changed {
        let mut changed = Changed::default();
        if self.automation.is_none() {
            return changed;
        }
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("AI link: {e}"));
            self.automation = None;
            changed.redraw = true;
            return changed;
        }
        let facts = self.host_facts();
        let (Some(link), Some(a)) = (self.automation.as_mut(), self.history.authority.as_mut())
        else {
            return changed;
        };
        link.pump(&mut a.doc, &facts);
        let edited = a.doc.revision() != self.seen_revision;
        self.seen_revision = a.doc.revision();
        let actions = link.auto.take_actions();
        let card = link.auto.pending_review().map(crate::automation::card_text);
        if edited && self.refresh_display().is_ok() {
            changed.geometry = false;
            changed.upload = true;
            changed.redraw = true;
        }
        for action in actions {
            self.host_action(action);
            changed.redraw = true;
            changed.upload = true;
        }
        if self.hud.review != card {
            self.hud.review = card;
            changed.redraw = true;
        }
        if changed.redraw {
            self.sync();
        }
        changed
    }

    /// The document layer behind Layers-panel row `row` (rows are numbered from 1 in
    /// document order).
    fn layer_of(&self, row: u64) -> Option<narwhal_host_document::Id> {
        let a = self.history.authority.as_ref()?;
        a.doc
            .layers()
            .get((row as usize).checked_sub(1)?)
            .map(|l| l.id)
    }

    /// Toggles a layer's visibility or lock as one Undo step and redisplays.
    fn toggle_layer(&mut self, row: u64, visible: bool) -> Changed {
        let Some(id) = self.layer_of(row) else {
            return Changed::default();
        };
        let a = self.history.authority.as_mut().expect("layer_of found one");
        let l = a.doc.layer(id).expect("listed").clone();
        let done = if visible {
            a.set_layer_flags(id, Some(!l.visible), None)
        } else {
            a.set_layer_flags(id, None, Some(!l.locked))
        };
        // MEASURED (today's _dispatch_layer_action): "Default is off", "... is locked".
        if done.is_ok() {
            let state = match visible {
                true if l.visible => "off",
                true => "on",
                false if l.locked => "unlocked",
                false => "locked",
            };
            self.hud.cmd.message(format!("{} is {state}", l.name));
        }
        let all = done.and_then(|_| self.history.refresh_all(&mut self.scene.doc));
        self.scene.selected.clear();
        self.scene.rebuild();
        if let Err(e) = all {
            self.hud.cmd.message(format!("Layers: {e}"));
        }
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// The anchor of a Layers row menu: the clicked cell (no pointer: the viewport's
    /// top-left inset); `open_layer_menu` keeps it inside through `ui::popup_fit`.
    fn layer_menu_at(&self, pointer: Option<[f64; 2]>) -> [f64; 2] {
        match pointer {
            Some(p) => p,
            None => self.popup_at(None),
        }
    }

    fn popup_at(&self, pointer: Option<[f64; 2]>) -> [f64; 2] {
        use narwhal_ui_core::layer_popup::menu_frame;
        let Some([x, y]) = pointer else {
            let v = self.hud.bands(self.width, self.height).viewport;
            return [v[0] + 20.0, v[1] + 40.0];
        };
        let f = menu_frame([0.0; 2]);
        let (w, h) = (self.width as f64, self.height as f64);
        let px = if x + f[2] > w { (x - f[2]).max(0.0) } else { x };
        let py = if y + f[3] > h { (h - f[3]).max(0.0) } else { y };
        [px, py]
    }

    /// Flips one Osnap popup row (a mode, Disable, Project or SnapToLocked) and keeps
    /// the popup open on the new state (the reference application's Osnap control stays up).
    fn toggle_osnap_row(&mut self, k: usize) {
        self.toggle_osnap(k);
        let v = self.hud.bands(self.width, self.height).viewport;
        self.hud.osnap_popup = Some((
            [v[0] + 20.0, v[1] + 40.0],
            crate::ui::osnap_rows(&self.osnap),
        ));
    }

    /// Toggles osnap row `k` ([`crate::ui::osnap_rows`] order) and refreshes the panel.
    fn toggle_osnap(&mut self, k: usize) {
        use narwhal_host_snaps::Mode;
        let s = &mut self.osnap;
        // MEASURED (today's osnap_panel_click): "End off", "Osnap is off", "Project is on".
        let msg = match k {
            k if k < Mode::ALL.len() => {
                let m = Mode::ALL[k];
                let on = !s.enabled.contains(m);
                s.set(m, on);
                Some(format!("{} {}", m.label(), if on { "on" } else { "off" }))
            }
            k if k == Mode::ALL.len() => {
                s.disabled = !s.disabled;
                Some(format!(
                    "Osnap is {}",
                    if s.disabled { "off" } else { "on" }
                ))
            }
            k if k == Mode::ALL.len() + 1 => {
                s.project = !s.project;
                Some(format!(
                    "Project is {}",
                    if s.project { "on" } else { "off" }
                ))
            }
            _ => {
                s.snap_to_locked = !s.snap_to_locked;
                None
            }
        };
        if let Some(msg) = msg {
            self.hud.cmd.message(msg);
        }
        self.hud.chrome_state.osnap = self.osnap_panel_state();
    }

    /// Layers-panel Match Properties: layer row `row` takes layer row `from`'s colour,
    /// print colour and print width as ONE Undo step; its name, parent, visibility and
    /// lock stay (OURS: the properties the layer table stores besides its state).
    pub(super) fn match_layer_properties(&mut self, row: u64, from: u64) -> Changed {
        let (Some(id), Some(src)) = (self.layer_of(row), self.layer_of(from)) else {
            return Changed::default();
        };
        let a = self.history.authority.as_mut().expect("layer_of found one");
        let s = a.doc.layer(src).expect("listed").clone();
        let mut l = a.doc.layer(id).expect("listed").clone();
        l.color = s.color;
        l.plot_color = s.plot_color;
        l.plot_weight = s.plot_weight;
        let msg = format!("Layer '{}' matches '{}'", l.name, s.name);
        let done = a.edit_layer(l);
        self.after_layer_edit(done.map(|_| msg))
    }

    /// A layer colour swatch: sets the layer's colour as ONE Undo step.
    pub(super) fn set_layer_color(&mut self, row: u64, rgb: [u8; 3]) -> Changed {
        let Some(id) = self.layer_of(row) else {
            return Changed::default();
        };
        let a = self.history.authority.as_mut().expect("layer_of found one");
        let mut l = a.doc.layer(id).expect("listed").clone();
        l.color = [rgb[0], rgb[1], rgb[2], l.color[3]];
        let done = a.edit_layer(l);
        self.after_layer_edit(done.map(|_| String::new()))
    }

    /// A layer context-menu entry, each ONE Undo step.
    fn layer_menu(&mut self, row: u64, item: narwhal_ui_core::layer_popup::MenuItem) -> Changed {
        use narwhal_ui_core::layer_popup::MenuItem;
        let Some(id) = self.layer_of(row) else {
            return Changed::default();
        };
        let name = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.layer(id))
            .map(|l| l.name.clone())
            .unwrap_or_default();
        match item {
            // The Python app's layer menu "Select Objects": selects the objects on
            // this layer that can be picked (shown, unlocked; layer and parents on and
            // unlocked) -- added to the selection.
            // "Select Sublayer Objects" (help: this layer and its sub-layers): the same
            // filter over the layer's whole subtree.
            MenuItem::SelectObjects | MenuItem::SelectSublayerObjects => {
                let Some(a) = self.history.authority.as_ref() else {
                    return Changed::default();
                };
                let deep = item == MenuItem::SelectSublayerObjects;
                let under = |mut l: narwhal_host_document::Id| {
                    let mut seen = 0;
                    while l != narwhal_host_document::Id::NIL && seen < 4096 {
                        if l == id {
                            return true;
                        }
                        if !deep {
                            return false;
                        }
                        l = a
                            .doc
                            .layer(l)
                            .map_or(narwhal_host_document::Id::NIL, |x| x.parent);
                        seen += 1;
                    }
                    false
                };
                let pick: Vec<[u8; 16]> = a
                    .doc
                    .objects()
                    .filter(|o| {
                        under(o.attributes.layer)
                            && o.attributes.visible
                            && o.attributes.mode == 0
                            && crate::authority::layer_shown(&a.doc, o.attributes.layer)
                            && !crate::authority::layer_locked(&a.doc, o.attributes.layer)
                    })
                    .map(|o| o.id.0)
                    .collect();
                let mut ids = self.scene.selected_ids();
                ids.extend(pick.iter().copied());
                self.scene.reselect(&ids);
                self.hud.cmd.message(format!(
                    "{} object(s) selected on layer {name:?}",
                    pick.len()
                ));
                self.sync();
                return Changed {
                    redraw: true,
                    ..Default::default()
                };
            }
            // "One Layer On" (ONE Undo step): this layer and its parents on, every
            // other layer off. The current layer cannot be off, so this layer becomes
            // current (as OneLayerOn); locks are untouched.
            MenuItem::OneLayerOn => {
                let a = self.history.authority.as_mut().expect("layer_of found one");
                let mut keep = vec![id];
                let mut p = a
                    .doc
                    .layer(id)
                    .map_or(narwhal_host_document::Id::NIL, |l| l.parent);
                while p != narwhal_host_document::Id::NIL && !keep.contains(&p) {
                    keep.push(p);
                    p = a
                        .doc
                        .layer(p)
                        .map_or(narwhal_host_document::Id::NIL, |l| l.parent);
                }
                let layers = a.doc.layers().to_vec();
                let current = a.doc.current_layer();
                let mut tx = a.doc.begin("Layer");
                let mut done = Ok(());
                if current != id {
                    done = tx.set_current_layer(id).map_err(|e| e.to_string());
                }
                for mut l in layers {
                    let on = keep.contains(&l.id);
                    if done.is_ok() && l.visible != on {
                        l.visible = on;
                        done = tx.set_layer(l).map_err(|e| e.to_string());
                    }
                }
                let done = done.map(|_| {
                    tx.commit();
                    format!("{name} is the only layer on")
                });
                return self.after_layer_edit(done);
            }
            // With a selection: move it to this layer as ONE Undo step. Without one the
            // Python app starts ChangeLayer for objects; the native ChangeLayer has no
            // object-picking step yet, so say so (rule 4).
            MenuItem::ChangeObjectLayer => {
                let ids = self.selected_ids();
                if ids.is_empty() {
                    self.hud
                        .cmd
                        .message("Change Object Layer: select objects first".to_string());
                    return Changed {
                        redraw: true,
                        ..Default::default()
                    };
                }
                let a = self.history.authority.as_mut().expect("layer_of found one");
                let done = a
                    .set_properties(&ids, None, Some(id))
                    .map(|n| format!("Moved {n} object(s) to layer {name:?}"));
                return self.keep_selection_after_edit(done);
            }
            // "Copy Objects to Layer" (help: copies the selected objects to the layer):
            // exact copies (master and recipe kept) as ONE Undo step; the originals
            // stay selected.
            MenuItem::CopyObjectsToLayer => {
                let ids = self.selected_ids();
                if ids.is_empty() {
                    self.hud
                        .cmd
                        .message("Copy Objects to Layer: select objects first".to_string());
                    return Changed {
                        redraw: true,
                        ..Default::default()
                    };
                }
                let a = self.history.authority.as_mut().expect("layer_of found one");
                let copies: Result<Vec<_>, String> = ids
                    .iter()
                    .map(|&i| a.doc.duplicate_object(i).map_err(|e| e.to_string()))
                    .collect();
                let done = copies.and_then(|copies| {
                    let n = copies.len();
                    let mut tx = a.doc.begin("Copy Objects to Layer");
                    for mut o in copies {
                        o.attributes.layer = id;
                        tx.add_object(o).map_err(|e| e.to_string())?;
                    }
                    tx.commit();
                    Ok(format!("Copied {n} object(s) to layer {name:?}"))
                });
                return self.keep_selection_after_edit(done);
            }
            // "Duplicate Layer" (help: the layer with its attributes) and "Duplicate
            // Layer and Objects" (with all of its objects): ONE Undo step each.
            MenuItem::DuplicateLayer | MenuItem::DuplicateLayerAndObjects => {
                let objects = item == MenuItem::DuplicateLayerAndObjects;
                let a = self.history.authority.as_mut().expect("layer_of found one");
                let made = {
                    let mut tx = a.doc.begin("Duplicate Layer");
                    let made = tx.duplicate_layer_with(id, objects);
                    if made.is_ok() {
                        tx.commit();
                    }
                    made
                };
                let done = made.map_err(|e| e.to_string()).map(|new| {
                    let copy = a.doc.layer(new).map(|l| l.name.clone()).unwrap_or_default();
                    format!("Duplicated layer {name:?} as {copy:?}")
                });
                return self.after_layer_edit(done);
            }
            _ => {}
        }
        let a = self.history.authority.as_mut().expect("layer_of found one");
        let done = match item {
            MenuItem::SelectObjects
            | MenuItem::SelectSublayerObjects
            | MenuItem::OneLayerOn
            | MenuItem::ChangeObjectLayer
            | MenuItem::CopyObjectsToLayer
            | MenuItem::DuplicateLayer
            | MenuItem::DuplicateLayerAndObjects => {
                unreachable!("handled above")
            }
            MenuItem::NewLayer => a
                .new_layer(narwhal_host_document::Id::NIL)
                .map(|n| created_layer_message(&a.doc, n)),
            MenuItem::NewSublayer => a.new_layer(id).map(|n| created_layer_message(&a.doc, n)),
            MenuItem::Delete => a.delete_layer(id),
            MenuItem::Rename => {
                let old = a.doc.layer(id).expect("listed").name.clone();
                self.renaming = Some(id);
                self.hud
                    .cmd
                    .message(format!("New name for layer {old:?} (Enter to keep it)"));
                return Changed {
                    redraw: true,
                    ..Default::default()
                };
            }
        };
        self.after_layer_edit(done)
    }

    /// Redisplays after a layer edit and reports it.
    fn after_layer_edit(&mut self, done: Result<String, String>) -> Changed {
        // Not an edit of the objects: the selection stays (by id; the refresh re-lists).
        let ids = self.scene.selected_ids();
        let all = done.and_then(|m| self.history.refresh_all(&mut self.scene.doc).map(|_| m));
        self.scene.rebuild();
        self.scene.reselect(&ids);
        match all {
            Ok(m) if !m.is_empty() => self.hud.cmd.message(m),
            Ok(_) => {}
            Err(e) => self.hud.cmd.message(format!("Layers: {e}")),
        }
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// The Layers panel rows from the document's layer table.
    fn sync_layers(&mut self) {
        let Some(a) = self.history.authority.as_ref() else {
            return;
        };
        let current = a.layer().ok();
        let st = &mut self.hud.chrome_state;
        st.layers = crate::authority::layer_tree(&a.doc)
            .into_iter()
            .map(|(k, depth)| {
                let l = &a.doc.layers()[k];
                narwhal_host_chrome::LayerRow {
                    depth,
                    id: k as u64 + 1,
                    name: l.name.clone(),
                    color: [l.color[0], l.color[1], l.color[2]],
                    visible: l.visible,
                    locked: l.locked,
                }
            })
            .collect();
        st.current_layer = a
            .doc
            .layers()
            .iter()
            .position(|l| Some(l.id) == current)
            .map(|k| k as u64 + 1);
        // MEASURED today's status bar (ui.py `_statusbar_layer_name` ->
        // statusbar.resolve_layer_name): with a selection the Layer pane names the selected
        // objects' layer, or "varies" across several; with none, the current layer (an
        // opened file's own, e.g. the fixture's "Layer 01").
        let picked: std::collections::BTreeSet<narwhal_host_document::Id> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .filter_map(|o| a.doc.object(narwhal_host_document::Id(o.id)))
            .map(|o| o.attributes.layer)
            .collect();
        let name = match picked.len() {
            0 => current
                .and_then(|id| a.doc.layer(id))
                .map(|l| l.name.clone()),
            1 => picked
                .iter()
                .next()
                .and_then(|&id| a.doc.layer(id))
                .map(|l| l.name.clone()),
            _ => Some("varies".to_string()),
        };
        if let Some(name) = name {
            self.hud.set_layer_name(&name);
        }
    }

    /// Performs one queued view/panel/layer action from the AI link.
    fn host_action(&mut self, action: crate::automation::HostAction) {
        use crate::automation::HostAction as A;
        match action {
            A::StandardView(n) | A::NamedView(n) => {
                let line = format!("SetView World {n}");
                if let Some(Err(msg)) = self.view_command(&line) {
                    self.hud.cmd.message(msg);
                }
            }
            A::Projection(p) => self.scene.camera_mut().parallel = p == "parallel",
            A::DisplayMode(m) => match crate::render::parse_mode(&m) {
                Ok(mode) => self.set_mode(mode),
                Err(msg) => self.hud.cmd.message(msg),
            },
            A::ShowPanel(id) => {
                match narwhal_host_chrome::DockTab::ALL
                    .iter()
                    .find(|t| t.name().to_ascii_lowercase().replace(' ', "_") == id)
                {
                    Some(t) => self.show_dock(*t),
                    None => self.hud.cmd.message(format!("{id}: no such panel")),
                }
            }
            A::SetCurrentLayer(id) => {
                if let Some(a) = self.history.authority.as_mut() {
                    if let Err(e) = a.set_current_layer(id) {
                        self.hud.cmd.message(format!("Layers: {e}"));
                    }
                }
            }
        }
    }

    /// The approval card's buttons: runs (or declines) the pending AI batch.
    pub fn decide_review(&mut self, allow: bool) -> Changed {
        let facts = self.host_facts();
        if let (Some(link), Some(a)) = (self.automation.as_mut(), self.history.authority.as_mut()) {
            let msg = match link.auto.decide(&mut a.doc, &facts, allow) {
                Ok(_) if allow => "AI request approved".to_string(),
                Ok(_) => "AI request declined".to_string(),
                Err(e) => format!("AI request: {e}"),
            };
            self.hud.cmd.message(msg);
        }
        self.hud.review = None;
        let _ = self.refresh_display();
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// The camera of the visible view under window pixel `(x, y)`, if any.
    fn view_camera(&self, x: f64, y: f64) -> Option<&crate::camera::Camera> {
        self.scene
            .view_at(x, y)
            .map(|k| &self.scene.views[k].camera)
    }

    /// Makes the view under `(x, y)` active (reference application: clicking a viewport activates it)
    /// and hands its construction plane to commands; true when it changed.
    /// The text of the toolbar button whose left or right command is `key`.
    pub(crate) fn toolbar_label(&self, key: &str) -> Option<String> {
        let chrome = self.hud.chrome.as_ref()?;
        chrome.toolbar_tabs().iter().find_map(|(_, buttons)| {
            buttons
                .iter()
                .find(|b| {
                    b.command.as_deref() == Some(key) || b.right_command.as_deref() == Some(key)
                })
                .map(|b| b.text.clone())
        })
    }

    pub fn activate_at(&mut self, x: f64, y: f64) -> bool {
        let changed = match self.scene.view_at(x, y) {
            Some(k) if k != self.scene.active => {
                self.scene.active = k;
                true
            }
            _ => false,
        };
        self.mode = self.scene.views[self.scene.active].mode;
        self.sync_cplane();
        changed
    }

    fn sync_cplane(&mut self) {
        let [origin, x, y, z] = self.scene.camera().cplane;
        self.runner.cplane = narwhal_command_core::protocol::CPlane { origin, x, y, z };
    }

    fn modes(&self) -> Modes {
        Modes {
            osnap: self.hud.flag("osnap") || self.osnap.one_shot.is_some(),
            suspend: self.alt,
            first_point: self.from().is_none(),
            grid: self.hud.flag("grid_snap"),
            // Holding Shift at a point prompt inverts Ortho (on while held when off,
            // off while held when on); it only ever acts with a previous point.
            ortho: self.hud.flag("ortho") != self.shift,
            grid_spacing: self.scene.views[self.scene.active].grid.snap_spacing,
            ortho_angle: self.ortho_angle,
        }
    }

    /// The running command's previous point (Ortho / lock / rubber band reference).
    fn from(&self) -> Option<P3> {
        if let Some(b) = self.ref_base() {
            return Some(b);
        }
        if let Some(p) = self.guide_base() {
            return Some(p);
        }
        self.runner.preview_points().last().copied()
    }

    /// The nearest picked point of the running command within the snap radius, and its
    /// pixel distance (`_in_progress_snap_targets`; End or Point snaps).
    fn in_progress_snap(
        &self,
        camera: &crate::camera::Camera,
        x: f64,
        y: f64,
        modes: Modes,
    ) -> Option<(P3, f64)> {
        if !modes.osnap {
            return None;
        }
        let active = self.osnap.active(modes.suspend, modes.first_point);
        if !(active.contains(narwhal_host_snaps::Mode::End)
            || active.contains(narwhal_host_snaps::Mode::Point))
        {
            return None;
        }
        let mut picked = self.runner.preview_points();
        picked.extend(self.crv3_picked());
        picked
            .into_iter()
            .filter_map(|p| {
                let s = snap::project(camera, p)?;
                let d = (s.0 - x).hypot(s.1 - y);
                (d <= self.osnap.radius_px).then_some((p, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn snapped(&self, x: f64, y: f64) -> Option<Snapped> {
        let hit = self.snapped_free(x, y);
        let hit = self.ref_constrained(x, y, hit);
        self.pick_locked(x, y, hit)
    }

    fn snapped_free(&self, x: f64, y: f64) -> Option<Snapped> {
        #[cfg(test)]
        self.snap_searches.set(self.snap_searches.get() + 1);
        let mut planar_camera = *self.view_camera(x, y)?;
        let from = match self.guide_base() {
            Some(_) => self.from(),
            None => self.runner.active_name().and(self.from()),
        };
        self.snap_cache.borrow_mut().set_guides(&self.guides.lines);
        if let Some(base) = from.filter(|_| self.hud.flag("planar")) {
            let [origin, _, _, normal] = planar_camera.cplane;
            let height: f64 = (0..3).map(|i| (base[i] - origin[i]) * normal[i]).sum();
            planar_camera.cplane[0] = [0, 1, 2].map(|i| origin[i] + normal[i] * height);
        }
        let camera = &planar_camera;
        let lock = from.and(self.lock);
        let modes = self.modes();
        let occluder = self.occluder_at(x, y);
        let hit = snap::snap_cached(
            &mut self.snap_cache.borrow_mut(),
            camera,
            &self.scene.doc,
            &self.scene.exact,
            occluder.as_deref(),
            x,
            y,
            modes,
            (from, lock),
            &self.osnap,
        );
        // MEASURED ui.pick_point + snap_at: a step measuring along an axis (Box/Cylinder
        // height, Vertical, an extrusion distance) projects the cursor onto that axis
        // instead of the CPlane; an object snap still wins, and Grid snap rounds the
        // distance along the axis (`_grid_snap_axis_point`).
        // MEASURED ui._in_progress_snap_targets: the running command's picked points are
        // End/Point targets (how a polyline closes on its own start); they are not in
        // the document until the command finishes, so the document snapper cannot see
        // them. The nearer of the two on screen wins (`osnap.best_on_screen`).
        let hit = match self.in_progress_snap(camera, x, y, modes) {
            Some((p, d)) => {
                let doc_d = hit
                    .filter(|h| matches!(h.kind, Some(snap::SnapKind::Osnap(_))))
                    .and_then(|h| snap::project(camera, h.point))
                    .map(|s| (s.0 - x).hypot(s.1 - y));
                if doc_d.is_some_and(|dd| dd <= d) {
                    hit
                } else {
                    Some(snap::Snapped {
                        point: p,
                        kind: Some(snap::SnapKind::Osnap(narwhal_host_snaps::Mode::End)),
                    })
                }
            }
            None => hit,
        };
        if hit.is_some_and(|h| matches!(h.kind, Some(snap::SnapKind::Osnap(_)))) {
            return hit;
        }
        if let Some(axis) = self.runner.axis_constraint().or_else(|| self.crv3_axis()) {
            let (o, d) = camera.ray(x, y);
            if let Some(mut p) = snap::ray_axis_point(o, d, axis.0, axis.1) {
                if modes.grid && modes.grid_spacing > 0.0 {
                    p = snap::grid_along_axis(p, axis.0, axis.1, modes.grid_spacing);
                }
                return Some(snap::Snapped {
                    point: p,
                    kind: None,
                });
            }
        }
        hit
    }

    /// Recompute everything the UI shows from the current state.
    /// The Display panel's mode button: sets `name` on the active pane, or on every
    /// pane when "Apply to" is All (MEASURED Blender host behaviour, `display_panel_click`).
    fn display_panel_mode(&mut self, name: &str) -> Changed {
        let mode = match crate::render::parse_mode(name) {
            Ok(m) => m,
            Err(msg) => {
                self.hud.cmd.message(msg);
                return Changed::default();
            }
        };
        if self.hud.chrome_state.display.all {
            for v in &mut self.scene.views {
                v.mode = mode;
            }
            self.mode = mode;
        } else {
            self.set_mode(mode);
        }
        // MEASURED (today's set_display_mode): "<viewport>: <mode>", joined by "; ".
        let panes: Vec<usize> = if self.hud.chrome_state.display.all {
            (0..self.scene.views.len()).collect()
        } else {
            vec![self.scene.active]
        };
        let msg: Vec<String> = panes
            .into_iter()
            .filter_map(|k| self.scene.views.get(k))
            .map(|v| format!("{}: {}", v.name, mode.name()))
            .collect();
        self.hud.cmd.message(msg.join("; "));
        Changed::default()
    }

    /// The Display panel's rows: implemented modes and each pane's mode.
    fn sync_display_panel(&mut self) {
        self.hud.chrome_state.report.available = report::AVAILABLE;
        let name = |m: Mode| m.name();
        let d = &mut self.hud.chrome_state.display;
        d.modes = Mode::IMPLEMENTED.iter().map(|m| m.name().into()).collect();
        d.viewports = self
            .scene
            .views
            .iter()
            .map(|v| (v.name.clone(), name(v.mode).to_string()))
            .collect();
        d.active = self.scene.active;
    }

    /// SetDisplayMode: the active pane's display mode (the reference application keeps one per viewport).
    pub fn set_mode(&mut self, mode: Mode) {
        let k = self.scene.active;
        self.scene.views[k].mode = mode;
        self.mode = mode;
    }

    /// Starts keeping preferences in `path`: its saved settings apply now and later
    /// changes are written back ([`App::save_prefs`]).
    pub fn load_prefs(&mut self, path: std::path::PathBuf) {
        if let Some(problem) = crate::prefs::problem(&path) {
            // Never a crash: the session starts on the defaults and says so.
            eprintln!("narwhal-host: Preferences: {problem}");
            self.hud.cmd.message(format!("Preferences: {problem}"));
        }
        let p = crate::prefs::load(&path);
        self.hud.scale_percent = crate::prefs::interface_scale_percent(&path);
        self.hud.size_percents = crate::prefs::size_percents(&path);
        self.hud.show_unavailable = crate::prefs::show_unavailable(&path);
        self.hud.view_gizmo_enabled = crate::prefs::view_gizmo(&path);
        self.hud.view_gizmo_all_panes = crate::prefs::view_gizmo_all_panes(&path);
        let (compact, labels) = crate::prefs::layout_preset(&path);
        self.hud.chrome_state.compact = compact;
        self.hud.chrome_state.toolbar_labels = labels;
        self.scene.gradient = crate::prefs::gradient_view(&path);
        self.hud.sync_view_prefs();
        for (key, on) in [
            ("grid_snap", p.grid_snap),
            ("ortho", p.ortho),
            ("planar", p.planar),
            ("osnap", !p.osnap_disabled),
            ("gumball", p.gumball),
        ] {
            if self.hud.flag(key) != on {
                self.hud.toggle(key);
            }
        }
        self.osnap.enabled = p.osnap_modes;
        self.osnap.disabled = p.osnap_disabled;
        self.osnap.project = p.osnap_project;
        if let Some(t) = p.dock_tab.as_deref().and_then(|n| {
            narwhal_host_chrome::DockTab::ALL
                .into_iter()
                .find(|t| t.name() == n)
        }) {
            self.hud.chrome_state.dock_tab = t;
        }
        self.hud.chrome_state.dock_float = p.dock_float;
        self.set_dock_open(p.dock_open);
        if self.width > 0 {
            self.resize(self.width, self.height);
        }
        self.print_saved = p.print_settings.clone();
        self.prefs_seen = Some(p);
        self.load_ai_prefs(&path);
        self.prefs_path = Some(path);
        self.load_keymap();
        self.sync();
    }

    fn current_prefs(&self) -> crate::prefs::Prefs {
        crate::prefs::Prefs {
            grid_snap: self.hud.flag("grid_snap"),
            ortho: self.hud.flag("ortho"),
            planar: self.hud.flag("planar"),
            gumball: self.hud.flag("gumball"),
            osnap_modes: self.osnap.enabled,
            osnap_disabled: self.osnap.disabled || !self.hud.flag("osnap"),
            osnap_project: self.osnap.project,
            dock_tab: Some(self.hud.chrome_state.dock_tab.name().to_string()),
            dock_open: self.hud.chrome_state.dock_open,
            dock_float: self.hud.chrome_state.dock_float,
            print_settings: self.print_saved.clone(),
        }
    }

    /// Shows `tab` in the dock, opening the dock if it was closed.
    pub(crate) fn show_dock(&mut self, tab: narwhal_host_chrome::DockTab) {
        self.hud.chrome_state.dock_tab = tab;
        self.set_dock_open(true);
    }

    /// Undocks the open panel into a floating panel over the viewports (OURS: placed
    /// at the viewports' top right, the docked panel's size, 80% of its height).
    pub(crate) fn undock_panel(&mut self) {
        let s = self.hud.chrome_state.scale;
        let docked = narwhal_host_chrome::ChromeState {
            dock_open: true,
            dock_float: None,
            ..self.hud.chrome_state.clone()
        };
        let r = narwhal_host_chrome::Chrome::regions_state(self.width, self.height, &docked);
        let w = r.right[2] - r.right[0] - docked.rail_w();
        let h = ((r.right[3] - r.right[1]) * 0.8).max(120.0 * s);
        let top = self.height as f64 - r.viewport[3] + 24.0 * s;
        let x = (r.viewport[2] - w - 24.0 * s).max(r.viewport[0]);
        self.set_dock_float(Some([x, top, w, h]));
    }

    /// Moves the docked panel's left edge to window x `edge`: the panel takes or gives
    /// back the viewports' width, neither narrower than `Chrome::DOCK_MIN_W`. Kept for
    /// the session, as today's app's dock area width is.
    pub(crate) fn drag_dock_edge(&mut self, edge: f64) {
        use narwhal_host_chrome::Chrome;
        let st = &self.hud.chrome_state;
        let s = st.scale;
        let r = Chrome::regions_state(self.width, self.height, st);
        let rail_x = r.right[2] - st.rail_w();
        let min = Chrome::DOCK_MIN_W * s;
        let max = (rail_x - r.viewport[0] - min).max(min);
        let w = (rail_x - edge).clamp(min, max) / s;
        if (w - st.dock_width).abs() > 1e-9 {
            self.hud.chrome_state.dock_width = w;
            if self.width > 0 {
                self.resize(self.width, self.height);
            }
        }
    }

    /// Docks (None) or floats the panel; the viewports take or give back its width.
    pub(crate) fn set_dock_float(&mut self, float: Option<[f64; 4]>) {
        self.hud.chrome_state.dock_float = float;
        self.hud.chrome_state.dock_open = true;
        if self.width > 0 {
            self.resize(self.width, self.height);
        }
    }

    /// Opens or closes the dock panel; the viewports take or give back its width.
    pub(crate) fn set_dock_open(&mut self, open: bool) {
        if self.hud.chrome_state.dock_open != open {
            self.hud.chrome_state.dock_open = open;
            if self.width > 0 {
                self.resize(self.width, self.height);
            }
        }
    }

    /// Queues changed preferences for the background writer, reporting a failure on
    /// the command line (a failed write is retried on the next change).
    pub(crate) fn save_prefs_quietly(&mut self) {
        if let Err(e) = self.save_prefs_in_background() {
            self.report_prefs_write_error(e);
        }
    }

    /// A failed preferences write, said on the command line once per session: an
    /// unwritable file otherwise repeats on every event and hides the real feedback
    /// (run6 realenv/prefs_unwritable). Writes are still retried on the next change.
    fn report_prefs_write_error(&mut self, e: String) {
        if !std::mem::replace(&mut self.prefs_write_warned, true) {
            self.hud.cmd.message(format!("Preferences: {e}"));
        }
    }

    pub fn save_prefs(&mut self) -> Result<(), String> {
        // A queued background write must land first, or it could overwrite this one.
        self.prefs_writer.flush();
        if let Some(e) = self.prefs_writer.take_error() {
            self.prefs_seen = None;
            return Err(e);
        }
        let Some(path) = self.prefs_path.clone() else {
            return Ok(());
        };
        let now = self.current_prefs();
        if self.prefs_seen.as_ref() == Some(&now) {
            return Ok(());
        }
        self.prefs_seen = Some(now.clone());
        crate::prefs::save(&path, &now)
    }

    /// Tests: waits for the background writer (no save of its own), as the next
    /// session would find the file.
    #[cfg(test)]
    pub(crate) fn wait_for_prefs_writer(&self) {
        self.prefs_writer.flush();
    }

    /// [`Self::save_prefs`] for the per-event [`Self::sync`]: a change is queued for the
    /// background writer, so a click never waits for the disk; a failed background
    /// write is reported on the next sync and retried on the next change.
    fn save_prefs_in_background(&mut self) -> Result<(), String> {
        if let Some(e) = self.prefs_writer.take_error() {
            self.prefs_seen = None;
            return Err(e);
        }
        let Some(path) = self.prefs_path.clone() else {
            return Ok(());
        };
        let now = self.current_prefs();
        if self.prefs_seen.as_ref() == Some(&now) {
            return Ok(());
        }
        self.prefs_seen = Some(now.clone());
        self.prefs_writer.queue(path, now);
        Ok(())
    }

    pub fn sync(&mut self) {
        self.sync_pick_highlight();
        self.showdir_refresh();
        self.show_edges_refresh();
        self.draft_angle_refresh();
        self.curv_graph_refresh();
        self.show_knots_refresh();
        self.guides_refresh();
        match (&self.hud.choose_popup, self.popup_still) {
            (Some(_), None) => self.popup_still = Some(self.cursor),
            (None, Some(_)) => self.popup_still = None,
            _ => {}
        }
        self.sync_history_cplanes();
        self.sync_grips();
        self.note_object_alignment_fallback();
        self.hud.chrome_state.osnap = self.osnap_panel_state();
        self.sync_history_grids();
        self.sync_wire_styles();
        if let Some(notice) = self
            .history
            .authority
            .as_mut()
            .and_then(|a| a.doc.take_history_purge_notice())
        {
            self.hud.cmd.message(format!(
                "Undo memory limit: purged {} steps; {} Undo and {} Redo steps remain",
                notice.purged_steps, notice.remaining.undo, notice.remaining.redo
            ));
        }

        // Snap only while a Picture placement wants the ghost: an object snap against
        // a large exact solid costs tens of ms, and sync runs on every pointer motion
        // (perf-kk: 30 ms per motion starved the redraws of a right-drag orbit).
        let picture = self
            .cursor
            .filter(|_| self.picturing.is_some())
            .and_then(|(x, y)| self.snapped(x, y))
            .and_then(|s| self.picture_ghost(s.point));
        self.scene.set_picture_preview(picture);
        if let Some(m) = crate::authority::undrawn_message(&crate::authority::take_undrawn()) {
            self.hud.cmd.message(m);
        }
        if let Err(e) = self.save_prefs_in_background() {
            self.report_prefs_write_error(e);
        }
        // `mode` mirrors the active pane (picking and snapping follow what it shows).
        self.mode = self.scene.views[self.scene.active].mode;
        if let Some(a) = self.history.authority.as_ref() {
            let (units, tol) = a.doc.units();
            self.hud.set_units(units);
            self.hud.set_tolerance(tol);
        }
        self.sync_layers();
        self.sync_properties();
        self.sync_display_panel();
        let now = self.selection_names();
        if now != self.seen_selection {
            if !self.seen_selection.is_empty() {
                self.prev_selection = std::mem::take(&mut self.seen_selection);
            }
            self.seen_selection = now;
        }
        let active = self.runner.active_name().is_some();
        // A typed answer (a name or layer path) may hold spaces.
        self.hud.cmd.active = active
            || self.prop_prompt.is_some()
            || self.doc_prompt.is_some()
            || self.inserting.is_some()
            || self.picturing.is_some()
            || self.picture_wait
            || self.annotating.is_some()
            || self.blockc.pending.is_some()
            || self.tooling.is_some()
            || self.crv_tool.is_some()
            || self.tangent.is_some()
            || self.line_mode.is_some()
            || self.crv3.is_some()
            || self.cplaning.is_some()
            || self.objc.is_some()
            || self.shapec.is_some()
            || self.selc.is_some()
            || self.setc.is_some()
            || self.vpc.is_some()
            || self.dragmode_wait
            || self.line_ask.is_some()
            || self.repeat_ask
            || self.layc.is_some()
            || self.zoomdyn.is_some()
            || self.nzc.is_some()
            || self.exc.is_some()
            || self.tracing.is_some()
            || self.selecting
            || self.pick_for.is_some()
            || self.cagec.is_some();
        self.noecho_settle();
        self.one_shot_expire();
        if !self.hud.cmd.active {
            self.ask_prompt = None;
        }
        self.hud.session_from = if self.hud.cmd.active && !active {
            self.hud
                .session_from
                .or(Some(self.hud.cmd.transcript().len().saturating_sub(1)))
        } else {
            None
        };
        self.hud.prompt = self
            .ref_prompt()
            .or_else(|| self.fillet_two_prompt())
            .or_else(|| self.runner.prompt().map(str::to_string))
            .or_else(|| self.session_prompt());
        // A console-line prompt is re-derived at the next frame (`HostUi::encode`).
        self.hud.prompt_from_history = false;
        self.hud.active_modes = self.runner.active_modes();
        #[cfg(test)]
        if let Some(p) = &self.hud.prompt {
            if self.prompts_seen.last() != Some(p) {
                self.prompts_seen.push(p.clone());
            }
        }
        if !active {
            self.lock = None;
        }
        let text = self.hud.cmd.text();
        let completions = if active {
            Vec::new()
        } else {
            self.runner
                .completions(&text, narwhal_ui_core::completion::MAX_COMPLETIONS)
        };
        if completions != self.hud.completions {
            self.hud.highlight = 0;
            self.hud.completions = completions;
        }
        self.sync_cplane();
        self.sync_view_gizmos();
        let occluder = self.occluder_in(self.scene.active);
        let occluder = occluder.as_deref();
        let mut marks = Marks::default();

        let cams: Vec<&crate::camera::Camera> = self
            .scene
            .visible_views()
            .into_iter()
            .map(|k| &self.scene.views[k].camera)
            .collect();
        marks.perspective_pane = self
            .scene
            .visible_views()
            .into_iter()
            .map(|k| self.scene.views[k].is_perspective_pane())
            .collect();
        // A projected mark belongs to a view only inside that view's rect.
        let inside = |cam: &crate::camera::Camera, s: (f64, f64)| cam.contains(s.0, s.1);
        for cam in &cams {
            marks
                .views
                .push(([cam.x0, cam.y0, cam.width, cam.height], String::new()));
            marks.parallel.push(cam.parallel);
            for o in &self.scene.doc.objects {
                // A point cloud: each of its points a simple dot in the object's colour,
                // in every display mode (OURS: the Point style, not a control-point grip).
                if let Geometry::Points(ps) = &o.geometry {
                    let [r, g, b, _] = o.color.map(|v| v as f64 / 255.0);
                    for &p in ps {
                        if !snap::visible(cam, occluder, p) {
                            continue;
                        }
                        if let Some(s) = snap::project(cam, p).filter(|s| inside(cam, *s)) {
                            marks
                                .points
                                .push((s, [r, g, b, 1.0], pd::Style::RoundSimple as u32));
                        }
                    }
                }
                if let Geometry::Point(p) = o.geometry {
                    if !snap::visible(cam, occluder, p) {
                        continue;
                    }
                    if let Some(s) = snap::project(cam, p).filter(|s| inside(cam, *s)) {
                        // MEASURED ui.py `_document_point_locations` / `classify_marker_rows`
                        // (selection_ids=[]): every point object draws RoundControlPoint
                        // in POINT_OBJECT_COLOR, selected or not.
                        let c = crate::ui::token("POINT");
                        marks
                            .points
                            .push((s, c, pd::Style::RoundControlPoint as u32));
                    }
                }
            }
        }
        // Control points (PointsOn): the control polygon and the points, selected ones
        // in the selection colour.
        let shown_points: Vec<_> = self
            .shown_points()
            .into_iter()
            .map(|id| {
                let p = self.control_points(&id);
                let hidden = self.hidden_mask(&id, &p);
                (id, p, hidden)
            })
            .collect();
        let picked: std::collections::HashSet<_> = self.sel_points.iter().copied().collect();
        for cam in &cams {
            for (id, p, hidden) in &shown_points {
                // MEASURED ui.py `_polygon_draw_runs` / `_flat_polygon_spans`: the spans
                // that lie on the curve are not drawn (all of a degree-1 curve's, those
                // inside a polycurve's degree-1 segments), the rest in runs
                // (pure_core split_polygon_runs).
                let flat = self.flat_polygon_spans(id);
                let culled = self.culled_points(cam, id, p);
                for line in self.polygon_rows(id, p.len()) {
                    let runs = match &flat {
                        None => vec![[0, line.len() as u32]],
                        Some(f) => pd::split_polygon_runs(line.len(), false, f)
                            .unwrap_or_else(|_| vec![[0, line.len() as u32]]),
                    };
                    for [start, len] in runs {
                        let run = &line[start as usize..(start + len) as usize];
                        for run in cull_points::shown_runs(run, &culled) {
                            // The view clips the dashes; a point behind the eye breaks the run.
                            marks.polygon.push((
                                [cam.x0, cam.y0, cam.width, cam.height],
                                run.iter().map(|&k| snap::project(cam, p[k])).collect(),
                            ));
                        }
                    }
                }
                for (k, q) in p.iter().enumerate() {
                    if hidden[k] || culled.contains(&k) {
                        continue;
                    }
                    if let Some(s) = snap::project(cam, *q).filter(|s| inside(cam, *s)) {
                        // MEASURED ui.py: ControlPoint in CONTROL_POINT, a selected one
                        // ActivePoint in ACTIVE_CONTROL_POINT_COLOR.
                        let (c, st) = if picked.contains(&(*id, k)) {
                            (crate::ui::ACTIVE_CONTROL_POINT, pd::Style::ActivePoint)
                        } else {
                            (crate::ui::token("CONTROL_POINT"), pd::Style::ControlPoint)
                        };
                        marks.points.push((s, c, st as u32));
                    }
                }
            }
        }
        // ShowKnots' markers (#1850), in every view, drawn as control points are.
        for cam in &cams {
            for q in &self.show_knots.marks {
                if let Some(s) = snap::project(cam, *q).filter(|s| inside(cam, *s)) {
                    marks.points.push((
                        s,
                        crate::ui::token("CONTROL_POINT"),
                        pd::Style::ControlPoint as u32,
                    ));
                }
            }
        }
        // CrvDeviation's marks until Enter: minimum green, maximum red, the interval
        // ends in the point colour, each pair joined by an indicator line.
        let deviation = self.runner.deviation_marks();
        for cam in &cams {
            for &(a, b, kind) in &deviation {
                let c = match kind {
                    1 => [0.0, 0.8, 0.0, 1.0],
                    2 => [0.9, 0.0, 0.0, 1.0],
                    _ => crate::ui::token("POINT"),
                };
                let (sa, sb) = (snap::project(cam, a), snap::project(cam, b));
                for s in [sa, sb].into_iter().flatten() {
                    if inside(cam, s) {
                        marks.points.push((s, c, pd::Style::RoundSimple as u32));
                    }
                }
                if let (Some(sa), Some(sb)) = (sa, sb) {
                    marks.preview.push([sa, sb]);
                }
            }
        }
        // Annotation text, in every view (anchors inside the view only).
        for cam in &cams {
            let mut drawn: Vec<usize> = (0..self.scene.doc.objects.len()).collect();
            drawn.sort_by_key(|&k| {
                let doc = &self.scene.doc;
                doc.draw_order_of(&doc.objects[k].id)
            });
            for k in drawn {
                let o = &self.scene.doc.objects[k];
                // Text drawn in its plane (strokes) needs no screen label.
                let Geometry::Annotation {
                    text: Some((at, text)),
                    strokes,
                    ..
                } = &o.geometry
                else {
                    continue;
                };
                if !strokes.is_empty() {
                    continue;
                }
                if let Some(s) = snap::project(cam, *at).filter(|s| inside(cam, *s)) {
                    let c = if self.scene.selected.contains(&(k as u32)) {
                        crate::render::SELECTED.map(|v| v as f64)
                    } else {
                        o.color.map(|v| v as f64 / 255.0)
                    };
                    marks.labels.push((s, c, text.clone()));
                }
            }
        }
        for (slot, k) in marks.views.iter_mut().zip(self.scene.visible_views()) {
            // The title follows the camera (see `Camera::label`).
            let v = &self.scene.views[k];
            slot.1 = v.label().to_string();
            // WalkAbout (#1889): MEASURED (help) the title changes to "WalkAbout".
            if self.walking(k) {
                slot.1 = walkabout::NAME.to_string();
            }
            if v.locked {
                // LockViewport (#1527): the title says so.
                slot.1.push_str(" (Locked)");
            }
            if v.z_buffer {
                // ShowZBuffer (#1863): so do the greys.
                slot.1.push_str(" (Z-Buffer)");
            }
        }
        marks.maximized = self.scene.maximized;
        self.viewport_tabs(&mut marks);
        marks.active_view = self
            .scene
            .visible_views()
            .iter()
            .position(|&k| k == self.scene.active);
        // The object snap feeds only a running command's marks and previews: an idle
        // hover or a view orbit must not pay for it (perf-kk: a large exact solid made
        // it ~15 ms per pointer motion, which starved the orbit's redraws).
        let section = self.section_live();
        let wants_snap = active
            || section
            || self.crv3.is_some()
            || self.crv_tool.is_some()
            || self.inserting.is_some()
            || self.cagec_wants_point();
        let snapped = self
            .cursor
            .filter(|_| wants_snap)
            .and_then(|(x, y)| self.snapped(x, y));
        let world = self.hud.readout_world();
        // MEASURED ui.py `_track_cursor`: over chrome (toolbars, menus, the bars) the
        // readout keeps its last numbers; inside the viewport area but off every pane it
        // clears.
        let [ax0, ay0, aw, ah] = self.scene.area;
        let over_views = self
            .cursor
            .is_some_and(|(x, y)| x >= ax0 && x < ax0 + aw && y >= ay0 && y < ay0 + ah);
        let coordinates = self.cursor.filter(|_| over_views).and_then(|(x, y)| {
            let camera = self.view_camera(x, y)?;
            // MEASURED ui.py `_track_cursor` -> `pick_point`: the readout is the cursor
            // ray on the pane's CPlane, with no object snap (z 0 over a box in Perspective).
            let p = snap::plane_point(camera, x, y)?;
            // MEASURED ui.py `statusbar_state`: the CPlane pane toggles the readout
            // between CPlane and World coordinates.
            if world {
                return Some(p);
            }
            // MEASURED ui.py `statusbar_state`: CPlane coordinates are on the ACTIVE
            // pane's CPlane (`get_cplane(active_pane_area())`), not the hovered one's
            // (QA run6 hover_tips 10-12: over Front with Top active, "y 0.000").
            let [origin, ax, ay, az] = self
                .scene
                .views
                .get(self.scene.active)
                .map_or(camera.cplane, |v| v.camera.cplane);
            Some([ax, ay, az].map(|axis| (0..3).map(|i| (p[i] - origin[i]) * axis[i]).sum()))
        });
        // A divider between panes is outside every Blender VIEW_3D area, so today keeps
        // the last readout there, as it does over chrome (MEASURED ui.py `_track_cursor`
        // `_point_in_view3d`; run7 splitters_window 01-06 showed "x - y - z -").
        let over_a_view = over_views
            && self
                .cursor
                .is_some_and(|(x, y)| self.scene.view_at(x, y).is_some());
        if over_a_view {
            self.hud.set_coordinates(coordinates);
        }
        let mut ghost = None;
        if active || section || self.crv3.is_some() || self.cagec_wants_point() {
            if let Some(s) = snapped {
                let cursor_cam = self.cursor.and_then(|(x, y)| self.view_camera(x, y));
                if let (Some(k), Some(cam)) = (s.kind, cursor_cam) {
                    if let Some(p) = snap::project(cam, s.point) {
                        marks.snap = Some((p, k.label()));
                    }
                }
                ghost = self.runner.transform_preview(s.point);
            }
            // The dynamic preview is drawn in every view, clipped to it.
            let mut wires = snapped
                .and_then(|s| self.curve3_preview(s.point))
                .or_else(|| snapped.and_then(|s| self.section_preview(s.point)))
                .or_else(|| snapped.and_then(|s| self.command_curve_preview(s.point)))
                .or_else(|| snapped.and_then(|s| self.cagec_preview(s.point)))
                .or_else(|| self.runner.dynamic_preview(snapped.map(|s| s.point)))
                .or_else(|| snapped.map(|s| vec![self.preview_shape(s.point)]))
                .unwrap_or_default();
            // MEASURED preview.preview_circle: at the Radius/Diameter prompt the rubber
            // band runs from the centre to the cursor with the circle (mouse QA #8).
            if let (Some("Circle"), Some(s), [c]) = (
                self.runner.active_name(),
                snapped,
                self.runner.preview_points().as_slice(),
            ) {
                let p = self.runner.prompt().unwrap_or("");
                if p.starts_with("Radius") || p.starts_with("Diameter") {
                    wires.push(vec![*c, s.point]);
                }
            }
            // MEASURED today `ui.GHOST_COLOR` = SELECT_COLOR (parity transform/*_mouse
            // 01/02): the transform ghost draws in the selection yellow; only the band
            // keeps the preview colour.
            if let Some(m) = &ghost {
                for cam in &cams {
                    for line in self.ghost_wires(m) {
                        for w in line.windows(2) {
                            if let (Some(a), Some(b)) =
                                (snap::project(cam, w[0]), snap::project(cam, w[1]))
                            {
                                if let Some(seg) = clip(cam, a, b) {
                                    marks.ghost.push(seg);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(s) = snapped {
                // Reference help (ArrayLinear Preview=Yes): the copies follow the cursor.
                wires.extend(self.array_linear_ghost_wires(s.point));
                wires.extend(self.array_ghost_wires());
                wires.extend(self.array_polar_ghost_wires());
            }
            for cam in &cams {
                for w in wires.iter().flat_map(|w| w.windows(2)) {
                    if let (Some(a), Some(b)) = (snap::project(cam, w[0]), snap::project(cam, w[1]))
                    {
                        if let Some(seg) = clip(cam, a, b) {
                            marks.preview.push(seg);
                        }
                    }
                }
            }
        }
        // VariableFilletSrf / ChamferSrf / OffsetSrf handles (B38.36): the live preview in
        // the preview colour and the handle grips as control points (the edited one
        // active), in every view -- the existing styles, no new one.
        if let Some((wires, grips)) = self.var_handles_display() {
            for cam in &cams {
                for w in wires.iter().flat_map(|w| w.windows(2)) {
                    if let (Some(a), Some(b)) = (snap::project(cam, w[0]), snap::project(cam, w[1]))
                    {
                        if let Some(seg) = clip(cam, a, b) {
                            marks.preview.push(seg);
                        }
                    }
                }
                for (q, on) in &grips {
                    if let Some(s) = snap::project(cam, *q).filter(|s| inside(cam, *s)) {
                        let (c, st) = if *on {
                            (crate::ui::ACTIVE_CONTROL_POINT, pd::Style::ActivePoint)
                        } else {
                            (crate::ui::token("CONTROL_POINT"), pd::Style::ControlPoint)
                        };
                        marks.points.push((s, c, st as u32));
                    }
                }
            }
        }
        // A direct grip drag ghosts the dragged curves, in every view.
        for line in self.grip_ghost_wires() {
            for cam in &cams {
                for w in line.windows(2) {
                    if let (Some(a), Some(b)) = (snap::project(cam, w[0]), snap::project(cam, w[1]))
                    {
                        if let Some(seg) = clip(cam, a, b) {
                            marks.preview.push(seg);
                        }
                    }
                }
            }
        }
        // ShowDir's persistent arrows and a running curve tool's display wires (Dir's
        // arrows), in every view.
        let mut tool_wires = self.showdir.wires.clone();
        tool_wires.extend(self.show_edges.wires.iter().cloned());
        tool_wires.extend(self.curv_graph.wires.iter().cloned());
        tool_wires.extend(self.edge_continuity_wires());
        tool_wires.extend(self.curve_tool_wires(snapped.map(|s| s.point)));
        tool_wires.extend(self.objc_preview_wires());
        tool_wires.extend(self.b2_preview_wires());
        for line in tool_wires {
            for cam in &cams {
                for w in line.windows(2) {
                    if let (Some(a), Some(b)) = (snap::project(cam, w[0]), snap::project(cam, w[1]))
                    {
                        if let Some(seg) = clip(cam, a, b) {
                            marks.preview.push(seg);
                        }
                    }
                }
            }
        }
        // A running Insert previews the file at the cursor, in every view.
        if let Some(s) = snapped.filter(|_| self.inserting.is_some()) {
            for line in self.insert_preview(s.point) {
                for cam in &cams {
                    for w in line.windows(2) {
                        if let (Some(a), Some(b)) =
                            (snap::project(cam, w[0]), snap::project(cam, w[1]))
                        {
                            if let Some(seg) = clip(cam, a, b) {
                                marks.preview.push(seg);
                            }
                        }
                    }
                }
            }
        }
        if let Some(picture) = &self.scene.picture_preview {
            for cam in &cams {
                for k in 0..4 {
                    if let (Some(a), Some(b)) = (
                        snap::project(cam, picture.corners[k]),
                        snap::project(cam, picture.corners[(k + 1) % 4]),
                    ) {
                        if let Some(seg) = clip(cam, a, b) {
                            marks.preview.push(seg);
                        }
                    }
                }
            }
        }
        self.guide_marks(&mut marks, &cams, snapped.map(|s| s.point));
        self.part_marks(&mut marks, &cams);
        self.gumball_marks(&mut marks);
        self.hover_marks(&mut marks);
        // The open property / Osnap / layer popup's keyboard row (drawn highlighted).
        marks.popup_row = self.popup_key_row();
        self.hud.marks = marks;
        // The gizmos sit under each pane's button row, placed from these marks.
        self.sync_view_gizmos();
        // MEASURED `ui._draw_transform_ghost` (parity transform/*_mouse): a command
        // transform ghosts only the selection's WIRES; no shaded copy is drawn.
    }

    /// The selected objects' wireframes under `m`: the transform ghost (MEASURED
    /// `ui._draw_transform_ghost`, drawn in the preview colour in every view).
    fn ghost_wires(&self, m: &[f64; 16]) -> Vec<Vec<P3>> {
        let w = &self.scene.wires;
        let selected = crate::preview::Owners::new(&self.scene.selected);
        let mut out = Vec::new();
        for (k, owner) in w.owner.iter().enumerate() {
            if !selected.contains(*owner) {
                continue;
            }
            let (a, b) = (w.offsets[k] as usize, w.offsets[k + 1] as usize);
            out.push(w.points[a..b].iter().map(|p| geom::apply(m, *p)).collect());
        }
        out
    }

    /// NEW (native): `Array` at "Press Enter to accept" draws the selection's wireframes
    /// at every copy offset (MEASURED `preview.preview_array`, `array_repeated_wires`).
    fn array_ghost_wires(&self) -> Vec<Vec<P3>> {
        let Some((names, offsets)) = self.runner.array_preview_offsets() else {
            return Vec::new();
        };
        self.offset_ghost_wires(&names, &offsets)
    }

    /// `ArrayLinear` at "Second reference point" with Preview=Yes: the selection's
    /// wireframes at every copy offset for the cursor `at` (display only).
    fn array_linear_ghost_wires(&self, at: P3) -> Vec<Vec<P3>> {
        let Some((names, offsets)) = self.runner.array_linear_preview(at) else {
            return Vec::new();
        };
        self.offset_ghost_wires(&names, &offsets)
    }

    /// The wireframes of the objects named `names`, once per offset.
    fn offset_ghost_wires(&self, names: &[String], offsets: &[[f64; 3]]) -> Vec<Vec<P3>> {
        let w = &self.scene.wires;
        let mut out = Vec::new();
        for (k, owner) in w.owner.iter().enumerate() {
            let Some(o) = self.scene.doc.objects.get(*owner as usize) else {
                continue;
            };
            if !names.contains(&o.id_string()) {
                continue;
            }
            let (a, b) = (w.offsets[k] as usize, w.offsets[k + 1] as usize);
            for d in offsets {
                out.push(
                    w.points[a..b]
                        .iter()
                        .map(|p| [p[0] + d[0], p[1] + d[1], p[2] + d[2]])
                        .collect(),
                );
            }
        }
        out
    }

    /// DOCUMENTED (ArrayPolar Preview): at "Press Enter to accept" the selection's
    /// wireframes at every copy's transform (display only).
    fn array_polar_ghost_wires(&self) -> Vec<Vec<P3>> {
        let Some((names, transforms)) = self.runner.array_polar_preview() else {
            return Vec::new();
        };
        let w = &self.scene.wires;
        let mut out = Vec::new();
        for (k, owner) in w.owner.iter().enumerate() {
            let Some(o) = self.scene.doc.objects.get(*owner as usize) else {
                continue;
            };
            if !names.contains(&o.id_string()) {
                continue;
            }
            let (a, b) = (w.offsets[k] as usize, w.offsets[k + 1] as usize);
            for m in &transforms {
                out.push(w.points[a..b].iter().map(|p| geom::apply(m, *p)).collect());
            }
        }
        out
    }

    /// World polyline previewing the running command with the cursor at `at`:
    /// Circle's radius step a circle, Rectangle/Box's second corner the rectangle,
    /// otherwise the rubber band from the previous point.
    fn preview_shape(&self, at: P3) -> Vec<P3> {
        let pts = self.runner.preview_points();
        let Some(&last) = pts.last() else {
            return Vec::new();
        };
        let name = self.runner.active_name().unwrap_or("");
        match (name, pts.len()) {
            ("Circle", 1) => {
                let r = ((at[0] - last[0]).powi(2) + (at[1] - last[1]).powi(2)).sqrt();
                (0..=64)
                    .map(|i| {
                        let t = std::f64::consts::TAU * i as f64 / 64.0;
                        [last[0] + r * t.cos(), last[1] + r * t.sin(), last[2]]
                    })
                    .collect()
            }
            ("Rectangle" | "Box", 1) => vec![
                last,
                [at[0], last[1], last[2]],
                [at[0], at[1], last[2]],
                [last[0], at[1], last[2]],
                last,
            ],
            // MEASURED preview.preview_rotate (`_axis_circle`): at the angle prompt, the
            // circle about the CPlane normal through the cursor, then the radius line.
            ("Rotate", 1) => {
                let z = self.runner.cplane.z;
                let v = [at[0] - last[0], at[1] - last[1], at[2] - last[2]];
                let k = v[0] * z[0] + v[1] * z[1] + v[2] * z[2];
                let u = [v[0] - k * z[0], v[1] - k * z[1], v[2] - k * z[2]];
                if (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt() <= 1e-9 {
                    return Vec::new();
                }
                let w = [
                    z[1] * u[2] - z[2] * u[1],
                    z[2] * u[0] - z[0] * u[2],
                    z[0] * u[1] - z[1] * u[0],
                ];
                (0..=64)
                    .map(|i| {
                        let (s, c) = (std::f64::consts::TAU * i as f64 / 64.0).sin_cos();
                        [0, 1, 2].map(|j| last[j] + c * u[j] + s * w[j])
                    })
                    .chain([last])
                    .collect()
            }
            // MEASURED preview.preview_rotate (parity transform/rotate_mouse/02): after the
            // first reference point, the reference line and the line to the cursor, both
            // from the centre.
            ("Rotate", 2) => vec![pts[1], pts[0], at],
            // MEASURED preview.preview_scale (parity transform/scale_mouse/02): one line
            // from the BASE point to the cursor at every step.
            ("Scale" | "Scale1D" | "Scale2D", _) => vec![pts[0], at],
            // Every placed segment plus the rubber band to the cursor.
            ("Polyline", _) => pts.iter().copied().chain([at]).collect(),
            _ => vec![last, at],
        }
    }

    /// Performs a command effect on the document (one Undo record) and returns the
    /// APPLIED text, whether the document changed, or the reason it was refused.
    fn perform(&mut self, effect: Effect) -> Result<(String, bool), String> {
        // With control points selected, Move / Rotate / Scale move the POINTS.
        if !self.sel_points.is_empty() {
            let m = match &effect {
                Effect::Move(_, v) => Some(geom::translation(*v)),
                Effect::Transform { m, copy: false, .. } => Some(*m),
                _ => None,
            };
            if let Some(m) = m {
                let n = self.move_points(&m)?;
                return Ok((n.to_string(), n > 0));
            }
        }
        // With faces or edges of a solid picked, Move / the Gumball move THEM.
        if !self.sel_parts.is_empty() {
            let m = match &effect {
                Effect::Move(_, v) => Some(geom::translation(*v)),
                Effect::Transform { m, copy: false, .. } => Some(*m),
                Effect::Transform { copy: true, .. } => {
                    return Err("copying faces and edges of a solid is not implemented yet".into())
                }
                // Never the whole solid when only its parts are picked.
                // Never the whole solid when only its parts are picked: the faces go.
                Effect::Delete(_) => return self.delete_faces(),
                _ => None,
            };
            if let Some(m) = m {
                let n = self.move_parts(&m)?;
                return Ok((n.to_string(), n > 0));
            }
        }
        let effect = match effect {
            Effect::Surface(r) => return self.surface_effect(*r),
            Effect::Extrude(r) => return self.extrude_effect(r),
            Effect::Curves(r) => return self.curves_effect(*r),
            Effect::Bevel { chamfer, bevel } => {
                let b = bevel_built(&self.scene.doc, chamfer, &bevel)?;
                return self.publish_built(b, Vec::new(), None);
            }
            Effect::ExtrudeCrv(r) => {
                let split = self.profiles_split_at_tangents(&r);
                let b = extrude_crv_built(&self.scene.doc, &r, &self.picked_edge_curves, &split)?;
                return self.publish_built(b, Vec::new(), None);
            }
            e => e,
        };
        // Box's height pick is echoed as the raised point (today: the base's far corner
        // lifted by the height, "w34.4,-28.2,28.7").
        if let Effect::Box(_, b, height, p) = &effect {
            self.box_top = Some(std::array::from_fn(|i| b[i] + p.z[i] * height));
        }
        if effects_curves::handles(&effect) {
            return self.curve_effect(effect);
        }
        let doc = &mut self.scene.doc;
        let h = &mut self.history;
        // MEASURED `ctx.add_geometry(geom, base_name)`: the new object is named
        // `<Base><n>` and reported by that name ("Created Box1").
        let label = |g: Geometry, h: &mut History, doc: &mut crate::document::Document, l: &str| {
            let attrs = h.named(l, [None]);
            let name = attrs
                .first()
                .and_then(|a| a.name.clone())
                .unwrap_or_default();
            h.set_new_attrs(attrs, Vec::new());
            h.add(doc, g)?;
            Ok((name, true))
        };
        match effect {
            // applied above by effects_curves
            Effect::Corner { .. }
            | Effect::Join(_)
            | Effect::Offset(_)
            | Effect::Split(_)
            | Effect::Trim(_)
            | Effect::Divide(_)
            | Effect::Extend(_)
            | Effect::ArcBlend(_)
            | Effect::ConvertToSingleSpans(_)
            | Effect::MakeNonPeriodic(_)
            | Effect::MakeUniform(_)
            | Effect::MakePeriodic(_)
            | Effect::MarkCurvature { .. }
            | Effect::EvaluateUVPt(_) => Err("a curve effect outside its handler".into()),
            Effect::Point(p) => label(Geometry::Point(p), h, doc, "Point"),
            Effect::Line(a, b) => label(Geometry::Curve(line_curve(a, b)), h, doc, "Line"),
            Effect::Polyline(p) => label(Geometry::Curve(geom::polyline(&p)), h, doc, "Polyline"),
            Effect::Circle(c, r, [x, y]) => {
                label(Geometry::Curve(geom::circle(c, r, x, y)), h, doc, "Circle")
            }
            Effect::Arc(a, m, b) => match geom::arc3(a, m, b) {
                Some(c) => label(Geometry::Curve(c), h, doc, "Arc"),
                None => Err("the arc points are collinear".into()),
            },
            Effect::Rectangle(c, None) => {
                label(Geometry::Curve(geom::rectangle(c)), h, doc, "Rectangle")
            }
            Effect::Rectangle(c, Some(r)) => {
                let g = Geometry::Curve(effects_curves::rounded_rectangle(c, r)?);
                label(g, h, doc, "Rectangle")
            }
            // GEOMETRY RULE: with OCCT the Box is an exact `box` recipe solid (6 PLANE
            // faces), as `bridge.make_box` records one; an openNURBS box is six bilinear
            // B-spline patches, which booleans, Properties and STEP then saw as BSPLINE.
            Effect::Box(a, b, height, p) if cfg!(feature = "exact") => {
                let c = geom::box_corners(a, b, height, p.x, p.y, p.z)
                    .ok_or("the box has no volume")?;
                let d = |k: usize| [0, 1, 2].map(|i| c[k][i] - c[0][i]);
                let (e1, e2, e3) = (d(1), d(3), d(4));
                let n = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                let (l1, l2, l3) = (n(e1), n(e2), n(e3));
                let unit = |v: [f64; 3], l: f64| [v[0] / l, v[1] / l, v[2] / l];
                let m = geom::from_columns([unit(e1, l1), unit(e2, l2), unit(e3, l3), c[0]]);
                let recipe = serde_json::json!({"kind": "box", "dx": l1, "dy": l2, "dz": l3,
                    "xform": m.to_vec()});
                label(exact_solid("box", recipe)?, h, doc, "Box")
            }
            Effect::Box(a, b, height, p) => match geom::boxed(a, b, height, p.x, p.y, p.z) {
                Some(g) => {
                    if let Some(auth) = h.authority.as_mut() {
                        let c = geom::box_corners(a, b, height, p.x, p.y, p.z).expect("a box");
                        auth.pending_archive = Some(
                            narwhal_host_document::build::brep_box(c)
                                .map_err(|e| e.message().to_string())?,
                        );
                    }
                    label(g, h, doc, "Box")
                }
                None => Err("the box has no volume".into()),
            },
            Effect::Delete(names) => {
                let n = h.delete(doc, &names)?;
                Ok((n.to_string(), n > 0))
            }
            Effect::Move(names, v) => {
                if let Some(a) = h.authority.as_mut() {
                    a.pending_xform = Some(geom::translation(v));
                }
                let moved = h.modify(doc, &names, |g| geom::translate(g, v));
                if let Some(a) = h.authority.as_mut() {
                    a.pending_xform = None;
                }
                let n = moved?;
                Ok((n.to_string(), n > 0))
            }
            Effect::Boolean {
                op,
                names,
                targets,
                delete,
            } => {
                // The same operands and results the background job computes (boolean_bg).
                let (groups, color) = boolean_bg::boolean_operands(doc, op, &names, targets)?;
                let results = boolean_bg::boolean_results(op, &groups)?
                    .into_iter()
                    .map(Geometry::Solid)
                    .collect();
                let made = h.replace(doc, &delete, results, color)?;
                Ok((made.join(", "), true))
            }
            Effect::Copy(names, vectors) => {
                let ms: Vec<[f64; 16]> = vectors.iter().map(|v| geom::translation(*v)).collect();
                copy_each(h, doc, &names, &ms)
            }
            // The arrays' APPLIED text is the number of copies made.
            Effect::CopyEach(names, ms) => copy_each(h, doc, &names, &ms).map(|(made, changed)| {
                let n = if made.is_empty() {
                    0
                } else {
                    made.split(", ").count()
                };
                (n.to_string(), changed)
            }),
            Effect::Transform {
                names,
                m,
                copy: true,
            } => copy_each(h, doc, &names, &[m]),
            Effect::Transform {
                names,
                m,
                copy: false,
            } => {
                if let Some(a) = h.authority.as_mut() {
                    a.pending_xform = Some(m);
                }
                let done = h.modify(doc, &names, |g| geom::transform(g, &m));
                if let Some(a) = h.authority.as_mut() {
                    a.pending_xform = None;
                }
                let n = done?;
                Ok((n.to_string(), n > 0))
            }
            Effect::Rigid { .. } => Err("a curve effect outside its handler".into()),
            Effect::Surface(_) | Effect::Extrude(_) => {
                Err("a surface effect outside its handler".into())
            }
            Effect::Curves(_) => Err("a curve effect outside its handler".into()),
            Effect::SetMode(names, mode) => {
                let a = h.authority.as_mut().ok_or("no document")?;
                let ids: Vec<_> = names
                    .iter()
                    .filter_map(|n| doc.objects.iter().find(|o| &o.id_string() == n))
                    .map(|o| narwhal_host_document::Id(o.id))
                    .collect();
                let n = a.set_modes(&ids, mode, None, if mode == 1 { "Hide" } else { "Lock" })?;
                h.refresh(doc)?;
                Ok((n.to_string(), n > 0))
            }
            Effect::ClearMode(from) => {
                let a = h.authority.as_mut().ok_or("no document")?;
                let ids = a.doc.object_ids().to_vec();
                let n = a.set_modes(
                    &ids,
                    0,
                    Some(from),
                    if from == 1 { "Show" } else { "Unlock" },
                )?;
                h.refresh(doc)?;
                Ok((n.to_string(), n > 0))
            }
            Effect::Ellipse(c, a1, a2, foci) => {
                // The unit circle's exact rational form under the affine map (a1, a2):
                // an exact ellipse (rational quadratic, 9 CVs).
                let e = geom::circle(c, 1.0, a1, a2);
                let mut all = vec![Geometry::Curve(e)];
                all.extend(foci.into_iter().map(Geometry::Point));
                let made = h.add_all(doc, all, crate::edit::DEFAULT_COLOR)?;
                Ok(("ellipse".to_string(), !made.is_empty()))
            }
            Effect::PlanarSurface(c) => {
                if let Some(auth) = h.authority.as_mut() {
                    let outline = crate::authority::encode(&Geometry::Curve(geom::rectangle(c)))?;
                    auth.pending_archive = Some(
                        narwhal_host_document::build::planar_face(&outline, &[])
                            .map_err(|e| e.message().to_string())?,
                    );
                }
                label(geom::planar_quad(c), h, doc, "plane")
            }
            Effect::ExtrudeCrv(_) | Effect::Bevel { .. } => {
                Err("an exact effect outside its handler".into())
            }
            Effect::Revolve(r) => {
                let a = &r.angles;
                let axis = [0, 1, 2].map(|i| r.axis[1][i] - r.axis[0][i]);
                // The sweep from `start` to `start + revolution` is the profile turned
                // exactly (an affine map of its homogeneous CVs) by `start` about the
                // same right-handed axis, then revolved by `revolution`.
                let profile = if a.start_deg.abs() > 1e-12 {
                    revolve_start_profile(doc, &r.name, a.start_deg, r.axis[0], axis)?
                } else {
                    profile_of(doc, &r.name)?
                };
                let made = exact_solid(
                    "revolve",
                    serde_json::json!({"kind": "revolve", "profile": profile,
                        "origin": r.axis[0], "axis": axis, "angle": a.revolution_deg}),
                )?;
                let remove = if r.delete_input {
                    vec![r.name.clone()]
                } else {
                    Vec::new()
                };
                let names = h.replace(doc, &remove, vec![made], crate::edit::DEFAULT_COLOR)?;
                Ok((names.join(", "), true))
            }
            Effect::Pipe(r) => {
                use narwhal_pure_core::pipe_options::{PipeBlendMode, PipeCapMode};
                let p = &r.plan;
                let cap = match p.cap {
                    PipeCapMode::None => "None",
                    PipeCapMode::Flat => "Flat",
                    PipeCapMode::Round => "Round",
                };
                let blend = match p.blend {
                    PipeBlendMode::Local => "Local",
                    PipeBlendMode::Global => "Global",
                };
                let made: Vec<Geometry> = r
                    .names
                    .iter()
                    .map(|n| {
                        let rail = profile_of(doc, n)?;
                        let mut j = serde_json::json!({"kind": "pipe", "rail": rail,
                            "radius": p.outer_start, "cap": cap, "blend": blend});
                        if p.tapered {
                            j["end_radius"] = p.outer_end.into();
                        }
                        if p.thick {
                            j["inner_radius"] = p.inner_start.into();
                            j["inner_end_radius"] = p.inner_end.into();
                        }
                        if !r.stations.is_empty() {
                            j["stations"] = serde_json::json!(r
                                .stations
                                .iter()
                                .map(|(t, rad)| [*t, *rad])
                                .collect::<Vec<_>>());
                        }
                        exact_solid("pipe", j)
                    })
                    .collect::<Result<_, String>>()?;
                let names = h.replace(doc, &[], made, crate::edit::DEFAULT_COLOR)?;
                Ok((names.join(", "), true))
            }
            Effect::Loft {
                names,
                style,
                closed,
                start_point,
                end_point,
            } => {
                let picked = &self.picked_edge_curves;
                let curves: Vec<crate::document::NurbsCurve> = names
                    .iter()
                    .map(|n| {
                        if let Some(c) = picked.get(n) {
                            return Ok(c.clone());
                        }
                        match doc.objects.iter().find(|o| &o.id_string() == n) {
                            Some(o) => match &o.geometry {
                                Geometry::Curve(c) => Ok(c.clone()),
                                _ => Err(format!("{n}: not a curve")),
                            },
                            None => Err(format!("{n}: no longer in the document")),
                        }
                    })
                    .collect::<Result<_, String>>()?;
                let curves: Vec<serde_json::Value> = align_loft_sections(&curves)
                    .iter()
                    .map(nurbs_profile)
                    .collect();
                let made = exact_solid(
                    "loft",
                    serde_json::json!({"kind": "loft", "curves": curves, "style": style,
                        "closed": closed, "start_point": start_point, "end_point": end_point}),
                )?;
                let names = h.replace(doc, &[], vec![made], crate::edit::DEFAULT_COLOR)?;
                Ok((names.join(", "), true))
            }
            Effect::Primitive(r) => {
                let (what, recipe) = primitive_recipe(&r);
                let made = exact_solid(what, recipe)?;
                // MEASURED `ctx.add_geometry(geom, base_name)`: the Python base names.
                let shown = match what {
                    "sphere" => "Sphere",
                    // the native Cylinder's label before the port
                    "cylinder" => "Cylinder",
                    "cone" => "Cone",
                    "torus" => "Torus",
                    "ellipsoid" => "Ellipsoid",
                    "truncatedcone" => "TruncatedCone",
                    "tube" => "Tube",
                    "pyramid" => "Pyramid",
                    _ => "TruncatedPyramid",
                };
                let Some(foci) = r.foci else {
                    return label(made, h, doc, shown);
                };
                // MarkFoci: the ellipsoid and its two points, one Undo step.
                let mut attrs = h.named(shown, [None]);
                let name = attrs[0].name.clone().unwrap_or_default();
                // Foci in the same place are one point.
                let foci = &foci[..if foci[0] == foci[1] { 1 } else { 2 }];
                attrs.extend(h.named("Point", foci.iter().map(|_| None)));
                h.set_new_attrs(attrs, Vec::new());
                let points = foci.iter().map(|f| Geometry::Point(*f));
                let all = std::iter::once(made).chain(points);
                h.add_all(doc, all.collect(), crate::edit::DEFAULT_COLOR)?;
                Ok((name, true))
            }
            Effect::Cylinder(c, r, height, [x, y]) => {
                if !cfg!(feature = "exact") {
                    return Err("Cylinder: needs the exact (OCCT) build of the native host".into());
                }
                // command_core refuses a non-positive height.
                let m = geom::from_columns([x, y, geom::cross3(x, y), c]);
                let json = serde_json::json!({
                    "kind": "cylinder",
                    "radius": r,
                    "height": height,
                    "xform": m.to_vec(),
                });
                let s = crate::exact::Source::Recipe(json.to_string());
                crate::exact::tessellate("cylinder", &s, 1.0)?;
                label(Geometry::Solid(s), h, doc, "Cylinder")
            }
            Effect::MeshBox(r) => {
                // The display geometry holds triangles only, so the quads are
                // handed to the document as the object's own archive.
                let mesh = r.mesh()?;
                let archive = narwhal_host_document::build::mesh(&mesh.vertices, &mesh.faces)
                    .map_err(|e| e.message().to_string())?;
                if let Some(a) = h.authority.as_mut() {
                    a.pending_archives = vec![archive].into();
                }
                let triangles = mesh.triangles();
                let made = label(
                    Geometry::Mesh {
                        vertices: mesh.vertices,
                        triangles,
                    },
                    h,
                    doc,
                    "MeshBox",
                );
                if let Some(a) = h.authority.as_mut() {
                    a.pending_archives.clear();
                }
                made
            }
            Effect::MeshSphere(r) => {
                // #1223: the exact closed mesh (shared vertices on the typed
                // sphere), stored as the document's triangle mesh.
                let mesh = r.mesh()?;
                let triangles = mesh.triangles();
                label(
                    Geometry::Mesh {
                        vertices: mesh.vertices,
                        triangles,
                    },
                    h,
                    doc,
                    "MeshSphere",
                )
            }
            e @ (Effect::MeshEllipsoid(_) | Effect::MeshTruncatedCone(_)) => {
                // #1486, #1487: the exact closed mesh, quads kept as quads in the
                // document's own archive (as MeshBox).
                let (mesh, base) = match e {
                    Effect::MeshEllipsoid(r) => (r.mesh()?, "MeshEllipsoid"),
                    Effect::MeshTruncatedCone(r) => (r.mesh()?, "MeshTruncatedCone"),
                    _ => unreachable!("matched above"),
                };
                use narwhal_pure_core::mesh_sphere::MeshSphereFace as F;
                let faces: Vec<[u32; 4]> = mesh
                    .faces
                    .iter()
                    .map(|f| match *f {
                        F::Triangle([a, b, c]) => [a, b, c, c],
                        F::Quad(q) => q,
                    })
                    .collect();
                // The shared mesh add path: quads with vertex normals.
                let (archive, shown) = curves1::mesh_prims::Mesh {
                    vertices: mesh.vertices,
                    faces,
                }
                .stored()?;
                if let Some(a) = h.authority.as_mut() {
                    a.pending_archives = vec![archive].into();
                }
                let made = label(shown, h, doc, base);
                if let Some(a) = h.authority.as_mut() {
                    a.pending_archives.clear();
                }
                made
            }
        }
    }

    /// A later selection step never inherits an earlier step's operands: they leave
    /// the scene selection, the set picks and the runner's offered selection, so
    /// Enter / a click cannot add Sweep1's rail as a cross-section (owner bug
    /// 2026-12-30). Clicking one again is refused by `consumed_pick_refused`.
    fn drop_consumed_picks(&mut self) {
        let used = self.runner.consumed_picks();
        if used.is_empty() {
            return;
        }
        let objects = &self.scene.doc.objects;
        let is_used = |k: &u32| {
            objects
                .get(*k as usize)
                .is_some_and(|o| used.contains(&o.id_string()))
        };
        self.scene.selected.retain(|k| !is_used(k));
        self.set_picks.retain(|k| !is_used(k));
        self.runner.selection.retain(|n| !used.contains(n));
    }

    /// Keeps `Scene::picked` (the earlier-step highlight) equal to the running
    /// command's earlier picks; empty once it finishes, is cancelled or undone.
    pub fn sync_pick_highlight(&mut self) {
        let used = self.runner.picked_this_command();
        let picked = if used.is_empty() {
            Vec::new()
        } else {
            (0..self.scene.doc.objects.len() as u32)
                .filter(|&k| used.contains(&self.scene.doc.objects[k as usize].id_string()))
                .collect()
        };
        self.scene.set_picked(picked);
    }

    /// The refusal for clicking/naming an object an earlier step already took.
    fn consumed_pick_refused(&mut self, name: &str, shown: &str) -> Option<Changed> {
        if self.picking_surface() {
            return None; // a surface may be turned or moved along its own normal
        }
        if !self.runner.consumed_picks().iter().any(|n| n == name) {
            return None;
        }
        self.hud.cmd.message(format!(
            "{shown} was already selected for an earlier prompt"
        ));
        Some(Changed {
            redraw: true,
            ..Default::default()
        })
    }

    fn log(&mut self, step: Step) -> Changed {
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        for m in step.messages {
            self.hud.cmd.message(m);
        }
        self.check_offset_part();
        self.drop_consumed_picks();
        self.sync_pick_highlight();
        if let Some((what, radius)) = self.runner.take_tangent() {
            self.tangent_start(what, radius);
        }
        if let Some(mode) = self
            .runner
            .take_line_mode()
            .and_then(line_modes::Mode::from_name)
        {
            self.line_mode_start(mode);
        }
        if let Some(effect) = step.effect {
            let effect = self.edge_owners(effect);
            let effect = self.path_from_picked_end(effect);
            // A live session computes a heavy exact effect on a worker; the command stays
            // running until exact_jobs_poll commits (or Esc discards) it.
            let effect = match self.start_exact_job(effect) {
                Ok(c) => {
                    changed.redraw |= c.redraw;
                    return changed;
                }
                Err(effect) => effect,
            };
            let before: Vec<[u8; 16]> = self.scene.doc.objects.iter().map(|o| o.id).collect();
            // MEASURED (parity transform/rotate_mouse/03): Move / Rotate / Scale in place
            // leave the moved objects selected (yellow edges and the Gumball stay).
            // MEASURED (parity transform/mirror_mouse/02, today `_copy_set` leaves the
            // selection alone): with Copy=Yes (Mirror's default) the ORIGINALS stay.
            let kept: Vec<String> = match &effect {
                Effect::Move(names, _)
                | Effect::Transform { names, .. }
                | Effect::Rigid { names, .. } => names.clone(),
                _ => Vec::new(),
            };
            // MEASURED (QA run8 lifecycle/cancel_midway 07, today's CircleCmd adds the
            // curve without touching the selection): drawing a circle leaves the
            // earlier selection selected.
            // Only Circle is measured; the others keep their current behaviour.
            let creates = matches!(&effect, Effect::Circle(..));
            let selects_made = boolean_selects_result(&effect);
            let prior = self.scene.selected_ids();
            let done = self.perform(effect);
            if creates && matches!(&done, Ok((_, true))) && !prior.is_empty() {
                self.scene.keep_after_rebuild = prior;
            }
            if selects_made && matches!(&done, Ok((_, true))) {
                self.scene.keep_after_rebuild = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .filter(|o| !before.contains(&o.id))
                    .map(|o| o.id)
                    .collect();
            }
            if matches!(&done, Ok((_, true))) && !kept.is_empty() {
                self.scene.keep_after_rebuild = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .filter(|o| kept.contains(&o.id_string()))
                    .map(|o| o.id)
                    .collect();
            }
            let made: Vec<String> = self
                .scene
                .doc
                .objects
                .iter()
                .filter(|o| !before.contains(&o.id))
                .map(|o| o.id_string())
                .collect();
            if !made.is_empty() {
                self.last_created = made;
            }
            let next = match done {
                Ok((text, doc_changed)) => {
                    changed.geometry |= doc_changed;
                    self.runner.applied(&text, doc_changed)
                }
                Err(reason) => self.runner.failed(&reason),
            };
            let more = self.log(next);
            changed.upload |= more.upload;
        }
        // ExtrudeCrv measures along the reference curve's plane normal (#bug: it used the
        // CPlane Z, so a Front-plane profile extruded within its own plane).
        // ArrayPolar Rotate=No orbits the selection's bounding-box centre.
        if let Some(names) = self.runner.array_polar_pivot_wanted() {
            let rows: Vec<usize> = self
                .scene
                .doc
                .objects
                .iter()
                .enumerate()
                .filter(|(_, o)| names.contains(&o.id_string()))
                .map(|(k, _)| k)
                .collect();
            if let Some((lo, hi)) = self.view_bounds(&rows) {
                self.runner
                    .set_array_polar_pivot([0, 1, 2].map(|i| 0.5 * (lo[i] + hi[i])));
            }
        }
        if let Some(names) = self.runner.pipe_rails_wanted() {
            let closed = names
                .iter()
                .all(|n| self.curve_data(n).is_curve() && self.curve_data(n).closed());
            self.runner.set_pipe_closed_rail(closed);
        }
        if let Some(names) = self.runner.extrude_frame_wanted() {
            let (start, normal) = self.extrude_frame(&names);
            let next = self.runner.feed_extrude_frame(start, normal);
            let more = self.log(next);
            changed.geometry |= more.geometry;
            changed.upload |= more.upload;
        }
        // Divide/Extend ask for the selected curves' exact NURBS data.
        if let Some(name) = self.runner.wanted_curve() {
            let mut data = self.curve_data(&name);
            if self.runner.active_name() == Some("Divide") && self.picked_near_end(&name) {
                data.flags |= narwhal_command_core::curve_input::CURVE_PICKED_NEAR_END;
            }
            let next = self.runner.feed_curve(data);
            let more = self.log(next);
            changed.geometry |= more.geometry;
            changed.upload |= more.upload;
        }
        for next in self.session_feeds() {
            let more = self.log(next);
            changed.geometry |= more.geometry;
            changed.upload |= more.upload;
        }
        changed
    }

    /// ExtrudeCrv's reference curve: the first planar curve of `names` (its start and
    /// unit plane normal), else the first curve's start with no plane (`[0; 3]`), which
    /// command_core answers with the active CPlane Z.
    fn extrude_frame(&self, names: &[String]) -> (P3, P3) {
        use narwhal_pure_core::extrude_plan::curve_plane_normal;
        let mut first = None;
        for name in names {
            // A picked surface edge resolves from the exact edge cache like a curve.
            if let Some(c) = self.picked_edge_curves.get(name) {
                let pts = crate::tess::sample_curve(c, 0.0);
                let Some(&start) = pts.first() else { continue };
                if let Some(n) = curve_plane_normal(&pts) {
                    return (start, n);
                }
                first.get_or_insert(start);
                continue;
            }
            let Some(g) = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == *name)
                .map(|o| &o.geometry)
            else {
                continue;
            };
            // The unified Extrude also takes planar surfaces: their plane normal.
            if let Some(frame) = effects_surfaces::surface_frame(&self.scene.doc, name) {
                return frame;
            }
            let Geometry::Curve(c) = g else {
                continue;
            };
            let pts = crate::tess::sample_curve(c, 0.0);
            let Some(&start) = pts.first() else { continue };
            if let Some(n) = curve_plane_normal(&pts) {
                return (start, n);
            }
            first.get_or_insert(start);
        }
        (first.unwrap_or([0.0; 3]), [0.0; 3])
    }

    /// One exact curve as fed `CurveData` (closed/polyline hints from its form).
    fn curve_data_of(
        name: &str,
        c: &crate::document::NurbsCurve,
    ) -> narwhal_command_core::curve_input::CurveData {
        use narwhal_command_core::curve_input::{self as ci, CurveData};
        let n = c.cvs.len() / 4;
        let at = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
        let closed = n > 0
            && (0..3).all(|k| (at(&c.cvs[..4])[k] - at(&c.cvs[4 * (n - 1)..])[k]).abs() <= 1e-12);
        let mut flags = if closed { ci::CURVE_CLOSED } else { 0 };
        if c.order == 2 {
            flags |= ci::CURVE_KIND_POLYLINE;
        }
        CurveData::new(
            name,
            flags,
            c.order as u32 - 1,
            u32::from(c.rational),
            &c.knots,
            &c.cvs,
        )
        .unwrap_or_else(|_| {
            CurveData::new(name, ci::CURVE_NO_NURBS, 0, 0, &[], &[]).expect("a no-data record")
        })
    }

    /// Whether the named curve was clicked nearer its end than its start, measured on
    /// screen in the view that took the click. A preselected or typed curve has no click.
    fn picked_near_end(&self, name: &str) -> bool {
        let Some(k) = self
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id_string() == name)
        else {
            return false;
        };
        let Some(&(_, [x, y])) = self.set_pick_xy.iter().find(|p| p.0 as usize == k) else {
            return false;
        };
        let Some(Geometry::Curve(c)) = self.scene.doc.objects.get(k).map(|o| &o.geometry) else {
            return false;
        };
        let n = c.cvs.len() / 4;
        if n < 2 {
            return false;
        }
        let at = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
        let view = self.scene.view_at(x, y).unwrap_or(self.scene.active);
        let cam = &self.scene.views[view].camera;
        let d = |p: [f64; 3]| crate::snap::project(cam, p).map(|(u, v)| (u - x).hypot(v - y));
        match (d(at(&c.cvs[..4])), d(at(&c.cvs[4 * (n - 1)..]))) {
            (Some(s), Some(e)) => e < s,
            _ => false,
        }
    }

    /// The named object's exact NURBS form for command_core (`NOT_A_CURVE` / `MISSING`
    /// when it is none). A synthetic picked-edge name resolves to its cached exact
    /// edge curve first.
    fn curve_data(&self, name: &str) -> narwhal_command_core::curve_input::CurveData {
        use narwhal_command_core::curve_input::{self as ci, CurveData};
        if let Some(c) = self.picked_edge_curves.get(name) {
            return Self::curve_data_of(name, c);
        }
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name);
        let made = match o.map(|o| &o.geometry) {
            Some(Geometry::Curve(c)) => Ok(Self::curve_data_of(name, c)),
            // The host splits and trims surfaces, polysurfaces and solids exactly through
            // OCCT (effects_curves); only a one-face Brep is a single surface (Isocurve).
            Some(Geometry::Brep { faces, .. }) => CurveData::new(
                name,
                ci::CURVE_NOT_A_CURVE
                    | ci::CURVE_HOST_SPLITS_EXACT
                    | if faces.len() == 1 {
                        ci::CURVE_SINGLE_SURFACE
                    } else {
                        0
                    },
                0,
                0,
                &[],
                &[],
            ),
            Some(Geometry::Solid(_)) => CurveData::new(
                name,
                ci::CURVE_NOT_A_CURVE | ci::CURVE_HOST_SPLITS_EXACT,
                0,
                0,
                &[],
                &[],
            ),
            Some(_) => CurveData::new(name, ci::CURVE_NOT_A_CURVE, 0, 0, &[], &[]),
            None => CurveData::new(name, ci::CURVE_MISSING, 0, 0, &[], &[]),
        };
        made.unwrap_or_else(|_| {
            CurveData::new(name, ci::CURVE_NO_NURBS, 0, 0, &[], &[]).expect("a no-data record")
        })
    }

    fn run_name(&mut self, line: &str) -> Changed {
        // NoEcho (#1798): the command started here runs with its echo muted.
        let armed = self.noecho_before();
        self.note_created();
        let c = self.run_name_inner(line);
        self.note_created();
        self.noecho_after(armed);
        c
    }

    /// Records objects that appeared since the last look as SelLast's "last created
    /// objects" (reference help: SelLast selects the last created or changed objects),
    /// whichever route made them: Paste, Import, host-module commands, runner effects.
    /// Only a fresh Undo step counts -- after Undo (a Redo is pending) or an Open (no
    /// history) the objects that reappear were not created by a command.
    pub fn note_created(&mut self) {
        let fresh = self
            .history
            .authority
            .as_ref()
            .is_none_or(|a| a.doc.redo_count() == 0 && a.doc.undo_count() > 0);
        let objects = &self.scene.doc.objects;
        if objects.len() == self.created_seen.len()
            && objects.iter().all(|o| self.created_seen.contains(&o.id))
        {
            return;
        }
        let made: Vec<String> = objects
            .iter()
            .filter(|o| !self.created_seen.contains(&o.id))
            .map(|o| o.id_string())
            .collect();
        self.created_seen = objects.iter().map(|o| o.id).collect();
        if fresh && !made.is_empty() {
            self.last_created = made;
        }
    }

    fn run_name_inner(&mut self, line: &str) -> Changed {
        // `_Name` (the English-name marker) runs every command, not only the catalog
        // ones: the host dispatchers compare the bare name. MEASURED `_TruncatedCone`
        // was "Unknown command" while `TruncatedCone` ran.
        let normal = normalize_command_prefix(line);
        let line = normal.as_str();
        // A command ends a running Turntable or Shade (#1578, #1579).
        let _ = self.view_session_end();
        // A command starts: the view change before it is one UndoView entry.
        self.settle_views();
        // A new command starts with no typed object set.
        self.typed_set.clear();
        // Picked-edge curves belong to the command that picked them.
        self.picked_edge_curves.clear();
        self.set_picks.clear();
        self.set_pick_xy.clear();
        // A command runs after the Open it follows (#1136): settle a load in flight.
        let settled = self.settle_load();
        let changed = Changed {
            redraw: true,
            geometry: settled.geometry,
            upload: settled.upload,
        };
        // A default alias (`POn` -> `PointsOn`) runs its command exactly as typing the
        // command does, including the host's own dispatchers (RT-05: POn reached the
        // catalog's refusal while PointsOn reached its handler). Aliases carrying options
        // or a macro keep the runner's resolution.
        let first = line.split_whitespace().next().unwrap_or("");
        if let Some(alias) = self.runner.catalog().resolve_alias(first) {
            if alias.options.is_empty() && !alias.command.eq_ignore_ascii_case(first) {
                let rest = line.trim_start()[first.len()..].to_string();
                let target = alias.command.clone();
                return self.run_name(&format!("{target}{rest}"));
            }
            // `ZE` = `'_Zoom _Extents` (and ZS, ZEA, ZSA): Zoom takes its options on
            // the same line (`zoom_plan_command`), so the alias runs as typed in full.
            if alias.command.eq_ignore_ascii_case("Zoom") {
                let rest = line.trim_start()[first.len()..].to_string();
                let full = format!("Zoom {}{rest}", alias.options.join(" "));
                return self.run_name(&full);
            }
        }
        // MEASURED: the help documents TruncatedCone; TCone (#1829) is this app's earlier
        // name for it, kept as an alias that runs TruncatedCone itself.
        let bare = first.trim_start_matches(['_', '-', '!']);
        if bare.eq_ignore_ascii_case("TCone") {
            let rest = line.trim_start()[first.len()..].to_string();
            return self.run_name(&format!("TruncatedCone{rest}"));
        }
        // Today's app prints the command's help line when the command starts.
        let first = first.trim_start_matches(['_', '-', '!']);
        // A host-run name of its own (Options) never borrows a neighbour's line.
        let own = HOST_RUN_COMMANDS
            .iter()
            .any(|c| c.eq_ignore_ascii_case(first));
        let help = crate::help_lines::help_line(first).or_else(|| {
            (!own).then_some(())?;
            self.runner
                .resolve(first)
                .and_then(|n| crate::help_lines::help_line(&n))
        });
        // A command resumed after its selection prompt already printed its help line.
        let help = help.filter(|_| !std::mem::take(&mut self.pick_resumed));
        if let Some(help) = help {
            let name = help.split(':').next().unwrap_or("Edit").to_string();
            self.history.set_label(&name);
            self.hud.cmd.message(help);
        }
        // Delete with control points picked removes only those points (owner bug
        // 2026-12-31: it deleted the whole curve). An object with its points on stays
        // selected, so the picked points must win here, before the object Delete.
        if first.eq_ignore_ascii_case("Delete")
            && line.split_whitespace().count() == 1
            && !self.sel_points.is_empty()
        {
            return self.delete_selected_points();
        }
        if let Some(c) = self.repeat_info_command(line) {
            return c;
        }
        if let Some(c) = self.select_first(line) {
            return c;
        }
        if let Some(c) = self.view_tools_command(line) {
            return c;
        }
        if let Some(c) = self.gradient_view_command(line) {
            return c;
        }
        if let Some(c) = self.fullscreen_command(line) {
            return c;
        }
        if let Some(c) = self.drag_copy_command(line) {
            return c;
        }
        if let Some(c) = self.view_session_command(line) {
            return c;
        }
        if let Some(c) = self.selection_filter_command(line) {
            return c;
        }
        if let Some(c) = self.text_mask_command(line) {
            return c;
        }
        if let Some(c) = self.display_cmds_command(line) {
            return c;
        }
        if let Some(result) = self.subobject_filter_command(line) {
            self.hud.cmd.set_last(line.trim());
            match result {
                Ok(msg) | Err(msg) => self.hud.cmd.message(msg),
            }
            return changed;
        }
        let generation = self.generation;
        if let Some(result) = self.file_command(line) {
            return self.file_command_done(line, result, generation, changed);
        }
        if let Some(c) = self.cplane_command(line) {
            return c;
        }
        self.run_line_after_file(line, changed)
    }

    /// A file command whose system chooser was deferred (see `deferred_file`): runs it
    /// now, after the frame with its echo and help line was presented.
    pub fn run_deferred_file(&mut self) -> Changed {
        let Some(line) = self.deferred_file.take() else {
            return Changed::default();
        };
        let generation = self.generation;
        self.deferred_running = true;
        let result = self.file_command(&line);
        self.deferred_running = false;
        let changed = Changed {
            redraw: true,
            ..Default::default()
        };
        match result {
            Some(r) => {
                let c = self.file_command_done(&line, r, generation, changed);
                self.sync();
                c
            }
            None => changed,
        }
    }

    fn file_command_done(
        &mut self,
        line: &str,
        result: Result<String, String>,
        generation: u64,
        mut changed: Changed,
    ) -> Changed {
        {
            self.hud.cmd.set_last(line.trim());
            self.sync();
            match result {
                // Empty: a question (unsaved changes) is already on the command line.
                Ok(msg) | Err(msg) if msg.is_empty() => {}
                Ok(msg) | Err(msg) => self.hud.cmd.message(msg),
            }
            // Export, Save and Print change no geometry: a rebuild would drop the
            // selection (QA run6 keys/leak_keys 15-18: Ctrl+P lost it, MEASURED today
            // keeps it).
            let word = line.trim().split(' ').next().unwrap_or("");
            let word = word
                .trim_start_matches(['_', '-', '!'])
                .to_ascii_lowercase();
            // New/Open/Close/Exit that only asked (or were cancelled) left the document:
            // the selection and Gumball stay (MEASURED today, edge hunt keys/leak_keys/16).
            let replaced = self.generation != generation;
            let replacing = matches!(word.as_str(), "new" | "open" | "close" | "exit" | "revert");
            if !matches!(
                word.as_str(),
                "export" | "save" | "saveas" | "saveastemplate" | "print"
            ) && (replaced || !replacing)
            {
                // Another document came with its display: nothing to build again (#1244).
                changed.geometry |= !replacing;
                changed.upload = true;
            }
            changed
        }
    }

    fn run_line_after_file(&mut self, line: &str, mut changed: Changed) -> Changed {
        if let Some(result) = self.view_command(line) {
            if let Err(msg) = result {
                self.hud.cmd.message(msg);
            }
            self.hud.cmd.set_last(line.trim());
            self.sync();
            changed.upload = true;
            return changed;
        }
        if let Some(result) = host_command(line) {
            match result {
                Ok((mode, all)) => {
                    // MEASURED ui.py `set_display_mode` / `set_display_mode_scope`: each
                    // pane set logs "<pane>: <mode>", joined by "; " for Viewport=All
                    // (edge/keys fkeys_display: Ctrl+Alt+W -> "Top: Wireframe").
                    let mut said = Vec::new();
                    if all {
                        for v in &mut self.scene.views {
                            v.mode = mode;
                            said.push(format!("{}: {}", v.name, mode.name()));
                        }
                    } else if let Some(v) = self.scene.views.get(self.scene.active) {
                        said.push(format!("{}: {}", v.name, mode.name()));
                    }
                    self.set_mode(mode);
                    if !said.is_empty() {
                        self.hud.cmd.message(said.join("; "));
                    }
                    changed.upload = true;
                }
                Err(msg) => self.hud.cmd.message(msg),
            }
            self.hud.cmd.set_last(line.trim());
            return changed;
        }
        let word = line.split_whitespace().next().unwrap_or("");
        if word.eq_ignore_ascii_case("undo") || word.eq_ignore_ascii_case("redo") {
            return self.undo(word.eq_ignore_ascii_case("redo"));
        }
        // ArcBlend and the unified Extrude (#1219) are dispatched by name: neither is a
        // catalog entry (the catalog's rows are measured from the reference app's own
        // command sources), so the catalog cannot resolve them -- and it must not get
        // the chance first, or its prefix match would start `ExtrudeCrv` for `Extrude`.
        if word
            .trim_start_matches(['_', '-'])
            .eq_ignore_ascii_case("ExtendDynamic")
        {
            // ExtendDynamic (#1497, OURS): Extend's own dynamic extend -- no
            // boundary step, so the selection is not taken as boundaries; then the curve
            // near the end to extend and the end point or a typed length, with Extend's
            // Type and Join options and exact output (ONE Undo record).
            self.runner.selection = Vec::new();
            let step = self
                .runner
                .start_native(narwhal_command_core::engine::CommandId::Extend, "Extend")
                .expect("start_native always starts");
            let c = self.log(step);
            changed.geometry |= c.geometry;
            let step = self.runner.feed(Input::Enter);
            let c = self.log(step);
            changed.geometry |= c.geometry;
            self.hud.cmd.set_last("ExtendDynamic");
            return changed;
        }
        // The one smart Extend (#1618, COMMAND_CONSOLIDATION step 6): Extend on a
        // selected surface takes the surface branch; curves keep the native Extend.
        // ExtendSrf stays as the alias name for the surface branch.
        if word
            .trim_start_matches(['_', '-'])
            .eq_ignore_ascii_case("Extend")
        {
            let ids = self.selected_ids();
            if ids.len() == 1 && self.extend_srf_extendable(ids[0]) {
                if let Some(c) = self.curve_tool_command("ExtendSrf") {
                    return c;
                }
            }
        }
        if let Some((id, n)) = by_name_command(word) {
            self.runner.selection = self.selection_names();
            let step = self
                .runner
                .start_native(id, n)
                .expect("start_native always starts");
            self.hud.cmd.set_last(n);
            let c = self.log(step);
            changed.geometry |= c.geometry;
            return changed;
        }
        if let Some(c) = self.select_command(line) {
            return c;
        }
        if let Some(c) = self.draw_order_command(line) {
            return c;
        }
        if let Some(c) = self.object_mode_command(line) {
            return c;
        }
        if let Some(c) = self.mode_command(word) {
            return c;
        }
        if let Some(c) = self.remove_face_colors_command(word) {
            return c;
        }
        if let Some(c) = self.rebuild_mesh_command(line) {
            return c;
        }
        if let Some(c) = self.mesh_command(word) {
            return c;
        }
        if let Some(c) = self.triangulate_command(word) {
            return c;
        }
        if let Some(c) = self.mesh_split_command(word) {
            return c;
        }
        if let Some(c) = self.extrude_mesh_command(line) {
            return c;
        }
        if let Some(c) = self.mesh_intersect_command(line) {
            return c;
        }
        if let Some(c) = self.mesh_repair_command(line) {
            return c;
        }
        if let Some(c) = self.convert_dots_command(line) {
            return c;
        }
        if let Some(c) = self.sel_boundary_command(line) {
            return c;
        }
        if let Some(c) = self.mesh_bool_command(line) {
            return c;
        }
        if let Some(c) = self.shrink_srf_command(line) {
            return c;
        }
        if let Some(c) = self.surface_dir_command(line) {
            return c;
        }
        if let Some(c) = self.display_toggle_command(line) {
            return c;
        }
        if let Some(c) = self.sel_more_command(word) {
            return c;
        }
        if word.eq_ignore_ascii_case("SelColor") {
            let typed = line.trim().split_once(char::is_whitespace);
            return self.sel_color(typed.map_or("", |(_, color)| color.trim()));
        }
        if let Some(c) = self.points_command(word) {
            return c;
        }
        if let Some(c) = self.solid_pt_command(word) {
            return c;
        }
        if let Some(c) = self.edit_points_command(word) {
            return c;
        }
        if let Some(c) = self.hidden_points_command(word) {
            return c;
        }
        if let Some(c) = self.add_next_points_command(word) {
            return c;
        }
        if let Some(c) = self.sel_uv_command(word) {
            return c;
        }
        if let Some(c) = self.structure_command(word) {
            return c;
        }
        if let Some(c) = self.clipboard_command(word) {
            return c;
        }
        if word.eq_ignore_ascii_case("DeleteFace") {
            self.hud.cmd.set_last(word);
            let msg = match self.delete_faces() {
                Ok((n, _)) => format!("Deleted {n} face(s)"),
                Err(e) => format!("DeleteFace: {e}"),
            };
            self.hud.cmd.message(msg);
            self.sync();
            return Changed {
                redraw: true,
                geometry: true,
                upload: true,
            };
        }
        if let Some(c) = self.property_command(word) {
            return c;
        }
        if let Some(c) = self.help_options_command(line) {
            return c;
        }
        if let Some(c) = self.doc_state_command(line) {
            return c;
        }
        if let Some(c) = self.annotation_command(word) {
            return c;
        }
        if let Some(c) = self.block_command(word) {
            return c;
        }
        if let Some(c) = self.tool_command(word) {
            return c;
        }
        if let Some(c) = self.curve_tool_command(word) {
            return c;
        }
        if let Some(c) = self.curve_host_command(word) {
            return c;
        }
        if let Some(c) = self.curve3_command(word) {
            return c;
        }
        if let Some(c) = self.objc_command(word) {
            return c;
        }
        if let Some(c) = self.shapec_command(word) {
            return c;
        }
        if let Some(c) = self.selc_command(word) {
            return c;
        }
        if let Some(c) = self.zoom_plan_command(line) {
            return c;
        }
        if let Some(c) = self.viewhist_command(line) {
            return c;
        }
        if let Some(c) = self.vpc_command(line) {
            return c;
        }
        if let Some(c) = self.setc_command(word) {
            return c;
        }
        if let Some(c) = self.layc_command(word) {
            return c;
        }
        if let Some(c) = self.exc_command(word) {
            return c;
        }
        if let Some(c) = self.soft_transform_command(line) {
            return c;
        }
        if let Some(c) = self.nzc_command(word) {
            return c;
        }
        if let Some(c) = self.trace_command(word) {
            return c;
        }
        if let Some(c) = self.cagec_command(word) {
            return c;
        }
        if self.runner.resolve(word).as_deref() == Some("Osnap") {
            let v = self.hud.bands(self.width, self.height).viewport;
            self.hud.osnap_popup = Some((
                [v[0] + 20.0, v[1] + 40.0],
                crate::ui::osnap_rows(&self.osnap),
            ));
            self.hud.cmd.set_last("Osnap");
            return changed;
        }
        self.runner.selection = self.selection_names();
        match self.runner.start(line) {
            Some(step) => {
                if let Some(name) = self.runner.active_name().map(str::to_string) {
                    self.hud.cmd.set_last(&name);
                }
                let c = self.log(step);
                changed.geometry |= c.geometry;
            }
            None => {
                let name = line.split_whitespace().next().unwrap_or(line);
                // `-Name` of a command with no scripted form of its own (a host
                // dispatcher) runs the command itself.
                if let Some(bare) = line.trim_start().strip_prefix('-') {
                    if !bare.is_empty() && !bare.starts_with(['-', ' ']) {
                        return self.run_name_inner(bare);
                    }
                }
                // MEASURED (today): "Unknown command: 'QA'  (type Help)".
                self.hud.cmd.message(format!(
                    "Unknown command: {}  (type Help)",
                    narwhal_command_core::text::repr(name)
                ));
            }
        }
        changed
    }

    /// SelAll, SelNone, Invert and the type filters: command_core's selection policy
    /// over this document's fact rows; the selection is not an Undo step.
    /// Group, Ungroup and Explode (block instances) on the selection, each ONE Undo
    /// step through host_document. Explode of anything but a block instance is refused
    /// by name (not implemented in the native host yet).
    fn structure_command(&mut self, word: &str) -> Option<Changed> {
        let which = ["Group", "Ungroup", "Explode"]
            .into_iter()
            .find(|w| w.eq_ignore_ascii_case(word))?;
        let ids: Vec<narwhal_host_document::Id> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| narwhal_host_document::Id(o.id))
            .collect();
        let before: std::collections::HashSet<[u8; 16]> =
            self.scene.doc.objects.iter().map(|o| o.id).collect();
        let done = match (self.history.authority.as_mut(), which) {
            (None, _) => Err("no document".to_string()),
            // MEASURED (today's GroupCmd/UngroupCmd.execute, no select step).
            (Some(_), "Group" | "Ungroup") if ids.is_empty() => Err(format!(
                "{which}: select the objects to {} first (nothing is selected)",
                which.to_lowercase()
            )),
            (Some(_), _) if ids.is_empty() => Err(format!("{which}: select objects first")),
            (Some(a), "Group") => a
                .group(&ids)
                .map(|n| format!("Grouped {} objects as {n}", ids.len())),
            (Some(a), "Ungroup") => a.ungroup(&ids).map(|n| format!("Removed {n} group(s)")),
            (Some(_), _) => self.explode(&ids),
        };
        if which == "Explode" {
            // MEASURED (reference Explode): the parts of a preselected input are left
            // SELECTED; the parts of objects picked at the prompt are not (the prompt
            // route clears them, `pick_for_input`).
            self.scene.selected.clear();
            let parts = self.scene.doc.objects.iter().enumerate();
            let parts = parts.filter(|(_, o)| !before.contains(&o.id));
            self.scene.selected.extend(parts.map(|(k, _)| k as u32));
        }
        Some(self.after_layer_edit(Ok(done.unwrap_or_else(|e| e))))
    }

    /// The selected objects' document ids.
    fn selected_ids(&self) -> Vec<narwhal_host_document::Id> {
        self.scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| narwhal_host_document::Id(o.id))
            .collect()
    }

    /// Properties edits and the What report:
    /// - What: one line per selected object (type, degree, control points, extents and
    ///   whether the geometry is exact);
    /// - SetObjectName / ChangeLayer: ask for the name / layer, then edit every selected
    ///   object as ONE Undo step;
    /// - ChangeToCurrentLayer: move the selection to the current layer, ONE Undo step.
    fn property_command(&mut self, word: &str) -> Option<Changed> {
        let which = [
            "What",
            "SetObjectName",
            "EditText",
            "ChangeLayer",
            "ChangeToCurrentLayer",
            "SetLinetype",
        ]
        .into_iter()
        .find(|w| w.eq_ignore_ascii_case(word))?;
        let ids = self.selected_ids();
        let Some(a) = self.history.authority.as_mut() else {
            self.hud.cmd.message(format!("{which}: no document"));
            return Some(Changed::default());
        };
        if ids.is_empty() {
            self.hud
                .cmd
                .message(format!("{which}: select objects first"));
            return Some(Changed::default());
        }
        match which {
            "What" => {
                for id in &ids {
                    let line = a.what(*id).unwrap_or_else(|e| format!("What: {e}"));
                    self.hud.cmd.message(line);
                }
                Some(Changed {
                    redraw: true,
                    ..Default::default()
                })
            }
            "EditText" => {
                let prompt = self.edit_text_prompt(&ids);
                if prompt.is_ok() {
                    self.prop_prompt = Some(which);
                    self.sync();
                }
                self.hud
                    .cmd
                    .message(prompt.unwrap_or_else(|e| format!("EditText: {e}")));
                Some(Changed {
                    redraw: true,
                    ..Default::default()
                })
            }
            "ChangeToCurrentLayer" => {
                let done = a
                    .layer()
                    .and_then(|l| a.set_properties(&ids, None, Some(l)))
                    .map(|n| format!("Moved {n} object(s) to the current layer"));
                Some(self.keep_selection_after_edit(done))
            }
            _ => {
                self.prop_prompt = Some(which);
                self.sync();
                self.hud.cmd.message(if which == "SetObjectName" {
                    self.object_name_prompt()
                } else if which == "SetLinetype" {
                    set_linetype::PROMPT.to_string()
                } else {
                    "Layer name or path (A::B):".to_string()
                });
                if which == "ChangeLayer" {
                    return Some(self.open_change_layer_popup());
                }
                Some(Changed {
                    redraw: true,
                    ..Default::default()
                })
            }
        }
    }

    /// SetObjectName's prompt with its option.
    fn object_name_prompt(&self) -> String {
        let yn = if self.name_counter { "Yes" } else { "No" };
        format!("New object name ( AppendCounter={yn} ):")
    }

    /// after_layer_edit, keeping the selected objects selected (the edit keeps their ids).
    fn keep_selection_after_edit(&mut self, done: Result<String, String>) -> Changed {
        let names = self.selection_names();
        let c = self.after_layer_edit(Ok(done.unwrap_or_else(|e| e)));
        self.select_names(&names);
        self.sync();
        c
    }

    /// Explode (MEASURED help: blocks into their components, polysurfaces into
    /// surfaces, polycurves into segments):
    /// - block instances one level through host_document;
    /// - exact OCCT polysurfaces into one exact `face` recipe per face;
    /// - polylines into their line segments.
    ///
    /// Polysurfaces and solids are exploded together as one Undo step, instances as
    /// another. Anything else is refused by name.
    fn explode(&mut self, ids: &[narwhal_host_document::Id]) -> Result<String, String> {
        let mut remove = Vec::new();
        let mut made: Vec<Geometry> = Vec::new();
        let mut refused = 0;
        let mut rest = Vec::new();
        for id in ids {
            let Some(o) = self.scene.doc.objects.iter().find(|o| o.id == id.0) else {
                continue;
            };
            match &o.geometry {
                Geometry::Solid(crate::exact::Source::Recipe(j)) => {
                    let n = self.scene.exact.get(&o.id).map_or(0, |d| d.faces.len());
                    if n < 2 {
                        refused += 1;
                        continue;
                    }
                    let a: serde_json::Value =
                        serde_json::from_str(j).map_err(|e| e.to_string())?;
                    for k in 1..=n {
                        let f = serde_json::json!({"kind": "face", "a": a, "index": k});
                        made.push(Geometry::Solid(crate::exact::Source::Recipe(f.to_string())));
                    }
                    remove.push(o.id_string());
                }
                // A master solid or an openNURBS polysurface: each face of its exact OCCT
                // shape as its own exact face (geometry_core `face` over the exact bytes).
                Geometry::Solid(crate::exact::Source::Master(_)) | Geometry::Brep { .. } => {
                    let n = match &o.geometry {
                        Geometry::Brep { faces, .. } => faces.len(),
                        _ => self.scene.exact.get(&o.id).map_or(0, |d| d.faces.len()),
                    };
                    let bytes = self
                        .history
                        .authority
                        .as_ref()
                        .and_then(|a| a.doc.exact_shape_of(*id).ok());
                    let (true, Some(bytes)) = (n >= 2, bytes) else {
                        refused += 1;
                        continue;
                    };
                    use base64::Engine as _;
                    let data = base64::engine::general_purpose::STANDARD.encode(&bytes[..]);
                    let a = serde_json::json!({"kind": "native_master", "data": data});
                    for k in 1..=n {
                        let f = serde_json::json!({"kind": "face", "a": a, "index": k});
                        let face = crate::exact::replay(&f.to_string())?;
                        made.push(Geometry::Solid(crate::exact::Source::Master(face)));
                    }
                    remove.push(o.id_string());
                }
                Geometry::Curve(c) if c.order == 2 && c.cvs.len() / 4 > 2 => {
                    let p: Vec<P3> = c
                        .cvs
                        .chunks_exact(4)
                        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                        .collect();
                    for w in p.windows(2) {
                        made.push(Geometry::Curve(line_curve(w[0], w[1])));
                    }
                    remove.push(o.id_string());
                }
                // A joined polycurve: one exact curve per segment (a polyline segment into
                // its lines), cut from its NURBS form at the segments' full knots.
                Geometry::Curve(c) => {
                    match polycurve_pieces(self.history.authority.as_ref(), o.id, c) {
                        Some(parts) => {
                            made.extend(parts.into_iter().map(Geometry::Curve));
                            remove.push(o.id_string());
                        }
                        None => refused += 1,
                    }
                }
                Geometry::Instance(_) => rest.push(*id),
                _ => refused += 1,
            }
        }
        let mut done = Vec::new();
        if !remove.is_empty() {
            // MEASURED (today's ExplodeCmd): "Exploded 1 object(s) into 6 surfaces
            // (analytic faces from the kernel)", "... into 3 segments".
            let surfaces = made
                .iter()
                .filter(|g| matches!(g, Geometry::Solid(_)))
                .count();
            let segments = made.len() - surfaces;
            let mut parts = Vec::new();
            if segments > 0 {
                parts.push(format!("{segments} segments"));
            }
            if surfaces > 0 {
                parts.push(format!("{surfaces} surfaces"));
            }
            self.history.replace(
                &mut self.scene.doc,
                &remove,
                made,
                crate::edit::DEFAULT_COLOR,
            )?;
            let analytic = if surfaces > 0 {
                " (analytic faces from the kernel)"
            } else {
                ""
            };
            // MEASURED (reference Explode): one curve says "Exploded a curve into N
            // segments."; other inputs keep the count line.
            if remove.len() == 1 && surfaces == 0 {
                done.push(format!("Exploded a curve into {segments} segments."));
            } else {
                done.push(format!(
                    "Exploded {} object(s) into {}{analytic}",
                    remove.len(),
                    parts.join(", ")
                ));
            }
        }
        if !rest.is_empty() {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let (n, m) = a.explode(&rest)?;
            done.push(format!("Exploded {n} block instance(s) into {m} objects"));
        }
        if refused > 0 {
            done.push(format!(
                "Explode: {refused} object(s) not exploded (single curves and surfaces, \
                 and meshes are not implemented in the native host yet)"
            ));
        }
        Ok(done.join("; "))
    }

    /// MEASURED narwhal3d/ui.py `_wanted_pick_cursor` / `_wants_point`: the pointer is
    /// PICK_CURSOR ("CROSSHAIR") over a viewport while the running command takes a
    /// clicked point there (commands.CLICKABLE_KINDS: POINT and DISTANCE steps; the
    /// SelWindow / SelCrossing / SelVisible corners are POINT steps there), else the
    /// default arrow.
    pub fn pick_cursor(&self, x: f64, y: f64) -> bool {
        let clickable = self.sel_rect_cmd.is_some()
            || matches!(
                self.runner
                    .step_kind()
                    .or(self.objc_step_kind())
                    .or(self.shapec_step_kind())
                    .or(self.nzc_step_kind())
                    .or(self.exc_step_kind())
                    .or(self.trace_step_kind())
                    .or(self.cagec_step_kind()),
                Some(StepKind::Point | StepKind::Distance | StepKind::DistanceOrPoint)
            );
        clickable
            && self.hud.choose_popup.is_none()
            && self.hud.dialog.is_none()
            && self.scene.view_at(x, y).is_some()
    }

    /// A running command whose current step asks for curves: clicks should pick a
    /// surface/solid edge as a curve first (exact edge geometry), falling back to
    /// whole-object picking. This is the command-driven picking rule: no manual
    /// sub-object mode is needed while the prompt asks for curves.
    fn curve_pick_wanted(&self) -> bool {
        // ExtrudeCrv's single-object step asks for the boundary, a whole object.
        if self.runner.active_name() == Some("ExtrudeCrv")
            && self.runner.step_kind() == Some(StepKind::Objects)
        {
            return false;
        }
        matches!(
            self.runner.active_name(),
            Some(
                "Extend"
                    | "ExtrudeCrv"
                    | "Extrude"
                    | "Loft"
                    | "EdgeSrf"
                    | "PlanarSrf"
                    | "Sweep1"
                    | "Sweep2"
                    | "ExtrudeCrvToPoint"
                    | "ExtrudeCrvTapered"
            )
        ) && matches!(
            self.runner.step_kind(),
            Some(StepKind::Objects | StepKind::ObjectsMulti)
        )
    }

    /// The nearest exact edge display line under the cursor (Brep surface edges or
    /// solid exact display edges, within the sub-object aperture):
    /// (object index, edge index). Edge index is the position in the object's
    /// `edges` (Brep) or the display/topology order (Solid, as `edge_at`).
    fn edge_hit_at(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        let cam = self.view_camera(x, y)?;
        let seg_dist = |a: P3, b: P3| -> Option<f64> {
            let (a, b) = (snap::project(cam, a)?, snap::project(cam, b)?);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 0.0 {
                (((x - a.0) * dx + (y - a.1) * dy) / l2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            Some((a.0 + t * dx - x).hypot(a.1 + t * dy - y))
        };
        let consider = |best: &mut Option<(f64, usize, usize)>, d: f64, oi: usize, k: usize| {
            if d <= narwhal_host_select::SUBOBJECT_PICK_PX && best.as_ref().is_none_or(|b| d < b.0)
            {
                *best = Some((d, oi, k));
            }
        };
        let mut best: Option<(f64, usize, usize)> = None;
        for (oi, o) in self.scene.doc.objects.iter().enumerate() {
            if self.scene.doc.locked.contains(&o.id) {
                continue;
            }
            match &o.geometry {
                Geometry::Brep { edges, .. } => {
                    for (k, e) in edges.iter().enumerate() {
                        let line = crate::tess::sample_curve(e, 0.0);
                        for w in line.windows(2) {
                            if let Some(d) = seg_dist(w[0], w[1]) {
                                consider(&mut best, d, oi, k);
                            }
                        }
                    }
                }
                Geometry::Solid(_) => {
                    let Some(dsp) = self.scene.exact.get(&o.id) else {
                        continue;
                    };
                    for (k, line) in dsp.edges.iter().enumerate() {
                        for w in line.windows(2) {
                            if let Some(d) = seg_dist(w[0], w[1]) {
                                consider(&mut best, d, oi, k);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        best.map(|(_, oi, k)| (oi, k))
    }

    /// The exact edge curve under the cursor as a curve pick: synthetic name
    /// (`{owner}#edge{k}`), owner display name, and the exact curve. Brep edges
    /// are stored curves; solid edges come from the exact kernel (`edge_curves`,
    /// display/topology order as in `edge_at`).
    fn edge_curve_at(
        &self,
        x: f64,
        y: f64,
    ) -> Option<(String, String, crate::document::NurbsCurve)> {
        let (oi, k) = self.edge_hit_at(x, y)?;
        let o = &self.scene.doc.objects[oi];
        let curve = match &o.geometry {
            Geometry::Brep { edges, .. } => edges.get(k)?.clone(),
            Geometry::Solid(src) => crate::exact::edge_curves(src).ok()?.get(k)?.clone(),
            _ => return None,
        };
        Some((
            format!("{}#edge{}", o.id_string(), k),
            format!("{} edge", self.object_display_name(oi)),
            curve,
        ))
    }

    /// The display polyline of an exact edge (hover highlight for curve picks).
    fn edge_display_line(&self, oi: usize, k: usize) -> Option<Vec<P3>> {
        let o = self.scene.doc.objects.get(oi)?;
        match &o.geometry {
            Geometry::Brep { edges, .. } => edges.get(k).map(|e| crate::tess::sample_curve(e, 0.0)),
            Geometry::Solid(_) => self.scene.exact.get(&o.id)?.edges.get(k).cloned(),
            _ => None,
        }
    }

    /// FilletEdge / ChamferEdge waiting for edges.
    fn picking_edges(&self) -> bool {
        matches!(
            self.runner.active_name(),
            Some("FilletEdge" | "ChamferEdge")
        ) && self
            .runner
            .prompt()
            .is_some_and(|p| p.starts_with("Select edges to"))
    }

    /// The exact solid edge under the cursor (within the 10 px sub-object aperture):
    /// the solid's name and the edge's 1-based id. MEASURED (geometry_core
    /// display_edge_ids_v1): the display edge order is the topology index, id = index + 1.
    fn edge_at(&self, x: f64, y: f64) -> Option<(String, usize)> {
        let cam = self.view_camera(x, y)?;
        let mut best: Option<(f64, String, usize)> = None;
        for o in &self.scene.doc.objects {
            if !matches!(o.geometry, Geometry::Solid(_)) {
                continue;
            }
            let Some(d) = self.scene.exact.get(&o.id) else {
                continue;
            };
            for (k, line) in d.edges.iter().enumerate() {
                for w in line.windows(2) {
                    let (Some(a), Some(b)) = (snap::project(cam, w[0]), snap::project(cam, w[1]))
                    else {
                        continue;
                    };
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    let l2 = dx * dx + dy * dy;
                    let t = if l2 > 0.0 {
                        (((x - a.0) * dx + (y - a.1) * dy) / l2).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let d = (a.0 + t * dx - x).hypot(a.1 + t * dy - y);
                    if d <= narwhal_host_select::SUBOBJECT_PICK_PX
                        && best.as_ref().is_none_or(|b| d < b.0)
                    {
                        best = Some((d, o.id_string(), k + 1));
                    }
                }
            }
        }
        best.map(|(_, n, e)| (n, e))
    }

    /// Status toggles (DisableOsnap, Ortho, Snap, Gumball), visibility swaps
    /// (HideSwap, LockSwap, Isolate, Unisolate; each ONE Undo step) and Flip (selected
    /// curves, surfaces, polysurfaces, meshes and open solids flipped exactly, one Undo step).
    fn mode_command(&mut self, word: &str) -> Option<Changed> {
        let name = [
            "DisableOsnap",
            "Ortho",
            "Planar",
            "Snap",
            "Gumball",
            "HideSwap",
            "LockSwap",
            "Isolate",
            "Unisolate",
            "IsolateLock",
            "UnisolateLock",
            "Flip",
        ]
        .into_iter()
        .find(|w| w.eq_ignore_ascii_case(word))?;
        let toggle = |a: &mut App, key: &str, label: &str| {
            a.hud.toggle(key);
            let on = a.hud.flag(key);
            a.hud
                .cmd
                .message(format!("{label} {}", if on { "on" } else { "off" }));
        };
        let done: Result<String, String> = match name {
            "DisableOsnap" => {
                self.osnap.disabled = !self.osnap.disabled;
                if self.hud.flag("osnap") == self.osnap.disabled {
                    self.hud.toggle("osnap");
                }
                // MEASURED (today's status bar): "Osnap is off" / "Osnap is on".
                Ok(format!(
                    "Osnap is {}",
                    if self.osnap.disabled { "off" } else { "on" }
                ))
            }
            "Ortho" => {
                // MEASURED commands.OrthoCmd (research_preview_14 R7): "Ortho is on." /
                // "Ortho is off." (the status pane's click keeps its own "Ortho on").
                self.hud.toggle("ortho");
                let on = self.hud.flag("ortho");
                Ok(format!("Ortho is {}.", if on { "on" } else { "off" }))
            }
            "Planar" => {
                toggle(self, "planar", "Planar");
                Ok(String::new())
            }
            "Snap" => {
                // MEASURED today's commands.SnapCmd (research_preview_14 R7):
                // "GridSnap is On" / "GridSnap is Off" (the status pane's click keeps
                // its own "Grid Snap on").
                self.hud.toggle("grid_snap");
                let on = self.hud.flag("grid_snap");
                Ok(format!("GridSnap is {}", if on { "On" } else { "Off" }))
            }
            "Gumball" => {
                toggle(self, "gumball", "Gumball is");
                Ok(String::new())
            }
            "Flip" => self.flip_selection(),
            _ => self.swap_modes(name),
        };
        match done {
            Ok(m) if !m.is_empty() => self.hud.cmd.message(m),
            Ok(_) => {}
            Err(e) => self.hud.cmd.message(e),
        }
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            geometry: true,
        })
    }

    /// HideSwap / LockSwap / Isolate / Unisolate as one object-mode transaction.
    fn swap_modes(&mut self, name: &str) -> Result<String, String> {
        let selected: Vec<[u8; 16]> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| o.id)
            .collect();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let ids = a.doc.object_ids().to_vec();
        let mode =
            |id: &narwhal_host_document::Id| a.doc.object(*id).map_or(0, |o| o.attributes.mode);
        let layer_on = |id: &narwhal_host_document::Id| {
            a.doc
                .object(*id)
                .is_some_and(|o| crate::authority::layer_shown(&a.doc, o.attributes.layer))
        };
        let mut isolated = Vec::new();
        let map: Vec<(narwhal_host_document::Id, u8)> = ids
            .iter()
            .filter_map(|id| {
                let m = mode(id);
                match name {
                    // DOCS (reference help HideSwap: "conceals all visible objects"): an
                    // object on a layer that is off is not visible, so it stays as it is.
                    "HideSwap" if m == 0 && layer_on(id) => Some((*id, 1)),
                    "HideSwap" if m == 1 => Some((*id, 0)),
                    "LockSwap" if m == 0 => Some((*id, 2)),
                    "LockSwap" if m == 2 => Some((*id, 0)),
                    "Isolate" if m == 0 && !selected.contains(&id.0) => {
                        isolated.push(id.0);
                        Some((*id, 1))
                    }
                    "Unisolate" if m == 1 && self.isolated.contains(&id.0) => Some((*id, 0)),
                    // OURS: only visible, unlocked, unselected objects lock and are
                    // recorded; hidden and already locked ones stay as they are.
                    "IsolateLock" if m == 0 && !selected.contains(&id.0) => {
                        isolated.push(id.0);
                        Some((*id, 2))
                    }
                    "UnisolateLock" if m == 2 && self.isolate_locked.contains(&id.0) => {
                        Some((*id, 0))
                    }
                    _ => None,
                }
            })
            .collect();
        if name == "Isolate" && selected.is_empty() {
            return Err("Isolate: select objects to keep shown".into());
        }
        if name == "IsolateLock" && selected.is_empty() {
            return Err("IsolateLock: select objects to keep unlocked".into());
        }
        if name == "UnisolateLock" && map.is_empty() {
            return Err("UnisolateLock: no objects locked by IsolateLock".into());
        }
        let n = a.set_mode_map(&map, name)?;
        match name {
            // DERIVED (help Unisolate: "shows all objects hidden by the Isolate
            // command"; today's isolate_state unions nested sets): a second Isolate adds
            // to the record, so Unisolate never strands the first batch hidden.
            "Isolate" => self.isolated.extend(isolated),
            "Unisolate" => self.isolated.clear(),
            // OURS: a second IsolateLock adds to the recorded set, so an object it
            // locked earlier is never stranded locked.
            "IsolateLock" => self.isolate_locked.extend(isolated),
            "UnisolateLock" => self.isolate_locked.clear(),
            _ => {}
        }
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(format!("{name}: {n} object(s) changed"))
    }

    /// SelWindow / SelCrossing / SelVisible (typed or clicked corners), SelLast and SelPrev.
    fn sel_more_command(&mut self, word: &str) -> Option<Changed> {
        use narwhal_command_core::selection as sel;
        let is = |w: &str| w.eq_ignore_ascii_case(word);
        let redraw = Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        };
        let rect = [
            ("SelWindow", RectSelect::Window),
            ("SelCrossing", RectSelect::Crossing),
            ("SelVisible", RectSelect::Visible),
        ];
        if let Some((_, what)) = rect.into_iter().find(|(name, _)| is(name)) {
            self.hud
                .cmd
                .message("First corner of the selection rectangle:".to_string());
            self.sel_rect_cmd = Some((what, None));
            self.sel_rect_anchor = None;
            return Some(redraw);
        }
        let command = if is("SelLast") {
            sel::SELECT_LAST
        } else if is("SelPrev") {
            sel::SELECT_PREVIOUS
        } else {
            return None;
        };
        let locked: Vec<[u8; 16]> = self.pick_blocked();
        let facts = crate::select::facts(&self.scene.doc, &locked);
        let before = self.selection_names();
        let history = if command == sel::SELECT_LAST {
            self.note_created();
            self.last_created.clone()
        } else {
            self.prev_selection.clone()
        };
        // DeselectOthersBeforeSelect: SelLast and SelPrev both replace the selection
        // (MEASURED).
        let deselect = "1";
        let mut args: Vec<&str> = vec![deselect];
        args.extend(history.iter().map(String::as_str));
        let before_ref: Vec<&str> = before.iter().map(String::as_str).collect();
        let Some((rows, _, line)) = sel::select_more(command, &facts, &before_ref, &[], &args)
        else {
            return Some(redraw);
        };
        let (n, b) = (facts.len(), before.len());
        let names: Vec<String> = rows
            .iter()
            .filter_map(|&r| {
                if r < n {
                    Some(facts[r].name.clone())
                } else if r < n + b {
                    Some(before[r - n].clone())
                } else {
                    args.get(r - n - b).map(|s| s.to_string())
                }
            })
            .collect();
        if !rows.is_empty() {
            self.select_names(&names);
        }
        if let Some(l) = line {
            self.hud.cmd.message(l);
        }
        self.sync();
        Some(redraw)
    }

    /// SelColor (#1004): adds the objects whose display color is the typed one. Without a
    /// color, or with one that cannot be read, it asks (again).
    fn sel_color(&mut self, typed: &str) -> Changed {
        use narwhal_command_core::selection as sel;
        let changed = Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        };
        let Some(authority) = self.history.authority.as_ref() else {
            self.hud.cmd.message("SelColor: no document");
            return changed;
        };
        let refused = if typed.is_empty() {
            None
        } else if typed.eq_ignore_ascii_case("Color") {
            Some("the Color picker is not implemented yet; type the color".to_string())
        } else {
            sel::parse_color(typed).err()
        };
        if typed.is_empty() || refused.is_some() {
            if let Some(reason) = refused {
                self.hud.cmd.message(format!("SelColor: {reason}"));
            }
            self.prop_prompt = Some("SelColor");
            self.sync();
            self.hud
                .cmd
                .message("Color to select (R,G,B or R,G,B,A or #RRGGBB):");
            return changed;
        }
        let locked: Vec<[u8; 16]> = self.pick_blocked();
        let mut facts = crate::select::facts(&self.scene.doc, &locked);
        crate::select::add_color_facts(&mut facts, &self.scene.doc, &authority.doc);
        let before = self.selection_names();
        let before_ref: Vec<&str> = before.iter().map(String::as_str).collect();
        let line = match sel::select_property(sel::SELECT_COLOR, &facts, &before_ref, &[], &[typed])
        {
            Some(Ok(rows)) => {
                let chosen = rows.iter().filter(|&&r| r < facts.len()).map(|&r| r as u32);
                self.scene.selected.extend(chosen);
                self.scene.selected.sort_unstable();
                self.scene.selected.dedup();
                sel::report(sel::SELECT_COLOR, &facts, &before_ref, &rows, &[])
            }
            Some(Err(line)) => Some(line),
            None => None,
        };
        if let Some(line) = line {
            self.hud.cmd.message(line);
        }
        self.hud.cmd.set_last("SelColor");
        self.sync();
        changed
    }

    /// The selected sub-objects, projected into every view (clipped to it).
    fn part_marks(&self, marks: &mut Marks, cams: &[&crate::camera::Camera]) {
        use narwhal_host_select::PartKind;
        // Picked surface edges stay highlighted for the whole command: multi-steps
        // hold them in `runner.selection`; Extend's single steps hold them in the
        // session (boundaries/targets), so any cached pick counts there.
        let extend_multi = self.runner.active_name() == Some("Extend");
        let picked_names: Vec<&String> = self
            .picked_edge_curves
            .keys()
            .filter(|n| extend_multi || self.runner.selection.contains(*n))
            .collect();
        // FilletEdge/ChamferEdge: already-picked edges stay highlighted for the
        // whole picking phase (hover alone was not visible enough, #1593 follow-up).
        let bevel_edges: Vec<u64> = if matches!(
            self.runner.active_name(),
            Some("FilletEdge" | "ChamferEdge")
        ) {
            self.runner.bevel_picked_edges()
        } else {
            Vec::new()
        };
        if self.sel_parts.is_empty() && picked_names.is_empty() && bevel_edges.is_empty() {
            return;
        }
        let parts = self.part_scene();
        for &(obj, kind, index) in &self.sel_parts {
            let Some(p) = parts
                .objects
                .get(self.part_object(obj).unwrap_or(usize::MAX))
                .and_then(|o| o.parts.iter().find(|p| p.kind == kind && p.index == index))
            else {
                continue;
            };
            for cam in cams {
                let inside = |s: (f64, f64)| cam.contains(s.0, s.1);
                for line in &p.display.polylines {
                    for w in line.windows(2) {
                        if let (Some(a), Some(b)) =
                            (snap::project(cam, w[0]), snap::project(cam, w[1]))
                        {
                            if let Some(seg) = clip(cam, a, b) {
                                marks.parts.push(seg);
                            }
                        }
                    }
                }
                if kind == PartKind::Face {
                    for t in &p.display.triangles {
                        let q: Vec<_> = t.iter().filter_map(|v| snap::project(cam, *v)).collect();
                        if q.len() == 3 && q.iter().all(|s| inside(*s)) {
                            marks.part_tris.push([q[0], q[1], q[2]]);
                        }
                    }
                }
                for v in &p.display.points {
                    if let Some(s) = snap::project(cam, *v).filter(|s| inside(*s)) {
                        marks.part_points.push(s);
                    }
                }
            }
        }
        // Persistent highlight for edges picked as curves during this command.
        for name in &picked_names {
            let Some(c) = self.picked_edge_curves.get(name.as_str()) else {
                continue;
            };
            let line = crate::tess::sample_curve(c, 0.0);
            for cam in cams {
                for w in line.windows(2) {
                    if let (Some(a), Some(b)) = (snap::project(cam, w[0]), snap::project(cam, w[1]))
                    {
                        if let Some(seg) = clip(cam, a, b) {
                            marks.parts.push(seg);
                        }
                    }
                }
            }
        }
        // Persistent highlight for FilletEdge/ChamferEdge picked edges: the owner is
        // the bevel session's selection (set on each edge click), else the scene
        // selection; edge ids index the object's exact display edges (id = index + 1).
        if !bevel_edges.is_empty() {
            let owner = self
                .runner
                .selection
                .first()
                .and_then(|n| {
                    self.scene
                        .doc
                        .objects
                        .iter()
                        .position(|o| &o.id_string() == n)
                })
                .or_else(|| self.scene.selected.first().map(|k| *k as usize));
            if let Some(oi) = owner {
                let o = &self.scene.doc.objects[oi];
                if let Some(dsp) = self.scene.exact.get(&o.id) {
                    for &eid in &bevel_edges {
                        let Some(line) = eid
                            .checked_sub(1)
                            .and_then(|k| usize::try_from(k).ok())
                            .and_then(|k| dsp.edges.get(k))
                        else {
                            continue;
                        };
                        for cam in cams {
                            for w in line.windows(2) {
                                if let (Some(a), Some(b)) =
                                    (snap::project(cam, w[0]), snap::project(cam, w[1]))
                                {
                                    if let Some(seg) = clip(cam, a, b) {
                                        marks.parts.push(seg);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Selects exactly the objects named (those still shown).
    fn select_names(&mut self, names: &[String]) {
        let mut v: Vec<u32> = (0..self.scene.doc.objects.len() as u32)
            .filter(|&k| names.contains(&self.scene.doc.objects[k as usize].id_string()))
            .filter(|&k| self.pick_admits(k as usize))
            .collect();
        v.sort_unstable();
        self.scene.selected = v;
    }

    /// A SelWindow / SelCrossing / SelVisible corner. The second corner adds what the
    /// rectangle catches (Window: wholly inside; Crossing: touching; SelVisible: touching
    /// and not hidden, [`App::select_visible`]) in the active view; a rectangle that
    /// catches nothing keeps the existing selection.
    fn sel_rect_point(&mut self, p: P3) -> Changed {
        let Some((what, first)) = self.sel_rect_cmd else {
            return Changed::default();
        };
        let Some(a) = first else {
            self.sel_rect_cmd = Some((what, Some(p)));
            self.hud.cmd.message("Opposite corner:".to_string());
            return Changed {
                redraw: true,
                ..Default::default()
            };
        };
        self.sel_rect_cmd = None;
        let cam = self.scene.views[self.scene.active].camera;
        let (Some(sa), Some(sb)) = (snap::project(&cam, a), snap::project(&cam, p)) else {
            return Changed::default();
        };
        let mode = match what {
            RectSelect::Window => narwhal_host_select::DragMode::Window,
            _ => narwhal_host_select::DragMode::Crossing,
        };
        let (sa, sb) = ([sa.0, sa.1], [sb.0, sb.1]);
        let hits = self
            .select_scene(Gesture::Rectangle(&cam, sa, sb, mode))
            .rectangle(&crate::mouse::view(&cam), sa, sb, mode);
        if what == RectSelect::Visible {
            return self.select_visible(&cam, sa, sb, &hits);
        }
        let before = self.scene.selected.len();
        for h in hits {
            let k = h as u32;
            if !self.scene.selected.contains(&k) {
                self.scene.selected.push(k);
            }
        }
        self.scene.selected.sort_unstable();
        let added = self.scene.selected.len() - before;
        self.hud.cmd.message(format!(
            "{added} object{} added to selection.",
            if added == 1 { "" } else { "s" }
        ));
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// The rubber band of a SelWindow / SelCrossing / SelVisible rectangle from its
    /// clicked first corner to the pointer, ordered so the overlay colours it as the
    /// command's mode (left to right: Window; right to left: Crossing).
    fn sel_rect_band(&self, x: f64, y: f64) -> Option<[f64; 4]> {
        let (what, Some(_)) = self.sel_rect_cmd? else {
            return None;
        };
        let [ax, ay] = self.sel_rect_anchor?;
        let (lo, hi) = (ax.min(x), ax.max(x));
        Some(if what == RectSelect::Window {
            [lo, ay, hi, y]
        } else {
            [hi, ay, lo, y]
        })
    }

    /// A press-drag-release: the release away from the pressed first corner is the
    /// opposite corner.
    fn sel_rect_drag_release(&mut self, x: f64, y: f64) -> Option<Changed> {
        let [ax, ay] = self.sel_rect_anchor?;
        if !matches!(self.sel_rect_cmd, Some((_, Some(_)))) {
            return None;
        }
        if (x - ax).hypot(y - ay) <= 3.0 {
            // A click: the opposite corner is the next click.
            return None;
        }
        let cam = self.scene.views[self.scene.active].camera;
        let p = snap::plane_point(&cam, x, y)?;
        self.sel_rect_anchor = None;
        self.hud.sel_rect = None;
        Some(self.sel_rect_point(p))
    }

    fn select_command(&mut self, line: &str) -> Option<Changed> {
        let word = line.split_whitespace().next()?;
        let name = self.runner.resolve(word)?;
        // A host-run command typed in full (Untrim) never prefix-completes to a selection
        // command of the catalog.
        let bare = word.trim_start_matches(['_', '-']);
        if !name.eq_ignore_ascii_case(bare)
            && HOST_RUN_COMMANDS
                .iter()
                .any(|n| n.eq_ignore_ascii_case(bare))
        {
            return None;
        }
        let command = crate::select::command(&name)?;
        let locked: Vec<[u8; 16]> = self.pick_blocked();
        let mut facts =
            crate::select::facts_with_closed(&self.scene.doc, &locked, &|id| self.shape_facts(id));
        self.mark_subds(&mut facts);
        self.apply_filter(&name, command, &facts)
    }

    /// SelVisible: what shows of the objects the crossing window caught (`hits`).
    fn select_visible(
        &mut self,
        cam: &crate::camera::Camera,
        a: [f64; 2],
        b: [f64; 2],
        hits: &[u128],
    ) -> Changed {
        use narwhal_command_core::selection as sel;
        let locked: Vec<[u8; 16]> = self.pick_blocked();
        let mut facts = crate::select::facts(&self.scene.doc, &locked);
        let mut caught = vec![false; facts.len()];
        for &hit in hits {
            if let Some(c) = caught.get_mut(hit as usize) {
                *c = true;
            }
        }
        // As for picking: faces hide what is behind them only in the modes that fill them.
        let shows = match self.occluder_in(self.scene.active) {
            Some(faces) if std::sync::Arc::ptr_eq(&faces, &self.scene.shaded) => {
                crate::select::visible_pixels(cam, &faces, a, b, &caught)
            }
            Some(faces) => {
                crate::select::visible_beside(cam, [&faces, &self.scene.shaded], a, b, &caught)
            }
            None => caught.iter().map(|&c| u32::from(c)).collect(),
        };
        for ((fact, caught), shows) in facts.iter_mut().zip(caught).zip(shows) {
            if caught {
                fact.flags |= sel::OBJECT_IN_CROSSING_WINDOW;
            }
            fact.visible_pixels = shows;
        }
        self.apply_filter("SelVisible", sel::SELECT_VISIBLE, &facts)
            .unwrap_or_default()
    }

    /// Selects the rows a filter of the selection policy takes, and reports them.
    fn apply_filter(
        &mut self,
        name: &str,
        command: u32,
        facts: &[narwhal_command_core::selection::ObjectFacts],
    ) -> Option<Changed> {
        use narwhal_command_core::selection as sel;
        let before = self.selection_names();
        let before_ref: Vec<&str> = before.iter().map(String::as_str).collect();
        let (rows, apply) = sel::select(command, facts, &before_ref)?;
        let shown = self.scene.doc.objects.len();
        // SelVisible adds, as SelWindow and SelCrossing do; so does a type filter
        // (APPLY_ADD: rows past the objects are the kept selection).
        if command != sel::SELECT_VISIBLE && apply != sel::APPLY_ADD {
            self.scene.selected.clear();
        }
        let chosen = rows.iter().filter(|&&r| r < shown).map(|&r| r as u32);
        self.scene.selected.extend(chosen);
        self.scene.selected.sort_unstable();
        self.scene.selected.dedup();
        let found: Vec<String> = self.selection_names();
        let found_ref: Vec<&str> = found.iter().map(String::as_str).collect();
        if let Some(m) = sel::report(command, facts, &before_ref, &rows, &found_ref) {
            self.hud.cmd.message(m);
        }
        // I-F8: an open/closed filter never silently passes over a brep whose IsSolid
        // could not be read -- it says how many it could not classify.
        if matches!(
            command,
            sel::SELECT_CLOSED_SURFACES
                | sel::SELECT_OPEN_SURFACES
                | sel::SELECT_CLOSED_POLYSURFACES
                | sel::SELECT_OPEN_POLYSURFACES
        ) {
            let unknown = facts
                .iter()
                .filter(|f| {
                    f.kind == sel::OBJECT_BREP
                        && f.flags & sel::OBJECT_CLOSED_UNKNOWN != 0
                        && f.flags & sel::OBJECT_LOCKED == 0
                })
                .count();
            if unknown > 0 {
                self.hud.cmd.message(format!(
                    "{name}: {unknown} surface object(s) skipped: open/closed could not be \
                     read (not implemented for imported breps without an exact master yet)"
                ));
            }
        }
        self.hud.cmd.set_last(name);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    /// Exact displays (and their facts) arrived from the display worker: a selection
    /// that waited for them (Properties rows, the gumball box) is shown again.
    pub fn exact_arrived(&mut self) {
        if !self.scene.selected.is_empty() {
            self.selection_rows_key = None;
            self.sync();
        }
    }

    /// A brep's IsSolid from its exact master's `airtight` (None: no master).
    /// The selection filters' facts from an object's exact master summary; an exact shape
    /// without a stored master (a recipe) is measured from its replayed OCCT shape.
    fn shape_facts(&self, id: &[u8; 16]) -> crate::select::ShapeFacts {
        let Some(a) = self.history.authority.as_ref() else {
            return Default::default();
        };
        let hid = narwhal_host_document::Id(*id);
        let Some(o) = a.doc.object(hid) else {
            return Default::default();
        };
        if let Some(m) = &o.master {
            return crate::select::ShapeFacts::from_summary(&m.summary);
        }
        let solid = self
            .scene
            .doc
            .objects
            .iter()
            .any(|x| x.id == *id && matches!(x.geometry, Geometry::Solid(_)));
        if !solid {
            return Default::default();
        }
        a.doc
            .exact_shape_of(hid)
            .ok()
            .and_then(|b| narwhal_host_document::Master::measure(b).ok())
            .map(|m| crate::select::ShapeFacts::from_summary(&m.summary))
            .unwrap_or_default()
    }

    /// The name of whatever owns the command line (a command or one of the host's
    /// private intakes), `None` when idle. Undo refuses and Esc-with-text cancels it.
    fn running_label(&self) -> Option<String> {
        if let Some(name) = self.runner.active_name() {
            return Some(name.to_string());
        }
        if self.gum_typed.is_some() || self.gum_menu.strength_prompt {
            return Some("Gumball".into());
        }
        if let Some((what, _)) = self.sel_rect_cmd {
            let name = match what {
                RectSelect::Window => "SelWindow",
                RectSelect::Crossing => "SelCrossing",
                RectSelect::Visible => "SelVisible",
            };
            return Some(name.into());
        }
        if let Some(p) = self.prop_prompt {
            return Some(p.to_string());
        }
        let other = self.doc_prompt.is_some()
            || self.renaming.is_some()
            || self.inserting.is_some()
            || self.picturing.is_some()
            || self.picture_wait
            || self.annotating.is_some()
            || self.blockc.pending.is_some()
            || self.tooling.is_some()
            || self.crv_tool.is_some()
            || self.tangent.is_some()
            || self.line_mode.is_some()
            || self.crv3.is_some()
            || self.cplaning.is_some();
        other.then(|| "A command".to_string())
    }

    /// Whether a command or private intake owns the command line, i.e. Esc has
    /// something to cancel (every `Action::Cancel` arm in `key` below).
    fn prompt_owned(&self) -> bool {
        self.running_label().is_some()
            || self.objc.is_some()
            || self.shapec.is_some()
            || self.setc.is_some()
            || self.vpc.is_some()
            || self.dragmode_wait
            || self.line_ask.is_some()
            || self.repeat_ask
            || self.zoomdyn.is_some()
            || self.layc.is_some()
            || self.cagec.is_some()
            || self.selc.is_some()
            || self.nzc.is_some()
            || self.exc.is_some()
            || self.tracing.is_some()
            || self.pick_for.is_some()
            || self.selecting
    }

    fn undo(&mut self, redo: bool) -> Changed {
        // No history step may race a held Gumball or grip drag: the first Undo
        // abandons it (nothing applied), like Esc.
        if self.gumball_drag_cancel() || self.grip_cancel() || self.clip_depth_cancel() {
            self.sync();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        // Issue #1252 contract (deliberately replacing today's app's "is running --
        // press Esc first" refusal, ui.py UNDO/REDO): the first Undo/Redo cancels
        // whatever owns the command line -- a command or a private intake -- and a
        // second press navigates history.
        if self.running_label().is_some() {
            return self.key(Key::Esc, 0, "");
        }
        // Edge hunt (keys/during_command/07): text typed on an idle command line is
        // what the first Undo cancels (the #1252 contract above); undoing the document
        // under it left the text to merge with the next command ("50,0,0Line").
        if !self.hud.cmd.text().is_empty() {
            self.hud.cmd.clear();
            self.sync();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        // MEASURED (today's UndoCmd/RedoCmd): the help line, then "Undoing <name>" /
        // "Redoing <name>", or "Nothing to undo" / "Nothing to redo.".
        let name = self.history.next_step_name(redo);
        let kept = self.scene.selected_ids();
        let done = if redo {
            self.history.redo(&mut self.scene.doc)
        } else {
            self.history.undo(&mut self.scene.doc)
        };
        let help = if redo {
            "Redo: Re-apply the most recently undone change."
        } else {
            "Undo: Reverse the most recent change."
        };
        if self.hud.cmd.transcript().last().map(String::as_str) != Some(help) {
            self.hud.cmd.message(help);
        }
        let name = name.unwrap_or_else(|| "Edit".into());
        let msg = match (redo, done) {
            (false, true) => format!("Undoing {name}"),
            (false, false) => "Nothing to undo".into(),
            (true, true) => format!("Redoing {name}"),
            (true, false) => "Nothing to redo.".into(),
        };
        self.hud.cmd.message(msg);
        // MEASURED (parity transform/rotate_mouse/04): Undo keeps the selection of the
        // objects that still exist (found again by id after the rebuild).
        if done {
            self.scene.keep_after_rebuild = kept;
        }
        self.scene.selected.clear();
        Changed {
            redraw: true,
            geometry: done,
            upload: true,
        }
    }

    /// A key press. `mods` are ui_core routing modifier bits.
    /// MEASURED (MaxViewport help): Ctrl+M toggles maximizing the active viewport. The
    /// window routes it here (ui_core's key table has no M).
    pub fn toggle_maximize(&mut self) -> Changed {
        let _ = self.view_command("MaxViewport");
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    pub fn key(&mut self, key: Key, mods: u32, text: &str) -> Changed {
        self.settle_views();
        // One key is one QA console event: an echo it resolves (Enter accepting a
        // completion, "> E" -> "> EdgeContinuity") is logged once, in its final text.
        self.hud.cmd.qa_hold();
        // Repeat (#1611): Esc stops repeating and cancels the running command as usual.
        let stopped = key == Key::Esc && self.repeat_stop_on_esc();
        let c = self.key_event(key, mods, text);
        if stopped {
            self.hud.cmd.message("Repeat: stopped");
            self.sync();
        }
        self.hud.cmd.qa_release();
        c
    }

    fn key_event(&mut self, key: Key, mods: u32, text: &str) -> Changed {
        if let Some(c) = self.exact_job_key(key, mods, text) {
            return c;
        }
        if let Some(c) = self.dialog_key(key, mods, text) {
            return c;
        }
        if let Some(c) = self.report_key(key, mods, text) {
            return c;
        }
        if let Some(c) = self.ai_key_mods(key, mods, text) {
            return c;
        }
        if let Some(c) = self.layers_key(key, mods, text) {
            return c;
        }
        if let Some(c) = self.library_key(key, mods, text) {
            return c;
        }
        // An open popup owns every key (shell_popup.handle_event runs first).
        if let Some(c) = self.popup_key(key, mods, text) {
            return c;
        }
        // An open menubar menu owns the keyboard (Blender's menus are modal): arrows,
        // Enter and the rows' underlined letters drive it; Escape closes it below; any
        // other key is swallowed, never typed into the command line.
        if key != Key::Esc
            && self
                .hud
                .chrome
                .as_ref()
                .is_some_and(|c| c.open_menu().is_some())
        {
            use narwhal_host_chrome::MenuKey as M;
            use narwhal_ui_core::routing::{ALT, CTRL};
            let letter = text.chars().next().filter(|c| c.is_ascii_alphabetic());
            let mk = match key {
                Key::Up => Some(M::Up),
                Key::Down => Some(M::Down),
                Key::Left => Some(M::Left),
                Key::Right => Some(M::Right),
                Key::Ret | Key::NumpadEnter => Some(M::Enter),
                _ if mods & (CTRL | ALT) == 0 => letter.map(M::Letter),
                _ => None,
            };
            return match mk {
                Some(mk) => self
                    .chrome_input(ChromeInput::MenuKey(mk))
                    .unwrap_or_default(),
                None => Changed::default(),
            };
        }
        if let Some(c) = self.layer_book_key(key, mods) {
            return c;
        }
        if let Some(c) = self.walk_key(key, mods) {
            return c;
        }
        if self.picture_wait && key == Key::V && mods & crate::camera::MOD_CTRL != 0 {
            return self.picture_paste();
        }
        // Escape cancels a load in flight first (#1136), then closes an open menu (its
        // submenus one at a time).
        // MEASURED (pair selection/select_kinds step 07): Escape during a held selection
        // drag abandons the rectangle -- today logs nothing at the release and the
        // selection is unchanged. Only the drag goes; the rest of Esc waits for the next.
        if key == Key::Esc && self.press.is_some() && self.hud.sel_rect.is_some() {
            self.press = None;
            self.hud.sel_rect = None;
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if key == Key::Esc {
            if let Some(c) = self.fullscreen_escape() {
                return c;
            }
        }
        if key == Key::Esc && self.cancel_load() {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if key == Key::Esc {
            if let Some(c) = self.chrome_input(ChromeInput::Escape) {
                return c;
            }
        }
        // MEASURED narwhal3d/ui.py ESCAPE -> _escape_command: one Esc cancels a running
        // command (or intake) even with text typed at its prompt; the text goes too.
        if key == Key::Esc
            && self.hud.cmd.preedit().is_empty()
            && !self.hud.cmd.text().is_empty()
            && self.prompt_owned()
        {
            self.hud.cmd.clear();
        }
        // MEASURED ui.py ESCAPE -> AppState.cancel: with no command or prompt running,
        // the controller's cancel queues nothing, so the typed text stays (only the
        // rest of Esc happens).
        let idle_keep = key == Key::Esc
            && self.hud.cmd.preedit().is_empty()
            && !self.hud.cmd.text().is_empty()
            && !self.hud.cmd.active
            && !self.prompt_owned();
        let action = if idle_keep {
            Action::Cancel
        } else {
            self.hud.key(key, mods, text)
        };
        // A one-letter answer is the option whose activation letter it is (drawn in
        // amber at the prompt): host sessions resolve it here, like command_core does.
        let action = match action {
            Action::Run(line) => {
                Action::Run(ui::option_for_key(&self.hud.shown_prompt(), &line).unwrap_or(line))
            }
            a => a,
        };
        let mut changed = match action {
            Action::None => return Changed::default(),
            Action::Redraw => Changed {
                redraw: true,
                ..Default::default()
            },
            Action::Run(line) if self.sel_rect_cmd.is_some() => {
                self.hud.cmd.clear();
                let v: Vec<f64> = line
                    .split(',')
                    .filter_map(|t| t.trim().parse::<f64>().ok())
                    .collect();
                match v.as_slice() {
                    [x, y] => self.sel_rect_point([*x, *y, 0.0]),
                    [x, y, z] => self.sel_rect_point([*x, *y, *z]),
                    _ => {
                        self.sel_rect_cmd = None;
                        self.hud.cmd.message("Selection cancelled".to_string());
                        Changed {
                            redraw: true,
                            ..Default::default()
                        }
                    }
                }
            }
            Action::Run(line) if self.gum_menu.strength_prompt => {
                self.hud.cmd.clear();
                let c = self.gumball_strength_typed(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.gum_typed.is_some() => {
                self.hud.cmd.clear();
                let c = self.gumball_typed(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.crv_tool.is_some() => {
                self.hud.cmd.clear();
                let c = self.curve_tool_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.line_mode.is_some() => {
                self.hud.cmd.clear();
                self.line_mode_input(&line)
            }
            Action::Run(line) if self.tangent.is_some() => {
                self.hud.cmd.clear();
                self.tangent_input(&line)
            }
            Action::Run(line) if self.crv3.is_some() => {
                self.hud.cmd.clear();
                let c = self.curve3_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.cplaning.is_some() => {
                self.hud.cmd.clear();
                self.cplane_input(&line)
            }
            Action::Run(line) if self.cagec.is_some() => {
                self.hud.cmd.clear();
                let c = self.cagec_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.layc.is_some() => {
                self.hud.cmd.clear();
                let c = self.layc_input(&line);
                self.sync();
                c
            }
            Action::Run(_) if self.zoomdyn.is_some() => {
                self.hud.cmd.clear();
                self.zoom_dynamic_release().unwrap_or_default()
            }
            Action::Run(line) if self.setc.is_some() => {
                self.hud.cmd.clear();
                let c = self.setc_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.vpc.is_some() => {
                self.hud.cmd.clear();
                let c = self.vpc_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.repeat_ask => {
                self.hud.cmd.clear();
                self.repeat_input(&line)
            }
            Action::Run(line) if self.line_ask.is_some() => {
                self.hud.cmd.clear();
                self.line_ask_input(&line)
            }
            Action::Run(line) if self.dragmode_wait => {
                self.hud.cmd.clear();
                let c = self.dragmode_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.tracing.is_some() => {
                self.hud.cmd.clear();
                let c = self.trace_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.exc.is_some() => {
                self.hud.cmd.clear();
                let c = self.exc_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.nzc.is_some() => {
                self.hud.cmd.clear();
                let c = self.nzc_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.pick_for.is_some() => {
                self.hud.cmd.clear();
                self.pick_for_input(&line)
            }
            Action::Run(line) if self.selecting => {
                self.hud.cmd.clear();
                self.select_input(&line)
            }
            Action::Run(line) if self.selc.is_some() => {
                self.hud.cmd.clear();
                let c = self.selc_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.objc.is_some() => {
                self.hud.cmd.clear();
                let c = self.objc_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.shapec.is_some() => {
                self.hud.cmd.clear();
                let c = self.shapec_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.tooling.is_some() => {
                self.hud.cmd.clear();
                let c = self.tool_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.blockc.pending.is_some() => {
                self.hud.cmd.clear();
                let c = self.block_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.annotating.is_some() => {
                self.hud.cmd.clear();
                let c = self.annotation_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.picture_wait => {
                self.hud.cmd.clear();
                let c = self.picture_source_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.picturing.is_some() => {
                self.hud.cmd.clear();
                let c = self.picture_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.inserting.is_some() => {
                self.hud.cmd.clear();
                let c = self.insert_input(&line);
                self.sync();
                c
            }
            Action::Run(line) if self.doc_prompt.is_some() => {
                self.hud.cmd.clear();
                self.doc_prompt_input(&line)
            }
            Action::Run(line) if self.prop_prompt == Some("Hatch") => {
                self.hud.cmd.clear();
                self.hatch_input(&line)
            }
            Action::Run(line) if self.prop_prompt == Some("SetObjectDisplayMode") => {
                self.object_mode_input(&line)
            }
            Action::Run(line) if self.prop_prompt == Some("TextMask") => {
                self.text_mask_input(&line)
            }
            Action::Run(line) if self.prop_prompt == Some("SelColor") => {
                self.prop_prompt = None;
                self.hud.cmd.clear();
                if line.trim().is_empty() {
                    self.hud.cmd.message("SelColor: cancelled");
                    self.sync();
                    return Changed {
                        redraw: true,
                        ..Default::default()
                    };
                }
                self.sel_color(line.trim())
            }
            Action::Run(line)
                if self.prop_prompt == Some("SetObjectName")
                    && object_name_option(&line).is_some() =>
            {
                self.hud.cmd.clear();
                self.name_counter = object_name_option(&line).expect("checked")(self.name_counter);
                let t = self.object_name_prompt();
                self.hud.cmd.message(t);
                self.sync();
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Run(line) if self.prop_prompt.is_some() => {
                let which = self.prop_prompt.take().expect("checked");
                self.hud.cmd.clear();
                if which == "EditText" {
                    return self.edit_text_answer(&line);
                }
                let ids = self.selected_ids();
                let done = match self.history.authority.as_mut() {
                    None => Err("no document".to_string()),
                    Some(_) if line.trim().is_empty() => Ok(format!("{which}: cancelled")),
                    Some(a) if which == "SetObjectName" => {
                        // MEASURED: typing "" removes the name.
                        let base = match line.trim() {
                            "\"\"" => "",
                            t => t,
                        };
                        let names: Vec<String> = (1..=ids.len())
                            .map(
                                |i| match (self.name_counter && !base.is_empty(), ids.len()) {
                                    (true, _) => format!("{base} {i}"),
                                    _ => base.to_string(),
                                },
                            )
                            .collect();
                        a.set_object_names(&ids, &names)
                            .map(|n| format!("Named {n} object(s) {base:?}"))
                    }
                    Some(a) if which == "SetLinetype" => set_linetype::answer(a, &ids, &line),
                    Some(a) => a.find_layer(&line).and_then(|l| {
                        a.set_properties(&ids, None, Some(l))
                            .map(|n| format!("Moved {n} object(s) to layer {:?}", line.trim()))
                    }),
                };
                self.keep_selection_after_edit(done.map_err(|e| format!("{which}: {e}")))
            }
            Action::Run(line) if self.renaming.is_some() => {
                let id = self.renaming.take().expect("checked");
                let done = match self.history.authority.as_mut() {
                    Some(_) if line.trim().is_empty() => Ok(String::new()),
                    Some(a) => a
                        .rename_layer(id, &line)
                        .map(|_| format!("Renamed layer to {:?}", line.trim())),
                    None => Err("no document".into()),
                };
                self.hud.cmd.clear();
                self.after_layer_edit(done)
            }
            Action::Run(line) => {
                if self.runner.active_name().is_some() {
                    if let Some(c) = self.fillet_two_typed(&line) {
                        self.hud.cmd.clear();
                        self.sync();
                        return c;
                    }
                    if let Some(c) = self.ref_snap_typed(&line) {
                        self.hud.cmd.clear();
                        self.sync();
                        return c;
                    }
                    let locked = match self.pick_lock_typed(&line) {
                        pick_constraint::Typed::Pass => None,
                        pick_constraint::Typed::Held(msg) => {
                            if let Some(msg) = msg {
                                self.hud.cmd.message(msg);
                            }
                            return Changed {
                                redraw: true,
                                ..Default::default()
                            };
                        }
                        pick_constraint::Typed::Place(p) => Some(p),
                    };
                    let locked = locked
                        .or_else(|| line.is_empty().then(|| self.pick_lock_enter()).flatten());
                    let default =
                        locked.or_else(|| line.is_empty().then(|| self.enter_default()).flatten());
                    let set_step = self.runner.step_kind() == Some(StepKind::ObjectsMulti)
                        && default.is_none();
                    if set_step
                        && self.runner.active_name() == Some("Join")
                        && line
                            .trim()
                            .eq_ignore_ascii_case(narwhal_command_core::join::UNDO)
                    {
                        return self.join_undo_pick();
                    }
                    if set_step && line.is_empty() {
                        if let Some(c) = self.refuse_unknown_typed_set() {
                            return c;
                        }
                    }
                    if !set_step {
                        self.typed_set.clear();
                    }
                    let typed_name = (set_step && !line.is_empty()).then(|| line.clone());
                    let input = match default {
                        Some(p) => Input::Point(p),
                        None if line.is_empty() => Input::Enter,
                        None => Input::Text(&line),
                    };
                    if matches!(
                        self.runner.step_kind(),
                        Some(StepKind::Objects | StepKind::ObjectsMulti)
                    ) {
                        // Whole-object selection from the scene, plus any synthetic
                        // picked-edge names already taken for this command.
                        let kept_edges: Vec<String> = self
                            .runner
                            .selection
                            .iter()
                            .filter(|n| self.picked_edge_curves.contains_key(n.as_str()))
                            .cloned()
                            .collect();
                        self.runner.selection = self.selection_names();
                        for n in kept_edges {
                            if !self.runner.selection.contains(&n) {
                                self.runner.selection.push(n);
                            }
                        }
                        let used = self.runner.consumed_picks();
                        self.runner.selection.retain(|n| !used.contains(n));
                    }
                    if let Some(n) = typed_name.as_deref().or((!set_step
                        && !line.is_empty()
                        && self.runner.step_kind() == Some(StepKind::Objects))
                    .then_some(line.as_str()))
                    {
                        let n = n.to_string();
                        if let Some(c) = self.consumed_pick_refused(&n, &n) {
                            return c;
                        }
                    }
                    let step = self.feed_runner(input);
                    let c = self.log(step);
                    // Only what the set took as a name (not an option like Split=Yes).
                    if let Some(n) = typed_name {
                        let added = format!("{n} added (");
                        if self
                            .hud
                            .cmd
                            .transcript()
                            .last()
                            .is_some_and(|l| l.starts_with(&added))
                        {
                            self.typed_set.push(n);
                        }
                    }
                    c
                } else if let Some(name) = self
                    .hud
                    .selected_completion()
                    .map(str::to_string)
                    .filter(|n| {
                        // Enter accepts the highlighted completion (ui.py SUBMIT) unless the
                        // line is already an exact name or carries arguments.
                        !line.contains(' ')
                            && self.runner.catalog().get(&line.to_lowercase()).is_none()
                            && by_name_command(&line).is_none()
                            && !HOST_RUN_COMMANDS
                                .iter()
                                .any(|c| c.eq_ignore_ascii_case(&line))
                            && !HOST_CHROME_KEYS.contains(&line.to_lowercase().as_str())
                            && !n.is_empty()
                    })
                {
                    self.hud.cmd.replace_echo(&name);
                    self.run_name(&name)
                } else if line.is_empty() {
                    Changed::default()
                } else {
                    // MEASURED today (QA run6 keys/cmdline_editing 15): Enter takes the
                    // highlighted completion, so a typed "LINE" echoes "> Line".
                    let canonical = (!line.contains(' '))
                        .then(|| self.runner.catalog().get(&line.to_lowercase()))
                        .flatten()
                        .map(|e| e.name.clone())
                        .filter(|n| *n != line);
                    if let Some(n) = canonical {
                        self.hud.cmd.replace_echo(&n);
                    }
                    self.run_name(&line)
                }
            }
            Action::Cancel if self.ref_taking_input() => {
                let c = self.ref_cancel();
                self.sync();
                c
            }
            Action::Cancel if self.doc_prompt.is_some() => self.doc_prompt_cancel(),
            Action::Cancel if self.inserting.is_some() => self.insert_cancel(),
            Action::Cancel if self.picturing.is_some() || self.picture_wait => {
                self.picture_cancel()
            }
            Action::Cancel if self.annotating.is_some() => self.annotation_cancel(),
            Action::Cancel if self.blockc.pending.is_some() => self.block_cancel(),
            Action::Cancel if self.tooling.is_some() => self.tool_cancel(),
            Action::Cancel if self.crv_tool.is_some() => self.curve_tool_escape(),
            Action::Cancel if self.tangent.is_some() => self.tangent_cancel(),
            Action::Cancel if self.line_mode.is_some() => self.line_mode_cancel(),
            Action::Cancel if self.crv3.is_some() => self.curve3_cancel(),
            Action::Cancel if self.cplaning.is_some() => self.cplane_cancel(),
            // Esc retires every private intake: the next typed command is a command.
            Action::Cancel if self.sel_rect_cmd.is_some() => {
                self.sel_rect_cmd = None;
                self.hud.sel_rect = None;
                self.hud.cmd.message("Selection cancelled".to_string());
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Cancel if self.gum_typed.is_some() => {
                self.gum_typed = None;
                self.hud.cmd.message("Gumball: cancelled");
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Cancel if self.prop_prompt.is_some() => {
                let which = self.prop_prompt.take().expect("checked");
                self.hud.cmd.message(format!("{which}: cancelled"));
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Cancel if self.renaming.is_some() => {
                self.renaming = None;
                self.hud.cmd.message("Rename layer: cancelled");
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Cancel if self.view_session.is_some() => {
                self.view_session_end().unwrap_or_default()
            }
            Action::Cancel if self.objc.is_some() => self.objc_cancel(),
            Action::Cancel if self.shapec.is_some() => self.shapec_cancel(),
            Action::Cancel if self.setc.is_some() => self.setc_cancel(),
            Action::Cancel if self.vpc.is_some() => self.vpc_cancel(),
            Action::Cancel if self.dragmode_wait => self.dragmode_cancel(),
            Action::Cancel if self.line_ask.is_some() => self.line_ask_input(""),
            Action::Cancel if self.repeat_ask => self.repeat_cancel(),
            Action::Cancel if self.zoomdyn.is_some() => self.zoom_dynamic_cancel(),
            Action::Cancel if self.layc.is_some() => self.layc_cancel(),
            Action::Cancel if self.cagec.is_some() => self.cagec_cancel(),
            Action::Cancel if self.selc.is_some() => self.selc_cancel(),
            Action::Cancel if self.exc.is_some() => self.exc_cancel(),
            Action::Cancel if self.nzc.is_some() => self.nzc_cancel(),
            Action::Cancel if self.tracing.is_some() => self.trace_cancel(),
            Action::Cancel if self.pick_for.is_some() => self.pick_for_cancel(),
            Action::Cancel if self.selecting => self.select_cancel(),
            Action::Cancel if self.gum_menu.strength_prompt => {
                self.gum_menu.strength_prompt = false;
                self.hud.cmd.message("Gumball: drag strength unchanged");
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Cancel if self.gumball_follow_cancel() => Changed {
                redraw: true,
                ..Default::default()
            },
            Action::Cancel if self.gumball_drag_cancel() => Changed {
                redraw: true,
                upload: true,
                ..Default::default()
            },
            Action::Cancel if self.clip_depth_cancel() => Changed {
                redraw: true,
                ..Default::default()
            },
            Action::Cancel if self.grip_cancel() => Changed {
                redraw: true,
                ..Default::default()
            },
            Action::Cancel => {
                if self.runner.active_name().is_some() {
                    let step = self.runner.feed(Input::Cancel);
                    self.log(step)
                } else {
                    // MEASURED ui.py ESCAPE (`_escape_command`, `clear_subobject_selection`,
                    // `clear_control_point_selection`) and pairs selection/select_kinds +
                    // probe esc_probe: idle Esc drops sub-object and control-point picks;
                    // the OBJECT selection stays.
                    self.sel_parts.clear();
                    self.sel_points.clear();
                    Changed {
                        redraw: true,
                        upload: true,
                        ..Default::default()
                    }
                }
            }
            Action::Tab => self.tab(),
            Action::Clipboard(t) => {
                self.clipboard.set(t);
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Paste => {
                if let Some(t) = self.clipboard.get() {
                    self.hud.cmd.paste(&t);
                }
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Undo => self.undo(false),
            Action::Redo => self.undo(true),
        };
        if changed.geometry {
            self.scene.rebuild();
            changed.upload = true;
        }
        self.sync();
        changed.redraw = true;
        changed
    }

    /// Tab (MEASURED ui.py TAB): idle with text -> run the completion; during a point
    /// pick with nothing typed -> lock the direction from the previous point.
    fn tab(&mut self) -> Changed {
        let text = self.hud.cmd.text();
        if self.runner.active_name().is_none() {
            if text.trim().is_empty() {
                return Changed::default();
            }
            let name = by_name_command(&text)
                .map(|(_, n)| n.to_string())
                .or_else(|| curves1::exact_name(&text).map(str::to_string))
                .or_else(|| self.hud.selected_completion().map(str::to_string))
                .or_else(|| self.runner.resolve(&text))
                // A host command without a catalog row, typed in full (#1210).
                .or_else(|| {
                    let exact = |n: &&&str| n.eq_ignore_ascii_case(text.trim());
                    HOST_RUN_COMMANDS.iter().find(exact).map(|n| n.to_string())
                });
            let Some(name) = name else {
                return Changed::default();
            };
            self.hud.cmd.clear();
            self.hud.cmd.message(format!("> {name}"));
            return self.run_name(&name);
        }
        if !text.trim().is_empty() {
            return Changed::default();
        }
        if self.lock.take().is_some() {
            self.hud.cmd.message("Direction lock off");
        } else if let (Some(from), Some(s)) = (
            self.from(),
            self.cursor.and_then(|(x, y)| self.snapped(x, y)),
        ) {
            self.lock = unit([0, 1, 2].map(|i| s.point[i] - from[i]));
            if self.lock.is_some() {
                self.hud.cmd.message("Direction locked");
            }
        }
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The pointer left the window: hover (and its toolbar tooltip) ends, as in
    /// today's app where leaving a button drops its tooltip (PARITY2 a: a stale
    /// tooltip stayed when the pointer left over the window edge).
    pub fn cursor_left(&mut self) -> Changed {
        self.hud.status_tip = None;
        self.hud.hover_menu_pane = None;
        self.hud.hover_title_arrow = None;
        self.hud.hover_pane_control = None;
        self.hud.hover_option = None;
        self.hud.pressed_option = None;
        self.hud.hover_status_pane = None;
        self.hud.hover_view_tab = None;
        let _ = self.chrome_input(ChromeInput::PointerMove {
            x: -1.0e6,
            y: -1.0e6,
        });
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// Any mouse button went down: today's status-pane tooltip goes and stays away
    /// while the pointer remains on that pane.
    pub fn pointer_pressed(&mut self) -> Changed {
        // A press on a prompt option shows it pressed until the click lands.
        let pressed = self.hud.hover_option.clone();
        let option_changed = pressed != self.hud.pressed_option;
        self.hud.pressed_option = pressed;
        let Some((x, y)) = self.hud.status_tip.take() else {
            return Changed {
                redraw: option_changed,
                ..Default::default()
            };
        };
        self.hud.status_tip_dismissed = self.hud.status_pane_at(x, y, self.width, self.height);
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    pub fn cursor(&mut self, x: f64, y: f64) -> Changed {
        if matches!(self.popup_still, Some(Some(p)) if p != (x, y)) {
            self.popup_still = Some(None);
        }
        let mut c = self.cursor_moved(x, y);
        if self.gizmo_hover(x, y) {
            c.redraw = true;
        }
        // Today's status-pane tooltip follows the pointer onto a button pane, and goes
        // with any press, menu or popup.
        let pane = self.hud.status_pane_at(x, y, self.width, self.height);
        let menu_pane = pane.clone().filter(|p| {
            self.hud
                .cells()
                .iter()
                .any(|c| c["id"].as_str() == Some(p) && c["widget"].as_str() == Some("menu"))
        });
        let arrow = match self.hud.view_chrome_at(x, y) {
            Some((i, crate::viewchrome::Hit::Arrow)) => Some(i),
            _ => None,
        };
        if menu_pane != self.hud.hover_menu_pane || arrow != self.hud.hover_title_arrow {
            c.redraw = true;
        }
        self.hud.hover_menu_pane = menu_pane;
        self.hud.hover_title_arrow = arrow;
        let control = if self.hud.chrome.is_some() {
            self.hud.pane_control_at(x, y)
        } else {
            None
        };
        if control != self.hud.hover_pane_control {
            c.redraw = true;
            self.hud.hover_pane_control = control;
        }
        let tab = self.hud.view_tab_at(x, y);
        if tab != self.hud.hover_view_tab {
            c.redraw = true;
            self.hud.hover_view_tab = tab;
        }
        if pane != self.hud.hover_status_pane {
            c.redraw = true;
            self.hud.hover_status_pane = pane.clone();
        }
        let opt = self.hud.option_at(x, y, self.width, self.height);
        if opt != self.hud.hover_option {
            c.redraw = true;
            if opt.is_none() {
                self.hud.pressed_option = None;
            }
            self.hud.hover_option = opt;
        }
        if pane != self.hud.status_tip_dismissed {
            self.hud.status_tip_dismissed = None;
        }
        let tip = (self
            .hud
            .chrome
            .as_ref()
            .is_some_and(|c| c.open_menu().is_none())
            && self.hud.choose_popup.is_none()
            && self.hud.status_tip_dismissed.is_none()
            && self.hud.status_button_at(x, y, self.width, self.height))
        .then_some((x, y));
        if tip.is_some() != self.hud.status_tip.is_some() {
            c.redraw = true;
        }
        self.hud.status_tip = tip;
        c
    }

    fn cursor_moved(&mut self, x: f64, y: f64) -> Changed {
        if let Some(c) = self.gizmo_move(x, y) {
            return c;
        }
        if self.hud.cmd.pointer_dragging() {
            self.hud.command_pointer(x, y, self.height, true);
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if let Some(c) = self.dialog_input(narwhal_host_chrome::DialogInput::Move { x, y }) {
            self.cursor = Some((x, y));
            return c;
        }
        if let Some(dx) = self.dock_resize {
            self.cursor = Some((x, y));
            self.drag_dock_edge(x - dx);
            return Changed {
                redraw: true,
                geometry: true,
                upload: true,
            };
        }
        if let Some(c) = self.zoom_dynamic_drag(y) {
            self.cursor = Some((x, y));
            return c;
        }
        if let Some((dx, dy)) = self.float_resize {
            self.cursor = Some((x, y));
            let s = self.hud.chrome_state.scale;
            let [mw, mh] = narwhal_host_chrome::Chrome::FLOAT_MIN.map(|v| v * s);
            if let Some(f) = self.hud.chrome_state.dock_float.as_mut() {
                f[2] = (x - dx - f[0]).max(mw);
                f[3] = (y - dy - f[1]).max(mh);
            }
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if let Some((dx, dy)) = self.float_drag {
            self.cursor = Some((x, y));
            if let Some(f) = self.hud.chrome_state.dock_float.as_mut() {
                f[0] = x - dx;
                f[1] = y - dy;
            }
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let _ = self.chrome_input(ChromeInput::PointerMove { x, y });
        self.cursor = Some((x, y));
        self.library_pointer(x, y);
        if let Some(d) = self.divider {
            self.divider = Some(self.drag_divider(d, x, y));
            self.scene.layout_views();
            self.sync();
            return Changed {
                redraw: true,
                upload: true,
                ..Default::default()
            };
        }
        if self.gum.is_some() {
            self.gumball_drag(x, y);
        }
        if self.grip_drag.is_some() {
            self.grip_motion(x, y);
        }
        if self.clip_depth_drag.is_some() {
            self.clip_depth_motion(x, y);
        }
        if self.gum_follow.is_some() {
            self.gumball_follow_motion(x, y);
        }
        self.sel_brush_move(x, y, false);
        self.parab_live();
        // A drag from an empty spot (or with Alt) shows the selection rectangle.
        self.hud.sel_rect = self.press.and_then(|(at, m)| {
            let on = !m.alt && self.press_on_object(at);
            (!narwhal_host_select::press_is_pick(at, [x, y], on, m.alt))
                .then_some([at[0], at[1], x, y])
        });
        if let Some(r) = self.sel_rect_band(x, y) {
            self.hud.sel_rect = Some(r);
        }
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// Left click at frame pixel (x, y).
    pub fn click(&mut self, x: f64, y: f64) -> Changed {
        if self.exact_job.is_some() {
            return Changed::default();
        }
        self.click_with(x, y, false, false)
    }

    /// The faces that hide what is behind them in view `k` (None: none do): those of the
    /// objects it draws in a mode that fills them.
    fn occluder_in(&self, k: usize) -> Option<std::sync::Arc<crate::tess::Shaded>> {
        self.scene.faces_drawn(k, self.mode, Mode::opaque)
    }

    /// [`App::occluder_in`] for the view under frame pixel (x, y).
    fn occluder_at(&self, x: f64, y: f64) -> Option<std::sync::Arc<crate::tess::Shaded>> {
        self.occluder_in(self.scene.view_at(x, y).unwrap_or(self.scene.active))
    }

    /// The object under viewport pixel (x, y): a visible point object within the
    /// curve pick radius first (OURS: points as curves), then wires and faces.
    pub fn pick_object(&self, x: f64, y: f64) -> Option<u32> {
        let cam = self.view_camera(x, y)?;
        let occluder = self.occluder_at(x, y);
        let occluder = occluder.as_deref();
        let point = self
            .scene
            .doc
            .objects
            .iter()
            .enumerate()
            .filter(|&(k, _)| self.pick_admits(k))
            .filter(|(_, o)| !self.scene.doc.locked.contains(&o.id))
            .filter_map(|(k, o)| {
                // A point object, or the nearest point of a point cloud.
                let near = |p: [f64; 3]| {
                    let (sx, sy) = snap::project(cam, p)?;
                    let d = (sx - x).hypot(sy - y);
                    // The occlusion ray last: only for points in the aperture.
                    (d <= crate::pick::CURVE_PICK_PX && snap::visible(cam, occluder, p))
                        .then_some((d, k as u32))
                };
                match &o.geometry {
                    Geometry::Point(p) => near(*p),
                    Geometry::Points(ps) => ps
                        .iter()
                        .filter_map(|p| near(*p))
                        .min_by(|a, b| a.0.total_cmp(&b.0)),
                    _ => None,
                }
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, k)) = point {
            return Some(k);
        }
        let hit = self.scene.pick_in(self.mode, x, y);
        hit.map(|p| p.object).filter(|&k| {
            self.pick_admits(k as usize)
                && !self
                    .scene
                    .doc
                    .locked
                    .contains(&self.scene.doc.objects[k as usize].id)
        })
    }

    /// Join's Undo option (MEASURED help: "removes the last selected object from the join
    /// operation"): the last object clicked into the set leaves the selection, else the
    /// last name typed into it leaves the set. OURS: clicks are undone before typed names.
    fn join_undo_pick(&mut self) -> Changed {
        let msg = if let Some(k) = self.set_picks.pop() {
            self.scene.selected.retain(|&s| s != k);
            self.runner.selection = self.selection_names();
            self.sync();
            let shown = self.object_display_name(k as usize);
            format!(
                "Join: removed {shown} ({} selected)",
                self.scene.selected.len()
            )
        } else if let Some(n) = self.typed_set.pop() {
            self.runner.pop_pending_multi();
            format!("Join: removed {n} ({} typed)", self.typed_set.len())
        } else {
            "Join: there is no selected object to undo".into()
        };
        self.hud.cmd.message(msg);
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// Names of the selected objects.
    /// The object's name as today's app shows it ("Box1"), else its id.
    /// Enter ends an object set holding typed names that name no object: MEASURED
    /// commands.py `_refuse_unknown_names` (QA run6 lifecycle/selection_persist 06):
    /// "Copy: no objects named '0,0,0', '0,-6,0'", the typed set is dropped and the
    /// command keeps asking for objects. Only for a set that is the command's first
    /// step, which a fresh start of the command restores exactly; else `None`.
    fn refuse_unknown_typed_set(&mut self) -> Option<Changed> {
        let typed = std::mem::take(&mut self.typed_set);
        let missing: Vec<String> = typed
            .into_iter()
            .filter(|n| self.object_named(n).is_none())
            .collect();
        if missing.is_empty() {
            return None;
        }
        let name = self.runner.active_name()?.to_string();
        let catalog = self.runner.catalog();
        let first = catalog
            .resolve(&name)
            .and_then(|e| catalog.descriptor(e))
            .and_then(|d| {
                d.steps
                    .first()
                    .map(|s| s.0.trim_end_matches(':').to_string())
            })?;
        if !self.runner.prompt().is_some_and(|p| p.starts_with(&first)) {
            return None;
        }
        // Python repr: single quotes unless the text holds one.
        let repr = |n: &str| {
            if n.contains('\'') && !n.contains('"') {
                format!("\"{n}\"")
            } else {
                format!("'{}'", n.replace('\'', "\\'"))
            }
        };
        let listed: Vec<String> = missing.iter().map(|n| repr(n)).collect();
        let noun = if missing.len() == 1 {
            "object"
        } else {
            "objects"
        };
        let _ = self.runner.start(&name);
        self.hud
            .cmd
            .message(format!("{name}: no {noun} named {}", listed.join(", ")));
        self.sync();
        Some(Changed {
            redraw: true,
            ..Default::default()
        })
    }

    pub(crate) fn object_display_name(&self, k: usize) -> String {
        let Some(o) = self.scene.doc.objects.get(k) else {
            return String::new();
        };
        self.history
            .authority
            .as_ref()
            .and_then(|a| a.doc.object(narwhal_host_document::Id(o.id)))
            .map(|d| d.attributes.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| o.id_string())
    }

    pub fn selection_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| o.id_string())
            .collect();
        // Selected control points: their objects (commands then move the points).
        for (id, _) in &self.sel_points {
            if let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id == id) {
                if !names.contains(&o.id_string()) {
                    names.push(o.id_string());
                }
            }
        }
        // Picked faces and edges: their solids (commands then act on the parts).
        for &(obj, _, _) in &self.sel_parts {
            if let Some(o) = self
                .part_object(obj)
                .and_then(|k| self.scene.doc.objects.get(k))
            {
                if !names.contains(&o.id_string()) {
                    names.push(o.id_string());
                }
            }
        }
        names
    }

    /// MEASURED (command_core README, Move/Copy): Enter at the FROM step means the
    /// selection's bounding-box centre, supplied by the host as a picked point.
    fn enter_default(&self) -> Option<P3> {
        let prompt = self.runner.prompt()?;
        if !(prompt.starts_with("Point to move from") || prompt.starts_with("Point to copy from")) {
            return None;
        }
        self.selection_centre()
    }

    /// The selection's bounding-box centre.
    fn selection_centre(&self) -> Option<P3> {
        self.selection_centre_in(None)
    }

    /// The selection's bounding-box centre, the box taken in the orthonormal frame
    /// `axes` (None: world). MEASURED (help: commands/gumball): "The Gumball origin will
    /// be at the CPlane oriented bounding box center of the object" (World: the World
    /// one). Control points and sub-object parts keep their own centres.
    fn selection_centre_in(&self, axes: Option<[P3; 3]>) -> Option<P3> {
        let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let to_frame = |p: P3| axes.map_or(p, |ax| ax.map(|a| dot(a, p)));
        if !self.sel_points.is_empty() {
            let p = self.selected_point_positions();
            let n = p.len() as f64;
            return (n > 0.0).then(|| [0, 1, 2].map(|i| p.iter().map(|q| q[i]).sum::<f64>() / n));
        }
        if !self.sel_parts.is_empty() {
            return self.parts_centre();
        }
        let mut waiting = false;
        let mut unknown = false;
        let boxes: Vec<(P3, P3)> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .filter_map(|o| {
                // An exact solid in a world-axis frame: the display worker's exact world box
                // (no OCCT here; MEASURED kk: a transform + bounds per solid per view per
                // `sync` froze SelAll ~0.55 s), else its cached exact bounds.
                if let Geometry::Solid(s) = &o.geometry {
                    if let Some(rows) =
                        axes.map_or(Some(IDENTITY_ROWS), |ax| signed_permutation(&ax))
                    {
                        let world = match self.scene.exact.facts(&o.id, s) {
                            Some(f) => f.bounds,
                            // A live session: shown when the display worker has it
                            // ([`App::exact_arrived`]), never measured here.
                            None if self.scene.exact_in_background() => {
                                unknown = true;
                                None
                            }
                            None => crate::exact::tight_bounds(s).ok(),
                        };
                        return world.map(|b| permuted_box(b, rows));
                    }
                }
                let in_frame = match (axes, &o.geometry) {
                    (None, _) => geom::bounds(&o.geometry),
                    // A live session: a turned frame's box of an exact solid is measured
                    // on a worker (frame_boxes); until it arrives the last centre stays.
                    (Some(ax), Geometry::Solid(s)) if self.scene.exact_in_background() => {
                        match self.frame_boxes.borrow_mut().get(o.id, s, &o.geometry, &ax) {
                            Ok(b) => b,
                            Err(()) => {
                                waiting = true;
                                None
                            }
                        }
                    }
                    // Rows are the frame axes: world -> frame coordinates.
                    (Some(ax), _) => frame_boxes::measure_in_frame(&o.geometry, &ax),
                };
                in_frame.or_else(|| {
                    // An exact solid: the box of its OCCT display (no control net here).
                    let d = self.scene.exact.get(&o.id)?;
                    let mut pts = d
                        .faces
                        .iter()
                        .flat_map(|f| f.vertices.iter().map(|&p| to_frame(p)));
                    let first = pts.next()?;
                    Some(pts.fold((first, first), |(lo, hi), p| {
                        (
                            [0, 1, 2].map(|i| lo[i].min(p[i])),
                            [0, 1, 2].map(|i| hi[i].max(p[i])),
                        )
                    }))
                })
            })
            .collect();
        if waiting || unknown {
            // The last Gumball drag's carried centre, while it still describes this
            // selection in this document revision.
            if let (Some((ids, rev, c)), Some(a)) =
                (&self.gum_carry, self.history.authority.as_ref())
            {
                if *rev == a.doc.revision() && *ids == self.scene.selected_ids() {
                    return Some(*c);
                }
            }
        }
        if waiting {
            return axes.and_then(|ax| self.frame_boxes.borrow().last(&ax));
        }
        let (lo, hi) = boxes.into_iter().reduce(|(a, b), (c, d)| {
            (
                [0, 1, 2].map(|i| a[i].min(c[i])),
                [0, 1, 2].map(|i| b[i].max(d[i])),
            )
        })?;
        let c = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
        let Some(ax) = axes else {
            return Some(c);
        };
        let centre = [0, 1, 2].map(|k| ax[0][k] * c[0] + ax[1][k] * c[1] + ax[2][k] * c[2]);
        self.frame_boxes.borrow_mut().remember(&ax, centre);
        Some(centre)
    }

    /// Left click (press and release in place) with Shift (add to selection) / Ctrl
    /// (remove from selection).
    pub fn click_with(&mut self, x: f64, y: f64, shift: bool, ctrl: bool) -> Changed {
        if self.exact_job.is_some() {
            return Changed::default();
        }
        let mut c = self.press_with(x, y, shift, ctrl);
        let r = self.release(x, y);
        c.redraw |= r.redraw;
        c.upload |= r.upload;
        c
    }

    /// The idle-viewport release: a pick (#1031: a press on an object is a pick
    /// however the hand moved; Alt forces the rectangle; within 3 px is a click) or a
    /// window (left to right) / crossing (right to left) rectangle.
    pub fn release(&mut self, x: f64, y: f64) -> Changed {
        if let Some(job) = self.exact_job.as_mut() {
            if std::mem::take(&mut job.swallowed_press) {
                return Changed::default();
            }
        }
        if let Some(c) = self.gizmo_release(x, y) {
            return c;
        }
        if let Some(c) = self.sel_rect_drag_release(x, y) {
            return c;
        }
        // A VariableFilletSrf / ChamferSrf / OffsetSrf handle dragged (B38.36).
        if let Some(c) = self.var_handles_release(x, y) {
            self.sync();
            return c;
        }
        if self.hud.cmd.pointer_dragging() {
            self.hud.command_pointer(x, y, self.height, true);
            self.hud.cmd.pointer_release();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if let Some(c) = self.dialog_input(narwhal_host_chrome::DialogInput::Up { x, y }) {
            return c;
        }
        if self.dock_resize.take().is_some() {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if self.zoomdyn.is_some_and(|z| z.dragging()) {
            return self.zoom_dynamic_release().unwrap_or_default();
        }
        if self.float_resize.take().is_some() {
            // The new size is kept in the preferences file (right_dock_float).
            self.save_prefs_quietly();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if self.float_drag.take().is_some() {
            // Keep the panel where it was dropped (its title bar inside the window).
            if let (Some(r), Some(f)) = (
                narwhal_host_chrome::Chrome::float_rect(
                    self.width,
                    self.height,
                    &self.hud.chrome_state,
                ),
                self.hud.chrome_state.dock_float.as_mut(),
            ) {
                f[0] = r[0];
                f[1] = self.height as f64 - r[3];
            }
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if let Some(c) = self.library_release(x, y) {
            return c;
        }
        self.hud.sel_rect = None;
        if let Some(d) = self.divider.take() {
            // The release point is where the line ends (RT-04).
            self.drag_divider(d, x, y);
            self.scene.layout_views();
            self.sync();
            self.scene.refresh_wires();
            return Changed {
                redraw: true,
                upload: true,
                ..Default::default()
            };
        }
        if self.gum.is_some() {
            return self.gumball_release(x, y);
        }
        if self.grip_drag.is_some() {
            return self.grip_release(x, y);
        }
        if self.clip_depth_drag.is_some() {
            return self.clip_depth_release(x, y);
        }
        if let Some(c) = self.hbar_release(x, y) {
            return c;
        }
        if let Some(c) = self.sel_brush_release(x, y) {
            return c;
        }
        if let Some(c) = self.end_bulge_release(x, y) {
            return c;
        }
        let Some((at, mods)) = self.press.take() else {
            return Changed::default();
        };
        if !self.shown_points().is_empty() || self.one_object_grip_gate() {
            if let Some(c) = self.release_on_points(at, [x, y], mods) {
                return c;
            }
        }
        let Some(k) = self.scene.view_at(at[0], at[1]) else {
            return Changed::default();
        };
        let cam = &self.scene.views[k].camera;
        let view = crate::mouse::view(cam);
        // A pick or a rectangle first (host_select's rule), so that a rectangle's many
        // objects are not searched for what is under the press.
        let on_object = !mods.alt && self.press_on_object(at);
        let pick = narwhal_host_select::press_is_pick(at, [x, y], on_object, mods.alt);
        let end = [x, y];
        let gesture = if pick {
            Gesture::Click(cam, at, mods.shift && mods.ctrl)
        } else if mods.shift && mods.ctrl {
            // A Ctrl+Shift rectangle picks sub-objects (#1652), so they must be in it.
            Gesture::Whole
        } else {
            let mode = narwhal_ui_core::selection_gesture::drag_mode(at[0], x);
            Gesture::Rectangle(cam, at, end, mode)
        };
        let scene = self.select_scene_in(k, gesture);
        let mut sel = narwhal_host_select::Selector::default();
        sel.selection.objects = self.scene.selected.iter().map(|&k| k as u128).collect();
        sel.selection.parts = self.parts_by_index();
        // MEASURED ui.py (selection gesture "end"): a window / crossing drag reports
        // "<Mode> selection: N object(s)" with the selection it leaves.
        let rect = (!pick).then(|| narwhal_ui_core::selection_gesture::drag_mode(at[0], x));
        let result = if pick {
            sel.click(&scene, &view, at, mods)
        } else {
            let s = sel.rectangle(&scene, &view, at, end, mods);
            narwhal_host_select::ClickResult::Selected(s)
        };
        match result {
            narwhal_host_select::ClickResult::Selected(s) => {
                self.set_selected(&s.objects);
                self.sel_parts = self.parts_by_id(s.parts);
                // A second pick click within 0.5 s and 4 px on one annotation edits it.
                if pick && !self.prompt_owned() {
                    let t = layers_edit::now();
                    let (t0, p0) = std::mem::replace(&mut self.last_pick, (t, at));
                    let near = (p0[0] - at[0]).hypot(p0[1] - at[1]) <= 4.0;
                    if near && t - t0 <= 0.5 {
                        self.last_pick = (0.0, [f64::NAN; 2]);
                        if let Some(c) = self.edit_text_on_double_click() {
                            return c;
                        }
                    }
                }
                if let Some(mode) = rect {
                    let n = s.objects.len();
                    let name = match mode {
                        narwhal_host_select::DragMode::Crossing => "Crossing",
                        _ => "Window",
                    };
                    let plural = if n == 1 { "" } else { "s" };
                    self.hud
                        .cmd
                        .message(format!("{name} selection: {n} object{plural}"));
                }
            }
            narwhal_host_select::ClickResult::Menu { candidates, anchor } => {
                let rows: Vec<String> = candidates.iter().map(|c| c.label.clone()).collect();
                let s = self.hud.chrome_state.scale;
                let at = crate::ui::popup_fit(anchor, &rows, self.width, self.height, s);
                self.hud.choose_popup = Some((at, rows));
                self.hud.choose_menu = None;
                self.choosing = Some((candidates, mods));
            }
            narwhal_host_select::ClickResult::Unchanged => {}
        }
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// Whether a press lands on a pickable object (host_select's click candidates).
    fn press_on_object(&self, at: [f64; 2]) -> bool {
        self.scene.view_at(at[0], at[1]).is_some_and(|k| {
            let cam = &self.scene.views[k].camera;
            !self
                .select_scene_in(k, Gesture::Click(cam, at, false))
                .candidates(&crate::mouse::view(cam), at, false)
                .is_empty()
        })
    }

    /// The group of each displayed object.
    fn object_groups(&self) -> Vec<Option<u64>> {
        self.scene
            .doc
            .objects
            .iter()
            .map(|o| {
                let a = self.history.authority.as_ref()?;
                let g = a.last_group(narwhal_host_document::Id(o.id))?;
                let half = |r: std::ops::Range<usize>| {
                    u64::from_le_bytes(g.0[r].try_into().expect("8 bytes"))
                };
                Some(half(0..8) ^ half(8..16).rotate_left(1))
            })
            .collect()
    }

    /// What host_select picks from in the active view, for one gesture.
    fn select_scene(&self, gesture: crate::mouse::Gesture) -> narwhal_host_select::Scene {
        self.select_scene_in(self.scene.active, gesture)
    }

    /// [`App::select_scene`] for view `k`.
    fn select_scene_in(
        &self,
        k: usize,
        gesture: crate::mouse::Gesture,
    ) -> narwhal_host_select::Scene {
        let groups = self.object_groups();
        let wireframe = self.mode == Mode::Wireframe;
        let mut sc = crate::mouse::scene_for(&self.scene, wireframe, &groups, gesture);
        let click = match gesture {
            crate::mouse::Gesture::Click(cam, at, true) => Some((cam, at)),
            _ => None,
        };
        self.add_mesh_edge_parts(&mut sc, click);
        let on = self.part_kinds;
        for o in &mut sc.objects {
            o.parts.retain(|p| on[p.kind as usize]);
            o.locked |= !self.pick_admits(o.id as usize);
        }
        // Objects with a mode of their own hide what is behind them by that mode.
        let modes = self.scene.own_modes();
        let own = self.scene.views.get(k).map_or(&[][..], |v| modes.of(v.id));
        if own.iter().any(Option::is_some) {
            sc.wireframe = false;
            for (o, own) in sc.objects.iter_mut().zip(own) {
                o.display.see_through = own.unwrap_or(self.mode) == Mode::Wireframe;
            }
        }
        sc
    }

    /// NEW: `SubObjectFilter Faces|Edges|Vertices|All` limits Ctrl+Shift sub-object
    /// picks to one kind (or all). The Blender app has no such filter.
    fn subobject_filter_command(&mut self, line: &str) -> Option<Result<String, String>> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        if !word.eq_ignore_ascii_case("subobjectfilter") {
            return None;
        }
        let arg = words.next().unwrap_or("").to_ascii_lowercase();
        let (kinds, what) = match arg.as_str() {
            "faces" | "face" => ([false, false, true], "faces only"),
            "edges" | "edge" => ([false, true, false], "edges only"),
            "vertices" | "vertex" => ([true, false, false], "vertices only"),
            "all" => ([true; 3], "all sub-objects"),
            _ => {
                return Some(Err(
                    "SubObjectFilter: type Faces, Edges, Vertices or All".into()
                ))
            }
        };
        self.part_kinds = kinds;
        Some(Ok(format!("Sub-object filter: {what}")))
    }

    fn set_selected(&mut self, objects: &[u128]) {
        let mut v: Vec<u32> = objects.iter().map(|&k| k as u32).collect();
        v.sort_unstable();
        v.dedup();
        self.scene.selected = v;
    }

    /// Left press with Shift / Ctrl (Alt comes from [`App::alt`]).
    /// MEASURED (edge hunt mouse clicks_multi): today's toolbar buttons and status
    /// panes act on the first press of a double-click only -- Blender sends the second
    /// as a DOUBLE_CLICK -- so a double-click on Ortho toggles it once, and one on a
    /// command button does not cancel the command it started (today's console shows
    /// only its help line again, no "cancelled": edge hunt clicks_multi 10). Returns
    /// what was double-pressed ("tool:<i>" / "status:<pane>").
    fn double_press_ignored(&mut self, x: f64, y: f64) -> Option<String> {
        let ly = self.height as f64 - y;
        let what = match self.hud.chrome.as_ref().and_then(|c| c.frame().hit(x, ly)) {
            Some(
                narwhal_host_chrome::Target::Tool(i) | narwhal_host_chrome::Target::ToolFlyout(i),
            ) => Some(format!("tool:{i}")),
            Some(_) => None,
            None => self
                .hud
                .status_pane_at(x, y, self.width, self.height)
                .map(|p| format!("status:{p}")),
        };
        let Some(what) = what else {
            self.chrome_click = (0.0, String::new());
            return None;
        };
        let t = layers_edit::now();
        let (t0, last) = std::mem::replace(&mut self.chrome_click, (t, what.clone()));
        if last == what && t - t0 <= 0.5 {
            // A third press starts a new click.
            self.chrome_click = (0.0, String::new());
            return Some(what);
        }
        None
    }

    pub fn press_with(&mut self, x: f64, y: f64, shift: bool, ctrl: bool) -> Changed {
        self.settle_views();
        // A press in a viewport ends a running Turntable or Shade (and does nothing else).
        if let Some(c) = self.view_session_press(x, y) {
            return c;
        }
        // An exact effect computing on its worker: no pick or panel press meanwhile.
        if let Some(job) = self.exact_job.as_mut() {
            job.swallowed_press = true;
            return Changed::default();
        }
        // One press is one QA console event (a Box height pick is re-echoed as the
        // box's top corner once the command resolves it: log only that).
        self.hud.cmd.qa_hold();
        let c = self.press_event(x, y, shift, ctrl);
        self.hud.cmd.qa_release();
        c
    }

    fn press_event(&mut self, x: f64, y: f64, shift: bool, ctrl: bool) -> Changed {
        // Every press counts toward the double-click timing (a popup row picked in
        // between is a different click).
        let double = self.double_press_ignored(x, y);
        self.cursor = Some((x, y));
        self.press = None;
        if let Some(c) = self.dialog_input(narwhal_host_chrome::DialogInput::Down { x, y }) {
            return c;
        }
        // A press anywhere takes the keyboard from the report text (its own box gives
        // it back through the chrome).
        self.hud.chrome_state.report.focused = false;
        self.hud.chrome_state.ai.focus = None;
        self.hud.chrome_state.library.search_focused = false;
        self.hud.chrome_state.layer_search_focused = false;
        // A press off the category box and its list closes the dropdown.
        if self.hud.chrome_state.dropdown_open {
            use narwhal_host_chrome::Target as T;
            let ly = self.height as f64 - y;
            let keep = self.hud.chrome.as_ref().is_some_and(|c| {
                matches!(
                    c.frame().hit(x, ly),
                    Some(
                        T::LibraryCategory
                            | T::ReportCategory
                            | T::DropdownItem(_)
                            | T::LibraryAdd
                            | T::LibraryManage
                            | T::LibraryFormCategory
                            | T::LibraryAsset(_)
                    )
                )
            });
            if !keep {
                self.hud.chrome_state.dropdown_open = false;
                self.hud.chrome_state.library.menu = None;
            }
        }
        // A press anywhere but a layer name accepts an in-place layer rename (a name
        // press does it itself, ui_core `press_step`).
        if self.hud.chrome_state.layer_edit.is_some() {
            let ly = self.height as f64 - y;
            let on_name = self.hud.chrome.as_ref().is_some_and(|c| {
                matches!(
                    c.frame().hit(x, ly),
                    Some(narwhal_host_chrome::Target::LayerCell { column: 0, .. })
                )
            });
            if !on_name {
                self.layer_rename_commit(false);
            }
        }
        // The floating panel is above the viewports (and their dividers).
        if let Some(r) =
            narwhal_host_chrome::Chrome::float_rect(self.width, self.height, &self.hud.chrome_state)
        {
            let ly = self.height as f64 - y;
            if r[0] <= x && x < r[2] && r[1] <= ly && ly < r[3] {
                let left = narwhal_host_chrome::PointerButton::Left;
                let input = ChromeInput::PointerDown { x, y, button: left };
                return self.chrome_input(input).unwrap_or(Changed {
                    redraw: true,
                    ..Default::default()
                });
            }
        }
        // An open popup takes the press before the dividers: a menu row drawn over a
        // divider must pick that row, not start a resize (V01 precedence).
        let popup_open = self.hud.choose_popup.is_some()
            || self.hud.prop_popup.is_some()
            || self.hud.osnap_popup.is_some()
            || self
                .hud
                .chrome
                .as_ref()
                .is_some_and(|c| c.open_menu().is_some());
        // The docked panel's edge is above the viewports' dividers it borders.
        if !popup_open && self.over_dock_edge(x, y) {
            let left = narwhal_host_chrome::PointerButton::Left;
            let input = ChromeInput::PointerDown { x, y, button: left };
            return self.chrome_input(input).unwrap_or(Changed {
                redraw: true,
                ..Default::default()
            });
        }
        if let Some(d) = self.divider_at(x, y).filter(|_| !popup_open) {
            self.divider = Some(d);
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        // The viewport tab strip consumes its press: a tab (or "+") never activates
        // the pane under the strip first.
        // A row of an open choice popup takes the press; it never activates the pane
        // drawn under the menu (MEASURED today: picking a Gumball menu entry keeps the
        // active pane, so the widget's frame does not jump).
        let on_popup_row = self
            .hud
            .choose_layout()
            .is_some_and(|(f, _, _)| x >= f[0] && x < f[0] + f[2] && y >= f[1] && y < f[1] + f[3]);
        if !on_popup_row && (popup_open || self.hud.view_tab_at(x, y).is_none()) {
            self.activate_at(x, y);
        }
        if self.scene.view_at(x, y).is_some() {
            if let Some(c) = self.zoom_dynamic_press(x, y) {
                return c;
            }
            if let Some(c) = self.vpc_press(x, y) {
                return c;
            }
        }
        // An open menu (View > Theme at 130 % drops over the command box) is on top
        // of the command line: its rows take the press (bug report: Dark did nothing).
        if !popup_open
            && self.hud.review.is_none()
            && self.hud.command_pointer(x, y, self.height, false)
        {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        // An open popup is on top of everything, the chrome included.
        if let Some(at) = self.hud.choose_popup.as_ref().map(|p| p.0) {
            let hit = self.hud.click(x, y, self.width, self.height);
            if let Some(actions) = self.popup_actions.take() {
                return match hit {
                    Click::Choose(row) => self.popup_pick(actions, row),
                    _ => Changed {
                        redraw: true,
                        ..Default::default()
                    },
                };
            }
            if std::mem::take(&mut self.tab_add_menu) {
                return match hit {
                    Click::Choose(row) => self.tab_add_pick(row),
                    _ => Changed {
                        redraw: true,
                        ..Default::default()
                    },
                };
            }
            if let Some(view) = self.view_menu.take() {
                return match hit {
                    Click::Choose(row) => self.view_menu_pick(view, row, at),
                    _ => Changed {
                        redraw: true,
                        ..Default::default()
                    },
                };
            }
            if let (Click::Choose(k), Some((cands, mods))) = (hit, self.choosing.take()) {
                let scene = self.select_scene(Gesture::Whole);
                let mut sel = narwhal_host_select::Selector::default();
                sel.selection.objects = self.scene.selected.iter().map(|&k| k as u128).collect();
                sel.selection.parts = self.parts_by_index();
                if let narwhal_host_select::ClickResult::Selected(s) =
                    sel.choose(&scene, &cands[k], mods)
                {
                    self.set_selected(&s.objects);
                    self.sel_parts = self.parts_by_id(s.parts);
                }
            }
            self.choosing = None;
            self.sync();
            return Changed {
                redraw: true,
                upload: true,
                ..Default::default()
            };
        }
        if self.hud.prop_popup.is_some() {
            return match self.hud.click(x, y, self.width, self.height) {
                Click::Prop(k) => self.pick_property(k),
                _ => {
                    self.prop_choices.clear();
                    Changed {
                        redraw: true,
                        ..Default::default()
                    }
                }
            };
        }
        if self.hud.osnap_popup.is_some() {
            if let Click::Osnap(k) = self.hud.click(x, y, self.width, self.height) {
                self.toggle_osnap_row(k);
            }
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        if let Some(what) = double {
            // A command button: its running command says its help line again.
            let name = self.runner.active_name().map(str::to_string);
            if let (true, Some(name)) = (what.starts_with("tool:"), name) {
                let pre = format!("{name}: ");
                let help = self
                    .hud
                    .cmd
                    .transcript()
                    .iter()
                    .rev()
                    .find(|l| l.starts_with(&pre))
                    .cloned();
                if let Some(help) = help {
                    self.hud.cmd.message(help);
                    self.sync();
                    return Changed {
                        redraw: true,
                        ..Default::default()
                    };
                }
            }
            return Changed::default();
        }
        let input = ChromeInput::PointerDown {
            x,
            y,
            button: PointerButton::Left,
        };
        if let Some(c) = self.chrome_input(input) {
            return c;
        }
        if let Some(c) = self.tab_press(x, y) {
            return c;
        }
        if let Some(c) = self.pane_control_press(x, y) {
            return c;
        }
        if let Some(c) = self.title_press(x, y) {
            return c;
        }
        if self
            .hud
            .status_pane_at(x, y, self.width, self.height)
            .as_deref()
            == Some("osnap")
        {
            // The HUD "osnap" flag is the pane's lit state: Osnap ENABLED (see
            // `("osnap", !p.osnap_disabled)`). MEASURED today (pair osnap_toggles): the
            // click that turns it off logs "Osnap is off".
            self.hud.toggle("osnap");
            self.osnap.disabled = !self.hud.flag("osnap");
            let on = if self.osnap.disabled { "off" } else { "on" };
            self.hud.cmd.message(format!("Osnap is {on}"));
            self.sync();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let click = self.hud.click(x, y, self.width, self.height);
        if matches!(click, Click::Viewport) {
            if let Some(c) = self.gizmo_press(x, y) {
                return c;
            }
            // Today's app shows the recovery offer as a notice, never a held prompt: a
            // pick in the viewport moves on from it.
            if matches!(self.doc_prompt, Some(docstate::DocPrompt::Recover(_))) {
                let _ = self.doc_prompt_cancel();
            }
        }
        let mut changed = match click {
            Click::Band => Changed {
                redraw: true,
                ..Default::default()
            },
            Click::Option(tok) => {
                self.hud.pressed_option = None;
                self.prompt_option_clicked(&tok)
            }
            Click::Review(allow) => return self.decide_review(allow),
            Click::Choose(_) | Click::Prop(_) => Changed::default(),
            Click::StatusMenu(name) => return self.status_menu(&name, [x, y]),
            Click::Osnap(k) => {
                self.toggle_osnap_row(k);
                return Changed {
                    redraw: true,
                    ..Default::default()
                };
            }
            Click::Completion(name) => {
                self.hud.cmd.clear();
                self.hud.cmd.message(format!("> {name}"));
                self.run_name(&name)
            }
            Click::Viewport if self.picking_surface() => self.surface_step_click(x, y),
            Click::Viewport
                if matches!(
                    self.runner.step_kind(),
                    Some(StepKind::Objects | StepKind::ObjectsMulti)
                ) =>
            {
                // Command-driven picking: a curve step takes a surface/solid EDGE as
                // its exact curve first (cached under a synthetic name; no document
                // object, no Undo), only falling back to whole-object picking.
                if self.curve_pick_wanted() {
                    if let Some((synthetic, shown, curve)) = self.edge_curve_at(x, y) {
                        if let Some(c) = self.consumed_pick_refused(&synthetic, &shown) {
                            return c;
                        }
                        if let Some(choice) = self.runner.sweep_chain() {
                            return self.pick_edge_chain(synthetic, curve, choice);
                        }
                        self.picked_edge_curves.insert(synthetic.clone(), curve);
                        if self.runner.step_kind() == Some(StepKind::ObjectsMulti) {
                            if let Some(at) =
                                self.runner.selection.iter().position(|n| n == &synthetic)
                            {
                                self.runner.selection.remove(at);
                            } else {
                                self.runner.selection.push(synthetic);
                            }
                            self.hud.cmd.message(format!("> {shown}"));
                            self.sync();
                            return Changed {
                                redraw: true,
                                upload: true,
                                ..Default::default()
                            };
                        }
                        self.hud.cmd.message(format!("> {shown}"));
                        let step = self.runner.feed(Input::Text(&synthetic));
                        let mut c = self.log(step);
                        c.upload = true;
                        return c;
                    }
                }
                if let Some(k) = self.pick_object(x, y) {
                    let name = self.scene.doc.objects[k as usize].id_string();
                    let shown = self.object_display_name(k as usize);
                    if let Some(c) = self.consumed_pick_refused(&name, &shown) {
                        return c;
                    }
                }
                match self.pick_object(x, y) {
                    // Today's app (ui._answer_objects_step_with_click): a set step keeps
                    // the click as SELECTION -- a click toggles the object, nothing is
                    // printed, and Enter takes the selection.
                    Some(k) if self.runner.step_kind() == Some(StepKind::ObjectsMulti) => {
                        if let Some(at) = self.scene.selected.iter().position(|&s| s == k) {
                            self.scene.selected.remove(at);
                            self.set_picks.retain(|&p| p != k);
                        } else {
                            self.scene.selected.push(k);
                            self.set_picks.push(k);
                            self.set_pick_xy.retain(|p| p.0 != k);
                            self.set_pick_xy.push((k, [x, y]));
                            self.scene.selected.sort_unstable();
                        }
                        // Keep synthetic picked-edge names alongside whole objects.
                        let kept_edges: Vec<String> = self
                            .runner
                            .selection
                            .iter()
                            .filter(|n| self.picked_edge_curves.contains_key(n.as_str()))
                            .cloned()
                            .collect();
                        let mut names = self.selection_names();
                        for n in kept_edges {
                            if !names.contains(&n) {
                                names.push(n);
                            }
                        }
                        self.runner.selection = names;
                        self.sync();
                        Changed {
                            redraw: true,
                            upload: true,
                            ..Default::default()
                        }
                    }
                    // A single-object step takes the pick at once, echoed by its name.
                    Some(k) => {
                        if !self.scene.selected.contains(&k) {
                            self.scene.selected.push(k);
                            self.scene.selected.sort_unstable();
                        }
                        let name = self.scene.doc.objects[k as usize].id_string();
                        let shown = self.object_display_name(k as usize);
                        self.hud.cmd.message(format!("> {shown}"));
                        if self.runner.active_name() == Some("ExtrudeSrfAlongCrv") {
                            self.path_pick = Some((name.clone(), (x, y)));
                        }
                        let step = self.runner.feed(Input::Text(&name));
                        let mut c = self.log(step);
                        c.upload = true;
                        c
                    }
                    None => Changed::default(),
                }
            }
            Click::Viewport if self.picking_shell_faces() => match self.face_at(x, y) {
                Some((name, face)) => {
                    let pick = format!(
                        "{}{name} {face}",
                        narwhal_command_core::surface_cmds::FACE_PICK
                    );
                    let step = self.runner.feed(Input::Text(&pick));
                    self.log(step)
                }
                None => {
                    self.hud
                        .cmd
                        .message("Shell: there is no face of the solid under the cursor");
                    Changed::default()
                }
            },
            Click::Viewport if self.picking_move_part().is_some() => self.move_part_click(x, y),
            Click::Viewport if self.picking_cut_part() => self.cut_part_click(x, y),
            Click::Viewport if self.fillet_two_live() => self.fillet_two_click(x, y),
            Click::Viewport if self.picking_bevel_face() => self.bevel_face_click(x, y),
            Click::Viewport if self.picking_edges() => match self.edge_at(x, y) {
                Some((name, edge)) => {
                    // command_core's bevel edge pick: [edge id, BEVEL_OP_ADD, 0] with the
                    // owner as the selection.
                    self.runner.selection = vec![name];
                    let op = narwhal_command_core::engine::BEVEL_OP_ADD as f64;
                    let step = self.runner.feed(Input::Point([edge as f64, op, 0.0]));
                    self.log(step)
                }
                None => Changed::default(),
            },
            Click::Viewport if self.runner.active_name().is_some() => {
                if self.ref_taking_input() {
                    let c = self.ref_click(x, y);
                    self.sync();
                    return c;
                }
                if let Some(at) = self.surface_point_click(x, y) {
                    let step = match at {
                        Some(p) => {
                            self.one_shot_spent();
                            self.hud.cmd.message(format!("> {}", world_pick_text(p)));
                            self.feed_runner(Input::Point(p))
                        }
                        None => Step {
                            messages: vec!["Click on the surface, or type a point".into()],
                            effect: None,
                        },
                    };
                    return self.log(step);
                }
                match self.snapped(x, y) {
                    Some(s) => {
                        self.one_shot_spent();
                        self.ref_snap = None;
                        self.hud
                            .cmd
                            .message(format!("> {}", world_pick_text(s.point)));
                        let echo = self.hud.cmd.transcript().len() - 1;
                        self.box_top = None;
                        let step = self.runner.feed(Input::Point(s.point));
                        let c = self.log(step);
                        if let Some(top) = self.box_top.take() {
                            let text = format!("> {}", world_pick_text(top));
                            self.hud.cmd.replace_line(echo, &text);
                        }
                        c
                    }
                    None => Changed::default(),
                }
            }
            Click::Viewport if self.pick_for.is_some() => self.pick_for_click(x, y),
            Click::Viewport if self.extrude_mesh_wants_point() => {
                self.extrude_mesh_distance_click(x, y)
            }
            Click::Viewport if self.crv_tool.is_some() => {
                let c = self.curve_tool_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.tangent.is_some() => self.tangent_click(x, y),
            Click::Viewport if self.line_mode.is_some() => self.line_mode_click(x, y),
            Click::Viewport if self.crv3.is_some() => {
                let c = self.curve3_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.cplaning.is_some() => self.cplane_click(x, y),
            Click::Viewport if self.cagec.is_some() => {
                let c = self.cagec_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.layc.is_some() => {
                let c = self.layc_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.tracing.is_some() => {
                let c = self.trace_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.exc.is_some() => {
                let c = self.exc_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.nzc.is_some() => {
                let c = self.nzc_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.objc.is_some() => {
                let c = self.objc_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.shapec.is_some() => {
                let c = self.shapec_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.tooling.is_some() => {
                let c = self.tool_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.hatch_picking_regions() => {
                let c = self.hatch_region_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.blockc.pending.is_some() => {
                let c = self.block_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.annotating.is_some() => {
                let c = self.annotation_click(x, y);
                self.sync();
                c
            }
            Click::Viewport if self.picturing.is_some() => {
                let c = match self.snapped(x, y).map(|s| s.point) {
                    Some(p) => self.picture_point(p),
                    None => Changed::default(),
                };
                self.sync();
                c
            }
            Click::Viewport if self.inserting.is_some() => {
                let p = self.snapped(x, y).map(|s| s.point);
                let c = match p {
                    Some(p) => self.insert_point(p),
                    None => Changed::default(),
                };
                self.sync();
                c
            }
            Click::Viewport if self.sel_rect_cmd.is_some() => {
                let cam = self.scene.views[self.scene.active].camera;
                let first = self.sel_rect_cmd.is_some_and(|(_, f)| f.is_none());
                match snap::plane_point(&cam, x, y) {
                    Some(p) => {
                        let c = self.sel_rect_point(p);
                        self.sel_rect_anchor =
                            (first && self.sel_rect_cmd.is_some()).then_some([x, y]);
                        if !first {
                            self.hud.sel_rect = None;
                        }
                        c
                    }
                    None => Changed::default(),
                }
            }
            Click::Viewport if self.gum_follow.is_some() => self.gumball_follow_commit(),
            // The depth point is a smaller target than the Gumball's handles it may sit on.
            Click::Viewport if self.clip_depth_press(x, y) => Changed {
                redraw: true,
                ..Default::default()
            },
            Click::Viewport if self.gumball_press(x, y, shift, ctrl) => Changed {
                redraw: true,
                ..Default::default()
            },
            Click::Viewport if self.grip_press(x, y, shift, ctrl) => Changed {
                redraw: true,
                ..Default::default()
            },

            Click::Viewport => {
                self.press = Some((
                    [x, y],
                    narwhal_host_select::Mods {
                        shift,
                        ctrl,
                        alt: self.alt,
                    },
                ));
                Changed::default()
            }
        };
        if changed.geometry {
            self.scene.rebuild();
            changed.upload = true;
        }
        self.sync();
        changed.redraw = true;
        changed
    }

    /// Scripted input: `text` typed (`\n` is Enter, `\t` Tab, `\x1b` Esc).
    pub fn type_text(&mut self, text: &str) -> Changed {
        let mut all = Changed::default();
        for ch in text.chars() {
            let (key, t) = match ch {
                '\n' => (Key::Ret, String::new()),
                '\t' => (Key::Tab, String::new()),
                '\u{1b}' => (Key::Esc, String::new()),
                ' ' => (Key::Space, " ".into()),
                c => (Key::Other, c.to_string()),
            };
            let c = self.key(key, 0, &t);
            all.redraw |= c.redraw;
            all.geometry |= c.geometry;
            all.upload |= c.upload;
        }
        all
    }

    /// A clicked prompt-bar option: the protocol runner's step takes it; a host
    /// session (which owns the prompt when the runner is idle) takes it as typed.
    pub(super) fn prompt_option_clicked(&mut self, tok: &str) -> Changed {
        if self.runner.active_name().is_none() {
            return self.session_option_clicked(tok);
        }
        if let Some(c) = self.fillet_two_typed(tok) {
            self.sync();
            return c;
        }
        let step = self.runner.feed(Input::Text(tok));
        self.log(step)
    }

    /// Idle prompt text, for tests.
    pub fn prompt(&self) -> String {
        self.runner
            .prompt()
            .map(str::to_string)
            .or_else(|| self.session_prompt())
            .unwrap_or_else(|| self.hud.shown_prompt())
    }
}

/// Control points (PointsOn / PointsOff) of curves: drawn, picked (click, window),
/// and moved EXACTLY (each control point's Euclidean position under the matrix, its
/// weight kept) by the Gumball, Move, Rotate and Scale, as one Undo record.
/// Surface objects (one untrimmed face) too; polysurface and solid control points are not
/// implemented in the native host yet.
impl App {
    /// The Euclidean control points of the object `id` (curves only).
    /// A trimmed single surface (one exact face, master held): its NURBS surface's
    /// control points (u-major, index `i * count_v + j`) and counts, from the
    /// document's exact form. None for anything else.
    fn trimmed_surface(&self, id: &[u8; 16]) -> Option<(Vec<P3>, [usize; 2])> {
        let d = &self.history.authority.as_ref()?.doc;
        let o = d.object(narwhal_host_document::Id(*id))?;
        let faces: u64 = o
            .master
            .as_ref()?
            .summary
            .get("face_types")?
            .as_object()?
            .values()
            .filter_map(serde_json::Value::as_u64)
            .sum();
        if faces != 1 {
            return None;
        }
        let narwhal_host_document::display::DisplayGeometry::Brep { faces, .. } =
            d.display(narwhal_host_document::Id(*id)).ok()?
        else {
            return None;
        };
        let s = &faces.first()?.surface;
        let p = s
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        Some((p, s.count))
    }

    fn control_points(&self, id: &[u8; 16]) -> Vec<P3> {
        let mut p = self.document_control_points(id);
        if let Some(m) = self.live_points_transform() {
            self.move_by_shares(id, &mut p, &m);
        } else if self.sel_points.is_empty() {
            if let Some(m) = self.gumball_live_transform(id) {
                for q in p.iter_mut() {
                    *q = geom::apply(&m, *q);
                }
            }
        }
        p
    }

    /// The running Gumball drag's transform when it is moving the object `id` itself
    /// (display only, the same matrix the shaded preview uses); None otherwise. The
    /// release still commits the exact geometry through `Effect::Transform`.
    fn gumball_live_transform(&self, id: &[u8; 16]) -> Option<[f64; 16]> {
        let g = self.gum.as_ref()?;
        if !g.moved || g.extrude.is_some() || g.copy || self.gum_menu.relocating {
            return None;
        }
        self.scene
            .selected
            .iter()
            .any(|&k| {
                self.scene
                    .doc
                    .objects
                    .get(k as usize)
                    .is_some_and(|o| &o.id == id)
            })
            .then_some(g.total)
    }

    fn document_control_points(&self, id: &[u8; 16]) -> Vec<P3> {
        if let Some((p, _)) = self.trimmed_surface(id) {
            return p;
        }
        // SolidPtOn: a solid's vertices.
        if let Some(g) = self.solid_grips(id) {
            return g.points;
        }
        // EditPtOn: a curve's edit points, one for each control point.
        if let Some(p) = self.edit_grips(id) {
            return p;
        }
        match self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| &o.id == id)
            .map(|o| &o.geometry)
        {
            Some(Geometry::Curve(c)) => c
                .cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect(),
            // A surface object: its CVs u-major (index i * count_v + j).
            Some(Geometry::Brep { faces, edges })
                if crate::authority::surface_object(faces, edges) =>
            {
                faces[0]
                    .surface
                    .cvs
                    .chunks_exact(4)
                    .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                    .collect()
            }
            // A mesh: its vertices, in the stored order.
            Some(Geometry::Mesh { vertices, .. }) => vertices.clone(),
            _ => Vec::new(),
        }
    }

    /// The control polygon as the numbers of its `n` control points: a curve's one
    /// polyline; a surface's rows and columns; a mesh's vertices have none (its edges are
    /// drawn already).
    fn polygon_rows(&self, id: &[u8; 16], n: usize) -> Vec<Vec<usize>> {
        // SolidPtOn: the solid's edges between its vertex grips.
        if let Some(g) = self.solid_grips(id) {
            return g.edges.iter().map(|e| e.to_vec()).collect();
        }
        // Edit points lie on the curve, which is drawn already.
        if self.shown_mesh(id) || self.shows_edit_points(id) {
            return Vec::new();
        }
        let count = self.trimmed_surface(id).map(|(_, c)| c).or_else(|| {
            self.scene
                .doc
                .objects
                .iter()
                .find(|o| &o.id == id)
                .and_then(|o| match &o.geometry {
                    Geometry::Brep { faces, .. } if n > 0 => Some(faces[0].surface.count),
                    _ => None,
                })
        });
        match count {
            None => vec![(0..n).collect()],
            Some([nu, nv]) => {
                let mut out: Vec<Vec<usize>> =
                    (0..nu).map(|i| (i * nv..(i + 1) * nv).collect()).collect();
                out.extend((0..nv).map(|j| (0..nu).map(|i| i * nv + j).collect()));
                out
            }
        }
    }

    #[cfg(test)]
    fn control_polygon(&self, id: &[u8; 16]) -> Vec<Vec<P3>> {
        let p = self.control_points(id);
        let rows = self.polygon_rows(id, p.len());
        let points = |r: Vec<usize>| r.into_iter().map(|k| p[k]).collect();
        rows.into_iter().map(points).collect()
    }

    /// The control-polygon spans of `id` that lie on its curve, as grip-index pairs
    /// (`[a, b, ...]`, the indices `control_points` numbers), or None when none do.
    /// MEASURED ui.py `_flat_polygon_spans`: every span of a degree-1 curve; for a
    /// polycurve, the spans inside its degree-1 (line, polyline) segments. A polycurve's
    /// grips here are its NURBS form's control points, so a span belongs to a segment
    /// when both its points' Greville parameters lie in the segment's interval (a joint
    /// point sits exactly on the boundary: the form has full-multiplicity knots there).
    fn flat_polygon_spans(&self, id: &[u8; 16]) -> Option<Vec<u32>> {
        let Some(Geometry::Curve(c)) = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| &o.id == id)
            .map(|o| &o.geometry)
        else {
            return None;
        };
        let n = c.cvs.len() / 4;
        if c.order == 2 {
            return Some(
                (0..n.saturating_sub(1) as u32)
                    .flat_map(|i| [i, i + 1])
                    .collect(),
            );
        }
        let auth = self.history.authority.as_ref()?;
        let hid = narwhal_host_document::Id(*id);
        if auth.doc.object(hid)?.geometry.class != "ON_PolyCurve" {
            return None;
        }
        let archive = auth.doc.geometry_archive(hid).ok()?;
        let leaves = narwhal_host_document::display::polycurve_leaves(&archive).ok()?;
        let deg = c.order - 1;
        // openNURBS knots (order + count - 2): Greville i is the mean of knots i..i+deg.
        let greville: Vec<f64> = (0..n)
            .map(|i| {
                c.knots
                    .get(i..i + deg)
                    .map_or(f64::NAN, |k| k.iter().sum::<f64>() / deg as f64)
            })
            .collect();
        let tol = 1e-9 * (1.0 + c.knots.iter().fold(0.0f64, |m, k| m.max(k.abs())));
        let inside = |t: f64, d: [f64; 2]| t >= d[0] - tol && t <= d[1] + tol;
        let out: Vec<u32> = (0..n.saturating_sub(1))
            .filter(|&i| {
                leaves.iter().any(|l| {
                    l.degree == 1
                        && inside(greville[i], l.domain)
                        && inside(greville[i + 1], l.domain)
                })
            })
            .flat_map(|i| [i as u32, i as u32 + 1])
            .collect();
        (!out.is_empty()).then_some(out)
    }

    fn selected_point_positions(&self) -> Vec<P3> {
        // Each object's points once: every vertex of a mesh can be picked.
        let mut points: std::collections::HashMap<[u8; 16], Vec<P3>> = Default::default();
        self.sel_points
            .iter()
            .filter_map(|(id, k)| {
                let p = points.entry(*id).or_insert_with(|| self.control_points(id));
                p.get(*k).copied()
            })
            .collect()
    }

    /// PointsOn turns on the selected curves' control points (the objects stay
    /// selected); PointsOff turns all of them off.
    fn points_command(&mut self, word: &str) -> Option<Changed> {
        let on = if word.eq_ignore_ascii_case("PointsOn") {
            true
        } else if word.eq_ignore_ascii_case("PointsOff") {
            false
        } else {
            return None;
        };
        self.cull.forget();
        if on {
            let mut ids = Vec::new();
            let (mut poly, mut skipped) = (0, 0);
            for &k in &self.scene.selected {
                match self.scene.doc.objects.get(k as usize) {
                    Some(o) if matches!(o.geometry, Geometry::Curve(_)) => ids.push(o.id),
                    Some(o)
                        if matches!(&o.geometry, Geometry::Brep { faces, edges }
                        if crate::authority::surface_object(faces, edges)) =>
                    {
                        ids.push(o.id)
                    }
                    // A trimmed single surface (one exact face): its surface's points.
                    Some(o) if self.trimmed_surface(&o.id).is_some() => ids.push(o.id),
                    // A mesh: its vertices (#1874). Not the picture of another kind.
                    Some(o) if self.stored_mesh(o) => ids.push(o.id),
                    // MEASURED (help: PointsOn): "polysurface control points cannot be
                    // turned on" -- Explode or ExtractSrf first. Solids are polysurfaces.
                    Some(o)
                        if matches!(&o.geometry, Geometry::Brep { faces, .. } if faces.len() > 1)
                            || matches!(o.geometry, Geometry::Solid(_)) =>
                    {
                        poly += 1
                    }
                    _ => skipped += 1,
                }
            }
            if poly > 0 {
                self.hud.cmd.message(format!(
                    "PointsOn: {poly} polysurface(s) skipped: polysurface control points cannot \
                     be turned on (Explode or ExtractSrf first)"
                ));
            }
            if skipped > 0 {
                self.hud.cmd.message(format!(
                    "PointsOn: {skipped} object(s) skipped (control points of \
                     objects of this kind are not implemented in the native host yet)"
                ));
            }
            for id in ids {
                self.control_points_again(&id);
                if !self.points_on.contains(&id) {
                    self.points_on.push(id);
                }
            }
            // MEASURED today's PointsOnCmd (commands.py) and parity grips/01: the
            // objects stay selected -- yellow, with the Gumball.
        } else if !self.scene.selected.is_empty() {
            // MEASURED commands.py PointsOff: a selection limits it to those objects,
            // and suppresses the one selected object's automatic grips. The explicit
            // points go FIRST: a curve still in PointsOn shows no automatic grips, so
            // suppressing before would leave its automatic grips up (run5 grips/03).
            let ids: Vec<[u8; 16]> = self
                .scene
                .selected
                .iter()
                .filter_map(|&k| self.scene.doc.objects.get(k as usize).map(|o| o.id))
                .collect();
            self.points_off(&ids);
        } else {
            self.points_on.clear();
            self.solid_points_follow();
            self.sel_points.clear();
            self.hidden_points.clear();
            self.auto_points_off = Default::default();
        }
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    /// A release while points are on: a click within 6 px of a control point picks it,
    /// a rectangle catching control points selects them (Shift adds, Ctrl removes). A
    /// plain click elsewhere (measured rule (b)) drops the point selection and lets the
    /// object pick run. None: the object rules take the gesture.
    fn release_on_points(
        &mut self,
        at: [f64; 2],
        end: [f64; 2],
        mods: narwhal_host_select::Mods,
    ) -> Option<Changed> {
        use narwhal_ui_core::selection_gesture as g;
        let cam = self.scene.views[self.scene.view_at(at[0], at[1])?].camera;
        // MEASURED ui.py `_sel_drag_end`: a press on an object is a click however the
        // hand jitters (unless Alt forces the rectangle).
        let click = narwhal_host_select::press_is_pick(at, end, self.press_on_object(at), mods.alt);
        let mut hits: Vec<([u8; 16], usize)> = Vec::new();
        let mut best: Option<(f64, ([u8; 16], usize))> = None;
        let (lo, hi) = (
            [at[0].min(end[0]), at[1].min(end[1])],
            [at[0].max(end[0]), at[1].max(end[1])],
        );
        for id in &self.shown_points() {
            let points = self.control_points(id);
            let culled = self.culled_points(&cam, id, &points);
            let hidden = self.hidden_mask(id, &points);
            for (k, p) in points.iter().enumerate() {
                if hidden[k] || culled.contains(&k) {
                    continue;
                }
                let Some((sx, sy)) = snap::project(&cam, *p) else {
                    continue;
                };
                if click {
                    let d = (sx - at[0]).hypot(sy - at[1]);
                    if d <= narwhal_host_select::OBJECT_PICK_PX && best.is_none_or(|b| d < b.0) {
                        best = Some((d, (*id, k)));
                    }
                } else if sx >= lo[0] && sx <= hi[0] && sy >= lo[1] && sy <= hi[1] {
                    hits.push((*id, k));
                }
            }
        }
        if let Some((_, p)) = best {
            hits.push(p);
        }
        // MEASURED ui_core selection_drag_end: with grips visible a rectangle is
        // DragControlPoints -- it picks grips only, even when it catches none.
        if hits.is_empty() && click {
            if !(mods.shift || mods.ctrl) {
                self.sel_points.clear();
            }
            return None;
        }
        let action = g::modifier_action(mods.shift, mods.ctrl);
        self.sel_points = narwhal_host_select::apply(&self.sel_points, &hits, action);
        if !click {
            // MEASURED ui.py `_sel_drag_end` (DragControlPoints): the gesture's line
            // counts the control points selected after it, in today's wording.
            let n = self.sel_points.len();
            let name = match g::drag_mode(at[0], end[0]) {
                g::DragMode::Crossing => "Crossing",
                _ => "Window",
            };
            let plural = if n == 1 { "" } else { "s" };
            self.hud
                .cmd
                .message(format!("{name} selection: {n} object{plural}"));
        }
        // Automatic grips belong to the selection: keep it, or they would vanish (today
        // keeps a one-object selection whatever its kind; see `one_object_grip_gate`).
        if !self.one_object_grip_gate() {
            self.scene.selected.clear();
        }
        self.sync();
        Some(Changed {
            redraw: true,
            ..Default::default()
        })
    }

    /// Moves the selected control points by `m` exactly, as one Undo record.
    fn move_points(&mut self, m: &[f64; 16]) -> Result<usize, String> {
        if !geom::is_affine(m) {
            return Err("only affine transforms are supported".into());
        }
        if self
            .sel_points
            .iter()
            .any(|(id, _)| self.solid_points.contains(id))
        {
            let n = self.move_solid_points(&self.picked_with_twins(), m)?;
            self.soft_note();
            return Ok(n);
        }
        // What moves, and how far: the picked points the whole way; a closed curve's wrap CVs
        // with their grip, so it stays closed (bug #1); a mesh's other vertices at the same
        // place; and with SoftTransform on the points around them.
        let shares = self.point_shares();
        let trimmed: Vec<[u8; 16]> = shares
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| self.trimmed_surface(id).is_some())
            .collect();
        if !trimmed.is_empty() {
            return self.move_trimmed_points(&shares, &trimmed, m);
        }
        // Edit points: the control points that put the curves through the new places.
        let edited = self.edited_curves(&shares, m)?;
        let meshes = self.moved_meshes(&shares, m)?;
        // CageEdit: captives of an edited cage are rebuilt from their rest copies exactly
        // in the same Undo step.
        let cagecmds::Follow {
            geoms: follow,
            mut edits,
            note,
            ..
        } = self.cage_follow(&shares, m)?;
        edits.extend(meshes.iter().map(|(id, _, b)| (*id, b.clone())));
        let names: Vec<String> = self
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| {
                shares.iter().any(|(id, _)| id == &o.id) || follow.iter().any(|(id, _)| id == &o.id)
            })
            .map(|o| o.id_string())
            .collect();
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits = edits;
        }
        let n = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                if let Some((_, f)) = follow.iter().find(|(k, _)| k == id) {
                    *g = f.clone();
                    return Ok(());
                }
                if let Some((_, f, _)) = meshes.iter().find(|(k, ..)| k == id) {
                    g.clone_from(f);
                    return Ok(());
                }
                if let Some((_, cvs)) = edited.iter().find(|(k, _)| k == id) {
                    if let Geometry::Curve(c) = g {
                        c.cvs.clone_from(cvs);
                    }
                    return Ok(());
                }
                let cvs = match g {
                    Geometry::Curve(c) => &mut c.cvs,
                    Geometry::Brep { faces, edges }
                        if crate::authority::surface_object(faces, edges) =>
                    {
                        &mut faces[0].surface.cvs
                    }
                    _ => return Err("control points of this object cannot be moved yet".into()),
                };
                let (_, shares) = shares.iter().find(|(k, _)| k == id).ok_or("lost")?;
                if shares.len() != cvs.len() / 4 {
                    return Err("no such control point".into());
                }
                soft_transform::move_cvs(cvs, shares, m);
                Ok(())
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        let n = n?;
        if let Some(note) = note {
            self.hud.cmd.message(note);
        }
        self.soft_note();
        self.scene.rebuild();
        Ok(n)
    }
}

impl App {
    /// Moves picked control points of trimmed single surfaces through host_document's
    /// exact face-point edit (trims kept as their exact 2D curves) as ONE Undo step;
    /// its refusals pass through by name. Mixed with other objects' points: refused.
    fn move_trimmed_points(
        &mut self,
        shares: &soft_transform::Shares,
        trimmed: &[[u8; 16]],
        m: &[f64; 16],
    ) -> Result<usize, String> {
        if shares.len() != trimmed.len() {
            return Err(
                "move trimmed-surface points on their own (not with other objects' points)".into(),
            );
        }
        let mut edits = Vec::new();
        for (id, share) in shares {
            let (p, [_, nv]) = self.trimmed_surface(id).ok_or("no such surface")?;
            let mut moves = Vec::new();
            for (k, (q, s)) in p.iter().zip(share.iter()).enumerate() {
                if *s == 0.0 {
                    continue;
                }
                let r = narwhal_pure_core::soft_transform::follow(*q, geom::apply(m, *q), *s);
                moves.push([
                    (k / nv) as f64,
                    (k % nv) as f64,
                    r[0] - q[0],
                    r[1] - q[1],
                    r[2] - q[2],
                ]);
            }
            let a = self
                .history
                .authority
                .as_ref()
                .expect("checked by trimmed_surface");
            let edited = a
                .doc
                .object_with_moved_points(narwhal_host_document::Id(*id), &moves)
                .map_err(|e| e.message().to_string())?;
            edits.push(edited);
        }
        let a = self.history.authority.as_mut().expect("checked above");
        let mut t = a.doc.begin("MovePoint");
        for o in edits {
            if let Err(e) = t.replace_object(o) {
                t.cancel();
                return Err(e.message().to_string());
            }
        }
        t.commit();
        let keep = self.sel_points.clone();
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.rebuild();
        self.sel_points = keep;
        Ok(trimmed.len())
    }
}

/// The Gumball (`host_gumball` + [`crate::gumball`]): shown on a selection while the
/// Gumball status pane is on -- also while a command picks points (MEASURED ui.py
/// `draw_gumball` has no command check; only its hit-test does); a drag previews and then applies
/// its matrix EXACTLY to the selection as ONE Undo record; a click on an arrow, arc or
/// scale handle asks for a typed distance / angle / factor; Alt during a move drag
/// copies (a tap toggles, a hold of 250 ms or more is momentary).
impl App {
    #[cfg(test)]
    fn gum_last_total(&self) -> f64 {
        self.gum_last
    }

    fn gumball_widget(&self, view: usize) -> Option<crate::gumball::Widget> {
        self.gumball_widget_in(view, self.gumball_frame()?)
    }

    /// The Gumball's world origin and axes (the same for every pane; None: no Gumball).
    /// Taken once per HUD sync: the selection's aligned box is O(selected objects).
    fn gumball_frame(&self) -> Option<(crate::camera::P3, [crate::camera::P3; 3])> {
        if !self.hud.flag("gumball")
            || (self.scene.selected.is_empty()
                && self.sel_points.is_empty()
                && self.sel_parts.is_empty())
        {
            return None;
        }
        let o = self.gum_menu.offset;
        // MEASURED ui.py gumball_frame: ONE world-space widget for every pane, framed
        // by the ACTIVE pane's CPlane (or view); each pane only sizes it in pixels.
        let active = &self.scene.views[self.scene.active.min(self.scene.views.len() - 1)].camera;
        let [_, x, y, n] = active.cplane;
        // The box is taken in the alignment's frame (a turn changes only the axes).
        let mut aligned = gumball_menu::align_axes(self.gum_menu.align, [x, y, n], active.rotation);
        if self.gum_menu.align == gumball_menu::Align::Object {
            if let Ok(Some((_, axes))) = self.object_alignment_frame() {
                aligned = axes;
            }
        }
        let c = self.selection_centre_in(Some(aligned))?;
        let axes = self.gum_menu.turn.unwrap_or(aligned);
        Some(([c[0] + o[0], c[1] + o[1], c[2] + o[2]], axes))
    }

    /// Pane `view`'s Gumball for the frame [`App::gumball_frame`] gave.
    fn gumball_widget_in(
        &self,
        view: usize,
        (origin, axes): (crate::camera::P3, [crate::camera::P3; 3]),
    ) -> Option<crate::gumball::Widget> {
        let cam = &self.scene.views[view].camera;
        let mut w = crate::gumball::widget_scaled(
            cam,
            origin,
            axes,
            self.hud.chrome_state.interface_scale(),
        )?;
        if self.gumball_extrude_available() {
            w.handles = narwhal_host_gumball::handles(
                w.frame.origin,
                w.frame.axes,
                w.size,
                Some(cam.forward()),
                true,
            );
        }
        Some(w)
    }

    /// MEASURED ui.py `_extrude_handle_available`: the Extrude dots show for curves,
    /// one-face surfaces and open polysurfaces -- never for a closed solid, a point or a mesh,
    /// nor for grips or sub-object picks, except one planar face of a closed solid (#70).
    fn gumball_extrude_available(&self) -> bool {
        if !self.sel_parts.is_empty() {
            return self.gumball_face_available();
        }
        let doc = &self.scene.doc;
        !self.scene.selected.is_empty()
            && self.sel_points.is_empty()
            && self
                .scene
                .selected
                .iter()
                .all(|&k| match doc.objects.get(k as usize) {
                    Some(o) => match &o.geometry {
                        Geometry::Curve(_) => true,
                        Geometry::Solid(s) => {
                            // A live session counts faces on the display worker only (an
                            // unmeasured solid shows no Extrude dots until it arrives).
                            let known = match self.scene.exact.facts(&o.id, s) {
                                Some(f) => Some(
                                    f.topology
                                        .as_ref()
                                        .ok()
                                        .map(|i| (i.face_count, i.airtight == 1)),
                                ),
                                None if self.scene.exact_in_background() => Some(None),
                                None => None,
                            };
                            effects_surfaces::is_extrudable_surface(s, known)
                        }
                        _ => false,
                    },
                    None => false,
                })
    }

    /// A press on a Gumball handle begins its drag; true when the Gumball took it.
    fn gumball_press(&mut self, x: f64, y: f64, shift: bool, ctrl: bool) -> bool {
        // MEASURED ui.py (gumball hover/press): no handle reacts while a command runs.
        // Nor while a host command waits for an answer (a click there must not grab
        // the gumball behind the prompt).
        if self.runner.active_name().is_some() || self.hud.cmd.active {
            return false;
        }
        let Some(view) = self.scene.view_at(x, y) else {
            return false;
        };
        let Some(widget) = self.gumball_widget(view) else {
            return false;
        };
        let cam = self.scene.views[view].camera;
        let Some(i) = crate::gumball::pick(&cam, &widget, [x, y]) else {
            return false;
        };
        self.gum_typed = None;
        if widget.handles[i].kind == narwhal_host_gumball::KIND_MENU {
            self.gumball_menu([x, y]);
            self.sync();
            return true;
        }
        let begun = crate::gumball::begin(&cam, &widget, i, [x, y], shift, ctrl);
        if let Some(m) = begun
            .as_ref()
            .ok()
            .and_then(|(d, _)| self.closed_extrude_refusal(d.mode))
        {
            self.hud.cmd.message(m);
            return true;
        }
        let face = match &begun {
            Ok((d, axis)) => match self.gumball_face_press(d.mode, *axis, view, &widget) {
                Ok(f) => f,
                Err(e) => {
                    self.hud
                        .cmd
                        .message(format!("Gumball: {e}. Nothing was changed."));
                    return true;
                }
            },
            Err(_) => None,
        };
        match begun {
            Ok((drag, _))
                if self.gum_menu.relocating
                    && !matches!(
                        drag.mode,
                        narwhal_host_gumball::Mode::Move
                            | narwhal_host_gumball::Mode::Plane
                            | narwhal_host_gumball::Mode::Origin
                    ) =>
            {
                self.hud
                    .cmd
                    .message("Gumball: relocate with a move arrow, a Move 2D handle or the origin");
            }
            Ok((drag, axis)) => {
                let label = widget.handles[i].label.clone();
                self.gum = Some(GumDrag {
                    drag,
                    view,
                    kind: widget.handles[i].kind,
                    axis,
                    handle_axis: widget.handles[i].axis,
                    widget,
                    press: [x, y],
                    moved: false,
                    total: narwhal_host_gumball::IDENTITY,
                    copy: false,
                    stamps: Vec::new(),
                    extrude: None,
                    face,
                    label,
                });
            }
            Err(m) => self.hud.cmd.message(m),
        }
        true
    }

    /// MEASURED today `_gumball_press` -> `extrude_preview` (parity
    /// selection/shift_ctrl_click/04): a Ctrl (extrude) press with whole closed
    /// polysurfaces selected starts no drag; the log names the first such preview job
    /// (sorted names, 1-based).
    fn closed_extrude_refusal(&self, mode: narwhal_host_gumball::Mode) -> Option<String> {
        use narwhal_host_gumball::Mode as M;
        if !matches!(
            mode,
            M::ExtrudeAxis | M::ExtrudeScale | M::ExtrudePlane | M::ExtrudeOpen
        ) || !self.sel_parts.is_empty()
        {
            return None;
        }
        let mut objs: Vec<&crate::document::Object> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .collect();
        objs.sort_by_key(|o| o.id_string());
        objs.iter().enumerate().find_map(|(k, o)| {
            let Geometry::Solid(src) = &o.geometry else {
                return None;
            };
            closed_polysurface(src).then(|| {
                format!(
                    "Gumball extrusion preview unavailable: extrusion preview job {}: whole \
                     polysurface extrusion needs an open polysurface or one selected face",
                    k + 1
                )
            })
        })
    }

    fn gumball_drag(&mut self, x: f64, y: f64) {
        let shift = self.shift;
        let grid = self
            .hud
            .flag("grid_snap")
            .then_some(self.scene.views[self.scene.active].grid.snap_spacing);
        // An object snap under the cursor (osnap on, Alt not held) carries the widget
        // centre onto it (host_gumball: Origin drags; arrow and plane drags take its
        // projection onto the axis / into the plane).
        // Smooth Dragging (the Gumball menu) ignores object snaps.
        let osnap = self
            .gum_menu
            .snappy
            .then(|| self.snapped(x, y))
            .flatten()
            .filter(|s| matches!(s.kind, Some(snap::SnapKind::Osnap(_))))
            .map(|s| s.point);
        // MEASURED help: with Object Snap on, a scale handle dragged near the origin
        // snaps to it (flat); Alt suspends object snaps.
        let m = self.modes();
        let origin_snap = (m.osnap && !m.suspend).then_some(crate::snap::OSNAP_RADIUS_PX);
        let Some(g) = self.gum.as_mut() else {
            return;
        };
        let cam = self.scene.views[g.view].camera;
        let plane = crate::gumball::drag_plane(&g.widget, g.kind, g.axis, cam.cplane[3]);
        let plane_point = crate::gumball::plane_hit(&cam, [x, y], g.widget.frame.origin, plane);
        let [c, cx, cy, cn] = cam.cplane;
        let settings = narwhal_host_gumball::DragSettings {
            strength_percent: self.gum_menu.strength,
            grid,
            origin_snap_px: origin_snap,
            cplane: narwhal_host_gumball::Frame {
                origin: c,
                axes: [cx, cy, cn],
            },
        };
        let pointer = narwhal_host_gumball::Pointer {
            mouse: [x, y],
            plane_point,
            shift,
            snap: osnap,
        };
        if !narwhal_ui_core::selection_gesture::is_click(g.press[0], g.press[1], x, y) {
            g.moved = true;
        }
        if let Some(u) = g.drag.update(&pointer, &settings) {
            g.total = u.total;
            if u.extrude.is_some() {
                g.extrude = match &g.face {
                    Some(f) => {
                        let strength = settings.strength_percent;
                        f.vector(g.drag.mode, u.extrude, g.press, [x, y], strength)
                    }
                    None => u.extrude,
                };
            }
        }
        let (moved, extrude, total) = (g.moved, g.extrude, g.total);
        if let (true, Some(v), Some(f)) = (moved, extrude, &g.face) {
            let of = |o: &crate::document::Object| o.id == f.id();
            let owner = self.scene.doc.objects.iter().position(of);
            let preview = f.preview(owner.unwrap_or(0) as u32, v);
            self.scene.set_preview(preview);
            return;
        }
        // With control points selected, the drag moves only those points (committed
        // by `perform` -> `move_points`). Never hide or transform the whole curve/
        // object as the shaded preview; the live control-point display follows the
        // same matrix in `control_points` (#1589).
        let points_drag = !self.sel_points.is_empty();
        // MEASURED today's `_gumball_defer`: a move drag moves the object's own display
        // (its own shading; the original is not left behind); an extrusion's sides stay
        // a preview beside the kept original.
        let moving = !points_drag && moved && extrude.is_none() && !g.copy;
        let hidden = if moving {
            self.scene.selected.clone()
        } else {
            Vec::new()
        };
        if self.scene.preview_colored != moving {
            // The preview's colours are uploaded with its triangles.
            self.scene.set_preview(Default::default());
        }
        self.scene.preview_colored = moving;
        self.scene.set_drag_hidden(hidden);
        // The shaded preview: the extrusion's sides, or the selection moved (its
        // triangles taken once, then drawn under the running matrix).
        if points_drag {
            self.scene.set_preview(Default::default());
        } else {
            match (moved, extrude) {
                (false, _) => self.scene.set_preview(Default::default()),
                (true, Some(v)) => self.scene.set_preview(crate::preview::extruded(
                    &self.scene.wires,
                    &self.scene.selected,
                    v,
                )),
                (true, None) => {
                    let selected = std::mem::take(&mut self.scene.selected);
                    self.scene.set_moved_preview(&selected, &total);
                    self.scene.selected = selected;
                }
            }
        }
    }

    /// Esc / Undo while a Gumball drag holds the pointer: the drag is abandoned with
    /// nothing applied, its ghost cleared, and the later release does nothing (MEASURED
    /// today's app: a held whole-object Esc-release did not commit the move).
    fn gumball_drag_cancel(&mut self) -> bool {
        if self.gum.take().is_none() {
            return false;
        }
        self.gum_alt = None;
        self.scene.set_preview(Default::default());
        self.scene.set_drag_hidden(Vec::new());
        self.scene.preview_colored = false;
        self.hud.cmd.message("Gumball drag cancelled");
        true
    }

    fn gumball_release(&mut self, x: f64, y: f64) -> Changed {
        self.gumball_drag(x, y);
        let g = self.gum.take().expect("checked");
        self.gum_alt = None;
        // A live session moves exact solids on a worker (the moved preview stays drawn
        // until exact_jobs_poll commits it).
        let g = match self.gumball_move_in_background(g) {
            Ok(c) => return c,
            Err(g) => g,
        };
        self.scene.set_preview(Default::default());
        self.scene.set_drag_hidden(Vec::new());
        self.scene.preview_colored = false;
        let redraw = Changed {
            redraw: true,
            ..Default::default()
        };
        if !g.moved
            && !self.gum_menu.relocating
            && self.gumball_follow_click(g.view, g.kind, g.handle_axis, g.axis, &g.widget)
        {
            self.sync();
            return redraw;
        }
        if !g.moved {
            // A click on a handle: its typed value (gumball.numeric_kind). MEASURED
            // today's ui._gumball_numeric_begin: the prompt echoes with
            // " (Shift+Enter reverses)"; a handle with none says why
            // (gumball.numeric_not_available_message).
            use narwhal_ui_core::gumball_policy as gp;
            let name = session_prompt::gumball_mode_name(g.drag.mode);
            match narwhal_host_gumball::numeric_kind(g.drag.mode) {
                Some(_) => {
                    let p = gp::numeric_prompt(name, Some(g.axis as i64))
                        .unwrap_or_else(|| "Value:".into());
                    self.hud.cmd.message(format!("{p} (Shift+Enter reverses)"));
                    self.gum_typed = Some((g.drag.mode, g.axis, g.widget.frame));
                }
                None => self
                    .hud
                    .cmd
                    .message(gp::numeric_not_available_message(name)),
            }
            self.sync();
            return redraw;
        }
        {
            use narwhal_host_gumball::Mode as M;
            if matches!(
                g.drag.mode,
                M::ExtrudeAxis | M::ExtrudeScale | M::ExtrudePlane | M::ExtrudeOpen
            ) {
                if let Some(face) = g.face.clone() {
                    return self.gumball_face_extrude(g, face);
                }
                let c = match g.extrude {
                    Some(v) => self.gumball_extrude(v, g.drag.mode == M::ExtrudeOpen),
                    None => {
                        self.hud.cmd.message("Gumball: the drag gave no extrusion");
                        redraw
                    }
                };
                self.sync();
                return c;
            }
        }
        if self.gum_menu.relocating {
            // Relocate: the drag's translation moves the widget, not the objects.
            let t = [g.total[3], g.total[7], g.total[11]];
            let o = &mut self.gum_menu.offset;
            *o = [o[0] + t[0], o[1] + t[1], o[2] + t[2]];
            self.hud.cmd.message("Gumball: relocated");
            self.sync();
            return redraw;
        }
        let copy = g.copy && narwhal_host_gumball::copy_is_available(g.drag.mode);
        self.gumball_finish(g, copy, None)
    }

    /// Applies a released Gumball drag `g` to the selection (with a worker's `made` move
    /// when it ran on one) and reports it, as one Undo step.
    fn gumball_finish(
        &mut self,
        g: GumDrag,
        copy: bool,
        made: Option<move_bg::MoveMade>,
    ) -> Changed {
        // MEASURED today's `_gumball_begin` / `_gumball_end`: one Undo step named
        // "Gumball <handle label>" and the readout `gumball.drag_label` (ui_core port).
        let previous = self
            .history
            .authority
            .as_ref()
            .map(|a| a.edit_label.clone());
        if !copy {
            self.history.set_label(&format!("Gumball {}", g.label));
        }
        let points = self.sel_points.len();
        let undo_before = self.history.authority.as_ref().map(|a| a.doc.undo_count());
        let o = self.gum_menu.offset;
        let start = g.widget.frame.origin;
        let carried = narwhal_host_gumball::apply(&g.total, [0, 1, 2].map(|i| start[i] - o[i]));
        let c = if g.stamps.is_empty() {
            self.gumball_apply(g.total, copy, made)
        } else {
            self.drag_copy_apply(g.total, copy, &g.stamps)
        };
        if let Some(l) = previous {
            self.history.set_label(&l);
        }
        let recorded = self.history.authority.as_ref().map(|a| a.doc.undo_count()) != undo_before;
        self.gum_carry = match self.history.authority.as_ref() {
            Some(a) if recorded && !copy => {
                Some((self.scene.selected_ids(), a.doc.revision(), carried))
            }
            _ => None,
        };
        #[cfg(test)]
        {
            self.gum_last = g.drag.total;
        }
        if recorded {
            use narwhal_host_gumball::Mode as M;
            let kind = match g.drag.mode {
                M::Move => Some("move"),
                M::Rotate => Some("rotate"),
                M::Scale => Some("scale"),
                M::Plane => Some("plane"),
                M::Scale2D => Some("scale2d"),
                M::Scale3D => Some("scale3d"),
                M::Origin => Some("origin"),
                _ => None,
            };
            if let Some(kind) = kind {
                let axis = (g.handle_axis >= 0).then_some(g.handle_axis as i64);
                let label = narwhal_ui_core::gumball_policy::drag_label(kind, axis, g.drag.total);
                self.hud
                    .cmd
                    .message(points_label(label, points, self.picked_point_word()));
            }
        }
        // A Rotate drag turns the widget with the objects unless AutoReset is on.
        if g.drag.mode == narwhal_host_gumball::Mode::Rotate && !copy {
            self.gum_menu.turn = (!self.gum_menu.autoreset).then(|| {
                g.widget
                    .frame
                    .axes
                    .map(|a| gumball_menu::turn_dir(&g.total, a))
            });
        }
        self.sync();
        c
    }

    /// Applies `m` to the selection exactly, as one Undo record (copies when `copy`).
    fn gumball_apply(
        &mut self,
        m: [f64; 16],
        copy: bool,
        made: Option<move_bg::MoveMade>,
    ) -> Changed {
        if m == narwhal_host_gumball::IDENTITY {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let names: Vec<String> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| o.id_string())
            .collect();
        let before: BTreeSet<[u8; 16]> = self.scene.doc.objects.iter().map(|o| o.id).collect();
        let r = match made {
            Some(made) => self.apply_moved(&names, m, made),
            None => self.perform(Effect::Transform {
                names: names.clone(),
                m,
                copy,
            }),
        };
        // The Gumball keeps the selection: the transformed objects, or (Alt-copy) the new
        // copies, found again by id.
        let keep: Vec<u32> = (0..self.scene.doc.objects.len() as u32)
            .filter(|&k| {
                let o = &self.scene.doc.objects[k as usize];
                if copy {
                    !before.contains(&o.id)
                } else {
                    names.contains(&o.id_string())
                }
            })
            .collect();
        match r {
            Ok((_, changed)) => {
                if changed {
                    self.scene.rebuild();
                }
                self.scene.selected = keep;
                // Already rebuilt: a caller's rebuild (the typed-value path) would drop
                // the selection the Gumball keeps.
                Changed {
                    redraw: true,
                    geometry: false,
                    upload: changed,
                }
            }
            Err(e) => {
                self.hud.cmd.message(format!("Gumball: {e}"));
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
        }
    }

    /// An Extrude-handle drag (MEASURED help: "Drag an Extrude handle to extrude the
    /// object along the arrow axis. A closed planar curve ... can be extruded as a
    /// solid"; Ctrl forces an open extrusion): each selected curve becomes an exact
    /// extrusion recipe along `v`, ONE Undo step, and the results are selected. The
    /// curves stay (OURS). Surfaces and solids are refused by name.
    fn gumball_extrude(&mut self, v: P3, open: bool) -> Changed {
        let quiet = Changed {
            redraw: true,
            ..Default::default()
        };
        let names: Vec<String> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| o.id_string())
            .collect();
        if names.is_empty() {
            return quiet;
        }
        if self.exact_job.is_some() {
            return quiet;
        }
        if self.background_exact && self.history.authority.is_some() {
            // A live session: the exact extrusion runs on a worker (exact_jobs_poll
            // commits it as one Undo step and selects it; Esc discards it).
            let doc = boolean_bg::snapshot(&self.scene.doc, &names);
            let each = names.clone();
            let build: boolean_bg::Build = Box::new(move || gumball_built(&doc, &each, v, open));
            if self.spawn_exact_job(build, boolean_bg::Commit::Gumball) {
                self.hud
                    .cmd
                    .message("Gumball: computing the exact extrusion... (Esc cancels)".to_string());
                return quiet;
            }
        }
        let before: Vec<[u8; 16]> = self.scene.doc.objects.iter().map(|o| o.id).collect();
        let done = gumball_built(&self.scene.doc, &names, v, open)
            .and_then(|b| self.publish_built(b, Vec::new(), None));
        match done {
            Ok(_) => {
                self.scene.rebuild();
                self.gumball_select_new(&before);
                Changed {
                    redraw: true,
                    geometry: true,
                    upload: true,
                }
            }
            Err(e) => {
                self.hud.cmd.message(format!("Gumball: {e}"));
                quiet
            }
        }
    }

    /// Selects exactly the objects not in `before` (a Gumball extrude's result).
    pub(super) fn gumball_select_new(&mut self, before: &[[u8; 16]]) {
        self.scene.selected = (0..self.scene.doc.objects.len() as u32)
            .filter(|&k| !before.contains(&self.scene.doc.objects[k as usize].id))
            .collect();
    }

    /// The typed value for a clicked handle (empty: cancelled).
    fn gumball_typed(&mut self, line: &str) -> Changed {
        let (mode, axis, frame) = self.gum_typed.take().expect("checked");
        if line.trim().is_empty() {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let Ok(v) = line.trim().parse::<f64>() else {
            self.hud
                .cmd
                .message(format!("Gumball: {line:?} is not a number"));
            return Changed {
                redraw: true,
                ..Default::default()
            };
        };
        match narwhal_host_gumball::typed(mode, axis, v, &frame) {
            Ok(m) => self.gumball_apply(m, false, None),
            Err(e) => {
                self.hud.cmd.message(format!("Gumball: {e:?}"));
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
        }
    }

    /// Alt went down (`true`) or up during a Gumball drag: a tap toggles copy, a hold
    /// of `ALT_HOLD_MS` or more is momentary (released: copy ends).
    pub fn gumball_alt(&mut self, down: bool, now: std::time::Instant) {
        let Some(g) = self.gum.as_mut() else {
            return;
        };
        if down {
            g.copy = !g.copy;
            self.gum_alt = Some(now);
        } else if let Some(t) = self.gum_alt.take() {
            let held = now.duration_since(t).as_secs_f64() * 1000.0;
            if narwhal_host_gumball::alt_release_ends_copy(held) {
                g.copy = !g.copy;
            }
        }
    }

    /// MEASURED narwhal3d/ui.py `hover_pick` / `_hover_target` / `draw_hover_pick`,
    /// drawn in HOVER_PICK_COLOR in every view (ui_core `ui_hover_highlight_snapshot`:
    /// 1 px lines, faces at FACE_FILL_ALPHA, vertices as squares):
    /// - an open "Choose object" menu: the candidate of the row under the cursor (and
    ///   nothing else while the menu is open);
    /// - an edge prompt (FilletEdge / ChamferEdge): the edge under the cursor;
    /// - a step waiting for objects (or a name): the object under the cursor.
    ///
    /// OURS: an object outlines its display wires (a solid's edges and isocurves),
    /// where the Blender host draws a solid's edges only.
    fn hover_marks(&self, marks: &mut Marks) {
        let cams: Vec<&crate::camera::Camera> = self
            .scene
            .visible_views()
            .into_iter()
            .map(|k| &self.scene.views[k].camera)
            .collect();
        let mut lines: Vec<Vec<P3>> = Vec::new();
        let mut tris: Vec<[P3; 3]> = Vec::new();
        let mut points: Vec<P3> = Vec::new();
        let object_wires = |k: u32, lines: &mut Vec<Vec<P3>>| {
            let w = &self.scene.wires;
            for (i, owner) in w.owner.iter().enumerate() {
                if *owner == k {
                    let (a, b) = (w.offsets[i] as usize, w.offsets[i + 1] as usize);
                    lines.push(w.points[a..b].to_vec());
                }
            }
        };
        if self.hud.choose_popup.is_some() {
            let still =
                self.popup_still.flatten().is_some() && self.popup_still == Some(self.cursor);
            marks.choose_still = self
                .cursor
                .filter(|_| still)
                .and_then(|(x, y)| self.hud.choose_row_at(x, y));
            marks.choose_hover = self.popup_key_row().or_else(|| {
                self.cursor
                    .filter(|_| !still)
                    .and_then(|(x, y)| self.hud.choose_row_at(x, y))
            });
            let Some((cands, _)) = &self.choosing else {
                return;
            };
            match marks.choose_hover.and_then(|k| cands.get(k)).map(|c| c.key) {
                Some(narwhal_host_select::Key::Object(k)) => object_wires(k as u32, &mut lines),
                Some(narwhal_host_select::Key::Part(obj, kind, index)) => {
                    let parts = crate::mouse::scene(&self.scene, false, &[]);
                    if let Some(p) = parts
                        .objects
                        .get(obj as usize)
                        .and_then(|o| o.parts.iter().find(|p| p.kind == kind && p.index == index))
                    {
                        lines.extend(p.display.polylines.iter().cloned());
                        if kind == narwhal_host_select::PartKind::Face {
                            tris.extend(p.display.triangles.iter().copied());
                        }
                        points.extend(p.display.points.iter().copied());
                    }
                }
                None => {}
            }
        } else if self.curve_pick_wanted() || self.objc_wants_edge() {
            // Hover feedback for command-driven edge picking: highlight the exact
            // edge under the cursor before it is clicked as a curve.
            let Some((x, y)) = self.cursor else { return };
            if let Some((oi, k)) = self.edge_hit_at(x, y) {
                if let Some(line) = self.edge_display_line(oi, k) {
                    lines.push(line);
                }
            }
        } else if self.picking_edges() {
            let Some((x, y)) = self.cursor else { return };
            let Some((name, e)) = self.edge_at(x, y) else {
                return;
            };
            if let Some(line) = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == name)
                .and_then(|o| self.scene.exact.get(&o.id))
                .and_then(|d| d.edges.get(e - 1))
            {
                lines.push(line.clone());
            }
        } else if matches!(
            self.runner
                .step_kind()
                .or(self.objc_step_kind())
                .or(self.shapec_step_kind())
                .or(self.layc_step_kind())
                .or(self.nzc_step_kind())
                .or(self.trace_step_kind())
                .or(self.cagec_step_kind())
                .or(self.tangent.as_ref().map(|_| StepKind::Objects)),
            Some(StepKind::Objects | StepKind::ObjectsMulti | StepKind::Name)
        ) {
            let Some((x, y)) = self.cursor else { return };
            let Some(k) = self.pick_object(x, y) else {
                return;
            };
            object_wires(k, &mut lines);
        }
        for cam in cams {
            let inside = |s: (f64, f64)| cam.contains(s.0, s.1);
            for line in &lines {
                for s in line.windows(2) {
                    if let (Some(p), Some(q)) = (snap::project(cam, s[0]), snap::project(cam, s[1]))
                    {
                        if let Some(seg) = clip(cam, p, q) {
                            marks.hover.push(seg);
                        }
                    }
                }
            }
            for t in &tris {
                let q: Vec<_> = t.iter().filter_map(|v| snap::project(cam, *v)).collect();
                if q.len() == 3 && q.iter().all(|s| inside(*s)) {
                    marks.hover_tris.push([q[0], q[1], q[2]]);
                }
            }
            for v in &points {
                if let Some(s) = snap::project(cam, *v).filter(|s| inside(*s)) {
                    marks.hover_points.push(s);
                }
            }
        }
    }

    /// The Gumball's strokes in every visible view, and the dragged selection's preview.
    fn gumball_marks(&self, marks: &mut Marks) {
        let frame = std::cell::OnceCell::new();
        let widget_in =
            |k: usize| self.gumball_widget_in(k, (*frame.get_or_init(|| self.gumball_frame()))?);
        // A released move that runs on a worker still draws where its drag left it (the
        // selection is not moved until it commits: the unmoved frame made it jump back).
        let shown = self.gum.as_ref().or_else(|| self.job_gumball());
        let hover_key = self.cursor.filter(|_| shown.is_none()).and_then(|(x, y)| {
            let k = self.scene.view_at(x, y)?;
            let cam = &self.scene.views[k].camera;
            let w = widget_in(k)?;
            let i = crate::gumball::pick(cam, &w, [x, y])?;
            Some((w.handles[i].kind, w.handles[i].axis))
        });
        for k in self.scene.visible_views() {
            let cam = &self.scene.views[k].camera;
            let widget = match shown {
                Some(g) => {
                    let mut w = g.widget.clone();
                    let o = narwhal_host_gumball::apply(&g.total, w.frame.origin);
                    let dots = w
                        .handles
                        .iter()
                        .any(|h| h.kind == narwhal_host_gumball::KIND_EXTRUDE_HANDLE);
                    if let Some(mut n) = crate::gumball::widget_scaled(
                        cam,
                        o,
                        w.frame.axes,
                        self.hud.chrome_state.interface_scale(),
                    ) {
                        if dots {
                            n.handles = narwhal_host_gumball::handles(
                                o,
                                n.frame.axes,
                                n.size,
                                Some(cam.forward()),
                                true,
                            );
                        }
                        w = n;
                    }
                    Some(w)
                }
                None => widget_in(k),
            };
            let Some(mut w) = widget else { continue };
            // MEASURED narwhal3d/ui.py gumball draw: the dragged handle, else the one
            // under the cursor, draws in gumball.HIGHLIGHT_COLOR.
            // MEASURED today `draw_gumball`: the hover key (handle kind + axis) found in
            // the pane under the cursor highlights that handle in EVERY pane.
            let key = match shown {
                Some(g) => Some((g.kind, g.handle_axis)),
                None => hover_key,
            };
            let active = key.and_then(|(kind, axis)| {
                w.handles
                    .iter()
                    .position(|h| h.kind == kind && h.axis == axis)
            });
            if let Some(i) = active {
                w.handles[i].color = crate::gumball::HIGHLIGHT_COLOR;
            }
            for (c, lines, solids) in crate::gumball::strokes(cam, &w) {
                for l in lines {
                    for s in l.windows(2) {
                        if let Some(seg) = clip(cam, (s[0][0], s[0][1]), (s[1][0], s[1][1])) {
                            marks.gumball.push((c, seg));
                        }
                    }
                }
                for (q, shaded) in solids {
                    // MEASURED ui.py draw_gumball: the pane's scissor cuts a cone that
                    // pokes past the pane edge; it is never dropped whole, and never
                    // spills into a neighbouring pane.
                    for t in clip_tri_to_pane(cam, q) {
                        marks.gumball_tris.push((shaded, t));
                    }
                }
            }
            // The preview: the selection's display wires under the running matrix.
            if let Some(g) = self
                .gum
                .as_ref()
                .filter(|g| g.moved && !(self.scene.drawn_moving && g.extrude.is_none() && !g.copy))
                // Picked grips: only they move; their curves are ghosted deformed
                // (`grip_ghost_wires`), never drawn moved whole (a reported defect).
                .filter(|_| self.sel_points.is_empty())
            {
                // (A move the renderer draws: its wires are drawn moved on the GPU.)
                let moving = g.extrude.is_none() && !g.copy;
                let w = &self.scene.wires;
                let selected = crate::preview::Owners::new(&self.scene.selected);
                // Each point moved and projected once (the camera's matrix taken once).
                let projector = snap::Projector::new(cam);
                let mut screen = Vec::new();
                for (i, owner) in w.owner.iter().enumerate() {
                    if !selected.contains(*owner) {
                        continue;
                    }
                    let pts = &w.points[w.offsets[i] as usize..w.offsets[i + 1] as usize];
                    screen.clear();
                    screen.extend(
                        pts.iter()
                            .map(|p| projector.project(narwhal_host_gumball::apply(&g.total, *p))),
                    );
                    for s in screen.windows(2) {
                        if let (Some(a), Some(b)) = (s[0], s[1]) {
                            if let Some(seg) = clip(cam, a, b) {
                                if moving {
                                    marks.moved.push(seg);
                                } else {
                                    marks.preview.push(seg);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A Gumball readout for a drag of `points` picked control points names them, so it
/// never reads as if the object moved (a reported defect): "Gumball: moved 1 control point
/// 8.2 along z". OURS wording; `points == 0` keeps the object readout.
pub(crate) fn points_label(label: String, points: usize, what: &str) -> String {
    if points == 0 {
        return label;
    }
    let Some((verb, rest)) = label
        .strip_prefix("Gumball: ")
        .and_then(|r| r.split_once(' '))
    else {
        return label;
    };
    let s = if points == 1 { "" } else { "s" };
    format!("Gumball: {verb} {points} {what}{s} {rest}")
}

/// MEASURED (reference): the BooleanUnion result is selected after the command; the
/// BooleanIntersection result is NOT. BooleanDifference keeps its current behaviour.
pub(crate) fn boolean_selects_result(effect: &Effect) -> bool {
    matches!(effect, Effect::Boolean { op: "UNION", .. })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::document::{Document, NurbsCurve};
    use narwhal_ui_core::routing::{CTRL, SHIFT};

    pub(super) const W: u32 = 640;
    pub(super) const H: u32 = 400;

    pub(crate) fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 7.0
    }

    pub(crate) fn app() -> App {
        let mut scene = Scene::new(Document::default(), W as f64, ui::viewport_height(H) as f64);
        // The single-view tests run in the maximized Perspective view.
        scene.maximize(true);
        scene
            .camera_mut()
            .zoom_extents([-10.0, -10.0, 0.0], [10.0, 10.0, 2.0]);
        let mut a = App::new(scene, Mode::Shaded, H);
        // The axis gizmo is chrome over each pane's top-right corner. In this small
        // window's four views it covers picks these feature tests aim at, so they run
        // without it; the gizmo's own witnesses turn it on (`ViewGizmo`).
        a.hud.view_gizmo_enabled = false;
        a.hud.encode(W, H, &mut mono).unwrap();
        a
    }

    #[test]
    fn a_session_option_letter_picks_the_option() {
        let mut a = app();
        typed(&mut a, "RotateCamera\n");
        let before = format!("{:?}", a.scene.camera().rotation);
        typed(&mut a, "d\n");
        assert_ne!(format!("{:?}", a.scene.camera().rotation), before);
    }

    #[test]
    fn engine_tracked_modes_are_reported_for_underlining() {
        let mut bad = Vec::new();
        for (cmd, answer, want) in [
            ("Circle", "2Point", "2Point"),
            ("Circle", "3Point", "3Point"),
            ("Rectangle", "Center", "Center"),
            ("Rectangle", "Rounded", "Rounded"),
            ("Ellipse", "Diameter", "Diameter"),
            ("Polygon", "Edge", "Edge"),
            ("Arc", "StartPoint", "StartPoint"),
        ] {
            let mut a = app();
            typed(&mut a, &format!("{cmd}\n"));
            typed(&mut a, &format!("{answer}\n"));
            if !a.hud.active_modes.iter().any(|m| m == want) {
                bad.push(format!(
                    "{cmd} {answer}: {:?} at {:?}",
                    a.hud.active_modes, a.hud.prompt
                ));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    fn the_mode_in_effect_is_reported_for_underlining() {
        // Move's Vertical is a protocol MODE switch (command_core `mode_switches`).
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        typed(&mut a, "SelAll\n");
        typed(&mut a, "Move\n");
        assert!(a.hud.active_modes.is_empty(), "{:?}", a.hud.active_modes);
        typed(&mut a, "v\n");
        assert_eq!(
            a.hud.active_modes,
            ["Vertical"],
            "{:?} {:?}",
            a.hud.prompt,
            a.hud.cmd.transcript()
        );
    }

    #[test]
    fn a_session_keeps_its_question_after_an_info_line_and_shows_it_once() {
        let mut a = app();
        typed(&mut a, "RotateCamera\n");
        let q = "Rotate the camera ( Down Left Right Up ). Press Enter when done:";
        assert_eq!(a.hud.prompt.as_deref(), Some(q));
        // The question is the newest line: the history row leaves it to the prompt.
        let n = a.hud.cmd.transcript().len();
        let shown = |a: &App| {
            a.hud
                .layout_history_rows()
                .into_iter()
                .map(|k| a.hud.cmd.transcript()[k].clone())
                .collect::<Vec<_>>()
        };
        assert!(!shown(&a).iter().any(|l| l == q), "{:?}", shown(&a));
        a.hud.cmd.message("an info line");
        a.hud.encode(W, H, &mut mono).unwrap();
        assert_eq!(a.hud.prompt.as_deref(), Some(q));
        assert_eq!(a.hud.cmd.transcript().len(), n + 1);
        assert_eq!(shown(&a).last().map(String::as_str), Some("an info line"));
    }

    #[test]
    fn a_hovered_view_tab_draws_lit() {
        let mut a = app();
        a.enable_chrome().unwrap();
        a.hud.encode(W, H, &mut mono).unwrap();
        let boxes = a.hud.view_tab_boxes();
        let k = a.hud.marks.tabs.iter().position(|t| !t.2 && t.1.is_some());
        let k = k.expect("an inactive view tab");
        assert!(!boxes.is_empty(), "view tabs are drawn");
        let r = boxes[k];
        a.cursor((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        assert_eq!(a.hud.hover_view_tab, Some(k));
        let lit = a.hud.encode(W, H, &mut mono).unwrap();
        a.hud.hover_view_tab = None;
        assert_ne!(lit, a.hud.encode(W, H, &mut mono).unwrap());
    }

    #[test]
    fn a_session_prompt_option_is_a_chip_that_hovers_presses_and_applies() {
        let mut a = app();
        typed(&mut a, "RotateCamera\n");
        let p = a.hud.prompt.clone().unwrap_or_default();
        assert!(p.starts_with("Rotate the camera ( Down"), "{p}");
        let mut at = None;
        'scan: for yi in 0..H {
            for xi in (0..W).step_by(2) {
                let (x, y) = (xi as f64, yi as f64);
                if a.hud.option_at(x, y, W, H).as_deref() == Some("Down") {
                    at = Some((x + 2.0, y));
                    break 'scan;
                }
            }
        }
        let (x, y) = at.expect("Down is a clickable option");
        let before = format!("{:?}", a.scene.camera().rotation);
        let plain = a.hud.encode(W, H, &mut mono).unwrap();
        assert!(a.cursor(x, y).redraw);
        assert_eq!(a.hud.hover_option.as_deref(), Some("Down"));
        let hovered = a.hud.encode(W, H, &mut mono).unwrap();
        assert_ne!(plain, hovered, "hover must change the drawing");
        assert!(a.pointer_pressed().redraw);
        assert_eq!(a.hud.pressed_option.as_deref(), Some("Down"));
        let pressed = a.hud.encode(W, H, &mut mono).unwrap();
        assert_ne!(pressed, hovered, "pressed must differ from hovered");
        a.click(x, y);
        assert_eq!(a.hud.pressed_option, None);
        assert_ne!(format!("{:?}", a.scene.camera().rotation), before);
    }

    pub(crate) fn typed(a: &mut App, s: &str) {
        a.type_text(s);
        a.hud.encode(W, H, &mut mono).unwrap();
    }

    fn click_at(a: &mut App, p: P3) {
        let (x, y) = snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
        a.hud.encode(W, H, &mut mono).unwrap();
    }

    fn line_of(a: &App, k: usize) -> (P3, P3) {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(NurbsCurve { order: 2, cvs, .. }) => {
                ([cvs[0], cvs[1], cvs[2]], [cvs[4], cvs[5], cvs[6]])
            }
            g => panic!("not a line: {g:?}"),
        }
    }

    /// Realenv hunt #3, deeper fix: ONE element with an impossible coordinate (a
    /// floating dock at 1e308) used to fail the whole chrome frame (BadArg), so every
    /// menu, toolbar and the command line vanished. It is now left out alone.
    #[test]
    fn one_impossible_element_never_blanks_the_chrome() {
        let mut a = App::new(
            Scene::new(Document::default(), 1280.0, 800.0),
            Mode::Shaded,
            800,
        );
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let ok = a.hud.encode(1280, 800, &mut mono).unwrap();
        assert_eq!(a.hud.skipped_items, 0, "a sane frame skips nothing");
        a.set_dock_open(true);
        a.hud.chrome_state.dock_float = Some([99999.0, -99999.0, 10.0, 1e308]);
        let bytes = a
            .hud
            .encode(1280, 800, &mut mono)
            .expect("chrome still draws");
        assert!(a.hud.skipped_items > 0, "the bad element was left out");
        let has = |b: &[u8], t: &[u8]| b.windows(t.len()).any(|w| w == t);
        for t in [&b"File"[..], b"Command"] {
            assert!(has(&ok, t), "baseline has {:?}", std::str::from_utf8(t));
            assert!(has(&bytes, t), "chrome kept {:?}", std::str::from_utf8(t));
        }
    }

    pub(super) fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// TCone runs TruncatedCone (MEASURED: the help documents TruncatedCone), with its
    /// prompts, options and result, typed with a prefix too.
    #[test]
    fn tcone_runs_truncated_cone() {
        let run = |word: &str| {
            let mut a = app();
            typed(&mut a, &format!("{word}\n0,0,0\n3\n0,0,4\n1\n"));
            let t: Vec<String> = a
                .hud
                .cmd
                .transcript()
                .iter()
                .map(|l| l.replace(word, "TruncatedCone"))
                .collect();
            (t, a.scene.doc.objects.len())
        };
        let want = run("TruncatedCone");
        assert!(
            want.0.iter().any(|l| l.starts_with("TruncatedCone: Draw")),
            "{want:?}"
        );
        for word in ["TCone", "tcone", "_TCone"] {
            assert_eq!(run(word), want, "{word}");
        }
        if cfg!(feature = "exact") {
            assert_eq!(want.1, 1, "{want:?}");
            assert_eq!(want.0.last().unwrap(), "Created TruncatedCone1");
        }
    }

    /// RT-05: a default alias runs its host-dispatched command, as typing it does.
    #[test]
    fn alias_runs_the_host_dispatched_command() {
        let run = |word: &str| {
            let mut a = app();
            typed(&mut a, "Line\n0,0,0\n4,0,0\n");
            a.scene.selected = vec![0];
            typed(&mut a, &format!("{word}\n"));
            let t: Vec<String> = a
                .hud
                .cmd
                .transcript()
                .iter()
                .filter(|l| !l.starts_with("> "))
                .cloned()
                .collect();
            t
        };
        let alias = run("POn");
        assert!(
            !alias.iter().any(|l| l.contains("not available")),
            "{alias:?}"
        );
        assert_eq!(alias, run("PointsOn"));
    }

    /// ZE/ZS/ZEA reach Zoom with their options (select_kinds: native refused ZE).
    #[test]
    fn zoom_aliases_run_zoom_with_their_options() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "ZE\n");
        assert_eq!(last(&a), "Zoomed to extents");
        typed(&mut a, "ZEA\n");
        assert_eq!(last(&a), "Zoomed all viewports to extents");
        a.scene.selected = vec![0];
        typed(&mut a, "ZS\n");
        assert_eq!(last(&a), "Zoomed to selection");
    }

    /// Every registered command name (catalog entries and the host's own dispatchers)
    /// runs with the `_` English-name marker exactly as bare, and `-Name` / `_-Name`
    /// never turn a known command into "Unknown command" (MEASURED `_TruncatedCone`
    /// was unknown while `TruncatedCone` ran).
    #[test]
    fn every_command_name_resolves_with_underscore_and_dash_prefixes() {
        fn run(line: &str) -> (Vec<String>, Option<String>, usize) {
            let mut a = app();
            let n = a.hud.cmd.transcript().len();
            a.type_text(&format!("{line}\n"));
            let lines = a.hud.cmd.transcript()[n..]
                .iter()
                .filter(|l| !l.starts_with("> "))
                .cloned()
                .collect();
            (
                lines,
                a.runner.active_name().map(str::to_string),
                a.scene.doc.objects.len(),
            )
        }
        let unknown = |o: &(Vec<String>, Option<String>, usize)| {
            o.0.iter().any(|l| l.starts_with("Unknown command"))
        };
        let a = app();
        let mut names: Vec<String> = a
            .runner
            .catalog()
            .entries()
            .iter()
            .map(|e| e.name.clone())
            .collect();
        names.extend(HOST_RUN_COMMANDS.iter().map(|s| s.to_string()));
        names.push("TruncatedCone".into());
        let mut bad = Vec::new();
        for name in &names {
            let bare = run(name);
            if unknown(&bare) {
                continue;
            }
            if run(&format!("_{name}")) != bare {
                bad.push(format!("_{name}"));
            }
            for p in ["-", "_-", "-_"] {
                if unknown(&run(&format!("{p}{name}"))) {
                    bad.push(format!("{p}{name}"));
                }
            }
        }
        assert!(bad.is_empty(), "prefixed names not resolving: {bad:?}");
        assert!(!unknown(&run("_TruncatedCone")));
    }

    /// A catalog command with no host path is refused by name and changes nothing
    /// (#1303). Every catalog command now has one (slices A-C), so the check runs over
    /// whatever `NATIVE_HOST_REFUSED` still lists -- none today.
    #[test]
    fn refused_catalog_command_names_itself_and_changes_nothing() {
        for key in crate::commands::NATIVE_HOST_REFUSED {
            let mut a = app();
            let name = a
                .runner
                .catalog()
                .get(key)
                .expect("a catalog key")
                .name
                .clone();
            typed(&mut a, &format!("{name}\n"));
            assert_eq!(
                last(&a),
                format!("{name}: not available in the native host yet")
            );
            assert!(a.scene.doc.objects.is_empty());
            assert!(a.runner.active_name().is_none());
        }
        let mut a = app();
        typed(&mut a, "Qqqzzz\n");
        assert_eq!(last(&a), "Unknown command: 'Qqqzzz'  (type Help)");
        assert!(a.scene.doc.objects.is_empty());
        assert!(a.scene.selected.is_empty());
        assert!(a.runner.active_name().is_none());
        assert_eq!(a.prompt(), "Command:");
    }

    #[test]
    fn line_from_two_snapped_clicks_with_one_undo_record() {
        let mut a = app();
        a.hud.toggle("grid_snap");
        typed(&mut a, "Line\n");
        assert!(a.prompt().starts_with("Start of line"));
        click_at(&mut a, [1.1, 2.2, 0.0]);
        assert!(a.prompt().starts_with("End of line"));
        // The rubber band follows the cursor.
        let (x, y) = snap::project(a.scene.camera(), [5.0, 2.0, 0.0]).unwrap();
        a.cursor(x, y);
        assert_eq!(a.hud.marks.preview.len(), 1);
        click_at(&mut a, [4.9, -2.1, 0.0]);
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(line_of(&a, 0), ([1.0, 2.0, 0.0], [5.0, -2.0, 0.0]));
        assert_eq!(last(&a), "Created Line1");
        assert_eq!(a.prompt(), "Command:");
        assert!(a.hud.marks.preview.is_empty());
        a.key(Key::Z, CTRL, "z");
        assert!(a.scene.doc.objects.is_empty());
        a.key(Key::Y, CTRL, "y");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    #[test]
    fn typed_coordinates_enter_repeat_and_escape() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,4,0\n");
        assert_eq!(line_of(&a, 0), ([0.0; 3], [3.0, 4.0, 0.0]));
        // Enter on the empty idle line repeats Line; Esc cancels it.
        typed(&mut a, "\n");
        assert!(a.prompt().starts_with("Start of line"));
        typed(&mut a, "\u{1b}");
        assert_eq!(
            (a.prompt().as_str(), last(&a).as_str()),
            ("Command:", "Line cancelled")
        );
        typed(&mut a, "Point\n");
        click_at(&mut a, [-3.0, 1.0, 0.0]);
        assert!(matches!(
            a.scene.doc.objects[1].geometry,
            Geometry::Point(_)
        ));
        assert_eq!(a.hud.marks.points.len(), 1, "point objects are drawn");
        // Issue 1252 supersedes the old refusal: first cancel, then Undo on a second press.
        typed(&mut a, "Line\n");
        a.key(Key::Z, CTRL, "z");
        assert_eq!(last(&a), "Line cancelled");
        assert!(a.runner.active_name().is_none());
        assert_eq!(a.scene.doc.objects.len(), 2, "cancel does not Undo");
        a.key(Key::Z, CTRL, "z");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "second press undoes the point"
        );
        a.key(Key::Y, CTRL, "y");
        assert_eq!(a.scene.doc.objects.len(), 2, "same Redo history");
    }

    /// MeshBox (#1222): typed corners, height and counts create one quad mesh
    /// object in one Undo step, saved with its quads.
    #[cfg(has_opennurbs)]
    #[test]
    fn mesh_box_typed_flow_creates_a_quad_mesh() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=3\nZCount=4\n0,0,0\n2,3,0\n4\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert_eq!(last(&a), "Created MeshBox1");
        let mesh = narwhal_pure_core::mesh_box::mesh_box(
            [0.0; 3],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [2.0, 3.0, 4.0],
            [2, 3, 4],
        )
        .unwrap();
        // The saved object holds the 52 quads, not 104 triangles.
        let quads = narwhal_host_document::build::mesh(&mesh.vertices, &mesh.faces).unwrap();
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let authority = a.history.authority.as_ref().expect("a document");
        assert_eq!(authority.doc.geometry_archive(id).unwrap(), quads);
        match &a.scene.doc.objects[0].geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => {
                assert_eq!(vertices.len(), 54);
                assert_eq!(triangles.len(), 104);
            }
            other => panic!("expected a mesh object, got {other:?}"),
        }
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty(), "one Undo removes it");
        typed(
            &mut a,
            "MeshBox\nXCount=0\nYCount=3\nZCount=4\n0,0,0\n2,3,0\n4\n",
        );
        assert!(a.scene.doc.objects.is_empty(), "count 0 creates nothing");
        assert!(last(&a).contains("XCount"), "{}", last(&a));
    }

    /// MeshSphere (#1223): typed centre/radius/counts create one closed mesh
    /// object on the typed sphere; radius 0 creates nothing and names itself.
    #[cfg(has_opennurbs)]
    #[test]
    fn mesh_sphere_typed_flow_creates_a_closed_mesh() {
        let mut a = app();
        typed(
            &mut a,
            "MeshSphere\nVerticalFaces=4\nAroundFaces=8\n1,2,3\n2.5\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert_eq!(last(&a), "Created MeshSphere1");
        match &a.scene.doc.objects[0].geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => {
                assert_eq!(vertices.len(), 26);
                assert_eq!(triangles.len(), 48);
                for v in vertices {
                    let d =
                        ((v[0] - 1.0).powi(2) + (v[1] - 2.0).powi(2) + (v[2] - 3.0).powi(2)).sqrt();
                    assert!((d - 2.5).abs() <= 1e-9, "vertex {v:?} at {d}");
                }
            }
            other => panic!("expected a mesh object, got {other:?}"),
        }
        typed(
            &mut a,
            "MeshSphere\nVerticalFaces=4\nAroundFaces=8\n0,0,0\n0\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "radius 0 creates nothing");
        assert!(last(&a).contains("adius must be positive"), "{}", last(&a));
    }

    /// MeshEllipsoid (#1486): typed centre and axes create ONE closed mesh whose every
    /// vertex is on the ellipsoid, its quads kept as quads; a zero axis creates nothing.
    #[cfg(has_opennurbs)]
    #[test]
    fn mesh_ellipsoid_typed_flow_creates_a_closed_mesh() {
        let mut a = app();
        let n = a
            .history
            .authority
            .as_ref()
            .map_or(0, |h| h.doc.undo_count());
        typed(&mut a, "MeshEllipsoid\n1,2,3\n4,2,3\n1,4,3\n1\n4\n8\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert_eq!(last(&a), "Created MeshEllipsoid1");
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.undo_count(), n + 1, "ONE Undo record");
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        assert_eq!(doc.mesh_face_counts(id).unwrap(), (16, 16));
        match &a.scene.doc.objects[0].geometry {
            Geometry::Mesh { vertices, .. } => {
                assert_eq!(vertices.len(), 26);
                // The document keeps these doubles (ON_Mesh::m_dV), not floats.
                assert_eq!(&doc.mesh_faces(id).unwrap().0, vertices);
                for v in vertices {
                    let e = ((v[0] - 1.0) / 3.0).powi(2)
                        + ((v[1] - 2.0) / 2.0).powi(2)
                        + (v[2] - 3.0).powi(2);
                    assert!((e - 1.0).abs() <= 1e-12, "vertex {v:?} at {e}");
                }
            }
            other => panic!("expected a mesh object, got {other:?}"),
        }
        typed(&mut a, "MeshEllipsoid\n0,0,0\n3,0,0\n6,0,0\n1\n4\n8\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "a parallel axis creates nothing"
        );
        assert!(
            last(&a).contains("must not run along the first"),
            "{}",
            last(&a)
        );
    }

    /// MeshTruncatedCone (#1487): rings from radius 3 to 1, closed with fans.
    #[cfg(has_opennurbs)]
    #[test]
    fn mesh_truncated_cone_typed_flow_creates_a_closed_mesh() {
        let mut a = app();
        typed(
            &mut a,
            "MeshTruncatedCone\nVerticalFaces=2\nAroundFaces=6\n0,0,0\n3\n0,0,4\n1\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert_eq!(last(&a), "Created MeshTruncatedCone1");
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        assert_eq!(doc.mesh_face_counts(id).unwrap(), (12, 12));
        match &a.scene.doc.objects[0].geometry {
            Geometry::Mesh { vertices, .. } => {
                assert_eq!(vertices.len(), 20);
                // The document keeps these doubles (ON_Mesh::m_dV), not floats.
                assert_eq!(&doc.mesh_faces(id).unwrap().0, vertices);
                for (k, (r, z)) in [(3.0, 0.0), (2.0, 2.0), (1.0, 4.0)].into_iter().enumerate() {
                    for v in &vertices[k * 6..k * 6 + 6] {
                        assert!((v[0].hypot(v[1]) - r).abs() <= 1e-12, "{v:?}");
                        assert!((v[2] - z).abs() <= 1e-12, "{v:?}");
                    }
                }
            }
            other => panic!("expected a mesh object, got {other:?}"),
        }
        typed(&mut a, "MeshTruncatedCone\n0,0,0\n3\n0,0,0\n1\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "a zero height creates nothing"
        );
        assert!(
            last(&a).contains("the height must not be zero"),
            "{}",
            last(&a)
        );
    }

    /// B56: a typed number at "Center of top:" is the height along the CPlane Z; the face
    /// counts and Solid are options with defaults (Enter is not needed after the top radius),
    /// and Solid=No leaves both rims open.
    #[cfg(has_opennurbs)]
    #[test]
    fn mesh_truncated_cone_typed_height_and_options() {
        let mut a = app();
        typed(
            &mut a,
            "MeshTruncatedCone\nAroundFaces=8\n1,2,0\n3\n10\n2\n",
        );
        assert_eq!(last(&a), "Created MeshTruncatedCone1");
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        // Default VerticalFaces=10: 10 bands of 8 quads, two fans of 8 triangles.
        assert_eq!(doc.mesh_face_counts(id).unwrap(), (16, 80));
        let Geometry::Mesh { vertices, .. } = &a.scene.doc.objects[0].geometry else {
            panic!("expected a mesh");
        };
        let top = vertices.iter().map(|v| v[2]).fold(f64::MIN, f64::max);
        let low = vertices.iter().map(|v| v[2]).fold(f64::MAX, f64::min);
        assert_eq!((low, top), (0.0, 10.0), "10 high along the CPlane Z");
        for v in &vertices[80..88] {
            assert!(
                ((v[0] - 1.0).hypot(v[1] - 2.0) - 2.0).abs() <= 1e-12,
                "{v:?}"
            );
        }
        typed(
            &mut a,
            "MeshTruncatedCone\nSolid=No\nVerticalFaces=1\nAroundFaces=6\n0,0,0\n3\n4\n1\n",
        );
        assert_eq!(last(&a), "Created MeshTruncatedCone2");
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let id = narwhal_host_document::Id(a.scene.doc.objects[1].id);
        assert_eq!(doc.mesh_face_counts(id).unwrap(), (0, 6), "no caps");
        typed(&mut a, "MeshTruncatedCone\nCapFaceStyle\n");
        assert!(
            last(&a).contains("the CapFaceStyle option is not implemented yet"),
            "{}",
            last(&a)
        );
    }

    #[test]
    fn clicking_an_option_segment_feeds_it() {
        let mut a = app();
        typed(&mut a, "Line\n");
        // "Start of line ( " is 16 mono characters.
        let x = ui::PAD_X + 16.0 * 7.0 + 20.0;
        let y = (H - ui::STATUS_H) as f64 - ui::PAD_Y - 5.0;
        a.click(x, y);
        assert!(a.prompt().contains("BothSides=Yes"), "{}", a.prompt());
        assert_eq!(a.scene.doc.objects.len(), 0);
    }

    #[test]
    fn object_snap_end_wins_and_tab_locks_direction() {
        let mut a = app();
        typed(&mut a, "Line\n1,1,0\n4,1,0\n");
        a.hud.toggle("osnap");
        typed(&mut a, "Line\n");
        let (x, y) = snap::project(a.scene.camera(), [4.0, 1.0, 0.0]).unwrap();
        a.cursor(x + 5.0, y + 4.0);
        assert_eq!(a.hud.marks.snap.map(|s| s.1), Some("End"));
        a.click(x + 5.0, y + 4.0);
        assert_eq!(a.runner.preview_points(), vec![[4.0, 1.0, 0.0]]);
        // Tab with nothing typed locks the direction toward the cursor.
        let (x, y) = snap::project(a.scene.camera(), [6.0, 3.0, 0.0]).unwrap();
        a.cursor(x, y);
        a.key(Key::Tab, 0, "");
        assert_eq!(last(&a), "Direction locked");
        click_at(&mut a, [8.0, 3.0, 0.0]);
        let (s, e) = line_of(&a, 1);
        assert_eq!(s, [4.0, 1.0, 0.0]);
        assert!(
            ((e[0] - 4.0) - (e[1] - 1.0)).abs() < 1e-9,
            "on the 45 degree ray: {e:?}"
        );
    }

    #[test]
    fn fillet_dynamic_yes_draws_live_preview_marks_and_cancels_cleanly() {
        let mut doc = Document::default();
        let l1 = crate::document::Object {
            id: [1; 16],
            color: [255, 255, 255, 255],
            geometry: Geometry::Curve(NurbsCurve {
                order: 2,
                knots: vec![0.0, 10.0],
                cvs: vec![10.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                rational: false,
            }),
        };
        let l2 = crate::document::Object {
            id: [2; 16],
            color: [255, 255, 255, 255],
            geometry: Geometry::Curve(NurbsCurve {
                order: 2,
                knots: vec![0.0, 10.0],
                cvs: vec![0.0, 0.0, 0.0, 1.0, 0.0, 10.0, 0.0, 1.0],
                rational: false,
            }),
        };
        let n1 = l1.id_string();
        let n2 = l2.id_string();
        doc.objects.push(l1);
        doc.objects.push(l2);

        let mut scene = Scene::new(doc, W as f64, ui::viewport_height(H) as f64);
        scene.maximize(true);
        scene
            .camera_mut()
            .zoom_extents([-10.0, -10.0, 0.0], [10.0, 10.0, 2.0]);
        let mut a = App::new(scene, Mode::Shaded, H);
        a.hud.encode(W, H, &mut mono).unwrap();

        typed(
            &mut a,
            &format!("Fillet\nDynamic=Yes\nRadius=2\n{n1}\n{n2}\n"),
        );
        assert!(
            a.prompt()
                .starts_with("Specify fillet radius, or pick two points <2.000>"),
            "{}",
            a.prompt()
        );
        let (x0, y0) = snap::project(a.scene.camera(), [1.0, 1.0, 0.0]).unwrap();
        assert!(
            a.pick_cursor(x0, y0),
            "StepKind::Distance enables crosshair"
        );
        // Typed Radius=2 preview is active even before cursor moves into viewport.
        assert!(
            a.hud.marks.preview.len() >= 64,
            "expected arc + trimmed preview segments, got {}",
            a.hud.marks.preview.len()
        );

        // Pick first radius point at (1, 1, 0), move cursor to (3.5, 1, 0) -> live preview updates.
        click_at(&mut a, [1.0, 1.0, 0.0]);
        assert!(a.prompt().starts_with("Second point for radius"));
        let (x2, y2) = snap::project(a.scene.camera(), [3.5, 1.0, 0.0]).unwrap();
        a.cursor(x2, y2);
        assert!(
            a.hud.marks.preview.len() >= 64,
            "expected live two-point arc + trimmed preview segments, got {}",
            a.hud.marks.preview.len()
        );
        assert_eq!(
            a.scene.doc.objects.len(),
            2,
            "preview must not mutate document"
        );

        // Escape cancels cleanly and clears preview marks.
        typed(&mut a, "\u{1b}");
        assert_eq!(
            (a.prompt().as_str(), last(&a).as_str()),
            ("Command:", "Fillet cancelled")
        );
        assert!(a.hud.marks.preview.is_empty());
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    #[test]
    fn autocomplete_tab_and_clipboard() {
        let mut a = app();
        typed(&mut a, "poi");
        assert_eq!(a.hud.completions.first().map(String::as_str), Some("Point"));
        a.key(Key::Tab, 0, "");
        assert!(
            a.prompt().starts_with("Location of point"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "\u{1b}");
        // Clipboard: copy the line, clear it, paste it back.
        typed(&mut a, "Line");
        a.key(Key::C, CTRL, "c");
        a.key(Key::Home, SHIFT, "");
        a.key(Key::BackSpace, 0, "");
        assert_eq!(a.hud.cmd.text(), "");
        a.key(Key::V, CTRL, "v");
        assert_eq!(a.hud.cmd.text(), "Line");
        // Unknown names say so (a refused catalog name says so too: `NATIVE_HOST_REFUSED`
        // is empty now, see refused_catalog_command_names_itself_and_changes_nothing).
        a.hud.cmd.clear(); // idle Esc keeps typed text, like today
        typed(&mut a, "Qqqzzz\n");
        assert_eq!(last(&a), "Unknown command: 'Qqqzzz'  (type Help)");
    }

    fn cvs(a: &App, k: usize) -> (usize, usize, bool) {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => (c.order, c.cvs.len() / 4, c.rational),
            g => panic!("not a curve: {g:?}"),
        }
    }

    #[test]
    fn circle_arc_rectangle_and_box_are_exact() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        assert_eq!(cvs(&a, 0), (3, 9, true));
        assert_eq!(last(&a), "Created Circle1 (r=2)");
        typed(&mut a, "Arc\n0,0,0\n2,0,0\n0,2,0\n");
        assert_eq!(
            cvs(&a, 1),
            (3, 3, true),
            "a quarter arc is one rational segment"
        );
        typed(&mut a, "Rectangle\n0,0,0\n3,2,0\n");
        assert_eq!(cvs(&a, 2), (2, 5, false));
        typed(&mut a, "Box\n0,0,0\n3,2,0\n4\n");
        match &a.scene.doc.objects[3].geometry {
            // With OCCT the box is an exact `box` recipe solid (6 PLANE faces).
            #[cfg(feature = "exact")]
            Geometry::Solid(s) => {
                let (lo, hi) = crate::exact::tight_bounds(s).unwrap();
                for (g, w) in lo.iter().chain(&hi).zip([0.0, 0.0, 0.0, 3.0, 2.0, 4.0]) {
                    assert!((g - w).abs() < 1e-9, "{lo:?} {hi:?}");
                }
            }
            #[cfg(not(feature = "exact"))]
            Geometry::Brep { faces, edges } => {
                assert_eq!((faces.len(), edges.len()), (6, 12));
                assert_eq!(
                    geom::bounds(&a.scene.doc.objects[3].geometry),
                    Some(([0.0; 3], [3.0, 2.0, 4.0]))
                );
            }
            g => panic!("{g:?}"),
        }
        assert!(!a.scene.shaded.triangles.is_empty(), "the box is displayed");
        // Each was one Undo record.
        for n in (0..4).rev() {
            a.key(Key::Z, CTRL, "z");
            assert_eq!(a.scene.doc.objects.len(), n);
        }
    }

    #[test]
    fn polyline_is_exact_degree_one_with_close_autoclose_preview_and_one_undo() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\nClose\n");
        assert_eq!(last(&a), "Created Polyline1 (4 pts, closed)");
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        assert_eq!((c.order, c.rational), (2, false));
        assert_eq!(c.knots, vec![0.0, 4.0, 7.0, 12.0], "chord-length knots");
        assert_eq!(
            &c.cvs[12..16],
            &[0.0, 0.0, 0.0, 1.0],
            "closed on the exact start"
        );
        // Clicks: the preview chains every placed point to the cursor, and clicking the
        // start again after three points autocloses.
        typed(&mut a, "Polyline\n");
        let at = |a: &App, p: P3| snap::project(a.scene.camera(), p).unwrap();
        for p in [[10.0, 0.0, 0.0], [14.0, 0.0, 0.0], [14.0, 3.0, 0.0]] {
            let (x, y) = at(&a, p);
            a.click(x, y);
        }
        assert_eq!(a.preview_shape([1.0, 1.0, 0.0]).len(), 4);
        let (x, y) = at(&a, [10.0, 0.0, 0.0]);
        a.click(x, y);
        assert_eq!(last(&a), "Created Polyline2 (4 pts, closed)");
        assert_eq!(a.runner.active_name(), None);
        let Geometry::Curve(c) = &a.scene.doc.objects[1].geometry else {
            panic!()
        };
        assert_eq!(c.cvs.len(), 16);
        assert_eq!(c.cvs[..4], c.cvs[12..16]);
        // One Undo record each.
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[cfg(feature = "exact")]
    pub(super) fn solid(a: &mut App, json: &str) -> String {
        let name = a
            .history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(json.into())),
            )
            .unwrap();
        a.scene.rebuild();
        name
    }

    #[cfg(feature = "exact")]
    fn hits_down(a: &App, x: f64, y: f64) -> bool {
        crate::pick::first_hit(&a.scene.shaded, [x, y, 50.0], [0.0, 0.0, -1.0]).is_some()
    }

    /// Exact OCCT solids display from their masters: trimmed faces keep the hole,
    /// isocurves are drawn, Move and BooleanDifference stay exact recipes (one Undo).
    #[cfg(feature = "exact")]
    #[test]
    fn exact_solids_display_with_holes_and_booleans_stay_exact() {
        let mut a = app();
        let bx = solid(&mut a, r#"{"kind":"box","dx":10,"dy":10,"dz":4}"#);
        let cyl = solid(
            &mut a,
            r#"{"kind":"cylinder","radius":2,"height":4,"xform":[1,0,0,5,0,1,0,5,0,0,1,0,0,0,0,1]}"#,
        );
        assert!(a.scene.exact.errors(&a.scene.doc).is_empty());
        assert!(
            hits_down(&a, 5.1, 5.2),
            "the cylinder fills the hole for now"
        );
        typed(&mut a, &format!("BooleanDifference\n{bx}\n\n{cyl}\n\n"));
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        // MEASURED defaults: DeleteInput=Yes removes the target, DeleteCutters=No keeps
        // the cutter.
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(a.scene.doc.objects[0].id_string(), cyl);
        typed(&mut a, &format!("Delete\n{cyl}\n\n"));
        let o = &a.scene.doc.objects[0];
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        assert!(j.contains("\"op\":\"DIFFERENCE\""), "{j}");
        let d = a.scene.exact.get(&o.id).unwrap();
        assert_eq!(d.faces.len(), 7);
        assert_eq!(d.faces.iter().filter(|f| f.surface_type == 1).count(), 1);
        // Today's wires: real edges, no isocurves (parity shade/kinds).
        assert!(!a.scene.wires.owner.is_empty() && a.scene.wires.owner.len() <= d.edges.len());
        assert!(
            !hits_down(&a, 5.1, 5.2),
            "a ray through the bore hits nothing"
        );
        assert!(hits_down(&a, 1.1, 1.2), "material is hit");
        // Exact Move: the whole drilled box (and its bore) moves 20 in x.
        let name = o.id_string();
        typed(&mut a, &format!("Move\n{name}\n\n0,0,0\n20,0,0\n"));
        assert!(!hits_down(&a, 1.1, 1.2));
        assert!(hits_down(&a, 21.1, 1.2));
        assert!(!hits_down(&a, 25.1, 5.2));
        // One Undo each: Move, Delete, then the Boolean (the target comes back).
        a.key(Key::Z, CTRL, "z");
        assert!(hits_down(&a, 1.1, 1.2));
        a.key(Key::Z, CTRL, "z");
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert!(hits_down(&a, 5.1, 5.2));
    }

    /// #1605: a view turned to a standard world view (SetView World Front, as the view
    /// menu and the AI link's narwhal_view do) draws on that view's plane: a Circle,
    /// Arc, Ellipse, Polygon, Rectangle or Box picked there lies in the world XZ plane,
    /// and the CPlane every other primitive (Cylinder, Cone, Sphere, Torus, Text) builds
    /// its frame from is the Front plane.
    #[test]
    fn picks_in_a_view_set_to_front_lie_in_the_front_plane() {
        for (cmd, picks, tail) in [
            ("Circle", vec![[1.0, 0.0, 2.0], [3.0, 0.0, 2.0]], ""),
            (
                "Arc",
                vec![[1.0, 0.0, 2.0], [3.0, 0.0, 2.0], [1.0, 0.0, 4.0]],
                "",
            ),
            (
                "Ellipse",
                vec![[1.0, 0.0, 2.0], [3.0, 0.0, 2.0], [1.0, 0.0, 3.0]],
                "",
            ),
            ("Polygon", vec![[1.0, 0.0, 2.0], [3.0, 0.0, 2.0]], ""),
            ("Rectangle", vec![[1.0, 0.0, 2.0], [3.0, 0.0, 4.0]], ""),
            ("Box", vec![[1.0, 0.0, 2.0], [3.0, 0.0, 4.0]], "5\n"),
        ] {
            let mut a = four_views();
            a.scene.active = 0; // the Top pane, turned to Front
            a.sync();
            typed(&mut a, "SetView World Front\n");
            assert_eq!(a.scene.views[0].name, "Front");
            assert_eq!(
                a.runner.cplane.z,
                [0.0, -1.0, 0.0],
                "{cmd}: the Front CPlane"
            );
            typed(&mut a, &format!("{cmd}\n"));
            for p in picks {
                let cam = a.scene.views[0].camera;
                let (x, y) = snap::project(&cam, p).unwrap();
                a.cursor(x, y);
                a.click(x, y);
            }
            typed(&mut a, tail);
            let o = a
                .scene
                .doc
                .objects
                .last()
                .unwrap_or_else(|| panic!("{cmd}: nothing made {:?}", a.hud.cmd.transcript()));
            let cvs: Vec<f64> = match &o.geometry {
                Geometry::Curve(c) => c.cvs.clone(),
                Geometry::Brep { faces, .. } => {
                    faces.iter().flat_map(|f| f.surface.cvs.clone()).collect()
                }
                // The exact build: the recipe box's eight corners through its xform.
                Geometry::Solid(crate::exact::Source::Recipe(j)) => {
                    let r: serde_json::Value = serde_json::from_str(j).unwrap();
                    let d = ["dx", "dy", "dz"].map(|k| r[k].as_f64().unwrap());
                    let m: Vec<f64> = r["xform"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_f64().unwrap())
                        .collect();
                    (0..8)
                        .flat_map(|i| {
                            let l = [0, 1, 2].map(|k| if i >> k & 1 == 1 { d[k] } else { 0.0 });
                            let w = |r: usize| {
                                m[4 * r] * l[0]
                                    + m[4 * r + 1] * l[1]
                                    + m[4 * r + 2] * l[2]
                                    + m[4 * r + 3]
                            };
                            [w(0), w(1), w(2), 1.0]
                        })
                        .collect()
                }
                other => panic!("{cmd}: {other:?}"),
            };
            // Curves: every control point on y = 0; the Box: its picked base on y = 0,
            // extruded along the Front CPlane's Z (world -Y) by the typed height.
            let ys: Vec<f64> = cvs.chunks(4).map(|h| h[1] / h[3]).collect();
            if cmd == "Box" {
                let (lo, hi) = ys
                    .iter()
                    .fold((f64::MAX, f64::MIN), |(l, h), y| (l.min(*y), h.max(*y)));
                assert!(lo.abs() < 1e-9 || hi.abs() < 1e-9, "{cmd}: {ys:?}");
                assert!(
                    ((hi - lo) - 5.0).abs() < 1e-9,
                    "{cmd}: height along Y {ys:?}"
                );
            } else {
                assert!(ys.iter().all(|y| y.abs() < 1e-9), "{cmd}: {ys:?}");
            }
        }
        // Perspective keeps the CPlane (help SetView: "the construction plane always stays").
        let mut a = four_views();
        a.scene.active = 2;
        a.sync();
        typed(&mut a, "SetView World Perspective\n");
        assert_eq!(a.scene.views[2].camera.cplane, crate::camera::CPLANE_FRONT);
    }

    /// SetView World <view> sets only the CPlane axes and keeps its origin: with the
    /// origin moved to (10,0,10), Top then a typed 1,2,3 lands at (11,2,13), and a
    /// Circle picked in a pane set to Front lies parallel to world XZ through y = 0 of
    /// the kept origin.
    #[test]
    fn set_view_world_keeps_the_cplane_origin() {
        let mut a = four_views();
        a.scene.active = 2;
        a.sync();
        a.scene.views[2].camera.cplane[0] = [10.0, 0.0, 10.0];
        a.sync_cplane();
        typed(&mut a, "SetView World Top\n");
        let c = a.scene.views[2].camera.cplane;
        assert_eq!(c[0], [10.0, 0.0, 10.0], "the origin is kept");
        assert_eq!(&c[1..], &crate::camera::CPLANE_TOP[1..], "Top axes");
        assert_eq!(a.runner.cplane.origin, [10.0, 0.0, 10.0]);
        typed(&mut a, "Point\n1,2,3\n");
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Point(p) => assert_eq!(*p, [11.0, 2.0, 13.0]),
            other => panic!("{other:?}"),
        }
        // Front through the kept origin (10,5,10): a picked Circle lies on y = 5.
        let mut a = four_views();
        a.scene.active = 0;
        a.sync();
        a.scene.views[0].camera.cplane[0] = [10.0, 5.0, 10.0];
        a.sync_cplane();
        typed(&mut a, "SetView World Front\n");
        assert_eq!(a.runner.cplane.origin, [10.0, 5.0, 10.0]);
        assert_eq!(a.runner.cplane.z, [0.0, -1.0, 0.0]);
        typed(&mut a, "Circle\n");
        for p in [[11.0, 5.0, 12.0], [13.0, 5.0, 12.0]] {
            let cam = a.scene.views[0].camera;
            let (x, y) = snap::project(&cam, p).unwrap();
            a.cursor(x, y);
            a.click(x, y);
        }
        let Geometry::Curve(c) = &a.scene.doc.objects.last().unwrap().geometry else {
            panic!("no circle {:?}", a.hud.cmd.transcript())
        };
        assert!(
            c.cvs.chunks(4).all(|h| (h[1] / h[3] - 5.0).abs() < 1e-9),
            "{:?}",
            c.cvs
        );
    }

    pub(super) fn four_views() -> App {
        let mut a = app();
        typed(&mut a, "MaxViewport\n");
        assert!(!a.scene.maximized);
        for v in &mut a.scene.views {
            v.camera
                .zoom_extents([-10.0, -10.0, -10.0], [10.0, 10.0, 10.0]);
        }
        a.sync();
        a
    }

    #[test]
    fn four_views_are_top_perspective_front_right_with_parallel_projections() {
        let a = four_views();
        let s = &a.scene;
        let names: Vec<&str> = s.views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["Top", "Perspective", "Front", "Right"]);
        let parallel: Vec<bool> = s.views.iter().map(|v| v.camera.parallel).collect();
        assert_eq!(parallel, [true, false, true, true]);
        // A 2x2 grid of the viewport area: Top top-left, Right bottom-right.
        let (w, h) = (W as f64, ui::viewport_height(H) as f64);
        let top = &s.views[0].camera;
        let right = &s.views[3].camera;
        assert_eq!((top.x0, top.y0), (0.0, 0.0));
        assert!((right.x0 + right.width - w).abs() < 1e-9);
        assert!((right.y0 + right.height - h).abs() < 1e-9);
        assert!(top.width < w / 2.0 && top.height < h / 2.0);
        assert_eq!(s.view_at(right.x0 + 5.0, right.y0 + 5.0), Some(3));
        // Perspective is top-right, Front bottom-left.
        let (persp, front) = (&s.views[1].camera, &s.views[2].camera);
        assert!(persp.x0 > top.x0 && persp.y0 == top.y0);
        assert!(front.x0 == top.x0 && front.y0 > top.y0);
        // Parallel: points along the view direction land on the same pixel.
        let p0 = snap::project(top, [3.0, 2.0, -5.0]).unwrap();
        let p1 = snap::project(top, [3.0, 2.0, 7.0]).unwrap();
        assert!((p0.0 - p1.0).abs() < 1e-9 && (p0.1 - p1.1).abs() < 1e-9);
        let persp = &s.views[1].camera;
        let q0 = snap::project(persp, [3.0, 2.0, -5.0]).unwrap();
        let q1 = snap::project(persp, [3.0, 2.0, 7.0]).unwrap();
        assert!(
            (q0.0 - q1.0).hypot(q0.1 - q1.1) > 1.0,
            "perspective is not parallel"
        );
        // Titles are drawn per view, the active one (Perspective) highlighted.
        assert_eq!(a.hud.marks.views.len(), 4);
        assert_eq!(a.hud.marks.active_view, Some(1));
    }

    #[test]
    fn the_rubber_band_is_drawn_in_every_view_clipped_to_it() {
        let mut a = four_views();
        // Zoom the Front view far in so the band runs past its edges.
        a.scene.views[2].camera.distance /= 20.0;
        typed(&mut a, "Line\n-8,0,-8\n");
        let top = a.scene.views[0].camera;
        a.cursor(top.x0 + top.width * 0.9, top.y0 + top.height * 0.9);
        let segs = &a.hud.marks.preview;
        assert!(segs.len() >= 2, "drawn in several views: {}", segs.len());
        for [p, q] in segs {
            let inside = a.scene.views.iter().any(|v| {
                let c = &v.camera;
                let ok = |(x, y): (f64, f64)| {
                    x >= c.x0 - 1e-9
                        && x <= c.x0 + c.width + 1e-9
                        && y >= c.y0 - 1e-9
                        && y <= c.y0 + c.height + 1e-9
                };
                ok(*p) && ok(*q)
            });
            assert!(inside, "segment {p:?}-{q:?} leaves its view");
        }
    }

    #[test]
    fn clicks_activate_views_and_pick_on_each_views_construction_plane() {
        let mut a = four_views();
        // A click in the Front view activates it and picks on world XZ.
        let front = a.scene.views[2].camera;
        let (x, y) = snap::project(&front, [2.0, 0.0, 3.0]).unwrap();
        typed(&mut a, "Point\n");
        a.click(x, y);
        assert_eq!(a.scene.active, 2);
        let Geometry::Point(p) = a.scene.doc.objects[0].geometry else {
            panic!()
        };
        assert!(
            (p[0] - 2.0).abs() < 1e-6 && p[1].abs() < 1e-9 && (p[2] - 3.0).abs() < 1e-6,
            "{p:?}"
        );
        // Typed coordinates are CPlane coordinates of the active (Front) view.
        typed(&mut a, "Point\n1,2,0\n");
        let Geometry::Point(q) = a.scene.doc.objects[1].geometry else {
            panic!()
        };
        assert_eq!(q, [1.0, 0.0, 2.0]);
        // A click in the Right view activates it and selects the point there.
        let right = a.scene.views[3].camera;
        let (x, y) = snap::project(&right, p).unwrap();
        a.click(x, y);
        assert_eq!(a.scene.active, 3);
        // Both points are within the 6 px aperture in Right: the "Choose object" menu
        // (host_select), nearest first; confirming its row selects.
        let (at, rows) = a.hud.choose_popup.clone().expect("ambiguous: menu");
        assert_eq!(rows, ["Point 1", "Point 2"]);
        assert!(
            a.scene.selected.is_empty(),
            "nothing changes until a row is confirmed"
        );
        let r = narwhal_ui_core::layer_popup::menu_row(at, 0);
        a.click(r[0] + 5.0, r[1] + r[3] / 2.0);
        assert_eq!(
            a.scene.selected,
            vec![0],
            "the Front-made point picked in Right"
        );
        // ...and picks new points on world YZ.
        typed(&mut a, "Point\n");
        a.click(right.x0 + right.width * 0.3, right.y0 + right.height * 0.4);
        let Geometry::Point(r) = a.scene.doc.objects[2].geometry else {
            panic!()
        };
        assert_eq!(r[0], 0.0, "{r:?}");
        assert!(r[1] != 0.0 && r[2] != 0.0, "{r:?}");
    }

    #[test]
    fn max_viewport_four_view_and_set_view_commands() {
        let mut a = four_views();
        let top = a.scene.views[0].camera;
        a.click(top.x0 + 10.0, top.y0 + 10.0);
        assert_eq!(a.scene.active, 0);
        typed(&mut a, "MaxViewport\n");
        assert!(a.scene.maximized);
        assert_eq!(a.scene.visible_views(), vec![0]);
        assert_eq!(a.scene.camera().width, W as f64);
        assert_eq!(a.hud.marks.views.len(), 1);
        a.toggle_maximize();
        assert!(!a.scene.maximized);
        // OneView (#1755): the Perspective view maximized; Enabled=No brings the others
        // back with the views unchanged (the CPlane snapping is tested in `one_view`).
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera.rotation).collect();
        typed(&mut a, "OneView\n\n");
        assert!(a.scene.maximized);
        assert_eq!(a.scene.visible_views(), vec![1], "the Perspective view");
        typed(&mut a, "OneView Enabled=No\n");
        assert!(!a.scene.maximized);
        assert_eq!(a.scene.visible_views().len(), 4);
        let after: Vec<_> = a.scene.views.iter().map(|v| v.camera.rotation).collect();
        assert_eq!(before, after);
        // SetView changes direction and projection, keeps the CPlane, renames the view.
        let front = a.scene.views[2].camera;
        a.click(front.x0 + 10.0, front.y0 + 10.0);
        typed(&mut a, "SetView World Perspective\n");
        let v = &a.scene.views[2];
        assert_eq!(v.name, "Perspective");
        assert!(!v.camera.parallel);
        assert_eq!(
            v.camera.cplane,
            crate::camera::CPLANE_FRONT,
            "the CPlane stays"
        );
        // Bottom/Back/Left: parallel views from the opposite side, with their world CPlanes.
        let near = |a: [f64; 3], b: [f64; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3);
        for (name, right, up, eye) in [
            (
                "Bottom",
                [1.0, 0.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, 0.0, -1.0],
            ),
            ("Back", [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
            ("Left", [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [-1.0, 0.0, 0.0]),
        ] {
            typed(&mut a, &format!("SetView World {name}\n"));
            let v = &a.scene.views[2];
            assert_eq!(v.name, name);
            assert!(v.camera.parallel, "{name} is parallel");
            // #1605: a world standard view takes that world CPlane.
            let world = cplane::WORLD.iter().find(|(n, _)| *n == name).unwrap().1;
            assert_eq!(v.camera.cplane, world, "{name}");
            let [r, u, e] = v.camera.view_axes();
            assert!(
                near(r, right) && near(u, up) && near(e, eye),
                "{name}: {r:?} {u:?} {e:?}"
            );
        }
        typed(&mut a, "SetView TwoPointPerspective\n");
        assert!(
            last(&a).contains("TwoPointPerspective is not implemented"),
            "{}",
            last(&a)
        );
        // World Bottom / Back / Left: parallel, looking along +Z / -Y / +X, with the
        // screen's right along +X / -X / -Y; each takes its world CPlane (#1605).
        for (name, fwd, right) in [
            ("Bottom", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            ("Back", [0.0, -1.0, 0.0], [-1.0, 0.0, 0.0]),
            ("Left", [1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
        ] {
            typed(&mut a, &format!("SetView World {name}\n"));
            let v = &a.scene.views[2];
            assert_eq!(v.name, name);
            assert!(v.camera.parallel, "{name}");
            // #1605: a world standard view takes that world CPlane.
            let world = cplane::WORLD.iter().find(|(n, _)| *n == name).unwrap().1;
            assert_eq!(v.camera.cplane, world, "{name}");
            let (f, r) = (v.camera.forward(), v.camera.view_axes()[0]);
            for k in 0..3 {
                assert!((f[k] - fwd[k]).abs() < 1e-9, "{name} forward {f:?}");
                assert!((r[k] - right[k]).abs() < 1e-9, "{name} right {r:?}");
            }
        }
        // 4View (not maximized) restores the default angles, projections and CPlanes.
        a.scene.views[2].camera.orbit(30.0, 10.0);
        typed(&mut a, "4View\n");
        let names: Vec<&str> = a.scene.views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["Top", "Perspective", "Front", "Right"]);
        assert_eq!(a.scene.views[0].camera.rotation, crate::camera::VIEW_TOP);
        assert!(a.scene.views[0].camera.parallel);
        assert_eq!(a.scene.views[2].camera.cplane, crate::camera::CPLANE_FRONT);
        let n = |q: [f64; 4]| q.iter().map(|c| c * c).sum::<f64>().sqrt();
        let f = crate::camera::VIEW_FRONT;
        let r = a.scene.views[2].camera.rotation;
        assert!((0..4).all(|i| (r[i] - f[i] / n(f)).abs() < 1e-12));
        // 4View while maximized first shows the four views again.
        typed(&mut a, "MaxViewport\n4View\n");
        assert!(!a.scene.maximized);
        // 3View (NEW): three panes, Perspective active.
        typed(&mut a, "MaxViewport\n3View\n");
        assert!(!a.scene.maximized);
        assert_eq!(a.scene.rects, crate::layout::three());
        assert!(!a.scene.camera().parallel);
    }

    #[test]
    fn point_picking_and_selection_modifiers() {
        let mut a = app();
        // The Gumball (on by default) would take presses near the selection.
        a.hud.toggle("gumball");
        typed(&mut a, "Point\n1,1,0\nPoint\n-4,3,0\n");
        let at = |a: &App, p: P3| snap::project(a.scene.camera(), p).unwrap();
        let (x, y) = at(&a, [1.0, 1.0, 0.0]);
        a.click(x + 3.0, y - 2.0);
        assert_eq!(a.scene.selected, vec![0]);
        // MEASURED (the Blender host): a selected point object's marker keeps the
        // POINT colour; selection does not recolour point markers.
        assert_eq!(a.hud.marks.points[0].1, crate::ui::token("POINT"));
        let (x2, y2) = at(&a, [-4.0, 3.0, 0.0]);
        a.click_with(x2, y2, true, false);
        assert_eq!(a.scene.selected, vec![0, 1]);
        a.click_with(x, y, false, true);
        assert_eq!(a.scene.selected, vec![1]);
        let (ex, ey) = at(&a, [8.0, -8.0, 0.0]);
        a.click(ex, ey);
        assert!(a.scene.selected.is_empty());
    }

    #[test]
    fn delete_move_and_copy_with_exact_transforms_and_one_undo_each() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n2,0,0\n");
        let (x, y) = snap::project(a.scene.camera(), [1.0, 0.0, 0.0]).unwrap();
        a.click(x, y);
        assert_eq!(a.scene.selected, vec![0]);
        // Move: Enter at FROM uses the bounding-box centre (1,0,0).
        typed(&mut a, "Move\n\n4,3,0\n");
        assert_eq!(last(&a), "Moved 1 object(s)");
        assert_eq!(line_of(&a, 0), ([3.0, 3.0, 0.0], [5.0, 3.0, 0.0]));
        a.key(Key::Z, CTRL, "z");
        assert_eq!(line_of(&a, 0), ([0.0; 3], [2.0, 0.0, 0.0]));
        // Copy twice, one record.
        a.click(x, y);
        typed(&mut a, "Copy\n0,0,0\n0,1,0\n0,2,0\n\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
        assert!(
            last(&a).starts_with("Created 2 copy(ies): "),
            "{}",
            last(&a)
        );
        assert_eq!(line_of(&a, 2), ([0.0, 2.0, 0.0], [2.0, 2.0, 0.0]));
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.doc.objects.len(), 1);
        // Delete by picking inside the command, then Enter.
        typed(&mut a, "Delete\n");
        assert!(a.prompt().starts_with("Select objects to delete"));
        a.click(x, y);
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Deleted 1 object(s)");
        assert!(a.scene.doc.objects.is_empty());
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.doc.objects.len(), 1);
        // Delete with a preselection acts at once.
        a.click(x, y);
        typed(&mut a, "Delete\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    #[test]
    fn snap_markers_and_point_marks_are_depth_tested_in_shaded_mode() {
        let mut a = app();
        typed(&mut a, "Point\n0,0,5\nBox\n-6,-6,0\n6,6,0\n10\n");
        a.hud.toggle("osnap");
        typed(&mut a, "Line\n");
        let (x, y) = snap::project(a.scene.camera(), [0.0, 0.0, 5.0]).unwrap();
        a.cursor(x, y);
        assert_eq!(a.hud.marks.snap, None, "the point inside the box is hidden");
        assert!(a.hud.marks.points.is_empty());
        typed(&mut a, "\u{1b}SetDisplayMode Wireframe\nLine\n");
        a.cursor(x, y);
        assert_eq!(a.hud.marks.snap.map(|s| s.1), Some("Point"));
        assert_eq!(a.hud.marks.points.len(), 1);
    }

    /// The chrome around the viewports: its viewport region holds the views, a menu
    /// opens and Escape closes it, a toolbar button for a native command runs it,
    /// one for anything else says it is not implemented, and clicks on the chrome never
    /// reach the viewport.
    #[test]
    fn the_osnap_panel_row_toggles_the_mode() {
        let (w, h) = (1920u32, 1048u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.sync();
        a.hud.encode(w, h, &mut mono).unwrap();
        let near = narwhal_host_snaps::Mode::Near;
        let k = crate::ui::osnap_rows(&a.osnap)
            .iter()
            .position(|r| r.0 == "Near")
            .unwrap();
        let r = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&narwhal_host_chrome::Target::OsnapRow(k))
            .expect("the Near row is drawn");
        let before = a.osnap.enabled.contains(near);
        a.click((r[0] + r[2]) / 2.0, h as f64 - (r[1] + r[3]) / 2.0);
        assert_eq!(a.osnap.enabled.contains(near), !before);
        assert!(
            a.hud.osnap_popup.is_none(),
            "the panel does not open the popup"
        );
        let row = a.hud.chrome_state.osnap.iter().find(|r| r.2 == k).unwrap();
        assert_eq!(row.1, !before, "the panel shows the new state");
    }

    /// QA osnap_toggles (real pointer): Near, Int, then End clicked in turn through the
    /// window's event route (move, press, release, a frame between) each flip once.
    #[test]
    fn osnap_panel_rows_clicked_in_turn_each_toggle() {
        let (w, h) = (1920u32, 1200u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.sync();
        a.hud.encode(w, h, &mut mono).unwrap();
        for name in ["Near", "Int", "End"] {
            let k = crate::ui::osnap_rows(&a.osnap)
                .iter()
                .position(|r| r.0 == name)
                .unwrap();
            let mode = narwhal_host_snaps::Mode::ALL[k];
            let r = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&narwhal_host_chrome::Target::OsnapRow(k))
                .expect("the row is drawn");
            let (x, y) = ((r[0] + r[2]) / 2.0, h as f64 - (r[1] + r[3]) / 2.0);
            let before = a.osnap.enabled.contains(mode);
            a.cursor(x, y);
            a.hud.encode(w, h, &mut mono).unwrap();
            a.press_with(x, y, false, false);
            a.hud.encode(w, h, &mut mono).unwrap();
            a.release(x, y);
            a.hud.encode(w, h, &mut mono).unwrap();
            assert_eq!(a.osnap.enabled.contains(mode), !before, "{name} toggled");
        }
    }

    /// A click that changes a preference never waits for the disk (the file is synced
    /// to disk on every write). Here the settings lock is held for 1.5 s (as a slow
    /// disk holds the write); the click still returns at once, and the new state is in
    /// the file once the writer catches up.
    #[test]
    fn an_osnap_click_does_not_wait_for_the_preferences_file() {
        let (w, h) = (1920u32, 1200u32);
        let dir = std::env::temp_dir().join(format!("nh-prefs-slow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("preferences.json");
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.prefs_path = Some(file.clone());
        a.sync();
        a.save_prefs().unwrap();
        a.hud.encode(w, h, &mut mono).unwrap();
        let k = crate::ui::osnap_rows(&a.osnap)
            .iter()
            .position(|r| r.0 == "End")
            .unwrap();
        let end = narwhal_host_snaps::Mode::ALL[k];
        let r = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&narwhal_host_chrome::Target::OsnapRow(k))
            .unwrap();
        let (x, y) = ((r[0] + r[2]) / 2.0, h as f64 - (r[1] + r[3]) / 2.0);
        let before = a.osnap.enabled.contains(end);
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let slow = std::thread::spawn({
            let file = dir.join("other.json");
            move || {
                crate::prefs::update(&file, |_| {
                    held_tx.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                })
                .unwrap();
            }
        });
        held_rx.recv().unwrap();
        let t = std::time::Instant::now();
        a.click(x, y);
        let took = t.elapsed();
        assert_eq!(a.osnap.enabled.contains(end), !before);
        assert!(
            took.as_millis() < 500,
            "the click waited {took:?} for the disk"
        );
        slow.join().unwrap();
        a.save_prefs().unwrap();
        assert_eq!(
            crate::prefs::load(&file).osnap_modes.contains(end),
            !before,
            "written once the disk is free"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// MEASURED native-mouse-qa #6: a menu title pressed right after a viewport click
    /// opened nothing and printed "call_menu: not implemented". Real route: press_with +
    /// release, as winit delivers them.
    #[test]
    fn a_title_click_after_a_viewport_click_opens_the_menu() {
        use narwhal_host_chrome::Target;
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.encode(w, h, &mut mono).unwrap();
        let [vx, vy, vw, vh] = a.scene.area;
        let (cx, cy) = (vx + vw * 0.3, vy + vh * 0.3);
        a.cursor(cx, cy);
        a.press_with(cx, cy, false, false);
        a.release(cx, cy);
        a.hud.encode(w, h, &mut mono).unwrap();
        let q = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&Target::MenuTitle(2))
            .unwrap();
        let (tx, ty) = ((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        a.cursor(tx, ty);
        a.press_with(tx, ty, false, false);
        a.release(tx, ty);
        a.hud.encode(w, h, &mut mono).unwrap();
        let t = a.hud.cmd.transcript().to_vec();
        assert!(!t.iter().any(|l| l.contains("call_menu")), "{t:?}");
        assert_eq!(
            a.hud.chrome.as_ref().unwrap().open_menu(),
            Some(&[2usize][..]),
            "{t:?}"
        );
    }

    /// Surface > Plane Through Points and Transform > Distribute are in the menus and
    /// run the host's commands (today's app registers both; ui_core adds their rows only
    /// for a registered key).
    #[test]
    fn plane_through_points_and_distribute_are_on_the_menus() {
        use narwhal_host_chrome::content::MenuRow;
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        fn find(rows: &[MenuRow], key: &str) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == key => Some(*enabled),
                MenuRow::Submenu { rows, .. } => find(rows, key),
                _ => None,
            })
        }
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        let menu = |t: &str| &menus.iter().find(|(n, _)| n == t).unwrap().1;
        assert_eq!(find(menu("Surface"), "planethroughpt"), Some(true));
        assert_eq!(find(menu("Transform"), "distribute"), Some(true));
        // Prompts are on the prompt line, not history lines.
        let last = |a: &App| match a.prompt().as_str() {
            "Command:" => a.hud.cmd.transcript().last().cloned().unwrap_or_default(),
            p => p.to_string(),
        };
        a.run_chrome_command("distribute");
        assert!(
            last(&a).starts_with("Select objects to distribute"),
            "{}",
            last(&a)
        );
        a.key(Key::Esc, 0, "");
        a.run_chrome_command("planethroughpt");
        assert!(
            last(&a).starts_with("Select three or more point objects"),
            "{}",
            last(&a)
        );
    }

    /// The host's key route with a menubar menu open (Blender menus are modal): arrows,
    /// Enter and the underlined letters drive the menu; other keys never reach the
    /// command line; Escape still closes it.
    #[test]
    fn an_open_menu_owns_the_keyboard() {
        use narwhal_host_chrome::Target;
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.encode(w, h, &mut mono).unwrap();
        let open = |a: &App| {
            a.hud
                .chrome
                .as_ref()
                .unwrap()
                .open_menu()
                .map(<[usize]>::to_vec)
        };
        let q = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&Target::MenuTitle(0))
            .unwrap();
        a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        a.hud.encode(w, h, &mut mono).unwrap();
        assert_eq!(open(&a), Some(vec![0]));
        // A letter that is no row's accelerator is swallowed, not typed.
        a.key(Key::Other, 0, "z");
        assert_eq!(a.hud.cmd.text(), "");
        assert_eq!(open(&a), Some(vec![0]));
        // MEASURED today (run9 popups/menubar_close 04, Blender `ui_handle_menu_event`):
        // Right on a plain row stays on File; Left closes a top-level menu.
        a.key(Key::Down, 0, "");
        a.key(Key::Right, 0, "");
        assert_eq!(open(&a), Some(vec![0]));
        a.key(Key::Left, 0, "");
        assert_eq!(open(&a), None);
        a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        assert_eq!(open(&a), Some(vec![0]));
        // "v" runs Save Small (unbuilt): the menu closes and says so.
        a.key(Key::Other, 0, "v");
        assert_eq!(open(&a), None);
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("not implemented")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        // With the menu closed, letters type again.
        a.key(Key::Other, 0, "z");
        assert_eq!(a.hud.cmd.text(), "z");
    }

    /// #15: a window resize keeps every view centred on its target, as today's does
    /// (MEASURED: today at 1920 x 1048 -> 1400 x 900 keeps the world origin at the Top
    /// pane's centre), and the zoom follows the pane's larger side (Blender's viewfac).
    #[test]
    fn views_stay_centred_on_window_resize() {
        let mut a = App::new(
            Scene::new(Document::default(), 10.0, 10.0),
            Mode::Shaded,
            1048,
        );
        a.width = 1920;
        a.enable_chrome().unwrap();
        a.resize(1920, 1048);
        let before: Vec<(f64, [f64; 3])> = a
            .scene
            .views
            .iter()
            .map(|v| {
                let c = &v.camera;
                (c.pixels_per_unit() / c.region().2, c.target)
            })
            .collect();
        for (w, h) in [(1400u32, 900u32), (2560, 1348), (1920, 1048)] {
            a.resize(w, h);
            for (v, (k, target)) in a.scene.views.iter().zip(&before) {
                let c = &v.camera;
                assert_eq!(&c.target, target, "{}: the target stays", v.name);
                // The ray through the pane's centre (today's region centre, see
                // `Camera::region`) passes through the target.
                let (rdx, rdy, _) = c.region();
                let (o, d) = c.ray(c.x0 + c.width / 2.0 + rdx, c.y0 + c.height / 2.0 + rdy);
                let t = [0, 1, 2]
                    .map(|i| (target[i] - o[i]) * d[i])
                    .iter()
                    .sum::<f64>();
                let miss = [0, 1, 2].map(|i| o[i] + d[i] * t - target[i]);
                assert!(
                    miss.iter().all(|m| m.abs() < 1e-6),
                    "{} at {w}x{h}: centre misses the target by {miss:?}",
                    v.name
                );
                let k2 = c.pixels_per_unit() / c.region().2;
                assert!(
                    (k2 - k).abs() < 1e-9 * k.abs(),
                    "{}: zoom follows max(w, h)",
                    v.name
                );
            }
        }
    }

    /// #15: every pane edge, gap and title chip where today's app draws them, MEASURED
    /// on fresh captures of today's app at 1920 x 1048 (scale 1) and 2560 x 1348 (1.3):
    /// outer pane edges (outline included) `[x0, y0, x1, y1)`, y down.
    /// Parity frame/pick (1920 x 1200 and 2560 x 1348): the same window pixel in the
    /// default Top view picks the world point today's app picks (MEASURED, its console).
    #[test]
    fn the_same_pixel_picks_todays_world_point_in_top() {
        let frame = |w: u32, h: u32, s: f64| {
            let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
            a.width = w;
            a.hud.chrome_state.scale = s;
            // Today's app has the standard layout (ours is compact by default, #1815).
            a.hud.chrome_state.compact = false;
            a.hud.chrome_state.toolbar_labels = true;
            a.enable_chrome().unwrap();
            a.resize(w, h);
            a.hud.encode(w, h, &mut mono).unwrap();
            a
        };
        let check = |a: &App, px: f64, py: f64, want: [f64; 2]| {
            let views = &a.scene.views;
            let cam = &views.iter().find(|v| v.name == "Top").unwrap().camera;
            let p = crate::snap::plane_point(cam, px, py).unwrap();
            assert!(
                (p[0] - want[0]).abs() < 2e-3 && (p[1] - want[1]).abs() < 2e-3,
                "pixel ({px}, {py}): {p:?}, today {want:?}"
            );
        };
        let a = frame(1920, 1200, 1.0);
        check(&a, 300.0, 300.0, [-12.330276489257812, 7.398165225982666]);
        check(&a, 700.0, 550.0, [11.728799819946289, -7.638756275177002]);
        let a = frame(2560, 1348, 1.3);
        check(&a, 400.0, 400.0, [-12.199649810791016, 4.297857761383057]);
        check(&a, 1000.0, 700.0, [14.661964416503906, -9.13294792175293]);
    }

    #[test]
    fn panes_and_titles_sit_where_todays_app_draws_them() {
        let frame = |w: u32, h: u32, s: f64| {
            let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
            a.width = w;
            a.hud.chrome_state.scale = s;
            // Today's app has the standard layout (ours is compact by default, #1815).
            a.hud.chrome_state.compact = false;
            a.hud.chrome_state.toolbar_labels = true;
            a.enable_chrome().unwrap();
            a.resize(w, h);
            a.hud.encode(w, h, &mut mono).unwrap();
            a
        };
        let pane = |a: &App, name: &str| {
            let c = &a
                .scene
                .views
                .iter()
                .find(|v| v.name == name)
                .unwrap()
                .camera;
            [c.x0, c.y0, c.x0 + c.width, c.y0 + c.height].map(|v| v.round())
        };
        let a = frame(1920, 1048, 1.0);
        assert_eq!(pane(&a, "Top"), [129.0, 180.0, 881.0, 592.0]);
        assert_eq!(pane(&a, "Perspective"), [886.0, 180.0, 1637.0, 592.0]);
        assert_eq!(pane(&a, "Front"), [129.0, 597.0, 881.0, 1010.0]);
        assert_eq!(pane(&a, "Right"), [886.0, 597.0, 1637.0, 1010.0]);
        let chip = |a: &App, name: &str| {
            let i = a
                .hud
                .marks
                .views
                .iter()
                .position(|(_, n)| n == name)
                .unwrap();
            a.hud.view_chrome(i).unwrap().chip.map(|v| v.round())
        };
        // Title chips: 10 px in from Blender's region (1 px outside the outline), as tall
        // as the label's glyphs plus the pads -- "Top" 24 px, "Front" 21 px.
        let top = chip(&a, "Top");
        assert_eq!([top[0], top[1], top[3]], [134.0, 189.0, 213.0]);
        let front = chip(&a, "Front");
        assert_eq!([front[0], front[1], front[3]], [134.0, 606.0, 627.0]);
        let a = frame(2560, 1348, 1.3);
        assert_eq!(pane(&a, "Top"), [167.0, 232.0, 1178.0, 762.0]);
        assert_eq!(pane(&a, "Right"), [1183.0, 767.0, 2193.0, 1299.0]);
        let top = chip(&a, "Top");
        assert_eq!([top[0], top[1], top[3]], [174.0, 244.0, 275.0]);
    }

    #[test]
    fn chrome_regions_menus_and_toolbar_buttons_drive_the_host() {
        use narwhal_host_chrome::Target;
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.encode(w, h, &mut mono).unwrap();
        let r = narwhal_host_chrome::Chrome::regions_state(w, h, &a.hud.chrome_state);
        // MEASURED: the dark band is 35 px of design.STATUS_H 37 (Blender's area edge).
        assert_eq!(r.status[3] - r.status[1], 35.0);
        assert_eq!(r.console[3] - r.console[1], 75.0);
        let v = r.viewport;
        // Today's panes stand PANE_GAP inside the side panels, PANE_GAP_BOTTOM above
        // the status bar.
        // MEASURED: 5 px left, 3 px right, 3 px above the status bar, at every scale.
        assert_eq!(
            a.scene.area,
            [
                v[0] + 5.0,
                h as f64 - v[3],
                v[2] - v[0] - 8.0,
                v[3] - v[1] - 3.0
            ]
        );
        assert!(
            a.scene.area[0] > 0.0,
            "the left toolbar is beside the viewports"
        );
        // List rect -> window centre.
        let at = |a: &App, t: &Target| {
            let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(t).unwrap();
            ((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0)
        };
        let (x, y) = at(&a, &Target::MenuTitle(0));
        a.click(x, y);
        a.hud.encode(w, h, &mut mono).unwrap();
        assert!(a.hud.chrome.as_ref().unwrap().open_menu().is_some());
        a.key(Key::Esc, 0, "");
        assert!(a.hud.chrome.as_ref().unwrap().open_menu().is_none());
        a.hud.encode(w, h, &mut mono).unwrap();

        let find = |a: &App, want: &dyn Fn(&str) -> bool| {
            let c = a.hud.chrome.as_ref().unwrap();
            c.toolbar_tabs().iter().find_map(|(tab, buttons)| {
                buttons
                    .iter()
                    .position(|b| b.command.as_deref().is_some_and(want))
                    .map(|i| (tab.clone(), i))
            })
        };
        let press = |a: &mut App, (tab, i): (String, usize)| {
            let (x, y) = at(a, &Target::Category(tab));
            a.click(x, y);
            a.hud.encode(w, h, &mut mono).unwrap();
            // A long category scrolls its tool grid (ui.py `_tool_scroll`): wheel down
            // over the grid until the button is drawn.
            for _ in 0..200 {
                if a.hud
                    .chrome
                    .as_ref()
                    .unwrap()
                    .frame()
                    .rect_of(&Target::Tool(i))
                    .is_some()
                {
                    break;
                }
                let k = (0..i)
                    .rev()
                    .find(|k| {
                        let c = a.hud.chrome.as_ref().unwrap();
                        c.frame().rect_of(&Target::Tool(*k)).is_some()
                    })
                    .expect("a drawn tool in the grid");
                let (x, y) = at(a, &Target::Tool(k));
                let wheel = narwhal_host_chrome::Input::Wheel { x, y, down: true };
                a.chrome_input(wheel);
                a.hud.encode(w, h, &mut mono).unwrap();
            }
            let (x, y) = at(a, &Target::Tool(i));
            a.click(x, y);
            a.hud.encode(w, h, &mut mono).unwrap();
        };
        let mv = find(&a, &|c| c == "move").expect("a Move button");
        press(&mut a, mv);
        assert_eq!(a.runner.active_name(), Some("Move"));
        a.key(Key::Esc, 0, "");
        assert_eq!(a.runner.active_name(), None);
        let other = find(&a, &|c| c == "twist").expect("a Twist button");
        press(&mut a, other);
        assert_eq!(a.runner.active_name(), None);
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                // MEASURED ui.py NarwhalToolbarButton: "<button text> is not implemented yet".
                .any(|l| l == "Twist is not implemented yet"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(a.scene.doc.objects.is_empty() && a.scene.selected.is_empty());
        // A host view command from the toolbar: 4View after MaxViewport restores four.
        a.scene.maximize(true);
        let four = find(&a, &|c| c == "4view").expect("a 4View button");
        press(&mut a, four);
        assert!(!a.scene.maximized);
        // A toolbar macro answers the command (`'_SetView _World _Top`): the Set View
        // tab's Top view button sets Top, it does not stop at SetView's prompt.
        let tab = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .toolbar_tabs()
            .iter()
            .find(|(t, _)| t == "Set View")
            .map(|(_, b)| b.iter().position(|b| b.text == "Top view").unwrap())
            .unwrap();
        a.scene.views[a.scene.active].name = "Perspective".into();
        press(&mut a, ("Set View".into(), tab));
        assert_eq!(
            a.scene.views[a.scene.active].name,
            "Top",
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    /// Open and Save go through the authoritative document (narwhal_host_document):
    /// new curves and Moves of breps read from the file are stored exactly, Undo steps
    /// the authority with the display cache, what cannot be stored is refused with
    /// nothing changed, and a missing path is refused by name.
    #[test]
    fn open_and_save_go_through_the_authoritative_document() {
        use narwhal_host_document as hd;
        let dir = std::env::temp_dir().join(format!("nw-host-authority-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, out) = (dir.join("in.3dm"), dir.join("out.3dm"));
        crate::document::write_fixture(&src).unwrap();
        let mut a = app();
        typed(&mut a, "Save\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("Save <path>"));
        typed(&mut a, &format!("Open {}\n", src.display()));
        assert_eq!(a.scene.doc.objects.len(), 4, "{:?}", a.hud.cmd.transcript());
        let brep = a
            .scene
            .doc
            .objects
            .iter()
            // today's Open adopts the file's brep as an exact master (drawn as a solid)
            .find(|o| matches!(o.geometry, Geometry::Brep { .. } | Geometry::Solid(_)))
            .unwrap()
            .clone();
        let facts = |d: &hd::Document, id: [u8; 16]| {
            hd::geometry_facts(&d.geometry_archive(hd::Id(id)).unwrap()).unwrap()
        };
        let before = facts(&a.history.authority.as_ref().unwrap().doc, brep.id);

        // A refused edit changes neither the display nor the authority.
        let solid = Geometry::Solid(crate::exact::Source::Recipe("{}".into()));
        let err = a
            .history
            .replace(&mut a.scene.doc, &[brep.id_string()], vec![solid], [0; 4])
            .unwrap_err();
        // (No `exact` build: solids are refused; with it, "{}" does not replay.)
        assert!(err.contains("exact") || err.contains("replay"), "{err}");
        assert_eq!(a.scene.doc.objects.len(), 4);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.object_ids().len(),
            4
        );

        a.perform(Effect::Line([0.0; 3], [5.0, 0.0, 0.0])).unwrap();
        a.perform(Effect::Point([1.0, 2.0, 3.0])).unwrap();
        let p = narwhal_command_core::protocol::CPlane {
            origin: [0.0; 3],
            x: [1.0, 0.0, 0.0],
            y: [0.0, 1.0, 0.0],
            z: [0.0, 0.0, 1.0],
        };
        // Extents negative in x: the corners still make an outward, closed box.
        a.perform(Effect::Box([0.0; 3], [-2.0, 3.0, 0.0], 4.0, p))
            .unwrap();
        a.perform(Effect::Move(vec![brep.id_string()], [10.0, 0.0, 0.0]))
            .unwrap();
        // Today's app: Save to a .3dm writes the interchange copy (the document stays
        // Untitled and unsaved); the copy holds every object.
        typed(&mut a, &format!("Save {}\n", out.display()));
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .starts_with("Exported 7 object(s)"));
        assert!(a.is_dirty() && a.doc_file().is_none());
        let saved = hd::Document::open_3dm(&out).unwrap();
        assert_eq!(saved.object_ids().len(), 7);
        let new: Vec<[u8; 16]> = a
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| o.id[8..] == *b"nwhost\x40\x80")
            .map(|o| o.id)
            .collect();
        assert_eq!(facts(&saved, new[1]).0, [1.0, 2.0, 3.0, 1.0, 2.0, 3.0]);
        let (bbox, faces, closed) = facts(&saved, new[2]);
        assert_eq!(
            (bbox, faces, closed),
            ([-2.0, 0.0, 0.0, 0.0, 3.0, 4.0], 6, true)
        );
        // Every face points outward: its normal leads away from the box centre.
        let Ok(hd::display::DisplayGeometry::Brep { faces, .. }) = saved.display(hd::Id(new[2]))
        else {
            panic!("a brep")
        };
        for f in &faces {
            let s = &f.surface;
            let cv = |i: usize, j: usize| {
                let k = (i * s.count[1] + j) * 4;
                [0, 1, 2].map(|c| s.cvs[k + c] / s.cvs[k + 3])
            };
            let (o, u, v) = (cv(0, 0), cv(s.count[0] - 1, 0), cv(0, s.count[1] - 1));
            let du = [0, 1, 2].map(|c| u[c] - o[c]);
            let dv = [0, 1, 2].map(|c| v[c] - o[c]);
            let mut n = [
                du[1] * dv[2] - du[2] * dv[1],
                du[2] * dv[0] - du[0] * dv[2],
                du[0] * dv[1] - du[1] * dv[0],
            ];
            if f.reversed {
                n = n.map(|c| -c);
            }
            // From the centre (-1, 1.5, 2) to the face's first corner.
            let out = [o[0] + 1.0, o[1] - 1.5, o[2] - 2.0];
            let d: f64 = (0..3).map(|c| n[c] * out[c]).sum();
            assert!(d > 0.0, "face points inward: {n:?} at {o:?}");
        }
        // The reopened file displays from host_document's decoder (the copy left the
        // document unsaved: Open asks first, No discards).
        typed(&mut a, &format!("Open {}\n", out.display()));
        assert!(
            last(&a).starts_with("Save changes to Untitled?"),
            "{}",
            last(&a)
        );
        typed(&mut a, "No\n");
        assert_eq!(a.scene.doc.objects.len(), 7);
        // Today's Open adopts the saved 6-face brep as an exact master from its own
        // faces: six planes, drawn as that solid (without OCCT it stays a drawn brep).
        if cfg!(feature = "exact") {
            let auth = &a.history.authority.as_ref().unwrap().doc;
            let reopened = auth.object(hd::Id(brep.id)).unwrap();
            let types = reopened.master.as_ref().expect("adopted").summary["face_types"].clone();
            assert_eq!(types, serde_json::json!({"PLANE": 6}), "{types}");
            assert!(a
                .scene
                .doc
                .objects
                .iter()
                .any(|o| o.id == brep.id && matches!(o.geometry, Geometry::Solid(_))));
        } else {
            assert!(a.scene.doc.objects.iter().any(|o| matches!(&o.geometry,
                Geometry::Brep { faces, .. } if faces.len() == 6
                    && faces.iter().all(|f| f.outer_loop.len() == 4))));
        }
        let moved = facts(&saved, brep.id);
        assert_eq!(moved.1, before.1, "the brep keeps its faces");
        for k in 0..6 {
            let dx = if k % 3 == 0 { 10.0 } else { 0.0 };
            assert!(
                (moved.0[k] - before.0[k] - dx).abs() < 1e-9,
                "{k}: {moved:?} {before:?}"
            );
        }
        let line = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id[8..] == *b"nwhost\x40\x80")
            .unwrap()
            .id;
        let l = facts(&saved, line).0;
        assert_eq!(l, [0.0, 0.0, 0.0, 5.0, 0.0, 0.0]);

        // Back to the first document: one Undo per command steps both.
        typed(&mut a, &format!("Open {}\n", src.display()));
        a.perform(Effect::Line([0.0; 3], [5.0, 0.0, 0.0])).unwrap();
        a.perform(Effect::Move(vec![brep.id_string()], [10.0, 0.0, 0.0]))
            .unwrap();
        typed(&mut a, "Undo\n");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 4);
        typed(&mut a, &format!("Save {}\n", out.display()));
        let saved = hd::Document::open_3dm(&out).unwrap();
        assert_eq!(saved.object_ids().len(), 4);
        let back = facts(&saved, brep.id).0;
        assert!((0..6).all(|k| (back[k] - before.0[k]).abs() < 1e-9));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The AI link end to end on the host: the service answers through the host's
    /// frame, a view request moves the active view, a modeling batch waits on the
    /// approval card, Allow on the card builds an exact closed box in the displayed
    /// document, and one Undo removes it.
    #[test]
    fn ai_requests_drive_views_and_the_approval_card() {
        use narwhal_automation::host_service::{Channel, READY_PREFIX};
        use serde_json::{json, Value};
        use std::cell::RefCell;
        use std::collections::VecDeque;
        use std::rc::Rc;
        #[derive(Default)]
        struct Pipe {
            incoming: VecDeque<u8>,
            sent: Vec<u8>,
        }
        #[derive(Clone, Default)]
        struct Fake(Rc<RefCell<Pipe>>);
        impl Channel for Fake {
            fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
                let mut p = self.0.borrow_mut();
                let n = buf.len().min(p.incoming.len());
                if n == 0 {
                    return Ok(None);
                }
                for slot in buf.iter_mut().take(n) {
                    *slot = p.incoming.pop_front().unwrap();
                }
                Ok(Some(n))
            }
            fn send(&mut self, buf: &[u8]) -> std::io::Result<Option<usize>> {
                self.0.borrow_mut().sent.extend_from_slice(buf);
                Ok(Some(buf.len()))
            }
            fn eof(&mut self) -> std::io::Result<bool> {
                Ok(false)
            }
        }
        const S: &str = "0123456789abcdef0123456789abcdef";
        let pipe = Fake::default();
        let mut a = app();
        a.width = W;
        a.automation = Some(
            crate::automation::Automation::new(Box::new(pipe.clone()), S, "0.37-test", true)
                .unwrap(),
        );
        a.automation_frame();
        let ready = std::mem::take(&mut pipe.0.borrow_mut().sent);
        assert_eq!(ready, format!("{READY_PREFIX}{S}\n").as_bytes());
        let mut seq = 0;
        let mut call = |a: &mut App, tool: &str, args: Value| -> Value {
            seq += 1;
            let line = json!({"session":S,"seq":seq,"tool":tool,"arguments":args}).to_string();
            pipe.0
                .borrow_mut()
                .incoming
                .extend((line + "\n").as_bytes());
            for _ in 0..64 {
                a.automation_frame();
                if pipe.0.borrow().sent.ends_with(b"\n") {
                    break;
                }
            }
            let sent = std::mem::take(&mut pipe.0.borrow_mut().sent);
            serde_json::from_slice(&sent).unwrap()
        };
        let r = call(&mut a, "narwhal.view", json!({"standard_view":"front"}));
        assert_eq!(r["result"]["status"], "queued", "{r}");
        a.automation_frame();
        assert_eq!(a.scene.views[a.scene.active].name, "Front");
        assert!(a.scene.camera().parallel);

        let batch = json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,
            "replace":null,"action":{"op":"box","origin":[1,2,3],"size":[2,3,4]}}]});
        let r = call(
            &mut a,
            "narwhal.model",
            json!({"request_id":"r1","batch":batch}),
        );
        assert_eq!(r["result"]["status"], "awaiting_local_review", "{r}");
        a.automation_frame();
        assert!(a.hud.review.as_deref().unwrap().contains("r1"));
        assert!(a.scene.doc.objects.is_empty(), "nothing before approval");
        let [_, allow, _] = a.hud.review_rects(W, H);
        a.click(allow[0] + 5.0, allow[1] + 5.0);
        assert!(a.hud.review.is_none());
        assert_eq!(a.scene.doc.objects.len(), 1);
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        if cfg!(feature = "exact") {
            // The exact host's box is the Box command's recipe solid: its master is 6 PLANE
            // faces, never 6 bilinear B-spline patches.
            assert!(
                matches!(&a.scene.doc.objects[0].geometry, Geometry::Solid(_)),
                "an exact recipe solid"
            );
            let m =
                narwhal_host_document::Master::measure(doc.exact_shape_of(id).unwrap()).unwrap();
            assert_eq!(
                m.summary["face_types"],
                json!({"PLANE":6}),
                "{:?}",
                m.summary
            );
            assert_eq!(m.summary["airtight"], json!(true));
            let b: Vec<f64> = serde_json::from_value(m.summary["bounds"].clone()).unwrap();
            for (got, want) in b.iter().zip([1.0, 2.0, 3.0, 3.0, 5.0, 7.0]) {
                assert!((got - want).abs() < 1e-6, "{b:?}");
            }
        } else {
            let Geometry::Brep { faces, .. } = &a.scene.doc.objects[0].geometry else {
                panic!("a brep box")
            };
            assert_eq!(faces.len(), 6);
            assert!(faces.iter().all(|f| f.planar), "every box face is planar");
            let (bbox, n, closed) =
                narwhal_host_document::geometry_facts(&doc.geometry_archive(id).unwrap()).unwrap();
            assert_eq!((bbox, n, closed), ([1.0, 2.0, 3.0, 3.0, 5.0, 7.0], 6, true));
        }
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// The startup document is authoritative from the first command, and exact OCCT
    /// solids are document objects too (master + recipe + the app's proxy): ONE Undo
    /// history covers lines, solids and points.
    #[cfg(feature = "exact")]
    #[test]
    fn the_startup_document_is_authoritative_and_solids_are_masters() {
        let mut a = app();
        assert!(a.history.authority.is_some(), "a new document at startup");
        a.perform(Effect::Line([0.0; 3], [5.0, 0.0, 0.0])).unwrap();
        let recipe = r#"{"kind":"cylinder","radius":2,"height":4}"#;
        let solid = Geometry::Solid(crate::exact::Source::Recipe(recipe.into()));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.perform(Effect::Point([1.0, 1.0, 1.0])).unwrap();
        let doc_len = |a: &App| a.history.authority.as_ref().unwrap().doc.object_ids().len();
        assert_eq!((a.scene.doc.objects.len(), doc_len(&a)), (3, 3));
        // The document object is a master with its recipe; the display is the exact solid.
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let sid = doc.object_ids()[1];
        let o = doc.object(sid).unwrap();
        assert!(o.master.is_some(), "an OCCT master");
        assert_eq!(o.geometry.recipe(), Some(recipe));
        let shown = a.scene.doc.objects.iter().find(|x| x.id == sid.0).unwrap();
        assert_eq!(
            shown.geometry,
            Geometry::Solid(crate::exact::Source::Recipe(recipe.into()))
        );
        let solids = |a: &App| {
            a.scene
                .doc
                .objects
                .iter()
                .filter(|o| matches!(o.geometry, Geometry::Solid(_)))
                .count()
        };
        typed(&mut a, "Undo\n"); // the point
        assert_eq!((solids(&a), doc_len(&a)), (1, 2));
        typed(&mut a, "Undo\n"); // the solid
        assert_eq!((solids(&a), doc_len(&a)), (0, 1));
        typed(&mut a, "Redo\n"); // the solid again
        assert_eq!((solids(&a), doc_len(&a)), (1, 2));
        typed(&mut a, "Undo\n");
        typed(&mut a, "Undo\n"); // the line
        assert_eq!((a.scene.doc.objects.len(), doc_len(&a)), (0, 0));
        typed(&mut a, "Undo\n");
        assert_eq!(a.hud.cmd.transcript().last().unwrap(), "Nothing to undo");
        // Saved and reopened: .narwhal keeps the master byte for byte, .3dm the recipe;
        // both reopen as the exact solid.
        typed(&mut a, "Redo\nRedo\n");
        let dir = std::env::temp_dir().join(format!("nw-host-masters-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["m.narwhal", "m.3dm"] {
            let path = dir.join(name);
            a.history.authority.as_mut().unwrap().save(&path).unwrap();
            let (b, shown) = crate::authority::Authority::open(&path).unwrap();
            let o = b.doc.object(sid).unwrap();
            assert_eq!(o.geometry.recipe(), Some(recipe), "{name}");
            if name.ends_with("narwhal") {
                let m0 = a
                    .history
                    .authority
                    .as_ref()
                    .unwrap()
                    .doc
                    .object(sid)
                    .unwrap();
                assert_eq!(
                    o.master.as_ref().unwrap().sha256,
                    m0.master.as_ref().unwrap().sha256
                );
            }
            assert!(shown.objects.iter().any(|x| x.id == sid.0
                && x.geometry == Geometry::Solid(crate::exact::Source::Recipe(recipe.into()))));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A planar face with a hole (host_document's `planar_face`) shades as the face minus
    /// the hole: the decoder's inner loop reaches the fill, which bridges it in.
    #[test]
    fn planar_faces_with_holes_shade_without_the_hole() {
        use narwhal_host_document as hd;
        let mut a = app();
        let closed = |pts: &[[f64; 3]]| {
            let mut p = pts.to_vec();
            p.push(pts[0]);
            let c = geom::polyline(&p);
            crate::authority::encode(&Geometry::Curve(c)).unwrap()
        };
        let outer = closed(&[
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ]);
        let hole = closed(&[
            [3.0, 3.0, 0.0],
            [7.0, 3.0, 0.0],
            [7.0, 7.0, 0.0],
            [3.0, 7.0, 0.0],
        ]);
        let face = hd::build::planar_face(&outer, &[&hole]).unwrap();
        let auth = a.history.authority.as_mut().unwrap();
        let layer = auth.doc.layers()[0].id;
        let object = auth.doc.new_object(face, layer).unwrap();
        let mut t = auth.doc.begin("Face");
        t.add_object(object).unwrap();
        t.commit();
        a.refresh_display().unwrap();
        let Geometry::Brep { faces, .. } = &a.scene.doc.objects[0].geometry else {
            panic!("a brep")
        };
        assert_eq!(faces[0].inner_loops.len(), 1);
        // The decoder's parameter-space trims tessellate the same region.
        assert_eq!(faces[0].uv_loops.len(), 2);
        let us = crate::tess::surface_params(&faces[0].surface, 0);
        let vs = crate::tess::surface_params(&faces[0].surface, 1);
        let (v, t) = crate::tess::trimmed_face(&faces[0], &us, &vs, 0.0).unwrap();
        let uv_area: f64 = t
            .iter()
            .map(|tri| {
                let [p, q, r] = tri.map(|k| v[k as usize]);
                let (u, w) = ([q[0] - p[0], q[1] - p[1]], [r[0] - p[0], r[1] - p[1]]);
                (u[0] * w[1] - u[1] * w[0]).abs() / 2.0
            })
            .sum();
        assert!((uv_area - 84.0).abs() < 1e-6, "trimmed area {uv_area}");
        let sh = &a.scene.shaded;
        let mut area = 0.0;
        for t in &sh.triangles {
            let [p, q, r] = t.map(|k| sh.positions[k as usize]);
            let (u, v) = ([q[0] - p[0], q[1] - p[1]], [r[0] - p[0], r[1] - p[1]]);
            area += (u[0] * v[1] - u[1] * v[0]).abs() / 2.0;
            let c = [(p[0] + q[0] + r[0]) / 3.0, (p[1] + q[1] + r[1]) / 3.0];
            assert!(
                !(c[0] > 3.0 && c[0] < 7.0 && c[1] > 3.0 && c[1] < 7.0),
                "a triangle inside the hole"
            );
        }
        assert!((area - 84.0).abs() < 1e-9, "area {area}");
    }

    /// Today's Import selects what arrived (import_commands `select_by_names`) and the
    /// status bar's Layer pane follows the selection: its layer, "varies" across several,
    /// the current layer with none.
    #[test]
    fn import_selects_the_arrived_objects_and_the_layer_pane_follows() {
        use narwhal_host_document as hd;
        let dir = std::env::temp_dir().join(format!("nw-host-importsel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("arrive.3dm");
        hd::testing::write_fixture(&src).unwrap();
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.perform(Effect::Line([0.0; 3], [1.0, 0.0, 0.0])).unwrap();
        let old = a.scene.doc.objects[0].id;
        typed(&mut a, &format!("Import {}\n", src.display()));
        a.sync();
        let n = a.scene.doc.objects.len();
        assert!(n >= 2, "the fixture brought objects");
        let picked = a.scene.selected_ids();
        assert_eq!(picked.len(), n - 1, "every arrived object is selected");
        assert!(!picked.contains(&old), "the object already there is not");
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let layers: std::collections::BTreeSet<hd::Id> = picked
            .iter()
            .map(|&id| doc.object(hd::Id(id)).unwrap().attributes.layer)
            .collect();
        let want = if layers.len() == 1 {
            doc.layer(*layers.iter().next().unwrap())
                .unwrap()
                .name
                .clone()
        } else {
            "varies".to_string()
        };
        assert_eq!(a.hud.layer_pane(), Some(want.as_str()));
        // Selecting only the old object names its layer (the current one at the time).
        let cur = doc.layer(doc.current_layer()).unwrap().name.clone();
        a.scene.reselect(&[old]);
        a.sync();
        assert_eq!(a.hud.layer_pane(), Some(cur.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Layers panel shows the document's layer table; hiding a layer is one Undo
    /// step that hides its objects; the current layer is where new objects go.
    #[test]
    fn layers_panel_rows_visibility_undo_and_current_layer() {
        use narwhal_host_chrome::Target;
        use narwhal_host_document as hd;
        use narwhal_ui_core::layers_panel::{COL_CURRENT, COL_ON};
        let dir = std::env::temp_dir().join(format!("nw-host-layers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("layers.3dm");
        hd::testing::write_fixture(&src).unwrap();
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        typed(&mut a, &format!("Open {}\n", src.display()));
        a.hud.encode(w, h, &mut mono).unwrap();
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let names: Vec<String> = doc.layers().iter().map(|l| l.name.clone()).collect();
        let rows: Vec<String> = a
            .hud
            .chrome_state
            .layers
            .iter()
            .map(|r| r.name.clone())
            .collect();
        assert_eq!(rows, names);
        assert!(rows.len() >= 2, "{rows:?}");
        // The status bar's Layer pane names the file's own current layer (not "Default").
        let cur = doc.layer(doc.current_layer()).unwrap().name.clone();
        assert_eq!(a.hud.layer_pane(), Some(cur.as_str()));
        // The layer of the first displayed object.
        let first = hd::Id(a.scene.doc.objects[0].id);
        let layer = doc.object(first).unwrap().attributes.layer;
        let row = doc.layers().iter().position(|l| l.id == layer).unwrap() as u64 + 1;
        let shown = a.scene.doc.objects.len();
        // Displayed objects on the layer or its sublayers.
        let under = |mut l: hd::Id| loop {
            if l == layer {
                break true;
            }
            match doc.layer(l) {
                Some(x) if x.parent != hd::Id::NIL => l = x.parent,
                _ => break false,
            }
        };
        let on_layer = a
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| under(doc.object(hd::Id(o.id)).unwrap().attributes.layer))
            .count();
        let click = |a: &mut App, t: Target| {
            // `typed` lays the UI out at the test size; lay it out at this window's.
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(&t).unwrap();
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
            a.hud.encode(w, h, &mut mono).unwrap();
        };
        click(
            &mut a,
            Target::LayerCell {
                id: row,
                column: COL_ON,
            },
        );
        assert_eq!(a.scene.doc.objects.len(), shown - on_layer);
        assert!(!a.hud.chrome_state.layers[row as usize - 1].visible);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), shown);
        // Another layer current: a new line goes there.
        let other = if row == 1 { 2 } else { 1 };
        click(
            &mut a,
            Target::LayerCell {
                id: other,
                column: COL_CURRENT,
            },
        );
        assert_eq!(a.hud.chrome_state.current_layer, Some(other));
        let other_name = a.history.authority.as_ref().unwrap().doc.layers()[other as usize - 1]
            .name
            .clone();
        assert_eq!(a.hud.layer_pane(), Some(other_name.as_str()));
        a.perform(Effect::Line([0.0; 3], [1.0, 0.0, 0.0])).unwrap();
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let last = *doc.object_ids().last().unwrap();
        assert_eq!(
            doc.object(last).unwrap().attributes.layer,
            doc.layers()[other as usize - 1].id
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The open Layers row menu's rect for `item` (by its label, in the choose popup).
    fn layer_menu_row(a: &App, item: narwhal_ui_core::layer_popup::MenuItem) -> [f64; 4] {
        use narwhal_ui_core::layer_popup::MENU;
        let label = MENU.iter().find(|m| m.0 == item).unwrap().1;
        let (_, rows) = a.hud.choose_popup.as_ref().expect("the layer menu is open");
        assert_eq!(rows[0], "^Layer");
        let k = rows.iter().position(|r| r == label).unwrap();
        a.hud.choose_layout().unwrap().1[k]
    }

    /// P-C5: the layer menu's Select Objects, Change Object Layer and One Layer On
    /// (the Python app's LAYER_MENU) act on the clicked layer through real clicks.
    #[test]
    fn layer_menu_select_change_and_one_layer_on() {
        use narwhal_host_chrome::Target;
        use narwhal_host_document as hd;
        use narwhal_ui_core::layer_popup::MenuItem;
        use narwhal_ui_core::layers_panel::COL_MENU;
        let dir = std::env::temp_dir().join(format!("nw-host-layermenu3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("layers.3dm");
        hd::testing::write_fixture(&src).unwrap();
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        typed(&mut a, &format!("Open {}\n", src.display()));
        assert!(!a.scene.doc.objects.is_empty(), "the fixture has objects");
        let menu = |a: &mut App, row: u64, item: MenuItem| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let t = Target::LayerCell {
                id: row,
                column: COL_MENU,
            };
            let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(&t).unwrap();
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
            let r = layer_menu_row(a, item);
            a.click(r[0] + 5.0, r[1] + r[3] / 2.0);
        };
        let lay = |a: &App| a.history.authority.as_ref().unwrap().doc.layers().to_vec();
        let obj_layer = |a: &App, id: [u8; 16]| {
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(hd::Id(id))
                .unwrap()
                .attributes
                .layer
        };
        // A fresh empty layer (last row).
        menu(&mut a, 1, MenuItem::NewLayer);
        let n = lay(&a).len() as u64;
        let fresh = lay(&a)[n as usize - 1].id;
        // Change Object Layer with nothing selected: refused, nothing moves.
        a.scene.selected.clear();
        menu(&mut a, n, MenuItem::ChangeObjectLayer);
        assert!(last(&a).contains("select objects first"));
        // Select the first object; Change Object Layer moves it to the fresh layer.
        a.scene.selected = vec![0];
        let moved = a.scene.doc.objects[0].id;
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        menu(&mut a, n, MenuItem::ChangeObjectLayer);
        assert_eq!(obj_layer(&a, moved), fresh, "{}", last(&a));
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos + 1
        );
        // Select Objects on the fresh layer selects exactly that object.
        a.scene.selected.clear();
        menu(&mut a, n, MenuItem::SelectObjects);
        let sel: Vec<_> = a.scene.selected_ids();
        assert_eq!(sel, vec![moved], "{}", last(&a));
        // One Layer On: only the fresh layer stays on.
        menu(&mut a, n, MenuItem::OneLayerOn);
        let on: Vec<_> = lay(&a).iter().filter(|l| l.visible).map(|l| l.id).collect();
        assert_eq!(on, vec![fresh], "{}", last(&a));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The colour swatch opens the picker; the layer menu adds layers, sublayers and
    /// renames, each ONE Undo step; Delete is refused by name.
    #[test]
    fn layer_colour_picker_and_layer_menu_are_transactions() {
        use narwhal_host_chrome::Target;
        use narwhal_host_document as hd;
        use narwhal_ui_core::layer_popup::{self, MenuItem, PALETTE};
        use narwhal_ui_core::layers_panel::{COL_COLOR, COL_MENU};
        let dir = std::env::temp_dir().join(format!("nw-host-layermenu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("layers.3dm");
        hd::testing::write_fixture(&src).unwrap();
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        typed(&mut a, &format!("Open {}\n", src.display()));
        let cell_of = |a: &mut App, id: u64, column| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let t = Target::LayerCell { id, column };
            let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(&t).unwrap();
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        };
        let cell = |a: &mut App, column| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let t = Target::LayerCell { id: 1, column };
            let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(&t).unwrap();
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        };
        let lay = |a: &App| a.history.authority.as_ref().unwrap().doc.layers().to_vec();
        let uc = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let first = lay(&a)[0].clone();
        let undos = uc(&a);
        // Colour (P-C6): the swatch opens the arbitrary colour dialog; Esc / Cancel
        // leave the layer untouched; a colour + OK is ONE Undo step.
        use narwhal_host_chrome::panels::color_dialog::{cell_color, ColorHit};
        let _ = layer_popup::color_frame;
        let part = |a: &mut App, p: ColorHit| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let Some(narwhal_host_chrome::Dialog::Color(d)) = a.hud.dialog.as_ref() else {
                panic!("the colour dialog is open")
            };
            let r = d.rect_of(p).unwrap();
            a.click((r[0] + r[2]) / 2.0, h as f64 - (r[1] + r[3]) / 2.0);
        };
        a.scene.selected = vec![0];
        cell(&mut a, COL_COLOR);
        assert_eq!(
            a.hud.dialog.as_ref().map(|d| d.heading()),
            Some("Layer Color")
        );
        part(&mut a, ColorHit::Cell(40));
        typed(&mut a, "\u{1b}");
        assert!(a.hud.dialog.is_none());
        assert_eq!(a.scene.selected, vec![0], "cancelling only closes");
        assert_eq!(lay(&a)[0], first);
        assert_eq!(uc(&a), undos);
        cell(&mut a, COL_COLOR);
        let k = PALETTE
            .iter()
            .position(|c| c[..] != first.color[..3])
            .unwrap();
        part(&mut a, ColorHit::Cell(k));
        part(&mut a, ColorHit::Ok);
        assert!(a.hud.dialog.is_none());
        assert_eq!(lay(&a)[0].color[..3], PALETTE[k]);
        assert_eq!(a.hud.chrome_state.layers[0].color, PALETTE[k]);
        assert_eq!(uc(&a), undos + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(lay(&a)[0], first);
        // Any 24-bit colour, typed as hex (not in any palette).
        cell(&mut a, COL_COLOR);
        for _ in 0..6 {
            a.key(narwhal_ui_core::routing::Key::BackSpace, 0, "");
        }
        typed(&mut a, "12ab9c\n");
        assert_eq!(lay(&a)[0].color[..3], [0x12, 0xab, 0x9c], "{}", last(&a));
        assert!(!(0..96).any(|k| cell_color(k) == [0x12, 0xab, 0x9c]));
        typed(&mut a, "Undo\n");
        assert_eq!(lay(&a)[0], first);
        let menu = |a: &mut App, item: MenuItem| {
            cell(a, COL_MENU);
            let r = layer_menu_row(a, item);
            a.click(r[0] + 5.0, r[1] + 5.0);
        };
        // New Layer (top level) and New Sublayer (under row 1), unique names.
        let n = lay(&a).len();
        menu(&mut a, MenuItem::NewLayer);
        menu(&mut a, MenuItem::NewSublayer);
        let d = lay(&a);
        assert_eq!(d.len(), n + 2);
        let (top, sub) = (&d[n], &d[n + 1]);
        assert_eq!(top.parent, hd::Id::NIL);
        assert_eq!(sub.parent, first.id);
        assert_ne!(top.name.to_lowercase(), sub.name.to_lowercase());
        assert!(top.name.starts_with("Layer ") && sub.name.starts_with("Layer "));
        assert_eq!(a.hud.chrome_state.layers.len(), n + 2);
        typed(&mut a, "Undo\n");
        assert_eq!(lay(&a).len(), n + 1);
        // Rename: the next command line is the name; a duplicate name is refused.
        menu(&mut a, MenuItem::Rename);
        typed(&mut a, "Walls\n");
        assert_eq!(lay(&a)[0].name, "Walls");
        assert_eq!(a.hud.chrome_state.layers[0].name, "Walls");
        let other = lay(&a)[1].name.clone();
        menu(&mut a, MenuItem::Rename);
        typed(&mut a, &format!("{}\n", other.to_uppercase()));
        assert_eq!(lay(&a)[0].name, "Walls");
        assert!(last(&a).contains("already exists"), "{}", last(&a));
        // Delete: a layer holding objects (the first) is refused by name; the empty
        // new top-level layer goes, as one Undo step.
        let n = lay(&a).len();
        menu(&mut a, MenuItem::Delete);
        assert_eq!(lay(&a).len(), n);
        assert!(last(&a).contains("refused"), "{}", last(&a));
        let empty = lay(&a).len() as u64; // the new top-level layer is last
        let gone = lay(&a)[empty as usize - 1].id;
        cell_of(&mut a, empty, COL_MENU);
        let r = layer_menu_row(&a, MenuItem::Delete);
        a.click(r[0] + 5.0, r[1] + 5.0);
        assert_eq!(lay(&a).len(), n - 1, "{}", last(&a));
        assert!(lay(&a).iter().all(|l| l.id != gone));
        typed(&mut a, "Undo\n");
        assert_eq!(lay(&a).len(), n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// MEASURED (Layers help): a sublayer of a layer that is off does not show.
    #[test]
    fn a_sublayer_of_a_hidden_layer_is_hidden() {
        use narwhal_host_document as hd;
        let mut auth = crate::authority::Authority::new().unwrap();
        let base = auth.doc.layers()[0].clone();
        let parent = hd::Layer {
            id: hd::Id::new_random(),
            name: "Parent".into(),
            visible: false,
            ..base.clone()
        };
        let child = hd::Layer {
            id: hd::Id::new_random(),
            name: "Child".into(),
            parent: parent.id,
            visible: true,
            ..base
        };
        let mut t = auth.doc.begin("Layers");
        t.add_layer(parent.clone()).unwrap();
        t.add_layer(child.clone()).unwrap();
        t.commit();
        assert!(!crate::authority::layer_shown(&auth.doc, child.id));
        auth.set_layer_flags(parent.id, Some(true), None).unwrap();
        assert!(crate::authority::layer_shown(&auth.doc, child.id));
    }

    /// Undo re-decodes only what changed (take_changed), not the whole document; the
    /// display still matches a full decode afterwards.
    #[test]
    fn undo_redisplays_incrementally() {
        use crate::authority::DECODED;
        let dir = std::env::temp_dir().join(format!("nw-host-incr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.3dm");
        narwhal_host_document::testing::write_fixture(&src).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", src.display()));
        let shown = a.scene.doc.objects.len();
        assert!(shown >= 4);
        a.perform(Effect::Line([0.0; 3], [5.0, 0.0, 0.0])).unwrap();
        let before = DECODED.with(|n| n.get());
        typed(&mut a, "Undo\n");
        typed(&mut a, "Redo\n");
        assert_eq!(
            DECODED.with(|n| n.get()) - before,
            1,
            "only the line, once (Redo)"
        );
        let full =
            crate::authority::display_cache(&a.history.authority.as_ref().unwrap().doc).unwrap();
        assert_eq!(a.scene.doc, full);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Objects on a locked layer (or a sublayer of one) stay displayed but are neither
    /// picked nor snapped to (SnapToLocked is off by default).
    #[test]
    fn locked_layers_block_picking_and_snapping() {
        let mut a = app();
        a.perform(Effect::Point([1.0, 2.0, 0.0])).unwrap();
        let (x, y) = snap::project(a.scene.camera(), [1.0, 2.0, 0.0]).unwrap();
        assert!(a.pick_object(x, y).is_some());
        let id = a.history.authority.as_ref().unwrap().doc.layers()[0].id;
        a.history
            .authority
            .as_mut()
            .unwrap()
            .set_layer_flags(id, None, Some(true))
            .unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        assert_eq!(a.scene.doc.objects.len(), 1, "still displayed");
        assert_eq!(a.pick_object(x, y), None);
        let modes = snap::Modes {
            osnap: true,
            suspend: false,
            first_point: true,
            grid: false,
            ortho: false,
            grid_spacing: 1.0,
            ortho_angle: 90.0,
        };
        let s = snap::snap(
            a.scene.camera(),
            &a.scene.doc,
            &a.scene.exact,
            None,
            x,
            y,
            modes,
            (None, None),
            &Default::default(),
        );
        assert!(
            s.is_none_or(|s| s.kind.is_none()),
            "no object snap to a locked point"
        );
    }
}
#[cfg(test)]
mod command_breadth {
    use super::tests::{app, last, typed};
    use super::*;

    /// The Euclidean control points of object `k`'s curve and its weights.
    fn curve(a: &App, k: usize) -> (Vec<P3>, Vec<f64>) {
        let Geometry::Curve(c) = &a.scene.doc.objects[k].geometry else {
            panic!("not a curve: {:?}", a.scene.doc.objects[k].geometry)
        };
        let pts = c
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        (pts, c.cvs.chunks_exact(4).map(|h| h[3]).collect())
    }

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
    }

    fn with_line() -> (App, String) {
        let mut a = app();
        typed(&mut a, "Line\n1,0,0\n3,0,0\n");
        let l = a.scene.doc.objects[0].id_string();
        (a, l)
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// The object's render-material transparency becomes its display alpha.
    #[test]
    fn material_transparency_is_the_display_alpha() {
        let (mut a, _) = with_line();
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_mut().unwrap();
        let shown = |auth: &crate::authority::Authority| {
            crate::authority::display_object(&auth.doc, id)
                .unwrap()
                .unwrap()
                .color[3]
        };
        assert_eq!(shown(auth), 255, "no material: opaque");
        let mut t = auth.doc.begin("Glass");
        let m = t.add_material("Glass", [10, 20, 30, 255]).unwrap();
        t.set_material_transparency(m, 0.75).unwrap();
        t.commit();
        auth.set_object_material(&[id], 1, m).unwrap();
        assert_eq!(shown(auth), 64, "75 % clear: alpha round(255 * 0.25)");
    }

    #[test]
    fn rotate_scale_and_mirror_are_exact_affine_maps_with_one_undo_each() {
        let (mut a, l) = with_line();
        let u = undos(&a);
        typed(&mut a, &format!("SelNone\nRotate\n{l}\n\n0,0,0\n90\n"));
        assert_eq!(last(&a), "Rotated 1 object(s)");
        let (p, _) = curve(&a, 0);
        assert!(
            near(p[0], [0.0, 1.0, 0.0]) && near(p[1], [0.0, 3.0, 0.0]),
            "{p:?}"
        );
        assert_eq!(undos(&a), u + 1);
        typed(&mut a, "Undo\n");
        let (p, _) = curve(&a, 0);
        assert!(near(p[0], [1.0, 0.0, 0.0]), "{p:?}");
        typed(&mut a, &format!("SelNone\nScale\n{l}\n\n0,0,0\n2\n"));
        let (p, _) = curve(&a, 0);
        assert!(
            near(p[0], [2.0, 0.0, 0.0]) && near(p[1], [6.0, 0.0, 0.0]),
            "{p:?}"
        );
        // The authority's archive moved too (not only the display cache).
        let auth = a.history.authority.as_ref().unwrap();
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let shown = crate::authority::display_object(&auth.doc, id)
            .unwrap()
            .unwrap();
        assert_eq!(shown.geometry, a.scene.doc.objects[0].geometry);
        // Mirror (Copy=Yes by default) about the world Y axis. The copy is made from
        // the source's archive, so it keeps the source's layer, not the current one.
        let auth = a.history.authority.as_mut().unwrap();
        let src_layer = auth.doc.object(id).unwrap().attributes.layer;
        let other = auth.new_layer(narwhal_host_document::Id::NIL).unwrap();
        auth.set_current_layer(other).unwrap();
        typed(&mut a, &format!("SelNone\nMirror\n{l}\n\n0,0,0\n0,1,0\n"));
        assert_eq!(a.scene.doc.objects.len(), 2);
        let auth = a.history.authority.as_ref().unwrap();
        let copy = narwhal_host_document::Id(a.scene.doc.objects[1].id);
        assert_eq!(auth.doc.object(copy).unwrap().attributes.layer, src_layer);
        let (p, _) = curve(&a, 1);
        assert!(
            near(p[0], [-2.0, 0.0, 0.0]) && near(p[1], [-6.0, 0.0, 0.0]),
            "{p:?}"
        );
        // A rotated circle keeps its rational form: same weights, still on the circle.
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = a.scene.doc.objects[2].id_string();
        let (_, w0) = curve(&a, 2);
        typed(&mut a, &format!("SelNone\nRotate\n{c}\n\n5,0,0\n30\n"));
        let (p, w) = curve(&a, 2);
        assert_eq!(w, w0);
        let centre = [
            5.0 - 5.0 * 30f64.to_radians().cos(),
            -5.0 * 30f64.to_radians().sin(),
            0.0,
        ];
        let r = |q: P3| ((q[0] - centre[0]).powi(2) + (q[1] - centre[1]).powi(2)).sqrt();
        assert!((r(p[0]) - 2.0).abs() < 1e-9, "{}", r(p[0]));
    }

    /// Save embeds the thumbnailer's image as the file preview.
    #[test]
    fn save_embeds_the_thumbnail_as_the_file_preview() {
        let (mut a, _) = with_line();
        a.thumbnail = Some(Box::new(|_: &Scene, _: Mode| {
            Ok((64, 48, [200u8, 30, 40, 255].repeat(64 * 48)))
        }));
        let dir = std::env::temp_dir().join(format!("nw-host-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.3dm");
        typed(&mut a, &format!("Save {}\n", path.display()));
        // Today's app: a .3dm Save is the interchange copy, preview included
        // (file_commands.write_document -> file_preview.after_save).
        assert!(last(&a).starts_with("Exported "), "{}", last(&a));
        assert!(!last(&a).contains("preview"), "{}", last(&a));
        let img = narwhal_document_core::preview::read_preview(&path)
            .unwrap()
            .expect("a preview");
        let px = &img.pixels[..4];
        assert!(px[0] > 150 && px[1] < 80 && px[2] < 90, "{px:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The selection commands follow command_core's policy: type filters pick by
    /// kind and shape, hidden and locked objects are never selected.
    #[test]
    fn selection_commands_filter_by_type_and_skip_hidden_and_locked() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,0,0\n");
        typed(&mut a, "Polyline\n0,0,0\n1,1,0\n2,0,0\n\n");
        typed(&mut a, "Circle\n0,0,0\n2\n");
        typed(&mut a, "Point\n5,5,0\n");
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        // Each check starts from no selection: a type filter ADDS to the selection.
        let sel = |a: &mut App, cmd: &str| {
            typed(a, &format!("SelNone\n{cmd}\n"));
            let mut s = a.selection_names();
            s.sort();
            s
        };
        let pick = |idx: &[usize]| {
            let mut v: Vec<String> = idx.iter().map(|&k| names[k].clone()).collect();
            v.sort();
            v
        };
        assert_eq!(sel(&mut a, "SelCrv"), pick(&[0, 1, 2]));
        assert_eq!(sel(&mut a, "SelLine"), pick(&[0]));
        assert_eq!(sel(&mut a, "SelPolyline"), pick(&[1]));
        assert_eq!(sel(&mut a, "SelClosedCrv"), pick(&[2]));
        assert_eq!(sel(&mut a, "SelOpenCrv"), pick(&[0, 1]));
        assert_eq!(sel(&mut a, "SelPt"), pick(&[3]));
        assert_eq!(sel(&mut a, "SelSrf"), pick(&[4]));
        assert_eq!(sel(&mut a, "SelPlanarSrf"), pick(&[4]));
        // SelCrv after SelSrf keeps the surface and adds the curves.
        typed(&mut a, "SelCrv\n");
        let mut both = a.selection_names();
        both.sort();
        assert_eq!(both, pick(&[0, 1, 2, 4]));
        assert_eq!(sel(&mut a, "SelNone"), Vec::<String>::new());
        assert_eq!(sel(&mut a, "SelAll"), pick(&[0, 1, 2, 3, 4]));
        // Hidden and locked objects are skipped; Invert flips among the selectable.
        typed(&mut a, "SelNone\n");
        typed(&mut a, &format!("Hide\n{}\n\n", names[3]));
        typed(&mut a, &format!("Lock\n{}\n\n", names[0]));
        assert_eq!(sel(&mut a, "SelAll"), pick(&[1, 2, 4]));
        a.scene.selected = vec![a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id_string() == names[1])
            .unwrap() as _];
        typed(&mut a, "Invert\n");
        let mut inv = a.selection_names();
        inv.sort();
        assert_eq!(inv, pick(&[2, 4]));
    }

    #[test]
    fn divide_and_extend_measure_the_exact_curves() {
        let (mut a, l) = with_line();
        let u = undos(&a);
        typed(&mut a, &format!("Divide\n{l}\n\n4\n"));
        assert_eq!(last(&a), "Placed 5 point(s) on 1 curve(s)");
        let pts: Vec<P3> = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect();
        for x in [1.0, 1.5, 2.0, 2.5, 3.0] {
            assert!(
                pts.iter().any(|p| near(*p, [x, 0.0, 0.0])),
                "{x} in {pts:?}"
            );
        }
        assert_eq!(undos(&a), u + 1);
        // Extend by a typed length, Join=No: the exact extension piece is a new curve
        // (command_core's output), the input is kept.
        let (mut b, l2) = with_line();
        typed(&mut b, &format!("Extend\nJoin=No\n2\n{l2}\n\n"));
        assert!(last(&b).starts_with("Extended "), "{}", last(&b));
        assert_eq!(b.scene.doc.objects.len(), 2);
        let (p, _) = curve(&b, 1);
        let (s0, e0) = (p[0], *p.last().unwrap());
        let len = ((e0[0] - s0[0]).powi(2) + (e0[1] - s0[1]).powi(2)).sqrt();
        assert!((len - 2.0).abs() < 1e-9, "{p:?}");
        assert!(
            near(s0, [3.0, 0.0, 0.0]),
            "it continues from the end: {p:?}"
        );
        assert!(p.iter().all(|q| q[1].abs() < 1e-12 && q[2].abs() < 1e-12));
        // Join=Merge: one longer exact curve replaces the source, [1, 5].
        let (mut b, l2) = with_line();
        typed(&mut b, &format!("Extend\nJoin=Merge\n2\n{l2}\n\n"));
        assert_eq!(b.scene.doc.objects.len(), 1, "{:?}", b.hud.cmd.transcript());
        let (p, _) = curve(&b, 0);
        assert!(
            near(p[0], [1.0, 0.0, 0.0]) && near(*p.last().unwrap(), [5.0, 0.0, 0.0]),
            "{p:?}"
        );
        // Join=Yes: the source and its extension as ONE polycurve replacing the source.
        let (mut b, l2) = with_line();
        typed(&mut b, &format!("Extend\nJoin=Yes\n2\n{l2}\n\n"));
        assert_eq!(b.scene.doc.objects.len(), 1, "{:?}", b.hud.cmd.transcript());
        assert_ne!(b.scene.doc.objects[0].id_string(), l2);
        let (p, _) = curve(&b, 0);
        assert!(
            near(p[0], [1.0, 0.0, 0.0]) && near(*p.last().unwrap(), [5.0, 0.0, 0.0]),
            "{p:?}"
        );
    }

    /// ExtendDynamic (#1497): Extend's dynamic step at once -- a preselected curve is not
    /// taken as a boundary; the curve, then a typed length: one exact longer line
    /// (Join=Merge) in ONE Undo record; an option it lacks says not implemented yet.
    #[test]
    fn extend_dynamic_extends_by_a_typed_length_exactly() {
        let (mut b, l) = with_line();
        b.scene.selected = vec![0];
        let u = undos(&b);
        typed(&mut b, "ExtendDynamic\n");
        assert_eq!(
            b.runner.prompt(),
            Some("Select curve to extend ( Type=Natural  Join=Merge ):"),
            "{:?}",
            b.hud.cmd.transcript()
        );
        typed(&mut b, &format!("{l}\n2\n"));
        assert!(
            b.hud
                .cmd
                .transcript()
                .iter()
                .any(|t| t.starts_with("Extended ")),
            "{:?}",
            b.hud.cmd.transcript()
        );
        assert_eq!(b.scene.doc.objects.len(), 1, "{:?}", b.hud.cmd.transcript());
        let (p, _) = curve(&b, 0);
        assert!(
            near(p[0], [1.0, 0.0, 0.0]) && near(*p.last().unwrap(), [5.0, 0.0, 0.0])
                || near(p[0], [-1.0, 0.0, 0.0]) && near(*p.last().unwrap(), [3.0, 0.0, 0.0]),
            "{p:?}"
        );
        assert!(p.iter().all(|q| q[1].abs() < 1e-12 && q[2].abs() < 1e-12));
        assert_eq!(undos(&b), u + 1);
        typed(&mut b, "Undo\n");
        let (p, _) = curve(&b, 0);
        assert!(near(p[0], [1.0, 0.0, 0.0]) && near(*p.last().unwrap(), [3.0, 0.0, 0.0]));
        // The toolbar macro form.
        let (mut c, _) = with_line();
        typed(&mut c, "_ExtendDynamic\n_Type=_Natural\n");
        assert_eq!(
            c.runner.prompt(),
            Some("Select curve to extend ( Type=Natural  Join=Merge ):"),
            "{:?}",
            c.hud.cmd.transcript()
        );
    }

    /// Object snaps come from host_snaps on the exact curves (Mid here, which the old
    /// End/Point snapper never offered); Alt suspends them.
    #[test]
    fn osnaps_use_host_snaps_on_exact_curves_and_alt_suspends_them() {
        let mut a = app();
        if !a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        a.osnap.set(narwhal_host_snaps::Mode::Mid, true);
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let (x, y) = snap::project(a.scene.camera(), [2.0, 0.0, 0.0]).unwrap();
        let s = a.snapped(x + 3.0, y - 2.0).unwrap();
        assert_eq!(s.point, [2.0, 0.0, 0.0]);
        assert_eq!(s.kind.map(|k| k.label()), Some("Mid"));
        a.alt = true;
        let s = a.snapped(x + 3.0, y - 2.0).unwrap();
        assert_eq!(s.kind, None, "Alt suspends the persistent snaps");
        a.alt = false;
        // The Osnap popup turns Mid off: the cursor then snaps to nothing there.
        typed(&mut a, "Osnap\n");
        let (at, rows) = a.hud.osnap_popup.clone().expect("the Osnap popup");
        let k = rows.iter().position(|r| r.0 == "Mid").unwrap();
        assert!(rows[k].1);
        let r = narwhal_ui_core::layer_popup::menu_row(at, k);
        a.click(r[0] + 5.0, r[1] + 5.0);
        assert!(!a.osnap.enabled.contains(narwhal_host_snaps::Mode::Mid));
        assert!(
            !a.hud.osnap_popup.as_ref().unwrap().1[k].1,
            "the row shows it off"
        );
        a.click(1.0, 1.0); // closes
        assert!(a.hud.osnap_popup.is_none());
        let s = a.snapped(x + 3.0, y - 2.0).unwrap();
        assert_ne!(s.kind.map(|k| k.label()), Some("Mid"));
    }

    #[test]
    fn hide_show_lock_unlock_are_object_modes() {
        let (mut a, l) = with_line();
        typed(&mut a, &format!("Hide\n{l}\n\n"));
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, &format!("Hide\n{l}\n\nShow\n"));
        assert_eq!(last(&a), "Showing one hidden object.");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, &format!("Lock\n{l}\n\n"));
        assert!(a.scene.doc.locked.contains(&a.scene.doc.objects[0].id));
        typed(&mut a, "Unlock\n");
        assert_eq!(last(&a), "Unlocking one object.");
        assert!(a.scene.doc.locked.is_empty());
    }

    /// #1244: a file holds a hidden object as hidden and as not visible; Show and Unhide
    /// clear both, so an object hidden before the file was saved comes back.
    #[test]
    fn an_object_hidden_in_a_file_is_shown_again() {
        for (hide, show) in [("Hide", "Show"), ("HideSwap", "HideSwap")] {
            let file = load_open_tests::scratch("hidden-one.3dm");
            let (mut a, _) = with_line();
            typed(
                &mut a,
                &format!("SelAll\n{hide}\nSaveAs {}\n", file.display()),
            );
            let mut a = app();
            typed(&mut a, &format!("Open {}\n", file.display()));
            assert_eq!(a.scene.doc.objects.len(), 0, "{}", last(&a));
            typed(&mut a, &format!("{show}\n"));
            assert_eq!(a.scene.doc.objects.len(), 1, "{show}: {}", last(&a));
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), 0, "{show} undone");
            std::fs::remove_dir_all(file.parent().unwrap()).ok();
        }
    }

    #[test]
    fn ellipse_polygon_and_plane_are_exact() {
        let mut a = app();
        typed(&mut a, "Ellipse\n0,0,0\n4,0,0\n0,2,0\n");
        assert_eq!(last(&a), "Created ellipse (a=4, b=2)");
        let (p, w) = curve(&a, 0);
        assert_eq!(p.len(), 9);
        assert!(w.iter().any(|w| (w - 1.0).abs() > 1e-6), "rational");
        for (k, q) in [
            (0, [4.0, 0.0, 0.0]),
            (2, [0.0, 2.0, 0.0]),
            (4, [-4.0, 0.0, 0.0]),
        ] {
            assert!(near(p[k], q), "{k}: {:?}", p[k]);
        }
        typed(&mut a, "Polygon\n0,0,0\n5,0,0\n");
        let (p, _) = curve(&a, 1);
        assert_eq!(p.len(), 6);
        assert!(near(p[0], [5.0, 0.0, 0.0]) && near(p[5], p[0]));
        let t = 72f64.to_radians();
        assert!(
            near(p[1], [5.0 * t.cos(), 5.0 * t.sin(), 0.0]),
            "{:?}",
            p[1]
        );
        // Circumscribed: a side midpoint on +x at the radius.
        typed(&mut a, "Polygon\nMode=Circumscribed\n0,0,0\n5,0,0\n");
        let (p, _) = curve(&a, 2);
        let mid = [
            (p[0][0] + p[p.len() - 2][0]) / 2.0,
            (p[0][1] + p[p.len() - 2][1]) / 2.0,
            0.0,
        ];
        assert!(near(mid, [5.0, 0.0, 0.0]), "{mid:?} {}", last(&a));
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        let Geometry::Brep { faces, .. } = &a.scene.doc.objects[3].geometry else {
            panic!("{:?}", a.scene.doc.objects[3].geometry)
        };
        assert_eq!(faces.len(), 1);
        assert!(faces[0].planar);
    }

    /// Split/Trim input flags: every Brep and solid is split exactly by this host; only a
    /// one-face Brep is a single surface (Isocurve), a multi-face one is a polysurface.
    #[test]
    fn surfaces_and_polysurfaces_carry_the_exact_split_flags() {
        use narwhal_command_core::curve_input as ci;
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        let name = a.scene.doc.objects[0].id_string();
        let one = a.curve_data(&name).flags;
        assert_eq!(
            one,
            ci::CURVE_NOT_A_CURVE | ci::CURVE_HOST_SPLITS_EXACT | ci::CURVE_SINGLE_SURFACE
        );
        // An open polysurface: the same face twice is two faces.
        let Geometry::Brep { faces, .. } = &mut a.scene.doc.objects[0].geometry else {
            panic!()
        };
        let f = faces[0].clone();
        faces.push(f);
        let two = a.curve_data(&name).flags;
        assert_eq!(two, ci::CURVE_NOT_A_CURVE | ci::CURVE_HOST_SPLITS_EXACT);
    }

    /// Ellipsoid FromFoci with MarkFoci (#59): the solid and two points, one Undo step.
    #[cfg(feature = "exact")]
    #[test]
    fn ellipsoid_marks_its_foci_in_the_same_step() {
        let mut a = app();
        typed(
            &mut a,
            "Ellipsoid\nFromFoci\nMarkFoci=Yes\n-4,0,0\n4,0,0\n0,3,0\n3\n",
        );
        assert_eq!(last(&a), "Created Ellipsoid1");
        let points: Vec<_> = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(points, [[-4.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);
        assert_eq!(a.scene.doc.objects.len(), 3);
        let d = a.history.authority.as_ref().unwrap();
        let names: Vec<_> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| {
                d.doc
                    .object(narwhal_host_document::Id(o.id))
                    .unwrap()
                    .attributes
                    .name
                    .clone()
            })
            .collect();
        assert_eq!(names, ["Ellipsoid1", "Point1", "Point2"]);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0, "one Undo");
        typed(&mut a, "Redo\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "one Redo");
        // Foci in the same place give one point.
        let mut a = app();
        typed(
            &mut a,
            "Ellipsoid\nFromFoci\nMarkFoci=Yes\n1,0,0\n1,0,0\n4,0,0\n2\n",
        );
        assert_eq!(last(&a), "Created Ellipsoid1");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// AroundCurve and FitPoints (MEASURED `_PrimitiveModesMixin`): the host answers the
    /// session's document queries; Cylinder's modes now run natively too.
    #[cfg(feature = "exact")]
    #[test]
    fn primitive_curve_and_fit_modes_match_python() {
        use std::f64::consts::PI;
        let summary = |a: &App| {
            let o = a.scene.doc.objects.last().expect("an object");
            let d = a.history.authority.as_ref().unwrap();
            let h = d
                .doc
                .object(narwhal_host_document::Id(o.id))
                .unwrap()
                .clone();
            h.master.unwrap().summary.as_ref().clone()
        };
        let line = |a: &mut App| {
            typed(a, "Line\n0,0,0\n10,0,0\n");
            a.scene.doc.objects.last().unwrap().id_string()
        };
        for (script, volume, lo, message) in [
            (
                "Sphere\nAroundCurve\n{L}\n3,1,0\n2\n",
                32.0 * PI / 3.0,
                [1.0, -2.0, -2.0],
                "Created Sphere1 (r=2)",
            ),
            (
                "Cylinder\nAroundCurve\n{L}\n3,1,0\n1\n4\n",
                4.0 * PI,
                [3.0, -1.0, -1.0],
                "Created Cylinder1",
            ),
            (
                "Cone\nAroundCurve\n{L}\n3,1,0\n1\n6\n",
                2.0 * PI,
                [3.0, -1.0, -1.0],
                "Created Cone1",
            ),
            (
                "Sphere\nFitPoints\n1,0,0\n-1,0,0\n0,1,0\n0,0,1\n\n",
                4.0 * PI / 3.0,
                [-1.0, -1.0, -1.0],
                "Created Sphere1 (r=1)",
            ),
            (
                "Cone\nFitPoints\n2,0,0\n0,2,0\n-2,0,0\n\n5\n",
                20.0 * PI / 3.0,
                [-2.0, -2.0, 0.0],
                "Created Cone1",
            ),
            (
                "Cylinder\nFitPoints\n{P}\n\n3\n",
                12.0 * PI,
                [-2.0, -2.0, 0.0],
                "Created Cylinder1",
            ),
            (
                "Cylinder\n2Point\n0,0,0\n4,0,0\n3\n",
                12.0 * PI,
                [0.0, -2.0, 0.0],
                "Created Cylinder1",
            ),
            (
                "TruncatedCone\nAroundCurve\n{L}\n3,1,0\n2\n3\n1\n",
                7.0 * PI,
                [3.0, -2.0, -2.0],
                "Created TruncatedCone1",
            ),
            (
                "TruncatedCone\nFitPoints\n{P}\n\n3\n1\n",
                7.0 * PI,
                [-2.0, -2.0, 0.0],
                "Created TruncatedCone1",
            ),
            (
                "Torus\nAroundCurve\n{L}\n3,1,0\n2\n1\n",
                4.0 * PI * PI,
                [2.0, -3.0, -3.0],
                "Created Torus1",
            ),
            (
                "Torus\nFitPoints\n{P}\n\n1\n",
                4.0 * PI * PI,
                [-3.0, -3.0, -1.0],
                "Created Torus1",
            ),
            (
                "Torus\n2Point\n0,0,0\n4,0,0\n1\n",
                4.0 * PI * PI,
                [-1.0, -3.0, -1.0],
                "Created Torus1",
            ),
            (
                "Tube\nAroundCurve\n{L}\n3,1,0\n2\n1\n5\n",
                15.0 * PI,
                [3.0, -2.0, -2.0],
                "Created Tube1",
            ),
            (
                "Tube\nFitPoints\n{P}\n\n1\n5\n",
                15.0 * PI,
                [-2.0, -2.0, 0.0],
                "Created Tube1",
            ),
            (
                "Tube\n2Point\n0,0,0\n4,0,0\nDiameter\n2\n5\n",
                15.0 * PI,
                [0.0, -2.0, 0.0],
                "Created Tube1",
            ),
            (
                "Ellipsoid\nAroundCurve\n{L}\n3,1,0\n3,2,0\n1\n4\n",
                32.0 * PI / 3.0,
                [-1.0, -2.0, -1.0],
                "Created Ellipsoid1",
            ),
            (
                "Ellipsoid\nFromFoci\nMarkFoci=No\n-4,0,0\n4,0,0\n0,3,0\n2\n",
                40.0 * PI,
                [-5.0, -3.0, -2.0],
                "Created Ellipsoid1",
            ),
            (
                "Pyramid\nAroundCurve\n{L}\nNumSides=4\n3,1,0\n3,2,0\n6\n",
                16.0,
                [3.0, -2.0, -2.0],
                "Created Pyramid1",
            ),
            (
                "TruncatedPyramid\nAroundCurve\n{L}\nNumSides=4\n3,1,0\n3,2,0\n3\n1\n",
                14.0,
                [3.0, -2.0, -2.0],
                "Created TruncatedPyramid1",
            ),
            (
                "Pyramid\nVertical\nNumSides=4\n0,0,0\n2,0,0\n6\n",
                16.0,
                [-2.0, -6.0, -2.0],
                "Created Pyramid1",
            ),
            (
                "Pyramid\nEdge\nFlip=Yes\nNumSides=4\n0,0,0\n2,0,0\n3\n",
                4.0,
                [0.0, -2.0, 0.0],
                "Created Pyramid1",
            ),
            (
                "TruncatedCone\nVertical\n0,0,0\n2\n5,0,0\n3\n1\n",
                7.0 * PI,
                [-2.0, -2.0, 0.0],
                "Created TruncatedCone1",
            ),
            (
                "Cylinder\nVertical\n0,0,0\n2\n5,0,0\n3\n",
                12.0 * PI,
                [-2.0, -2.0, 0.0],
                "Created Cylinder1",
            ),
        ] {
            let mut a = app();
            let l = line(&mut a);
            let mut pts = Vec::new();
            for p in ["2,0,0", "0,2,0", "-2,0,0"] {
                typed(&mut a, &format!("Point\n{p}\n"));
                pts.push(a.scene.doc.objects.last().unwrap().id_string());
            }
            let script = script.replace("{L}", &l).replace("{P}", &pts.join("\n"));
            typed(&mut a, &script);
            assert_eq!(last(&a), message, "{script}: {:?}", a.hud.cmd.transcript());
            let m = summary(&a);
            let v = m["volume"].as_f64().unwrap();
            assert!(
                (v - volume).abs() < 1e-6 * volume,
                "{script}: {v} vs {volume}"
            );
            for k in 0..3 {
                let b = m["bounds"][k].as_f64().unwrap();
                assert!((b - lo[k]).abs() < 1e-6, "{script}: {m:?}");
            }
        }
        // Python's refusals, by name.
        let mut a = app();
        typed(&mut a, "Sphere\nFitPoints\n1,0,0\n2,0,0\n3,0,0\n4,0,0\n\n");
        assert_eq!(
            last(&a),
            "Sphere: FitPoints for Sphere requires at least 4 non-coplanar points"
        );
        typed(&mut a, "Point\n5,5,5\n");
        let p = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("Cone\nAroundCurve\n{p}\n1,1,1\n"));
        assert_eq!(last(&a), format!("Cone: '{p}' is not a curve"));
        // MEASURED `_refresh_size_options`: Diameter is offered as Radius while it applies.
        typed(&mut a, "Sphere\nDiameter\n0,0,0\n");
        let prompt = a.runner.prompt().unwrap_or_default().to_string();
        assert!(
            prompt.starts_with("Diameter")
                && prompt.contains("( Radius ")
                && !prompt.contains(" Diameter "),
            "{prompt}"
        );
    }

    #[cfg(feature = "exact")]
    #[test]
    fn sphere_four_point_vm_flow() {
        let mut a = app();
        for (input, prompt) in [
            (
                "Sphere\n",
                "Center of sphere ( 2Point  3Point  Tangent  AroundCurve  4Point  FitPoints ):",
            ),
            ("4Point\n", "First point:"),
            ("w1,0,0\n", "Second point:"),
            ("w0,1,0\n", "Third point ( Radius ):"),
            ("w-1,0,0\n", "Fourth point ( Radius ):"),
        ] {
            typed(&mut a, input);
            assert_eq!(a.runner.prompt().unwrap().to_string(), prompt);
        }
        typed(&mut a, "w0,0,1\n");
        assert_eq!(last(&a), "Created Sphere1 (r=1)");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let mut a = app();
        typed(&mut a, "Sphere\n0,0,0\n");
        assert_eq!(
            a.runner.prompt().unwrap().to_string(),
            "Radius <1.000> ( Diameter  Orientation  Circumference  Area ):"
        );
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Created Sphere1 (r=1)");
    }

    #[cfg(feature = "exact")]
    #[test]
    fn sphere_four_point_exact_face() {
        let mut a = app();
        // 9 + z² = (9 - z)² gives z = 4, r = 5, not the section radius 3.
        typed(&mut a, "Sphere\n4Point\n3,0,0\n0,3,0\n-3,0,0\n0,0,9\n");
        assert_eq!(last(&a), "Created Sphere1 (r=5)");
        let o = a.scene.doc.objects.last().unwrap();
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!()
        };
        let recipe: serde_json::Value = serde_json::from_str(j).unwrap();
        assert_eq!(recipe["kind"], "face");
        assert_eq!(recipe["a"]["kind"], "sphere");
        assert_eq!(a.scene.exact.get(&o.id).unwrap().faces.len(), 1);
        let d = a.history.authority.as_ref().unwrap();
        let h = d
            .doc
            .object(narwhal_host_document::Id(o.id))
            .unwrap()
            .clone();
        let m = h.master.unwrap().summary;
        assert_eq!(m["airtight"], false, "{m:?}");
        for (i, expected) in [-5., -5., -1., 5., 5., 9.].into_iter().enumerate() {
            assert!(
                (m["bounds"][i].as_f64().unwrap() - expected).abs() < 1e-6,
                "{m:?}"
            );
        }
    }

    #[test]
    fn sphere_four_point_rejects_degenerate_input() {
        for (points, why) in [
            ("1,0,0\n0,1,0\n-1,0,0\n0,-1,0\n", "non-coplanar"),
            ("1,0,0\n2,0,0\n3,0,0\n0,0,1\n", "non-collinear"),
        ] {
            let mut a = app();
            typed(&mut a, &format!("Sphere\n4Point\n{points}"));
            assert!(last(&a).contains(why), "{}", last(&a));
            assert!(a.scene.doc.objects.is_empty());
        }
    }

    /// Sphere/Cone construction modes (MEASURED `_PrimitiveModesMixin`, pure_core solvers):
    /// 2Point, 3Point, Orientation and Vertical, exact, with Python's messages.
    #[cfg(feature = "exact")]
    #[test]
    fn primitive_construction_modes_match_python() {
        use std::f64::consts::PI;
        let summary = |a: &App| {
            let o = a.scene.doc.objects.last().expect("an object");
            let d = a.history.authority.as_ref().unwrap();
            let h = d
                .doc
                .object(narwhal_host_document::Id(o.id))
                .unwrap()
                .clone();
            h.master.unwrap().summary.as_ref().clone()
        };
        for (script, volume, message, lo_x) in [
            (
                "Sphere\n2Point\n0,0,0\n4,0,0\n",
                32.0 * PI / 3.0,
                "Created Sphere1 (r=2)",
                0.0,
            ),
            (
                "Sphere\n3Point\n1,0,0\n0,1,0\n-1,0,0\n",
                4.0 * PI / 3.0,
                "Created Sphere1 (r=1)",
                -1.0,
            ),
            (
                "Sphere\nOrientation\n0,0,0\n0,0,5\n2\n",
                32.0 * PI / 3.0,
                "Created Sphere1 (r=2)",
                -2.0,
            ),
            (
                "Cone\n2Point\n0,0,0\n4,0,0\n6\n",
                8.0 * PI,
                "Created Cone1",
                0.0,
            ),
            (
                "Cone\n2Point\n0,0,0\n4,0,0\n2,0,6\n",
                8.0 * PI,
                "Created Cone1",
                0.0,
            ),
            (
                "Cone\n2Point\n0,0,0\n4,0,0\n\n",
                40.0 * PI / 3.0,
                "Created Cone1",
                0.0,
            ),
            (
                "Cone\n3Point\n1,0,0\n0,1,0\n-1,0,0\n3\n",
                PI,
                "Created Cone1",
                -1.0,
            ),
            (
                "Cone\nVertical\n0,0,0\n2\n5,0,0\n3\n",
                4.0 * PI,
                "Created Cone1",
                -2.0,
            ),
        ] {
            let mut a = app();
            typed(&mut a, script);
            assert_eq!(last(&a), message, "{script}: {:?}", a.hud.cmd.transcript());
            let m = summary(&a);
            let v = m["volume"].as_f64().unwrap();
            assert!(
                (v - volume).abs() < 1e-6 * volume,
                "{script}: {v} vs {volume}"
            );
            let b = m["bounds"][0].as_f64().unwrap();
            assert!((b - lo_x).abs() < 1e-6, "{script}: {m:?}");
            assert_eq!(m["airtight"], serde_json::Value::Bool(true));
        }
        let mut a = app();
        typed(&mut a, "Cone\n2Point\n0,0,0\n0,0,0\n");
        assert_eq!(
            last(&a),
            "Cone: the two ends of the diameter are the same point"
        );
        typed(&mut a, "Sphere\n0,0,0\n2Point\n");
        assert_eq!(last(&a), "Sphere: 2Point is chosen before the first point");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Sticky `<default>`s (MEASURED `_StickySizeMixin`): Sphere, Cone and Cylinder remember
    /// the radius/height last used, Enter accepts them; heights follow Python's signs.
    #[cfg(feature = "exact")]
    #[test]
    fn primitive_sticky_defaults_and_heights_match_python() {
        use std::f64::consts::PI;
        let volume = |a: &App| {
            let o = a.scene.doc.objects.last().expect("an object");
            let d = a.history.authority.as_ref().unwrap();
            let h = d
                .doc
                .object(narwhal_host_document::Id(o.id))
                .unwrap()
                .clone();
            h.master.unwrap().summary["volume"].as_f64().unwrap()
        };
        let mut a = app();
        typed(&mut a, "Sphere\n0,0,0\n3\n");
        typed(&mut a, "Sphere\n9,0,0\n");
        let p = a.runner.prompt().unwrap_or_default().to_string();
        assert!(p.starts_with("Radius <3.000>"), "{p}");
        typed(&mut a, "\n");
        assert!((volume(&a) - 36.0 * PI).abs() < 1e-6, "{}", volume(&a));
        typed(&mut a, "Cone\n0,20,0\n2\n4\n");
        typed(&mut a, "Cone\n9,20,0\n\n\n");
        assert!(
            (volume(&a) - 16.0 * PI / 3.0).abs() < 1e-6,
            "{}",
            volume(&a)
        );
        typed(&mut a, "Cylinder\n0,40,0\n2\n3\n");
        typed(&mut a, "Cylinder\n9,40,0\n\n\n");
        assert!((volume(&a) - 12.0 * PI).abs() < 1e-6, "{}", volume(&a));
        // MEASURED `ConeCmd.execute`: a typed negative height ends the command.
        let n = a.scene.doc.objects.len();
        typed(&mut a, "Cone\n0,60,0\n2\n-3\n");
        assert_eq!(last(&a), "Radius and height must be positive");
        assert_eq!(a.scene.doc.objects.len(), n);
        // MEASURED `make_pyramid`: a typed negative height builds below the CPlane.
        typed(&mut a, "Pyramid\nNumSides\n4\n0,80,0\n1,81,0\n-6\n");
        assert!((volume(&a) - 8.0).abs() < 1e-6, "{}", volume(&a));
        // The torus recipe's refusal, as Python reports it.
        typed(&mut a, "Torus\n0,0,0\n2\n3\n");
        assert_eq!(
            last(&a),
            "Torus: a torus needs 0 < minor radius < major radius (got major 2, minor 3); \
             a spindle or horn torus intersects itself"
        );
    }

    /// Solid primitives (worker A parity): each is ONE exact recipe solid with the analytic
    /// faces, airtightness and closed-form volume of its Python twin (`bridge.make_*`).
    #[cfg(feature = "exact")]
    #[test]
    fn solid_primitives_are_exact_analytic_solids() {
        use std::f64::consts::PI;
        let summary = |a: &App| {
            let o = a.scene.doc.objects.last().expect("an object");
            let d = a.history.authority.as_ref().unwrap();
            let h = d
                .doc
                .object(narwhal_host_document::Id(o.id))
                .unwrap()
                .clone();
            assert!(h.geometry.recipe().is_some(), "a recipe solid");
            h.master.expect("an OCCT master").summary.as_ref().clone()
        };
        let pent = |r: f64| 2.5 * r * r * (2.0 * PI / 5.0).sin();
        let cases: Vec<(&str, serde_json::Value, Option<bool>, f64, &str)> = vec![
            (
                "Sphere\n0,0,0\n2\n",
                serde_json::json!({"SPHERE": 1}),
                Some(true),
                4.0 / 3.0 * PI * 8.0,
                "Created Sphere1 (r=2)",
            ),
            (
                "Sphere\nDiameter\n1,2,3\n6\n",
                serde_json::json!({"SPHERE": 1}),
                Some(true),
                4.0 / 3.0 * PI * 27.0,
                "Created Sphere1 (r=3)",
            ),
            (
                "Cone\n0,0,0\n2\n5\n",
                serde_json::json!({"CONE": 1, "PLANE": 1}),
                Some(true),
                PI * 4.0 * 5.0 / 3.0,
                "Created Cone1",
            ),
            (
                "Cone\n0,0,0\n\n\n",
                serde_json::json!({"CONE": 1, "PLANE": 1}),
                Some(true),
                PI * 10.0 / 3.0,
                "Created Cone1",
            ),
            (
                "Torus\n0,0,0\n5\n1.5\n",
                serde_json::json!({"TORUS": 1}),
                Some(true),
                2.0 * PI * PI * 5.0 * 2.25,
                "Created Torus1",
            ),
            (
                "Ellipsoid\n0,0,0\n2,0,0\n3\n4\n",
                serde_json::json!({"BSPLINE": 1}),
                Some(true),
                4.0 / 3.0 * PI * 24.0,
                "Created Ellipsoid1",
            ),
            (
                "TruncatedCone\n0,0,0\n2\n8\n1\n",
                serde_json::json!({"CONE": 1, "PLANE": 2}),
                Some(true),
                PI * 8.0 * (4.0 + 2.0 + 1.0) / 3.0,
                "Created TruncatedCone1",
            ),
            (
                "Tube\n0,0,0\n3\n4\n7\n",
                serde_json::json!({"CYLINDER": 2, "PLANE": 2}),
                Some(true),
                PI * 7.0 * (16.0 - 9.0),
                "Created Tube1",
            ),
            // #59: sizes as diameters, both ways along the axis, a base from two points.
            (
                "Torus\n0,0,0\nDiameter\n10\n3\n",
                serde_json::json!({"TORUS": 1}),
                Some(true),
                2.0 * PI * PI * 5.0 * 2.25,
                "Created Torus1",
            ),
            (
                "Tube\n0,0,0\n3\n4\nBothSides\n7\n",
                serde_json::json!({"CYLINDER": 2, "PLANE": 2}),
                Some(true),
                PI * 14.0 * (16.0 - 9.0),
                "Created Tube1",
            ),
            (
                "TruncatedCone\n2Point\n-2,0,0\n2,0,0\n8\nDiameter\n2\n",
                serde_json::json!({"CONE": 1, "PLANE": 2}),
                Some(true),
                PI * 8.0 * (4.0 + 2.0 + 1.0) / 3.0,
                "Created TruncatedCone1",
            ),
            (
                "TruncatedCone\nDirectionConstraint=None\n0,0,0\n2\n3,0,4\n1\n",
                serde_json::json!({"CONE": 1, "PLANE": 2}),
                Some(true),
                PI * 5.0 * (4.0 + 2.0 + 1.0) / 3.0,
                "Created TruncatedCone1",
            ),
            (
                "Torus\nDirectionConstraint=None\n0,0,0\n3,0,4\n1\n",
                serde_json::json!({"TORUS": 1}),
                Some(true),
                2.0 * PI * PI * 5.0,
                "Created Torus1",
            ),
            (
                "Tube\nDirectionConstraint=None\n0,0,0\nDiameter\n4\n2\n3,0,4\n",
                serde_json::json!({"CYLINDER": 2, "PLANE": 2}),
                Some(true),
                PI * 5.0 * (4.0 - 1.0),
                "Created Tube1",
            ),
            (
                "Pyramid\n0,0,0\n2\n\n3\n",
                serde_json::json!({"PLANE": 6}),
                Some(true),
                pent(2.0) * 3.0 / 3.0,
                "Created Pyramid1",
            ),
            (
                "Pyramid\nNumSides\n4\n0,0,0\n1,1,0\n6\n",
                serde_json::json!({"PLANE": 5}),
                Some(true),
                4.0 * 6.0 / 3.0,
                "Created Pyramid1",
            ),
            (
                "TruncatedPyramid\n0,0,0\n2\n\n3\n1\n",
                serde_json::json!({"PLANE": 7}),
                Some(true),
                3.0 / 3.0 * (pent(2.0) + pent(1.0) + (pent(2.0) * pent(1.0)).sqrt()),
                "Created TruncatedPyramid1",
            ),
            // #59: a star has 2n sides; its area is n * r1 * r2 * sin(180/n).
            (
                "Pyramid\nNumSides=6\nStar\n0,0,0\n2,0,0\n1\n3\n",
                serde_json::json!({"PLANE": 13}),
                Some(true),
                6.0,
                "Created Pyramid1",
            ),
            (
                "TruncatedPyramid\nNumSides=6\nStar\n0,0,0\n2,0,0\n1\n3\n1\n",
                serde_json::json!({"PLANE": 14}),
                Some(true),
                6.0 + 1.5 + 3.0,
                "Created TruncatedPyramid1",
            ),
            (
                "Pyramid\nNumSides=4\nEdge\n0,0,0\n2,0,0\n3\n",
                serde_json::json!({"PLANE": 5}),
                Some(true),
                4.0,
                "Created Pyramid1",
            ),
            (
                "Pyramid\nNumSides=4\nDirectionConstraint=None\n0,0,0\n2,0,0\n3,0,4\n",
                serde_json::json!({"PLANE": 5}),
                Some(true),
                8.0 * 5.0 / 3.0,
                "Created Pyramid1",
            ),
            (
                "Pyramid\nSolid=No\nNumSides=6\nStar\n0,0,0\n2,0,0\n1\n3\n",
                serde_json::json!({"PLANE": 12}),
                Some(false),
                0.0,
                "Created Pyramid1",
            ),
            (
                "Torus\nFixInnerDimension=Yes\n0,0,0\n4\n6\n",
                serde_json::json!({"TORUS": 1}),
                Some(true),
                2.0 * PI * PI * 5.0,
                "Created Torus1",
            ),
            (
                "Pyramid\nSolid\nNo\n0,0,0\n2\n\n3\n",
                serde_json::json!({"PLANE": 5}),
                Some(false),
                0.0,
                "Created Pyramid1",
            ),
            (
                "Cone\nSolid\nNo\n0,0,0\n2\n5\n",
                serde_json::json!({"CONE": 1}),
                Some(false),
                0.0,
                "Created Cone1",
            ), // Cylinder Solid=No: the one exact cylindrical face, both ends open.
            (
                "Cylinder\nSolid\nNo\n0,0,0\n2\n5\n",
                serde_json::json!({"CYLINDER": 1}),
                Some(false),
                0.0,
                "Created Cylinder1",
            ),
            // BothSides: one exact 3-face cylinder of height 2h.
            (
                "Cylinder\n0,0,0\n2\nBothSides\n5\n",
                serde_json::json!({"CYLINDER": 1, "PLANE": 2}),
                Some(true),
                PI * 4.0 * 10.0,
                "Created Cylinder1",
            ),
        ];
        for (script, faces, airtight, volume, message) in cases {
            let mut a = app();
            typed(&mut a, script);
            assert_eq!(
                a.scene.doc.objects.len(),
                1,
                "{script}: {:?}",
                a.hud.cmd.transcript()
            );
            assert_eq!(last(&a), message, "{script}");
            let m = summary(&a);
            assert_eq!(m["face_types"], faces, "{script}: {m:?}");
            assert_eq!(
                m["airtight"],
                serde_json::Value::Bool(airtight.unwrap()),
                "{script}"
            );
            if airtight == Some(true) {
                let v = m["volume"].as_f64().unwrap();
                assert!(
                    (v - volume).abs() < 1e-6 * volume,
                    "{script}: {v} vs {volume}"
                );
            }
            // one Undo removes it
            typed(&mut a, "Undo\n");
            assert!(a.scene.doc.objects.is_empty(), "{script}");
        }
        // Refused by name, nothing built; Esc builds nothing.
        // (Tube WallThickness is built now -- B41 item 12 -- and tested in primitives.)
        {
            let (script, needle) = ("Torus\n0,0,0\n2\n3\n", "spindle or horn");
            let mut a = app();
            typed(&mut a, script);
            assert!(
                a.hud.cmd.transcript().iter().any(|l| l.contains(needle)),
                "{script}: {:?}",
                a.hud.cmd.transcript()
            );
            assert!(a.scene.doc.objects.is_empty());
        }
    }

    /// GEOMETRY RULE (exact geometry): every typed solid producer is ANALYTIC in the
    /// exact master, after a .narwhal and a .3dm round trip, and in exported STEP: a Box
    /// is 6 PLANE faces, never 6 B-spline patches. MEASURED defect: the typed Box was a
    /// master-less openNURBS box (bilinear NURBS faces), so Properties, booleans and STEP
    /// saw `BSPLINE 6`.
    #[cfg(feature = "exact")]
    #[test]
    fn typed_solids_are_analytic_in_master_files_and_step() {
        let dir = std::env::temp_dir().join(format!("nw-analytic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let check = |a: &mut App, what: &str, want: &str| {
            let id = narwhal_host_document::Id(a.scene.doc.objects.last().unwrap().id);
            let auth = a.history.authority.as_mut().unwrap();
            let summary = auth.doc.exact_solid_summary(id).unwrap();
            assert!(!summary.contains("BSPLINE"), "{what}: {summary}");
            assert_eq!(summary, want, "{what} master");
            let step = dir.join(format!("{what}.step"));
            auth.export(&[id], &step).unwrap();
            let text = std::fs::read_to_string(&step).unwrap();
            assert!(
                !text.contains("B_SPLINE_SURFACE"),
                "{what}: STEP has B-spline faces"
            );
            for name in ["s.narwhal", "s.3dm"] {
                let path = dir.join(format!("{what}-{name}"));
                auth.save(&path).unwrap();
                let (b, _) = crate::authority::Authority::open(&path).unwrap();
                let m = b.doc.exact_solid_summary(id).unwrap();
                assert_eq!(m, want, "{what} reopened from {name}");
            }
        };
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n3,2,0\n4\n");
        check(&mut a, "box", "6 faces: Plane 6, closed");
        let bx = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, "Box\n0,0,0\n-3,-2,0\n4\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "a second box");
        check(&mut a, "box-negative", "6 faces: Plane 6, closed");
        typed(&mut a, "Cylinder\n1.5,1,-1\n0.5\n6\n");
        check(&mut a, "cylinder", "3 faces: Plane 2, Cylinder 1, closed");
        let cyl = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, "Sphere\n10,0,0\n2\n");
        check(&mut a, "sphere", "1 faces: Sphere 1, closed");
        typed(&mut a, "Cone\n20,0,0\n2\n5\n");
        check(&mut a, "cone", "2 faces: Plane 1, Cone 1, closed");
        typed(&mut a, "Circle\n30,0,0\n2\n");
        a.scene.selected = vec![(a.scene.doc.objects.len() - 1) as u32];
        typed(&mut a, "ExtrudeCrv\nSolid=Yes\n5\n");
        check(&mut a, "extrude", "3 faces: Plane 2, Cylinder 1, closed");
        a.scene.selected.clear();
        typed(&mut a, &format!("BooleanDifference\n{bx}\n\n{cyl}\n\n"));
        check(&mut a, "difference", "7 faces: Plane 6, Cylinder 1, closed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The box held by the document: its id, its recipe and its OCCT master's summary.
    #[cfg(feature = "exact")]
    fn held_box(a: &App) -> ([u8; 16], serde_json::Value, serde_json::Value) {
        let o = a.scene.doc.objects.last().expect("an object");
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("not a recipe solid: {:?}", o.geometry)
        };
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let held = doc.object(narwhal_host_document::Id(o.id)).unwrap();
        assert!(held.geometry.recipe().is_some(), "the document has it too");
        let master = held.master.as_ref().expect("an OCCT master");
        (
            o.id,
            serde_json::from_str(j).unwrap(),
            serde_json::Value::Object(master.summary.as_ref().clone()),
        )
    }

    /// Box (#487): one recipe solid of 6 planar faces, airtight. One Undo removes it, Redo
    /// brings the same solid back, and so do both file formats.
    #[cfg(feature = "exact")]
    #[test]
    fn box_is_one_exact_recipe_solid_through_undo_redo_and_reload() {
        let mut a = app();
        // Typed length 10 and width 4; Enter takes the width as the height.
        typed(&mut a, "Box\n1,2,3\n10\n4\n\n");
        assert_eq!(last(&a), "Created Box1");
        let made = held_box(&a);
        assert_eq!(
            made.1,
            serde_json::json!({"kind": "box", "dx": 10.0, "dy": 4.0, "dz": 4.0, "xform":
                [1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 2.0, 0.0, 0.0, 1.0, 3.0, 0.0, 0.0, 0.0, 1.0]})
        );
        assert_eq!(made.2["face_types"], serde_json::json!({"PLANE": 6}));
        assert_eq!(made.2["airtight"], true);
        assert!((made.2["volume"].as_f64().unwrap() - 160.0).abs() < 1e-9);

        assert_eq!(undos(&a), 1);
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "Redo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(held_box(&a), made);

        let dir = std::env::temp_dir().join(format!("nw-box-487-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ext in ["narwhal", "3dm"] {
            let path = dir.join(format!("box.{ext}"));
            typed(&mut a, &format!("SaveAs {}\n", path.display()));
            let mut b = app();
            typed(&mut b, &format!("Open {}\n", path.display()));
            assert_eq!(b.scene.doc.objects.len(), 1, "{ext}: {}", last(&b));
            assert_eq!(held_box(&b), made, "{ext}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every choice of first corner and of height side, in a CPlane that is not the world's:
    /// the same box space, placed by a rotation and never by a mirror image.
    #[cfg(feature = "exact")]
    #[test]
    fn box_corners_in_any_order_give_the_same_exact_solid() {
        // Front: x right, y up in world z, normal towards -y.
        let front = narwhal_command_core::protocol::CPlane {
            origin: [0.0; 3],
            x: [1.0, 0.0, 0.0],
            y: [0.0, 0.0, 1.0],
            z: [0.0, -1.0, 0.0],
        };
        for (x0, x1) in [(-1.0, 1.0), (1.0, -1.0)] {
            for (z0, z1) in [(0.0, 3.0), (3.0, 0.0)] {
                for (height, y) in [(4.0, [-2.0, 2.0]), (-4.0, [2.0, 6.0])] {
                    let case = format!("{x0} {z0} {height}");
                    let mut a = app();
                    a.perform(Effect::Box([x0, 2.0, z0], [x1, 2.0, z1], height, front))
                        .unwrap();
                    let (_, recipe, summary) = held_box(&a);
                    let m = |r: usize, c: usize| recipe["xform"][4 * r + c].as_f64().unwrap();
                    let det = m(0, 0) * (m(1, 1) * m(2, 2) - m(1, 2) * m(2, 1))
                        - m(0, 1) * (m(1, 0) * m(2, 2) - m(1, 2) * m(2, 0))
                        + m(0, 2) * (m(1, 0) * m(2, 1) - m(1, 1) * m(2, 0));
                    assert!((det - 1.0).abs() < 1e-12, "{case}: a mirrored frame, {det}");
                    assert_eq!(summary["airtight"], true, "{case}");
                    let volume = summary["volume"].as_f64().unwrap();
                    assert!((volume - 24.0).abs() < 1e-9, "{case}: {volume}");
                    let (lo, hi) = geom::bounds(&a.scene.doc.objects[0].geometry).unwrap();
                    assert!(
                        near(lo, [-1.0, y[0], 0.0]) && near(hi, [1.0, y[1], 3.0]),
                        "{case}: {lo:?} {hi:?}"
                    );
                }
            }
        }
    }

    /// A box without volume that gets past the prompts is refused by name.
    #[test]
    fn a_box_effect_without_volume_is_refused() {
        let plane = narwhal_command_core::protocol::CPlane::WORLD_TOP;
        for (to, height) in [
            ([0.0, 4.0, 0.0], 2.0),
            ([3.0, 0.0, 0.0], 2.0),
            ([3.0, 4.0, 0.0], 0.0),
        ] {
            let mut a = app();
            let refused = a.perform(Effect::Box([0.0; 3], to, height, plane));
            assert_eq!(refused, Err("the box has no volume".to_string()));
            assert!(a.scene.doc.objects.is_empty());
        }
    }

    /// Box refusals and Esc at every step leave the document and its history alone.
    #[test]
    fn a_refused_or_cancelled_box_changes_nothing() {
        for (script, says) in [
            ("Box\n0,0,0\n3,4,0\n0\n", "Height must be positive"),
            ("Box\n0,0,0\n5,0,0\n2\n", "Box: the two corners must differ"),
            ("Box\n\u{1b}", "Box cancelled"),
            ("Box\n0,0,0\n\u{1b}", "Box cancelled"),
            ("Box\n0,0,0\n10\n\u{1b}", "Box cancelled"),
            ("Box\n0,0,0\n10\n4\n\u{1b}", "Box cancelled"),
            ("Box\nCenter\n0,0,0\n3,1,0\n\u{1b}", "Box cancelled"),
            (
                "Box\nDiagonal\n0,0,0\n3,4,0\n\u{1b}",
                "Box: the two corners must differ in all three directions",
            ),
        ] {
            let mut a = app();
            typed(&mut a, script);
            let t = a.hud.cmd.transcript().join("\n");
            assert!(t.contains(says), "{script:?}: {t}");
            assert!(a.scene.doc.objects.is_empty(), "{script:?}");
            assert!(a.runner.active_name().is_none(), "{script:?}");
            let doc = a.history.authority.as_ref().map(|h| h.doc.undo_count());
            assert_eq!(doc.unwrap_or(0), 0, "{script:?}");
        }
    }

    /// Box's options (#221): each draws one box where its picks say, in one Undo step.
    #[test]
    fn every_box_option_draws_one_box_and_one_undo_removes_it() {
        for (script, lo, hi, volume) in [
            (
                "Diagonal\n4,7,9\n1,2,3\n",
                [1.0, 2.0, 3.0],
                [4.0, 7.0, 9.0],
                90.0,
            ),
            // A 5 x 10 base along (4,3); Enter takes the width, 10.
            (
                "3Point\n0,0,2\n4,3,2\n-6,8,2\n\n",
                [-6.0, 0.0, 2.0],
                [4.0, 11.0, 12.0],
                500.0,
            ),
            (
                "EdgeMidpoint\n1,1,1\n4,1,1\n9,3,1\n7\n",
                [-2.0, 1.0, 1.0],
                [4.0, 3.0, 8.0],
                84.0,
            ),
            // Below the edge and to its right.
            (
                "Vertical\n1,1,0\n5,1,0\n-3\n-2\n",
                [1.0, -1.0, -3.0],
                [5.0, 1.0, 0.0],
                24.0,
            ),
            (
                "Center\n1,2,3\n3,5,3\n4\n",
                [-1.0, -1.0, 3.0],
                [3.0, 5.0, 7.0],
                96.0,
            ),
        ] {
            let mut a = app();
            typed(&mut a, &format!("Box\n{script}"));
            assert_eq!(a.scene.doc.objects.len(), 1, "{script:?}: {}", last(&a));
            let (l, h) = geom::bounds(&a.scene.doc.objects[0].geometry).unwrap();
            assert!(near(l, lo) && near(h, hi), "{script:?}: {l:?} {h:?}");
            #[cfg(feature = "exact")]
            {
                let (_, recipe, summary) = held_box(&a);
                assert_eq!(recipe["kind"], "box");
                assert_eq!(summary["face_types"], serde_json::json!({"PLANE": 6}));
                assert_eq!(summary["airtight"], true);
                assert!((summary["volume"].as_f64().unwrap() - volume).abs() < 1e-9);
            }
            let _ = volume;
            assert_eq!(undos(&a), 1, "{script:?}");
            typed(&mut a, "Undo\n");
            assert!(a.scene.doc.objects.is_empty(), "{script:?}");
        }
    }

    /// An exact OCCT cylinder recipe in the active CPlane (3 faces in OCCT).
    #[cfg(feature = "exact")]
    #[test]
    fn cylinder_is_an_exact_recipe_solid() {
        let mut a = app();
        typed(&mut a, "Cylinder\n1,2,0\n2\n5\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &a.scene.doc.objects[0].geometry
        else {
            panic!(
                "{} {:?}",
                last(&a),
                a.scene.doc.objects.first().map(|o| &o.geometry)
            )
        };
        let v: serde_json::Value = serde_json::from_str(j).unwrap();
        assert_eq!(v["kind"], "cylinder");
        assert_eq!(v["radius"], 2.0);
        assert_eq!(v["height"], 5.0);
        let x: Vec<f64> = v["xform"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_f64().unwrap())
            .collect();
        assert_eq!(
            x,
            vec![1., 0., 0., 1., 0., 1., 0., 2., 0., 0., 1., 0., 0., 0., 0., 1.]
        );
        assert!(a.scene.exact.errors(&a.scene.doc).is_empty());
    }

    /// MEASURED (reference): Rotate with Copy=Yes asks for another angle after each copy
    /// until Enter; every copy is exact and ONE Undo removes them all.
    #[test]
    fn rotate_copy_loops_until_enter_with_one_undo() {
        let (mut a, l) = with_line();
        let u = undos(&a);
        typed(&mut a, &format!("Rotate\n{l}\n\nCopy=Yes\n0,0,0\n90\n"));
        assert!(
            a.prompt().starts_with("Angle or first reference point"),
            "{}",
            a.prompt()
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "nothing is made before Enter");
        typed(&mut a, "180\n\n");
        assert_eq!(last(&a), "Rotated 2 copy(ies)");
        assert_eq!(a.scene.doc.objects.len(), 3);
        let ends: Vec<P3> = (1..3).map(|k| curve(&a, k).0[1]).collect();
        for q in [[0.0, 3.0, 0.0], [-3.0, 0.0, 0.0]] {
            assert!(ends.iter().any(|e| near(*e, q)), "{q:?} in {ends:?}");
        }
        assert_eq!(undos(&a), u + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Reference help (ArrayLinear Preview=Yes, the default): at "Second reference
    /// point" the copies follow the cursor; Preview=No draws only the rubber band.
    #[test]
    fn array_linear_previews_the_copies() {
        let (mut a, l) = with_line();
        typed(&mut a, &format!("ArrayLinear\n{l}\n\n3\n0,0,0\n"));
        assert!(
            a.prompt().starts_with("Second reference point"),
            "{}",
            a.prompt()
        );
        let (x, y) = snap::project(a.scene.camera(), [0.0, 4.0, 0.0]).unwrap();
        a.cursor(x, y);
        let with = a.hud.marks.preview.len();
        assert_eq!(
            a.array_linear_ghost_wires([0.0, 4.0, 0.0]).len(),
            2,
            "two ghost copies"
        );
        typed(&mut a, "Preview=No\n");
        a.cursor(x, y);
        let without = a.hud.marks.preview.len();
        assert!(a.array_linear_ghost_wires([0.0, 4.0, 0.0]).is_empty());
        assert!(with >= without + 2, "copies drawn: {with} vs {without}");
    }

    #[test]
    fn arrays_copy_exactly_with_one_undo() {
        let (mut a, l) = with_line();
        let u = undos(&a);
        typed(&mut a, &format!("ArrayLinear\n{l}\n\n3\n0,0,0\n0,4,0\n"));
        assert_eq!(last(&a), "Created 2 array element(s)");
        assert_eq!(a.scene.doc.objects.len(), 3);
        let (p, _) = curve(&a, 2);
        assert!(near(p[0], [1.0, 8.0, 0.0]), "{p:?}");
        assert_eq!(undos(&a), u + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, &format!("ArrayPolar\n{l}\n\n0,0,0\n4\n360\n\n"));
        assert_eq!(last(&a), "Created 3 array element(s)");
        let ends: Vec<P3> = (1..4).map(|k| curve(&a, k).0[0]).collect();
        for q in [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]] {
            assert!(ends.iter().any(|e| near(*e, q)), "{q:?} in {ends:?}");
        }
        typed(&mut a, "Undo\n");
        // The accept step previews the copies; Rotate=No translates them about the
        // line's centre (2,0,0) without turning them, still ONE Undo.
        let u = undos(&a);
        typed(&mut a, &format!("ArrayPolar\n{l}\n\n0,0,0\n4\n360\n"));
        assert_eq!(a.array_polar_ghost_wires().len(), 3, "a preview per copy");
        typed(&mut a, "Rotate\n");
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Created 3 array element(s)");
        assert_eq!(undos(&a), u + 1);
        for k in 1..4 {
            let (p, _) = curve(&a, k);
            assert!((p[1][0] - p[0][0] - 2.0).abs() < 1e-9, "unturned: {p:?}");
            assert!((p[1][1] - p[0][1]).abs() < 1e-9, "unturned: {p:?}");
        }
        let starts: Vec<P3> = (1..4).map(|k| curve(&a, k).0[0]).collect();
        for q in [[-1.0, 2.0, 0.0], [-3.0, 0.0, 0.0], [-1.0, -2.0, 0.0]] {
            assert!(starts.iter().any(|e| near(*e, q)), "{q:?} in {starts:?}");
        }
        typed(&mut a, "Undo\n");
        typed(&mut a, &format!("Array\n{l}\n\n2\n2\n1\n5\n5\n\n"));
        assert_eq!(last(&a), "Created 3 array element(s)");
        let ends: Vec<P3> = (1..4).map(|k| curve(&a, k).0[0]).collect();
        for q in [[6.0, 0.0, 0.0], [1.0, 5.0, 0.0], [6.0, 5.0, 0.0]] {
            assert!(ends.iter().any(|e| near(*e, q)), "{q:?} in {ends:?}");
        }
    }
}

#[cfg(test)]
mod mouse_selection {
    use super::tests::{four_views, typed};
    use super::*;

    /// Screen position of world point `p` in the active view.
    fn at(a: &App, p: P3) -> (f64, f64) {
        snap::project(&a.scene.views[a.scene.active].camera, p).unwrap()
    }

    fn drag(a: &mut App, from: (f64, f64), to: (f64, f64), shift: bool) {
        a.press_with(from.0, from.1, shift, false);
        a.cursor(to.0, to.1);
        a.release(to.0, to.1);
    }

    /// Two lines: 0 along y = 0, 1 from (2, 3) to (6, 3).
    fn two_lines() -> App {
        let mut a = four_views();
        a.scene.active = 0; // Top
                            // The Gumball (on by default) would take presses near the selection.
        a.hud.toggle("gumball");
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n2,3,0\n6,3,0\n");
        a.scene.selected.clear();
        a
    }

    /// Left-to-right is a Window (whole object inside), right-to-left a Crossing
    /// (touching is enough); Shift adds; the rectangle is drawn while dragging.
    #[test]
    fn window_and_crossing_rectangles() {
        let mut a = two_lines();
        // Corners well clear of both lines (a press within the pick aperture of a line
        // is a pick, not a rectangle).
        let (p, q) = (at(&a, [-2.0, -2.0, 0.0]), at(&a, [5.0, 6.0, 0.0]));
        // Window around line 0 entirely and line 1 only partly: line 0.
        a.press_with(p.0, p.1, false, false);
        a.cursor(q.0, q.1);
        assert_eq!(
            a.hud.sel_rect,
            Some([p.0, p.1, q.0, q.1]),
            "rectangle shown"
        );
        a.release(q.0, q.1);
        assert_eq!(a.hud.sel_rect, None);
        assert_eq!(a.scene.selected, vec![0]);
        assert_eq!(super::tests::last(&a), "Window selection: 1 object");
        // With line 0 selected its automatic grips are visible, and a rectangle then
        // picks grips only (MEASURED ui_core selection_drag_end DragControlPoints):
        // both of line 0's grips, the object selection kept.
        drag(&mut a, q, p, false);
        assert_eq!(a.scene.selected, vec![0]);
        assert_eq!(a.sel_points.len(), 2);
        assert_eq!(super::tests::last(&a), "Crossing selection: 2 objects");
        // The same rectangle dragged right to left from nothing selected is a
        // Crossing: both.
        a.scene.selected.clear();
        a.sync();
        drag(&mut a, q, p, false);
        assert_eq!(a.scene.selected, vec![0, 1]);
        assert_eq!(super::tests::last(&a), "Crossing selection: 2 objects");
        // A window around line 1 only, with Shift, adds to an empty-then-0 selection
        // (line 0's automatic grips suppressed by PointsOff, so rectangles pick objects).
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOff\n");
        let (r, s) = (at(&a, [0.0, 2.2, 0.0]), at(&a, [8.0, 5.0, 0.0]));
        drag(&mut a, r, s, true);
        assert_eq!(a.scene.selected, vec![0, 1]);
        // A plain window over nothing clears.
        let (e, f) = (at(&a, [10.0, 10.0, 0.0]), at(&a, [12.0, 12.0, 0.0]));
        drag(&mut a, e, f, false);
        assert!(a.scene.selected.is_empty());
        assert_eq!(super::tests::last(&a), "Window selection: 0 objects");
    }

    /// #1031: a press ON an object is a pick however the hand jitters (5 px here,
    /// beyond the 3 px click tolerance, would otherwise be a tiny rectangle that
    /// selects nothing); Alt forces the rectangle.
    /// SelWindow / SelCrossing: press, drag (the rectangle is drawn), release (reference
    /// help: drag a selection rectangle); clicking two corners still works.
    #[test]
    fn sel_window_and_crossing_drag_a_rectangle() {
        let mut a = two_lines();
        let (p, q) = (at(&a, [-2.0, -2.0, 0.0]), at(&a, [5.0, 6.0, 0.0]));
        typed(&mut a, "SelWindow\n");
        a.press_with(p.0, p.1, false, false);
        a.cursor(q.0, q.1);
        assert_eq!(a.hud.sel_rect, Some([p.0, p.1, q.0, q.1]), "band shown");
        a.release(q.0, q.1);
        assert_eq!(a.hud.sel_rect, None);
        assert!(a.sel_rect_cmd.is_none());
        assert_eq!(a.scene.selected, vec![0]);
        // Crossing, dragged left to right: drawn right to left (green) and catches both.
        a.scene.selected.clear();
        typed(&mut a, "SelCrossing\n");
        let r = at(&a, [3.0, 6.0, 0.0]);
        a.press_with(p.0, p.1, false, false);
        a.cursor(r.0, r.1);
        assert_eq!(a.hud.sel_rect, Some([r.0, p.1, p.0, r.1]));
        a.release(r.0, r.1);
        assert_eq!(a.scene.selected, vec![0, 1]);
        // Two clicks: the band follows the pointer between them.
        a.scene.selected.clear();
        typed(&mut a, "SelWindow\n");
        a.click(p.0, p.1);
        assert!(a.sel_rect_cmd.is_some());
        a.cursor(q.0, q.1);
        assert!(a.hud.sel_rect.is_some());
        a.click(q.0, q.1);
        assert_eq!((a.hud.sel_rect, a.scene.selected.clone()), (None, vec![0]));
    }

    #[test]
    fn a_press_on_an_object_is_a_pick_despite_5px_jitter_and_alt_forces_a_window() {
        let mut a = two_lines();
        let (x, y) = at(&a, [2.0, 0.0, 0.0]);
        drag(&mut a, (x, y), (x + 5.0, y + 5.0), false);
        assert_eq!(
            a.scene.selected,
            vec![0],
            "jitter on an object is still a pick"
        );
        assert_eq!(a.hud.sel_rect, None);
        a.scene.selected.clear();
        a.alt = true;
        a.press_with(x, y, false, false);
        a.cursor(x + 5.0, y + 5.0);
        assert!(a.hud.sel_rect.is_some(), "Alt: the rectangle");
        a.release(x + 5.0, y + 5.0);
        assert!(
            a.scene.selected.is_empty(),
            "Alt + drag is a window: nothing inside"
        );
        // From empty space, 5 px is a (tiny) rectangle, not a click on the line.
        a.alt = false;
        let (u, v) = at(&a, [-2.0, 1.5, 0.0]);
        a.scene.selected = vec![1];
        typed(&mut a, "PointsOff\n");
        drag(&mut a, (u, v), (u + 5.0, v + 5.0), false);
        assert!(a.scene.selected.is_empty());
        // With line 1's automatic grips visible the same tiny rectangle picks grips
        // only (none here) and keeps the object selection (ui_core DragControlPoints).
        a.scene.selected = vec![1];
        a.sync();
        drag(&mut a, (u, v), (u + 5.0, v + 5.0), false);
        assert_eq!(a.scene.selected, vec![1]);
    }

    /// MEASURED (pair selection/select_kinds, steps 05-08): with exactly one object
    /// selected -- a solid box included -- today treats a rectangle as a control-point
    /// window: "Window selection: 0 objects" and the box stays selected. Escape during the
    /// held drag abandons it: nothing logged, nothing changed.
    #[test]
    fn one_selected_box_keeps_its_selection_and_escape_abandons_a_drag() {
        let mut a = two_lines();
        typed(&mut a, "Box\n8,0,0\n10,2,0\n2\n");
        let boxk = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![boxk];
        a.sync();
        let (p, q) = (at(&a, [-1.0, 4.0, 0.0]), at(&a, [7.0, -1.0, 0.0]));
        drag(&mut a, p, q, false);
        assert_eq!(a.scene.selected, vec![boxk], "the box stays selected");
        assert_eq!(super::tests::last(&a), "Window selection: 0 objects");
        let lines = a.hud.cmd.transcript().len();
        a.press_with(p.0, p.1, false, false);
        a.cursor(q.0, q.1);
        assert!(a.hud.sel_rect.is_some());
        a.key(Key::Esc, 0, "");
        assert_eq!(a.hud.sel_rect, None);
        a.cursor(q.0 + 3.0, q.1 + 3.0);
        a.release(q.0 + 3.0, q.1 + 3.0);
        assert_eq!(a.hud.cmd.transcript().len(), lines, "nothing logged");
        assert_eq!(a.scene.selected, vec![boxk], "nothing changed");
        // Two selected objects: rectangles pick objects as before.
        a.scene.selected = vec![0, boxk];
        a.sync();
        drag(&mut a, p, q, false);
        assert_eq!(a.scene.selected, vec![0, 1]);
    }
}

#[cfg(test)]
mod gumball_wiring {
    use super::tests::{four_views, typed};
    use super::*;
    use narwhal_host_gumball as hg;

    /// The line's Euclidean control points.
    fn cvs(a: &App, k: usize) -> Vec<P3> {
        let Geometry::Curve(c) = &a.scene.doc.objects[k].geometry else {
            panic!("not a curve")
        };
        c.cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
    }

    /// Top view, line (0,0,0)-(4,0,0) selected: the Gumball sits at (2,0,0).
    fn selected_line() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        a.sync();
        a
    }

    /// Parity QA #2: a Gumball whose origin lies outside a pane (here Front/Right,
    /// above their panes) must not draw its filled heads into the neighbouring pane.
    #[test]
    fn gumball_heads_draw_only_inside_their_own_pane() {
        let mut a = four_views();
        typed(&mut a, "Box\n0,0,0\n20\n20\n20\n");
        for v in &mut a.scene.views {
            // Zoomed in so the Gumball's origin is off some panes.
            v.camera.zoom_extents([0.0; 3], [8.0, 8.0, 8.0]);
        }
        a.scene.selected = vec![0];
        a.sync();
        assert!(!a.hud.marks.gumball_tris.is_empty(), "heads drawn");
        let views = a.scene.visible_views();
        for (_, t) in &a.hud.marks.gumball_tris {
            let home = views.iter().any(|&k| {
                let c = &a.scene.views[k].camera;
                t.iter().all(|&(x, y)| c.contains(x, y))
            });
            assert!(home, "a Gumball head straddles or leaves its pane: {t:?}");
        }
        // MEASURED today (parity gum/kinds Front): a head crossing the pane edge is cut
        // by the pane, not dropped whole.
        let cut = a.hud.marks.gumball_tris.iter().any(|(_, t)| {
            views.iter().any(|&k| {
                let c = &a.scene.views[k].camera;
                t.iter().any(|&(x, y)| {
                    [y - c.y0, x - c.x0, y - c.y0 - c.height, x - c.x0 - c.width]
                        .iter()
                        .any(|d| d.abs() < 1e-5)
                })
            })
        });
        assert!(cut, "a head crossing a pane edge is clipped, not dropped");
        // Parity QA #1: the selected solid keeps its shaded face colour; only its
        // wires are drawn in the selection colour.
        let faces = a.scene.colors(crate::render::Mode::Shaded, false);
        let wires = a.scene.colors(crate::render::Mode::Shaded, true);
        assert_ne!(
            faces[0],
            crate::render::SELECTED,
            "selected faces stay shaded"
        );
        assert_eq!(
            wires[0],
            crate::render::SELECTED,
            "selected edges highlight"
        );
    }

    /// MEASURED ui.py `_extrude_handle_available` (parity gum/cp 03-curve): the Extrude
    /// dots show for a curve and a planar surface, not for a solid; dragging a dot makes
    /// the exact extrusion (a closed planar curve a capped solid, a surface its
    /// ExtrudeSrf solid) as ONE Undo step, the original kept.
    #[cfg(feature = "exact")]
    #[test]
    fn extrude_dots_show_for_curves_and_surfaces_and_extrude_exactly() {
        let dots = |a: &App| {
            a.gumball_widget(2).map_or(0, |w| {
                w.handles
                    .iter()
                    .filter(|h| h.kind == hg::KIND_EXTRUDE_HANDLE)
                    .count()
            })
        };
        for (cmd, kind) in [
            ("Circle\n0,0,0\n3\n", "curve"),
            (
                "Rectangle\n0,0,0\n4,4,0\nPlanarSrf\n00000001-0000-0000-6e77-686f73744080\n\n",
                "surface",
            ),
        ] {
            let mut a = four_views();
            a.scene.active = 0; // drawn on the Top CPlane
            typed(&mut a, cmd);
            a.scene.active = 2; // dragged in Front, whose CPlane Y is world Z
            let k = a.scene.doc.objects.len() as u32 - 1;
            a.scene.selected = vec![k];
            a.sync();
            // MEASURED today (gum/cp 03-curve Top): the dot on the axis that points at the
            // eye is not drawn, so a parallel view shows two.
            assert_eq!(dots(&a), 2, "{kind}: the two in-view Extrude dots");
            let w = a.gumball_widget(2).unwrap();
            let h = w
                .handles
                .iter()
                .find(|h| h.kind == hg::KIND_EXTRUDE_HANDLE && h.axis == 1)
                .expect("the CPlane-Y (world Z) dot");
            let cam = a.scene.views[2].camera;
            let line = &h.hot[0];
            let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
            let n_obj = a.scene.doc.objects.len();
            let n = a.history.authority.as_ref().unwrap().doc.undo_count();
            a.press_with(x, y, false, false);
            a.cursor(x, y - 40.0);
            a.release(x, y - 40.0);
            assert_eq!(
                a.scene.doc.objects.len(),
                n_obj + 1,
                "{kind}: {:?}",
                a.hud.cmd.transcript()
            );
            assert_eq!(
                a.history.authority.as_ref().unwrap().doc.undo_count(),
                n + 1,
                "{kind}: one Undo"
            );
            let Geometry::Solid(crate::exact::Source::Recipe(j)) =
                &a.scene.doc.objects[n_obj].geometry
            else {
                panic!("{kind}: not an exact solid")
            };
            let v: serde_json::Value = serde_json::from_str(j).unwrap();
            assert_eq!(v["kind"].as_str(), Some("extrusion"), "{kind}: {v}");
            assert_eq!(v["solid"].as_bool(), Some(true), "{kind}: capped");
        }
        // A solid shows no dots.
        let mut a = four_views();
        a.scene.active = 2;
        typed(&mut a, "Box\n0,0,0\n4\n4\n4\n");
        a.scene.selected = vec![0];
        a.sync();
        assert_eq!(dots(&a), 0, "a box shows no Extrude dots");
    }

    /// MEASURED ui.py `_extrude_handle_available` (a brep that is not a closed solid): a
    /// whole OPEN polysurface shows the Extrude dots; dragging one previews mid-drag and
    /// commits ONE exact airtight solid (the quarter cylinder stays CYLINDER, nothing
    /// faceted) as ONE Undo step; Ctrl-drag gives the open prism. A closed box: no dots.
    #[cfg(feature = "exact")]
    #[test]
    fn extrude_dots_show_for_an_open_polysurface_and_extrude_exactly() {
        const FLOOR_AND_QUARTER: &str = r#"{"kind":"extrusion","profile":{"ctype":"polycurve",
        "segments":[{"ctype":"line","a":[0,0,0],"b":[2,0,0]},{"ctype":"arc","center":[2,0,1],
        "normal":[0,-1,0],"xaxis":[1,0,0],"radius":1,"start":4.71238898038469,
        "end":6.283185307179586}]},"dir":[0,5,0],"both":false,"solid":false}"#;
        let inspect = |a: &App, k: usize| {
            let Geometry::Solid(crate::exact::Source::Recipe(j)) = &a.scene.doc.objects[k].geometry
            else {
                panic!("not an exact solid: {:?}", a.hud.cmd.transcript())
            };
            let i =
                super::effects_surfaces::inspect_brep(&crate::exact::replay(j).unwrap()).unwrap();
            (serde_json::from_str::<serde_json::Value>(j).unwrap(), i)
        };
        for ctrl in [false, true] {
            let mut a = four_views();
            crate::app::tests::solid(&mut a, FLOOR_AND_QUARTER);
            a.scene.active = 2; // Front: CPlane Y is world Z
            a.scene.selected = vec![0];
            a.sync();
            let w = a.gumball_widget(2).expect("widget");
            let h = w
                .handles
                .iter()
                .find(|h| h.kind == hg::KIND_EXTRUDE_HANDLE && h.axis == 1)
                .expect("an open polysurface shows the world-Z Extrude dot");
            let cam = a.scene.views[2].camera;
            let line = &h.hot[0];
            let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
            let n = a.history.authority.as_ref().unwrap().doc.undo_count();
            a.press_with(x, y, false, ctrl);
            a.cursor(x, y - 40.0);
            assert!(
                a.scene.preview_dirty && !a.scene.preview.triangles.is_empty(),
                "ctrl {ctrl}: previewed mid-drag: {:?}",
                a.hud.cmd.transcript()
            );
            assert_eq!(
                a.scene.doc.objects.len(),
                1,
                "nothing is made before release"
            );
            a.release(x, y - 40.0);
            assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
            assert_eq!(
                a.history.authority.as_ref().unwrap().doc.undo_count(),
                n + 1,
                "one Undo"
            );
            let (v, i) = inspect(&a, 1);
            if ctrl {
                assert_eq!(
                    (v["kind"].as_str(), v["solid"].as_bool()),
                    (Some("prism"), Some(false))
                );
                assert_eq!(i.airtight, 0, "{i:?}");
            } else {
                assert_eq!(v["kind"], "boolean", "{v}");
                assert_eq!(i.airtight, 1, "{i:?}");
                assert_eq!(i.kinds[1], 2, "the quarter cylinder stays CYLINDER: {i:?}");
                assert_eq!(
                    i.kinds[5] + i.kinds[6] + i.kinds[10],
                    0,
                    "nothing faceted: {i:?}"
                );
            }
        }
        // A closed solid (accepted rule) shows no dots.
        let mut a = four_views();
        a.scene.active = 2;
        typed(&mut a, "Box\n0,0,0\n4\n4\n4\n");
        a.scene.selected = vec![0];
        a.sync();
        let w = a.gumball_widget(2).expect("widget");
        assert!(!w.handles.iter().any(|h| h.kind == hg::KIND_EXTRUDE_HANDLE));
    }

    /// MEASURED today's `_gumball_defer` (audit #12): a Gumball MOVE drag moves the
    /// object's own display -- drawn in its own shaded colour, not the preview yellow,
    /// and not left behind at its start -- until the release applies it.
    #[test]
    fn a_gumball_move_drag_moves_the_objects_own_display() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n4\n4\n4\n");
        a.scene.selected = vec![0];
        a.sync();
        let cam = a.scene.views[0].camera;
        let w = a.gumball_widget(0).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .unwrap();
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        a.press_with(x, y, false, false);
        a.cursor(x + 40.0, y);
        assert_eq!(
            a.scene.drag_hidden,
            vec![0],
            "the original is not drawn at its start"
        );
        assert!(
            a.scene.preview_colored,
            "the moved display keeps its own colour"
        );
        assert!(
            !a.hud.marks.moved.is_empty() && a.hud.marks.preview.is_empty(),
            "the moved wires draw in the selection colour, not the preview ink"
        );
        assert!(
            a.scene.upload_dirty,
            "the main draw re-uploads once without it"
        );
        assert!(!a.scene.preview.triangles.is_empty());
        a.release(x + 40.0, y);
        assert!(a.scene.drag_hidden.is_empty() && !a.scene.preview_colored);
    }

    /// With the renderer drawing the move (the live window), the same drag hides and
    /// moves the selection by a matrix only: no upload at its start, no triangles taken,
    /// and its wires drawn moved by the renderer instead of the overlay.
    #[test]
    fn a_renderer_drawn_gumball_move_uploads_nothing() {
        let mut a = four_views();
        a.scene.gpu_drag = true;
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n4\n4\n4\n");
        a.scene.selected = vec![0];
        a.sync();
        let cam = a.scene.views[0].camera;
        let w = a.gumball_widget(0).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .unwrap();
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        a.scene.upload_dirty = false;
        a.press_with(x, y, false, false);
        a.cursor(x + 40.0, y);
        assert!(a.scene.drawn_moving, "the renderer draws the move");
        assert!(!a.scene.upload_dirty, "the drag's start re-uploaded");
        assert!(a.scene.preview.triangles.is_empty(), "triangles were taken");
        assert!(
            a.hud.marks.moved.is_empty(),
            "the overlay drew the moved wires too"
        );
        let first = a.scene.moving.expect("a drag matrix");
        assert!(a.scene.moving_dirty);
        a.scene.moving_dirty = false;
        a.cursor(x + 60.0, y);
        assert!(a.scene.moving_dirty && a.scene.moving != Some(first));
        assert!(!a.scene.upload_dirty);
        a.release(x + 60.0, y);
        assert!(!a.scene.drawn_moving && a.scene.moving.is_none());
    }

    /// MEASURED ui.py gumball_frame (parity gum/kinds): one widget for every pane,
    /// framed by the ACTIVE pane's CPlane -- Front shows world Z up, not its own CPlane.
    #[test]
    fn every_pane_draws_the_active_panes_gumball_frame() {
        let mut a = four_views();
        typed(&mut a, "Box\n0,0,0\n20\n20\n20\n");
        a.scene.selected = vec![0];
        a.sync();
        let active = a.gumball_widget(a.scene.active).unwrap().frame.axes;
        for k in a.scene.visible_views() {
            let axes = a.gumball_widget(k).unwrap().frame.axes;
            assert_eq!(
                axes, active,
                "pane {k} frames the Gumball by its own CPlane"
            );
        }
        assert!(
            a.scene
                .visible_views()
                .iter()
                .any(|&k| a.scene.views[k].camera.cplane[3]
                    != a.scene.views[a.scene.active].camera.cplane[3]),
            "fixture: panes with different CPlanes"
        );
    }

    /// Screen position of a handle (`kind`, `axis`): its hot polyline's middle point.
    fn handle(a: &App, kind: u32, axis: i32) -> (f64, f64) {
        let cam = &a.scene.views[0].camera;
        let w = crate::gumball::widget(cam, [2.0, 0.0, 0.0]).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == kind && h.axis == axis)
            .expect("handle");
        let line = &h.hot[0];
        snap::project(cam, line[line.len() / 2]).unwrap()
    }

    fn close(p: P3, q: P3) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
    }

    /// I-F5: Esc or Undo during a held arrow drag abandons it: the release applies
    /// nothing, no ghost is left, no Undo record is made, the selection stays and the
    /// next command runs.
    #[test]
    fn esc_or_undo_during_a_gumball_drag_applies_nothing() {
        for undo in [false, true] {
            let mut a = selected_line();
            let (x, y) = handle(&a, hg::KIND_MOVE, 0);
            a.press_with(x, y, false, false);
            a.cursor(x + 40.0, y);
            if undo {
                a.key(
                    narwhal_ui_core::routing::Key::Z,
                    crate::camera::MOD_CTRL,
                    "z",
                );
            } else {
                a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
            }
            a.release(x + 40.0, y);
            assert!(close(cvs(&a, 0)[0], [0.0; 3]), "undo={undo}: nothing moved");
            assert!(a.gum.is_none());
            assert_eq!(a.scene.selected, vec![0], "undo={undo}");
            assert!(a
                .hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l == "Gumball drag cancelled"));
            typed(&mut a, "Undo\n");
            assert_eq!(
                a.scene.doc.objects.len(),
                0,
                "undo={undo}: only the Line to undo"
            );
        }
    }

    /// I-F3: a double-click on the X arrow arms a relocation; the widget follows the
    /// cursor along X with no button held, the next click commits it (no object moves,
    /// no Undo record); Esc instead puts it back. The next command runs.
    #[test]
    fn double_click_an_arrow_relocates_the_gumball_by_following() {
        for esc in [false, true] {
            let mut a = selected_line();
            let (x, y) = handle(&a, hg::KIND_MOVE, 0);
            a.cursor(x, y);
            a.click(x, y);
            a.click(x, y);
            assert!(a.gum_follow.is_some(), "esc={esc}: armed");
            assert!(a.gum_typed.is_none(), "no numeric prompt left behind");
            a.cursor(x + 40.0, y + 25.0);
            let off = a.gum_menu.offset;
            assert!(
                off[0] > 0.1 && off[1].abs() < 1e-9 && off[2].abs() < 1e-9,
                "{off:?}"
            );
            if esc {
                a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
                assert_eq!(a.gum_menu.offset, [0.0; 3]);
                assert_eq!(a.scene.selected, vec![0], "Esc only cancels the relocation");
            } else {
                a.click(x + 40.0, y + 25.0);
                assert_eq!(a.gum_menu.offset, off, "committed");
                assert_eq!(a.scene.selected, vec![0], "the commit click picks nothing");
            }
            assert!(a.gum_follow.is_none());
            assert!(close(cvs(&a, 0)[0], [0.0; 3]) && close(cvs(&a, 0)[1], [4.0, 0.0, 0.0]));
            typed(&mut a, "Undo\n");
            assert_eq!(
                a.scene.doc.objects.len(),
                0,
                "esc={esc}: only the Line was recorded"
            );
        }
    }

    /// MEASURED narwhal3d/ui.py gumball draw: the handle under the cursor (and the one
    /// being dragged) draws in gumball.HIGHLIGHT_COLOR; the others keep their colour.
    #[test]
    fn the_handle_under_the_cursor_and_the_dragged_one_draw_highlighted() {
        let mut a = selected_line();
        let hi = crate::gumball::HIGHLIGHT_COLOR;
        assert_eq!(hi, [1.0, 0.85, 0.1, 1.0]);
        let lit = |a: &App| a.hud.marks.gumball.iter().filter(|(c, _)| *c == hi).count();
        a.cursor(5.0, 300.0);
        assert_eq!(lit(&a), 0, "nothing under the cursor");
        let (x, y) = handle(&a, hg::KIND_MOVE, 0);
        a.cursor(x, y);
        assert!(lit(&a) > 0, "the hovered X arrow is highlighted");
        let n = a.hud.marks.gumball.len();
        assert!(lit(&a) < n, "only that handle");
        a.press_with(x, y, false, false);
        a.cursor(x + 30.0, y + 30.0);
        assert!(
            lit(&a) > 0,
            "the dragged arrow stays highlighted off the handle"
        );
        a.release(x + 30.0, y + 30.0);
        // Pixels: the hovered arrow's shaft in the highlight colour.
        a.cursor(x, y);
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let (w, h) = (super::tests::W, super::tests::H);
        let t = crate::render::Offscreen::new(&gpu, w, h);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, w, h).unwrap();
        let px = t.read(&gpu);
        let (x, y) = handle(&a, hg::KIND_MOVE, 0);
        let found = (-3i32..=3).any(|dy| {
            (-3i32..=3).any(|dx| {
                let k = (((y as i32 + dy) as u32) * w + (x as i32 + dx) as u32) as usize * 4;
                (0..3).all(|i| (px[k + i] as f64 - hi[i] * 255.0).abs() < 12.0)
            })
        });
        assert!(found, "the highlighted shaft is drawn");
    }

    /// MEASURED today `draw_gumball` (parity gumball/gumball_drag/05): the hover key
    /// found in the pane under the cursor highlights that handle in EVERY pane.
    #[test]
    fn the_hovered_handle_is_highlighted_in_every_pane() {
        let mut a = selected_line();
        let hi = crate::gumball::HIGHLIGHT_COLOR;
        let (x, y) = handle(&a, hg::KIND_MOVE, 0);
        a.cursor(x, y);
        for k in a.scene.visible_views() {
            let cam = &a.scene.views[k].camera;
            let lit = a
                .hud
                .marks
                .gumball
                .iter()
                .any(|(c, seg)| *c == hi && seg.iter().all(|&(px, py)| cam.contains(px, py)));
            // The X arrow is edge-on in Right (k = 3): it has no visible shaft there.
            if k != 3 {
                assert!(lit, "pane {k}: the hovered X arrow is highlighted");
            }
        }
    }

    /// MEASURED today `_gumball_press` -> `extrude_preview` (parity
    /// selection/shift_ctrl_click/04): Ctrl on a move arrow of a selected closed box
    /// starts no drag and logs why; it never asks for a typed value.
    #[test]
    #[cfg(feature = "exact")]
    fn ctrl_on_an_arrow_of_a_closed_box_reports_the_whole_polysurface_refusal() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
        a.scene.selected = vec![0];
        a.sync();
        let cam = a.scene.views[0].camera;
        let w = a.gumball_widget(0).expect("widget");
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .expect("X arrow");
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        a.cursor(x, y);
        a.click_with(x, y, false, true);
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter().any(|l| l
                == "Gumball extrusion preview unavailable: extrusion preview job 1: whole \
                    polysurface extrusion needs an open polysurface or one selected face"),
            "{t:?}"
        );
        assert!(
            !t.iter().any(|l| l.contains("takes no typed value")),
            "{t:?}"
        );
        assert!(a.gum.is_none() && a.gum_typed.is_none());
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(a.scene.selected, vec![0]);
    }

    /// Parity gumball_drag/04-05: with Perspective active, the Top pane's X arrow
    /// drags the selected box along X (one Undo record), with a live preview.
    #[test]
    fn a_top_arrow_drag_moves_the_box_while_perspective_is_active() {
        let mut a = four_views();
        typed(&mut a, "Box\n-10,-10,0\n10,10,0\n20\n");
        a.scene.selected = vec![0];
        a.scene.active = 1;
        a.sync();
        // The scenario's step before: a drag from the Perspective pane's centre.
        let (cx, cy) = snap::project(&a.scene.views[1].camera, [0.0, 0.0, 10.0]).unwrap();
        let w0 = 600.0;
        a.cursor(cx, cy);
        a.press_with(cx, cy, false, false);
        for k in 1..=16 {
            a.cursor(cx + 0.1 * w0 * k as f64 / 16.0, cy);
        }
        a.release(cx + 0.1 * w0, cy);
        eprintln!(
            "after centre drag: {:?} sel={:?}",
            a.hud.cmd.transcript(),
            a.scene.selected
        );
        a.scene.selected = vec![0];
        a.sync();
        let w = a.gumball_widget(0).expect("the Top gumball");
        let cam = a.scene.views[0].camera;
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .expect("X arrow");
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        for k in 1..=16 {
            a.cursor(x + 150.0 * k as f64 / 16.0, y);
        }
        assert!(
            !a.scene.preview.triangles.is_empty() || !a.hud.marks.moved.is_empty(),
            "previewed"
        );
        a.release(x + 150.0, y);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let lo = a
            .scene
            .shaded
            .positions
            .iter()
            .map(|q| q[0])
            .fold(f64::MAX, f64::min);
        assert!(lo > -10.0 + 1e-6, "moved along +X: {lo}");
    }

    /// MEASURED today's `_gumball_end` / `gumball.drag_label` and `begin_undo("Gumball
    /// <label>")` (parity gumball_drag 05-06): the readout after a drag and the Undo name.
    #[test]
    fn a_gumball_drag_reports_its_amount_and_names_its_undo_step() {
        for (kind, label, word) in [
            (hg::KIND_MOVE, "Move x", "moved"),
            (hg::KIND_ROTATE, "Rotate z", "rotated"),
            (hg::KIND_SCALE, "Scale x", "scaled"),
        ] {
            let mut a = four_views();
            a.scene.active = 0;
            typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
            a.scene.selected = vec![0];
            a.sync();
            let w = a.gumball_widget(0).unwrap();
            let cam = a.scene.views[0].camera;
            let h = w
                .handles
                .iter()
                .find(|h| h.kind == kind && h.label == label)
                .unwrap_or_else(|| {
                    panic!(
                        "{label}: {:?}",
                        w.handles.iter().map(|h| &h.label).collect::<Vec<_>>()
                    )
                });
            let line = &h.hot[0];
            let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
            a.press_with(x, y, false, false);
            a.cursor(x + 30.0, y + 20.0);
            a.release(x + 30.0, y + 20.0);
            let g = a.gum_last_total();
            // The running label is restored (Alt-copies are named after it, not "Gumball").
            assert_eq!(a.history.authority.as_ref().unwrap().edit_label, "Box");
            let t = a.hud.cmd.transcript();
            let msg = t.last().unwrap().clone();
            let axis = label.chars().last().unwrap();
            let expect = match word {
                "moved" => format!(
                    "Gumball: moved {} along {axis}",
                    narwhal_ui_core::gumball_policy::format_python_g(g)
                ),
                "scaled" => format!(
                    "Gumball: scaled {} along {axis}",
                    narwhal_ui_core::gumball_policy::format_python_g(g)
                ),
                _ => format!(
                    "Gumball: rotated {} deg about {axis}",
                    narwhal_ui_core::gumball_policy::format_python_g(g.to_degrees())
                ),
            };
            assert_eq!(msg, expect, "{t:?}");
            typed(&mut a, "Undo\n");
            let t = a.hud.cmd.transcript();
            assert_eq!(
                t.last().unwrap(),
                &format!("Undoing Gumball {label}"),
                "{t:?}"
            );
            // The command label is restored: the next command's Undo is its own.
            typed(&mut a, "Line\n9,9,0\n10,10,0\nUndo\n");
            assert_eq!(a.hud.cmd.transcript().last().unwrap(), "Undoing Line");
        }
    }

    /// Dragging the X arrow 40 px moves the selection by 40 px of world along X,
    /// exactly, as ONE Undo record; the Gumball is drawn and the drag previewed.
    #[test]
    fn dragging_an_arrow_moves_the_selection_exactly_with_one_undo() {
        let mut a = selected_line();
        assert!(!a.hud.marks.gumball.is_empty(), "the Gumball is drawn");
        let (x, y) = handle(&a, hg::KIND_MOVE, 0);
        let upp =
            crate::gumball::world_per_pixel(&a.scene.views[0].camera, [2.0, 0.0, 0.0]).unwrap();
        a.press_with(x, y, false, false);
        a.cursor(x + 40.0, y);
        assert!(
            !a.hud.marks.moved.is_empty(),
            "the drag is previewed (in the selection colour)"
        );
        a.release(x + 40.0, y);
        let d = 40.0 * upp;
        let p = cvs(&a, 0);
        assert!(
            close(p[0], [d, 0.0, 0.0]) && close(p[1], [4.0 + d, 0.0, 0.0]),
            "{p:?}"
        );
        assert_eq!(
            a.scene.selected,
            vec![0],
            "a drag on the Gumball keeps the selection"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(cvs(&a, 0), vec![[0.0; 3], [4.0, 0.0, 0.0]]);
    }

    /// Dragging the Gumball centre onto an object snap puts the centre EXACTLY on it
    /// (End of another line); with object snaps off the same drag lands elsewhere.
    #[test]
    fn a_centre_drag_snaps_to_objects() {
        for osnap in [true, false] {
            let mut a = selected_line();
            typed(&mut a, "Line\n10,5,0\n14,5,0\n");
            a.scene.selected = vec![0];
            if osnap != a.hud.flag("osnap") {
                a.hud.toggle("osnap");
            }
            a.sync();
            let cam = a.scene.views[0].camera;
            let (x, y) = snap::project(&cam, [2.0, 0.0, 0.0]).unwrap();
            let (tx, ty) = snap::project(&cam, [14.0, 5.0, 0.0]).unwrap();
            a.press_with(x, y, false, false);
            a.cursor(tx + 3.0, ty - 2.0);
            a.release(tx + 3.0, ty - 2.0);
            let k = a
                .scene
                .doc
                .objects
                .iter()
                .position(|o| matches!(&o.geometry, Geometry::Curve(c) if c.cvs[1].abs() < 6.0 && c.cvs[0] != 10.0))
                .unwrap();
            let p = cvs(&a, k);
            assert_eq!(
                close(p[0], [12.0, 5.0, 0.0]) && close(p[1], [16.0, 5.0, 0.0]),
                osnap,
                "osnap {osnap}: {p:?}"
            );
        }
    }

    /// A click on a handle asks for its value: 3 on the Y arrow moves 3 along Y; 90 on
    /// the Z rotation arc turns the line a quarter turn about the Gumball centre.
    #[test]
    fn a_clicked_handle_takes_a_typed_value() {
        let mut a = selected_line();
        let (x, y) = handle(&a, hg::KIND_MOVE, 1);
        a.click(x, y);
        assert!(a.hud.cmd.transcript().last().unwrap().contains("Distance"));
        typed(&mut a, "3\n");
        let p = cvs(&a, 0);
        assert!(
            close(p[0], [0.0, 3.0, 0.0]) && close(p[1], [4.0, 3.0, 0.0]),
            "{p:?}"
        );
        typed(&mut a, "Undo\n");
        a.scene.selected = vec![0];
        let (x, y) = handle(&a, hg::KIND_ROTATE, 2);
        a.click(x, y);
        typed(&mut a, "90\n");
        let p = cvs(&a, 0);
        assert!(
            close(p[0], [2.0, -2.0, 0.0]) && close(p[1], [2.0, 2.0, 0.0]),
            "{p:?}"
        );
    }

    /// Dragging an Extrude handle on a closed planar curve makes an exact extruded
    /// SOLID along that axis (ONE Undo step, selected); Ctrl (ExtrudeOpen) would leave it
    /// open; an open curve gives an open surface.
    #[cfg(feature = "exact")]
    #[test]
    fn an_extrude_handle_extrudes_exactly() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Rectangle\n0,0,0\n4,4,0\n");
        a.scene.selected = vec![0];
        a.sync();
        let cam = a.scene.views[0].camera;
        let w = crate::gumball::widget(&cam, [2.0, 2.0, 0.0]).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .expect("the X arrow (Ctrl+drag extrudes)");
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.press_with(x, y, false, true);
        a.cursor(x + 40.0, y);
        // Shaded preview: the rectangle's four sides swept along +X (display only).
        let upp = crate::gumball::world_per_pixel(&cam, [2.0, 2.0, 0.0]).unwrap();
        let p = &a.scene.preview;
        assert!(
            a.scene.preview_dirty && p.triangles.len() >= 8,
            "{}",
            p.triangles.len()
        );
        let xmax = p.positions.iter().map(|q| q[0]).fold(f64::MIN, f64::max);
        assert!((xmax - (4.0 + 40.0 * upp)).abs() < 1e-6, "{xmax}");
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "nothing is made before release"
        );
        a.release(x + 40.0, y);
        assert!(a.scene.preview.triangles.is_empty(), "the preview ends");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        assert_eq!(a.scene.selected, vec![1], "the extrusion is selected");
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &a.scene.doc.objects[1].geometry
        else {
            panic!("{:?}", a.scene.doc.objects[1].geometry)
        };
        let v: serde_json::Value = serde_json::from_str(j).unwrap();
        assert_eq!(
            (v["kind"].as_str(), v["solid"].as_bool()),
            (Some("extrusion"), Some(true))
        );
        let d: Vec<f64> = (0..3).map(|i| v["dir"][i].as_f64().unwrap()).collect();
        assert!(
            d[1].abs() < 1e-12 && d[2].abs() < 1e-12 && d[0] > 0.1,
            "along +X: {d:?}"
        );
        // An open line extrudes to an open surface.
        typed(&mut a, "Line\n10,0,0\n14,0,0\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        assert!(!closed_planar(
            match &a.scene.doc.objects[k as usize].geometry {
                Geometry::Curve(c) => c,
                _ => panic!(),
            }
        ));
    }

    /// A move drag of a shaded surface previews its display triangles SHADED under the
    /// running matrix; focus loss drops the drag and the preview, applying nothing.
    #[test]
    fn a_drag_previews_the_selection_shaded() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Plane\n0,0,0\n4,4,0\n");
        assert!(
            !a.scene.shaded.triangles.is_empty(),
            "{:?}",
            a.hud.cmd.transcript()
        );
        a.scene.selected = vec![0];
        a.sync();
        let cam = a.scene.views[0].camera;
        let w = crate::gumball::widget(&cam, [2.0, 2.0, 0.0]).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .unwrap();
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        let upp = crate::gumball::world_per_pixel(&cam, [2.0, 2.0, 0.0]).unwrap();
        a.press_with(x, y, false, false);
        a.cursor(x + 30.0, y);
        let p = &a.scene.preview;
        assert_eq!(p.triangles.len(), a.scene.shaded.triangles.len());
        let xmin = p
            .world_positions()
            .iter()
            .map(|q| q[0])
            .fold(f64::MAX, f64::min);
        assert!((xmin - 30.0 * upp).abs() < 1e-6, "{xmin}");
        // Later moves draw the same triangles under the new matrix: taken once per drag
        // (O(1) per pointer move, not O(moved triangles)), no re-upload asked.
        let builds = a.scene.preview.builds;
        assert_eq!(builds, 1);
        for k in 1..=5 {
            a.scene.preview_dirty = false;
            a.scene.preview_matrix_dirty = false;
            a.cursor(x + 30.0 + 4.0 * k as f64, y);
            assert!(
                a.scene.preview_matrix_dirty && !a.scene.preview_dirty,
                "move {k}"
            );
        }
        assert_eq!(
            a.scene.preview.builds, builds,
            "a pointer move rebuilt the preview"
        );
        let xmin = a
            .scene
            .preview
            .world_positions()
            .iter()
            .map(|q| q[0])
            .fold(f64::MAX, f64::min);
        assert!((xmin - 50.0 * upp).abs() < 1e-6, "{xmin}");
        // A display rebuilt mid-drag (a background tessellation) is taken again.
        a.scene.shaded_generation += 1;
        a.cursor(x + 30.0, y);
        assert_eq!(a.scene.preview.builds, builds + 1);
        assert!(a.scene.preview_dirty, "the retaken triangles are uploaded");
        a.focus_lost();
        assert!(a.scene.preview.triangles.is_empty());
        a.release(x + 30.0, y);
        let lo = a
            .scene
            .shaded
            .positions
            .iter()
            .map(|q| q[0])
            .fold(f64::MAX, f64::min);
        assert!(lo.abs() < 1e-9, "nothing moved: {lo}");
    }

    /// Alt tapped during a move drag copies: the original stays, a moved copy appears;
    /// a held Alt (>= 250 ms) released again ends copying.
    #[test]
    fn alt_during_a_drag_copies() {
        let mut a = selected_line();
        let (x, y) = handle(&a, hg::KIND_MOVE, 0);
        let t = std::time::Instant::now();
        a.press_with(x, y, false, false);
        a.cursor(x + 30.0, y);
        a.gumball_alt(true, t);
        a.gumball_alt(false, t + std::time::Duration::from_millis(50));
        a.release(x + 30.0, y);
        assert_eq!(a.scene.doc.objects.len(), 2, "a copy");
        assert_eq!(
            cvs(&a, 0),
            vec![[0.0; 3], [4.0, 0.0, 0.0]],
            "the original stays"
        );
        assert_eq!(
            a.scene.selected,
            vec![1],
            "the copy is selected, not the original"
        );
        assert_ne!(cvs(&a, 1)[0], [0.0; 3]);
        // Held 300 ms: momentary, so releasing it ends the copy -- a plain move.
        a.scene.selected = vec![0];
        a.press_with(x, y, false, false);
        a.cursor(x + 30.0, y);
        a.gumball_alt(true, t);
        a.gumball_alt(false, t + std::time::Duration::from_millis(300));
        a.release(x + 30.0, y);
        assert_eq!(a.scene.doc.objects.len(), 2, "no second copy");
        assert!(cvs(&a, 0)[0][0] > 0.1, "the original moved");
    }
}

#[cfg(test)]
mod structures {
    use super::tests::typed;
    use super::*;
    use narwhal_host_document as hd;

    /// host_document's structures fixture opened in the app (groups Pair {1, 2} and
    /// Solo {3}; block Inner = line 0x10 by parent, Outer = line 0x11 + Inner at +1;
    /// instance 4 = Outer at +100 coloured (1, 2, 3); instance 5 = Inner scaled 2).
    fn opened() -> App {
        let dir = std::env::temp_dir().join(format!("nw-host-structures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // One file per call: the tests run in parallel.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let src = dir.join(format!("structures-{n}.3dm"));
        hd::testing::write_structures_fixture(&src).unwrap();
        let mut a = App::new(
            Scene::new(crate::document::Document::default(), 10.0, 10.0),
            Mode::Shaded,
            400,
        );
        typed(&mut a, &format!("Open {}\n", src.display()));
        a
    }

    fn tag(t: u8) -> [u8; 16] {
        let mut id = [0u8; 16];
        id[15] = t;
        id
    }

    fn index(a: &App, t: u8) -> Option<usize> {
        a.scene.doc.objects.iter().position(|o| o.id == tag(t))
    }

    fn ends(g: &Geometry) -> (P3, P3) {
        let Geometry::Curve(c) = g else {
            panic!("not a curve: {g:?}")
        };
        let p = |i: usize| {
            let h = &c.cvs[4 * i..4 * i + 4];
            [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
        };
        (p(0), p(c.cvs.len() / 4 - 1))
    }

    /// Instances draw their (nested) members carried by the placement, members never
    /// draw on their own, and colours resolve by object / material / parent / layer.
    #[test]
    fn block_instances_draw_and_colours_resolve() {
        let a = opened();
        for member in [0x10, 0x11, 0x12] {
            assert_eq!(
                index(&a, member),
                None,
                "block member {member:#x} drawn alone"
            );
        }
        let o = &a.scene.doc.objects[index(&a, 1).unwrap()];
        assert_eq!(o.color, [200, 10, 10, 255], "colour from the material Red");
        let o = &a.scene.doc.objects[index(&a, 4).unwrap()];
        assert_eq!(o.color, [1, 2, 3, 255]);
        let Geometry::Instance(parts) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        let got: Vec<((P3, P3), [u8; 4])> = parts.iter().map(|(g, c)| (ends(g), *c)).collect();
        assert_eq!(
            got,
            [
                (([100.0, 0.0, 0.0], [100.0, 1.0, 0.0]), [0, 128, 0, 255]),
                (([101.0, 0.0, 0.0], [102.0, 0.0, 0.0]), [1, 2, 3, 255]),
            ]
        );
        let Geometry::Instance(parts) = &a.scene.doc.objects[index(&a, 5).unwrap()].geometry else {
            panic!()
        };
        assert_eq!(ends(&parts[0].0), ([0.0; 3], [2.0, 0.0, 0.0]));
        // Drawn: the instance's wires are its own (owner = the instance).
        let k = index(&a, 4).unwrap() as u32;
        assert_eq!(a.scene.wires.owner.iter().filter(|&&o| o == k).count(), 2);
        // ...each member in its own resolved colour (selection still wins).
        let tints: Vec<_> = (0..a.scene.wires.owner.len())
            .filter(|&i| a.scene.wires.owner[i] == k)
            .map(|i| a.scene.wires.tint[i])
            .collect();
        assert_eq!(tints, [Some([0, 128, 0, 255]), Some([1, 2, 3, 255])]);
        let green = crate::render::tinted([1.0; 4], Some(&Some([0, 255, 0, 255])));
        assert_eq!(green, [0.0, 1.0, 0.0, 1.0]);
        let sel = crate::render::tinted(crate::render::SELECTED, Some(&Some([0, 255, 0, 255])));
        assert_eq!(sel, crate::render::SELECTED);
    }

    /// SelColor (#1004) in a document: `opened` with a gold material on its only layer,
    /// "Default" (0, 128, 0). Point 1 is in group Pair and colored by material.
    fn colored() -> App {
        let mut a = opened();
        let d = &mut a.history.authority.as_mut().unwrap().doc;
        let layer = d.current_layer();
        let mut t = d.begin("Gold");
        let gold = t.add_material("Gold", [255, 200, 0, 255]).unwrap();
        t.set_layer_material(layer, Some(gold)).unwrap();
        t.commit();
        a
    }

    fn tags(a: &App) -> Vec<u8> {
        let shown = &a.scene.doc.objects;
        a.scene
            .selected
            .iter()
            .map(|&k| shown[k as usize].id[15])
            .collect()
    }

    fn by_color(a: &mut App, color: &str) -> Vec<u8> {
        a.scene.selected.clear();
        a.sync();
        typed(a, &format!("SelColor\n{color}\n"));
        assert!(a.prop_prompt.is_none(), "{color}: still asking");
        tags(a)
    }

    #[test]
    fn selcolor_selects_a_grouped_object_by_its_own_material() {
        let mut a = colored();
        let d = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(d.object(hd::Id(tag(1))).unwrap().attributes.groups.len(), 1);
        assert_eq!(by_color(&mut a, "200,10,10"), [1]);
        // Its material decides, not the layer's color or the layer's material.
        assert!(by_color(&mut a, "255,200,0").is_empty());
    }

    #[test]
    fn selcolor_follows_a_material_from_parent() {
        let mut a = colored();
        let d = &mut a.history.authority.as_mut().unwrap().doc;
        let red = d.materials().iter().find(|m| m.name == "Red").unwrap().id;
        // From parent, outside a block: the layer's material, not the object's own.
        let mut t = d.begin("Material");
        t.set_object_material(hd::Id(tag(1)), hd::SOURCE_PARENT, red)
            .unwrap();
        t.commit();
        assert_eq!(by_color(&mut a, "255,200,0"), [1]);
        assert!(by_color(&mut a, "200,10,10").is_empty());
    }

    #[test]
    fn selcolor_reads_layer_and_object_colors_and_skips_locked_and_blocks() {
        let mut a = colored();
        // On the layer's color: the four annotations. Point 3 is locked, point 2 hidden,
        // and 5 is a block instance.
        assert_eq!(by_color(&mut a, "0,128,0"), [6, 7, 8, 9]);
        assert_eq!(by_color(&mut a, "#008000"), [6, 7, 8, 9]);
        // Instance 4 has this color itself.
        assert!(by_color(&mut a, "1,2,3").is_empty());
        let d = &mut a.history.authority.as_mut().unwrap().doc;
        let mut t = d.begin("Color");
        t.set_object_color(hd::Id(tag(9)), hd::SOURCE_OBJECT, [7, 8, 9, 255])
            .unwrap();
        t.set_object_color(hd::Id(tag(8)), hd::SOURCE_PARENT, [7, 8, 9, 255])
            .unwrap();
        t.commit();
        assert_eq!(by_color(&mut a, "7,8,9"), [9]);
        assert_eq!(by_color(&mut a, "0,128,0"), [6, 7, 8]);
        assert_eq!(by_color(&mut a, "7,8,9,255"), [9]);
        assert!(by_color(&mut a, "7,8,9,254").is_empty());
    }

    /// It adds to the selection, asks again for a color it cannot read, takes the color on
    /// the command's own line, and never touches the document.
    #[test]
    fn selcolor_adds_asks_again_and_records_no_undo() {
        let mut a = colored();
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        typed(&mut a, "SelColor 200,10,10\n");
        assert_eq!(tags(&a), [1]);
        typed(&mut a, "SelColor\n300,0,0\n");
        assert_eq!(a.prop_prompt, Some("SelColor"), "asks again");
        typed(&mut a, "Color\n");
        assert_eq!(a.prop_prompt, Some("SelColor"), "the picker is refused");
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains("out of range 0..255"), "{said}");
        assert!(said.contains("picker is not implemented yet"), "{said}");
        typed(&mut a, "0,128,0\n");
        assert_eq!(tags(&a), [1, 6, 7, 8, 9]);
        // Nothing has this color: the selection stays.
        typed(&mut a, "SelColor\n9,9,9\n");
        assert_eq!(tags(&a), [1, 6, 7, 8, 9]);
        // Esc and an empty line leave the prompt.
        typed(&mut a, "SelColor\n");
        a.key(Key::Esc, 0, "");
        assert!(a.prop_prompt.is_none());
        typed(&mut a, "SelColor\n\n");
        assert!(a.prop_prompt.is_none());
        assert_eq!(tags(&a), [1, 6, 7, 8, 9]);
        assert_eq!(undos(&a), n, "no Undo record");
    }

    /// Text, dimensions, leaders and dots draw: line work as wires with arrowheads of
    /// the style's arrow size; text in its own plane at its height (a dot's text is a
    /// screen label); a dimension shows its measurement.
    #[test]
    fn annotations_draw_text_and_line_work() {
        let mut a = opened();
        let g = |a: &App, t: u8| a.scene.doc.objects[index(a, t).unwrap()].geometry.clone();
        let Geometry::Annotation {
            lines,
            text,
            strokes,
            ..
        } = g(&a, 7)
        else {
            panic!("{:?}", g(&a, 7))
        };
        assert_eq!(
            lines.len(),
            5,
            "two extension lines, the dimension line and its two arrowheads"
        );
        // Each arrowhead's tip is an end of the dimension line.
        assert_eq!(lines[3][1], lines[2][0]);
        assert_eq!(lines[4][1], lines[2][1]);
        assert_eq!(text.as_ref().unwrap().1, "30.00");
        // The arrowhead is the style's arrow size long.
        let size = (0..3)
            .map(|i| (lines[3][0][i] - lines[3][1][i]).powi(2))
            .sum::<f64>()
            .sqrt();
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let info = doc.annotation_info(hd::Id(a.scene.doc.objects[index(&a, 7).unwrap()].id));
        assert!((size - info.unwrap().arrow_size).abs() < 1e-9, "{size}");
        let dim_strokes = strokes.len();
        assert!(dim_strokes > 0, "the measurement is drawn as text strokes");
        let Geometry::Annotation { lines, text, .. } = g(&a, 8) else {
            panic!()
        };
        assert_eq!(
            lines[0],
            vec![[0.0; 3], [5.0, 5.0, 0.0], [10.0, 5.0, 0.0]],
            "the leader"
        );
        assert_eq!(lines.len(), 2, "and its arrowhead");
        assert_eq!(lines[1][1], [0.0; 3], "at its first point");
        assert_eq!(text.unwrap(), ([10.0, 5.0, 0.0], "Note".to_string()));
        let Geometry::Annotation { text, strokes, .. } = g(&a, 6) else {
            panic!()
        };
        assert_eq!(text.unwrap(), ([0.0, 0.0, 50.0], "Hello".to_string()));
        // In its plane (z = 50), one text height tall, starting at its anchor (left/top).
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let h = doc
            .annotation_info(hd::Id(a.scene.doc.objects[index(&a, 6).unwrap()].id))
            .unwrap()
            .text_height;
        let pts: Vec<_> = strokes.iter().flatten().collect();
        assert!(!pts.is_empty() && pts.iter().all(|p| (p[2] - 50.0).abs() < 1e-9));
        let (lo, hi) = pts
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, u), p| (l.min(p[1]), u.max(p[1])));
        assert!((lo + h).abs() < 1e-9 && hi.abs() < 1e-9, "{lo} {hi} h={h}");
        let Geometry::Annotation { text, .. } = g(&a, 9) else {
            panic!()
        };
        assert_eq!(text.unwrap(), ([5.0, 5.0, 5.0], "Dot".to_string()));
        let k = index(&a, 7).unwrap() as u32;
        assert_eq!(
            a.scene.wires.owner.iter().filter(|&&o| o == k).count(),
            5 + dim_strokes,
            "dimension line work, arrowheads and text are drawn"
        );
        // Real-sized panes (the fixture's are 2-3 px, where today's 1 px region margin
        // pushes the dot off them).
        a.scene.set_area(0.0, 0.0, 1200.0, 800.0);
        a.sync();
        let labels: Vec<&str> = a.hud.marks.labels.iter().map(|l| l.2.as_str()).collect();
        assert!(
            !labels.is_empty() && labels.iter().all(|l| *l == "Dot"),
            "only the dot is a label (one per view); text in a plane is not: {labels:?}"
        );
    }

    /// Dimension line work from the document's description: arrowheads the style's
    /// arrow size long, an angle's arc on the side of its dimension-line point (the
    /// reflex side too), and the displayed text from the document.
    #[test]
    fn dimension_line_work_uses_the_style_and_definition_points() {
        use hd::annotation::{AnnotationInfo, AnnotationKind as I, AnnotationPlane, DimensionKind};
        let info = |kind, points: Vec<P3>| AnnotationInfo {
            id: hd::Id([0; 16]),
            kind,
            text: "<>".into(),
            display_text: "shown".into(),
            dim_style: hd::Id([0; 16]),
            measurement: 1.0,
            alignment: (0, 0),
            text_height_override: None,
            hatch: None,
            loop_classes: Vec::new(),
            plane: AnnotationPlane::WORLD_XY,
            text_height: 0.5,
            arrow_size: 2.5,
            model_scale: 1.0,
            points,
            mask: Default::default(),
        };
        let draw = |i: AnnotationInfo| {
            let d = hd::display::Annotation {
                kind: hd::display::AnnotationKind::OtherDimension,
                text: "<>".into(),
                plane: [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                measurement: Some(1.0),
                points: vec![*i.points.last().unwrap()],
                info: Some(Box::new(i)),
            };
            match crate::authority::annotation(&d) {
                Geometry::Annotation {
                    lines,
                    text,
                    strokes,
                    ..
                } => (lines, text.unwrap().1, strokes),
                _ => unreachable!(),
            }
        };
        let dist = |p: P3, q: P3| (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f64>().sqrt();
        // The reflex side: rays at 0 and 90 degrees, dimension line at 225 degrees.
        let s2 = std::f64::consts::FRAC_1_SQRT_2 * 4.0;
        let (lines, text, strokes) = draw(info(
            I::Dimension(DimensionKind::Angular),
            vec![
                [0.0; 3],
                [10.0, 0.0, 0.0],
                [0.0, 10.0, 0.0],
                [4.0, 0.0, 0.0],
                [0.0, 4.0, 0.0],
                [-s2, -s2, 0.0],
                [-s2, -s2, 0.0],
            ],
        ));
        assert_eq!(text, "shown", "the document's displayed text");
        assert!(!strokes.is_empty());
        let arc = lines.iter().find(|l| l.len() > 3).expect("the arc");
        assert!(
            arc.iter().any(|p| dist(*p, [-s2, -s2, 0.0]) < 0.2),
            "through the dimension-line point"
        );
        assert!(
            arc.iter().all(|p| !(p[0] > 0.1 && p[1] > 0.1)),
            "not the 90 degree side"
        );
        for h in lines.iter().filter(|l| l.len() == 3) {
            assert!(
                (dist(h[0], h[1]) - 2.5).abs() < 1e-9,
                "the style's arrow size"
            );
        }
    }

    /// A dimension's "<>" placeholder is its measurement; other text stays.
    #[test]
    fn dimension_placeholder_is_the_measurement() {
        let mut d = hd::display::Annotation {
            kind: hd::display::AnnotationKind::OtherDimension,
            text: "R<> mm".into(),
            plane: [[0.0; 3]; 3],
            measurement: Some(2.5),
            points: vec![[1.0, 2.0, 3.0]],
            info: None,
        };
        let text = |d: &hd::display::Annotation| match crate::authority::annotation(d) {
            Geometry::Annotation { text, .. } => text.unwrap().1,
            _ => unreachable!(),
        };
        assert_eq!(text(&d), "R2.50 mm");
        d.measurement = None;
        assert_eq!(text(&d), "R<> mm");
    }

    /// Group / Ungroup / Explode act on the selection, each ONE Undo step; a click on
    /// one member of a group selects the whole group.
    #[test]
    fn group_ungroup_and_explode_are_transactions() {
        let mut a = opened();
        let groups = |a: &App| a.history.authority.as_ref().unwrap().doc.groups().len();
        let (p1, i5) = (index(&a, 1).unwrap() as u32, index(&a, 5).unwrap() as u32);
        a.scene.selected = vec![p1, i5];
        typed(&mut a, "Group\n");
        assert_eq!(groups(&a), 3);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let g = doc
            .groups()
            .iter()
            .find(|g| g.name == "Group01")
            .expect("Group01")
            .id;
        assert_eq!(doc.group_members(g).len(), 2);
        // Clicking instance 5's line selects the group (point 1 too).
        a.hud.toggle("gumball");
        a.scene.selected.clear();
        let cam = &a.scene.views[a.scene.active].camera;
        let (x, y) = snap::project(cam, [1.0, 0.0, 0.0]).unwrap();
        a.click(x, y);
        // The view is zoomed far out, so other objects are under the cursor too: the
        // menu offers ONE row for the group (point 1 + instance 5).
        let (at, rows) = a.hud.choose_popup.clone().expect("menu");
        let group_rows =
            |r: &&String| *r == "Point 1" || **r == format!("Block instance {}", i5 + 1);
        assert_eq!(rows.iter().filter(group_rows).count(), 1, "{rows:?}");
        let k = rows
            .iter()
            .position(|r| r == "Point 1" || r.ends_with(&format!(" {}", i5 + 1)));
        let r = narwhal_ui_core::layer_popup::menu_row(at, k.expect("the group row"));
        a.click(r[0] + 5.0, r[1] + r[3] / 2.0);
        let want = [p1, i5];
        assert!(
            want.iter().all(|k| a.scene.selected.contains(k)),
            "{:?}",
            a.scene.selected
        );
        typed(&mut a, "Undo\n");
        assert_eq!(groups(&a), 2, "Group is one Undo step");
        // Ungroup dissolves Pair (point 1's group) entirely.
        a.scene.selected = vec![index(&a, 1).unwrap() as u32];
        typed(&mut a, "Ungroup\n");
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.groups().len(), 1);
        assert!(doc
            .object(hd::Id(tag(2)))
            .unwrap()
            .attributes
            .groups
            .is_empty());
        typed(&mut a, "Undo\n");
        assert_eq!(groups(&a), 2);
        // Explode instance 4 one level: Outer's line and an Inner instance.
        let n = a.scene.doc.objects.len();
        a.scene.selected = vec![index(&a, 4).unwrap() as u32];
        typed(&mut a, "Explode\n");
        assert_eq!(index(&a, 4), None, "the instance is gone");
        assert_eq!(a.scene.doc.objects.len(), n + 1);
        let made: Vec<&Geometry> = a.scene.doc.objects[n - 1..]
            .iter()
            .map(|o| &o.geometry)
            .collect();
        assert!(
            made.iter().any(|g| matches!(g, Geometry::Curve(_))),
            "{made:?}"
        );
        assert!(
            made.iter().any(|g| matches!(g, Geometry::Instance(_))),
            "{made:?}"
        );
        typed(&mut a, "Undo\n");
        assert!(index(&a, 4).is_some(), "Explode is one Undo step");
        // A polyline explodes into its segments (one Undo step).
        typed(&mut a, "Polyline\n0,0,0\n1,0,0\n1,1,0\n\n");
        let n = a.scene.doc.objects.len();
        a.scene.selected = vec![n as u32 - 1];
        typed(&mut a, "Explode\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            n + 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let ends: Vec<(P3, P3)> = a.scene.doc.objects[n - 1..]
            .iter()
            .map(|o| ends(&o.geometry))
            .collect();
        assert_eq!(
            ends,
            [
                ([0.0; 3], [1.0, 0.0, 0.0]),
                ([1.0, 0.0, 0.0], [1.0, 1.0, 0.0])
            ]
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), n);
        // Exploding a point is refused by name.
        a.scene.selected = vec![index(&a, 1).unwrap() as u32];
        typed(&mut a, "Explode\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("not implemented"));
    }
}

#[cfg(all(test, feature = "exact"))]
mod exact_solids {
    use super::tests::{app, last, typed};

    /// Frames the 4 mm test box (0..4 on each axis, with a box's width of margin) in the
    /// active view, so a pick at a face's middle is more than the 10 px sub-object
    /// aperture from its edges at the viewport's field of view (today's x2 viewport zoom
    /// made the old +-10 framing show the top face so small that an edge fell inside it).
    fn frame_box(a: &mut App) {
        a.scene
            .camera_mut()
            .zoom_extents([-2.0, -2.0, -2.0], [6.0, 6.0, 6.0]);
        a.sync();
    }
    use super::*;

    /// The last object's recipe and its exact OCCT face count.
    fn solid(a: &App) -> (serde_json::Value, usize) {
        let o = a
            .scene
            .doc
            .objects
            .last()
            .unwrap_or_else(|| panic!("no object: {:?}", a.hud.cmd.transcript()));
        let Geometry::Solid(s @ crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?} {:?}", o.geometry, a.hud.cmd.transcript())
        };
        let d = crate::exact::tessellate("t", s, 0.1).unwrap();
        (serde_json::from_str(j).unwrap(), d.faces.len())
    }

    /// A solid with ONLY an OCCT master (no recipe, as a STEP import or a local edit
    /// leaves it): Move transforms the master in OCCT and Boolean replays it exactly; both
    /// stay masters (no recipe is invented), one Undo each, and what the document holds
    /// (and exports) is what is drawn.
    #[test]
    fn master_only_solids_move_and_boolean_exactly() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":2,"height":4}"#).unwrap();
        let cyl = a
            .history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let held = |a: &App, name: &str| {
            let o = a
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == name)
                .expect("shown");
            let d = a.history.authority.as_ref().unwrap();
            let h = d
                .doc
                .object(narwhal_host_document::Id(o.id))
                .unwrap()
                .clone();
            assert!(h.geometry.recipe().is_none(), "no recipe is invented");
            let m = h.master.expect("an OCCT master");
            (o.geometry.clone(), m.summary.as_ref().clone())
        };
        // The drawn solid is the held master (display coherent with the document).
        let shown = |g: &Geometry, m: &serde_json::Map<String, serde_json::Value>| {
            let Geometry::Solid(s @ crate::exact::Source::Master(_)) = g else {
                panic!("{g:?}")
            };
            let d = crate::exact::tessellate("t", s, 0.01).unwrap();
            let x = d.faces.iter().flat_map(|f| f.vertices.iter().map(|v| v[0]));
            let lo = x.fold(f64::MAX, f64::min);
            let b = m["bounds"][0].as_f64().unwrap();
            assert!(lo >= b - 1e-9 && lo - b < 1e-2, "drawn {lo}, held {b}");
            d.faces.len()
        };
        let lo_x =
            |m: &serde_json::Map<String, serde_json::Value>| m["bounds"][0].as_f64().unwrap();
        let volume = |m: &serde_json::Map<String, serde_json::Value>| m["volume"].as_f64().unwrap();
        let pi16 = std::f64::consts::PI * 16.0;
        let (_, m) = held(&a, &cyl);
        assert!((volume(&m) - pi16).abs() < 1e-9, "{m:?}");
        let undo = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();

        let n = undo(&a);
        typed(&mut a, &format!("SelNone\nMove\n{cyl}\n\n0,0,0\n10,0,0\n"));
        assert_eq!(undo(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let (g, m) = held(&a, &cyl);
        assert_eq!(shown(&g, &m), 3);
        assert!((lo_x(&m) - 8.0).abs() < 1e-9, "{m:?}");
        assert_eq!(
            m["face_types"],
            serde_json::json!({"CYLINDER": 1, "PLANE": 2})
        );
        assert!((volume(&m) - pi16).abs() < 1e-9);

        // Copy: the copy is the master transformed in OCCT (no recipe), one Undo.
        let n = undo(&a);
        let before: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(
            &mut a,
            &format!("SelNone\nCopy\n{cyl}\n\n0,0,0\n0,20,0\n\n"),
        );
        assert_eq!(undo(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let copy = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| o.id_string())
            .find(|k| !before.contains(k))
            .expect("a copy");
        let (g, m) = held(&a, &copy);
        assert_eq!(shown(&g, &m), 3);
        assert!(
            (m["bounds"][1].as_f64().unwrap() - 18.0).abs() < 1e-9,
            "{m:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);

        // BooleanDifference: a recipe box minus the master cylinder.
        let bx = a
            .history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":10,"dy":10,"dz":4,"xform":[1,0,0,5,0,1,0,-5,0,0,1,0,0,0,0,1]}"#
                        .into(),
                )),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let n = undo(&a);
        typed(&mut a, &format!("BooleanDifference\n{bx}\n\n{cyl}\n\n"));
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        assert_eq!(undo(&a), n + 1);
        let made = last(&a)["Created ".len()..].trim().to_string();
        let (g, m) = held(&a, &made);
        assert_eq!(shown(&g, &m), 7);
        assert_eq!(
            m["face_types"],
            serde_json::json!({"CYLINDER": 1, "PLANE": 6})
        );
        assert!((lo_x(&m) - 5.0).abs() < 1e-9);
        assert!((volume(&m) - (400.0 - pi16)).abs() < 1e-9, "{m:?}");
        assert_eq!(m["airtight"], serde_json::Value::Bool(true));
        // Exported as exact STEP surfaces.
        let dir = std::env::temp_dir().join(format!("nw-master-only-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let step = dir.join("cut.step");
        a.select_names(std::slice::from_ref(&made));
        typed(&mut a, &format!("Export {}\n", step.display()));
        assert!(last(&a).starts_with("Exported 1"), "{}", last(&a));
        let text = std::fs::read_to_string(&step).unwrap();
        assert!(text.contains("CYLINDRICAL_SURFACE"));
        std::fs::remove_dir_all(&dir).ok();
        // One Undo brings the box back; another puts the cylinder back at the origin.
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.iter().any(|o| o.id_string() == bx));
        typed(&mut a, "Undo\n");
        typed(&mut a, "Undo\n");
        let (g, m) = held(&a, &cyl);
        shown(&g, &m);
        assert!((lo_x(&m) + 2.0).abs() < 1e-9);
    }

    /// #1304 acceptance on a master-only solid: Rotate/Scale/Mirror transform the master
    /// in OCCT (still 3 faces {CYLINDER:1, PLANE:2}); a moved master saved and reopened
    /// exports STEP from its NEW position; Union and Intersection with a master stay exact
    /// and airtight; and Undo restores the original master BYTES, not just its bounds.
    #[test]
    fn master_only_transforms_reopen_and_undo_restore_exact_bytes() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":2,"height":4}"#).unwrap();
        let cyl = a
            .history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let held = |a: &App, name: &str| {
            let o = a
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == name)
                .unwrap_or_else(|| panic!("{name} shown: {:?}", a.hud.cmd.transcript()));
            let h = a
                .history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(narwhal_host_document::Id(o.id))
                .unwrap()
                .clone();
            let m = h
                .master
                .unwrap_or_else(|| panic!("{name}: no OCCT master {:?}", a.hud.cmd.transcript()));
            // No recipe is invented; a reopened .3dm keeps only the verified ref to its
            // OWN master (the app's kernel.compact_loaded_recipe).
            if let Some(r) = h.geometry.recipe() {
                let sha: String = m.sha256.iter().map(|b| format!("{b:02x}")).collect();
                let v: serde_json::Value = serde_json::from_str(r).unwrap();
                assert_eq!(
                    v["kind"], "native_master_ref",
                    "{name}: invented recipe {r}"
                );
                assert_eq!(v["sha256"], sha.as_str(), "{name}: {r}");
                assert!(v.get("xform").is_none(), "{name}: {r}");
            }
            (m.bintools.to_vec(), m.summary.as_ref().clone())
        };
        let b = |m: &serde_json::Map<String, serde_json::Value>, k: usize| {
            m["bounds"][k].as_f64().unwrap()
        };
        let vol = |m: &serde_json::Map<String, serde_json::Value>| m["volume"].as_f64().unwrap();
        let pi16 = std::f64::consts::PI * 16.0;
        let cyl_types = serde_json::json!({"CYLINDER": 1, "PLANE": 2});
        let (original, m0) = held(&a, &cyl);
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();

        // Moved to x in [8,12], then Rotate 90 about the origin: x bounds become y bounds.
        typed(&mut a, &format!("SelNone\nMove\n{cyl}\n\n0,0,0\n10,0,0\n"));
        let (moved, m) = held(&a, &cyl);
        assert!((b(&m, 0) - 8.0).abs() < 1e-9, "{m:?}");
        let n = undos(&a);
        typed(&mut a, &format!("SelNone\nRotate\n{cyl}\n\n0,0,0\n90\n"));
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        let (_, m) = held(&a, &cyl);
        assert_eq!(m["face_types"], cyl_types);
        assert!(
            (b(&m, 1) - 8.0).abs() < 1e-9 && b(&m, 0).abs() < 2.0 + 1e-9,
            "{m:?} {:?}",
            a.hud.cmd.transcript()
        );
        assert!((vol(&m) - pi16).abs() < 1e-9);
        typed(&mut a, "Undo\n");
        assert_eq!(
            held(&a, &cyl).0,
            moved,
            "Undo restores the moved master's bytes"
        );

        // Scale 2 about the origin: exact, volume x8, still a true cylinder.
        typed(&mut a, &format!("SelNone\nScale\n{cyl}\n\n0,0,0\n2\n"));
        let (_, m) = held(&a, &cyl);
        assert_eq!(m["face_types"], cyl_types);
        assert!((b(&m, 0) - 16.0).abs() < 1e-9, "{m:?}");
        assert!((vol(&m) - 8.0 * pi16).abs() < 1e-9, "{m:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(held(&a, &cyl).0, moved);

        // Mirror across the y-z plane through the origin: x in [-12, -8], airtight.
        // Mirror copies by default: the copy is a new master-only object.
        typed(&mut a, &format!("SelNone\nMirror\n{cyl}\n\n0,0,0\n0,1,0\n"));
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_eq!(
            held(&a, &cyl).0,
            moved,
            "the mirrored original is unchanged"
        );
        let mirrored = a.scene.doc.objects[1].id_string();
        let (_, m) = held(&a, &mirrored);
        assert_eq!(m["face_types"], cyl_types);
        assert!(
            (b(&m, 0) + 12.0).abs() < 1e-9 && (b(&m, 3) + 8.0).abs() < 1e-9,
            "{m:?}"
        );
        assert_eq!(m["airtight"], serde_json::Value::Bool(true));
        assert!(
            (vol(&m) - pi16).abs() < 1e-9,
            "mirror keeps a positive volume: {m:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(held(&a, &cyl).0, moved);

        // Saved and reopened, the moved master exports from x in [8, 12].
        let dir = std::env::temp_dir().join(format!("nw-c1304-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("moved.3dm");
        typed(&mut a, &format!("Save {}\n", file.display()));
        // RT-07: a .3dm is always an interchange copy.
        assert!(last(&a).starts_with("Exported "), "{}", last(&a));
        let mut r = app();
        typed(&mut r, &format!("Open {}\n", file.display()));
        assert_eq!(r.scene.doc.objects.len(), 1, "{:?}", r.hud.cmd.transcript());
        let (reopened, m) = held(&r, &cyl);
        assert_eq!(reopened, moved, "the reopened master is the moved bytes");
        assert!((b(&m, 0) - 8.0).abs() < 1e-9, "{m:?}");
        let step = dir.join("moved.step");
        r.select_names(std::slice::from_ref(&cyl));
        typed(&mut r, &format!("Export {}\n", step.display()));
        assert!(last(&r).starts_with("Exported 1"), "{}", last(&r));
        let text = std::fs::read_to_string(&step).unwrap();
        assert!(text.contains("CYLINDRICAL_SURFACE"));
        let xs: Vec<f64> = text
            .match_indices("CARTESIAN_POINT")
            .filter_map(|(i, _)| {
                let t = &text[i..];
                // CARTESIAN_POINT('',(x,y,z))
                let open = t.find(",(")? + 2;
                let close = t[open..].find(')')? + open;
                // 3D points only (pcurves carry 2D parameter points).
                let c: Vec<&str> = t[open..close].split(',').collect();
                (c.len() == 3).then(|| c[0].trim().parse().ok())?
            })
            .collect();
        assert!(!xs.is_empty());
        assert!(
            // The file's world placement sits at 0; every geometric point is in [8, 12]
            // (unmoved, the seam would be at x = 2 and the axis at 0 only).
            xs.iter()
                .all(|&x| x == 0.0 || (8.0 - 1e-6..=12.0 + 1e-6).contains(&x))
                && xs.iter().any(|&x| (x - 12.0).abs() < 1e-6)
                && xs.iter().filter(|&&x| (x - 10.0).abs() < 1e-6).count() >= 2,
            "STEP points outside the moved position: {xs:?}"
        );
        std::fs::remove_dir_all(&dir).ok();

        // Union and Intersection of a recipe box with the moved master: exact, airtight.
        let bx = a
            .history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":4,"dy":4,"dz":2,"xform":[1,0,0,8,0,1,0,0,0,0,1,1,0,0,0,1]}"#
                        .into(),
                )),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let n = undos(&a);
        typed(&mut a, &format!("BooleanIntersection\n{bx}\n\n{cyl}\n\n"));
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        assert_eq!(undos(&a), n + 1);
        let made = last(&a)["Created ".len()..].trim().to_string();
        // MEASURED (reference): the BooleanIntersection result is NOT selected.
        assert!(a.scene.selected.is_empty(), "{:?}", a.scene.selected);
        let (_, m) = held(&a, &made);
        // Box x in [8,12], y in [0,4], z in [1,3]: half the disc (y >= 0) times height 2.
        assert_eq!(m["airtight"], serde_json::Value::Bool(true), "{m:?}");
        assert_eq!(
            m["face_types"],
            serde_json::json!({"CYLINDER": 1, "PLANE": 3}),
            "{m:?}"
        );
        assert!((vol(&m) - std::f64::consts::PI * 4.0).abs() < 1e-9, "{m:?}");
        typed(&mut a, "Undo\n");
        typed(&mut a, &format!("BooleanUnion\n{bx}\n{cyl}\n\n"));
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        let made = last(&a)["Created ".len()..].trim().to_string();
        let selected: Vec<String> = a
            .scene
            .selected
            .iter()
            .map(|&k| a.scene.doc.objects[k as usize].id_string())
            .collect();
        assert_eq!(selected, vec![made.clone()]);
        let (_, m) = held(&a, &made);
        assert_eq!(m["airtight"], serde_json::Value::Bool(true), "{m:?}");
        let pi4 = std::f64::consts::PI * 4.0;
        assert!((vol(&m) - (pi16 + 32.0 - pi4)).abs() < 1e-9, "{m:?}");
        assert!(m["face_types"]["CYLINDER"].as_u64().unwrap() >= 1, "{m:?}");

        // Undo all the way back: the ORIGINAL master bytes, byte for byte.
        while undos(&a) > 0 && a.scene.doc.objects.iter().any(|o| o.id_string() != cyl)
            || held(&a, &cyl).1["bounds"][0].as_f64().unwrap() > 0.0
        {
            typed(&mut a, "Undo\n");
        }
        let (back, m) = held(&a, &cyl);
        assert_eq!(
            back, original,
            "Undo restores the original master bytes exactly"
        );
        assert_eq!(m, m0);
    }

    /// Delete with a picked face removes THAT face exactly: the box becomes an open
    /// polysurface of 5 planar faces (not airtight, no recipe), one Undo; DeleteFace
    /// does the same, and picked edges are still refused by name.
    #[test]
    fn delete_removes_a_picked_face_exactly() {
        let mut a = app();
        let solid = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#.into(),
        ));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        a.sync();
        frame_box(&mut a);
        let held = |a: &App| {
            let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
            let o = a
                .history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(id)
                .unwrap()
                .clone();
            let m = o.master.expect("a master");
            (m.summary.as_ref().clone(), o.geometry.recipe().is_some())
        };
        let cam = *a.scene.camera();
        let (x, y) = snap::project(&cam, [2.0, 2.0, 4.0]).unwrap();
        a.click_with(x, y, true, true);
        assert_eq!(a.sel_parts.len(), 1);
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Delete\n");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let (m, recipe) = held(&a);
        assert_eq!(m["face_types"], serde_json::json!({"PLANE": 5}), "{m:?}");
        assert_eq!(m["airtight"], serde_json::Value::Bool(false));
        assert!(!recipe, "the old recipe would rebuild the deleted face");
        // The top is gone: z of the drawn faces never reaches 4 except on side edges.
        typed(&mut a, "Undo\n");
        let (m, recipe) = held(&a);
        assert_eq!(m["face_types"], serde_json::json!({"PLANE": 6}));
        assert!(recipe);
        // DeleteFace with nothing picked says how.
        typed(&mut a, "DeleteFace\n");
        assert!(
            last(&a).starts_with("DeleteFace: pick faces"),
            "{}",
            last(&a)
        );
        a.click_with(x, y, true, true);
        typed(&mut a, "DeleteFace\n");
        assert_eq!(last(&a), "Deleted 1 face(s)");
        assert_eq!(held(&a).0["face_types"], serde_json::json!({"PLANE": 5}));
    }

    /// A picked face is held by the solid's stable id and OCCT index: it survives an
    /// edit that re-lists the objects, a display re-tessellation at a new zoom, and a
    /// layer edit (which keeps the object selection too).
    #[test]
    fn picked_parts_and_the_selection_survive_rebuilds() {
        use narwhal_host_select::PartKind;
        let mut a = app();
        typed(&mut a, "Line\n10,0,0\n12,0,0\n");
        let solid = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#.into(),
        ));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        let boxk = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| matches!(o.geometry, Geometry::Solid(_)))
            .unwrap();
        let parts = crate::mouse::scene(&a.scene, false, &[]);
        let top = parts.objects[boxk]
            .parts
            .iter()
            .find(|p| {
                p.kind == PartKind::Face
                    && !p.display.triangles.is_empty()
                    && p.display.triangles.iter().flatten().all(|q| q[2] == 4.0)
            })
            .map(|p| p.index)
            .unwrap();
        let id = u128::from_le_bytes(a.scene.doc.objects[boxk].id);
        a.sel_parts = vec![(id, PartKind::Face, top)];
        let centre = |a: &App| a.parts_centre().expect("the picked face");
        let close = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9);
        assert!(close(centre(&a), [2.0, 2.0, 4.0]));
        // Edit the line: it is re-listed, the box changes position in the list.
        let line = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| matches!(o.geometry, Geometry::Curve(_)))
            .unwrap();
        let lid = a.scene.doc.objects[line].id_string();
        a.scene.selected = vec![line as u32];
        // (Move acts on picked parts when there are any: set them aside for this edit.)
        let picked = std::mem::take(&mut a.sel_parts);
        typed(&mut a, "Move\n0,0,0\n0,1,0\n");
        a.sel_parts = picked;
        assert_ne!(
            a.scene
                .doc
                .objects
                .iter()
                .position(|o| matches!(o.geometry, Geometry::Solid(_))),
            Some(boxk),
            "the box was re-listed ({lid})"
        );
        assert!(
            close(centre(&a), [2.0, 2.0, 4.0]),
            "the same face after the edit"
        );
        // Re-tessellation at a new zoom keeps the face (OCCT numbering).
        a.scene
            .camera_mut()
            .zoom_extents([1.9, 1.9, 3.9], [2.1, 2.1, 4.1]);
        assert!(a.scene.refresh_wires(), "re-tessellated");
        assert!(
            close(centre(&a), [2.0, 2.0, 4.0]),
            "the same face after re-tessellation"
        );
        // A layer edit keeps the object selection.
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| matches!(o.geometry, Geometry::Solid(_)))
            .unwrap();
        a.scene.selected = vec![k as u32];
        a.after_layer_edit(Ok(String::new()));
        let k2 = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| matches!(o.geometry, Geometry::Solid(_)))
            .unwrap();
        assert_eq!(a.scene.selected, vec![k2 as u32]);
    }

    /// Move on a picked face of an exact solid moves that face exactly (an OCCT local
    /// move: still six planar faces, now 5 tall) as one Undo; a vertex is refused by
    /// name and leaves the document alone.
    #[test]
    fn move_acts_on_a_picked_face_exactly() {
        let mut a = app();
        let solid = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#.into(),
        ));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        a.sync();
        frame_box(&mut a);
        let cam = *a.scene.camera();
        let (x, y) = snap::project(&cam, [2.0, 2.0, 4.0]).unwrap();
        a.click_with(x, y, true, true);
        assert_eq!(a.sel_parts.len(), 1);
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Move\n0,0,0\n0,0,1\n");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let Geometry::Solid(s @ crate::exact::Source::Master(_)) = &a.scene.doc.objects[0].geometry
        else {
            panic!("{:?}", a.hud.cmd.transcript())
        };
        let d = crate::exact::tessellate("t", s, 0.01).unwrap();
        assert_eq!(d.faces.len(), 6);
        assert!(d.faces.iter().all(|f| f.surface_type == 0), "all planar");
        let zs = d.faces.iter().flat_map(|f| f.vertices.iter().map(|v| v[2]));
        let (lo, hi) = zs.fold((f64::MAX, f64::MIN), |(l, h), z| (l.min(z), h.max(z)));
        assert!(lo.abs() < 1e-9 && (hi - 5.0).abs() < 1e-9, "{lo}..{hi}");
        // One Undo restores the box (its recipe).
        typed(&mut a, "Undo\n");
        assert!(matches!(
            &a.scene.doc.objects[0].geometry,
            Geometry::Solid(crate::exact::Source::Recipe(_))
        ));
        // A picked edge (the top front one, via the Choose menu) moves exactly: the
        // two faces meeting there tilt, the solid keeps 6 faces and grows to y = -1.
        a.sel_parts.clear();
        let (x, y) = snap::project(&cam, [2.0, 0.0, 4.0]).unwrap();
        a.click_with(x, y, true, true);
        let (m, rows) = a.hud.choose_popup.clone().expect("a menu");
        assert!(rows[0].contains("edge"), "{rows:?}");
        let r = narwhal_ui_core::layer_popup::menu_row(m, 0);
        a.click(r[0] + 5.0, r[1] + r[3] / 2.0);
        assert_eq!(a.sel_parts.len(), 1);
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Move\n0,0,0\n0,-1,0\n");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let Geometry::Solid(s) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        let d = crate::exact::tessellate("t", s, 0.01).unwrap();
        assert_eq!(d.faces.len(), 6);
        let ylo = d
            .faces
            .iter()
            .flat_map(|f| f.vertices.iter().map(|v| v[1]))
            .fold(f64::MAX, f64::min);
        assert!((ylo + 1.0).abs() < 1e-9, "{ylo}");
        // Delete with a part picked never deletes the whole solid.
        typed(&mut a, "Delete\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        // A vertex, numbered as OCCT numbers it: the drawn corner (4, 0, 4) moves.
        typed(&mut a, "Undo\n");
        let parts = crate::mouse::scene(&a.scene, false, &[]);
        let find = |kind, test: &dyn Fn(&narwhal_host_select::Display) -> bool| {
            parts.objects[0]
                .parts
                .iter()
                .find(|p| p.kind == kind && test(&p.display))
                .map(|p| p.index)
                .expect("the part")
        };
        use narwhal_host_select::PartKind;
        let corner = find(PartKind::Vertex, &|d| d.points.contains(&[4.0, 0.0, 4.0]));
        let id0 = u128::from_le_bytes(a.scene.doc.objects[0].id);
        a.sel_parts = vec![(id0, PartKind::Vertex, corner)];
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Move\n0,0,0\n0,0,1\n");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let Geometry::Solid(s) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        let d = crate::exact::tessellate("t", s, 0.01).unwrap();
        let verts: Vec<P3> = d.faces.iter().flat_map(|f| f.vertices.clone()).collect();
        let near = |q: P3| {
            verts
                .iter()
                .any(|v| (0..3).all(|i| (v[i] - q[i]).abs() < 1e-9))
        };
        assert!(
            near([4.0, 0.0, 5.0]) && !near([4.0, 4.0, 5.0]),
            "only that corner rose"
        );
        // Two faces at once (top and bottom, both up 1): one Undo, the box at z 1..5.
        typed(&mut a, "Undo\n");
        let flat = |z: f64| {
            move |d: &narwhal_host_select::Display| {
                !d.triangles.is_empty() && d.triangles.iter().flatten().all(|p| p[2] == z)
            }
        };
        let (top, bottom) = (
            find(PartKind::Face, &flat(4.0)),
            find(PartKind::Face, &flat(0.0)),
        );
        let id0 = u128::from_le_bytes(a.scene.doc.objects[0].id);
        a.sel_parts = vec![(id0, PartKind::Face, top), (id0, PartKind::Face, bottom)];
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Move\n0,0,0\n0,0,1\n");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        let Geometry::Solid(s) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        let d = crate::exact::tessellate("t", s, 0.01).unwrap();
        let zs = d.faces.iter().flat_map(|f| f.vertices.iter().map(|v| v[2]));
        let (lo, hi) = zs.fold((f64::MAX, f64::MIN), |(l, h), z| (l.min(z), h.max(z)));
        assert!(
            (lo - 1.0).abs() < 1e-9 && (hi - 5.0).abs() < 1e-9,
            "{lo}..{hi}"
        );
    }

    /// Rotating a picked face tilts it EXACTLY (host_document object_with_transformed_parts):
    /// a box's top turned 10 degrees about its centre line stays 6 planar faces, airtight,
    /// with the closed-form volume and top height; one Undo.
    #[test]
    fn rotating_a_picked_face_tilts_it_exactly() {
        let mut a = app();
        let solid = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#.into(),
        ));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        a.sync();
        frame_box(&mut a);
        let cam = *a.scene.camera();
        let (x, y) = snap::project(&cam, [2.0, 2.0, 4.0]).unwrap();
        a.click_with(x, y, true, true);
        assert_eq!(a.sel_parts.len(), 1);
        let t = 10f64.to_radians();
        let (c, s) = (t.cos(), t.sin());
        // T(p) * Rx(10) * T(-p), p = (2, 2, 4).
        let rx = [1., 0., 0., 0., 0., c, -s, 0., 0., s, c, 0., 0., 0., 0., 1.];
        let mul = |a: &[f64; 16], b: &[f64; 16]| -> [f64; 16] {
            std::array::from_fn(|i| (0..4).map(|k| a[4 * (i / 4) + k] * b[4 * k + i % 4]).sum())
        };
        let m = mul(
            &geom::translation([2.0, 2.0, 4.0]),
            &mul(&rx, &geom::translation([-2.0, -2.0, -4.0])),
        );
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.move_parts(&m).unwrap();
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let o = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap()
            .clone();
        let sm = o.master.unwrap().summary.as_ref().clone();
        assert_eq!(sm["face_types"], serde_json::json!({"PLANE": 6}), "{sm:?}");
        assert_eq!(sm["airtight"], serde_json::Value::Bool(true));
        // The face turns rigidly: its edges at y = 2 -+ 2cos10, z = 4 -+ 2sin10; the side
        // planes re-solve through them, so the yz section has area 16 - 4d, d = 2 - 2cos10.
        let d = 2.0 - 2.0 * c;
        let v = sm["volume"].as_f64().unwrap();
        assert!((v - 4.0 * (16.0 - 4.0 * d)).abs() < 1e-9, "{sm:?}");
        let top = sm["bounds"][5].as_f64().unwrap();
        assert!((top - (4.0 + 2.0 * s)).abs() < 1e-9, "{top}");
        typed(&mut a, "Undo\n");
        let o = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap()
            .clone();
        assert!(o.geometry.recipe().is_some(), "Undo brings the box back");
    }

    /// Ctrl+Shift picks an exact solid's faces, edges and vertices as sub-objects (the
    /// object itself is not selected), draws them, and a plain click elsewhere clears them.
    #[test]
    fn subobject_picks_on_exact_solids() {
        use narwhal_host_select::PartKind;
        let mut a = app();
        let solid = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#.into(),
        ));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        a.sync();
        frame_box(&mut a);
        let cam = *a.scene.camera();
        let at = |p: P3| snap::project(&cam, p).unwrap();
        // The top face's middle.
        let (x, y) = at([2.0, 2.0, 4.0]);
        a.click_with(x, y, true, true);
        assert!(a.scene.selected.is_empty(), "the object is not selected");
        assert_eq!(a.sel_parts.len(), 1, "{:?}", a.sel_parts);
        assert_eq!(a.sel_parts[0].1, PartKind::Face);
        assert!(
            !a.hud.marks.part_tris.is_empty(),
            "the face is drawn selected"
        );
        // An edge's middle adds that edge.
        // An edge's middle touches the edge and both faces: the "Choose" menu, edge first.
        let (x, y) = at([2.0, 0.0, 4.0]);
        a.click_with(x, y, true, true);
        let (m, rows) = a.hud.choose_popup.clone().expect("a menu");
        assert!(rows[0].contains("edge"), "{rows:?}");
        let r = narwhal_ui_core::layer_popup::menu_row(m, 0);
        a.click(r[0] + 5.0, r[1] + r[3] / 2.0);
        assert_eq!(a.sel_parts.len(), 2, "{:?}", a.sel_parts);
        assert_eq!(a.sel_parts[1].1, PartKind::Edge);
        assert!(!a.hud.marks.parts.is_empty());
        // A corner adds a vertex.
        let (x, y) = at([4.0, 0.0, 4.0]);
        a.click_with(x, y, true, true);
        let (m, rows) = a.hud.choose_popup.clone().expect("a menu");
        let k = rows
            .iter()
            .position(|r| r.contains("vertex"))
            .expect("a vertex row");
        let r = narwhal_ui_core::layer_popup::menu_row(m, k);
        a.click(r[0] + 5.0, r[1] + r[3] / 2.0);
        assert_eq!(
            a.sel_parts.last().unwrap().1,
            PartKind::Vertex,
            "{:?}",
            a.sel_parts
        );
        // A direct pick (no menu) adds to the sub-objects already selected.
        let n = a.sel_parts.len();
        let (x, y) = at([2.0, 0.0, 2.0]);
        a.click_with(x, y, true, true);
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.sel_parts.len(), n + 1, "{:?}", a.sel_parts);
        // A plain click on nothing clears the sub-object selection (the pane's corner,
        // away from its title, which only activates the viewport).
        a.click_with(
            cam.x0 + cam.width - 3.0,
            cam.y0 + cam.height - 3.0,
            false,
            false,
        );
        assert!(a.sel_parts.is_empty());
        assert!(a.hud.marks.part_tris.is_empty());
    }

    /// Object snaps reach an exact solid's OCCT edges: Cen of a cylinder's top circle is
    /// its exact centre, End of a box corner its exact vertex.
    #[test]
    fn object_snaps_on_exact_solids() {
        let mut a = app();
        let solid = |r: &str| Geometry::Solid(crate::exact::Source::Recipe(r.into()));
        a.history
            .add(
                &mut a.scene.doc,
                solid(r#"{"kind":"cylinder","radius":2,"height":4}"#),
            )
            .unwrap();
        a.history
            .add(&mut a.scene.doc, solid(r#"{"kind":"box","dx":2,"dy":3,"dz":4,"xform":[1,0,0,6,0,1,0,0,0,0,1,0,0,0,0,1]}"#))
            .unwrap();
        a.scene.rebuild();
        let modes = snap::Modes {
            osnap: true,
            suspend: false,
            first_point: true,
            grid: false,
            ortho: false,
            grid_spacing: 1.0,
            ortho_angle: 90.0,
        };
        let at = |a: &App, m: narwhal_host_snaps::Mode, near: P3| {
            let mut s = narwhal_host_snaps::Settings::default();
            s.only(m);
            let (x, y) = snap::project(a.scene.camera(), near).unwrap();
            snap::snap(
                a.scene.camera(),
                &a.scene.doc,
                &a.scene.exact,
                None,
                x + 2.0,
                y,
                modes,
                (None, None),
                &s,
            )
            .filter(|s| matches!(s.kind, Some(snap::SnapKind::Osnap(_))))
            .map(|s| s.point)
        };
        let c = at(&a, narwhal_host_snaps::Mode::Cen, [0.0, 0.0, 4.0]).expect("a centre snap");
        assert!(
            (0..3).all(|i| (c[i] - [0.0, 0.0, 4.0][i]).abs() < 1e-12),
            "{c:?}"
        );
        let e = at(&a, narwhal_host_snaps::Mode::End, [8.0, 3.0, 4.0]).expect("an end snap");
        assert!(
            (0..3).all(|i| (e[i] - [8.0, 3.0, 4.0][i]).abs() < 1e-12),
            "{e:?}"
        );
        let close = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9);
        // Mid of the box's top edge (6,3,4)-(8,3,4).
        let m = at(&a, narwhal_host_snaps::Mode::Mid, [7.0, 3.0, 4.0]).expect("a mid snap");
        assert!(close(m, [7.0, 3.0, 4.0]), "{m:?}");
        // Perp and Tan from a base point to the cylinder's top circle (r 2, z 4): the foot
        // from (0,5,4) is (0,2,4); a tangent from (4,0,4) touches at (1, sqrt 3, 4).
        let from = |a: &App, m, near: P3, base: P3| {
            let mut s = narwhal_host_snaps::Settings::default();
            s.only(m);
            let (x, y) = snap::project(a.scene.camera(), near).unwrap();
            let modes = snap::Modes {
                first_point: false,
                ..modes
            };
            snap::snap(
                a.scene.camera(),
                &a.scene.doc,
                &a.scene.exact,
                None,
                x + 1.0,
                y,
                modes,
                (Some(base), None),
                &s,
            )
            .filter(|s| matches!(s.kind, Some(snap::SnapKind::Osnap(_))))
            .map(|s| s.point)
        };
        let p = from(
            &a,
            narwhal_host_snaps::Mode::Perp,
            [0.0, 2.0, 4.0],
            [0.0, 5.0, 4.0],
        );
        assert!(p.is_some_and(|p| close(p, [0.0, 2.0, 4.0])), "perp {p:?}");
        let t3 = 3f64.sqrt();
        let t = from(
            &a,
            narwhal_host_snaps::Mode::Tan,
            [1.0, t3, 4.0],
            [4.0, 0.0, 4.0],
        );
        assert!(t.is_some_and(|p| close(p, [1.0, t3, 4.0])), "tan {t:?}");
        // Int of a line across the top circle with the exact circle edge: (2,0,4).
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(crate::edit::line_curve([-3.0, 0.0, 4.0], [3.0, 0.0, 4.0])),
            )
            .unwrap();
        a.scene.rebuild();
        let i = at(&a, narwhal_host_snaps::Mode::Int, [2.0, 0.0, 4.0]).expect("an int snap");
        assert!(close(i, [2.0, 0.0, 4.0]), "{i:?}");
    }

    /// A picked face keeps its id (the OCCT `TopExp::MapShapes` index) when the solid is
    /// re-tessellated at a finer view scale and across Undo/Redo: the id is topology,
    /// not a triangle number.
    #[test]
    fn subobject_ids_survive_retessellation_and_undo() {
        use narwhal_host_select::PartKind;
        let mut a = app();
        let solid = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"cylinder","radius":2,"height":4}"#.into(),
        ));
        a.scene
            .camera_mut()
            .zoom_extents([-2.5, -2.5, 0.0], [2.5, 2.5, 4.0]);
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        a.sync();
        let s = std::f64::consts::FRAC_1_SQRT_2 * 2.0;
        // Mid-height on the side, facing the camera, and the top face's middle.
        let side = [-s, -s, 2.0];
        let pick = |a: &mut App, p: P3| -> (u128, PartKind, u32) {
            a.sel_parts.clear();
            let (x, y) = snap::project(a.scene.camera(), p).unwrap();
            a.click_with(x, y, true, true);
            assert_eq!(a.sel_parts.len(), 1, "{:?}", a.sel_parts);
            a.sel_parts[0]
        };
        let tris = |a: &App| -> usize {
            a.scene
                .exact
                .get(&a.scene.doc.objects[0].id)
                .unwrap()
                .faces
                .iter()
                .map(|f| f.triangles.len())
                .sum()
        };
        let face = pick(&mut a, side);
        let top = pick(&mut a, [0.0, 0.0, 4.0]);
        assert_eq!(face.1, PartKind::Face);
        assert_ne!(face.2, top.2, "different faces, different ids");
        let before = tris(&a);
        // Zoom far in: the solid is re-tessellated finer.
        a.scene
            .camera_mut()
            .zoom_extents([-s - 0.05, -s - 0.05, 1.95], [-s + 0.05, -s + 0.05, 2.05]);
        a.scene.rebuild();
        a.sync();
        assert!(
            tris(&a) > before,
            "re-tessellated ({before} -> {})",
            tris(&a)
        );
        assert_eq!(
            pick(&mut a, side),
            face,
            "same face id after re-tessellation"
        );
        // The id names the face the triangles belong to: every one on radius 2.
        let parts = crate::mouse::scene(&a.scene, false, &[]);
        let p = parts.objects[0]
            .parts
            .iter()
            .find(|p| p.kind == PartKind::Face && p.index == face.2)
            .unwrap();
        assert!(p
            .display
            .triangles
            .iter()
            .flatten()
            .all(|q| (q[0].hypot(q[1]) - 2.0).abs() < 1e-6));
        // Undo + Redo rebuilds the solid: the same point picks the same id.
        a.scene
            .camera_mut()
            .zoom_extents([-2.5, -2.5, 0.0], [2.5, 2.5, 4.0]);
        a.undo(false);
        a.undo(true);
        a.sync();
        let again = pick(&mut a, [0.0, 0.0, 4.0]);
        assert_eq!(
            (again.1, again.2),
            (top.1, top.2),
            "same face id after Undo/Redo"
        );
    }

    /// Ctrl+Shift pick of one point with the sub-object selection cleared first.
    fn pick_part(a: &mut App, p: P3) -> Vec<(u128, narwhal_host_select::PartKind, u32)> {
        a.sel_parts.clear();
        a.hud.choose_popup = None;
        let (x, y) = snap::project(a.scene.camera(), p).unwrap();
        a.click_with(x, y, true, true);
        a.sel_parts.clone()
    }

    /// Sub-object ids are OCCT topology, so they survive Save and Open in both formats.
    #[test]
    fn subobject_ids_survive_save_and_reopen() {
        use narwhal_host_select::PartKind;
        let dir = std::env::temp_dir().join(format!("nw-host-subids-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = std::f64::consts::FRAC_1_SQRT_2 * 2.0;
        let side = [-s, -s, 2.0];
        let zoom = |a: &mut App| {
            a.scene
                .camera_mut()
                .zoom_extents([-2.5, -2.5, 0.0], [2.5, 2.5, 4.0]);
        };
        for name in ["ids.narwhal", "ids.3dm"] {
            let mut a = app();
            zoom(&mut a);
            let solid = Geometry::Solid(crate::exact::Source::Recipe(
                r#"{"kind":"cylinder","radius":2,"height":4}"#.into(),
            ));
            a.history.add(&mut a.scene.doc, solid).unwrap();
            a.scene.rebuild();
            a.sync();
            let before = pick_part(&mut a, side);
            assert_eq!(before.len(), 1, "{before:?}");
            assert_eq!(before[0].1, PartKind::Face);
            let path = dir.join(name);
            typed(&mut a, &format!("SaveAs {}\n", path.display()));
            let mut b = app();
            typed(&mut b, &format!("Open {}\n", path.display()));
            zoom(&mut b);
            b.scene.rebuild();
            b.sync();
            let after = pick_part(&mut b, side);
            assert_eq!(
                after.iter().map(|p| (p.1, p.2)).collect::<Vec<_>>(),
                [(before[0].1, before[0].2)],
                "{name}"
            );
        }
    }

    fn h1132_app(recipe: &str) -> App {
        let mut a = app();
        a.scene
            .camera_mut()
            .zoom_extents([-3.0, -3.0, 0.0], [5.0, 5.0, 5.0]);
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(recipe.into())),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        a
    }

    fn h1132_pick(a: &mut App, filter: &str, p: P3) -> (u128, narwhal_host_select::PartKind, u32) {
        typed(a, &format!("SubObjectFilter {filter}\n"));
        let got = pick_part(a, p);
        assert!(
            a.hud.choose_popup.is_none(),
            "one filtered hit: {filter} at {p:?}"
        );
        assert_eq!(got.len(), 1, "{filter} at {p:?}: {got:?}");
        assert!(
            a.scene.selected.is_empty(),
            "a part is not a whole-object selection"
        );
        got[0]
    }

    /// Resolve the actual picked zero-based topology index through the production
    /// exact-master ABI, independently of the display polyline/triangle payload.
    fn h1132_signature(
        a: &App,
        key: (u128, narwhal_host_select::PartKind, u32),
    ) -> serde_json::Value {
        extern "C" {
            fn narwhal_geometry_core_subobject_signature_v1(
                brep: *const u8,
                length: usize,
                component: u32,
                index: u64,
                output: *mut u8,
                capacity: usize,
                detail: *mut u8,
                detail_capacity: usize,
            ) -> i64;
        }
        let o = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(narwhal_host_document::Id(key.0.to_le_bytes()))
            .unwrap();
        let bytes = &o.master.as_ref().unwrap().bintools;
        let component = match key.1 {
            narwhal_host_select::PartKind::Face => 1,
            narwhal_host_select::PartKind::Edge => 2,
            narwhal_host_select::PartKind::Vertex => 3,
        };
        let mut detail = [0u8; 1024];
        let mut call = |out, cap| unsafe {
            narwhal_geometry_core_subobject_signature_v1(
                bytes.as_ptr(),
                bytes.len(),
                component,
                u64::from(key.2) + 1,
                out,
                cap,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        let n = call(std::ptr::null_mut(), 0);
        assert!(n > 0 && n < 1024 * 1024, "exact signature refused: {n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        serde_json::from_slice(&out).unwrap()
    }

    #[test]
    fn h1132_box_face_full_key_survives_redraw_and_one_undo_redo() {
        let mut a = h1132_app(r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let before = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap()
            .clone();
        let key = h1132_pick(&mut a, "Faces", [2.0, 2.0, 4.0]);
        assert_eq!(key.0, u128::from_le_bytes(id.0));
        let signature = h1132_signature(&a, key);
        assert_eq!(signature["type"], "PLANE");
        assert!((signature["centroid"][2].as_f64().unwrap() - 4.0).abs() < 1e-12);
        assert!((signature["measure"].as_f64().unwrap() - 16.0).abs() < 1e-12);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            1,
            "picks do not record history"
        );
        for _ in 0..3 {
            a.scene.exact = crate::exact::Cache::default();
            a.scene.rebuild();
            a.sync();
            assert_eq!(h1132_pick(&mut a, "Faces", [2.0, 2.0, 4.0]), key);
        }
        typed(&mut a, "Undo\n");
        assert!(
            a.scene.doc.objects.is_empty(),
            "one Undo removes the sole creation"
        );
        typed(&mut a, "Redo\n");
        assert_eq!(h1132_pick(&mut a, "Faces", [2.0, 2.0, 4.0]), key);
        assert_eq!(
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(id)
                .unwrap(),
            &before,
            "picking and redraw never edit exact geometry or recipes"
        );
        assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), 1);
    }

    #[test]
    fn h1132_cylinder_edge_pick_resolves_to_exact_circle_not_display_segment() {
        let mut a = h1132_app(r#"{"kind":"cylinder","radius":2,"height":4}"#);
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let before = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap()
            .clone();
        let s = 2.0 * std::f64::consts::FRAC_1_SQRT_2;
        let key = h1132_pick(&mut a, "Edges", [-s, -s, 4.0]);
        let sig = h1132_signature(&a, key);
        assert_eq!(sig["type"], "CIRCLE");
        assert!(
            (sig["measure"].as_f64().unwrap() - 4.0 * std::f64::consts::PI).abs() < 1e-10,
            "whole circle, not a chord: {sig}"
        );
        assert!(
            (sig["centroid"][2].as_f64().unwrap() - 4.0).abs() < 1e-12,
            "top, not bottom circle"
        );
        let d = a.scene.exact.get(&id.0).unwrap();
        assert_eq!(d.faces.len(), 3);
        assert_eq!(d.faces.iter().filter(|f| f.surface_type == 0).count(), 2);
        assert_eq!(d.faces.iter().filter(|f| f.surface_type == 1).count(), 1);
        assert_eq!(
            d.edges.len(),
            3,
            "two circles and one seam, not mesh segments"
        );
        let n = d
            .edges
            .iter()
            .zip(&d.edge_ids)
            .find(|(_, i)| **i == key.2)
            .unwrap()
            .0
            .len();
        a.scene
            .camera_mut()
            .zoom_extents([-s - 0.2, -s - 0.2, 3.8], [-s + 0.2, -s + 0.2, 4.2]);
        a.scene.rebuild();
        a.sync();
        assert_eq!(h1132_pick(&mut a, "Edges", [-s, -s, 4.0]), key);
        let d = a.scene.exact.get(&id.0).unwrap();
        assert!(
            d.edges
                .iter()
                .zip(&d.edge_ids)
                .find(|(_, i)| **i == key.2)
                .unwrap()
                .0
                .len()
                > n,
            "display sampling changed, topology did not"
        );
        assert_eq!(h1132_signature(&a, key), sig);
        let master = before.master.as_ref().unwrap();
        assert_eq!(master.summary["airtight"], true);
        assert_eq!(
            master.summary["face_types"],
            serde_json::json!({"CYLINDER": 1, "PLANE": 2})
        );
        assert_eq!(
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(id)
                .unwrap(),
            &before
        );
    }

    #[test]
    fn h1132_all_kinds_keep_uuid_and_exact_topology_across_both_save_formats() {
        let dir = std::env::temp_dir().join(format!("nw-h1132-all-kinds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ext in ["narwhal", "3dm"] {
            let mut a = h1132_app(r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
            let points = [
                ("Faces", [2.0, 2.0, 4.0]),
                ("Edges", [2.0, 0.0, 4.0]),
                ("Vertices", [4.0, 0.0, 4.0]),
            ];
            let keys: Vec<_> = points
                .iter()
                .map(|(f, p)| h1132_pick(&mut a, f, *p))
                .collect();
            let sigs: Vec<_> = keys.iter().map(|k| h1132_signature(&a, *k)).collect();
            let path = dir.join(format!("box.{ext}"));
            typed(&mut a, &format!("SaveAs {}\n", path.display()));
            assert!(path.is_file(), "actual SaveAs succeeded: {}", last(&a));
            let mut b = app();
            typed(&mut b, &format!("Open {}\n", path.display()));
            assert_eq!(b.scene.doc.objects.len(), 1, "actual Open: {}", last(&b));
            b.scene
                .camera_mut()
                .zoom_extents([-3.0, -3.0, 0.0], [5.0, 5.0, 5.0]);
            b.scene.rebuild();
            b.sync();
            for (i, (f, p)) in points.iter().enumerate() {
                let key = h1132_pick(&mut b, f, *p);
                assert_eq!(key, keys[i], "full UUID-qualified {f} key in {ext}");
                assert_eq!(h1132_signature(&b, key), sigs[i], "same exact {f} in {ext}");
            }
            assert_eq!(
                b.history.authority.as_ref().unwrap().doc.undo_count(),
                0,
                "opening and selection start no parallel history"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn h1132_filters_have_positive_vertex_edge_face_picks_and_no_history() {
        use narwhal_host_select::PartKind;
        let mut a = h1132_app(r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let points = [
            ("Faces", PartKind::Face, [2.0, 2.0, 4.0]),
            ("Edges", PartKind::Edge, [2.0, 0.0, 4.0]),
            ("Vertices", PartKind::Vertex, [4.0, 0.0, 4.0]),
        ];
        for (filter, kind, p) in points {
            let key = h1132_pick(&mut a, filter, p);
            assert_eq!(key.1, kind);
            let sc = a.select_scene(Gesture::Whole);
            assert!(!sc.objects[0].parts.is_empty());
            assert!(sc.objects[0].parts.iter().all(|p| p.kind == kind));
            let sig = h1132_signature(&a, key);
            if kind == PartKind::Vertex {
                assert_eq!(sig["centroid"], serde_json::json!([4.0, 0.0, 4.0]));
                assert_eq!(sig["adjacency"]["edge_valence"], 3);
            }
        }
        assert!(
            pick_part(&mut a, [2.0, 2.0, 4.0]).is_empty(),
            "vertices-only excludes faces"
        );
        typed(&mut a, "SubObjectFilter All\n");
        let sc = a.select_scene(Gesture::Whole);
        for kind in [PartKind::Face, PartKind::Edge, PartKind::Vertex] {
            assert!(sc.objects[0].parts.iter().any(|p| p.kind == kind));
        }
        assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), 1);
    }

    /// NEW: SubObjectFilter limits Ctrl+Shift picks to one kind. An edge's middle with
    /// edges only picks the edge directly (no Choose menu); faces only, the face at a
    /// face's middle; vertices only picks nothing there.
    #[test]
    fn subobject_filter_limits_the_picked_kind() {
        use narwhal_host_select::PartKind;
        let mut a = app();
        let solid = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#.into(),
        ));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        a.sync();
        frame_box(&mut a);
        typed(&mut a, "SubObjectFilter Edges\n");
        let got = pick_part(&mut a, [2.0, 0.0, 4.0]);
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(
            got.iter().map(|p| p.1).collect::<Vec<_>>(),
            [PartKind::Edge]
        );
        assert!(
            pick_part(&mut a, [2.0, 2.0, 4.0]).is_empty(),
            "no face picks"
        );
        typed(&mut a, "SubObjectFilter Faces\n");
        let got = pick_part(&mut a, [2.0, 2.0, 4.0]);
        assert_eq!(
            got.iter().map(|p| p.1).collect::<Vec<_>>(),
            [PartKind::Face]
        );
        typed(&mut a, "SubObjectFilter Vertices\n");
        assert!(pick_part(&mut a, [2.0, 2.0, 4.0]).is_empty());
        typed(&mut a, "SubObjectFilter All\n");
        assert_eq!(a.part_kinds, [true; 3]);
    }

    /// A non-exact (openNURBS) polysurface has sub-objects too: each face its own slice
    /// of the drawn mesh, each edge, each corner. A face keeps its id when re-tessellated.
    #[test]
    fn subobjects_on_an_opennurbs_polysurface() {
        use narwhal_host_select::PartKind;
        let mut a = app();
        let b = geom::boxed(
            [0.0; 3],
            [4.0, 4.0, 0.0],
            4.0,
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        )
        .unwrap();
        assert!(matches!(b, Geometry::Brep { .. }));
        // Displayed directly: the native document cannot store a general brep yet.
        a.scene.doc.objects.push(crate::document::Object {
            id: [7; 16],
            color: [0, 0, 0, 255],
            geometry: b,
        });
        a.scene.rebuild();
        a.sync();
        frame_box(&mut a);
        let k = a.scene.doc.objects.len() - 1;
        let sc = crate::mouse::scene(&a.scene, false, &[]);
        let count = |kind| {
            sc.objects[k]
                .parts
                .iter()
                .filter(|p| p.kind == kind)
                .count()
        };
        assert_eq!(
            (
                count(PartKind::Face),
                count(PartKind::Edge),
                count(PartKind::Vertex)
            ),
            (6, 12, 8)
        );
        // Each face's slice lies in that face's plane only.
        let top = pick_part(&mut a, [2.0, 2.0, 4.0]);
        assert_eq!(
            top.iter().map(|p| p.1).collect::<Vec<_>>(),
            [PartKind::Face]
        );
        let part = sc.objects[k]
            .parts
            .iter()
            .find(|p| p.kind == PartKind::Face && p.index == top[0].2)
            .unwrap();
        assert!(!part.display.triangles.is_empty());
        assert!(part
            .display
            .triangles
            .iter()
            .flatten()
            .all(|q| (q[2] - 4.0).abs() < 1e-9));
        a.scene
            .camera_mut()
            .zoom_extents([1.9, 1.9, 3.9], [2.1, 2.1, 4.1]);
        a.scene.rebuild();
        a.sync();
        assert_eq!(
            pick_part(&mut a, [2.0, 2.0, 4.0]),
            top,
            "same id re-tessellated"
        );
    }

    /// Exact bounds are measured once per solid revision: a second query of the same
    /// source does no OCCT replay; an edited (moved) solid is measured afresh.
    #[test]
    fn exact_bounds_are_cached_per_revision() {
        use std::sync::atomic::Ordering::Relaxed;
        // A source no other test uses, so parallel tests cannot pre-fill it.
        let mut g = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"box","dx":3.25,"dy":1.75,"dz":2.5}"#.into(),
        ));
        let first = geom::bounds(&g).expect("bounds");
        let n = crate::exact::BOUNDS_MEASURED.load(Relaxed);
        for _ in 0..3 {
            assert_eq!(geom::bounds(&g), Some(first));
        }
        // Other tests may measure their own solids meanwhile; this one is cached, so
        // re-querying it repeatedly must not add a measurement per call.
        let after = crate::exact::BOUNDS_MEASURED.load(Relaxed);
        assert!(after - n < 3, "cached queries replayed ({})", after - n);
        geom::translate(&mut g, [1.0, 0.0, 0.0]).unwrap();
        let (lo, _) = geom::bounds(&g).unwrap();
        assert!(
            (lo[0] - (first.0[0] + 1.0)).abs() < 1e-9,
            "a new revision is measured"
        );
    }

    /// A cursor osnap of one mode near `near` (the point one pixel right of it).
    fn osnap_at(a: &App, m: narwhal_host_snaps::Mode, near: P3) -> Option<P3> {
        let modes = snap::Modes {
            osnap: true,
            suspend: false,
            first_point: true,
            grid: false,
            ortho: false,
            grid_spacing: 1.0,
            ortho_angle: 90.0,
        };
        let mut s = narwhal_host_snaps::Settings::default();
        s.only(m);
        let (x, y) = snap::project(a.scene.camera(), near).unwrap();
        snap::snap(
            a.scene.camera(),
            &a.scene.doc,
            &a.scene.exact,
            None,
            x + 1.0,
            y,
            modes,
            (None, None),
            &s,
        )
        .filter(|s| matches!(s.kind, Some(snap::SnapKind::Osnap(_))))
        .map(|s| s.point)
    }

    fn near(p: P3, q: P3) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
    }

    /// Snap targets of one object, from the snapper the host builds.
    fn snap_targets(a: &App, id: [u8; 16]) -> usize {
        snap::snapper(&a.scene.doc, &a.scene.exact)
            .targets()
            .iter()
            .filter(|t| t.object == u128::from_le_bytes(id))
            .count()
    }

    /// A cylinder's snap targets are its exact topological edges (two circles and the
    /// seam), never its display mesh, however finely that mesh is cut.
    #[test]
    fn exact_solid_snap_targets_are_its_topology_not_its_triangles() {
        let mut a = app();
        let src =
            crate::exact::Source::Recipe(r#"{"kind":"cylinder","radius":2,"height":4}"#.into());
        a.history
            .add(&mut a.scene.doc, Geometry::Solid(src.clone()))
            .unwrap();
        a.scene.rebuild();
        let id = a.scene.doc.objects[0].id;
        let tris: usize = a
            .scene
            .exact
            .get(&id)
            .unwrap()
            .faces
            .iter()
            .map(|f| f.triangles.len())
            .sum();
        let topology = crate::exact::edge_curves(&src).unwrap().len();
        assert_eq!(topology, 3, "two circles and the seam");
        assert!(
            tris > 3 * topology,
            "the display mesh has many facets ({tris})"
        );
        assert_eq!(snap_targets(&a, id), topology);
    }

    /// A box with every edge filleted snaps to its exact topology: End at the corner of
    /// the flat top (a topological vertex) and Cen of a corner-sphere arc (its centre).
    #[test]
    fn object_snaps_on_a_filleted_box() {
        let mut a = app();
        let src = crate::exact::Source::Recipe(
            r#"{"kind":"fillet","size":0.5,"a":{"kind":"box","dx":4,"dy":4,"dz":4}}"#.into(),
        );
        a.history
            .add(&mut a.scene.doc, Geometry::Solid(src.clone()))
            .unwrap();
        a.scene.rebuild();
        let id = a.scene.doc.objects[0].id;
        assert_eq!(
            snap_targets(&a, id),
            crate::exact::edge_curves(&src).unwrap().len()
        );
        let e = osnap_at(&a, narwhal_host_snaps::Mode::End, [0.5, 0.5, 4.0]).expect("End");
        assert!(near(e, [0.5, 0.5, 4.0]), "{e:?}");
        let s = std::f64::consts::FRAC_1_SQRT_2 * 0.5;
        let c = osnap_at(&a, narwhal_host_snaps::Mode::Cen, [0.5, 0.5 - s, 3.5 + s]).expect("Cen");
        assert!(near(c, [0.5, 0.5, 3.5]), "{c:?}");
    }

    /// A block instance whose members are exact solids snaps to the members' exact OCCT
    /// edges carried by the instance placement (rotated and moved here), never to the
    /// members' triangulated proxies.
    #[test]
    fn object_snaps_on_exact_block_instance_members() {
        use narwhal_host_document as hd;
        let mut a = app();
        let solid = |r: &str| Geometry::Solid(crate::exact::Source::Recipe(r.into()));
        a.history
            .add(
                &mut a.scene.doc,
                solid(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#),
            )
            .unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                solid(r#"{"kind":"cylinder","radius":1,"height":2,"xform":[1,0,0,5,0,1,0,0,0,0,1,0,0,0,0,1]}"#),
            )
            .unwrap();
        let members: Vec<hd::Id> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
        // 90 degrees about Z, then 10 along X.
        let xf = [
            0.0, -1.0, 0.0, 10.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let au = a.history.authority.as_mut().unwrap();
        let layer = au.layer().unwrap();
        let placed = au
            .step("Block", |t| {
                let (def, _) = t.create_block("B", [0.0; 3], &members)?;
                let o = t.document().new_instance(def, &xf, layer)?;
                t.add_object(o)
            })
            .unwrap();
        a.refresh_display().unwrap();
        a.scene
            .camera_mut()
            .zoom_extents([5.0, -1.0, 0.0], [12.0, 7.0, 4.0]);
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == placed.0)
            .expect("the placed instance");
        let Geometry::Instance(parts) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        assert!(
            parts.iter().all(|(g, _)| matches!(g, Geometry::Solid(_))),
            "exact members stay exact solids"
        );
        // The instance's bounds come from its members' exact shapes.
        let (lo, hi) = geom::bounds(&o.geometry).expect("instance bounds");
        assert!(
            near(lo, [7.0, 0.0, 0.0]) && near(hi, [11.0, 6.0, 4.0]),
            "{lo:?} {hi:?}"
        );
        let id = o.id;
        assert_eq!(snap_targets(&a, id), 12 + 3, "box and cylinder topology");
        // Box corner (2,3,4) -> (7,2,4); cylinder top centre (5,0,2) -> (10,5,2).
        let e = osnap_at(&a, narwhal_host_snaps::Mode::End, [7.0, 2.0, 4.0]).expect("End");
        assert!(near(e, [7.0, 2.0, 4.0]), "{e:?}");
        let c = osnap_at(&a, narwhal_host_snaps::Mode::Cen, [10.0, 5.0, 2.0]).expect("Cen");
        assert!(near(c, [10.0, 5.0, 2.0]), "{c:?}");
    }

    /// Issue #1131 acceptance 4: edit the real instance reference, not a pre-moved
    /// stand-in member. The same UUID must stop offering its old snap after refresh.
    #[test]
    fn issue_1131_instance_snaps_follow_move_undo_and_redo() {
        use narwhal_host_document as hd;
        let mut a = app();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#.into(),
                )),
            )
            .unwrap();
        let member = hd::Id(a.scene.doc.objects[0].id);
        let xf = [
            0., -1., 0., 10., 1., 0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        let au = a.history.authority.as_mut().unwrap();
        let layer = au.layer().unwrap();
        let placed = au
            .step("Block", |t| {
                let (def, _) = t.create_block("SnapMove", [0.; 3], &[member])?;
                let object = t.document().new_instance(def, &xf, layer)?;
                t.add_object(object)
            })
            .unwrap();
        a.refresh_display().unwrap();
        a.scene
            .camera_mut()
            .zoom_extents([0., -1., 0.], [15., 7., 6.]);
        let mode = narwhal_host_snaps::Mode::End;
        let before = [7., 2., 4.]; // (2,3,4) through Rz(90), then T(10,0,0).
        let after = [10., 4., 5.]; // World translation (3,2,1) AFTER the rotation.
        assert!(near(
            osnap_at(&a, mode, before).expect("placed End"),
            before
        ));
        assert_eq!(snap_targets(&a, placed.0), 12);
        let depth = a.history.authority.as_ref().unwrap().doc.undo_count();
        let translation = [
            1., 0., 0., 3., 0., 1., 0., 2., 0., 0., 1., 1., 0., 0., 0., 1.,
        ];
        a.history
            .authority
            .as_mut()
            .unwrap()
            .step("Move", |t| {
                let moved = t.document().transformed_object(placed, &translation)?;
                t.replace_object(moved)
            })
            .unwrap();
        a.refresh_display().unwrap();
        assert!(near(osnap_at(&a, mode, after).expect("moved End"), after));
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            depth + 1,
            "one authoritative Move record"
        );
        assert!(
            osnap_at(&a, mode, before).is_none(),
            "stale old placement snap"
        );
        assert_eq!(snap_targets(&a, placed.0), 12, "no old member accumulation");
        typed(&mut a, "Undo\n");
        assert!(near(osnap_at(&a, mode, before).expect("Undo End"), before));
        assert!(osnap_at(&a, mode, after).is_none());
        assert_eq!(snap_targets(&a, placed.0), 12);
        typed(&mut a, "Redo\n");
        assert!(near(osnap_at(&a, mode, after).expect("Redo End"), after));
        assert!(osnap_at(&a, mode, before).is_none());
        assert_eq!(snap_targets(&a, placed.0), 12);
    }

    /// ExtrudeCrv of a circle with Solid=Yes: an exact extrusion recipe of the circle's
    /// NURBS form, 3 faces (cylinder + 2 planar caps), never facets.
    #[test]
    fn extrudecrv_is_an_exact_extrusion() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=Yes\n5\n");
        let (v, faces) = solid(&a);
        assert_eq!(v["kind"], "extrusion");
        // MEASURED `bridge.curve_recipe`: a circle travels as a circle, so OCCT builds an
        // analytic cylinder (a B-spline circle gave a SURFACEOFEXTRUSION).
        assert_eq!(v["profile"]["ctype"], "circle");
        assert!((v["profile"]["radius"].as_f64().unwrap() - 2.0).abs() < 1e-12);
        assert_eq!(v["dir"], serde_json::json!([0.0, 0.0, 5.0]));
        assert_eq!(faces, 3);
        assert_eq!(face_types(&a), vec![0, 0, 1], "{{PLANE:2, CYLINDER:1}}");
    }

    /// Exact closed-shell volume of the last object (0 for an open shell): geometry_core
    /// `volume_properties_v1` with `only_closed`, so an uncapped result measures 0.
    #[cfg(feature = "exact")]
    fn closed_volume(a: &App) -> f64 {
        extern "C" {
            fn narwhal_geometry_core_volume_properties_v1(
                input: *const u8,
                input_length: usize,
                eps: f64,
                only_closed: u32,
                output: *mut f64,
            ) -> i32;
        }
        let Geometry::Solid(s) = &a.scene.doc.objects.last().unwrap().geometry else {
            panic!("not a solid")
        };
        let bytes = crate::exact::brep_bytes(s).unwrap();
        let mut out = [0.0; 5];
        let rc = unsafe {
            narwhal_geometry_core_volume_properties_v1(
                bytes.as_ptr(),
                bytes.len(),
                1e-9,
                1,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        out[0].abs()
    }

    /// Bug report (gate 36): a circle drawn on the Front plane, extruded in Perspective with
    /// Solid=Yes, extruded along world Z -- within its own plane -- into a flat, open shape.
    /// The default direction is the curve-plane normal (+-Y here), and the cylinder is
    /// capped: 3 faces, closed, volume exactly pi r^2 h.
    #[cfg(feature = "exact")]
    #[test]
    fn extrudecrv_front_plane_circle_extrudes_along_its_normal() {
        let mut a = super::tests::four_views();
        a.scene.active = 2; // Front
        a.sync_cplane();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.active = 1; // Perspective: CPlane is world Top
        a.sync_cplane();
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=Yes\n5\n");
        let (v, faces) = solid(&a);
        let d = &v["dir"];
        assert!(
            d[0].as_f64().unwrap().abs() < 1e-9
                && (d[1].as_f64().unwrap().abs() - 5.0).abs() < 1e-9
                && d[2].as_f64().unwrap().abs() < 1e-9,
            "{d}"
        );
        assert_eq!(v["solid"], true);
        assert_eq!(faces, 3);
        let vol = closed_volume(&a);
        let exact = std::f64::consts::PI * 4.0 * 5.0;
        assert!((vol - exact).abs() < 1e-9 * exact, "{vol} vs {exact}");
    }

    /// A Right-plane rectangle extrudes along X into a box; a Top one still along Z;
    /// Solid=No leaves the open (zero closed volume) surface.
    #[cfg(feature = "exact")]
    #[test]
    fn extrudecrv_right_rectangle_is_a_box_along_x_and_top_stays_z() {
        let mut a = super::tests::four_views();
        a.scene.active = 3; // Right
        a.sync_cplane();
        typed(&mut a, "Rectangle\n0,0,0\n3,2,0\n");
        a.scene.active = 1;
        a.sync_cplane();
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=Yes\n4\n");
        let (v, faces) = solid(&a);
        let d = &v["dir"];
        assert!(
            (d[0].as_f64().unwrap().abs() - 4.0).abs() < 1e-9
                && d[1].as_f64().unwrap().abs() < 1e-9
                && d[2].as_f64().unwrap().abs() < 1e-9,
            "{d}"
        );
        // 4 planar sides + 2 caps: the kinked rectangle is split at its creases.
        assert_eq!(v["profile"]["ctype"], "polyline");
        assert_eq!(faces, 6);
        assert!(
            (closed_volume(&a) - 24.0).abs() < 1e-9,
            "{}",
            closed_volume(&a)
        );

        let mut a = super::tests::four_views();
        a.scene.active = 0; // Top
        a.sync_cplane();
        typed(&mut a, "Rectangle\n0,0,0\n3,2,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n4\n");
        let (v, faces) = solid(&a);
        assert_eq!(v["dir"], serde_json::json!([0.0, 0.0, 4.0]));
        assert_eq!(v["solid"], false);
        assert_eq!(faces, 4, "Solid=No: the four planar walls, no caps");
        assert_eq!(closed_volume(&a), 0.0);
    }

    /// A non-planar closed curve has no plane: it extrudes along the active CPlane Z.
    #[cfg(feature = "exact")]
    #[test]
    fn extrudecrv_non_planar_curve_uses_the_cplane_normal() {
        let mut a = super::tests::four_views();
        a.scene.active = 0;
        a.sync_cplane();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,2\n0,3,5\nClose\n");
        a.scene.active = 2; // Front: CPlane Z is not world Z
        a.sync_cplane();
        let z = a.runner.cplane.z;
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n3\n");
        let o = a.scene.doc.objects.last().unwrap();
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?}", a.hud.cmd.transcript())
        };
        let v: serde_json::Value = serde_json::from_str(j).unwrap();
        let d: Vec<f64> = (0..3).map(|i| v["dir"][i].as_f64().unwrap()).collect();
        assert!(
            (0..3).all(|i| (d[i] - 3.0 * z[i]).abs() < 1e-9),
            "{d:?} vs {z:?}"
        );
    }

    /// Revolve a line about a vertical axis through (1, 0, 0) a full turn: one exact surface of revolution.
    #[test]
    fn revolve_is_an_exact_revolution() {
        let mut a = app();
        typed(&mut a, "Line\n3,0,0\n3,0,4\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Revolve\n1,0,0\n1,0,2\n\n\n");
        let (v, faces) = solid(&a);
        assert_eq!(v["kind"], "revolve");
        assert_eq!(v["origin"], serde_json::json!([1.0, 0.0, 0.0]));
        assert_eq!(v["axis"], serde_json::json!([0.0, 0.0, 2.0]));
        assert_eq!(v["angle"], 360.0);
        assert_eq!(faces, 1);
        // A line parallel to the axis revolves to an analytic CYLINDER face.
        assert_eq!(v["profile"]["ctype"], "polyline");
        assert_eq!(face_types(&a), vec![1]);
    }

    /// A start angle turns the profile about the axis before it revolves: from 90 to
    /// 180 degrees about +Z, the line at x = 3 starts at y = 3 (exact, one face).
    #[test]
    fn revolve_honours_the_start_angle() {
        let mut a = app();
        typed(&mut a, "Line\n3,0,0\n3,0,4\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Revolve\n0,0,0\n0,0,1\n90\n90\n");
        let (v, faces) = solid(&a);
        assert_eq!(
            (v["kind"].as_str(), v["angle"].as_f64()),
            (Some("revolve"), Some(90.0))
        );
        assert_eq!(faces, 1);
        let text = v["profile"].to_string();
        let pts = &v["profile"]["points"];
        let p0: Vec<f64> = (0..3)
            .map(|i| pts[0][i].as_f64().unwrap_or(f64::NAN))
            .collect();
        assert!(
            p0[0].abs() < 1e-12 && (p0[1] - 3.0).abs() < 1e-12 && p0[2].abs() < 1e-12,
            "{text}"
        );
    }

    /// MEASURED (pairs gumball_drag at scale 1.0, cylinder_mouse at 2560 x 1348): today's
    /// Gumball is `DEFAULT_SIZE_PX` interface-scaled pixels, so it grows with the scale.
    #[test]
    fn the_gumball_size_follows_the_interface_scale() {
        let mut a = super::tests::four_views();
        a.scene.active = 0;
        typed(&mut a, "Cylinder\n0,0,0\n1\n2\n");
        a.scene.selected = vec![0];
        a.sync();
        a.hud.chrome_state.scale = 1.0;
        let one = a.gumball_widget(0).unwrap().size;
        a.hud.chrome_state.scale = 1.3;
        let big = a.gumball_widget(0).unwrap().size;
        assert!((big / one - 1.3).abs() < 1e-9, "{one} {big}");
    }

    /// The Gumball moves an exact solid exactly: a typed 3 on the X arrow composes a
    /// translation into its recipe (still 3 OCCT faces), as one Undo step.
    #[test]
    fn the_gumball_moves_an_exact_solid() {
        let mut a = super::tests::four_views();
        a.scene.active = 0;
        typed(&mut a, "Cylinder\n0,0,0\n1\n2\n");
        a.scene.selected = vec![0];
        a.sync();
        let cam = a.scene.views[0].camera;
        let w = crate::gumball::widget(&cam, a.selection_centre().unwrap()).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
            .unwrap();
        let (x, y) = snap::project(&cam, h.hot[0][h.hot[0].len() / 2]).unwrap();
        a.click(x, y);
        typed(&mut a, "3\n");
        let (v, faces) = solid(&a);
        let m: Vec<f64> = v["xform"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_f64().unwrap())
            .collect();
        assert_eq!((m[3], m[7], m[11]), (3.0, 0.0, 0.0), "{v}");
        assert_eq!(faces, 3);
        typed(&mut a, "Undo\n");
        let (v, _) = solid(&a);
        assert_eq!(v["xform"][3], 0.0);
    }

    /// Explode splits an exact polysurface into one exact `face` recipe per face
    /// (a cylinder: 3), as one Undo step.
    #[test]
    fn explode_splits_an_exact_polysurface_into_face_recipes() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n1\n2\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Explode\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        for o in &a.scene.doc.objects {
            let Geometry::Solid(s @ crate::exact::Source::Recipe(j)) = &o.geometry else {
                panic!()
            };
            let v: serde_json::Value = serde_json::from_str(j).unwrap();
            assert_eq!(
                (v["kind"].as_str(), v["a"]["kind"].as_str()),
                (Some("face"), Some("cylinder"))
            );
            assert_eq!(
                crate::exact::tessellate("f", s, 0.1).unwrap().faces.len(),
                1
            );
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Explode splits an exact OCCT MASTER (no recipe) into its exact faces: a box master,
    /// 6 exact planar faces totalling the box's area, as one Undo step.
    #[test]
    fn explode_splits_a_master_solid_into_exact_faces() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"box","dx":1,"dy":2,"dz":3}"#).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Explode\n");
        assert_eq!(a.scene.doc.objects.len(), 6, "{:?}", a.hud.cmd.transcript());
        for o in &a.scene.doc.objects {
            let Geometry::Solid(s @ crate::exact::Source::Master(_)) = &o.geometry else {
                panic!("{:?}", o.geometry)
            };
            let d = crate::exact::tessellate("f", s, 0.1).unwrap();
            assert_eq!(d.faces.len(), 1);
            assert_eq!(d.faces[0].surface_type, 0, "a planar face");
        }
        a.scene.selected = (0..6).collect();
        a.sync();
        typed(&mut a, "Area\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Cumulative Area = 22 "), "{t}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Loft through two circles: an exact loft recipe of their NURBS forms, one face.
    #[test]
    fn loft_is_an_exact_loft() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        typed(&mut a, "Circle\n0,0,4\n1\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Loft\n\n\n");
        let (v, faces) = solid(&a);
        assert_eq!(v["kind"], "loft", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["curves"].as_array().unwrap().len(), 2);
        assert_eq!(v["style"], "Normal");
        assert_eq!(faces, 1);
    }

    /// Runs `cmd` on the top circle of a cylinder, picked in the Front view; returns the
    /// recipe and face count, after checking the picked edge id reached the recipe.
    fn bevel_top_edge(cmd: &str) -> (serde_json::Value, usize) {
        let mut a = super::tests::four_views();
        a.scene.active = 0; // made in Top (axis +Z), picked in Front
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        a.scene.rebuild();
        let cam = a.scene.views[2].camera;
        let (x, y) = snap::project(&cam, [0.5, 0.0, 5.0]).unwrap();
        typed(&mut a, cmd);
        let (name, edge) = a.edge_at(x, y).expect("an edge under the cursor");
        assert_eq!(name, a.scene.doc.objects[0].id_string());
        a.click(x, y);
        typed(&mut a, "\n\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let (v, faces) = solid(&a);
        assert_eq!(v["a"]["kind"], "cylinder", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["edges"], serde_json::json!([edge]));
        // The TOP rim was bevelled, not some other edge: no edge left at z = 5 reaches r = 2.
        a.scene.rebuild();
        let d = a
            .scene
            .exact
            .get(&a.scene.doc.objects[0].id)
            .expect("exact display");
        let top_r = d
            .edges
            .iter()
            .flatten()
            .filter(|p| (p[2] - 5.0).abs() < 1e-6)
            .map(|p| p[0].hypot(p[1]))
            .fold(0.0_f64, f64::max);
        assert!(top_r > 0.5 && top_r < 2.0 - 1e-3, "top rim radius {top_r}");
        (v, faces)
    }

    /// FilletEdge on the top rim: cylinder + torus blend + two planes = 4 exact faces.
    #[test]
    fn filletedge_picks_an_exact_edge() {
        let (v, faces) = bevel_top_edge("FilletEdge\n");
        assert_eq!(v["kind"], "fillet");
        assert_eq!(faces, 4);
    }

    /// ChamferEdge on the top rim: cylinder + cone + two planes = 4 exact faces.
    #[test]
    fn chamferedge_picks_an_exact_edge() {
        let (v, faces) = bevel_top_edge("ChamferEdge\n");
        assert_eq!(v["kind"], "chamfer");
        assert_eq!(faces, 4);
    }

    /// FilletEdge picked edges stay highlighted while picking continues (#1593 UI
    /// follow-up: hover alone was not visible enough to see what was selected).
    #[test]
    fn filletedge_picked_edges_stay_highlighted() {
        let mut a = super::tests::four_views();
        a.scene.active = 0;
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        a.scene.rebuild();
        let cam = a.scene.views[2].camera;
        let (x, y) = snap::project(&cam, [0.5, 0.0, 5.0]).unwrap();
        typed(&mut a, "FilletEdge\n");
        assert!(a.edge_at(x, y).is_some(), "an edge under the cursor");
        a.click(x, y);
        a.sync();
        assert_eq!(
            a.runner.bevel_picked_edges().len(),
            1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(
            !a.hud.marks.parts.is_empty(),
            "picked bevel edge stays highlighted: {:?}",
            a.hud.cmd.transcript()
        );
    }

    /// A fillet whose radius runs 0.5 -> 1.5 along one box edge: the recipe carries the
    /// edge's target signature and end points (or geometry_core refuses it), and replays
    /// to 7 exact faces. Different chamfer distances per edge are refused by name.
    #[test]
    fn filletedge_variable_radius_carries_targets() {
        use narwhal_command_core::engine::{
            BEVEL_OP_SET_BOTH, BEVEL_OP_SET_END, BEVEL_OP_SET_START,
        };
        // `ops`: (edge pick 0 or 1, op, value); edge 1 is the top edge on x = 0.
        let run = |cmd: &str, ops: &[(usize, i32, f64)]| {
            let mut a = super::tests::four_views();
            let boxr = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;
            let solid = Geometry::Solid(crate::exact::Source::Recipe(boxr.into()));
            a.history.add(&mut a.scene.doc, solid).unwrap();
            a.scene.rebuild();
            let cam = a.scene.views[3].camera;
            typed(&mut a, cmd);
            let mut picked = Vec::new();
            let wanted = if ops.iter().any(|o| o.0 == 1) { 2 } else { 1 };
            for p in [[5.0, 0.0, 10.0], [0.0, 5.0, 10.0]].iter().take(wanted) {
                let (x, y) = snap::project(&cam, *p).unwrap();
                let (_, edge) = a.edge_at(x, y).expect("an edge under the cursor");
                a.click(x, y);
                picked.push(edge);
            }
            typed(&mut a, "\n");
            for &(k, op, v) in ops {
                let step = a
                    .runner
                    .feed(Input::Point([picked[k] as f64, op as f64, v]));
                a.log(step);
            }
            typed(&mut a, "\n");
            a
        };
        let a = run(
            "FilletEdge\n",
            &[(0, BEVEL_OP_SET_START, 0.5), (0, BEVEL_OP_SET_END, 1.5)],
        );
        let (v, faces) = solid(&a);
        assert_eq!(v["kind"], "fillet", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["edge_radii"], serde_json::json!([[0.5, 1.5]]));
        assert_eq!(v["edge_targets"].as_array().map(Vec::len), Some(1));
        assert_eq!(v["edge_endpoints"].as_array().map(Vec::len), Some(1));
        assert_eq!(faces, 7);
        // The law runs the right way: 0.5 at the first end point, 1.5 at the second (a
        // corner of radius r leaves its vertex r (sqrt 2 - 1) from the rounded face).
        extern "C" {
            fn narwhal_geometry_core_distances_v1(
                data: *const u8,
                length: usize,
                points: *const f64,
                count: usize,
                out: *mut f64,
            ) -> i64;
        }
        let bytes = crate::exact::replay(&v.to_string()).unwrap();
        let ends: Vec<f64> = v["edge_endpoints"][0]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|p| p.as_array().unwrap().iter().map(|c| c.as_f64().unwrap()))
            .collect();
        let mut d = [0.0f64; 2];
        let status = unsafe {
            narwhal_geometry_core_distances_v1(
                bytes.as_ptr(),
                bytes.len(),
                ends.as_ptr(),
                2,
                d.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        let k = std::f64::consts::SQRT_2 - 1.0;
        assert!(
            (d[0] - 0.5 * k).abs() < 1e-3 && (d[1] - 1.5 * k).abs() < 1e-3,
            "{d:?}"
        );
        let a = run("ChamferEdge\n", &[(0, BEVEL_OP_SET_BOTH, 0.5)]);
        let (v, _) = solid(&a);
        assert_eq!(v["kind"], "chamfer", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["size"], 0.5);
        assert!(v.get("edge_radii").is_none());
        let a = run(
            "ChamferEdge\n",
            &[(0, BEVEL_OP_SET_BOTH, 0.5), (1, BEVEL_OP_SET_BOTH, 1.0)],
        );
        // A different distance per edge: one exact chamfer recipe with per-edge distances.
        let (v, _) = solid(&a);
        assert_eq!(v["kind"], "chamfer", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["edge_radii"], serde_json::json!([[0.5, 0.5], [1.0, 1.0]]));
    }

    /// Pipe along a line, radius 1, flat caps: 3 exact faces.
    #[test]
    fn pipe_is_an_exact_pipe() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n0,0,6\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Pipe\n1\n1\n\n");
        let (v, faces) = solid(&a);
        assert_eq!(v["kind"], "pipe");
        assert_eq!(v["radius"], 1.0);
        assert_eq!(faces, 3);
    }

    /// Reference help (Pipe): "If the curve is closed, pick the radius for the pipe" -- a
    /// circle rail asks one radius, then the station prompt; no end radius, no seam step.
    #[test]
    fn pipe_on_a_closed_rail_asks_one_radius() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n10\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Pipe\n");
        assert!(a.prompt().starts_with("Radius <1.000>"), "{}", a.prompt());
        typed(&mut a, "1\n");
        assert!(
            a.prompt().starts_with("Point for next radius"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "\n");
        let (v, _) = solid(&a);
        assert_eq!(v["radius"], 1.0, "{v}");
        // An open rail still asks for the end radius.
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n0,0,6\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Pipe\n1\n");
        assert!(a.prompt().starts_with("End radius"), "{}", a.prompt());
    }

    /// Pipe of radius 1 along an arc rail: the rail travels as an arc, so the pipe is an
    /// analytic TORUS face (MEASURED `bridge.curve_recipe`'s arc branch).
    #[test]
    fn pipe_along_an_arc_is_a_torus() {
        let mut a = app();
        typed(&mut a, "Arc\n0,0,0\n10,0,0\n5,5,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Pipe\n1\n1\n\n");
        let (v, _) = solid(&a);
        assert_eq!(v["rail"]["ctype"], "arc", "{:?}", a.hud.cmd.transcript());
        assert!(face_types(&a).contains(&4), "{:?}", face_types(&a));
    }

    /// The last object's OCCT face types (`GeomAbs_SurfaceType`: PLANE 0, CYLINDER 1,
    /// CONE 2, SPHERE 3, TORUS 4, ...), sorted.
    fn face_types(a: &App) -> Vec<u32> {
        let o = a.scene.doc.objects.last().expect("an object");
        let Geometry::Solid(s) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        let mut t: Vec<u32> = crate::exact::tessellate("t", s, 0.1)
            .unwrap()
            .faces
            .iter()
            .map(|f| f.surface_type)
            .collect();
        t.sort_unstable();
        t
    }
}

#[cfg(test)]
mod control_points {
    use super::tests::{four_views, typed, H, W};
    use super::*;

    /// A trimmed single surface (a 9 x 9 plane face with a hole, master only): PointsOn
    /// shows its surface's 2 x 2 points; moving one goes through host_document's exact
    /// face-point edit as ONE Undo step: the face becomes one exact NURBS face (hole
    /// kept), the moved point is where it was sent and the others stay.
    #[cfg(feature = "exact")]
    #[test]
    fn trimmed_surface_points_move_exactly() {
        check_trimmed_surface_points(false);
    }

    #[cfg(feature = "exact")]
    #[test]
    fn h1141_trimmed_point_edit_replaces_stale_recipe() {
        check_trimmed_surface_points(true);
    }

    #[cfg(feature = "exact")]
    fn check_trimmed_surface_points(recipe_source: bool) {
        const HOLED: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[9,0,0],[9,9,0],[0,9,0],[0,0,0]]}],[{"ctype":"circle","center":[4,4,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":2}]]}"#;
        let mut a = four_views();
        let bytes = crate::exact::replay(HOLED).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(if recipe_source {
                    crate::exact::Source::Recipe(HOLED.into())
                } else {
                    crate::exact::Source::Master(bytes)
                }),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        assert!(a.points_on.contains(&id), "{:?}", a.hud.cmd.transcript());
        let before = a.control_points(&id);
        assert_eq!(before.len(), 4, "a plane is its 2 x 2 NURBS");
        let faces = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            let o = d.object(narwhal_host_document::Id(id)).unwrap();
            o.master.as_ref().unwrap().summary["face_types"].clone()
        };
        assert_eq!(faces(&a), serde_json::json!({"PLANE": 1}));
        let stored = |a: &App| {
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(narwhal_host_document::Id(id))
                .unwrap()
                .clone()
        };
        let original = stored(&a);
        if recipe_source {
            assert_eq!(original.geometry.recipe(), Some(HOLED));
        }
        let history = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.sel_points = vec![(id, 1)];

        let m = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 3.0, 0.0, 0.0, 0.0, 1.0,
        ];
        assert_eq!(a.move_points(&m).unwrap(), 1);
        assert_eq!(faces(&a), serde_json::json!({"BSPLINE": 1}));
        let edited = stored(&a);
        assert_eq!(edited.id, original.id);
        assert_eq!(edited.attributes, original.attributes);
        assert_ne!(
            edited.master.as_ref().unwrap().bintools,
            original.master.as_ref().unwrap().bintools
        );
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            history + 1
        );
        assert!(
            edited
                .geometry
                .user_string(narwhal_host_document::RECIPE_KEY)
                .is_none(),
            "old construction recipe must not rebuild the unedited face"
        );
        let narwhal_host_document::display::DisplayGeometry::Brep { faces: exact, .. } = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .display(narwhal_host_document::Id(id))
            .unwrap()
        else {
            panic!("exact trimmed B-rep required")
        };
        assert_eq!(exact.len(), 1);
        assert_eq!(
            exact[0].loops.len(),
            2,
            "outer boundary and exact hole retained"
        );
        assert_eq!(exact[0].surface.order, [2, 2]);
        assert_eq!(exact[0].surface.count, [2, 2]);
        let after = a.control_points(&id);

        for k in 0..4 {
            let want = if k == 1 {
                [before[k][0], before[k][1], before[k][2] + 3.0]
            } else {
                before[k]
            };
            for c in 0..3 {
                assert!(
                    (after[k][c] - want[c]).abs() < 1e-9,
                    "{k}: {after:?} vs {before:?}"
                );
            }
        }
        typed(&mut a, "Undo\n");
        assert_eq!(faces(&a), serde_json::json!({"PLANE": 1}), "ONE Undo");
        assert_eq!(
            stored(&a).master.as_ref().unwrap().bintools,
            original.master.as_ref().unwrap().bintools
        );
        typed(&mut a, "Redo\n");
        assert_eq!(
            stored(&a).master.as_ref().unwrap().bintools,
            edited.master.as_ref().unwrap().bintools
        );
        typed(&mut a, "Undo\n");
        // Mixed with another object's points: refused by name, nothing moves.
        a.sel_points = vec![(id, 0), ([9; 16], 0)];
        assert!(a.move_points(&m).unwrap_err().contains("on their own"));
        assert_eq!(faces(&a), serde_json::json!({"PLANE": 1}));
    }

    fn top_line() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear(); // today's PointsOn keeps the selection; these tests work on the points alone
        a
    }

    fn at(a: &App, p: P3) -> (f64, f64) {
        snap::project(&a.scene.views[0].camera, p).unwrap()
    }

    fn cvs(a: &App) -> Vec<[f64; 4]> {
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        c.cvs
            .chunks_exact(4)
            .map(|h| [h[0], h[1], h[2], h[3]])
            .collect()
    }

    /// PointsOn with nothing selected asks for the objects; a typed name and Enter turn
    /// that curve's points on (it used to do nothing, silently).
    #[test]
    fn points_on_with_nothing_selected_asks_for_objects() {
        let mut a = four_views();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected.clear();
        let id = a.scene.doc.objects[0].id;
        typed(&mut a, "PointsOn\n");
        assert_eq!(a.prompt(), "Select objects for points on:");
        assert!(a.points_on.is_empty());
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("{name}\n\n"));
        assert_eq!(a.points_on, vec![id]);
    }

    /// PointsOn shows the curve's control points; a click picks one; Move moves just
    /// that point exactly, as one Undo step; a window picks the points inside it.
    #[test]
    fn points_on_pick_window_and_move() {
        let mut a = top_line();
        let id = a.scene.doc.objects[0].id;
        assert_eq!(a.points_on, vec![id]);
        a.sync();
        assert!(a.hud.marks.points.len() >= 2, "the points are drawn");
        let (x, y) = at(&a, [4.0, 0.0, 0.0]);
        a.click(x, y);
        assert_eq!(a.sel_points, vec![(id, 1)]);
        typed(&mut a, "Move\n0,0,0\n0,3,0\n");
        assert_eq!(cvs(&a), vec![[0.0, 0.0, 0.0, 1.0], [4.0, 3.0, 0.0, 1.0]]);
        typed(&mut a, "Undo\n");
        assert_eq!(cvs(&a), vec![[0.0, 0.0, 0.0, 1.0], [4.0, 0.0, 0.0, 1.0]]);
        // A window around (0, 0, 0) only: point 0.
        let (p, q) = (at(&a, [-1.0, -1.0, 0.0]), at(&a, [1.0, 1.0, 0.0]));
        a.press_with(p.0, p.1, false, false);
        a.release(q.0, q.1);
        assert_eq!(a.sel_points, vec![(id, 0)]);
        typed(&mut a, "PointsOff\n");
        assert!(a.points_on.is_empty() && a.sel_points.is_empty());
    }

    /// MEASURED ui.py `_flat_polygon_spans` / `_polygon_draw_runs`: a joined curve hides
    /// its control polygon only along its degree-1 segments. Fillet (Join=Yes) of a corner
    /// makes one polycurve line + arc + line; the arc's polygon (through the corner) is
    /// drawn, the polygon over the two straight segments is not.
    #[test]
    fn a_joined_line_and_arc_hides_the_polygon_only_along_the_line() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n30,-15,0\n-30,-15,0\n");
        typed(&mut a, "Line\n-30,-15,0\n-30,15,0\n");
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(
            &mut a,
            &format!("Fillet\nRadius=6\nJoin=Yes\n{}\n{}\n", names[0], names[1]),
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_ref().unwrap();
        assert_eq!(auth.doc.object(id).unwrap().geometry.class, "ON_PolyCurve");
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear(); // today's PointsOn keeps the selection; these tests work on the points alone
        a.sync();
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let t = crate::render::Offscreen::new(&gpu, W, H);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, W, H).unwrap();
        let px = t.read(&gpu);
        let lit = |p: P3, q: P3| {
            let (x0, y0) = at(&a, p);
            let (x1, y1) = at(&a, q);
            let n = ((x1 - x0).abs().max((y1 - y0).abs())) as i32;
            (0..=n)
                .filter(|k| {
                    let f = *k as f64 / n as f64;
                    let (x, y) = (x0 + f * (x1 - x0), y0 + f * (y1 - y0));
                    // The polygon is 1 px wide: look one pixel either side.
                    (-1i32..=1).any(|d| {
                        let (x, y) = if (x1 - x0).abs() > (y1 - y0).abs() {
                            (x.round(), y.round() + d as f64)
                        } else {
                            (x.round() + d as f64, y.round())
                        };
                        px[((y as u32) * W + x as u32) as usize * 4 + 3] > 0
                    })
                })
                .count()
        };
        // All inside the top view. Clear of the 7 px point squares at (30,-15), (3,-15),
        // (-24,-15), (-30,-15), (-30,-9), (-30,3), (-30,15) (OURS, known: the grips are
        // the NURBS form's, so a line segment raised to the arc's degree shows a middle
        // point the Blender host does not).
        let view = a.scene.views[0].camera;
        for p in [[30.0, -15.0, 0.0], [-30.0, 15.0, 0.0]] {
            let (x, y) = at(&a, p);
            assert!(view.contains(x, y), "{p:?} in the top view");
        }
        for (p, q) in [(-21.0, 1.0), (5.0, 27.0)] {
            assert_eq!(
                lit([p, -15.0, 0.0], [q, -15.0, 0.0]),
                0,
                "no polygon over the line"
            );
        }
        // (y = 9..12 lies under the Top title chip, which covers geometry as today's does.)
        for (p, q) in [(-6.0, 0.0), (6.0, 9.0)] {
            assert_eq!(
                lit([-30.0, p, 0.0], [-30.0, q, 0.0]),
                0,
                "nor the other line"
            );
        }
        assert!(
            lit([-28.5, -15.0, 0.0], [-25.5, -15.0, 0.0]) > 0,
            "the arc's polygon"
        );
        assert!(
            lit([-30.0, -13.5, 0.0], [-30.0, -10.5, 0.0]) > 0,
            "both arc spans"
        );
    }

    /// Pixels of PointsOn as the Blender host draws them (MEASURED pointdisplay.py /
    /// ui.py): a control point is a 7 px square with a white centre and a
    /// CONTROL_POINT outline; the control polygon is dashed 4 on / 4 off; a degree-1
    /// curve's polygon lies on the curve and is not drawn.
    #[test]
    fn control_points_and_polygon_draw_like_the_blender_host() {
        let mut a = four_views();
        a.scene.active = 0;
        let curve = Geometry::Curve(crate::document::NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 8.0, 0.0, 0.0, 1.0, 8.0, 8.0, 0.0, 1.0],
            rational: false,
        });
        a.history.add(&mut a.scene.doc, curve).unwrap();
        a.scene.rebuild();
        typed(&mut a, "Line\n0,-6,0\n8,-6,0\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear(); // today's PointsOn keeps the selection; these tests work on the points alone
                                  // Frame what is drawn (the curve and the line), so the 8 mm polygon spans enough
                                  // pixels for several 4 px dashes at the viewport's field of view.
        a.scene.views[0]
            .camera
            .zoom_extents([0.0, -6.0, 0.0], [8.0, 8.0, 0.0]);
        a.sync();
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let t = crate::render::Offscreen::new(&gpu, W, H);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, W, H).unwrap();
        let px = t.read(&gpu);
        let get = |x: f64, y: f64| {
            let k = ((y.round() as u32) * W + x.round() as u32) as usize * 4;
            [px[k], px[k + 1], px[k + 2], px[k + 3]]
        };
        let near = |p: [u8; 4], c: [f64; 4]| {
            (0..3).all(|i| (p[i] as f64 - c[i] * 255.0).abs() < 40.0) && p[3] > 0
        };
        let cp = crate::ui::token("CONTROL_POINT");
        // The middle control point: white centre, CONTROL_POINT ring within 3.5 px.
        let (x, y) = at(&a, [8.0, 0.0, 0.0]);
        let c = get(x, y);
        assert!(c[0] > 240 && c[1] > 240 && c[2] > 240, "white centre {c:?}");
        let mut ring = 0;
        for dy in -6i32..=6 {
            for dx in -6i32..=6 {
                if near(get(x + dx as f64, y + dy as f64), cp) {
                    ring += 1;
                    assert!(
                        dx.abs() <= 4 && dy.abs() <= 4,
                        "outline beyond 7 px at {dx},{dy}"
                    );
                }
            }
        }
        assert!(ring >= 12, "a CONTROL_POINT outline: {ring}");
        // The polygon from (0,0,0) to (8,0,0): dashed, period about 8 px.
        let (x0, y0) = at(&a, [0.0, 0.0, 0.0]);
        let mut runs = vec![];
        let (mut on, mut len) = (None, 0);
        for k in (x0 as i32 + 8)..(x as i32 - 8) {
            // A polygon on a half-pixel row rasterises on one of its two neighbours.
            let lit = get(k as f64, y0.floor())[3] > 0 || get(k as f64, y0.ceil())[3] > 0;
            if Some(lit) == on {
                len += 1;
            } else {
                if on.is_some() {
                    runs.push(len);
                }
                on = Some(lit);
                len = 1;
            }
        }
        // The scan starts at an arbitrary dash phase, so its first run is a cut-off piece
        // (the last one is never pushed); every whole run in between is measured.
        assert!(runs.len() >= 5, "dashes and gaps: {runs:?}");
        assert!(
            runs[1..].iter().all(|r| (2..=6).contains(r)),
            "4 px dashes and gaps: {runs:?}"
        );
        // The degree-1 line: its points are drawn, its polygon is not.
        let (lx0, ly) = at(&a, [0.0, -6.0, 0.0]);
        let (lx1, _) = at(&a, [8.0, -6.0, 0.0]);
        assert!(near(get(lx1, ly), [1.0; 4]), "its end point's white centre");
        let lit = ((lx0 as i32 + 8)..(lx1 as i32 - 8))
            .filter(|k| get(*k as f64, ly)[3] > 0)
            .count();
        assert_eq!(lit, 0, "no polygon over a straight line");
        // A point object: RoundControlPoint (white centre, POINT outline).
        typed(&mut a, "PointsOff\nPoint\n-5,5,0\n");
        a.scene.selected.clear();
        a.sync();
        let pt = crate::ui::token("POINT");
        assert!(a
            .hud
            .marks
            .points
            .iter()
            .any(|(_, c, st)| *c == pt && *st == pd::Style::RoundControlPoint as u32));
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, W, H).unwrap();
        let px = t.read(&gpu);
        let (x, y) = at(&a, [-5.0, 5.0, 0.0]);
        let k = ((y.round() as u32) * W + x.round() as u32) as usize * 4;
        assert!(
            px[k] > 240 && px[k + 1] > 240,
            "white centre {:?}",
            &px[k..k + 4]
        );
    }

    /// MEASURED narwhal3d/ui.py `_hover_target` / `draw_hover_pick`: while a command
    /// waits for objects, the object under the cursor is outlined in HOVER_PICK_COLOR
    /// (1, 0.55, 0.15); with no command, or off the object, nothing is.
    #[test]
    fn a_selection_step_outlines_the_object_under_the_cursor() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n8,0,0\n");
        a.scene.selected.clear();
        let (x, y) = at(&a, [4.0, 0.0, 0.0]);
        a.cursor(x, y);
        assert!(a.hud.marks.hover.is_empty(), "idle: no hover outline");
        typed(&mut a, "Delete\n");
        assert!(a.prompt().starts_with("Select objects"));
        a.cursor(x, y + 40.0);
        assert!(a.hud.marks.hover.is_empty(), "off the line");
        a.cursor(x, y);
        assert!(!a.hud.marks.hover.is_empty(), "the line under the cursor");
        let hp = crate::ui::HOVER_PICK_COLOR;
        assert_eq!(hp, [1.0, 0.55, 0.15, 1.0]);
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let t = crate::render::Offscreen::new(&gpu, W, H);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, W, H).unwrap();
        let px = t.read(&gpu);
        let (qx, qy) = at(&a, [6.0, 0.0, 0.0]);
        let orange = (-1i32..=1).any(|dy| {
            let k = (((qy as i32 + dy) as u32) * W + qx as u32) as usize * 4;
            (0..3).all(|i| (px[k + i] as f64 - hp[i] * 255.0).abs() < 12.0)
        });
        assert!(orange, "outlined in HOVER_PICK_COLOR");
    }

    /// MEASURED ui.py `_wanted_pick_cursor`: the crosshair only while a point is wanted
    /// and only over a viewport.
    #[test]
    fn the_pointer_is_a_crosshair_while_a_point_is_wanted_over_a_viewport() {
        let mut a = four_views();
        a.scene.active = 0;
        let (x, y) = at(&a, [0.0, 0.0, 0.0]);
        assert!(!a.pick_cursor(x, y), "idle: the arrow");
        typed(&mut a, "Line\n");
        assert!(a.pick_cursor(x, y), "Line's start point");
        assert!(
            !a.pick_cursor(1.0, (H - 2) as f64),
            "the status bar: the arrow"
        );
        typed(&mut a, "0,0,0\n");
        assert!(a.pick_cursor(x, y), "its end point");
        typed(&mut a, "4,0,0\n");
        typed(&mut a, "Circle\n0,0,0\n");
        assert!(a.pick_cursor(x, y), "a radius (DISTANCE) step");
        typed(&mut a, "2\n");
        a.scene.selected.clear();
        typed(&mut a, "Delete\n");
        assert!(a.prompt().starts_with("Select objects"));
        assert!(!a.pick_cursor(x, y), "an object step: the arrow");
    }

    /// MEASURED ui.py `_hover_target` edge prompts / `draw_hover_pick`: while
    /// FilletEdge waits for edges, the exact edge under the cursor (only that edge) is
    /// drawn in HOVER_PICK_COLOR, in every view.
    #[cfg(feature = "exact")]
    #[test]
    fn an_edge_prompt_highlights_the_edge_under_the_cursor() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        a.scene.rebuild();
        let front = a.scene.views[2].camera;
        let (x, y) = snap::project(&front, [0.5, 0.0, 5.0]).unwrap();
        a.cursor(x, y);
        assert!(a.hud.marks.hover.is_empty(), "idle: nothing");
        typed(&mut a, "FilletEdge\n");
        a.cursor(x, y);
        assert!(!a.hud.marks.hover.is_empty(), "the rim under the cursor");
        // Only the top rim: in Front every hover segment there lies on z = 5.
        let (_, top) = snap::project(&front, [0.0, 0.0, 5.0]).unwrap();
        let in_front: Vec<_> = a
            .hud
            .marks
            .hover
            .iter()
            .filter(|s| front.contains(s[0].0, s[0].1))
            .collect();
        assert!(!in_front.is_empty());
        assert!(
            in_front
                .iter()
                .all(|s| (s[0].1 - top).abs() < 1.0 && (s[1].1 - top).abs() < 1.0),
            "only the top rim"
        );
        // ...and in the other views too (Top: the rim's circle).
        let top_view = a.scene.views[0].camera;
        assert!(a
            .hud
            .marks
            .hover
            .iter()
            .any(|s| top_view.contains(s[0].0, s[0].1)));
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let t = crate::render::Offscreen::new(&gpu, W, H);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, W, H).unwrap();
        let px = t.read(&gpu);
        let hp = crate::ui::HOVER_PICK_COLOR;
        let (qx, qy) = snap::project(&front, [-1.5, 0.0, 5.0]).unwrap();
        let orange = (-1i32..=1).any(|dy| {
            let k = (((qy as i32 + dy) as u32) * W + qx as u32) as usize * 4;
            (0..3).all(|i| (px[k + i] as f64 - hp[i] * 255.0).abs() < 12.0)
        });
        assert!(orange, "the rim in HOVER_PICK_COLOR");
        a.cursor(x + 60.0, y);
        assert!(a.hud.marks.hover.is_empty(), "off the edges");
    }

    /// MEASURED ui.py `hover_pick` / selection_menu.highlighted and shell_popup's theme
    /// (ui_core popup_paint_snapshot): the "Choose object" row under the cursor fills in
    /// ACCENT (label BAR_TEXT_STRONG) and its candidate is drawn in HOVER_PICK_COLOR,
    /// in every view; nothing else hovers while the menu is open.
    #[test]
    fn the_choose_object_menu_highlights_the_hovered_row_and_its_candidate() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n-6,0,0\n6,0,0\n");
        typed(&mut a, "Line\n0,-6,0\n0,6,0\n");
        a.scene.selected.clear();
        let (x, y) = at(&a, [0.0, 0.0, 0.0]);
        a.click(x, y);
        let (m, rows) = a.hud.choose_popup.clone().expect("two lines: the menu");
        assert_eq!(rows.len(), 2);
        let Some(narwhal_host_select::Key::Object(k)) = a.choosing.as_ref().map(|c| c.0[0].key)
        else {
            panic!("an object candidate")
        };
        let Geometry::Curve(c) = &a.scene.doc.objects[k as usize].geometry else {
            panic!()
        };
        let horizontal = c.cvs[1].abs() < 1e-9 && c.cvs[5].abs() < 1e-9;
        // Left of and above the click: clear of the menu (it opens down and right).
        let (on, off) = if horizontal {
            ([-4.0, 0.0, 0.0], [0.0, 4.0, 0.0])
        } else {
            ([0.0, 4.0, 0.0], [-4.0, 0.0, 0.0])
        };
        // Off the rows: no highlight at all (not even the object under the cursor).
        a.cursor(x, y);
        assert_eq!(a.hud.marks.choose_hover, None);
        assert!(a.hud.marks.hover.is_empty(), "the menu is open: no hover");
        let r = narwhal_ui_core::layer_popup::menu_row(m, 0);
        let (rx, ry) = (r[0] + r[2] - 6.0, r[1] + r[3] / 2.0);
        a.cursor(rx, ry);
        assert_eq!(a.hud.marks.choose_hover, Some(0));
        assert!(!a.hud.marks.hover.is_empty(), "row 0's candidate");
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let t = crate::render::Offscreen::new(&gpu, W, H);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, W, H).unwrap();
        let px = t.read(&gpu);
        let near = |x: f64, y: f64, c: [f64; 4]| {
            (-1i32..=1).any(|d| {
                let k = (((y as i32 + d) as u32) * W + (x as i32 + d) as u32) as usize * 4;
                (0..3).all(|i| (px[k + i] as f64 - c[i] * 255.0).abs() < 12.0)
            })
        };
        let hp = crate::ui::HOVER_PICK_COLOR;
        let (ox, oy) = at(&a, on);
        let (fx, fy) = at(&a, off);
        assert!(
            near(ox, oy, hp),
            "the hovered candidate in HOVER_PICK_COLOR"
        );
        assert!(!near(fx, fy, hp), "the other candidate is not highlighted");
        let k = ((ry as u32) * W + rx as u32) as usize * 4;
        let acc = crate::ui::token("ACCENT");
        assert!(
            (0..3).all(|i| (px[k + i] as f64 - acc[i] * 255.0).abs() < 3.0),
            "the hovered row in ACCENT: {:?}",
            &px[k..k + 4]
        );
        let r1 = narwhal_ui_core::layer_popup::menu_row(m, 1);
        let k1 = (((r1[1] + r1[3] / 2.0) as u32) * W + (r1[0] + r1[2] - 6.0) as u32) as usize * 4;
        assert!(
            (0..3).any(|i| (px[k1 + i] as f64 - acc[i] * 255.0).abs() > 30.0),
            "the other row is not"
        );
        // A hovered face and vertex (a sub-object candidate): the face at FACE_FILL_ALPHA,
        // the vertex an 8 px square, both HOVER_PICK_COLOR.
        a.hud.marks.hover_tris = vec![[(500.0, 250.0), (600.0, 250.0), (500.0, 320.0)]];
        a.hud.marks.hover_points = vec![(560.0, 200.0)];
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, W, H).unwrap();
        let px = t.read(&gpu);
        let get = |x: u32, y: u32| {
            let k = (y * W + x) as usize * 4;
            [px[k], px[k + 1], px[k + 2], px[k + 3]]
        };
        let face = get(520, 260);
        let alpha = face[3] as f64 / 255.0;
        assert!((alpha - 0.35).abs() < 0.03, "face alpha {alpha} {face:?}");
        let v = get(563, 203);
        assert!(
            (0..3).all(|i| (v[i] as f64 - hp[i] * 255.0).abs() < 12.0) && v[3] == 255,
            "vertex square {v:?}"
        );
        assert_eq!(get(565, 200)[3], 0, "not wider than 8 px");
    }

    /// The HUD marks in the Blender host's colours and sizes (MEASURED narwhal3d/ui.py):
    /// the object-snap box SNAP_MARKER_COLOR, half-width SNAP_MARKER_PX = 7 at 1 px;
    /// a selected sub-object vertex an 8 px SUBOBJECT_COLOR square; the selection
    /// rectangle a SELECTION_RECT_FILL_ALPHA fill under a 2 px stroke, blue (Window)
    /// or green (Crossing).
    #[test]
    fn snap_subobject_and_selection_rectangle_marks_draw_like_the_blender_host() {
        let mut a = four_views();
        a.sync();
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let near =
            |p: [u8; 4], c: [f64; 4]| (0..3).all(|i| (p[i] as f64 - c[i] * 255.0).abs() < 12.0);
        for crossing in [false, true] {
            a.hud.marks.snap = Some(((100.0, 100.0), "End"));
            a.hud.marks.part_points = vec![(200.0, 100.0)];
            a.hud.sel_rect = Some(if crossing {
                [380.0, 60.0, 300.0, 160.0]
            } else {
                [300.0, 60.0, 380.0, 160.0]
            });
            // A fresh target each time: the overlay blends over what it holds.
            let t = crate::render::Offscreen::new(&gpu, W, H);
            overlay.paint(&gpu, &mut a.hud, &t.ui_view, W, H).unwrap();
            let px = t.read(&gpu);
            let get = |x: u32, y: u32| {
                let k = (y * W + x) as usize * 4;
                [px[k], px[k + 1], px[k + 2], px[k + 3]]
            };
            // Snap box: its edges 7 px from the centre, nothing at 4 px or 9 px.
            let snap = crate::ui::SNAP_MARKER_COLOR;
            assert_eq!(snap, [0.80, 0.10, 0.40, 1.0]);
            let on_edge = (93..=94).chain(106..=107).any(|x| near(get(x, 100), snap));
            assert!(on_edge, "snap box edge at 7 px");
            assert!(!near(get(104, 100), snap) && !near(get(110, 100), snap));
            // Its label starts right of the box (x + 7 + 4).
            let label = (111..140).any(|x| (85..112).any(|y| near(get(x, y), snap)));
            assert!(label, "snap label in the marker colour");
            // Sub-object vertex: an 8 px square in the selection yellow.
            let sel = crate::render::SELECTED.map(|v| v as f64);
            assert!(
                near(get(203, 103), sel) && near(get(197, 97), sel),
                "8 px square"
            );
            assert!(!near(get(206, 100), sel), "not wider than 8 px");
            // Selection rectangle: stroke colour on the edge, a faint fill inside.
            let stroke = if crossing {
                crate::ui::CROSSING_RECT_COLOR
            } else {
                crate::ui::WINDOW_RECT_COLOR
            };
            assert!(
                near(get(340, 60), stroke) && near(get(340, 61), stroke),
                "2 px stroke"
            );
            let fill = get(340, 110);
            assert!(fill[3] > 0, "filled inside");
            let alpha = fill[3] as f64 / 255.0;
            assert!((alpha - 0.16).abs() < 0.03, "fill alpha {alpha} {fill:?}");
        }
    }

    /// A surface object (a rational bicubic... here a 3x3 degree-2 patch with one
    /// non-unit weight): PointsOn shows its 9 points and 6 polygon lines; Move moves one
    /// point exactly (weight kept) as ONE Undo step and the stored surface follows.
    /// A polysurface is refused by name.
    #[test]
    fn surface_control_points_move_exactly() {
        let mut a = four_views();
        a.scene.active = 0;
        let mut cvs = Vec::new();
        for i in 0..3 {
            for j in 0..3 {
                let w = if (i, j) == (1, 1) { 0.5 } else { 1.0 };
                cvs.extend([i as f64 * 2.0 * w, j as f64 * 2.0 * w, 0.0, w]);
            }
        }
        let face = crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [3, 3],
                count: [3, 3],
                knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
                cvs,
                rational: true,
            },
            planar: true,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let srf = Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        };
        a.history.add(&mut a.scene.doc, srf).unwrap();
        a.scene.rebuild();
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear(); // today's PointsOn keeps the selection; these tests work on the points alone
        assert_eq!(a.points_on, vec![id]);
        assert_eq!(a.control_points(&id).len(), 9);
        assert_eq!(a.control_polygon(&id).len(), 6, "3 rows and 3 columns");
        let (x, y) = at(&a, [2.0, 2.0, 0.0]);
        a.click(x, y);
        assert_eq!(a.sel_points, vec![(id, 4)]);
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Move\n0,0,0\n0,0,3\n");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        // The stored document surface, re-read: the middle CV at (2,2,3), weight 0.5.
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        let o = a.scene.doc.objects.iter().find(|o| o.id == id).unwrap();
        let Geometry::Brep { faces, .. } = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        assert_eq!(&faces[0].surface.cvs[16..20], &[1.0, 1.0, 1.5, 0.5]);
        typed(&mut a, "Undo\n");
        let o = a.scene.doc.objects.iter().find(|o| o.id == id).unwrap();
        let Geometry::Brep { faces, .. } = &o.geometry else {
            panic!()
        };
        assert_eq!(&faces[0].surface.cvs[16..20], &[1.0, 1.0, 0.0, 0.5]);
        // A polysurface (a box) is not turned on.
        typed(&mut a, "PointsOff\n");
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear(); // today's PointsOn keeps the selection; these tests work on the points alone
        assert!(a.points_on.is_empty(), "{:?}", a.hud.cmd.transcript());
        assert!(a
            .hud
            .cmd
            .transcript()
            .join(" ")
            .contains("polysurface control points cannot be turned on"));
    }

    /// Actual pointer/Gumball dispatch on a rational surface, checked against the
    /// independent tensor-product Bernstein displacement, not render triangles.
    #[test]
    fn h1141_surface_gumball_drag_preserves_rational_surface() {
        let mut a = four_views();
        a.scene.active = 0;
        let mut cvs = Vec::new();
        for i in 0..3 {
            for j in 0..3 {
                let w = if (i, j) == (1, 1) { 0.5 } else { 1.0 };
                cvs.extend([
                    i as f64 * 2.0 * w,
                    j as f64 * 2.0 * w,
                    if (i, j) == (1, 1) { w } else { 0.0 },
                    w,
                ]);
            }
        }
        let face = crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [3, 3],
                count: [3, 3],
                knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
                cvs,
                rational: true,
            },
            planar: true,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let srf = Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        };
        a.history.add(&mut a.scene.doc, srf).unwrap();
        a.scene.rebuild();
        a.sync();
        let id = a.scene.doc.objects[0].id;
        let surface = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            let narwhal_host_document::display::DisplayGeometry::Surface(s) =
                d.display(narwhal_host_document::Id(id)).unwrap()
            else {
                panic!("expected an exact NURBS surface, never a mesh")
            };
            crate::document::NurbsSurface {
                order: s.order,
                count: s.count,
                knots: s.knots.clone(),
                cvs: s.cvs.clone(),
                rational: s.rational,
            }
        };
        let before = surface(&a);
        let count = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear(); // today's PointsOn keeps the selection; these tests work on the points alone
        assert_eq!(a.control_points(&id).len(), 9);
        assert_eq!(a.control_polygon(&id).len(), 6);
        for (k, h) in before.cvs.chunks_exact(4).enumerate() {
            assert_eq!(
                a.control_points(&id)[k],
                [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
            );
        }
        let net = a.control_polygon(&id);
        for (i, row) in net.iter().take(3).enumerate() {
            for (j, point) in row.iter().enumerate() {
                let h = &before.cvs[(i * 3 + j) * 4..(i * 3 + j) * 4 + 4];
                let p = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
                assert_eq!(*point, p, "exact U control net");
                assert_eq!(net[3 + j][i], p, "exact V control net");
            }
        }
        let (x, y) = at(&a, [2.0, 2.0, 1.0]);
        a.click(x, y);
        assert_eq!(a.sel_points, vec![(id, 4)]);
        let cam = a.scene.views[0].camera;
        let widget = crate::gumball::widget(&cam, [2.0, 2.0, 1.0]).unwrap();
        let arrow = widget
            .handles
            .iter()
            .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
            .unwrap();
        let (hx, hy) = snap::project(&cam, arrow.hot[0][arrow.hot[0].len() / 2]).unwrap();
        let distance = 40.0 * crate::gumball::world_per_pixel(&cam, [2.0, 2.0, 1.0]).unwrap();
        a.press_with(hx, hy, false, false);
        a.cursor(hx + 40.0, hy);
        assert_eq!(
            surface(&a).cvs,
            before.cvs,
            "preview cannot publish geometry"
        );
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            count
        );
        a.release(hx + 40.0, hy);
        let after = surface(&a);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            count + 1
        );
        assert_eq!(after.order, before.order);
        assert_eq!(after.count, before.count);
        assert_eq!(after.knots, before.knots);
        assert_eq!(after.rational, before.rational);
        for (k, (old, new)) in before
            .cvs
            .chunks_exact(4)
            .zip(after.cvs.chunks_exact(4))
            .enumerate()
        {
            assert_eq!(old[3], new[3], "weight {k}");
            for c in 0..3 {
                let expected = old[c]
                    + if k == 4 && c == 0 {
                        distance * old[3]
                    } else {
                        0.0
                    };
                assert!(
                    (new[c] - expected).abs() < 1e-12,
                    "CV {k}/{c}: {new:?} expected {expected}"
                );
            }
        }
        let params = [0.0, 0.125, 0.25, 0.5, 0.75, 0.875, 1.0];
        let old_grid = crate::tess::surface_grid(&before, &params, &params).unwrap();
        let new_grid = crate::tess::surface_grid(&after, &params, &params).unwrap();
        for (i, u) in params.iter().enumerate() {
            for (j, v) in params.iter().enumerate() {
                let basis = (2.0 * u * (1.0 - u)) * (2.0 * v * (1.0 - v));
                let influence = (0.5 * basis) / (1.0 - 0.5 * basis);
                assert!(
                    (old_grid[i][j][2] - influence).abs() < 1e-12,
                    "independent curved surface evaluation"
                );
                let expected = distance * influence;
                for c in 0..3 {
                    let delta = new_grid[i][j][c] - old_grid[i][j][c];
                    assert!(
                        (delta - if c == 0 { expected } else { 0.0 }).abs() < 1e-12,
                        "evaluated ({u},{v})/{c}: {delta} vs {expected}"
                    );
                }
            }
        }
        typed(&mut a, "Undo\n");
        assert_eq!(
            surface(&a).cvs,
            before.cvs,
            "one Undo restores exact rational net"
        );
        typed(&mut a, "Redo\n");
        assert_eq!(surface(&a).cvs, after.cvs, "Redo restores same NURBS");
    }

    /// A point edit is one exact transaction on the SAME object: its name, layer and other
    /// attributes stay (it is not re-created on the current layer).
    #[test]
    fn a_point_edit_keeps_the_objects_attributes() {
        let mut a = top_line();
        let id = a.scene.doc.objects[0].id;
        let hid = narwhal_host_document::Id(id);
        let auth = a.history.authority.as_mut().unwrap();
        let root = auth.doc.layers()[0].id;
        let layer = auth.new_layer(root).unwrap();
        auth.set_properties(&[hid], Some("keep"), Some(layer))
            .unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.sel_points = vec![(id, 1)];
        a.move_points(&geom::translation([0.0, 1.0, 0.0])).unwrap();
        let o = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(hid)
            .unwrap()
            .clone();
        assert_eq!(o.attributes.name, "keep");
        assert_eq!(o.attributes.layer, layer);
        assert_eq!(cvs(&a)[1], [4.0, 1.0, 0.0, 1.0]);
    }

    /// Each curve moves only ITS picked points.
    #[test]
    fn only_the_picked_objects_points_move() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,5,0\n4,5,0\n");
        let (i0, i1) = (a.scene.doc.objects[0].id, a.scene.doc.objects[1].id);
        a.points_on = vec![i0, i1];
        a.sel_points = vec![(i0, 1), (i1, 0)];
        a.move_points(&geom::translation([0.0, 1.0, 0.0])).unwrap();
        let o = |id| a.scene.doc.objects.iter().find(|o| o.id == id).unwrap();
        let Geometry::Curve(c) = &o(i1).geometry else {
            panic!()
        };
        assert_eq!(c.cvs, vec![0.0, 6.0, 0.0, 1.0, 4.0, 5.0, 0.0, 1.0]);
        let Geometry::Curve(c) = &o(i0).geometry else {
            panic!()
        };
        assert_eq!(c.cvs, vec![0.0, 0.0, 0.0, 1.0, 4.0, 1.0, 0.0, 1.0]);
    }

    /// The Gumball sits on the selected points and moves them (typed 2 on X).
    #[test]
    fn the_gumball_moves_control_points() {
        let mut a = top_line();
        let (x, y) = at(&a, [0.0, 0.0, 0.0]);
        a.click(x, y);
        let cam = a.scene.views[0].camera;
        let w = crate::gumball::widget(&cam, [0.0; 3]).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
            .unwrap();
        let (hx, hy) = snap::project(&cam, h.hot[0][h.hot[0].len() / 2]).unwrap();
        a.click(hx, hy);
        typed(&mut a, "2\n");
        assert_eq!(cvs(&a), vec![[2.0, 0.0, 0.0, 1.0], [4.0, 0.0, 0.0, 1.0]]);
    }

    /// MEASURED rule (b): a plain click on an object while points are selected replaces
    /// the selection: points off, object on.
    #[test]
    fn a_plain_click_on_an_object_replaces_selected_points() {
        let mut a = top_line();
        a.hud.toggle("gumball");
        let (x, y) = at(&a, [4.0, 0.0, 0.0]);
        a.click(x, y);
        assert_eq!(a.sel_points.len(), 1);
        let (x, y) = at(&a, [2.0, 0.0, 0.0]);
        a.click(x, y);
        assert!(a.sel_points.is_empty(), "points off");
        assert_eq!(a.scene.selected, vec![0], "object on");
    }

    /// Loft alignment: a section running against the previous one is reversed.
    #[test]
    fn loft_sections_are_aligned() {
        let l = |p: P3, q: P3| match Geometry::Curve(line_curve(p, q)) {
            Geometry::Curve(c) => c,
            _ => unreachable!(),
        };
        let out = align_loft_sections(&[
            l([0.0; 3], [1.0, 0.0, 0.0]),
            l([1.0, 0.0, 1.0], [0.0, 0.0, 1.0]),
        ]);
        assert_eq!(out[1].cvs[..3], [0.0, 0.0, 1.0]);
        let kept = align_loft_sections(&[
            l([0.0; 3], [1.0, 0.0, 0.0]),
            l([0.0, 0.0, 1.0], [1.0, 0.0, 1.0]),
        ]);
        assert_eq!(kept[1].cvs[..3], [0.0, 0.0, 1.0]);
    }

    /// A rational curve's control point moves in Euclidean space, its weight kept.
    #[test]
    fn moving_a_weighted_point_keeps_its_weight() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let id = a.scene.doc.objects[0].id;
        a.points_on = vec![id];
        a.sel_points = vec![(id, 1)];
        let before = cvs(&a)[1];
        a.move_points(&geom::translation([1.0, 0.0, 0.0])).unwrap();
        let after = cvs(&a)[1];
        let w = before[3];
        assert!(w < 0.99, "a weighted point");
        assert!((after[3] - w).abs() < 1e-15);
        assert!(
            (after[0] / w - (before[0] / w + 1.0)).abs() < 1e-12,
            "{before:?} {after:?}"
        );
    }
}

#[cfg(test)]
mod typed_selection {
    use super::tests::{four_views, typed};
    use super::*;

    /// I-F8: the open/closed surface filters classify breps the host made without an
    /// exact master (here: Plane, Box) from their trim-loop topology, instead of
    /// silently skipping them as "closedness unknown".
    #[test]
    fn open_and_closed_filters_classify_master_less_breps() {
        let mut a = four_views();
        typed(&mut a, "Plane\n0,0,0\n2,2,0\n");
        typed(&mut a, "Box\n20,0,0\n22,2,0\n2\n");
        // With OCCT the box is an exact recipe solid; without, a master-less brep.
        assert!(
            matches!(
                &a.scene.doc.objects[1].geometry,
                Geometry::Brep { faces, .. } if faces.len() == 6
            ) || (cfg!(feature = "exact")
                && matches!(&a.scene.doc.objects[1].geometry, Geometry::Solid(_)))
        );
        let sel = |a: &mut App, c: &str| {
            a.scene.selected.clear();
            typed(a, &format!("{c}\n"));
            a.scene.selected.clone()
        };
        assert_eq!(sel(&mut a, "SelOpenSrf"), vec![0]);
        assert_eq!(sel(&mut a, "SelClosedSrf"), Vec::<u32>::new());
        assert_eq!(sel(&mut a, "SelClosedPolysrf"), vec![1]);
        assert_eq!(sel(&mut a, "SelOpenPolysrf"), Vec::<u32>::new());
        assert!(!a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("could not be read")));
    }

    fn sel_names(a: &mut App, c: &str) -> Vec<u32> {
        a.scene.selected.clear();
        typed(a, &format!("{c}\n"));
        a.scene.selected.clone()
    }

    fn push_curve(a: &mut App, id: u8, c: crate::document::NurbsCurve) {
        a.scene.doc.objects.push(crate::document::Object {
            id: [id; 16],
            color: crate::edit::DEFAULT_COLOR,
            geometry: Geometry::Curve(c),
        });
    }

    fn cubic(points: &[[f64; 3]], knots: Vec<f64>) -> crate::document::NurbsCurve {
        crate::document::NurbsCurve {
            order: 4,
            knots,
            cvs: points
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        }
    }

    /// Reference help (SelClosedCrv): a periodic closed curve is closed, though its
    /// wrapped control points make the first and last differ.
    #[test]
    fn a_periodic_curve_is_closed() {
        let mut a = four_views();
        let sq = [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 4.0, 0.0],
            [0.0, 4.0, 0.0],
        ];
        let wrapped = [sq[0], sq[1], sq[2], sq[3], sq[0], sq[1], sq[2]];
        push_curve(&mut a, 1, cubic(&wrapped, (0..9).map(f64::from).collect()));
        push_curve(&mut a, 2, cubic(&sq, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]));
        assert_eq!(sel_names(&mut a, "SelClosedCrv"), vec![0]);
        assert_eq!(sel_names(&mut a, "SelOpenCrv"), vec![1]);
    }

    /// Reference help (SelLine): a straight curve of higher degree is a line with up to
    /// four control points, not with five.
    #[test]
    fn a_straight_cubic_is_a_line_up_to_four_points() {
        let mut a = four_views();
        let p = |x: f64| [x, 1.0, 0.0];
        push_curve(
            &mut a,
            1,
            cubic(
                &[p(0.0), p(1.0), p(2.0), p(3.0)],
                vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            ),
        );
        push_curve(
            &mut a,
            2,
            cubic(
                &[p(0.0), p(1.0), p(2.0), p(3.0), p(4.0)],
                vec![0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0],
            ),
        );
        assert_eq!(sel_names(&mut a, "SelLine"), vec![0]);
        assert_eq!(sel_names(&mut a, "SelPolyline"), Vec::<u32>::new());
    }

    /// Reference help: the surface filters classify exact shapes by their real topology.
    /// 0 a planar square (one open plane), 1 a sphere (one closed face), 2 a closed cone
    /// (two faces).
    #[cfg(feature = "exact")]
    #[test]
    fn exact_shapes_are_classified_by_their_topology() {
        extern "C" {
            fn narwhal_geometry_core_kernel_cmds_fixture_v1(
                kind: u32,
                size: f64,
                output: *mut u8,
                capacity: usize,
            ) -> i64;
        }
        let mut a = four_views();
        a.ensure_authority().unwrap();
        for kind in [0, 2, 1] {
            let call = |o: *mut u8, c: usize| unsafe {
                narwhal_geometry_core_kernel_cmds_fixture_v1(kind, 0.0, o, c)
            };
            let n = call(std::ptr::null_mut(), 0);
            let mut b = vec![0u8; n as usize];
            assert_eq!(call(b.as_mut_ptr(), b.len()), n);
            let g = Geometry::Solid(crate::exact::Source::Master(b));
            a.history.add(&mut a.scene.doc, g).unwrap();
        }
        a.scene.rebuild();
        a.sync();
        assert_eq!(sel_names(&mut a, "SelSrf"), vec![0, 1]);
        assert_eq!(sel_names(&mut a, "SelPolysrf"), vec![2]);
        assert_eq!(sel_names(&mut a, "SelClosedSrf"), vec![1]);
        assert_eq!(sel_names(&mut a, "SelOpenSrf"), vec![0]);
        assert_eq!(sel_names(&mut a, "SelPlanarSrf"), vec![0]);
        assert_eq!(sel_names(&mut a, "SelClosedPolysrf"), vec![2]);
        assert_eq!(sel_names(&mut a, "SelOpenPolysrf"), Vec::<u32>::new());
        // The trim state of an exact face is not read: neither trim filter takes it.
        assert_eq!(sel_names(&mut a, "SelTrimmedSrf"), Vec::<u32>::new());
        assert_eq!(sel_names(&mut a, "SelUntrimmedSrf"), Vec::<u32>::new());
        // EvaluateUVPt on the sphere (r 2 at the origin): its equator a quarter turn
        // from the seam.
        a.scene.selected = vec![1];
        typed(&mut a, "EvaluateUVPt\n0,2,0\n");
        let said = a.hud.cmd.transcript().last().cloned().unwrap_or_default();
        assert!(
            said.starts_with("Surface parameters: u = 1.570796, v = 0.000000")
                && said.ends_with("Point = (0.000000, 2.000000, 0.000000)"),
            "{said}"
        );
        typed(&mut a, "EvaluateUVPt\nNormalized=Yes\n0,-2,0\n");
        let said = a.hud.cmd.transcript().last().cloned().unwrap_or_default();
        assert!(
            said.starts_with("Surface normalized parameters: u = 0.750000, v = 0.500000"),
            "{said}"
        );
    }

    /// Lines 0 (0,0)-(4,0) and 1 (2,3)-(6,3) in the Top view.
    fn two_lines() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n2,3,0\n6,3,0\n");
        a.scene.selected.clear();
        a.sync();
        a
    }

    /// Every host-run command is dispatched (never "not implemented").
    #[test]
    fn host_run_commands_are_dispatched() {
        for name in HOST_RUN_COMMANDS {
            let mut a = two_lines();
            typed(&mut a, &format!("{name}\n"));
            let t = a.hud.cmd.transcript().join("\n");
            assert!(
                !t.contains("not implemented in the native host yet"),
                "{name}: {t}"
            );
        }
    }

    /// HideSwap / LockSwap / Isolate / Unisolate swap object modes, one Undo each;
    /// Flip reverses a curve exactly; the toggles flip their status.
    #[test]
    fn swaps_isolate_flip_and_toggles() {
        let mut a = two_lines();
        let ids: Vec<[u8; 16]> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        let shown =
            |a: &App| -> Vec<[u8; 16]> { a.scene.doc.objects.iter().map(|o| o.id).collect() };
        a.scene.selected = vec![0];
        typed(&mut a, "Hide\n");
        assert_eq!(shown(&a), vec![ids[1]]);
        typed(&mut a, "HideSwap\n");
        assert_eq!(shown(&a), vec![ids[0]], "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "Undo\n");
        assert_eq!(shown(&a), vec![ids[1]], "HideSwap is one Undo step");
        typed(&mut a, "Show\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Isolate\n");
        assert_eq!(shown(&a), vec![ids[0]]);
        typed(&mut a, "Unisolate\n");
        assert_eq!(shown(&a).len(), 2);
        a.scene.selected = vec![0];
        typed(&mut a, "Lock\n");
        typed(&mut a, "LockSwap\n");
        assert!(a.scene.doc.locked.contains(&ids[1]) && !a.scene.doc.locked.contains(&ids[0]));
        typed(&mut a, "Unlock\n");
        // Flip: exact reversal.
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id == ids[0])
            .unwrap();
        a.scene.selected = vec![k as u32];
        typed(&mut a, "Flip\n");
        let o = a.scene.doc.objects.iter().find(|o| o.id == ids[0]).unwrap();
        let Geometry::Curve(c) = &o.geometry else {
            panic!()
        };
        assert_eq!(c.cvs, vec![4.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
        // Toggles.
        let before = a.hud.flag("ortho");
        typed(&mut a, "Ortho\n");
        assert_eq!(a.hud.flag("ortho"), !before);
        typed(&mut a, "DisableOsnap\n");
        assert!(a.osnap.disabled);
    }

    /// IsolateLock locks every visible, unlocked, unselected object (one Undo step);
    /// UnisolateLock unlocks exactly those; hidden and already locked objects stay put,
    /// and neither pair undoes the other.
    #[test]
    fn isolatelock_and_unisolatelock() {
        let mut a = two_lines();
        typed(&mut a, "Line\n10,0,0\n14,0,0\n");
        typed(&mut a, "Line\n20,0,0\n24,0,0\n");
        let ids: Vec<[u8; 16]> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        let (pa, pb, pc, pd) = (ids[0], ids[1], ids[2], ids[3]);
        let row = |a: &App, id: [u8; 16]| {
            a.scene.doc.objects.iter().position(|o| o.id == id).unwrap() as u32
        };
        a.scene.selected = vec![row(&a, pc)];
        typed(&mut a, "Lock\n");
        a.scene.selected = vec![row(&a, pd)];
        typed(&mut a, "Hide\n");
        let shown = |a: &App, id: [u8; 16]| a.scene.doc.objects.iter().any(|o| o.id == id);
        assert!(!shown(&a, pd));
        // Nothing selected: it asks for the objects to keep unlocked (B33); Esc cancels.
        a.scene.selected.clear();
        typed(&mut a, "IsolateLock\n");
        assert_eq!(a.prompt(), "Select objects to keep unlocked:");
        typed(&mut a, "\u{1b}");
        assert!(!a.scene.doc.locked.contains(&pa));
        a.scene.selected = vec![row(&a, pa)];
        typed(&mut a, "IsolateLock\n");
        let locked = |a: &App, id: [u8; 16]| a.scene.doc.locked.contains(&id);
        assert!(!locked(&a, pa) && locked(&a, pb) && locked(&a, pc));
        assert!(!shown(&a, pd) && !locked(&a, pd), "hidden D untouched");
        // Unisolate does not undo IsolateLock.
        typed(&mut a, "Unisolate\n");
        assert!(locked(&a, pb));
        // One Undo restores every mode.
        typed(&mut a, "Undo\n");
        assert!(!locked(&a, pb) && locked(&a, pc) && !locked(&a, pa));
        typed(&mut a, "Redo\n");
        assert!(locked(&a, pb));
        typed(&mut a, "UnisolateLock\n");
        assert!(!locked(&a, pb), "B unlocked");
        assert!(locked(&a, pc), "C was locked before; it stays locked");
        assert!(!shown(&a, pd) && !locked(&a, pd));
        typed(&mut a, "UnisolateLock\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("no objects locked by IsolateLock"));
        // UnisolateLock does not undo Isolate.
        a.scene.selected = vec![row(&a, pa)];
        typed(&mut a, "Isolate\n");
        assert!(!shown(&a, pb));
        typed(&mut a, "UnisolateLock\n");
        assert!(!shown(&a, pb));
    }

    /// SelWindow adds what lies wholly inside, keeps the selection when it catches
    /// nothing; SelCrossing adds what it touches, whatever the corner order.
    #[test]
    fn selwindow_and_selcrossing() {
        let mut a = two_lines();
        a.scene.selected = vec![1];
        typed(&mut a, "SelWindow\n10,10\n12,12\n");
        assert_eq!(a.scene.selected, vec![1], "nothing caught: selection kept");
        typed(&mut a, "SelWindow\n-1,-1\n5,1\n");
        assert_eq!(a.scene.selected, vec![0, 1]);
        a.scene.selected.clear();
        typed(&mut a, "SelWindow\n-1,-1\n3,4\n");
        assert!(
            a.scene.selected.is_empty(),
            "a window needs the whole object"
        );
        typed(&mut a, "SelCrossing\n-1,-1\n3,4\n");
        assert_eq!(a.scene.selected, vec![0, 1]);
    }

    /// SelLast selects what the last command created and SelPrev the selection before the
    /// current one, each replacing the selection (MEASURED).
    #[test]
    fn sellast_and_selprev() {
        let mut a = two_lines();
        typed(&mut a, "SelLast\n");
        assert_eq!(a.scene.selected, vec![1]);
        typed(&mut a, "SelNone\n");
        a.scene.selected = vec![0];
        a.runner.selection = vec![a.scene.doc.objects[0].id_string()];
        a.sync();
        typed(&mut a, "SelLast\n");
        assert_eq!(
            a.scene.selected,
            vec![1],
            "SelLast replaces, it does not add"
        );
        a.scene.selected = vec![0];
        a.sync();
        a.scene.selected = vec![];
        a.sync();
        typed(&mut a, "SelPrev\n");
        assert_eq!(a.scene.selected, vec![0]);
        // SelPrev replaces: after SelLast picked line 1, SelPrev gives line 0 only.
        typed(&mut a, "SelLast\n");
        assert_eq!(a.scene.selected, vec![1]);
        typed(&mut a, "SelPrev\n");
        assert_eq!(
            a.scene.selected,
            vec![0],
            "SelPrev replaces, it does not add"
        );
    }

    /// Reference help (-SelLayer A::B): a sublayer path names that sublayer only, not
    /// another layer with the same leaf name.
    #[test]
    fn sellayer_takes_a_sublayer_path() {
        let mut a = two_lines();
        a.ensure_authority().unwrap();
        let ids: Vec<narwhal_host_document::Id> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| narwhal_host_document::Id(o.id))
            .collect();
        let auth = a.history.authority.as_mut().unwrap();
        let base = auth.doc.layers()[0].clone();
        let ab = auth
            .step("layer", |t| t.add_layer_path("A::B", &base))
            .unwrap();
        let cb = auth
            .step("layer", |t| t.add_layer_path("C::B", &base))
            .unwrap();
        auth.set_properties(&ids[1..2], None, Some(ab)).unwrap();
        auth.set_properties(&ids[0..1], None, Some(cb)).unwrap();
        a.sync();
        typed(&mut a, "SelLayer\nA::B\n");
        assert_eq!(a.scene.selected, vec![1], "only A::B");
    }

    /// SelLast after Paste selects the pasted object (reference help: the last created
    /// objects), not the last line drawn; Paste runs outside the command runner.
    #[test]
    fn sellast_selects_pasted_objects() {
        let mut a = two_lines();
        a.clipboard = Box::new(crate::app::MemoryClipboard(None));
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "CopyToClipboard\n");
        typed(&mut a, "Paste\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .last()
                .cloned()
                .unwrap_or_default()
                .starts_with("Pasted"),
            "{}",
            a.hud.cmd.transcript().last().cloned().unwrap_or_default()
        );
        assert_eq!(a.scene.doc.objects.len(), 3);
        typed(&mut a, "SelNone\n");
        typed(&mut a, "SelLast\n");
        assert_eq!(a.scene.selected, vec![2], "the pasted copy, not line 2");
    }
}

/// Purge's per-table options from the reference help. The document keeps blocks,
/// layers, materials, linetypes and groups; it holds no annotation styles, bitmaps,
/// environments, hatch patterns or textures, so those options have nothing to purge.
fn purge_tables(text: &str) -> Result<narwhal_host_document::PurgeTables, String> {
    let mut t = narwhal_host_document::PurgeTables::default();
    for word in text.split_whitespace() {
        let (name, value) = word
            .split_once('=')
            .ok_or_else(|| format!("Purge: type an option as Name=Yes or Name=No, not {word}"))?;
        let on = match value.to_ascii_lowercase().as_str() {
            "yes" | "y" | "true" => true,
            "no" | "n" | "false" => false,
            _ => return Err(format!("Purge: {name} must be Yes or No")),
        };
        match name.to_ascii_lowercase().as_str() {
            "blockdefinitions" | "blocks" => t.blocks = on,
            "layers" => t.layers = on,
            "materials" => t.materials = on,
            "linetypes" => t.linetypes = on,
            "groups" => t.groups = on,
            "annotationstyles" | "bitmaps" | "environments" | "hatchpatterns" | "textures" => {}
            _ => return Err(format!("Purge: unknown option {name}")),
        }
    }
    Ok(t)
}

#[cfg(test)]
mod exchange {
    use super::tests::{app, last, typed};
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nw-host-exchange-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    fn doc(a: &App) -> &narwhal_host_document::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// A saved .3dm holding two lines.
    fn two_lines_file() -> std::path::PathBuf {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,3,0\n4,3,0\n");
        let path = scratch("two.3dm");
        typed(&mut a, &format!("Save {}\n", path.display()));
        assert!(path.exists(), "{}", last(&a));
        path
    }

    /// Import of a .3dm brings its objects loose, Insert brings one block instance, each
    /// ONE Undo step; Purge then frees the block definition nothing uses (ONE Undo step).
    #[test]
    fn import_insert_and_purge_are_one_undo_each() {
        let src = two_lines_file();
        let mut a = app();
        typed(&mut a, &format!("Import {}\n", src.display()));
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", last(&a));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0);
        typed(&mut a, &format!("Insert {}\n0,0,0\n\n\n", src.display()));
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Instance(_)
        ));
        assert_eq!(doc(&a).blocks().len(), 1);
        assert_eq!(doc(&a).blocks()[0].name, "two");
        typed(&mut a, "Undo\n");
        assert_eq!((a.scene.doc.objects.len(), doc(&a).blocks().len()), (0, 0));
        typed(&mut a, "Redo\n");
        // Delete the instance: the definition is unused, so Purge removes it.
        a.scene.selected = vec![0];
        typed(&mut a, "Delete\n");
        assert_eq!(doc(&a).blocks().len(), 1);
        typed(&mut a, "Purge\n");
        assert!(
            last(&a).starts_with("Purged 1 block definition(s)"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).blocks().len(), 0);
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).blocks().len(), 1);
        // Per-table options: BlockDefinitions=No keeps the unused definition.
        typed(&mut a, "Purge BlockDefinitions=No\n");
        assert!(
            last(&a).starts_with("Purged 0 block definition(s)"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).blocks().len(), 1);
        typed(&mut a, "Purge Blocks=Maybe\n");
        assert_eq!(last(&a), "Purge: Blocks must be Yes or No");
    }

    #[test]
    fn purge_options_choose_the_tables() {
        let t = purge_tables("Layers=No Groups=no Textures=Yes").unwrap();
        assert!(!t.layers && !t.groups && t.blocks && t.materials && t.linetypes);
        assert!(purge_tables("Frobs=No").is_err());
        assert!(purge_tables("").unwrap() == Default::default());
    }

    /// The menus' Import..., Export..., Insert... and Purge rows are enabled: the host runs
    /// their keys.
    #[test]
    fn file_menu_rows_are_enabled() {
        use narwhal_host_chrome::content::{menus, MenuRow};
        let keys: std::collections::BTreeSet<String> =
            HOST_CHROME_KEYS.iter().map(|k| k.to_string()).collect();
        fn find(rows: &[MenuRow], key: &str) -> bool {
            rows.iter().any(|r| match r {
                MenuRow::Item {
                    command, enabled, ..
                } => *enabled && command.as_deref() == Some(key),
                MenuRow::Submenu { rows, .. } => find(rows, key),
                MenuRow::Separator => false,
            })
        }
        let all = menus(&keys).unwrap();
        for key in ["import", "export", "insert", "purge"] {
            assert!(all.iter().any(|(_, rows)| find(rows, key)), "{key}");
        }
    }

    /// A menu row says "(Not implemented)" exactly when the host does not run it.
    #[test]
    fn menu_labels_match_what_the_host_runs() {
        use narwhal_host_chrome::content::{menus, MenuRow};
        let mut a = app();
        let keys: std::collections::BTreeSet<String> = a
            .runner
            .catalog()
            .entries()
            .iter()
            .filter(|e| {
                matches!(e.executor, Executor::Native(id)
                    if crate::commands::NATIVE_HOST_COMMANDS.contains(&id))
            })
            .map(|e| e.key.clone())
            .chain(HOST_CHROME_KEYS.iter().map(|k| k.to_string()))
            .collect();
        a.enable_chrome().unwrap();
        fn walk(rows: &[MenuRow], bad: &mut Vec<String>, todo: &mut usize) {
            for r in rows {
                match r {
                    MenuRow::Item { label, enabled, .. } => {
                        let marked = label.ends_with("(Not implemented)");
                        if *enabled && marked {
                            bad.push(label.clone());
                        }
                        *todo += usize::from(marked);
                    }
                    MenuRow::Submenu { rows, .. } => walk(rows, bad, todo),
                    MenuRow::Separator => {}
                }
            }
        }
        let (mut bad, mut todo) = (Vec::new(), 0);
        for (_, rows) in menus(&keys).unwrap() {
            walk(&rows, &mut bad, &mut todo);
        }
        assert!(bad.is_empty(), "enabled rows still marked: {bad:?}");
        assert!(todo > 0, "unbuilt rows keep their mark");
        // MEASURED today: Tools > Preferences, Extensions, and Scripting is greyed (its
        // `options` key is a toolbar-only action there), although `options` runs here.
        let tools = menus(&keys)
            .unwrap()
            .into_iter()
            .find(|(t, _)| t == "Tools")
            .unwrap()
            .1;
        let row = tools
            .iter()
            .find(|r| {
                r.label()
                    .starts_with("Preferences, Extensions, and Scripting")
            })
            .expect("the row is in Tools");
        assert!(!row.enabled(), "greyed as today: {row:?}");
    }

    /// What reports the selection; SetObjectName, ChangeLayer and ChangeToCurrentLayer
    /// edit it as ONE Undo step each and keep it selected.
    #[test]
    fn what_name_and_layer_edits() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "What\n");
        assert_eq!(
            a.prompt(),
            "Select objects for displaying detailed object properties:"
        );
        typed(&mut a, "\u{1b}");
        typed(&mut a, "SelAll\n");
        typed(&mut a, "What\n");
        let w = last(&a);
        assert!(w.contains("degree 1") && w.contains("; exact"), "{w}");
        let id = doc(&a).object_ids()[0];
        let undo = |a: &App| doc(a).undo_count();
        let n0 = undo(&a);
        typed(&mut a, "SetObjectName\nBolt\n");
        assert_eq!(
            doc(&a).object(id).unwrap().attributes.name,
            "Bolt",
            "{}",
            last(&a)
        );
        assert_eq!(undo(&a), n0 + 1);
        assert_eq!(a.scene.selected, vec![0], "still selected");
        let home = doc(&a).object(id).unwrap().attributes.layer;
        let other = a
            .history
            .authority
            .as_mut()
            .unwrap()
            .new_layer(narwhal_host_document::Id::NIL)
            .unwrap();
        let name = doc(&a).layer(other).unwrap().name.clone();
        let n1 = undo(&a);
        typed(&mut a, &format!("ChangeLayer\n{name}\n"));
        assert_eq!(
            doc(&a).object(id).unwrap().attributes.layer,
            other,
            "{}",
            last(&a)
        );
        assert_eq!(undo(&a), n1 + 1);
        typed(&mut a, "ChangeToCurrentLayer\n");
        assert_eq!(
            doc(&a).object(id).unwrap().attributes.layer,
            home,
            "{}",
            last(&a)
        );
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).object(id).unwrap().attributes.layer, other);
        typed(&mut a, "SelAll\n");
        typed(&mut a, "ChangeLayer\nNo Such Layer\n");
        assert!(
            last(&a).contains("no layer named \"No Such Layer\""),
            "{}",
            last(&a)
        );
        // A bare name that two sublayers share is refused; the full path is not. (the reference application
        // allows one name under different parents, as an opened file may hold.)
        let au = a.history.authority.as_mut().unwrap();
        let mut t = au.doc.begin("Layer");
        let mut sub = |parent| {
            t.add_layer(narwhal_host_document::Layer {
                id: narwhal_host_document::Id::new_random(),
                name: "Sub".into(),
                parent,
                color: [0, 0, 0, 255],
                visible: true,
                locked: false,
                plot_color: None,
                plot_weight: 0.0,
            })
            .unwrap()
        };
        let child = sub(other);
        sub(home);
        t.commit();
        a.after_layer_edit(Ok(String::new()));
        typed(&mut a, "SelAll\n");
        typed(&mut a, "ChangeLayer\nSub\n");
        assert!(last(&a).contains("names several layers"), "{}", last(&a));
        typed(&mut a, "SelAll\n");
        typed(&mut a, &format!("ChangeLayer\n{name}::Sub\n"));
        assert_eq!(
            doc(&a).object(id).unwrap().attributes.layer,
            child,
            "{}",
            last(&a)
        );
    }

    /// Export writes nothing it cannot carry exactly: lines are not meshes (STL, OBJ), while STEP
    /// carries the line as an exact curve; an unknown format and an empty selection are refused by name.
    #[test]
    fn export_refuses_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let stl = scratch("x.stl");
        typed(&mut a, &format!("Export {}\n", stl.display()));
        // Nothing selected: today's first step asks for the objects.
        assert_eq!(a.prompt(), "Select objects to export:");
        typed(&mut a, "\u{1b}");
        typed(&mut a, "SelAll\n");
        typed(&mut a, &format!("Export {}\n", stl.display()));
        assert!(
            last(&a)
                .contains("STL and OBJ hold meshes, and no solid, surface or mesh was selected"),
            "{}",
            last(&a)
        );
        let step = scratch("x.step");
        typed(&mut a, &format!("Export {}\n", step.display()));
        // STEP carries a curve exactly: one NURBS edge, never sampled points.
        let text = std::fs::read_to_string(&step).unwrap_or_else(|_| last(&a));
        assert!(text.contains("B_SPLINE_CURVE"), "{}", last(&a));
        let obj = scratch("x.obj");
        typed(&mut a, &format!("Export {}\n", obj.display()));
        assert!(last(&a).contains("STL and OBJ hold meshes"), "{}", last(&a));
        assert!(!stl.exists() && !obj.exists());
        let part = scratch("x.3dm");
        typed(&mut a, &format!("Export {}\n", part.display()));
        assert!(last(&a).contains("Exported 1 object(s) to"), "{}", last(&a));
        assert!(part.exists(), "the selection is written as a new .3dm");
        let dxf = scratch("x.dxf");
        typed(&mut a, &format!("Export {}\n", dxf.display()));
        // Native DXF defaults to exact R2018, not the legacy R12 approximation.
        assert!(
            last(&a).starts_with("Exported 1 exact DXF entities to"),
            "{}",
            last(&a)
        );
        assert!(std::fs::read_to_string(&dxf).unwrap().contains("\nLINE\n"));
        let svg = scratch("x.svg");
        a.scene.active = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
        typed(&mut a, &format!("Export {}\n", svg.display()));
        assert!(
            last(&a).starts_with("Exported 1 curve(s) to") && last(&a).contains("at 1:1"),
            "{}",
            last(&a)
        );
        assert!(std::fs::read_to_string(&svg).unwrap().contains("<svg "));
        typed(&mut a, "Import\n");
        assert!(last(&a).contains("Import <path>"), "{}", last(&a));
    }

    #[test]
    fn native_cdr_subset_exports_imports_and_undoes_once() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n15,15,0\n");
        typed(&mut a, "SelAll\n");
        a.scene.active = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
        let path = scratch("native-subset.cdr");
        typed(&mut a, &format!("Export {}\n", path.display()));
        assert!(
            last(&a).contains("as native CorelDRAW v15 (2015/X7 compatible)"),
            "{}",
            last(&a)
        );
        assert!(std::fs::read(&path).unwrap().starts_with(b"PK\x03\x04"));
        let before = doc(&a).object_ids().len();
        typed(&mut a, &format!("Import {}\n", path.display()));
        assert!(
            last(&a).contains("CDR v15 polynomial curve subset"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).object_ids().len(), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).object_ids().len(), before);
        typed(&mut a, "Redo\n");
        assert_eq!(doc(&a).object_ids().len(), before + 1);
    }

    #[test]
    fn native_vector_export_uses_existing_encoders() {
        let mut a = app();
        typed(&mut a, "Line\n1,2,0\n7,5,0\n");
        typed(&mut a, "SelAll\n");
        a.scene.active = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
        for extension in ["svg", "pdf", "ai"] {
            let file = scratch(&format!("native-vector.{extension}"));
            typed(&mut a, &format!("Export {}\n", file.display()));
            assert!(
                last(&a).starts_with("Exported 1 curve(s) to"),
                "{}",
                last(&a)
            );
            let bytes = std::fs::read(file).unwrap();
            assert!(if extension == "svg" {
                bytes.starts_with(b"<?xml")
            } else {
                bytes.starts_with(b"%PDF-")
            });
        }
    }

    #[test]
    fn native_dxf_export_uses_exact_writer() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n1,3,1\n4,-2,2\n6,1,3\n\n");
        typed(&mut a, "SelAll\n");
        let path = scratch("native-exact.dxf");
        typed(&mut a, &format!("Export {}\n", path.display()));
        assert!(last(&a).contains("exact DXF entities"), "{}", last(&a));
        let bytes = std::fs::read_to_string(&path).unwrap();
        assert!(bytes.contains("\nSPLINE\n"));
        assert!(!bytes.contains("\nPOLYLINE\n"));
    }

    /// An exact cylinder exports to STEP with its cylindrical face analytic and imports
    /// back as ONE exact master (volume pi r^2 h), ONE Undo step.
    #[cfg(feature = "exact")]
    #[test]
    fn step_round_trip_is_exact() {
        let mut a = app();
        let recipe = r#"{"kind":"cylinder","radius":2,"height":4}"#;
        let solid = Geometry::Solid(crate::exact::Source::Recipe(recipe.into()));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        typed(&mut a, "SelAll\n");
        let step = scratch("c.step");
        typed(&mut a, &format!("Export {}\n", step.display()));
        let text = std::fs::read_to_string(&step).unwrap_or_else(|_| last(&a));
        assert!(text.contains("CYLINDRICAL_SURFACE"), "{}", last(&a));
        let mut b = app();
        typed(&mut b, &format!("Import {}\n", step.display()));
        assert_eq!(b.scene.doc.objects.len(), 1, "{}", last(&b));
        let id = doc(&b).object_ids()[0];
        let m = doc(&b)
            .object(id)
            .unwrap()
            .master
            .as_ref()
            .expect("a master");
        let v = m.summary["volume"].as_f64().unwrap();
        let want = std::f64::consts::PI * 4.0 * 4.0;
        assert!((v - want).abs() < 1e-6 * want, "volume {v}");
        assert_eq!(m.summary["airtight"], serde_json::Value::Bool(true));
        typed(&mut b, "Undo\n");
        assert_eq!(b.scene.doc.objects.len(), 0);
    }

    #[cfg(feature = "exact")]
    #[test]
    fn recipe_open_preserves_exact_tree_drilled_box() {
        recipe_open_exact_tree_case(0);
    }

    #[cfg(feature = "exact")]
    #[test]
    fn recipe_open_preserves_exact_tree_filleted_box() {
        recipe_open_exact_tree_case(1);
    }

    #[cfg(feature = "exact")]
    fn recipe_open_exact_tree_case(case: usize) {
        use serde_json::json;
        let recipes = [
            (
                json!({"kind":"boolean","op":"DIFFERENCE",
                "a":{"kind":"box","dx":10,"dy":8,"dz":6},
                "b":{"kind":"cylinder","radius":1,"height":8,
                    "xform":[1,0,0,5,0,1,0,4,0,0,1,-1,0,0,0,1]}}),
                json!({"PLANE":6,"CYLINDER":1}),
                Some(480.0 - 6.0 * std::f64::consts::PI),
            ),
            (
                json!({"kind":"fillet","size":1.0,
                "a":{"kind":"box","dx":10,"dy":8,"dz":6}}),
                json!({"PLANE":6,"CYLINDER":12,"SPHERE":8}),
                Some(400.0 + (58.0 / 3.0) * std::f64::consts::PI),
            ),
        ];
        for (tree, faces, volume) in recipes.into_iter().skip(case).take(1) {
            let raw = tree.to_string();
            let mut a = app();
            a.history
                .add(
                    &mut a.scene.doc,
                    Geometry::Solid(crate::exact::Source::Recipe(raw)),
                )
                .unwrap();
            let original = doc(&a).object(doc(&a).object_ids()[0]).unwrap().clone();
            let before = original.master.as_ref().unwrap();
            assert_eq!(before.summary["face_types"], faces);
            if let Some(want) = volume {
                assert!((before.summary["volume"].as_f64().unwrap() - want).abs() < 1e-8);
            }
            for ext in ["3dm", "narwhal"] {
                let path = scratch(&format!("exact-tree.{ext}"));
                typed(&mut a, &format!("SaveAs {}\n", path.display()));
                // RT-07: a .3dm is an interchange copy, a .narwhal the document's own file.
                let said = if ext == "3dm" { "Exported" } else { "Saved" };
                assert!(last(&a).starts_with(said), "{}", last(&a));
                let disk = if ext == "3dm" {
                    let raw_disk = narwhal_host_document::Document::open_3dm(&path).unwrap();
                    assert!(
                        raw_disk.object(original.id).unwrap().master.is_none(),
                        "must qualify actual recipe rebuild, not a carried master"
                    );
                    raw_disk
                } else {
                    narwhal_host_document::Document::open_narwhal(&path).unwrap()
                };
                let mut b = app();
                typed(&mut b, &format!("Open {}\n", path.display()));
                let loaded = doc(&b).object(original.id).expect("UUID survives Open");
                assert_eq!(loaded.id, original.id);
                assert_eq!(
                    loaded.geometry,
                    disk.object(original.id).unwrap().geometry,
                    "load preserves the on-disk archive"
                );
                let mut expected_attrs = original.attributes.clone();
                expected_attrs.base = loaded.attributes.base.clone();
                // MEASURED today's Open (model.assign_app_names): an unnamed
                // polysurface is shown as Polysurface1; the file keeps its own name.
                if original.attributes.name.is_empty() {
                    expected_attrs.name = "Polysurface1".into();
                }
                assert_eq!(loaded.attributes, expected_attrs);
                assert_eq!(
                    loaded.geometry.recipe(),
                    original.geometry.recipe(),
                    "recipe survives exactly"
                );
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(loaded.geometry.recipe().unwrap())
                        .unwrap(),
                    tree
                );
                let master = loaded
                    .master
                    .as_ref()
                    .expect("Open restores an exact master");
                assert_eq!(master.summary["face_types"], faces);
                assert_eq!(master.summary["airtight"], true);
                assert!(
                    (master.summary["volume"].as_f64().unwrap()
                        - before.summary["volume"].as_f64().unwrap())
                    .abs()
                        < 1e-8
                );
                assert_eq!(master.bintools, before.bintools);
                assert_eq!(master.sha256, before.sha256);
                assert!(!doc(&b).is_modified());
                assert_eq!(doc(&b).undo_count(), 0);
                assert_eq!(doc(&b).redo_count(), 0);
                typed(&mut b, "Line\n20,0,0\n21,0,0\n");
                assert_eq!(doc(&b).undo_count(), 1);
                typed(&mut b, "Undo\n");
                assert_eq!(doc(&b).object_ids(), &[original.id]);
                assert_eq!(
                    doc(&b)
                        .object(original.id)
                        .unwrap()
                        .master
                        .as_ref()
                        .unwrap()
                        .bintools,
                    before.bintools
                );
                assert!(!doc(&b).can_undo(), "no parallel load/history step");
                typed(&mut b, "Redo\n");
                assert_eq!(doc(&b).object_ids().len(), 2);
            }
        }
    }

    #[cfg(feature = "exact")]
    #[test]
    fn recipe_open_names_missing_and_invalid_masters() {
        use narwhal_host_document as hd;
        let mut a = app();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"fillet","size":1.0,"a":{"kind":"box","dx":10,"dy":8,"dz":6}}"#
                        .into(),
                )),
            )
            .unwrap();
        let file = scratch("refusal-source.3dm");
        typed(&mut a, &format!("Save {}\n", file.display()));
        for (label, recipe, reason) in [
            ("missing-recipe", None, "it has no recipe"),
            (
                "invalid-recipe",
                Some(r#"{"kind":"nonsense"}"#),
                "recipe does not replay",
            ),
        ] {
            let mut d = hd::Document::open_3dm(&file).unwrap();
            let id = d.object_ids()[0];
            let mut changed = d
                .with_geometry_user_string(id, hd::RECIPE_KEY, recipe)
                .unwrap();
            changed.attributes.name = label.into();
            let mut t = d.begin("fixture");
            t.replace_object(changed).unwrap();
            t.commit();
            let path = scratch(&format!("{label}.3dm"));
            d.save_3dm(&path).unwrap();
            let archived = hd::Document::open_3dm(&path)
                .unwrap()
                .object(id)
                .unwrap()
                .clone();
            let mut b = app();
            typed(&mut b, &format!("Open {}\n", path.display()));
            let o = doc(&b).object(id).expect("legacy archive retained");
            assert_eq!(o.geometry, archived.geometry);
            assert_eq!(o.attributes, archived.attributes);
            if recipe.is_none() {
                // bridge.rehydrate_document: a recorded master with no recipe falls back
                // to adoption from the object's own exact faces -- restored, not lost.
                let m = o.master.as_ref().expect("adopted from its own faces");
                assert!(
                    m.summary["face_types"].get("PLANE").is_some(),
                    "{:?}",
                    m.summary
                );
                assert!(
                    !b.hud
                        .cmd
                        .transcript()
                        .iter()
                        .any(|l| l.contains("without an exact master")),
                    "{:?}",
                    b.hud.cmd.transcript()
                );
                let _ = reason;
            } else {
                assert!(o.master.is_none(), "no fabricated/faceted exact master");
                let said = b
                    .hud
                    .cmd
                    .transcript()
                    .iter()
                    .find(|line| line.contains("without an exact master"))
                    .expect("named refusal line");
                assert!(
                    said.contains(label)
                        && said.contains(reason)
                        && said.contains("without an exact master"),
                    "{said}"
                );
            }
            assert!(!doc(&b).is_modified() && !doc(&b).can_undo());
        }
    }

    #[cfg(feature = "exact")]
    #[test]
    fn recipe_open_unresolved_reference_is_named_and_cannot_be_saved() {
        use narwhal_host_document as hd;
        let mut a = app();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":3,"dy":4,"dz":5}"#.into(),
                )),
            )
            .unwrap();
        let path = scratch("unresolved-source.3dm");
        typed(&mut a, &format!("Save {}\n", path.display()));
        let mut d = hd::Document::open_3dm(&path).unwrap();
        let id = d.object_ids()[0];
        let mut o = d.with_geometry_user_string(id, hd::RECIPE_KEY, Some(
            r#"{"kind":"native_master_ref","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}"#
        )).unwrap();
        o.attributes.name = "unresolved-reference".into();
        let mut tx = d.begin("historical unresolved reference");
        tx.replace_object(o).unwrap();
        tx.commit();
        let before = d.object(id).unwrap().clone();
        let count = d.undo_count();
        let reports = d.restore_masters(|_| panic!("unresolved ref must not reach recipe replay"));
        assert_eq!(d.object(id).unwrap(), &before);
        assert_eq!(d.undo_count(), count);
        assert_eq!(reports.len(), 1);
        assert!(
            reports[0].contains("unresolved-reference")
                && reports[0].contains("0123456789abcdef is not in this file"),
            "{reports:?}"
        );
        let rejected = scratch("unresolved-output.3dm");
        let err = d.save_3dm(&rejected).unwrap_err();
        assert!(err.message().contains("cannot be resolved"), "{err}");
        assert!(!rejected.exists());
    }

    #[cfg(feature = "exact")]
    #[test]
    fn recipe_open_preserves_untagged_historical_document_geometry() {
        use narwhal_host_document as hd;
        let path = scratch("historical.3dm");
        hd::testing::write_fixture(&path).unwrap();
        let disk = hd::Document::open_3dm(&path).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", path.display()));
        assert_eq!(doc(&a).object_ids(), disk.object_ids());
        for id in disk.object_ids() {
            // Today's Open: geometry exactly as the file has it; an unnamed object gets
            // an app name; a plain brep/extrusion is adopted as an exact master.
            let (got, want) = (doc(&a).object(*id).unwrap(), disk.object(*id).unwrap());
            assert_eq!(got.geometry, want.geometry);
            let mut attrs = want.attributes.clone();
            if attrs.name.is_empty() {
                assert!(!got.attributes.name.is_empty(), "{id:?} is named on open");
                attrs.name = got.attributes.name.clone();
            }
            assert_eq!(got.attributes, attrs);
            if want.master.is_none()
                && matches!(want.geometry.class.as_str(), "ON_Brep" | "ON_Extrusion")
                && want.geometry.user_string(hd::MASTER_KEY).is_none()
                && want.geometry.recipe().is_none()
                && got.master.is_none()
            {
                assert_eq!(
                    want.geometry.user_string(hd::DOCUMENT_FORM_KEY),
                    Some("triangulated"),
                    "{id:?}: only a triangulated stand-in is left without a master: {:?}",
                    a.hud.cmd.transcript()
                );
            }
        }
        assert!(!doc(&a).is_modified() && !doc(&a).can_undo());
        let expected_missing = disk
            .object_ids()
            .iter()
            .filter(|id| {
                disk.object(**id)
                    .unwrap()
                    .geometry
                    .user_string(hd::MASTER_KEY)
                    .is_some()
            })
            .count();
        assert_eq!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .filter(|line| line.contains("without an exact master"))
                .count(),
            expected_missing
        );
        let saved = scratch("historical-again.3dm");
        typed(&mut a, &format!("SaveAs {}\n", saved.display()));
        let mut b = app();
        typed(&mut b, &format!("Open {}\n", saved.display()));
        assert_eq!(doc(&b).object_ids(), disk.object_ids());
        for id in disk.object_ids() {
            let loaded = doc(&b).object(*id).unwrap();
            let source = disk.object(*id).unwrap();
            assert_eq!(loaded.geometry, source.geometry);
            assert_eq!(loaded.attributes.name, source.attributes.name);
        }
    }

    /// #1138: a .3dm keeps only the recipe, so Open replays it (the app's
    /// rehydrate_document): a filleted box reopens with an exact master, exports STEP with
    /// its analytic fillet faces, and exports STL/OBJ from the master. Opening records no
    /// Undo step and leaves the document unmodified. A recipe that does not replay keeps
    /// the brep and is reported by name.
    #[cfg(feature = "exact")]
    #[test]
    fn open_3dm_replays_recipes_into_masters() {
        let mut a = app();
        let recipe = r#"{"kind":"fillet","size":1.0,"a":{"kind":"box","dx":10,"dy":8,"dz":6}}"#;
        let solid = Geometry::Solid(crate::exact::Source::Recipe(recipe.into()));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        let file = scratch("fillet.3dm");
        typed(&mut a, &format!("Save {}\n", file.display()));
        // RT-07: a .3dm is always an interchange copy (written exactly as a save).
        assert!(last(&a).starts_with("Exported"), "{}", last(&a));

        let mut b = app();
        typed(&mut b, &format!("Open {}\n", file.display()));
        assert_eq!(b.scene.doc.objects.len(), 1, "{}", last(&b));
        let d = doc(&b);
        let m = d.object(d.object_ids()[0]).unwrap().master.as_ref();
        let m = m.expect("Open rebuilt the exact master from the recipe");
        assert_eq!(m.summary["airtight"], serde_json::Value::Bool(true));
        assert!(!d.is_modified() && !d.can_undo(), "Open is not an edit");
        typed(&mut b, "SelAll\n");
        let step = scratch("fillet.step");
        typed(&mut b, &format!("Export {}\n", step.display()));
        let text = std::fs::read_to_string(&step).unwrap_or_else(|_| last(&b));
        assert!(
            text.contains("CYLINDRICAL_SURFACE") && text.contains("SPHERICAL_SURFACE"),
            "{}",
            last(&b)
        );
        for ext in ["stl", "obj"] {
            let mesh = scratch(&format!("fillet.{ext}"));
            typed(&mut b, &format!("Export {}\n", mesh.display()));
            assert!(mesh.exists(), "{ext}: {}", last(&b));
        }

        // An invalid recipe: the object stays, without a master, and Open names it.
        let mut hdoc = narwhal_host_document::Document::open_3dm(&file).unwrap();
        let id = hdoc.object_ids()[0];
        let broken = hdoc
            .with_geometry_user_string(
                id,
                narwhal_host_document::RECIPE_KEY,
                Some(r#"{"kind":"nonsense"}"#),
            )
            .unwrap();
        let mut t = hdoc.begin("x");
        t.replace_object(broken).unwrap();
        t.commit();
        let bad = scratch("bad.3dm");
        hdoc.save_3dm(&bad).unwrap();
        let mut c = app();
        typed(&mut c, &format!("Open {}\n", bad.display()));
        assert_eq!(c.scene.doc.objects.len(), 1);
        let d = doc(&c);
        assert!(d.object(d.object_ids()[0]).unwrap().master.is_none());
        let said = c.hud.cmd.transcript().join("\n");
        assert!(
            said.contains("keeps its brep without an exact master"),
            "{said}"
        );
    }
}

#[cfg(test)]
mod shift_ortho {
    use super::tests::{four_views, typed};
    use crate::snap;

    fn line_end(shift: bool, ortho: bool) -> [f64; 3] {
        let mut a = four_views();
        a.scene.active = 0;
        if a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        if a.hud.flag("grid_snap") {
            a.hud.toggle("grid_snap");
        }
        if a.hud.flag("ortho") != ortho {
            a.hud.toggle("ortho");
        }
        typed(&mut a, "Line\n0,0,0\n");
        let (x, y) = snap::project(&a.scene.views[0].camera, [5.0, 1.0, 0.0]).unwrap();
        a.shift = shift;
        a.cursor(x, y);
        a.click(x, y);
        a.shift = false;
        let c = match &a.scene.doc.objects.last().expect("a line").geometry {
            crate::document::Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        };
        // Homogeneous [x*w, y*w, z*w, w]; a line's weights are 1.
        let n = c.cvs.len();
        [c.cvs[n - 4], c.cvs[n - 3], c.cvs[n - 2]]
    }

    /// Shift held at a point prompt inverts Ortho for that pick.
    #[test]
    fn shift_inverts_ortho_at_a_point_prompt() {
        let free = line_end(false, false);
        assert!((free[1] - 1.0).abs() < 1e-6, "free pick {free:?}");
        let held = line_end(true, false);
        assert!(
            held[1].abs() < 1e-9 && (held[0] - 5.0).abs() < 1e-6,
            "{held:?}"
        );
        let on = line_end(false, true);
        assert!(on[1].abs() < 1e-9, "ortho on {on:?}");
        let off = line_end(true, true);
        assert!((off[1] - 1.0).abs() < 1e-6, "shift releases ortho {off:?}");
    }
}

#[cfg(test)]
mod preferences {
    use super::tests::{app, typed};

    /// An unwritable preferences file is reported once per session, not on every
    /// event (run6 realenv/prefs_unwritable showed it ~25 times over real feedback).
    #[test]
    fn unwritable_prefs_warn_once() {
        let dir = std::env::temp_dir().join(format!("nh-app-prefs-ro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // A directory where the file belongs: every write fails, even as root.
        let f = dir.join("preferences.json");
        std::fs::create_dir_all(&f).unwrap();
        let mut a = app();
        a.load_prefs(f.clone());
        for _ in 0..4 {
            a.hud.toggle("ortho");
            typed(&mut a, "\u{1b}");
            a.wait_for_prefs_writer();
            typed(&mut a, "\u{1b}");
        }
        let said = a.hud.cmd.transcript().join("\n");
        let n = said.matches("could not be written").count();
        assert_eq!(n, 1, "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A real session's settings live in the preferences file: changes are written
    /// back (other keys kept) and the next session starts with them.
    #[test]
    fn settings_persist_between_sessions() {
        let dir = std::env::temp_dir().join(format!("nh-app-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("preferences.json");
        std::fs::write(&f, br#"{"theme":"dark","gumball":false}"#).unwrap();
        let mut a = app();
        assert!(a.hud.flag("gumball"));
        a.load_prefs(f.clone());
        assert!(!a.hud.flag("gumball"), "the saved setting applies");
        a.hud.toggle("ortho");
        a.osnap.set(narwhal_host_snaps::Mode::Near, true);
        // The next update writes the change (no explicit save needed).
        typed(&mut a, "\u{1b}");
        a.wait_for_prefs_writer();
        let text = std::fs::read_to_string(&f).unwrap();
        let data: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(data["ortho"], true, "{text}");
        assert_eq!(data["theme"], "dark", "{text}");
        a.save_prefs().unwrap();
        let mut b = app();
        b.load_prefs(f.clone());
        assert!(b.hud.flag("ortho"));
        assert!(!b.hud.flag("gumball"));
        assert!(b.osnap.enabled.contains(narwhal_host_snaps::Mode::Near));
        // The open dock panel is restored on restart; an unknown name opens Layers.
        use narwhal_host_chrome::DockTab;
        assert_eq!(b.hud.chrome_state.dock_tab, DockTab::Layers);
        b.hud.chrome_state.dock_tab = DockTab::Library;
        b.save_prefs().unwrap();
        let mut d = app();
        d.load_prefs(f.clone());
        assert_eq!(d.hud.chrome_state.dock_tab, DockTab::Library, "restored");
        let text = std::fs::read_to_string(&f).unwrap();
        std::fs::write(&f, text.replace("\"Library\"", "\"Bogus\"")).unwrap();
        let mut e = app();
        e.load_prefs(f.clone());
        assert_eq!(
            e.hud.chrome_state.dock_tab,
            DockTab::Layers,
            "unknown: Layers"
        );
        // A closed dock stays closed on restart.
        e.hud.chrome_state.dock_open = false;
        e.save_prefs().unwrap();
        let mut g = app();
        g.load_prefs(f.clone());
        assert!(!g.hud.chrome_state.dock_open, "closed dock restored");
        // Without a preferences file (tests, headless) nothing is written.
        let mut c = app();
        c.hud.toggle("ortho");
        c.save_prefs().unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #1144 acceptance 2: a corrupt preferences file starts the session on the
    /// defaults with a warning (never a crash), keeps the corrupt bytes aside, and the
    /// next change writes a good file again.
    #[test]
    fn a_corrupt_preferences_file_falls_back_to_defaults_with_a_warning() {
        let dir = std::env::temp_dir().join(format!("nh-app-badprefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("preferences.json");
        for bad in [&b"{\"ortho\": true, oops"[..], b"[true]", b"\xff\xfe"] {
            std::fs::write(&f, bad).unwrap();
            let mut a = app();
            a.hud.toggle("ortho");
            a.load_prefs(f.clone());
            assert!(!a.hud.flag("ortho"), "defaults");
            assert!(a.hud.flag("gumball"), "defaults");
            let said = a.hud.cmd.transcript().join("\n");
            assert!(
                said.contains("is corrupt") && said.contains("using defaults"),
                "{said}"
            );
            let mut kept = f.clone().into_os_string();
            kept.push(".corrupt");
            assert_eq!(std::fs::read(&kept).unwrap(), bad, "kept aside");
            a.hud.toggle("grid_snap");
            a.save_prefs().unwrap();
            let mut b = app();
            b.load_prefs(f.clone());
            assert!(b.hud.flag("grid_snap"), "the next change is kept");
            assert!(
                !b.hud.cmd.transcript().join("\n").contains("corrupt"),
                "good again"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod view_preferences {
    use super::tests::mono;
    use super::*;
    use crate::document::Document;
    use narwhal_host_chrome::content::MenuRow;
    use narwhal_host_chrome::Target;
    use narwhal_ui_core::theme::ThemeId;

    /// View > Theme, Interface Scale and Show Unavailable clicked through the real
    /// chrome: each applies at once (theme of every paint, chrome scale, hidden
    /// tools) and is saved under today's shared keys, which the next session reads.
    #[test]
    fn view_menu_preferences_apply_live_and_persist() {
        crate::ui::TEST_THEME.with(|c| c.set(Some(ThemeId::Light)));
        let dir = std::env::temp_dir().join(format!("nh-view-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("preferences.json");
        std::fs::write(&f, br#"{"gumball":false}"#).unwrap();
        let (w, h) = (1920u32, 1048u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.hud.follow_interface_scale = true;
        a.enable_chrome().unwrap();
        a.load_prefs(f.clone());
        a.resize(w, h);
        let at = |a: &App, t: &Target| {
            let q = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(t)
                .unwrap_or_else(|| panic!("{t:?} not drawn"));
            ((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0)
        };
        // The host's pointer route (main.rs hands window presses to `chrome_input`).
        let press = |a: &mut App, x: f64, y: f64| {
            a.chrome_input(ChromeInput::PointerDown {
                x,
                y,
                button: narwhal_host_chrome::PointerButton::Left,
            });
        };
        // Opens View > `sub` (None: the row itself) and clicks row `pick`.
        let choose = |a: &mut App, row: usize, pick: Option<usize>| {
            let view = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .menus()
                .iter()
                .position(|(t, _)| t == "View")
                .unwrap();
            a.hud.encode(w, h, &mut mono).unwrap();
            let (x, y) = at(a, &Target::MenuTitle(view));
            press(a, x, y);
            a.hud.encode(w, h, &mut mono).unwrap();
            let (x, y) = at(a, &Target::MenuRow(vec![view, row]));
            press(a, x, y);
            if let Some(k) = pick {
                a.hud.encode(w, h, &mut mono).unwrap();
                let (x, y) = at(a, &Target::MenuRow(vec![view, row, k]));
                press(a, x, y);
            }
            a.hud.encode(w, h, &mut mono).unwrap();
        };
        let sep = {
            let c = a.hud.chrome.as_ref().unwrap();
            let rows = &c.menus().iter().find(|(t, _)| t == "View").unwrap().1;
            rows.iter().position(|r| *r == MenuRow::Separator).unwrap()
        };
        let saved = || -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap()
        };
        assert_eq!(a.hud.chrome_state.scale, 1.0, "Automatic at 1920 x 1048");

        choose(&mut a, sep + 1, Some(1));
        assert_eq!(crate::ui::theme(), ThemeId::Dark, "Dark applies at once");
        assert_eq!(a.hud.chrome_state.theme, ThemeId::Dark);
        assert_eq!(saved()["theme"], "dark");
        assert_eq!(saved()["gumball"], false, "other keys kept");

        choose(&mut a, sep + 2, Some(6)); // 150%
        assert_eq!(a.hud.chrome_state.scale, 1.5, "the scale applies at once");
        assert_eq!(saved()["interface_scale"], 150);
        let v = narwhal_host_chrome::Chrome::regions(w, h, 1.5).viewport;
        assert_eq!(
            // The panes stand PANE_GAP (unscaled) inside the viewport region.
            a.scene.area[0],
            v[0] + crate::viewchrome::PANE_GAP,
            "viewports re-laid for the new chrome"
        );

        let all = a.hud.chrome.as_ref().unwrap().toolbar_tabs()[0].1.len();
        choose(&mut a, sep + 5, None);
        assert!(!a.hud.show_unavailable);
        assert_eq!(saved()["show_unavailable"], false);
        let c = a.hud.chrome.as_ref().unwrap();
        assert!(
            c.toolbar_tabs()[0].1.len() < all,
            "unavailable tools hidden"
        );

        // The next session starts with all three.
        crate::ui::TEST_THEME.with(|c| c.set(Some(ThemeId::Light)));
        let mut b = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        b.hud.follow_interface_scale = true;
        b.enable_chrome().unwrap();
        b.load_prefs(f.clone());
        b.resize(w, h);
        assert_eq!(b.hud.chrome_state.scale, 1.5);
        assert!(!b.hud.show_unavailable);
        assert!(!b.hud.chrome.as_ref().unwrap().show_unavailable());
        assert_eq!(
            crate::ui::resolve_theme(None, saved()["theme"].as_str()),
            ThemeId::Dark,
            "the saved theme is what the next start resolves"
        );
        crate::ui::TEST_THEME.with(|c| c.set(None));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Mean luminance of the RECT records of an encoded draw list, weighted by area
    /// (draw-list ABI: 32-byte header, 48-byte records `op | font | offset | count |
    /// f32[8]`, op 3 RECT = x0 y0 x1 y1 RGBA): the painted chrome's overall tone.
    fn painted_luminance(bytes: &[u8]) -> f64 {
        let u = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let f = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as f64;
        let (mut sum, mut area) = (0.0, 0.0);
        for k in 0..u(8) as usize {
            let r = 32 + 48 * k;
            if u(r) != 3 {
                continue;
            }
            let a = ((f(r + 24) - f(r + 16)) * (f(r + 28) - f(r + 20))).abs() * f(r + 44);
            sum += a * (0.2126 * f(r + 32) + 0.7152 * f(r + 36) + 0.0722 * f(r + 40));
            area += a;
        }
        sum / area
    }

    /// Bug report (gate 74, still open after the menu-aim fix): View > Theme > Dark
    /// "does nothing". At Automatic 130 % (a 2560 x 1384 window) the Theme submenu
    /// drops over the command box, and the command line took the press before the
    /// open menu. Driven through the window's pointer route (motion, button down,
    /// button up) in the reported order; asserts the painted chrome changes tone.
    /// Which Theme row lies over the command box depends on how many rows the View
    /// menu has above Theme, so the test takes the row that does (Dark or Light) and
    /// starts from the other theme.
    #[test]
    fn theme_dark_over_the_command_box_switches_the_painted_chrome() {
        let (w, h) = (2560u32, 1384u32);
        let at = |a: &mut App, t: &Target| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(t);
            let q = q.unwrap_or_else(|| panic!("{t:?} not drawn"));
            ((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0)
        };
        let click = |a: &mut App, (x, y): (f64, f64)| {
            a.cursor(x, y);
            a.pointer_pressed();
            a.press_with(x, y, false, false);
            a.release(x, y);
        };
        let open = |from: ThemeId, row: usize| {
            crate::ui::TEST_THEME.with(|c| c.set(Some(from)));
            let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
            a.width = w;
            a.hud.follow_interface_scale = true;
            // The standard layout puts a Theme row over the command box; the compact
            // default (#1815) moves the box clear of the Theme rows.
            a.hud.chrome_state.compact = false;
            a.hud.chrome_state.toolbar_labels = true;
            a.enable_chrome().unwrap();
            a.resize(w, h);
            assert!(
                a.hud.chrome_state.scale > 1.2,
                "Automatic scales a 2560 window"
            );
            let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
            let view = menus.iter().position(|(t, _)| t == "View").unwrap();
            let theme_row = menus[view]
                .1
                .iter()
                .position(|r| r.label() == "Theme")
                .expect("View has a Theme submenu");
            let before = painted_luminance(&a.hud.encode(w, h, &mut mono).unwrap());
            let title = at(&mut a, &Target::MenuTitle(view));
            click(&mut a, title);
            let theme = at(&mut a, &Target::MenuRow(vec![view, theme_row]));
            a.cursor(theme.0, theme.1);
            let pick = at(&mut a, &Target::MenuRow(vec![view, theme_row, row]));
            let over = a.hud.command_pointer(pick.0, pick.1, h, false);
            a.hud.cmd.pointer_release();
            (a, before, theme, pick, over)
        };
        // Theme rows: 0 Light, 1 Dark.
        let (target, from, row) = [
            (ThemeId::Dark, ThemeId::Light, 1),
            (ThemeId::Light, ThemeId::Dark, 0),
        ]
        .into_iter()
        .find(|&(_, from, row)| open(from, row).4)
        .expect("a Theme row must lie over the command box to test anything");
        let (mut a, before, theme, pick, _) = open(from, row);
        for k in 1..=12 {
            let t = k as f64 / 12.0;
            a.cursor(
                theme.0 + (pick.0 - theme.0) * t,
                theme.1 + (pick.1 - theme.1) * t,
            );
        }
        click(&mut a, pick);
        assert_eq!(crate::ui::theme(), target, "{target:?} applied");
        let now = painted_luminance(&a.hud.encode(w, h, &mut mono).unwrap());
        let (light, dark) = if target == ThemeId::Dark {
            (before, now)
        } else {
            (now, before)
        };
        assert!(
            light > 0.5 && dark < 0.35,
            "painted chrome tone light {light:.3}, dark {dark:.3}"
        );
        crate::ui::TEST_THEME.with(|c| c.set(None));
    }
}

#[cfg(test)]
mod host_gaps {
    #[cfg(feature = "exact")]
    use super::tests::last;
    use super::tests::{app, typed};
    use crate::authority as au;
    use narwhal_host_document as hd;

    fn fixture(label: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("nh-gaps-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("fixture.3dm");
        hd::testing::write_fixture(&f).unwrap();
        (dir, f)
    }

    fn tag(t: u8) -> hd::Id {
        let mut b = [0u8; 16];
        b[15] = t;
        hd::Id(b)
    }

    /// #1302 end to end through the app: legacy and mixed documents (curves, a surface,
    /// exact solids with recipes, a brep whose master is missing, a mesh, a point cloud,
    /// an extrusion, a point; blocks, annotations, hidden and locked objects; files the
    /// app wrote) open, save and reopen record for record; Move on one exact solid changes
    /// ONLY that object's record; and the objects the host cannot draw are reported by
    /// name, never omitted.
    #[test]
    #[cfg(feature = "exact")]
    fn mixed_documents_round_trip_and_an_edit_changes_only_its_object() {
        let (dir, f) = fixture("mixed");
        let structures = dir.join("structures.3dm");
        hd::testing::write_structures_fixture(&structures).unwrap();
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../host_document/tests/fixtures");
        let mut files = vec![f.clone(), structures];
        for sub in [
            "dxf_import/mixed.app.3dm",
            "vector_import/mixed_svg.app.3dm",
        ] {
            files.push(repo.join(sub));
        }
        for (k, src) in files.iter().enumerate() {
            let mut a = app();
            typed(&mut a, &format!("Open {}\n", src.display()));
            let held = a.history.authority.as_ref().unwrap().doc.object_ids().len();
            assert!(held > 0, "{}: {:?}", src.display(), a.hud.cmd.transcript());
            let out = dir.join(format!("out{k}.3dm"));
            typed(&mut a, &format!("SaveAs {}\n", out.display()));
            // RT-07: a .3dm is always an interchange copy.
            assert!(
                last(&a).starts_with("Exported "),
                "{}: {}",
                src.display(),
                last(&a)
            );
            assert_eq!(
                hd::testing::records(src).unwrap().tables,
                hd::testing::records(&out).unwrap().tables,
                "{}: an unedited save changes records",
                src.display()
            );
            let again = hd::Document::open_3dm(&out).unwrap();
            assert_eq!(again.object_ids().len(), held, "{}", src.display());
        }

        // The fixture's cylinder recipe is not one geometry_core replays: Move refuses it
        // by name and nothing changes. Add an exact recipe box, save, reopen, move the
        // box: only its record changes, and it stays exact.
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", f.display()));
        let cyl = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == tag(4).0)
            .expect("the cylinder is drawn")
            .id_string();
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, &format!("Move\n{cyl}\n\n0,0,0\n5,0,0\n"));
        assert!(last(&a).contains("does not replay"), "{}", last(&a));
        assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), n);
        let bx = a
            .history
            .add(
                &mut a.scene.doc,
                crate::document::Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#.into(),
                )),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let base = dir.join("base.3dm");
        typed(&mut a, &format!("SaveAs {}\n", base.display()));
        // RT-07: a .3dm is always an interchange copy.
        assert!(last(&a).starts_with("Exported "), "{}", last(&a));
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", base.display()));
        typed(&mut a, &format!("Move\n{bx}\n\n0,0,0\n5,0,0\n"));
        let out = dir.join("moved.3dm");
        typed(&mut a, &format!("SaveAs {}\n", out.display()));
        assert!(last(&a).starts_with("Exported "), "{}", last(&a));
        let (before, after) = (
            hd::testing::records(&base).unwrap().tables,
            hd::testing::records(&out).unwrap().tables,
        );
        assert_eq!(before.len(), after.len());
        let changed: Vec<_> = before
            .iter()
            .filter(|(key, v)| after.get(key) != Some(v))
            .map(|(key, _)| key.1.to_uuid_string())
            .collect();
        assert_eq!(
            changed,
            std::slice::from_ref(&bx),
            "only the moved object: {:?}",
            a.hud.cmd.transcript()
        );
        let mut doc = hd::Document::open_3dm(&out).unwrap();
        doc.restore_masters(crate::exact::replay);
        let id = *doc
            .object_ids()
            .iter()
            .find(|i| i.to_uuid_string() == bx)
            .unwrap();
        let m = doc.object(id).unwrap().master.clone().expect("still exact");
        assert_eq!(m.summary["face_types"], serde_json::json!({"PLANE": 6}));
        assert_eq!(m.summary["bounds"][0].as_f64(), Some(5.0));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The fixture's point cloud is drawn now (its two points, exactly), so Open reports
    /// nothing undrawn; the report itself names objects by count, class and name.
    #[test]
    fn undrawn_objects_are_reported_by_class_and_name() {
        let (dir, f) = fixture("undrawn");
        let mut a = app();
        let _ = au::take_undrawn();
        typed(&mut a, &format!("Open {}\n", f.display()));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(!t.contains("Not drawn"), "{t}");
        assert!(
            a.scene.doc.objects.iter().any(|o| o.geometry
                == crate::document::Geometry::Points(vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]])),
            "the point cloud is drawn: {t}"
        );
        assert!(au::take_undrawn().is_empty(), "reported once");
        let m = au::undrawn_message(&[("ON_PointCloud".into(), vec!["\"cloud\"".into()])]).unwrap();
        assert!(m.contains("1 ON_PointCloud (\"cloud\")"), "by name: {m}");
        // Unnamed objects are named by id; past five of a class the rest are counted.
        let ids: Vec<String> = (0..7).map(|k| format!("id{k}")).collect();
        let m = au::undrawn_message(&[("ON_Hatch".into(), ids)]).unwrap();
        assert!(
            m.ends_with(": 7 ON_Hatch (id0, id1, id2, id3, id4, 2 more)"),
            "{m}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// An object tagged exact whose master is missing: What says so and how to keep it;
    /// a .narwhal save refuses it and offers the .3dm path.
    #[test]
    fn a_missing_master_has_a_way_out() {
        let (dir, f) = fixture("missing");
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", f.display()));
        let what = a.history.authority.as_ref().unwrap().what(tag(5)).unwrap();
        assert!(what.contains("exact master is missing"), "{what}");
        assert!(what.contains("SaveAs a .3dm"), "{what}");
        let out = dir.join("out.narwhal");
        typed(&mut a, &format!("SaveAs {}\n", out.display()));
        let t = a.hud.cmd.transcript().join("\n");
        let want = format!("type SaveAs {} to keep it", dir.join("out.3dm").display());
        assert!(t.contains(&want), "{t}");
        assert!(!out.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The .3dm refusal of a display-triangles-only solid offers the .narwhal path.
    #[test]
    fn the_3dm_refusal_offers_narwhal() {
        let p = std::path::Path::new("/d/m.3dm");
        let e =
            "refused: box has no exact .3dm form, only display triangles (x); save it as .narwhal";
        assert_eq!(
            au::save_hint(e, p),
            format!("{e}. To keep the exact solid, type: SaveAs /d/m.narwhal")
        );
        assert_eq!(au::save_hint("disk full", p), "disk full");
    }

    /// A master wins over a recipe: a recipe that rebuilds the master draws as the
    /// recipe (the edit commands compose it); one that would build something else loses
    /// and the master is drawn.
    #[cfg(feature = "exact")]
    #[test]
    fn the_master_wins_over_the_recipe() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n1\n2\n");
        let au_doc = &mut a.history.authority.as_mut().unwrap().doc;
        let id = au_doc.object_ids()[0];
        assert!(matches!(
            au::display_of(au_doc, id).unwrap(),
            Some(crate::document::Geometry::Solid(
                crate::exact::Source::Recipe(_)
            ))
        ));
        let other = crate::exact::replay(r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#).unwrap();
        let mut o = au_doc.object(id).unwrap().clone();
        assert!(o.geometry.recipe().is_some());
        o.master = Some(hd::Master::measure(other.clone().into()).unwrap());
        let mut t = au_doc.begin("m");
        t.replace_object(o).unwrap();
        t.commit();
        match au::display_of(au_doc, id).unwrap() {
            Some(crate::document::Geometry::Solid(crate::exact::Source::Master(b))) => {
                assert_eq!(b, other)
            }
            g => panic!("not the master: {g:?}"),
        }
    }

    /// Timing (run by hand with --ignored --nocapture): decoding a 200-solid document
    /// for display, twice (the second decode is what every refresh pays).
    #[cfg(feature = "exact")]
    #[test]
    #[ignore]
    fn decode_200_solids_timing() {
        let mut a = app();
        for k in 0..200 {
            typed(&mut a, &format!("Cylinder\n{},0,0\n1\n2\n", 3 * k));
        }
        let d = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(d.object_ids().len(), 200);
        for pass in 1..=2 {
            let t = std::time::Instant::now();
            au::display_cache(d).unwrap();
            eprintln!("TIMING pass {pass}: {:?}", t.elapsed());
        }
    }

    /// The recipe-vs-master check replays once per (master, recipe), not per decode.
    #[cfg(feature = "exact")]
    #[test]
    fn the_rebuild_check_replays_once_per_change() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n1\n2\n");
        let d = &a.history.authority.as_ref().unwrap().doc;
        let before = au::REPLAYS.with(|n| n.get());
        for _ in 0..3 {
            au::display_cache(d).unwrap();
        }
        assert!(au::REPLAYS.with(|n| n.get()) - before <= 1);
    }

    /// A legacy triangulated stand-in with no master is labelled faceted legacy geometry.
    #[cfg(feature = "exact")]
    #[test]
    fn legacy_stand_ins_are_labelled_faceted() {
        let (dir, f) = fixture("legacy");
        let mut doc = hd::Document::open_3dm(&f).unwrap();
        let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":2,"height":4}"#).unwrap();
        let layer = doc.current_layer();
        let mut o = hd::testing::object_from_master_triangulated(
            &doc,
            hd::Master::measure(bytes.into()).unwrap(),
            layer,
            None,
        )
        .unwrap();
        o.master = None;
        let id = o.id;
        let mut t = doc.begin("legacy");
        t.add_object(o).unwrap();
        t.commit();
        let a = au::Authority::from_document(doc);
        let what = a.what(id).unwrap();
        assert!(what.contains("faceted legacy geometry"), "{what}");
        let exact = a.what(tag(1)).unwrap();
        assert!(!exact.contains("faceted legacy"), "{exact}");
        assert_eq!(
            au::geometry_note(a.doc.object(id).unwrap()),
            Some("faceted legacy geometry")
        );
        assert_eq!(au::geometry_note(a.doc.object(tag(1)).unwrap()), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod command_bar_events {
    use super::*;
    #[test]
    fn pointer_press_motion_release_select_input_without_viewport_pick() {
        let mut a = super::tests::app();
        a.hud.cmd.paste("Circle");
        let mut mono = |s: &str, _: f64| s.chars().count() as f64 * 7.0;
        a.hud.encode(a.width, a.height, &mut mono).unwrap();
        let y = a.height as f64
            - a.hud.bands(a.width, a.height).console[1]
            - ui::PAD_Y
            - ui::LINE_H / 2.0;
        let origin = ui::PAD_X + 9.0 * 7.0;
        a.press_with(origin + 3.0 * 7.0, y, false, false);
        assert!(a.hud.cmd.pointer_dragging());
        a.cursor(origin + 6.0 * 7.0, y);
        a.release(origin + 6.0 * 7.0, y);
        assert!(!a.hud.cmd.pointer_dragging());
        assert_eq!(a.hud.cmd.selection(), Some((3, 6)));
        assert_eq!(
            a.hud.cmd.key(
                narwhal_ui_core::routing::Key::C,
                narwhal_ui_core::routing::CTRL,
                "c"
            ),
            crate::cmdline::Outcome::Clipboard("cle".into())
        );
        assert!(a.press.is_none());
        assert!(a.scene.selected.is_empty());
    }
}

#[cfg(test)]
mod layers_acceptance {
    use super::*;
    use narwhal_host_document as hd;
    use narwhal_ui_core::layer_popup::MenuItem;

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }
    fn state(a: &App) -> (Vec<hd::Layer>, hd::Id) {
        (doc(a).layers().to_vec(), doc(a).current_layer())
    }
    struct Scratch(std::path::PathBuf);
    impl Scratch {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "nw-layers-{}",
                hd::Id::new_random().to_uuid_string()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn current(a: &mut App, row: u64) {
        use narwhal_host_chrome::Target;
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        a.sync();
        let mut mono = |s: &str, _: f64| s.chars().count() as f64 * 7.0;
        a.hud.encode(1280, 800, &mut mono).unwrap();
        let r = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&Target::LayerCell {
                id: row,
                column: narwhal_ui_core::layers_panel::COL_CURRENT,
            })
            .unwrap();
        a.click((r[0] + r[2]) / 2.0, 800.0 - (r[1] + r[3]) / 2.0);
    }
    fn snap_at(a: &App, camera: &crate::camera::Camera, p: P3) -> Option<Snapped> {
        let (x, y) = snap::project(camera, p).unwrap();
        snap::snap(
            camera,
            &a.scene.doc,
            &a.scene.exact,
            None,
            x,
            y,
            snap::Modes {
                osnap: true,
                suspend: false,
                first_point: true,
                grid: false,
                ortho: false,
                grid_spacing: 1.0,
                ortho_angle: 90.0,
            },
            (None, None),
            &a.osnap,
        )
    }

    #[test]
    fn child_is_in_tree_and_saved_with_its_parent() {
        let mut a = super::tests::app();
        assert!(hd::opennurbs_available());
        let parent = doc(&a).layers()[0].id;
        assert_eq!(doc(&a).layers()[0].name, "Default");
        a.layer_menu(1, MenuItem::NewLayer);
        a.layer_menu(1, MenuItem::NewSublayer);
        a.sync();
        let child = doc(&a).layers()[2].id;
        let rows = &a.hud.chrome_state.layers;
        assert_eq!(
            rows.iter().map(|r| (r.id, r.depth)).collect::<Vec<_>>(),
            [(1, 0), (3, 1), (2, 0)]
        );
        assert_eq!(doc(&a).layer(child).unwrap().parent, parent);
        let s = Scratch::new();
        let p = s.0.join("child.3dm");
        a.history.authority.as_mut().unwrap().save(&p).unwrap();
        let reopened = hd::Document::open_3dm(&p).unwrap();
        assert_eq!(reopened.layer(child).unwrap().parent, parent);
    }

    #[test]
    fn hidden_layer_is_absent_from_all_viewports_picks_and_snaps() {
        let mut a = super::tests::app();
        a.perform(Effect::Line([0.0; 3], [3.0, 0.0, 0.0])).unwrap();
        a.scene.maximize(false);
        a.resize(800, 600);
        a.toggle_layer(1, true);
        assert!(a.scene.doc.objects.is_empty());
        assert!(a.scene.wires.owner.is_empty());
        assert!(a.scene.shaded.owner.is_empty());
        for view in &a.scene.views {
            let (x, y) = snap::project(&view.camera, [0.0; 3]).unwrap();
            assert_eq!(a.pick_object(x, y), None);
            assert!(snap_at(&a, &view.camera, [0.0; 3]).is_none_or(|s| s.kind.is_none()));
        }
    }

    #[test]
    fn locked_layer_stays_visible_and_snappable_but_not_pickable() {
        let mut a = super::tests::app();
        let p = [1.0, 2.0, 0.0];
        a.perform(Effect::Point(p)).unwrap();
        a.scene.maximize(false);
        a.resize(800, 600);
        a.toggle_layer(1, false);
        assert_eq!(a.scene.doc.objects.len(), 1);
        // SnapToLocked off (the app's default): a locked object is neither picked nor snapped.
        assert!(!a.osnap.snap_to_locked);
        for view in &a.scene.views {
            let (x, y) = snap::project(&view.camera, p).unwrap();
            assert_eq!(a.pick_object(x, y), None);
            assert!(snap_at(&a, &view.camera, p).and_then(|s| s.kind).is_none());
        }
        // SnapToLocked on: still unpickable, but snaps reach it.
        a.osnap.snap_to_locked = true;
        for view in &a.scene.views {
            let (x, y) = snap::project(&view.camera, p).unwrap();
            assert_eq!(a.pick_object(x, y), None);
            let s = snap_at(&a, &view.camera, p).expect("SnapToLocked=Yes: locked point must snap");
            assert!(s.kind.is_some());
            assert_eq!(s.point, p);
        }
    }

    #[test]
    fn every_layer_edit_undoes_and_redoes_as_one_document_step() {
        for op in 0..5 {
            let mut a = super::tests::app();
            a.layer_menu(1, MenuItem::NewLayer);
            let before = state(&a);
            let n = doc(&a).undo_count();
            match op {
                0 => {
                    a.layer_menu(1, MenuItem::Rename);
                    super::tests::typed(&mut a, "Walls\n");
                }
                1 => {
                    a.set_layer_color(1, [23, 145, 211]);
                }
                2 => {
                    a.toggle_layer(1, true);
                }
                3 => {
                    a.toggle_layer(1, false);
                }
                _ => current(&mut a, 2),
            }
            let after = state(&a);
            assert_ne!(after, before, "edit {op}");
            assert_eq!(doc(&a).undo_count(), n + 1, "edit {op}");
            a.undo(false);
            assert_eq!(state(&a), before, "undo edit {op}");
            assert_eq!(doc(&a).undo_count(), n);
            a.undo(true);
            assert_eq!(state(&a), after, "redo edit {op}");
            assert_eq!(doc(&a).undo_count(), n + 1);
            assert_eq!(
                a.history.authority.as_ref().unwrap().layer().unwrap(),
                doc(&a).current_layer()
            );
        }
    }

    #[test]
    fn nonempty_layer_delete_reports_refusal_without_a_history_step() {
        let mut a = super::tests::app();
        a.layer_menu(1, MenuItem::NewLayer);
        current(&mut a, 2);
        a.perform(Effect::Point([1.0, 0.0, 0.0])).unwrap();
        current(&mut a, 1);
        let before = state(&a);
        let n = doc(&a).undo_count();
        a.layer_menu(2, MenuItem::Delete);
        let msg = a.hud.cmd.transcript().last().unwrap();
        assert!(
            msg.contains("refused") && msg.contains("holds 1 object"),
            "{msg}"
        );
        assert_eq!(state(&a), before);
        assert_eq!(doc(&a).undo_count(), n);
    }

    #[test]
    fn save_reopen_preserves_tree_colors_flags_and_current_layer() {
        let mut a = super::tests::app();
        a.layer_menu(1, MenuItem::NewSublayer);
        a.layer_menu(2, MenuItem::Rename);
        super::tests::typed(&mut a, "Walls\n");
        a.set_layer_color(2, [17, 83, 139]);
        a.toggle_layer(2, true);
        a.toggle_layer(2, false);
        current(&mut a, 2);
        let before = state(&a);
        let tree = crate::authority::layer_tree(doc(&a));
        let s = Scratch::new();
        let p = s.0.join("layers.3dm");
        a.history.authority.as_mut().unwrap().save(&p).unwrap();
        let (reopened, _) = crate::authority::Authority::open(&p).unwrap();
        assert_eq!(reopened.doc.layers(), before.0);
        assert_eq!(reopened.doc.current_layer(), before.1);
        assert_eq!(reopened.layer().unwrap(), before.1);
        assert_eq!(crate::authority::layer_tree(&reopened.doc), tree);
    }
}

#[cfg(test)]
#[path = "app/status_acceptance.rs"]
mod status_acceptance;

#[cfg(test)]
mod helper_acceptance;

#[cfg(test)]
#[path = "app/ai_events_tests.rs"]
mod ai_events_tests;
#[cfg(all(test, feature = "exact"))]
#[path = "app/ai_parts_tests.rs"]
mod ai_parts_tests;
#[cfg(test)]
mod chrome_availability;
#[cfg(test)]
#[path = "app/console_parity_tests.rs"]
mod console_parity_tests;
#[cfg(all(test, feature = "exact"))]
#[path = "app/consumed_pick_tests.rs"]
mod consumed_pick_tests;
#[cfg(test)]
mod curve_producers;
#[cfg(test)]
#[path = "app/delete_key_tests.rs"]
mod delete_key_tests;
#[cfg(test)]
#[path = "app/intake_cancel_tests.rs"]
mod intake_cancel_tests;
#[cfg(test)]
#[path = "app/name_prompt_tests.rs"]
mod name_prompt_tests;
#[cfg(test)]
#[path = "app/parity_b24_tests.rs"]
mod parity_b24_tests;
#[cfg(test)]
#[path = "app/prompt_leak_tests.rs"]
mod prompt_leak_tests;
#[cfg(test)]
#[path = "app/silent_enter_tests.rs"]
mod silent_enter_tests;
#[cfg(test)]
#[path = "app/undo_every_command_tests.rs"]
mod undo_every_command_tests;

/// Per frame row: the world axis it reads and its sign.
type AxisRows = [(usize, f64); 3];
const IDENTITY_ROWS: AxisRows = [(0, 1.0), (1, 1.0), (2, 1.0)];

/// The exact segments of a joined polycurve (MEASURED help: a polycurve explodes into
/// single segment curves, a polyline into its lines), cut from its NURBS form at each
/// leaf's end by knot partition only. `None` for anything but a polycurve of two or more
/// leaves, or when a segment end is not a full knot of the NURBS form (never approximated).
fn polycurve_pieces(
    auth: Option<&crate::authority::Authority>,
    id: [u8; 16],
    c: &crate::document::NurbsCurve,
) -> Option<Vec<crate::document::NurbsCurve>> {
    let auth = auth?;
    let hid = narwhal_host_document::Id(id);
    if auth.doc.object(hid)?.geometry.class != "ON_PolyCurve" {
        return None;
    }
    let archive = auth.doc.geometry_archive(hid).ok()?;
    let leaves = narwhal_host_document::display::polycurve_leaves(&archive).ok()?;
    if leaves.len() < 2 {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = c.clone();
    for (i, leaf) in leaves.iter().enumerate() {
        let piece = if i + 1 < leaves.len() {
            let (l, r) = crate::geom::split_at_full_knot(&rest, leaf.domain[1])?;
            rest = r;
            l
        } else {
            rest.clone()
        };
        if leaf.degree == 1 && piece.order > 2 {
            // A line or polyline leaf drawn at the polycurve's degree: its vertices are
            // the CVs at the piece's ends and full knots, each span an exact line.
            let mut cut = piece;
            for u in crate::geom::full_knots(&cut.clone()) {
                let (l, r) = crate::geom::split_at_full_knot(&cut, u)?;
                out.push(line_of_ends(&l));
                cut = r;
            }
            out.push(line_of_ends(&cut));
        } else {
            out.push(piece);
        }
    }
    Some(out)
}

fn line_of_ends(c: &crate::document::NurbsCurve) -> crate::document::NurbsCurve {
    let at = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    let n = c.cvs.len();
    line_curve(at(&c.cvs[..4]), at(&c.cvs[n - 4..]))
}

/// Frame rows (world -> frame) that are a signed permutation of the world axes (every
/// entry exactly 0 or +-1): the world CPlanes and views. `None` for any other turn.
fn signed_permutation(ax: &[P3; 3]) -> Option<AxisRows> {
    let mut rows = IDENTITY_ROWS;
    let mut used = [false; 3];
    for (r, row) in ax.iter().enumerate() {
        let mut hit = None;
        for (c, &v) in row.iter().enumerate() {
            if v == 0.0 {
                continue;
            }
            if hit.is_some() || v.abs() != 1.0 || used[c] {
                return None;
            }
            hit = Some((c, v));
        }
        let (c, v) = hit?;
        used[c] = true;
        rows[r] = (c, v);
    }
    Some(rows)
}

/// A world box in a signed-permutation frame: exact (only copies and negations).
fn permuted_box((lo, hi): (P3, P3), rows: AxisRows) -> (P3, P3) {
    let pick = |r: usize| {
        let (c, s) = rows[r];
        if s > 0.0 {
            (lo[c], hi[c])
        } else {
            (-hi[c], -lo[c])
        }
    };
    let (a, b, c) = (pick(0), pick(1), pick(2));
    ([a.0, b.0, c.0], [a.1, b.1, c.1])
}

/// A typed SetObjectName option: `AppendCounter[=Yes|No]` (bare toggles).
fn object_name_option(line: &str) -> Option<fn(bool) -> bool> {
    let t = line.trim().to_ascii_lowercase().replace(' ', "");
    match t.as_str() {
        "appendcounter" => Some(|b| !b),
        "appendcounter=yes" => Some(|_| true),
        "appendcounter=no" => Some(|_| false),
        _ => None,
    }
}
