// SPDX-License-Identifier: GPL-3.0-or-later
//! Viewport commands the host runs itself: SetActiveViewport (#1491),
//! SetMaximizedViewport (#1492), SwapView (#1493), PerspectiveAngle (#1494) and
//! CameraLens (#1825).
//! View-only: the document is never touched and nothing is an Undo step.
//!
//! * `SetActiveViewport` -- type a viewport name (on the same line or at the prompt);
//!   that viewport becomes the active one and its camera is not changed. In a
//!   maximized layout the named viewport is the one shown.
//! * `SetMaximizedViewport` -- the named viewport becomes active and maximized.
//! * `SwapView` -- the active viewport and a second one (clicked, or typed by name)
//!   exchange their views: target, direction, distance, projection, lens, construction
//!   plane and name. Each pane keeps its place, size, display mode and grid.
//!   `UndoView` in either pane takes its own half back.
//! * `PerspectiveAngle` -- half the angle of view across the active perspective
//!   viewport's shorter side, in degrees (0 < angle < 90); eye and target stay and
//!   `UndoView` takes it back. A parallel view is refused by name.
//! * `CameraLens` (#1825) -- the active perspective viewport's lens length in mm on the
//!   36 mm sensor the views use (the angle of view follows); eye and target stay and
//!   `UndoView` takes it back. A parallel view is refused by name. OURS: camera only,
//!   so no document Undo step (as PerspectiveAngle); lengths from 1 to 10000 mm.
//!
//! * `Isometric` (#1515) -- the active viewport becomes a parallel view looking from
//!   the NE (+X+Y+Z), NW, SE or SW (-X-Y+Z) quadrant toward the origin, world Z up on
//!   screen; target and distance stay, the CPlane is world Top. `ZoomExtents=Yes`
//!   frames every object afterwards. OURS: Enter means SW; ZoomExtents starts No.
//! * `SynchronizeCPlanes` (#1516) -- click (or name; Enter = active) a source viewport;
//!   with its CPlane `(o, x, y, z)` Top gets it, Front `(o, x, z, -y)`, Right
//!   `(o, y, z, x)` and Perspective it again. `SetView=Yes` (OURS default) turns each
//!   parallel one of them to look straight down its plane and Perspective to the usual
//!   oblique angle relative to the plane; target and distance stay. Other views are left
//!   alone and counted (OURS). A view is matched by pane name, then title.
//!
//! OURS: a name matches a pane's name first, then its title (Top, Front, Right,
//! Perspective, Custom), case-insensitively; Enter at a name prompt keeps the current
//! viewport; the prompts and report lines.
use super::{App, Changed};
use crate::tess::P3;
use narwhal_command_core::text::format_num;
use narwhal_host_chrome::panels::viewport_dialog::ViewportEdit;

/// The command waiting for its input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Running {
    Active,
    Maximize,
    /// SwapView: the viewport whose view is exchanged.
    Swap(usize),
    Angle,
    /// CameraLens (#1825).
    Lens,
    /// Isometric: whether ZoomExtents runs afterwards.
    Iso(bool),
    /// SynchronizeCPlanes: whether SetView turns the cameras.
    SyncCp(bool),
    /// RotateCamera: the view, its target and rotation at the start and whether it
    /// has turned.
    RotCam(usize, Pose, bool),
    /// RotateView: view, start pose (for Esc), turned, waiting for an Angle value.
    RotView(usize, Pose, bool, bool),
    /// Pan: view, start pose (for Esc), moved.
    Pan(usize, Pose, bool),
    /// OrientCameraToSrf (#1590, `orient_cam`): its options and picked surface.
    Orient(super::orient_cam::Orient),
    /// SetView typed bare (B28.1): the coordinate system (None), then the view of the
    /// World (`Some(true)`) or of the CPlane (`Some(false)`).
    SetView(Option<bool>),
    /// ViewCaptureToFile (`view_capture`): the value it is asking for.
    Capture(super::view_capture::Ask),
    /// AutoAlignCPlane (#1801, `auto_cplane`): its settings at the start (for Esc).
    AutoCPlane(super::auto_cplane::Settings),
    /// ViewportProperties (#99, `viewport_props`): the viewport, what was changed so far and
    /// what is asked for.
    Properties(usize, ViewportEdit, super::viewport_props::Ask),
}

/// A camera's target and rotation (RotateCamera's start, for Esc).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pose {
    target: P3,
    rotation: [f64; 4],
}

/// RotateCamera's step: MEASURED (view options: a keyboard rotation step is a sixtieth
/// of a circle, six degrees).
pub(super) const ROTATE_STEP: f64 = 6.0;

/// OURS: Pan's step as a fraction of the viewport's shorter side (the step size is a
/// view option whose default the docs do not state).
pub(super) const PAN_FRACTION: f64 = 0.1;

/// Isometric's quadrants: name and the eye direction's X and Y signs (Z is +).
const QUADRANTS: [(&str, f64, f64); 4] = [
    ("NE", 1.0, 1.0),
    ("NW", -1.0, 1.0),
    ("SE", 1.0, -1.0),
    ("SW", -1.0, -1.0),
];

fn yes_no(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "yes" | "y" | "true" => Some(true),
        "no" | "n" | "false" => Some(false),
        _ => None,
    }
}

fn shown(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

fn unit(v: P3) -> P3 {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / n, v[1] / n, v[2] / n]
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The camera rotation whose screen right, up and toward-the-eye axes are these.
fn frame_rotation(right: P3, up: P3, back: P3) -> [f64; 4] {
    narwhal_ui_core::view_gizmo::quat_from_columns(right, up, back).unwrap_or([1.0, 0.0, 0.0, 0.0])
}

/// The isometric rotation looking from the quadrant with these X and Y signs.
pub(super) fn iso_rotation(sx: f64, sy: f64) -> [f64; 4] {
    let back = unit([sx, sy, 1.0]);
    let right = unit(cross([0.0, 0.0, 1.0], back));
    frame_rotation(right, cross(back, right), back)
}

/// The world-to-plane rotation of a CPlane `[o, x, y, z]`, as a quaternion.
fn plane_rotation(c: &[P3; 4]) -> [f64; 4] {
    frame_rotation(c[1], c[2], c[3])
}

fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

/// The four standard views SynchronizeCPlanes sets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Standard {
    Top,
    Front,
    Right,
    Perspective,
}

fn standard(name: &str) -> Option<Standard> {
    match name.to_ascii_lowercase().as_str() {
        "top" => Some(Standard::Top),
        "front" => Some(Standard::Front),
        "right" => Some(Standard::Right),
        "perspective" => Some(Standard::Perspective),
        _ => None,
    }
}

/// The CPlane a standard view takes from the source plane `c`.
fn synced_plane(c: &[P3; 4], which: Standard) -> [P3; 4] {
    let neg = |v: P3| [-v[0], -v[1], -v[2]];
    match which {
        Standard::Top | Standard::Perspective => *c,
        Standard::Front => [c[0], c[1], c[3], neg(c[2])],
        Standard::Right => [c[0], c[2], c[3], c[1]],
    }
}

impl Running {
    fn name(self) -> &'static str {
        match self {
            Running::Active => "SetActiveViewport",
            Running::Maximize => "SetMaximizedViewport",
            Running::Swap(_) => "SwapView",
            Running::Angle => "PerspectiveAngle",
            Running::Lens => "CameraLens",
            Running::Iso(_) => "Isometric",
            Running::SyncCp(_) => "SynchronizeCPlanes",
            Running::RotCam(..) => "RotateCamera",
            Running::RotView(..) => "RotateView",
            Running::Pan(..) => "Pan",
            Running::Orient(_) => "OrientCameraToSrf",
            Running::SetView(_) => "SetView",
            Running::Capture(_) => "ViewCaptureToFile",
            Running::AutoCPlane(_) => "AutoAlignCPlane",
            Running::Properties(..) => super::viewport_props::NAME,
        }
    }
}

pub(super) fn names() -> [&'static str; 15] {
    [
        "NextViewport",
        "ViewCaptureToFile",
        "CameraLens",
        "OrientCameraToSrf",
        "RotateView",
        "Pan",
        "SetActiveViewport",
        "SetMaximizedViewport",
        "SwapView",
        "PerspectiveAngle",
        "Isometric",
        "SynchronizeCPlanes",
        "RotateCamera",
        "AutoAlignCPlane",
        super::viewport_props::NAME,
    ]
}

fn view_changed() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// One of [`names`] typed, with its input on the same line or not.
    pub(super) fn vpc_command(&mut self, line: &str) -> Option<Changed> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let typed = word;
        let word = word.trim_start_matches(['_', '-', '!', '\'']);
        let name = names().into_iter().find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if name == "NextViewport" {
            return Some(self.next_viewport());
        }
        if name == "ViewCaptureToFile" {
            return Some(self.view_capture(rest));
        }
        if name == super::viewport_props::NAME {
            let dashed = typed[..typed.len() - word.len()].contains('-');
            return Some(self.viewport_props_command(rest, dashed));
        }
        let run = match name {
            "SetActiveViewport" => Running::Active,
            "AutoAlignCPlane" => Running::AutoCPlane(self.auto_cplane.settings),
            "SetMaximizedViewport" => Running::Maximize,
            "Isometric" => Running::Iso(false),
            "SynchronizeCPlanes" => Running::SyncCp(true),
            "OrientCameraToSrf" => Running::Orient(Default::default()),
            "RotateView" | "Pan" => {
                let k = self.scene.active;
                let c = &self.scene.views[k].camera;
                let start = Pose {
                    target: c.target,
                    rotation: c.rotation,
                };
                if name == "Pan" {
                    Running::Pan(k, start, false)
                } else {
                    Running::RotView(k, start, false, false)
                }
            }
            "RotateCamera" => {
                let k = self.scene.active;
                let c = &self.scene.views[k].camera;
                let start = Pose {
                    target: c.target,
                    rotation: c.rotation,
                };
                Running::RotCam(k, start, false)
            }
            "PerspectiveAngle" => {
                if self.scene.camera().parallel {
                    let msg = "PerspectiveAngle: the active view is a parallel view; \
                               the angle applies to perspective views only";
                    self.hud.cmd.message(msg);
                    self.sync();
                    return Some(view_changed());
                }
                Running::Angle
            }
            "CameraLens" => {
                if self.scene.camera().parallel {
                    let msg = "CameraLens: the active view is a parallel view; \
                               the lens length applies to perspective views only";
                    self.hud.cmd.message(msg);
                    self.sync();
                    return Some(view_changed());
                }
                Running::Lens
            }
            _ => {
                let s = &self.scene;
                if s.maximized || s.views.len() < 2 {
                    let msg = "SwapView: only one viewport is showing; nothing to swap";
                    self.hud.cmd.message(msg);
                    self.sync();
                    return Some(view_changed());
                }
                Running::Swap(s.active)
            }
        };
        self.vpc = Some(run);
        let rest = rest.trim();
        if rest.is_empty() {
            self.vpc_ask();
            return Some(view_changed());
        }
        if let Running::AutoCPlane(start) = run {
            return Some(self.auto_cplane_input(start, rest, true));
        }
        Some(self.vpc_input(rest))
    }

    /// NextViewport (#1228): the next viewport in order becomes the active one,
    /// wrapping from the last to the first. Cameras and construction planes stay; in a
    /// maximized layout the next one is the one shown. With a single viewport nothing
    /// changes and nothing is said (OURS: the report line).
    fn next_viewport(&mut self) -> Changed {
        let n = self.scene.views.len();
        if n < 2 {
            self.sync();
            return Changed::default();
        }
        let k = (self.scene.active + 1) % n;
        self.scene.active = k;
        let msg = format!("Active viewport: {}", self.scene.views[k].name);
        self.hud.cmd.message(msg);
        self.sync();
        let mut c = view_changed();
        c.upload = self.scene.maximized;
        c
    }

    pub(super) fn vpc_ask(&mut self) {
        let active = self.scene.views[self.scene.active].name.clone();
        let text = match self.vpc {
            Some(Running::Active) => format!("Name of the viewport to make active <{active}>:"),
            Some(Running::Maximize) => format!("Name of the viewport to maximize <{active}>:"),
            Some(Running::Swap(_)) => {
                "Click in the viewport to swap views with, or type its name:".to_string()
            }
            Some(Running::Iso(z)) => format!(
                "Isometric view <SW> ( NE  NW  SE  SW  ZoomExtents={} ):",
                shown(z)
            ),
            Some(Running::SyncCp(v)) => format!(
                "Click in the viewport whose construction plane to use, or type its name \
                 <{active}> ( SetView={} ):",
                shown(v)
            ),
            Some(Running::RotView(_, _, _, true)) => {
                format!("Rotation angle <{}>:", format_num(self.rotate_view_angle))
            }
            Some(Running::RotView(..)) => format!(
                "Rotate the view ( Angle={}  Down  Left  Right  Up ). Press Enter when done:",
                format_num(self.rotate_view_angle)
            ),
            Some(Running::Pan(..)) => {
                "Pan the view ( Down  In  Left  Out  Right  Up ). Press Enter when done:"
                    .to_string()
            }
            Some(Running::RotCam(..)) => {
                "Rotate the camera ( Down Left Right Up ). Press Enter when done:".to_string()
            }
            Some(Running::Orient(o)) => self.orient_prompt(o),
            Some(Running::Capture(ask)) => self.capture_prompt(ask),
            Some(Running::AutoCPlane(_)) => self.auto_cplane_prompt(),
            Some(Running::Properties(k, edit, ask)) => self.viewport_props_prompt(k, &edit, ask),
            // MEASURED live (LIVE-20261229 Session 3): the two SetView prompts.
            Some(Running::SetView(None)) => {
                "Choose coordinate system ( CPlane  World ):".to_string()
            }
            // OURS (B28.2): the CPlane view prompt's wording is not measured.
            Some(Running::SetView(Some(false))) => {
                "Choose CPlane view ( Top  Bottom  Left  Right  Front  Back ):".to_string()
            }
            Some(Running::SetView(Some(true))) => "Choose world view ( Top  Bottom  Left  Right  \
                 Front  Back  Perspective  TwoPointPerspective ):"
                .to_string(),
            // OURS: the prompt wording.
            Some(Running::Lens) => format!(
                "Lens length in mm <{}>:",
                format_num(round6(self.scene.camera().lens))
            ),
            Some(Running::Angle) => format!(
                "Perspective angle in degrees <{}>:",
                format_num(round6(self.scene.camera().half_angle_deg()))
            ),
            None => return,
        };
        self.post_ask(text);
    }

    pub(super) fn vpc_cancel(&mut self) -> Changed {
        if let Some(
            Running::RotCam(k, start, _)
            | Running::RotView(k, start, ..)
            | Running::Pan(k, start, _),
        ) = self.vpc
        {
            if let Some(v) = self.scene.views.get_mut(k) {
                v.camera.target = start.target;
                v.camera.rotation = start.rotation;
            }
        }
        if let Some(Running::AutoCPlane(start)) = self.vpc {
            self.auto_cplane_cancel(start);
        }
        if let Some(r) = self.vpc.take() {
            self.hud.cmd.message(format!("{} cancelled", r.name()));
        }
        self.sync();
        view_changed()
    }

    /// The viewport a typed name means: a pane name first, then a title.
    fn view_named(&self, name: &str) -> Option<usize> {
        let name = name.trim().trim_matches('"');
        let views = &self.scene.views;
        views
            .iter()
            .position(|v| v.name.eq_ignore_ascii_case(name))
            .or_else(|| {
                views
                    .iter()
                    .position(|v| v.camera.label().eq_ignore_ascii_case(name))
            })
    }

    /// A line typed at the running command's prompt.
    pub(super) fn vpc_input(&mut self, line: &str) -> Changed {
        let Some(run) = self.vpc else {
            return Changed::default();
        };
        let text = line.trim();
        if run == Running::Angle {
            return self.vpc_angle(text);
        }
        if run == Running::Lens {
            return self.vpc_lens(text);
        }
        if let Running::RotView(k, start, turned, asking) = run {
            return self.vpc_rotate_view(k, start, turned, asking, text);
        }
        if let Running::Pan(k, start, moved) = run {
            return self.vpc_pan(k, start, moved, text);
        }
        if let Running::RotCam(k, start, turned) = run {
            return self.vpc_rotate_camera(k, start, turned, text);
        }
        if let Running::Iso(zoom) = run {
            return self.vpc_iso(zoom, text);
        }
        if let Running::Orient(o) = run {
            return self.orient_input(o, text);
        }
        if let Running::Capture(ask) = run {
            return self.capture_input(ask, text);
        }
        if let Running::AutoCPlane(start) = run {
            return self.auto_cplane_input(start, text, false);
        }
        if let Running::Properties(k, edit, ask) = run {
            return self.viewport_props_input(k, edit, ask, text);
        }
        if let Running::SetView(system) = run {
            return self.vpc_set_view(system, text);
        }
        if let Running::SyncCp(set_view) = run {
            let (option, value) = text.split_once('=').unwrap_or((text, ""));
            if option.trim().eq_ignore_ascii_case("SetView") {
                let v = match value.trim() {
                    "" => Some(!set_view),
                    v => yes_no(v),
                };
                match v {
                    Some(v) => self.vpc = Some(Running::SyncCp(v)),
                    None => self
                        .hud
                        .cmd
                        .message("SynchronizeCPlanes: SetView must be Yes or No"),
                }
                self.vpc_ask();
                return view_changed();
            }
        }
        let k = if text.is_empty() {
            self.scene.active
        } else {
            match self.view_named(text) {
                Some(k) => k,
                None => {
                    self.hud.cmd.message(format!(
                        "{}: no viewport named {}",
                        run.name(),
                        narwhal_command_core::text::repr(text)
                    ));
                    self.vpc_ask();
                    return view_changed();
                }
            }
        };
        match run {
            Running::Swap(first) if text.is_empty() => {
                let _ = first;
                self.vpc = None;
                self.hud.cmd.message("SwapView: views unchanged");
                self.sync();
                view_changed()
            }
            Running::Swap(first) => self.vpc_swap(first, k),
            Running::SyncCp(set_view) => self.vpc_sync_cplanes(k, set_view),
            _ => {
                self.vpc = None;
                self.scene.active = k;
                let maximize = run == Running::Maximize;
                if maximize {
                    self.scene.maximize(true);
                }
                let v = &self.scene.views[k].name;
                let msg = match run {
                    Running::Maximize => format!("Viewport maximized: {v}"),
                    _ => format!("Active viewport: {v}"),
                };
                self.hud.cmd.message(msg);
                self.sync();
                let mut c = view_changed();
                c.upload = maximize;
                c
            }
        }
    }

    /// SwapView: a press in a viewport while it waits for one. Runs after the press
    /// made that viewport active.
    pub(super) fn vpc_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        let run = self.vpc?;
        let k = self.scene.view_at(x, y)?;
        match run {
            Running::Swap(first) => {
                self.hud.cmd.clear();
                Some(self.vpc_swap(first, k))
            }
            Running::SyncCp(set_view) => {
                self.hud.cmd.clear();
                Some(self.vpc_sync_cplanes(k, set_view))
            }
            Running::Orient(o) => Some(self.orient_press(o, x, y)),
            _ => None,
        }
    }

    /// SetView's prompts (B28.1): `World` or `CPlane`, then a view, which runs the
    /// typed one-liner `SetView World|CPlane <view>`; `TwoPointPerspective` is refused by
    /// name; anything else re-asks.
    fn vpc_set_view(&mut self, system: Option<bool>, text: &str) -> Changed {
        let word = text.split_whitespace().next().unwrap_or("");
        if word.is_empty() {
            self.vpc_ask();
            return view_changed();
        }
        let Some(world) = system else {
            let next = if word.eq_ignore_ascii_case("World") {
                Some(true)
            } else if word.eq_ignore_ascii_case("CPlane") {
                Some(false)
            } else {
                self.hud.cmd.message(format!(
                    "SetView: unknown option {}",
                    narwhal_command_core::text::repr(word)
                ));
                None
            };
            self.vpc = Some(Running::SetView(next));
            self.vpc_ask();
            return view_changed();
        };
        let system = if world { "World" } else { "CPlane" };
        match self.view_command(&format!("SetView {system} {word}")) {
            Some(Ok(())) => {
                self.vpc = None;
                self.sync();
            }
            Some(Err(msg)) if world && word.eq_ignore_ascii_case("TwoPointPerspective") => {
                self.vpc = None;
                self.hud.cmd.message(msg);
                self.sync();
            }
            _ => {
                self.hud.cmd.message(format!(
                    "SetView: unknown option {}",
                    narwhal_command_core::text::repr(word)
                ));
                self.vpc_ask();
            }
        }
        view_changed()
    }

    /// SetView CPlane `<view>` (B28.2, MEASURED help): the active view looks at that
    /// side of the current CPlane; "The view's projection and construction plane do not
    /// change". `None`: not a CPlane view name.
    pub(super) fn set_view_cplane(&mut self, view: &str) -> Option<()> {
        let neg = |v: P3| [-v[0], -v[1], -v[2]];
        let cam = self.scene.camera_mut();
        let [o, x, y, z] = cam.cplane;
        // The plane the view looks down on (x right, y up, z toward the eye), the same
        // frames the world Bottom/Front/Back/Right/Left views have about world Top.
        let seen = match view.to_ascii_lowercase().as_str() {
            "top" => [o, x, y, z],
            "bottom" => [o, x, neg(y), neg(z)],
            "front" => [o, x, z, neg(y)],
            "back" => [o, neg(x), z, y],
            "right" => [o, y, z, x],
            "left" => [o, neg(y), z, neg(x)],
            _ => return None,
        };
        cam.rotation = plane_rotation(&seen);
        Some(())
    }

    /// Isometric: options and a quadrant, in order; a quadrant (or Enter: SW) ends it.
    fn vpc_iso(&mut self, mut zoom: bool, text: &str) -> Changed {
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut chosen = None;
        for w in &words {
            let (option, value) = w.split_once('=').unwrap_or((w, ""));
            if option.eq_ignore_ascii_case("ZoomExtents") {
                match value {
                    "" => zoom = !zoom,
                    v => match yes_no(v) {
                        Some(v) => zoom = v,
                        None => {
                            self.vpc = Some(Running::Iso(zoom));
                            self.hud
                                .cmd
                                .message("Isometric: ZoomExtents must be Yes or No");
                            self.vpc_ask();
                            return view_changed();
                        }
                    },
                }
                continue;
            }
            match QUADRANTS.iter().find(|q| q.0.eq_ignore_ascii_case(w)) {
                Some(q) => {
                    chosen = Some(*q);
                    break;
                }
                None => {
                    self.vpc = Some(Running::Iso(zoom));
                    self.hud.cmd.message(format!(
                        "Isometric: unknown option {}; type NE, NW, SE or SW",
                        narwhal_command_core::text::repr(w)
                    ));
                    self.vpc_ask();
                    return view_changed();
                }
            }
        }
        let quadrant = match chosen {
            Some(q) => q,
            None if words.is_empty() => QUADRANTS[3],
            None => {
                self.vpc = Some(Running::Iso(zoom));
                self.vpc_ask();
                return view_changed();
            }
        };
        self.vpc = None;
        let (name, sx, sy) = quadrant;
        let cam = self.scene.camera_mut();
        cam.rotation = iso_rotation(sx, sy);
        cam.parallel = true;
        cam.cplane = crate::camera::CPLANE_TOP;
        let mut msg = format!("Isometric: {name} view");
        if zoom {
            let rows: Vec<usize> = (0..self.scene.doc.objects.len()).collect();
            match self.view_bounds(&rows) {
                Some((lo, hi)) => self.scene.camera_mut().view_all(lo, hi),
                None => msg.push_str("; nothing to zoom to"),
            }
        }
        self.scene.refresh_wires();
        self.hud.cmd.message(msg);
        self.sync();
        let mut c = view_changed();
        c.upload = true;
        c
    }

    /// RotateCamera: Left / Right / Up / Down (each repeatable) or degrees to the left.
    fn vpc_rotate_camera(
        &mut self,
        k: usize,
        start: Pose,
        mut turned: bool,
        text: &str,
    ) -> Changed {
        if text.is_empty() {
            self.vpc = None;
            if !turned {
                self.hud.cmd.message("RotateCamera: view unchanged");
            }
            self.sync();
            return view_changed();
        }
        for w in text.split_whitespace() {
            let Some(v) = self.scene.views.get_mut(k) else {
                self.vpc = None;
                return view_changed();
            };
            let right = v.camera.view_axes()[0];
            let (axis, degrees) = match w.to_ascii_lowercase().as_str() {
                "left" => ([0.0, 0.0, 1.0], ROTATE_STEP),
                "right" => ([0.0, 0.0, 1.0], -ROTATE_STEP),
                "up" => (right, ROTATE_STEP),
                "down" => (right, -ROTATE_STEP),
                n => match n.parse::<f64>() {
                    Ok(d) if d.is_finite() => ([0.0, 0.0, 1.0], d),
                    _ => {
                        self.vpc = Some(Running::RotCam(k, start, turned));
                        self.hud.cmd.message(format!(
                            "RotateCamera: unknown option {}; type Left, Right, Up, Down \
                             or an angle in degrees",
                            narwhal_command_core::text::repr(w)
                        ));
                        self.vpc_ask();
                        return view_changed();
                    }
                },
            };
            v.camera.turn_about_eye(axis, degrees);
            turned = true;
        }
        self.vpc = Some(Running::RotCam(k, start, turned));
        self.scene.refresh_wires();
        self.vpc_ask();
        let mut c = view_changed();
        c.upload = true;
        c
    }

    /// RotateView: Left / Right turn the camera about the world Z axis through the
    /// target, Up / Down about the view's right axis through the target (eye moves,
    /// target and distance stay); Angle sets the sticky step (default 6 degrees,
    /// MEASURED). OURS: the turn axes and their senses (the camera moves the named way).
    fn vpc_rotate_view(
        &mut self,
        k: usize,
        start: Pose,
        mut turned: bool,
        asking: bool,
        text: &str,
    ) -> Changed {
        let again = |app: &mut App, turned, asking| {
            app.vpc = Some(Running::RotView(k, start, turned, asking));
            app.scene.refresh_wires();
            app.vpc_ask();
            let mut c = view_changed();
            c.upload = true;
            c
        };
        if asking {
            if !text.is_empty() {
                match narwhal_command_core::text::parse_number(text, "mm") {
                    Ok(d) if d.is_finite() && d != 0.0 => self.rotate_view_angle = d,
                    _ => self
                        .hud
                        .cmd
                        .message("RotateView: the angle must be a nonzero number of degrees"),
                }
            }
            return again(self, turned, false);
        }
        if text.is_empty() {
            self.vpc = None;
            if !turned {
                self.hud.cmd.message("RotateView: view unchanged");
            }
            self.sync();
            return view_changed();
        }
        for w in text.split_whitespace() {
            let lower = w.to_ascii_lowercase();
            if let Some(v) = lower.strip_prefix("angle=") {
                match v.parse::<f64>() {
                    Ok(d) if d.is_finite() && d != 0.0 => self.rotate_view_angle = d,
                    _ => self
                        .hud
                        .cmd
                        .message("RotateView: the angle must be a nonzero number of degrees"),
                }
                continue;
            }
            let hits: Vec<&str> = ["Angle", "Down", "Left", "Right", "Up"]
                .into_iter()
                .filter(|o| o.to_ascii_lowercase().starts_with(&lower))
                .collect();
            let step = self.rotate_view_angle;
            let Some(v) = self.scene.views.get_mut(k) else {
                self.vpc = None;
                return view_changed();
            };
            let right = v.camera.view_axes()[0];
            let (axis, degrees) = match hits[..] {
                ["Angle"] => return again(self, turned, true),
                ["Left"] => ([0.0, 0.0, 1.0], -step),
                ["Right"] => ([0.0, 0.0, 1.0], step),
                ["Up"] => (right, -step),
                ["Down"] => (right, step),
                _ => {
                    self.hud.cmd.message(format!(
                        "RotateView: unknown option {}; type Angle, Down, Left, Right or Up",
                        narwhal_command_core::text::repr(w)
                    ));
                    return again(self, turned, false);
                }
            };
            let (s, c) = (degrees.to_radians() / 2.0).sin_cos();
            let q = qmul(
                [c, axis[0] * s, axis[1] * s, axis[2] * s],
                v.camera.rotation,
            );
            let n = q.iter().map(|x| x * x).sum::<f64>().sqrt();
            v.camera.rotation = q.map(|x| x / n);
            turned = true;
        }
        again(self, turned, false)
    }

    /// Pan: Left / Right / Up / Down move the view parallel to the view plane by a
    /// step; In / Out move camera and target along the view direction. The scene moves
    /// the named way (MEASURED view options default: objects pan in the key's
    /// direction). OURS: the step is a tenth of the viewport's shorter side, In / Out
    /// one wheel notch of dolly.
    fn vpc_pan(&mut self, k: usize, start: Pose, mut moved: bool, text: &str) -> Changed {
        if text.is_empty() {
            self.vpc = None;
            if !moved {
                self.hud.cmd.message("Pan: view unchanged");
            }
            self.sync();
            return view_changed();
        }
        for w in text.split_whitespace() {
            let lower = w.to_ascii_lowercase();
            let hits: Vec<&str> = ["Down", "In", "Left", "Out", "Right", "Up"]
                .into_iter()
                .filter(|o| o.to_ascii_lowercase().starts_with(&lower))
                .collect();
            let Some(v) = self.scene.views.get_mut(k) else {
                self.vpc = None;
                return view_changed();
            };
            let step = PAN_FRACTION * v.camera.width.min(v.camera.height).max(1.0);
            match hits[..] {
                ["Left"] => v.camera.pan(-step, 0.0),
                ["Right"] => v.camera.pan(step, 0.0),
                ["Up"] => v.camera.pan(0.0, -step),
                ["Down"] => v.camera.pan(0.0, step),
                ["In"] => v.camera.dolly(1.0),
                ["Out"] => v.camera.dolly(-1.0),
                _ => {
                    self.vpc = Some(Running::Pan(k, start, moved));
                    self.hud.cmd.message(format!(
                        "Pan: unknown option {}; type Down, In, Left, Out, Right or Up",
                        narwhal_command_core::text::repr(w)
                    ));
                    self.vpc_ask();
                    return view_changed();
                }
            }
            moved = true;
        }
        self.vpc = Some(Running::Pan(k, start, moved));
        self.scene.refresh_wires();
        self.vpc_ask();
        let mut c = view_changed();
        c.upload = true;
        c
    }

    /// SynchronizeCPlanes from viewport `source`.
    fn vpc_sync_cplanes(&mut self, source: usize, set_view: bool) -> Changed {
        self.vpc = None;
        let c = self.scene.views[source].camera.cplane;
        let persp = crate::camera::Camera::named("Perspective", 1.0, 1.0)
            .map(|p| p.rotation)
            .unwrap_or([1.0, 0.0, 0.0, 0.0]);
        let (mut synced, mut other) = (0, 0);
        for v in self.scene.views.iter_mut() {
            let which = standard(&v.name).or_else(|| standard(v.camera.label()));
            let Some(which) = which else {
                other += 1;
                continue;
            };
            let p = synced_plane(&c, which);
            v.camera.cplane = p;
            if set_view {
                v.camera.rotation = match which {
                    Standard::Perspective => qmul(plane_rotation(&p), persp),
                    _ => plane_rotation(&p),
                };
            }
            synced += 1;
        }
        let mut msg = format!(
            "SynchronizeCPlanes: {synced} view{} set from {}",
            if synced == 1 { "" } else { "s" },
            self.scene.views[source].name
        );
        if other > 0 {
            msg.push_str(&format!(
                "; {other} other view{} left alone",
                if other == 1 { "" } else { "s" }
            ));
        }
        self.scene.refresh_wires();
        self.hud.cmd.message(msg);
        self.sync();
        let mut c = view_changed();
        c.upload = true;
        c
    }

    fn vpc_swap(&mut self, first: usize, other: usize) -> Changed {
        if first == other {
            self.hud
                .cmd
                .message("SwapView: pick a viewport other than the one being swapped");
            self.vpc_ask();
            return view_changed();
        }
        self.vpc = None;
        self.auto_cplane_lift();
        let views = &mut self.scene.views;
        let (a, b) = (views[first].camera, views[other].camera);
        let take = |to: &mut crate::camera::Camera, from: &crate::camera::Camera| {
            to.target = from.target;
            to.rotation = from.rotation;
            to.distance = from.distance;
            to.parallel = from.parallel;
            to.lens = from.lens;
            to.cplane = from.cplane;
        };
        take(&mut views[first].camera, &b);
        take(&mut views[other].camera, &a);
        let name = std::mem::take(&mut views[first].name);
        views[first].name = std::mem::replace(&mut views[other].name, name);
        let msg = format!(
            "SwapView: {} and {} swapped",
            views[other].name, views[first].name
        );
        self.scene.refresh_wires();
        self.hud.cmd.message(msg);
        self.sync();
        let mut c = view_changed();
        c.upload = true;
        c
    }

    /// CameraLens: the active perspective view's lens becomes `text` mm.
    fn vpc_lens(&mut self, text: &str) -> Changed {
        use crate::camera::{LENS_MAX_MM, LENS_MIN_MM};
        let now = self.scene.camera().lens;
        let lens = match text.parse::<f64>() {
            _ if text.is_empty() => now,
            Ok(l) if l.is_finite() && (LENS_MIN_MM..=LENS_MAX_MM).contains(&l) => l,
            _ => {
                self.hud.cmd.message(format!(
                    "CameraLens: type a lens length from {} to {} mm",
                    format_num(LENS_MIN_MM),
                    format_num(LENS_MAX_MM)
                ));
                self.vpc_ask();
                return view_changed();
            }
        };
        self.vpc = None;
        if lens == now {
            self.hud.cmd.message("CameraLens: lens length unchanged");
            self.sync();
            return view_changed();
        }
        self.scene.camera_mut().lens = lens;
        self.scene.refresh_wires();
        self.hud
            .cmd
            .message(format!("CameraLens: {} mm", format_num(round6(lens))));
        self.sync();
        let mut c = view_changed();
        c.upload = true;
        c
    }

    fn vpc_angle(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            self.vpc = None;
            self.hud.cmd.message("PerspectiveAngle: angle unchanged");
            self.sync();
            return view_changed();
        }
        let degrees = match text.parse::<f64>() {
            Ok(a) if a.is_finite() && a > 0.0 && a < 90.0 => a,
            _ => {
                self.hud.cmd.message(
                    "PerspectiveAngle: type an angle greater than 0 and less than 90 degrees",
                );
                self.vpc_ask();
                return view_changed();
            }
        };
        self.vpc = None;
        self.scene.camera_mut().set_half_angle_deg(degrees);
        self.scene.refresh_wires();
        self.hud.cmd.message(format!(
            "PerspectiveAngle: {} degrees",
            format_num(round6(degrees))
        ));
        self.sync();
        let mut c = view_changed();
        c.upload = true;
        c
    }
}

pub(super) fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn pane(a: &App, name: &str) -> usize {
        a.scene
            .views
            .iter()
            .position(|v| v.name == name)
            .expect("pane")
    }

    fn centre(a: &App, k: usize) -> (f64, f64) {
        let c = &a.scene.views[k].camera;
        (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0)
    }

    fn doc_state(a: &App) -> (Option<String>, usize) {
        (a.history.next_step_name(false), a.scene.doc.objects.len())
    }

    #[test]
    fn every_name_is_registered_and_has_a_help_line() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            let key = n.to_lowercase();
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&key.as_str()),
                "{n}"
            );
            assert!(crate::help_lines::help_line(n).is_some(), "{n}");
        }
    }

    /// NextViewport (#1228): four calls in four viewports come back to the start, each
    /// making the next one active (its title highlighted); cameras, CPlanes and the
    /// document are untouched; with one viewport nothing changes.
    #[test]
    fn next_viewport_cycles_and_wraps_and_touches_nothing_else() {
        let mut a = four_views();
        assert_eq!(a.scene.views.len(), 4);
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        let doc = doc_state(&a);
        let start = a.scene.active;
        let mut seen = Vec::new();
        for _ in 0..4 {
            typed(&mut a, "NextViewport\n");
            seen.push(a.scene.active);
            let k = a.scene.active;
            assert_eq!(
                last(&a),
                format!("Active viewport: {}", a.scene.views[k].name)
            );
            let lit = a.hud.marks.active_view.expect("a highlighted title");
            let title = &a.hud.marks.views[lit].1;
            assert!(
                title.contains(&a.scene.views[k].name),
                "the highlight follows: {title}"
            );
        }
        assert_eq!(seen[3], start, "four calls return to the start");
        let mut sorted = seen.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3], "each viewport once: {seen:?}");
        assert_eq!(seen[0], (start + 1) % 4, "the next in order");
        let after: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        assert_eq!(before, after, "cameras and CPlanes untouched");
        assert_eq!(doc_state(&a), doc);
        // A single viewport: nothing changes and no error.
        let mut one = crate::app::tests::app();
        one.scene.views.truncate(1);
        one.scene.active = 0;
        let lines = one.hud.cmd.transcript().len();
        typed(&mut one, "NextViewport\n");
        assert_eq!(one.scene.active, 0);
        let t = one.hud.cmd.transcript();
        let help = crate::help_lines::help_line("NextViewport").unwrap();
        let quiet = |l: &String| l == "> NextViewport" || l.ends_with(help.as_str());
        assert!(
            t[lines..].iter().all(quiet),
            "no message and no error: {t:?}"
        );
    }

    #[test]
    fn set_active_viewport_by_name_keeps_every_camera() {
        let mut a = four_views();
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        let doc = doc_state(&a);
        typed(&mut a, "SetActiveViewport front\n");
        assert_eq!(a.scene.active, pane(&a, "Front"));
        assert_eq!(last(&a), "Active viewport: Front");
        typed(&mut a, "SetActiveViewport\n");
        assert_eq!(last(&a), "Name of the viewport to make active <Front>:");
        typed(&mut a, "Right\n");
        assert_eq!(a.scene.active, pane(&a, "Right"));
        assert!(!a.scene.maximized);
        let after: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        assert_eq!(before, after);
        assert_eq!(doc_state(&a), doc);
    }

    #[test]
    fn set_active_viewport_refuses_an_unknown_name_and_asks_again() {
        let mut a = four_views();
        let k = a.scene.active;
        typed(&mut a, "SetActiveViewport\nNowhere\n");
        let t = a.hud.cmd.transcript();
        assert!(t
            .iter()
            .any(|l| l == "SetActiveViewport: no viewport named 'Nowhere'"));
        assert!(last(&a).starts_with("Name of the viewport to make active"));
        assert_eq!(a.scene.active, k);
        typed(&mut a, "\n");
        assert!(a.vpc.is_none());
        assert_eq!(a.scene.active, k);
    }

    #[test]
    fn set_active_viewport_matches_a_title_after_the_name() {
        let mut a = four_views();
        let top = pane(&a, "Top");
        a.scene.views[top].name = "Plan A".into();
        typed(&mut a, "SetActiveViewport top\n");
        assert_eq!(a.scene.active, top);
    }

    #[test]
    fn set_maximized_viewport_maximizes_the_named_one() {
        let mut a = four_views();
        typed(&mut a, "SetMaximizedViewport Right\n");
        let r = pane(&a, "Right");
        assert!(a.scene.maximized);
        assert_eq!(a.scene.active, r);
        assert_eq!(last(&a), "Viewport maximized: Right");
        let area = a.scene.area;
        let c = &a.scene.views[r].camera;
        assert_eq!([c.x0, c.y0, c.width, c.height], area);
        // Already maximized: SetActiveViewport changes which one is shown (every pane
        // fills the area in a maximized layout; only the active one is drawn).
        typed(&mut a, "SetActiveViewport Top\n");
        let t = pane(&a, "Top");
        assert!(a.scene.maximized);
        assert_eq!(a.scene.active, t);
        let c = &a.scene.views[t].camera;
        assert_eq!([c.x0, c.y0, c.width, c.height], area);
    }

    #[test]
    fn swap_view_by_click_exchanges_views_and_keeps_panes() {
        let mut a = four_views();
        let (top, persp) = (pane(&a, "Top"), pane(&a, "Perspective"));
        a.scene.active = top;
        a.scene.views[persp].camera.set_half_angle_deg(30.0);
        a.scene.views[persp].camera.cplane = crate::camera::CPLANE_FRONT;
        let (ct, cp) = (a.scene.views[top].camera, a.scene.views[persp].camera);
        let modes = (a.scene.views[top].mode, a.scene.views[persp].mode);
        let doc = doc_state(&a);
        typed(&mut a, "SwapView\n");
        assert_eq!(
            last(&a),
            "Click in the viewport to swap views with, or type its name:"
        );
        let (x, y) = centre(&a, persp);
        a.press_with(x, y, false, false);
        assert!(a.vpc.is_none());
        let (nt, np) = (a.scene.views[top].camera, a.scene.views[persp].camera);
        // The views moved...
        assert_eq!(
            (nt.rotation, nt.parallel, nt.lens),
            (cp.rotation, cp.parallel, cp.lens)
        );
        assert_eq!(
            (np.rotation, np.parallel, np.lens),
            (ct.rotation, ct.parallel, ct.lens)
        );
        assert_eq!(
            (nt.target, nt.distance, nt.cplane),
            (cp.target, cp.distance, cp.cplane)
        );
        assert_eq!(
            (np.target, np.distance, np.cplane),
            (ct.target, ct.distance, ct.cplane)
        );
        assert_eq!(a.scene.views[top].name, "Perspective");
        assert_eq!(a.scene.views[persp].name, "Top");
        // ...the panes did not.
        assert_eq!(
            [nt.x0, nt.y0, nt.width, nt.height],
            [ct.x0, ct.y0, ct.width, ct.height]
        );
        assert_eq!(
            [np.x0, np.y0, np.width, np.height],
            [cp.x0, cp.y0, cp.width, cp.height]
        );
        assert_eq!((a.scene.views[top].mode, a.scene.views[persp].mode), modes);
        assert_eq!(doc_state(&a), doc);
        assert_eq!(last(&a), "SwapView: Top and Perspective swapped");
    }

    #[test]
    fn swap_view_by_name_and_refusals() {
        let mut a = four_views();
        let (top, front) = (pane(&a, "Top"), pane(&a, "Front"));
        a.scene.active = top;
        typed(&mut a, "SwapView\nTop\n");
        assert!(last(&a).starts_with("Click in the viewport"));
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "SwapView: pick a viewport other than the one being swapped"));
        let rt = a.scene.views[front].camera.rotation;
        typed(&mut a, "Front\n");
        assert_eq!(a.scene.views[top].camera.rotation, rt);
        assert_eq!(a.scene.views[top].name, "Front");
        typed(&mut a, "MaxViewport\n");
        assert!(a.scene.maximized);
        typed(&mut a, "SwapView\n");
        assert_eq!(
            last(&a),
            "SwapView: only one viewport is showing; nothing to swap"
        );
        assert!(a.vpc.is_none());
    }

    #[test]
    fn swap_view_esc_changes_nothing() {
        let mut a = four_views();
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        typed(&mut a, "SwapView\n");
        assert!(a.vpc.is_some());
        a.vpc_cancel();
        assert!(a.vpc.is_none());
        assert_eq!(last(&a), "SwapView cancelled");
        let after: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn perspective_angle_sets_half_the_short_side_angle() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        let doc = doc_state(&a);
        typed(&mut a, "PerspectiveAngle\n");
        let shown = before.half_angle_deg();
        assert_eq!(
            last(&a),
            format!(
                "Perspective angle in degrees <{}>:",
                format_num(round6(shown))
            )
        );
        typed(&mut a, "30\n");
        assert_eq!(last(&a), "PerspectiveAngle: 30 degrees");
        let c = a.scene.views[p].camera;
        assert!((c.half_angle_deg() - 30.0).abs() < 1e-9);
        // Eye and target stay.
        assert_eq!(
            (c.target, c.rotation, c.distance),
            (before.target, before.rotation, before.distance)
        );
        // The projection really changed: the shorter side spans tan(30) at unit depth.
        let (w, h) = c.region_size();
        let half_short = c.units_per_pixel_at(1.0) * w.min(h) / 2.0;
        assert!(
            (half_short - 30f64.to_radians().tan()).abs() < 1e-9,
            "{half_short}"
        );
        assert_eq!(doc_state(&a), doc);
        // UndoView takes it back.
        typed(&mut a, "UndoView\n");
        assert_eq!(a.scene.views[p].camera.lens, before.lens);
    }

    #[test]
    fn perspective_angle_refuses_bad_angles_and_parallel_views() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let lens = a.scene.views[p].camera.lens;
        for bad in ["0", "90", "-5", "abc"] {
            typed(&mut a, &format!("PerspectiveAngle {bad}\n"));
            let t = a.hud.cmd.transcript();
            let n = t.len();
            assert_eq!(
                t[n - 2],
                "PerspectiveAngle: type an angle greater than 0 and less than 90 degrees"
            );
            assert_eq!(a.scene.views[p].camera.lens, lens);
            a.vpc_cancel();
        }
        typed(&mut a, "PerspectiveAngle\n\n");
        assert_eq!(last(&a), "PerspectiveAngle: angle unchanged");
        a.scene.active = pane(&a, "Top");
        typed(&mut a, "PerspectiveAngle 20\n");
        assert!(last(&a).starts_with("PerspectiveAngle: the active view is a parallel view"));
        assert!(a.vpc.is_none());
    }

    /// CameraLens (#1825): 35 mm gives a 35 mm lens's angle of view on the 36 mm sensor
    /// (the views' zoom factor 2 included); eye and target stay; UndoView takes it back;
    /// a parallel view and bad lengths are refused and change nothing.
    #[test]
    fn camera_lens_sets_the_lens_length() {
        use crate::camera::{SENSOR_MM, VIEWPORT_ZOOM};
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        let doc = doc_state(&a);
        typed(&mut a, "CameraLens\n");
        assert_eq!(
            last(&a),
            format!("Lens length in mm <{}>:", format_num(round6(before.lens)))
        );
        typed(&mut a, "35\n");
        assert_eq!(last(&a), "CameraLens: 35 mm");
        let c = a.scene.views[p].camera;
        assert_eq!(c.lens, 35.0);
        // The projection really changed: the longer side spans
        // zoom * sensor / (2 * lens) at unit depth.
        let (w, h) = c.region_size();
        let half_long = c.units_per_pixel_at(1.0) * w.max(h) / 2.0;
        let want = VIEWPORT_ZOOM * SENSOR_MM / (2.0 * 35.0);
        assert!((half_long - want).abs() < 1e-9, "{half_long} vs {want}");
        assert_eq!(
            (c.target, c.rotation, c.distance),
            (before.target, before.rotation, before.distance)
        );
        assert_eq!(doc_state(&a), doc);
        typed(&mut a, "UndoView\n");
        assert_eq!(a.scene.views[p].camera.lens, before.lens);
        for bad in ["0", "-5", "20000", "abc"] {
            typed(&mut a, &format!("CameraLens {bad}\n"));
            assert!(a
                .hud
                .cmd
                .transcript()
                .iter()
                .rev()
                .nth(1)
                .unwrap()
                .starts_with("CameraLens: type a lens length from 1 to 10000 mm"));
            assert_eq!(a.scene.views[p].camera.lens, before.lens);
            a.vpc_cancel();
        }
        a.scene.active = pane(&a, "Top");
        let top = a.scene.views[a.scene.active].camera;
        typed(&mut a, "CameraLens 50\n");
        assert!(last(&a).starts_with("CameraLens: the active view is a parallel view"));
        assert!(a.vpc.is_none());
        assert_eq!(a.scene.views[a.scene.active].camera, top);
    }

    fn close(a: P3, b: P3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    #[test]
    fn isometric_looks_from_each_quadrant_with_z_up() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        let doc = doc_state(&a);
        typed(&mut a, "Isometric\n");
        assert_eq!(
            last(&a),
            "Isometric view <SW> ( NE  NW  SE  SW  ZoomExtents=No ):"
        );
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Isometric: SW view");
        let r3 = 1.0 / 3f64.sqrt();
        for (q, f) in [
            ("SW", [r3, r3, -r3]),
            ("NE", [-r3, -r3, -r3]),
            ("NW", [r3, -r3, -r3]),
            ("SE", [-r3, r3, -r3]),
        ] {
            typed(&mut a, &format!("Isometric {q}\n"));
            assert_eq!(last(&a), format!("Isometric: {q} view"));
            let c = a.scene.views[p].camera;
            assert!(close(c.forward(), f), "{q} {:?}", c.forward());
            let [right, up, _] = c.view_axes();
            // World Z points up on screen: no sideways part, a positive up part.
            assert!(right[2].abs() < 1e-12 && up[2] > 0.5, "{q}");
            assert!(c.parallel);
            assert_eq!(c.cplane, crate::camera::CPLANE_TOP);
            assert_eq!((c.target, c.distance), (before.target, before.distance));
        }
        assert_eq!(doc_state(&a), doc);
        typed(&mut a, "UndoView\n");
        typed(&mut a, "UndoView\n");
        typed(&mut a, "UndoView\n");
        typed(&mut a, "UndoView\n");
        typed(&mut a, "UndoView\n");
        let c = a.scene.views[p].camera;
        assert_eq!((c.rotation, c.parallel), (before.rotation, before.parallel));
    }

    #[test]
    fn isometric_zoom_extents_frames_objects_and_refuses_junk() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        typed(&mut a, "Isometric ZoomExtents=Yes SE\n");
        assert_eq!(last(&a), "Isometric: SE view; nothing to zoom to");
        typed(&mut a, "Line\nw100,100,0\nw104,100,0\n");
        let far = a.scene.views[p].camera.distance;
        typed(&mut a, "Isometric NE\n");
        assert_eq!(a.scene.views[p].camera.distance, far);
        typed(&mut a, "Isometric\nZoomExtents\n");
        assert_eq!(
            last(&a),
            "Isometric view <SW> ( NE  NW  SE  SW  ZoomExtents=Yes ):"
        );
        typed(&mut a, "NE\n");
        let c = a.scene.views[p].camera;
        assert!((c.target[0] - 102.0).abs() < 1e-6, "{:?}", c.target);
        typed(&mut a, "Isometric North\n");
        let t = a.hud.cmd.transcript();
        assert_eq!(
            t[t.len() - 2],
            "Isometric: unknown option 'North'; type NE, NW, SE or SW"
        );
        a.vpc_cancel();
        assert!(a.vpc.is_none());
    }

    fn tilted_plane() -> [P3; 4] {
        let (s, c) = 0.6f64.sin_cos();
        [[1.0, 2.0, 3.0], [c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]]
    }

    /// B28.1 MEASURED live (LIVE-20261229 Session 3): bare SetView asks for the
    /// coordinate system, World then asks for the view; a view ends it as the typed
    /// one-liner does. CPlane / TwoPointPerspective are refused by name; Esc cancels.
    #[test]
    fn bare_set_view_prompts_for_the_system_and_the_view() {
        let mut a = four_views();
        a.scene.active = 0;
        a.sync();
        typed(&mut a, "SetView\n");
        assert_eq!(a.prompt(), "Choose coordinate system ( CPlane  World ):");
        typed(&mut a, "Top\n");
        assert_eq!(last(&a), "Choose coordinate system ( CPlane  World ):");
        typed(&mut a, "World\n");
        let world = "Choose world view ( Top  Bottom  Left  Right  Front  Back  \
                     Perspective  TwoPointPerspective ):";
        assert_eq!(a.prompt(), world);
        typed(&mut a, "TwoPointPerspective\n");
        assert_eq!(
            last(&a),
            "SetView: TwoPointPerspective is not implemented yet"
        );
        assert!(a.vpc.is_none());
        typed(&mut a, "SetView World\n");
        assert_eq!(a.prompt(), world);
        typed(&mut a, "Front\n");
        assert!(a.vpc.is_none());
        assert_eq!(a.scene.views[0].name, "Front");
        typed(&mut a, "SetView\nCPlane\n");
        assert_eq!(
            a.prompt(),
            "Choose CPlane view ( Top  Bottom  Left  Right  Front  Back ):"
        );
        typed(&mut a, "Perspective\n");
        assert!(a.vpc.is_some(), "an unknown CPlane view re-asks");
        typed(&mut a, "Top\n");
        assert!(a.vpc.is_none());
    }

    /// B28.2 MEASURED help SetView CPlane: the active view looks at the Top, Bottom,
    /// Left, Right, Front or Back of the current CPlane; its projection and CPlane do
    /// not change. On the world CPlane each is the world view's direction; on a tilted
    /// CPlane the view looks along the matching CPlane axis.
    #[test]
    fn set_view_cplane_looks_at_that_side_of_the_cplane() {
        let neg = |v: P3| [-v[0], -v[1], -v[2]];
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        a.sync();
        for v in crate::camera::NAMED_VIEWS
            .iter()
            .chain(crate::camera::OPPOSITE_VIEWS.iter())
            .filter(|v| v.name != "Perspective")
        {
            typed(&mut a, &format!("SetView CPlane {}\n", v.name));
            let c = a.scene.views[p].camera;
            let want = crate::camera::Camera::named(v.name, 1.0, 1.0).unwrap();
            assert!(close(c.forward(), want.forward()), "{}", v.name);
            assert!(close(c.view_axes()[0], want.view_axes()[0]), "{}", v.name);
        }
        let src = tilted_plane();
        a.scene.views[p].camera.cplane = src;
        let parallel = a.scene.views[p].camera.parallel;
        let [_, x, y, z] = src;
        for (name, forward, right) in [
            ("Top", neg(z), x),
            ("Bottom", z, x),
            ("Front", y, x),
            ("Back", neg(y), neg(x)),
            ("Right", neg(x), y),
            ("Left", x, neg(y)),
        ] {
            typed(&mut a, &format!("SetView CPlane {name}\n"));
            let c = a.scene.views[p].camera;
            assert!(close(c.forward(), forward), "{name}: {:?}", c.forward());
            assert!(close(c.view_axes()[0], right), "{name}");
            assert_eq!(c.cplane, src, "{name}: the CPlane stays");
            assert_eq!(c.parallel, parallel, "{name}: the projection stays");
        }
        typed(&mut a, "SetView CPlane Perspective\n");
        assert!(last(&a).contains("not Perspective"), "{}", last(&a));
    }

    #[test]
    fn synchronize_cplanes_sets_the_standard_planes_and_views() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let src = tilted_plane();
        a.scene.views[p].camera.cplane = src;
        let doc = doc_state(&a);
        typed(&mut a, "SynchronizeCPlanes\n");
        assert!(last(&a).starts_with("Click in the viewport whose construction plane"));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "SynchronizeCPlanes: 4 views set from Perspective");
        let [o, x, y, z] = src;
        let neg = |v: P3| [-v[0], -v[1], -v[2]];
        assert_eq!(a.scene.views[pane(&a, "Top")].camera.cplane, src);
        assert_eq!(
            a.scene.views[pane(&a, "Front")].camera.cplane,
            [o, x, z, neg(y)]
        );
        assert_eq!(a.scene.views[pane(&a, "Right")].camera.cplane, [o, y, z, x]);
        for n in ["Top", "Front", "Right"] {
            let c = a.scene.views[pane(&a, n)].camera;
            assert!(close(c.forward(), neg(c.cplane[3])), "{n}");
            assert!(close(c.view_axes()[0], c.cplane[1]), "{n}");
        }
        // Perspective keeps its oblique angle relative to the plane.
        let persp = crate::camera::Camera::named("Perspective", 1.0, 1.0).unwrap();
        let c = a.scene.views[p].camera;
        let f0 = persp.forward();
        let f = c.forward();
        let mapped = [0, 1, 2].map(|k| x[k] * f0[0] + y[k] * f0[1] + z[k] * f0[2]);
        assert!(close(f, mapped), "{f:?} {mapped:?}");
        assert_eq!(doc_state(&a), doc);
    }

    #[test]
    fn synchronize_cplanes_set_view_no_and_by_click() {
        let mut a = four_views();
        let t = pane(&a, "Top");
        let f = pane(&a, "Front");
        let src = tilted_plane();
        a.scene.views[t].camera.cplane = src;
        let cams: Vec<_> = a.scene.views.iter().map(|v| v.camera.rotation).collect();
        typed(&mut a, "SynchronizeCPlanes SetView=No\n");
        assert!(last(&a).ends_with("( SetView=No ):"), "{}", last(&a));
        let (x, y) = centre(&a, t);
        a.press_with(x, y, false, false);
        assert_eq!(last(&a), "SynchronizeCPlanes: 4 views set from Top");
        let now: Vec<_> = a.scene.views.iter().map(|v| v.camera.rotation).collect();
        assert_eq!(now, cams);
        assert_eq!(a.scene.views[f].camera.cplane[2], src[3]);
        typed(&mut a, "SynchronizeCPlanes SetView=Maybe\n");
        let tr = a.hud.cmd.transcript();
        assert_eq!(
            tr[tr.len() - 2],
            "SynchronizeCPlanes: SetView must be Yes or No"
        );
        a.vpc_cancel();
    }

    #[test]
    fn rotate_camera_keeps_the_eye_and_steps_six_degrees() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        let doc = doc_state(&a);
        typed(&mut a, "RotateCamera\n");
        assert_eq!(
            last(&a),
            "Rotate the camera ( Down Left Right Up ). Press Enter when done:"
        );
        typed(&mut a, "Left\n");
        let c = a.scene.views[p].camera;
        assert!(close(c.eye(), before.eye()));
        let (f0, f1) = (before.forward(), c.forward());
        let h = |f: P3| f[1].atan2(f[0]).to_degrees();
        assert!((h(f1) - h(f0) - 6.0).abs() < 1e-9, "{} {}", h(f0), h(f1));
        assert!((f1[2] - f0[2]).abs() < 1e-12);
        typed(&mut a, "Right\n");
        let c = a.scene.views[p].camera;
        assert!(close(c.forward(), f0) && close(c.target, before.target));
        typed(&mut a, "Up\n");
        let c = a.scene.views[p].camera;
        assert!(c.forward()[2] > f0[2] && close(c.eye(), before.eye()));
        let ang = (0..3)
            .map(|k| c.forward()[k] * f0[k])
            .sum::<f64>()
            .acos()
            .to_degrees();
        assert!((ang - 6.0).abs() < 1e-9, "{ang}");
        typed(&mut a, "Down\n");
        assert!(close(a.scene.views[p].camera.forward(), f0));
        typed(&mut a, &"Left ".repeat(60));
        typed(&mut a, "\n");
        let c = a.scene.views[p].camera;
        assert!(close(c.forward(), f0), "{:?}", c.forward());
        assert_eq!(
            (c.distance, c.parallel, c.cplane),
            (before.distance, before.parallel, before.cplane)
        );
        typed(&mut a, "\n");
        assert!(a.vpc.is_none());
        assert_eq!(doc_state(&a), doc);
    }

    #[test]
    fn rotate_camera_degrees_esc_and_junk() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        typed(&mut a, "RotateCamera 90\n");
        let f = a.scene.views[p].camera.forward();
        let f0 = before.forward();
        assert!(close(f, [-f0[1], f0[0], f0[2]]), "{f:?}");
        typed(&mut a, "Sideways\n");
        let t = a.hud.cmd.transcript();
        assert!(t[t.len() - 2].starts_with("RotateCamera: unknown option 'Sideways'"));
        a.vpc_cancel();
        let c = a.scene.views[p].camera;
        assert_eq!((c.target, c.rotation), (before.target, before.rotation));
        typed(&mut a, "RotateCamera\n\n");
        assert_eq!(last(&a), "RotateCamera: view unchanged");
    }

    #[test]
    fn rotate_view_orbits_the_target_by_a_sticky_angle() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        let doc = doc_state(&a);
        typed(&mut a, "RotateView\n");
        assert_eq!(
            last(&a),
            "Rotate the view ( Angle=6  Down  Left  Right  Up ). Press Enter when done:"
        );
        typed(&mut a, "Left\n");
        let c = a.scene.views[p].camera;
        assert!(close(c.target, before.target) && c.distance == before.distance);
        // The eye turned 6 degrees about world Z through the target, toward the left.
        let e0 = before.eye().map(|v| v);
        let e1 = c.eye();
        let h = |e: P3| {
            (e[1] - before.target[1])
                .atan2(e[0] - before.target[0])
                .to_degrees()
        };
        assert!((h(e1) - h(e0) + 6.0).abs() < 1e-9, "{} {}", h(e0), h(e1));
        assert!((e1[2] - e0[2]).abs() < 1e-9);
        let left = before.view_axes()[0].map(|v| -v);
        let moved: f64 = (0..3).map(|k| (e1[k] - e0[k]) * left[k]).sum();
        assert!(moved > 0.0, "the camera moved left");
        typed(&mut a, "Right\nUp\n");
        let c = a.scene.views[p].camera;
        assert!(c.eye()[2] > e0[2], "Up raises the camera");
        typed(&mut a, "Down\n");
        assert!(close(a.scene.views[p].camera.eye(), e0));
        typed(&mut a, "Angle\n");
        assert_eq!(last(&a), "Rotation angle <6>:");
        typed(&mut a, "90\nLeft\n\n");
        let e = a.scene.views[p].camera.eye();
        assert!((h(e) - h(e0) + 90.0).abs() < 1e-9, "{}", h(e));
        assert!(a.vpc.is_none());
        typed(&mut a, "RotateView\n");
        assert!(last(&a).contains("Angle=90"), "the Angle is sticky");
        a.vpc_cancel();
        assert_eq!(doc_state(&a), doc);
    }

    #[test]
    fn pan_moves_the_scene_the_named_way_and_esc_restores() {
        let mut a = four_views();
        let p = pane(&a, "Top");
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        typed(&mut a, "Pan\n");
        assert_eq!(
            last(&a),
            "Pan the view ( Down  In  Left  Out  Right  Up ). Press Enter when done:"
        );
        // A world point's screen position moves the named way.
        let q = before.target;
        let at = |a: &App| crate::snap::project(&a.scene.views[p].camera, q).unwrap();
        let (x0, y0) = at(&a);
        let step = PAN_FRACTION * before.width.min(before.height);
        typed(&mut a, "Left\n");
        let (x, y) = at(&a);
        assert!(
            (x - (x0 - step)).abs() < 1e-6 && (y - y0).abs() < 1e-6,
            "{x} {y}"
        );
        typed(&mut a, "Right\nDown\n");
        let (x, y) = at(&a);
        assert!(
            (x - x0).abs() < 1e-6 && (y - (y0 + step)).abs() < 1e-6,
            "{x} {y}"
        );
        typed(&mut a, "Up\nIn\n");
        let c = a.scene.views[p].camera;
        let fwd: f64 = (0..3)
            .map(|k| (c.target[k] - q[k]) * before.forward()[k])
            .sum();
        assert!(
            fwd > 0.0 && c.distance == before.distance,
            "In moves along the view"
        );
        a.vpc_cancel();
        let c = a.scene.views[p].camera;
        assert_eq!((c.target, c.rotation), (before.target, before.rotation));
        typed(&mut a, "Pan\n\n");
        assert_eq!(last(&a), "Pan: view unchanged");
    }
}
