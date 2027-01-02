// SPDX-License-Identifier: GPL-3.0-or-later
//! ViewportProperties (#99): the active viewport's projection, lens, camera and target, in
//! one window (`narwhal_host_chrome::panels::viewport_dialog`). `-ViewportProperties`, text
//! on the command's line, or no window asks for the same values on the command line.
//!
//! A view setting: the document is not touched, and `UndoView` takes all of it back at once.
//!
//! OURS: the layout and the prompts; the camera and the target are world points; when the
//! direction changes the view stands upright (world Z up), and one that looks straight up or
//! down turns there the shortest way; the distance sets the scale of a parallel view, as it
//! does everywhere in this app.
use super::dialogs::Purpose;
use super::viewport_cmds::{round6, Running};
use super::{App, Changed};
use crate::camera::{Camera, LENS_MAX_MM, LENS_MIN_MM};
use crate::tess::P3;
use narwhal_command_core::text::{format_num, repr};
use narwhal_host_chrome::panels::dialog::Dialog;
use narwhal_host_chrome::panels::viewport_dialog::{ViewportDialog, ViewportEdit};

pub(super) const NAME: &str = "ViewportProperties";

/// What the command line asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Ask {
    /// Enter applies, or an option.
    Option,
    Lens,
    Camera,
    Target,
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn number(v: f64) -> String {
    format_num(round6(v))
}

fn point(p: P3) -> String {
    p.map(number).join(",")
}

fn projection(parallel: bool) -> &'static str {
    if parallel {
        "Parallel"
    } else {
        "Perspective"
    }
}

/// `cam` with `edit`, or why that is no view.
fn edited(cam: &Camera, edit: &ViewportEdit) -> Result<Camera, String> {
    let mut c = *cam;
    c.parallel = edit.parallel;
    if let (Some(lens), false) = (edit.lens, c.parallel) {
        if !(LENS_MIN_MM..=LENS_MAX_MM).contains(&lens) {
            return Err(format!(
                "the lens length must be from {} to {} mm",
                format_num(LENS_MIN_MM),
                format_num(LENS_MAX_MM)
            ));
        }
        c.lens = lens;
    }
    if edit.camera.iter().chain(&edit.target).all(Option::is_none) {
        return Ok(c);
    }
    let pick = |new: [Option<f64>; 3], now: P3| [0, 1, 2].map(|k| new[k].unwrap_or(now[k]));
    let (eye, target) = (pick(edit.camera, cam.eye()), pick(edit.target, cam.target));
    if !c.look_from(eye, target) {
        return Err("the camera and the target must be two different places".into());
    }
    Ok(c)
}

fn typed_point(text: &str) -> Option<[Option<f64>; 3]> {
    let v: Vec<f64> = text
        .split(',')
        .map(|n| n.trim().parse().ok().filter(|n: &f64| n.is_finite()))
        .collect::<Option<_>>()?;
    Some(<[f64; 3]>::try_from(v).ok()?.map(Some))
}

/// One option, `name` with its `value`; `Ok(Some)`: its value is asked for next.
fn option(edit: &mut ViewportEdit, name: &str, value: &str) -> Result<Option<Ask>, String> {
    let is = |n: &str| name.eq_ignore_ascii_case(n);
    if is("Projection") {
        edit.parallel = match value.to_ascii_lowercase().as_str() {
            "" => !edit.parallel,
            "parallel" => true,
            "perspective" => false,
            _ => return Err("Projection must be Parallel or Perspective".into()),
        };
    } else if is("LensLength") {
        if edit.parallel {
            return Err("the lens length applies to perspective views only".into());
        }
        if value.is_empty() {
            return Ok(Some(Ask::Lens));
        }
        let lens = value.parse().ok().filter(|l: &f64| l.is_finite());
        edit.lens = Some(lens.ok_or("type the lens length in mm")?);
    } else if is("CameraLocation") || is("TargetLocation") {
        let camera = is("CameraLocation");
        if value.is_empty() {
            return Ok(Some(if camera { Ask::Camera } else { Ask::Target }));
        }
        let p = typed_point(value).ok_or("type the place as X,Y,Z in world coordinates")?;
        *(if camera {
            &mut edit.camera
        } else {
            &mut edit.target
        }) = p;
    } else {
        return Err(format!("unknown option {}", repr(name)));
    }
    Ok(None)
}

impl App {
    /// The title and the size of viewport `k`.
    fn viewport_about(&self, k: usize) -> String {
        let v = &self.scene.views[k];
        let (w, h) = (v.camera.width.round(), v.camera.height.round());
        format!("{}, {w} x {h} pixels", v.label())
    }

    /// ViewportProperties; `dashed`: on the command line.
    pub(super) fn viewport_props_command(&mut self, rest: &str, dashed: bool) -> Changed {
        let k = self.scene.active;
        let cam = self.scene.views[k].camera;
        let rest = rest.trim();
        if dashed || !rest.is_empty() || self.hud.chrome.is_none() {
            let edit = ViewportEdit {
                parallel: cam.parallel,
                ..Default::default()
            };
            self.vpc = Some(Running::Properties(k, edit, Ask::Option));
            if rest.is_empty() {
                self.vpc_ask();
                return redraw();
            }
            return self.viewport_props_input(k, edit, Ask::Option, rest);
        }
        let (eye, to) = (cam.eye(), cam.target);
        let values = [cam.lens, eye[0], eye[1], eye[2], to[0], to[1], to[2]].map(number);
        let dialog = ViewportDialog::new(self.viewport_about(k), cam.parallel, values);
        self.open_dialog(Dialog::Viewport(Box::new(dialog)), Purpose::Viewport(k));
        redraw()
    }

    pub(super) fn viewport_props_prompt(&self, k: usize, edit: &ViewportEdit, ask: Ask) -> String {
        let cam = &self.scene.views[k].camera;
        let shown =
            |new: [Option<f64>; 3], now: P3| point([0, 1, 2].map(|i| new[i].unwrap_or(now[i])));
        let lens = number(edit.lens.unwrap_or(cam.lens));
        let camera = shown(edit.camera, cam.eye());
        let target = shown(edit.target, cam.target);
        match ask {
            Ask::Lens => format!("Lens length in mm <{lens}>:"),
            Ask::Camera => format!("Camera location as X,Y,Z in world coordinates <{camera}>:"),
            Ask::Target => format!("Target location as X,Y,Z in world coordinates <{target}>:"),
            Ask::Option => {
                let lens = if edit.parallel {
                    String::new()
                } else {
                    format!("  LensLength={lens}")
                };
                format!(
                    "Viewport {}. Press Enter to apply ( Projection={}{lens}  \
                     CameraLocation={camera}  TargetLocation={target} ):",
                    self.viewport_about(k),
                    projection(edit.parallel),
                )
            }
        }
    }

    /// A line typed, or an option clicked, at one of the prompts.
    pub(super) fn viewport_props_input(
        &mut self,
        k: usize,
        mut edit: ViewportEdit,
        ask: Ask,
        text: &str,
    ) -> Changed {
        let mut next = Ask::Option;
        let read = match ask {
            Ask::Option if text.is_empty() => match self.viewport_props_apply(k, &edit) {
                Ok(c) => {
                    self.vpc = None;
                    return c;
                }
                Err(e) => Err(e),
            },
            Ask::Option => text.split_whitespace().try_for_each(|word| {
                let (name, value) = word.split_once('=').unwrap_or((word, ""));
                if let Some(ask) = option(&mut edit, name, value)? {
                    next = ask;
                }
                Ok(())
            }),
            // Enter keeps the value shown.
            _ if text.is_empty() => Ok(()),
            _ => {
                let name = match ask {
                    Ask::Lens => "LensLength",
                    Ask::Camera => "CameraLocation",
                    _ => "TargetLocation",
                };
                option(&mut edit, name, text).map(|_| ())
            }
        };
        if let Err(e) = read {
            self.hud.cmd.message(format!("{NAME}: {e}"));
            next = ask;
        }
        self.vpc = Some(Running::Properties(k, edit, next));
        self.vpc_ask();
        redraw()
    }

    /// OK in the window: it stays open, with the reason, when this cannot be.
    pub(super) fn viewport_props_ok(&mut self, k: usize, edit: &ViewportEdit) -> Changed {
        match self.viewport_props_apply(k, edit) {
            Ok(c) => {
                self.hud.dialog = None;
                self.dialog_purpose = None;
                c
            }
            Err(e) => {
                if let Some(Dialog::Viewport(d)) = self.hud.dialog.as_mut() {
                    d.error = e;
                }
                redraw()
            }
        }
    }

    fn viewport_props_apply(&mut self, k: usize, edit: &ViewportEdit) -> Result<Changed, String> {
        let now = self.scene.views[k].camera;
        let cam = edited(&now, edit)?;
        if cam == now {
            self.hud.cmd.message(format!("{NAME}: view unchanged"));
            self.sync();
            return Ok(redraw());
        }
        self.scene.views[k].camera = cam;
        self.scene.refresh_wires();
        let lens = if cam.parallel {
            String::new()
        } else {
            format!(", lens {} mm", number(cam.lens))
        };
        self.hud.cmd.message(format!(
            "{NAME}: {}{lens}, camera {}, target {}",
            projection(cam.parallel),
            point(cam.eye()),
            point(cam.target)
        ));
        self.sync();
        Ok(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }
}
