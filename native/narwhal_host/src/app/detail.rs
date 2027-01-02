// SPDX-License-Identifier: GPL-3.0-or-later
//! Detail (#1778): a window on a layout page that shows the model through its own camera
//! (`narwhal_host_document::details`), from two corners on the page that the active viewport
//! shows. One Undo step. And the mouse on a shown page (`crate::page_view`): any drag moves
//! it, the wheel zooms it, a press picks a corner and never an object of the model.
//!
//! OURS: corners are in millimetres from the page's lower left corner, and one beside the
//! page is moved to its edge. A parallel detail looks from the top. Its `Scale` is page
//! length : model length, is kept with the detail, and is `Fit` when it is not given. A
//! perspective detail looks as the Perspective viewport does at first, and always fits.
//! A detail cannot be moved, resized or worked in yet.
use super::docstate::DocPrompt;
use super::measure::fmt_g;
use super::{App, Changed};
use crate::camera::{rotate, LENS_MM, SENSOR_MM, VIEWPORT_ZOOM, VIEW_PERSP, VIEW_TOP};
use narwhal_host_document as hd;
use narwhal_host_document::details::Detail;

pub(super) const NAME: &str = "Detail";
/// The model fills this part of a detail that fits it.
const FILLED: f64 = 0.9;

/// How a new detail shows the model.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Look {
    perspective: bool,
    /// Page length : model length; `None` fits the model.
    scale: Option<f64>,
}

/// `Detail` waiting for a corner, or for the value of Scale.
#[derive(Clone, Debug)]
pub(super) struct Asked {
    page: hd::Id,
    page_name: String,
    size_mm: [f64; 2],
    look: Look,
    first: Option<[f64; 2]>,
    scale_next: bool,
}

impl Asked {
    pub(super) fn question(&self) -> String {
        let scale = self.look.scale.map_or("Fit".into(), |s| fmt_g(s, 6));
        if self.scale_next {
            return format!("Scale, page length : model length, or Fit <{scale}>:");
        }
        let way = match self.look.perspective {
            true => "Projection=Perspective".to_string(),
            false => format!("Projection=Parallel  Scale={scale}"),
        };
        match self.first {
            None => format!(
                "First corner of the detail on \"{}\", in mm: ( {way} )",
                self.page_name
            ),
            Some(_) => format!("Opposite corner, in mm: ( {way} )"),
        }
    }

    fn corner(&self, p: [f64; 2]) -> [f64; 2] {
        [0, 1].map(|k| p[k].clamp(0.0, self.size_mm[k]))
    }

    fn set_scale(&mut self, text: &str) -> Result<(), String> {
        if text.eq_ignore_ascii_case("Fit") {
            self.look.scale = None;
            return Ok(());
        }
        let number = |t: &str| {
            let v = t.trim().parse::<f64>().ok();
            v.filter(|v| *v > 0.0 && v.is_finite())
        };
        let value = match text.split_once(':') {
            Some((page, model)) => number(page).zip(number(model)).map(|(p, m)| p / m),
            None => number(text),
        };
        let wrong = || "Scale is a number above 0, page:model such as 1:50, or Fit".to_string();
        self.look.scale = Some(value.ok_or_else(wrong)?);
        Ok(())
    }
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// `Detail`, typed with or without its answers: "Detail 20,20 180,140 Scale=1:10".
    pub(super) fn detail_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last(NAME);
        let Some(page) = self.scene.views[self.scene.active].page() else {
            self.hud.cmd.message(format!(
                "{NAME}: the active viewport shows the model; a detail needs a layout page \
                 (Layout adds one, Layouts Show shows it)"
            ));
            self.sync();
            return redraw();
        };
        let asked = Asked {
            page: page.id,
            page_name: page.name.clone(),
            size_mm: page.size_mm,
            look: Look::default(),
            first: None,
            scale_next: false,
        };
        if rest.is_empty() {
            return self.detail_ask(asked);
        }
        self.detail_input(asked, rest)
    }

    fn detail_ask(&mut self, asked: Asked) -> Changed {
        self.doc_prompt = Some(DocPrompt::Detail(asked));
        self.ask_states();
        redraw()
    }

    fn detail_wrong(&mut self, asked: Asked, why: &str) -> Changed {
        self.hud.cmd.message(format!("{NAME}: {why}"));
        self.detail_ask(asked)
    }

    /// Typed corners and options, in any order. Enter without a word ends the command.
    pub(super) fn detail_input(&mut self, mut asked: Asked, line: &str) -> Changed {
        if std::mem::take(&mut asked.scale_next) {
            if line.is_empty() {
                return self.detail_ask(asked);
            }
            return match asked.set_scale(line) {
                Ok(()) => self.detail_ask(asked),
                Err(e) => self.detail_wrong(asked, &e),
            };
        }
        if line.is_empty() {
            self.doc_prompt = Some(DocPrompt::Detail(asked));
            return self.doc_prompt_cancel();
        }
        let mut corners = Vec::new();
        for word in line.split_whitespace() {
            let (key, value) = match word.split_once('=') {
                Some((k, v)) => (k, Some(v)),
                None => (word, None),
            };
            let set = if key.eq_ignore_ascii_case("Scale") {
                match value {
                    _ if asked.look.perspective => {
                        Err("Scale is only for Projection=Parallel".to_string())
                    }
                    Some(v) => asked.set_scale(v),
                    None => {
                        asked.scale_next = true;
                        Ok(())
                    }
                }
            } else if key.eq_ignore_ascii_case("Projection") {
                // Without a value the other one.
                let other = match asked.look.perspective {
                    true => "Parallel",
                    false => "Perspective",
                };
                let value = value.unwrap_or(other);
                let known = ["Parallel", "Perspective"];
                match known.iter().position(|k| k.eq_ignore_ascii_case(value)) {
                    Some(1) if asked.look.scale.is_some() => {
                        Err("a perspective detail has no Scale (Scale=Fit takes it away)".into())
                    }
                    Some(k) => {
                        asked.look.perspective = k == 1;
                        Ok(())
                    }
                    None => Err("Projection is Parallel or Perspective".into()),
                }
            } else {
                let xy: Option<Vec<f64>> = word.split(',').map(|t| t.parse().ok()).collect();
                match xy.as_deref() {
                    Some(&[x, y]) if x.is_finite() && y.is_finite() => {
                        corners.push([x, y]);
                        Ok(())
                    }
                    _ => Err(format!("\"{word}\" is not a corner x,y in mm or an option")),
                }
            };
            if let Err(e) = set {
                return self.detail_wrong(asked, &e);
            }
        }
        if corners.len() + usize::from(asked.first.is_some()) > 2 {
            return self.detail_wrong(asked, "a detail has two corners");
        }
        if corners.is_empty() {
            return self.detail_ask(asked);
        }
        self.detail_corners(asked, &corners)
    }

    fn detail_corners(&mut self, mut asked: Asked, corners: &[[f64; 2]]) -> Changed {
        for &p in corners {
            let p = asked.corner(p);
            let Some(q) = asked.first else {
                asked.first = Some(p);
                continue;
            };
            let low = [0, 1].map(|k| p[k].min(q[k]));
            let high = [0, 1].map(|k| p[k].max(q[k]));
            if low.iter().zip(high).any(|(l, h)| h - l < 1e-6) {
                return self.detail_wrong(asked, "the two corners need a width and a height");
            }
            let said = self.add_detail(&asked, [low[0], low[1], high[0], high[1]]);
            let said = said.unwrap_or_else(|e| e);
            self.doc_prompt = None;
            self.hud.cmd.message(format!("{NAME}: {said}"));
            self.sync();
            return redraw();
        }
        self.detail_ask(asked)
    }

    fn add_detail(&mut self, asked: &Asked, rect: [f64; 4]) -> Result<String, String> {
        let d = self.new_detail(rect, &asked.look)?;
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let lock = asked.look.scale.is_some();
        a.step(NAME, |t| {
            let layer = t.document().current_layer();
            t.add_detail(asked.page, &d, lock, layer)
        })?;
        let [w, h] = [rect[2] - rect[0], rect[3] - rect[1]].map(|v| fmt_g(v, 6));
        let how = d.scale.map_or("perspective".into(), |s| {
            format!("from the top at scale {}", fmt_g(s, 4))
        });
        Ok(format!("{w} x {h} mm on \"{}\", {how}", asked.page_name))
    }

    /// A detail in `rect` (left, bottom, right and top in mm) that shows the whole model, or
    /// its middle at the scale that is asked for.
    pub(super) fn new_detail(&self, rect: [f64; 4], look: &Look) -> Result<Detail, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let all: Vec<usize> = (0..self.scene.doc.objects.len()).collect();
        // OURS: an empty model is taken as ten units wide.
        let (lo, hi) = self.view_bounds(&all).unwrap_or(([-5.0; 3], [5.0; 3]));
        let middle = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
        let size = [0, 1, 2].map(|k| hi[k] - lo[k]);
        let [w, h] = [rect[2] - rect[0], rect[3] - rect[1]];
        let radius = size.iter().map(|s| s * s).sum::<f64>().sqrt() / 2.0;
        let radius = if radius > 0.0 { radius } else { 5.0 };
        let q = match look.perspective {
            true => VIEW_PERSP,
            false => VIEW_TOP,
        };
        let n = q.iter().map(|c| c * c).sum::<f64>().sqrt();
        let q = q.map(|c| c / n);
        let (half, back, near) = if look.perspective {
            // As wide as a viewport's view across the longer side.
            let wide = VIEWPORT_ZOOM * SENSOR_MM / (2.0 * LENS_MM);
            let slope = [w, h].map(|s| wide * s / w.max(h));
            let narrow = slope[0].min(slope[1]);
            let back = radius / FILLED / narrow.atan().sin();
            let near = back * 1e-2;
            (slope.map(|s| s * near), back, near)
        } else {
            let scale = look.scale.unwrap_or_else(|| {
                let unit = a.doc.model_unit_mm();
                let each = [w / size[0], h / size[1]].map(|s| s * FILLED / unit);
                let fit = each[0].min(each[1]);
                match fit.is_finite() {
                    true => fit,
                    false => w.min(h) * FILLED / (2.0 * radius * unit),
                }
            });
            let half = a.doc.detail_half_size(w, h, scale);
            let back = 2.0 * (radius + half[0].max(half[1]));
            (half, back, back * 1e-2)
        };
        let forward = rotate(q, [0.0, 0.0, -1.0]);
        let eye = [0, 1, 2].map(|k| middle[k] - forward[k] * back);
        let view = hd::NamedView::new(
            NAME,
            !look.perspective,
            eye,
            forward,
            rotate(q, [0.0, 1.0, 0.0]),
            [
                -half[0],
                half[0],
                -half[1],
                half[1],
                near,
                back * 2.0 + radius,
            ],
            middle,
        );
        let scale = (!look.perspective).then(|| w / (2.0 * half[0] * a.doc.model_unit_mm()));
        Ok(Detail {
            rect_mm: rect,
            scale,
            view,
        })
    }

    /// A left press in a viewport, when that is a matter of a page: None otherwise.
    pub(super) fn page_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        let k = self.scene.pane_at(x, y)?;
        let v = &self.scene.views[k];
        let at = v.page().map(|p| (p.id, p.at(&v.camera, x, y)));
        let asked = match &self.doc_prompt {
            Some(DocPrompt::Detail(d)) if !d.scale_next => Some(d.clone()),
            _ => None,
        };
        match (asked, at) {
            (Some(d), Some((page, p))) if page == d.page => Some(self.detail_corners(d, &[p])),
            (Some(d), _) => {
                let why = format!("pick the corner on the page \"{}\"", d.page_name);
                Some(self.detail_wrong(d, &why))
            }
            // OURS: there is nothing to pick on a page yet.
            (None, Some(_)) => {
                self.sync();
                Some(redraw())
            }
            (None, None) => None,
        }
    }

    /// A drag of the right or middle button in the active viewport, when it shows a page.
    pub(super) fn page_drag(&mut self, dx: f64, dy: f64, mods: u32) -> Option<Changed> {
        let v = &mut self.scene.views[self.scene.active];
        let pane = v.camera;
        let page = v.page_mut()?;
        if mods == crate::camera::MOD_CTRL {
            let middle = [pane.x0 + pane.width / 2.0, pane.y0 + pane.height / 2.0];
            page.zoom(&pane, middle[0], middle[1], (-dy / 200.0).exp());
        } else {
            page.pan(&pane, dx, dy);
        }
        self.sync();
        Some(redraw())
    }

    /// The wheel over viewport `k`. False: it shows the model.
    pub(super) fn page_wheel(&mut self, k: usize, x: f64, y: f64, notches: f64) -> bool {
        let v = &mut self.scene.views[k];
        let pane = v.camera;
        let Some(page) = v.page_mut() else {
            return false;
        };
        page.zoom(&pane, x, y, crate::camera::WHEEL_ZOOM_FACTOR.powf(notches));
        self.sync();
        true
    }

    /// The model returns to the active viewport.
    pub(super) fn hide_page(&mut self) -> String {
        let v = &mut self.scene.views[self.scene.active];
        match v.hide_page() {
            Some(name) => format!("\"{name}\" is no longer shown"),
            None => "the active viewport shows the model already".into(),
        }
    }

    /// The rectangle from the first corner to the cursor.
    pub(super) fn detail_marks(&self, marks: &mut crate::ui::Marks) {
        let Some(DocPrompt::Detail(d)) = &self.doc_prompt else {
            return;
        };
        let (Some(first), Some((x, y))) = (d.first, self.cursor) else {
            return;
        };
        let Some(v) = self.scene.pane_at(x, y).map(|k| &self.scene.views[k]) else {
            return;
        };
        let Some(page) = v.page().filter(|p| p.id == d.page) else {
            return;
        };
        let (a, b) = (
            page.pixel(&v.camera, first),
            page.pixel(&v.camera, d.corner(page.at(&v.camera, x, y))),
        );
        let corners = [a, (b.0, a.1), b, (a.0, b.1)];
        for k in 0..4 {
            if let Some(seg) = super::clip(&v.camera, corners[k], corners[(k + 1) % 4]) {
                marks.preview.push(seg);
            }
        }
    }
}

#[cfg(test)]
#[path = "detail_tests.rs"]
mod tests;
