// SPDX-License-Identifier: GPL-3.0-or-later
//! Prototype native host (stage 1): reads a document through openNURBS, draws it with
//! wgpu (grid, shaded, wireframe), navigates with the app's navigation rules and picks
//! objects with the selection core. Display data only: the document's exact NURBS
//! geometry is never replaced by the meshes and polylines drawn here.

pub mod camera;
pub mod cmdline;
pub mod document;
pub mod pick;
pub mod render;
pub mod tess;
pub mod ui;

use camera::Camera;
use document::Document;
use render::{Gpu, Mode, Renderer};
use tess::{Shaded, Wires};

/// A loaded document with its display data and view.
pub struct Scene {
    pub doc: Document,
    pub shaded: Shaded,
    pub wires: Wires,
    pub camera: Camera,
    pub selected: Option<u32>,
    wire_ppu: f64,
}

/// OURS (the app's `should_retessellate` idea): rebuild wires when the on-screen scale
/// changes by more than this factor.
pub const WIRE_REBUILD_FACTOR: f64 = 1.5;

impl Scene {
    pub fn new(doc: Document, width: f64, height: f64) -> Self {
        let shaded = tess::shade(&doc);
        let mut camera = Camera::new(width, height);
        let coarse = tess::wires(&doc, 0.0);
        if let Some((lo, hi)) = tess::bounds(&shaded, &coarse) {
            camera.zoom_extents(lo, hi);
        }
        let ppu = camera.pixels_per_unit();
        Self {
            wires: tess::wires(&doc, ppu),
            doc,
            shaded,
            camera,
            selected: None,
            wire_ppu: ppu,
        }
    }

    /// Re-samples wires if the view scale moved enough; true when rebuilt.
    pub fn refresh_wires(&mut self) -> bool {
        let ppu = self.camera.pixels_per_unit();
        let ratio = ppu / self.wire_ppu;
        if !(1.0 / WIRE_REBUILD_FACTOR..=WIRE_REBUILD_FACTOR).contains(&ratio) {
            self.wires = tess::wires(&self.doc, ppu);
            self.wire_ppu = ppu;
            return true;
        }
        false
    }

    pub fn centre(&self) -> tess::P3 {
        tess::bounds(&self.shaded, &self.wires)
            .map(|(lo, hi)| [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0))
            .unwrap_or([0.0; 3])
    }

    /// Per-object colours: faces use the object colour; wires are dark in shaded mode
    /// (OURS) and the object colour in wireframe; the selection is highlighted.
    pub fn colors(&self, mode: Mode, wires: bool) -> Vec<[f32; 4]> {
        self.doc
            .objects
            .iter()
            .enumerate()
            .map(|(k, o)| {
                if self.selected == Some(k as u32) {
                    return render::SELECTED;
                }
                let c = o.color.map(|v| v as f32 / 255.0);
                // OURS: black (the default layer colour) would shade as a silhouette; faces
                // fall back to a neutral material grey.
                let c = if !wires && c[0] + c[1] + c[2] < 0.15 {
                    [0.8, 0.8, 0.8, 1.0]
                } else {
                    c
                };
                let curve = matches!(o.geometry, document::Geometry::Curve(_));
                if wires && mode == Mode::Shaded && !curve {
                    [0.0, 0.0, 0.0, 1.0]
                } else {
                    c
                }
            })
            .collect()
    }

    pub fn upload(&self, gpu: &Gpu, renderer: &mut Renderer) {
        renderer.set_scene(
            gpu,
            self.centre(),
            &self.shaded,
            &self.colors(renderer.mode, false),
        );
        renderer.set_wires(gpu, &self.wires, &self.colors(renderer.mode, true));
    }

    pub fn pick(&self, x: f64, y: f64) -> Option<pick::Pick> {
        pick::pick(&self.camera, &self.shaded, &self.wires, x, y)
    }
}

/// What a submitted command line does in this host.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCommand {
    SetMode(Mode),
    /// A line for the transcript (unknown or not-yet-implemented commands).
    Message(String),
}

/// The host's command table (stage 2: display mode only). Case-insensitive like the
/// app's command names. `SetDisplayMode` is Rhino's command; its interactive
/// `Mode=` prompt is not implemented, so the mode is given on the same line.
pub fn host_command(line: &str) -> HostCommand {
    let mut words = line.split_whitespace();
    let name = words.next().unwrap_or("").trim_start_matches(['_', '-']);
    if name.eq_ignore_ascii_case("SetDisplayMode") {
        let mode = words
            .next()
            .map(|m| m.trim_start_matches("Mode=").to_ascii_lowercase());
        return match mode.as_deref() {
            Some("wireframe") => HostCommand::SetMode(Mode::Wireframe),
            Some("shaded") => HostCommand::SetMode(Mode::Shaded),
            _ => HostCommand::Message(
                "SetDisplayMode: type \"SetDisplayMode Wireframe\" or \"SetDisplayMode Shaded\" (the Mode prompt is not implemented yet)".into(),
            ),
        };
    }
    HostCommand::Message(format!("Unknown command: {name}"))
}

/// Applies a submitted line to the scene; returns the new mode if it changed.
pub fn run_line(ui: &mut ui::HostUi, line: &str, mode: Mode) -> Mode {
    match host_command(line) {
        HostCommand::SetMode(m) => m,
        HostCommand::Message(msg) => {
            ui.cmd.message(msg);
            mode
        }
    }
}

/// Feeds typed text to the command line (`\n` is Enter): headless scripting and tests.
/// Returns the display mode after any submitted commands.
pub fn type_text(ui: &mut ui::HostUi, text: &str, mut mode: Mode) -> Mode {
    use narwhal_ui_core::routing::Key;
    for ch in text.chars() {
        let (key, t) = match ch {
            '\n' => (Key::Ret, String::new()),
            ' ' => (Key::Space, " ".into()),
            c => (Key::Other, c.to_string()),
        };
        if let ui::Action::Run(line) = ui.key(key, 0, &t) {
            mode = run_line(ui, &line, mode);
        }
    }
    mode
}
