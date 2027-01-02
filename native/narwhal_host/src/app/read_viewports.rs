// SPDX-License-Identifier: GPL-3.0-or-later
//! ReadViewportsFromFile (#99): this model gets the viewports of a `.narwhal` or `.3dm`
//! file. A saved Narwhal layout is restored as opening the file does; of any other `.3dm`
//! its viewport table is read, without the layout pages. The file is only read.
//!
//! OURS: no Undo step, like `4View`; lengths are converted to this model's units; a display
//! mode that is not here leaves the current one, and viewports that do not cover the view
//! area are arranged evenly, both said.
use super::docstate::DocPrompt;
use super::named_view::rotation_of;
use super::{App, Changed};
use crate::camera::{Camera, LENS_MAX_MM, LENS_MIN_MM, SENSOR_MM, VIEWPORT_ZOOM};
use crate::render::Mode;
use crate::{layout, Scene, View};
use narwhal_host_document as hd;
use std::path::Path;

pub(super) const NAME: &str = "ReadViewportsFromFile";
pub(super) const QUESTION: &str = "File to read viewports from (.narwhal or .3dm):";
/// As many construction planes as a document keeps.
const MOST: usize = 64;

/// Metres per model unit, when the units have a length.
fn metres(doc: &hd::Document) -> Option<f64> {
    const METRES: u32 = 4;
    match doc.units().0 {
        hd::CUSTOM_UNITS => doc.custom_unit_scale().ok().flatten(),
        code => hd::Document::unit_scale(code, METRES).ok(),
    }
}

/// `from`'s frame in `view`, whose rectangle on screen is known. What the file's viewport
/// shows stays visible when the two have different proportions.
fn take_camera(camera: &mut Camera, from: &hd::NamedView) -> Option<()> {
    let along = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    camera.rotation = rotation_of(from.direction, from.up)?;
    camera.parallel = from.parallel;
    let [left, right, bottom, top, near, _] = from.frustum;
    let larger = camera.width.max(camera.height);
    let half = ((right - left) / 2.0 * larger / camera.width)
        .max((top - bottom) / 2.0 * larger / camera.height);
    (half.is_finite() && half > 0.0).then_some(())?;
    let forward = camera.forward();
    let off = [0, 1, 2].map(|k| from.target[k] - from.location[k]);
    let depth = along(off, forward);
    let zoom = VIEWPORT_ZOOM * SENSOR_MM / 2.0;
    let mut centre = from.location;
    if from.parallel {
        camera.distance = half * camera.lens / zoom;
        // A parallel frustum may lie beside the line of sight.
        let [x, y, _] = camera.view_axes();
        let (u, v) = ((left + right) / 2.0, (bottom + top) / 2.0);
        centre = [0, 1, 2].map(|k| centre[k] + x[k] * u + y[k] * v);
    } else {
        (near > 0.0).then_some(())?;
        camera.lens = (zoom * near / half).clamp(LENS_MIN_MM, LENS_MAX_MM);
        if depth > 1e-9 {
            camera.distance = depth;
        }
    }
    let to = if depth > 1e-9 { depth } else { camera.distance };
    camera.target = [0, 1, 2].map(|k| centre[k] + forward[k] * to);
    (camera.target.iter().all(|v| v.is_finite()) && camera.distance > 0.0).then_some(())
}

fn quoted(names: &[String]) -> String {
    let q: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    q.join(", ")
}

impl Scene {
    /// The viewports of another application's file; what to say about them.
    fn take_file_views(&mut self, views: &[hd::NamedView]) -> Result<Vec<String>, String> {
        if views.is_empty() {
            return Err("it has no viewports".into());
        }
        let mut said = Vec::new();
        let places: Vec<_> = views.iter().map(|v| v.pane.rect).collect();
        let docked = views.iter().all(|v| !v.pane.floating);
        let rects = layout::tiled(&places).filter(|_| docked);
        if rects.is_none() {
            said.push("their places do not cover the view area: arranged evenly".to_string());
        }
        self.rects = rects.unwrap_or_else(|| layout::even(views.len()));
        let current = self.views[self.active].mode;
        let mut unknown = Vec::new();
        self.views = (views.iter().zip(1..))
            .map(|(v, id)| {
                let name = match v.name.trim() {
                    "" => format!("Viewport {id}"),
                    _ => v.name.clone(),
                };
                let mode = (Mode::IMPLEMENTED.into_iter())
                    .find(|m| m.document_id() == v.display_mode)
                    .unwrap_or_else(|| {
                        unknown.push(name.clone());
                        current
                    });
                let mut camera =
                    Camera::named("Top", self.area[2], self.area[3]).expect("a named view");
                camera.cplane = v.pane.cplane;
                View {
                    id,
                    name,
                    camera,
                    mode,
                    grid: Default::default(),
                    locked: false,
                    flat: false,
                    shade_selected: false,
                    auto_cplane: None,
                    z_buffer: false,
                }
            })
            .collect();
        let active = views.iter().position(|v| v.pane.active);
        self.active = active.unwrap_or(0);
        self.maximized = views[self.active].pane.maximized;
        self.layout_views();
        for (pane, v) in self.views.iter_mut().zip(views) {
            take_camera(&mut pane.camera, v)
                .ok_or_else(|| format!("the camera of its viewport \"{}\" is not valid", v.name))?;
        }
        if !unknown.is_empty() {
            let names = quoted(&unknown);
            let mode = current.name();
            said.push(format!(
                "display mode not known here, {mode} stays: {names}"
            ));
        }
        Ok(said)
    }
}

impl App {
    pub(super) fn read_viewports_ask(&mut self) {
        self.doc_prompt = Some(DocPrompt::ReadViewports);
        self.ask_states();
    }

    /// The typed file name.
    pub(super) fn read_viewports_input(&mut self, line: &str) -> Changed {
        if line.is_empty() {
            self.doc_prompt = Some(DocPrompt::ReadViewports);
            return self.doc_prompt_cancel();
        }
        let said = self.read_viewports(&super::nzcmds::user_path(line));
        self.hud.cmd.message(said.unwrap_or_else(|e| e));
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// What is refused changes nothing: until the last check only the viewports are
    /// replaced, and they are put back.
    pub(super) fn read_viewports(&mut self, path: &Path) -> Result<String, String> {
        let s = &self.scene;
        let before = (s.views.clone(), s.rects.clone(), s.active, s.maximized);
        let done = self.take_viewports_of(path);
        if done.is_err() {
            let s = &mut self.scene;
            (s.views, s.rects, s.active, s.maximized) = before;
            s.layout_views();
        } else {
            self.scene.refresh_wires();
        }
        done.map_err(|why| format!("{NAME}: \"{}\": {why}", path.display()))
    }

    fn take_viewports_of(&mut self, path: &Path) -> Result<String, String> {
        let file = if crate::authority::is_narwhal(path) {
            hd::Document::open_narwhal(path)
        } else {
            hd::Document::open_3dm(path)
        };
        let file = file.map_err(|e| format!("cannot be read: {}", e.message().trim()))?;
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let mut said = match file.viewport_layout() {
            Some(json) => {
                self.scene.take_layout(json)?;
                // As on opening, the planes of its CPlane edits are the current ones.
                let planes = file.viewport_cplanes().unwrap_or_default();
                for (v, plane) in self.scene.views.iter_mut().zip(planes) {
                    v.camera.cplane = plane;
                }
                Vec::new()
            }
            None => self.scene.take_file_views(file.viewport_views())?,
        };
        let n = self.scene.views.len();
        if n > MOST {
            return Err(format!("it has {n} viewports, more than {MOST}"));
        }
        let factor = match (metres(&file), metres(&a.doc)) {
            (Some(theirs), Some(ours)) => theirs / ours,
            _ => {
                said.push("lengths as in the file, its units or this model's have none".into());
                1.0
            }
        };
        for v in &mut self.scene.views {
            let c = &mut v.camera;
            c.target = c.target.map(|x| x * factor);
            c.cplane[0] = c.cplane[0].map(|x| x * factor);
            c.distance *= factor;
        }
        // The document keeps the planes once one was set: those of the old viewports would
        // come back. This also checks the new ones, so it is done on both ways, and ends
        // the links of planes that went with an object (MPlane).
        let planes: Vec<_> = self.scene.views.iter().map(|v| v.camera.cplane).collect();
        let bad = |_| "the construction plane of one of its viewports is not valid".to_string();
        a.doc.replace_viewport_cplanes(&planes).map_err(bad)?;
        let names: Vec<String> = self.scene.views.iter().map(|v| v.name.clone()).collect();
        let what = if n == 1 { "viewport" } else { "viewports" };
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        said.insert(
            0,
            format!("{NAME}: {n} {what} from \"{file}\": {}", quoted(&names)),
        );
        Ok(said.join(". "))
    }
}

#[cfg(test)]
#[path = "read_viewports_tests.rs"]
mod tests;
