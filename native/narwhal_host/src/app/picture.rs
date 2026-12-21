// SPDX-License-Identifier: GPL-3.0-or-later
//! Picture (reference images) and ViewCaptureToFile.
//!
//! MEASURED (help: commands/picture): select an image, "Pick the first corner of the
//! plane. Pick the other corner, or type the length. The defining rectangle retains the
//! same aspect (length to width) ratio as the image." "A Picture material will be
//! created." The rectangle lies in the active construction plane; its width is the
//! second corner's offset along the CPlane x axis and its height follows the image's
//! aspect, on the side of the second corner (DERIVED from "retains the same aspect").
//! The image is embedded in the document (host_document `add_picture`), so it is saved
//! with it. PNG and JPEG images are implemented (JPEG: zune-jpeg, pure Rust); others
//! are refused by name.
//!
//! Options (MEASURED help wording; typed at the first-corner prompt). Every option keeps
//! the image aspect (the help's "retains the same aspect"), so a third point only gives
//! the side the picture lies on (DERIVED):
//! * 3Point: two adjacent corners, then a location on the opposite side;
//! * EdgeMidpoint: the midpoint of the first edge, an end of the edge, then a location
//!   on the opposite side;
//! * Vertical: two corners of the bottom edge; the picture stands perpendicular to the
//!   construction plane, upward along its z axis;
//! * Center: the center, then a corner (the width is twice the corner's CPlane-x offset);
//! * AroundCurve: not implemented yet (refused by name).
//!
//! `Picture` with no path waits for a typed path, or Ctrl+V for the clipboard image.
//!
//! `ViewCaptureToFile <path>` writes the active viewport as a PNG of its own size
//! (OURS: none of the reference Picture options -- width, height, scale, transparent background --
//! yet). The host renders it offscreen when the frame is serviced ([`App::take_capture`]).
use super::{App, Changed};
use std::path::PathBuf;

type P3 = [f64; 3];

pub(super) struct Pending {
    path: String,
    bytes: Vec<u8>,
    image: std::sync::Arc<crate::document::Picture>,
    aspect: f64,
    first: Option<P3>,
    /// Points after the first (3Point and EdgeMidpoint take two more).
    more: Vec<P3>,
    mode: Shape,
    /// The active CPlane's x, y and z axes.
    axes: [P3; 3],
}

/// How the picked points define the rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Corners,
    ThreePoint,
    EdgeMidpoint,
    Vertical,
    Center,
}

impl Shape {
    /// Points after the first.
    fn more(self) -> usize {
        match self {
            Shape::ThreePoint | Shape::EdgeMidpoint => 2,
            _ => 1,
        }
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// The rectangle on edge `p` -> `q` (width), extending toward `side`'s side by the image
/// aspect: (corner, x edge, y edge). None when degenerate.
pub(crate) fn edge_rectangle(p: P3, q: P3, side: P3, aspect: f64) -> Option<(P3, P3, P3)> {
    let x = sub(q, p);
    let w = len(x);
    if w < 1e-12 || !w.is_finite() {
        return None;
    }
    let u = x.map(|c| c / w);
    let d = sub(side, p);
    let along = dot(d, u);
    let perp = [0, 1, 2].map(|k| d[k] - along * u[k]);
    let n = len(perp);
    if n < 1e-12 {
        return None;
    }
    let h = w * aspect;
    Some((p, x, perp.map(|c| c / n * h)))
}

/// The picture rectangle for `shape` from its points (`pts[0]` first).
pub(crate) fn shaped(shape: Shape, pts: &[P3], axes: [P3; 3], aspect: f64) -> Option<(P3, P3, P3)> {
    match (shape, pts) {
        (Shape::Corners, [p, q]) => rectangle(*p, *q, [axes[0], axes[1]], aspect),
        (Shape::ThreePoint, [p, q, s]) => edge_rectangle(*p, *q, *s, aspect),
        (Shape::EdgeMidpoint, [m, e, s]) => {
            let start = [0, 1, 2].map(|k| 2.0 * m[k] - e[k]);
            edge_rectangle(start, *e, *s, aspect)
        }
        (Shape::Vertical, [p, q]) => {
            // The bottom edge in the CPlane; the picture rises along its z axis.
            let d = sub(*q, *p);
            let flat = [0, 1, 2].map(|k| d[k] - dot(d, axes[2]) * axes[2][k]);
            let q = [0, 1, 2].map(|k| p[k] + flat[k]);
            let up = [0, 1, 2].map(|k| p[k] + axes[2][k]);
            edge_rectangle(*p, q, up, aspect)
        }
        (Shape::Center, [c, q]) => {
            let w = 2.0 * dot(sub(*q, *c), axes[0]).abs();
            if w < 1e-12 || !w.is_finite() {
                return None;
            }
            let h = w * aspect;
            let corner = [0, 1, 2].map(|k| c[k] - w / 2.0 * axes[0][k] - h / 2.0 * axes[1][k]);
            Some((corner, axes[0].map(|v| v * w), axes[1].map(|v| v * h)))
        }
        _ => None,
    }
}

/// The first prompt, with the options (MEASURED help names).
const FIRST: &str =
    "First corner of the picture (3Point EdgeMidpoint Vertical Center AroundCurve):";

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The picture rectangle (corner, x edge, y edge) from two corners `p`, `q`, the CPlane
/// axes and the image aspect (height / width).
pub(crate) fn rectangle(p: P3, q: P3, axes: [P3; 2], aspect: f64) -> Option<(P3, P3, P3)> {
    let d = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
    let w = dot(d, axes[0]);
    if w.abs() < 1e-12 || !w.is_finite() {
        return None;
    }
    let side = if dot(d, axes[1]) < 0.0 { -1.0 } else { 1.0 };
    let h = w.abs() * aspect * side;
    let corner = [0, 1, 2].map(|k| p[k] + w.min(0.0) * axes[0][k] + h.min(0.0) * axes[1][k]);
    Some((
        corner,
        axes[0].map(|c| c * w.abs()),
        axes[1].map(|c| c * h.abs()),
    ))
}

#[cfg(test)]
thread_local! {
    /// Tests: (helper, cache folder) for this thread only.
    pub(crate) static PDF_TEST: std::cell::RefCell<Option<(PathBuf, PathBuf)>> =
        const { std::cell::RefCell::new(None) };
}

/// The PDF Picture helper (narwhal-picture-pdf), as picture.prepare_image finds it, plus
/// OURS: `NARWHAL_PICTURE_PDF` and the host executable's own folder (packaged builds).
fn pdf_helper() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some((h, _)) = PDF_TEST.with(|t| t.borrow().clone()) {
        return Some(h).filter(|p| p.is_file());
    }
    if let Some(p) = std::env::var_os("NARWHAL_PICTURE_PDF") {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    let name = if cfg!(windows) {
        "narwhal-picture-pdf.exe"
    } else {
        "narwhal-picture-pdf"
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let key = if cfg!(windows) {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(name)));
    exe_dir
        .into_iter()
        .chain([
            root.join("runtime").join(key).join("bin").join(name),
            root.join("native/picture_pdf/target/release").join(name),
        ])
        .find(|p| p.is_file())
}

/// Page 1 of a PDF as a PNG in persistent user data, and today's notice
/// (picture.prepare_image: 20 s limit, validated result, never vector import).
pub(crate) fn rasterize_pdf(path: &std::path::Path) -> Result<(PathBuf, String), String> {
    let helper = pdf_helper()
        .ok_or("Picture: PDF Picture rasterizer is not installed for this platform yet")?;
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        });
    #[allow(unused_mut)]
    let mut cache = data.join("narwhal3d/picture-assets/pdf");
    #[cfg(test)]
    if let Some((_, c)) = PDF_TEST.with(|t| t.borrow().clone()) {
        cache = c;
    }
    let mut child = std::process::Command::new(&helper)
        .arg(path)
        .arg(&cache)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Picture: PDF Picture: {e}"))?;
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| format!("Picture: {e}"))? {
            break s;
        }
        if start.elapsed() > std::time::Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Picture: PDF Picture: rasterization timed out".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let mut out = String::new();
    let mut err = String::new();
    use std::io::Read as _;
    if let Some(mut o) = child.stdout.take() {
        let _ = o.by_ref().take(8192).read_to_string(&mut out);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.by_ref().take(8192).read_to_string(&mut err);
    }
    if !status.success() {
        let why = err.trim();
        return Err(format!(
            "Picture: PDF Picture: {}",
            if why.is_empty() {
                "rasterization refused"
            } else {
                why
            }
        ));
    }
    let bad = |why: &str| format!("Picture: invalid PDF Picture raster result: {why}");
    let v: serde_json::Value = serde_json::from_str(&out).map_err(|e| bad(&e.to_string()))?;
    let image = PathBuf::from(v["image"].as_str().ok_or_else(|| bad("image"))?);
    let pages = v["pages"].as_u64().ok_or_else(|| bad("pages"))?;
    let inches = [v["width_inches"].as_f64(), v["height_inches"].as_f64()];
    let parent_ok = match (
        image.parent().map(std::fs::canonicalize),
        std::fs::canonicalize(&cache),
    ) {
        (Some(Ok(a)), Ok(b)) => a == b,
        _ => false,
    };
    if !parent_ok
        || image.extension().and_then(|e| e.to_str()) != Some("png")
        || v["page"].as_u64() != Some(1)
        || !(1..=10000).contains(&pages)
        || !inches
            .iter()
            .all(|i| i.is_some_and(|i| i.is_finite() && i > 0.0 && i <= 200.0))
    {
        return Err(bad("invalid native PDF raster result"));
    }
    let mut notice = format!("PDF: using page 1 of {pages} as a raster reference picture");
    if pages > 1 {
        notice += &format!("; {} other page(s) not imported", pages - 1);
    }
    Ok((image, notice))
}

impl App {
    /// `Picture <path>`: read the image and ask for the first corner.
    pub(super) fn begin_picture(&mut self, path: std::path::PathBuf) -> Result<String, String> {
        // picture.prepare_image: a PDF becomes its page-1 raster (announced), never vectors.
        let (path, notice) = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            let (png, notice) = rasterize_pdf(&path)?;
            (png, Some(notice))
        } else {
            (path, None)
        };
        let bytes =
            std::fs::read(&path).map_err(|e| format!("Picture: {}: {e}", path.display()))?;
        let (w, h, rgba) =
            crate::document::decode_image(&bytes).map_err(|e| format!("Picture: {e}"))?;
        let cam = &self.scene.views[self.scene.active].camera;
        self.picturing = Some(Pending {
            path: path.display().to_string(),
            image: std::sync::Arc::new(crate::document::Picture {
                corners: [[0.; 3]; 4],
                width: w,
                height: h,
                rgba,
            }),
            bytes,
            aspect: h as f64 / w as f64,
            first: None,
            more: Vec::new(),
            mode: Shape::Corners,
            axes: [cam.cplane[1], cam.cplane[2], cam.cplane[3]],
        });
        self.hud.cmd.set_last("Picture");
        if let Some(n) = notice {
            self.hud.cmd.message(n);
        }
        Ok(FIRST.into())
    }

    /// MEASURED ui.py picture ghost: the image at the next click's rectangle,
    /// display only. Reuse exactly the same construction as the committed Picture.
    pub(super) fn picture_ghost(&self, at: P3) -> Option<crate::preview::PicturePreview> {
        let pending = self.picturing.as_ref()?;
        let mut points = vec![pending.first?];
        points.extend_from_slice(&pending.more);
        points.push(at);
        if points.len() != pending.mode.more() + 1 {
            return None;
        }
        let (corner, x, y) = shaped(pending.mode, &points, pending.axes, pending.aspect)?;
        let add = |a: P3, b: P3| [0, 1, 2].map(|i| a[i] + b[i]);
        Some(crate::preview::PicturePreview {
            image: pending.image.clone(),
            corners: [
                corner,
                add(corner, x),
                add(add(corner, x), y),
                add(corner, y),
            ],
        })
    }

    /// A picked or typed point for the running Picture.
    pub(super) fn picture_point(&mut self, q: P3) -> Changed {
        let Some(p) = self.picturing.as_mut() else {
            return Changed::default();
        };
        let Some(first) = p.first else {
            p.first = Some(q);
            let next = match p.mode {
                Shape::Corners => "Other corner or length:",
                Shape::ThreePoint => "End of edge:",
                Shape::EdgeMidpoint => "End of edge:",
                Shape::Vertical => "End of edge:",
                Shape::Center => "Corner:",
            };
            self.hud.cmd.message(next);
            self.sync();
            return quiet();
        };
        p.more.push(q);
        if p.more.len() < p.mode.more() {
            self.hud.cmd.message("Location on the opposite side:");
            self.sync();
            return quiet();
        }
        let mut pts = vec![first];
        pts.extend(p.more.iter().copied());
        let Some((corner, x, y)) = shaped(p.mode, &pts, p.axes, p.aspect) else {
            p.more.pop();
            self.hud
                .cmd
                .message("Picture: those points make no rectangle; pick another");
            return quiet();
        };
        self.picture_finish(corner, x, y)
    }

    /// An option word typed at the first-corner prompt.
    fn picture_option(&mut self, word: &str) -> Option<Changed> {
        let p = self.picturing.as_mut()?;
        if p.first.is_some() {
            return None;
        }
        let mode = match word.to_ascii_lowercase().as_str() {
            "3point" => Shape::ThreePoint,
            "edgemidpoint" => Shape::EdgeMidpoint,
            "vertical" => Shape::Vertical,
            "center" => Shape::Center,
            "aroundcurve" => {
                self.hud
                    .cmd
                    .message("Picture AroundCurve: not implemented in the native host yet");
                return Some(quiet());
            }
            _ => return None,
        };
        p.mode = mode;
        self.hud.cmd.message(match mode {
            Shape::EdgeMidpoint => "Midpoint of edge:",
            Shape::Center => "Center of the picture:",
            _ => "First corner of the picture:",
        });
        Some(quiet())
    }

    /// A typed length: the width along the CPlane x axis from the first corner.
    fn picture_length(&mut self, length: f64) -> Changed {
        let Some(p) = self.picturing.as_ref() else {
            return Changed::default();
        };
        let (Some(first), true) = (p.first, length.is_finite() && length != 0.0) else {
            self.hud.cmd.message("Picture: type a non-zero length");
            return quiet();
        };
        let ax = p.axes;
        let q = [0, 1, 2].map(|k| first[k] + length * ax[0][k]);
        self.picture_point(q)
    }

    fn picture_finish(&mut self, corner: P3, x: P3, y: P3) -> Changed {
        let Some(p) = self.picturing.take() else {
            return Changed::default();
        };
        let done = self.ensure_authority().and_then(|()| {
            let a = self.history.authority.as_mut().expect("set above");
            let layer = a.layer()?;
            let mut t = a.doc.begin("Picture");
            match t.add_picture(corner, x, y, &p.path, &p.bytes, layer) {
                Ok(_) => {
                    t.commit();
                    Ok(())
                }
                Err(e) => {
                    t.cancel();
                    Err(e.message().to_string())
                }
            }
        });
        let done = done.and_then(|()| self.history.refresh_all(&mut self.scene.doc));
        self.scene.rebuild();
        self.hud.cmd.message(match done {
            Ok(()) => format!("Added picture {}", p.path),
            Err(e) => format!("Picture: {e}"),
        });
        self.sync();
        Changed {
            redraw: true,
            geometry: false,
            upload: true,
        }
    }

    pub(super) fn picture_input(&mut self, line: &str) -> Changed {
        let line = line.trim();
        let v: Vec<f64> = line
            .split(',')
            .filter_map(|t| t.trim().parse().ok())
            .collect();
        let n = line.split(',').count();
        if v.len() == n && (n == 2 || n == 3) {
            return self.picture_point([v[0], v[1], v.get(2).copied().unwrap_or(0.0)]);
        }
        if let Some(c) = self.picture_option(line) {
            return c;
        }
        if v.len() == 1
            && n == 1
            && self
                .picturing
                .as_ref()
                .is_some_and(|p| p.first.is_some() && p.mode == Shape::Corners)
        {
            return self.picture_length(v[0]);
        }
        self.hud.cmd.message(format!("Unknown answer \"{line}\""));
        quiet()
    }

    /// `Picture` with no path: waits for a typed path or Ctrl+V (MEASURED help: "Or,
    /// press Ctrl+V if there is an image stored in Clipboard").
    /// OURS (native extra, kept beside today's chooser): with an image on the clipboard,
    /// Picture offers it first; Enter then browses for a file as today's app does.
    pub(super) fn picture_source(&mut self) -> Result<String, String> {
        self.picture_wait = true;
        self.hud.cmd.set_last("Picture");
        if self.dialogs {
            return Ok("Picture: press Ctrl+V to use the clipboard image, \
                       or Enter to browse for a file (PNG, JPEG or PDF)"
                .into());
        }
        Ok("Picture: type the image path (PNG, JPEG or PDF), or press Ctrl+V to use the clipboard image".into())
    }

    pub(super) fn picture_source_input(&mut self, line: &str) -> Changed {
        let path = line.trim().trim_matches('"');
        if path.is_empty() && self.dialogs {
            // Enter: today's chooser.
            self.picture_wait = false;
            let req = self.command_request("picture");
            let Some(p) = req.and_then(|r| self.choose(r)) else {
                self.hud.cmd.message("Picture cancelled");
                return quiet();
            };
            let msg = self.begin_picture(p);
            self.hud.cmd.message(match msg {
                Ok(m) | Err(m) => m,
            });
            self.sync();
            return quiet();
        }
        if path.is_empty() {
            return self.picture_cancel();
        }
        self.picture_wait = false;
        let msg = self.begin_picture(std::path::PathBuf::from(path));
        self.hud.cmd.message(match msg {
            Ok(m) | Err(m) => m,
        });
        quiet()
    }

    /// Ctrl+V while Picture waits for an image: the clipboard image, embedded as a PNG
    /// named by its content (OURS: "clipboard-<hash>.png", so the same image reuses one
    /// embedding and a different one never collides).
    pub(super) fn picture_paste(&mut self) -> Changed {
        let Some((w, h, rgba)) = self.clipboard.get_image() else {
            self.hud.cmd.message(
                "Picture: the clipboard holds no image; type a path or press Ctrl+V again",
            );
            return quiet();
        };
        let png = match crate::document::encode_png(w, h, &rgba) {
            Ok(p) => p,
            Err(e) => {
                self.hud.cmd.message(format!("Picture: {e}"));
                return quiet();
            }
        };
        // FNV-1a over the PNG bytes.
        let hash = png.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)
        });
        self.picture_wait = false;
        let cam = &self.scene.views[self.scene.active].camera;
        self.picturing = Some(Pending {
            path: format!("clipboard-{hash:016x}.png"),
            bytes: png,
            image: std::sync::Arc::new(crate::document::Picture {
                corners: [[0.; 3]; 4],
                width: w,
                height: h,
                rgba,
            }),
            aspect: h as f64 / w as f64,
            first: None,
            more: Vec::new(),
            mode: Shape::Corners,
            axes: [cam.cplane[1], cam.cplane[2], cam.cplane[3]],
        });
        self.hud.cmd.message(FIRST);
        self.sync();
        quiet()
    }

    pub(super) fn picture_cancel(&mut self) -> Changed {
        self.picture_wait = false;
        self.picturing = None;
        self.hud.cmd.message("Picture: cancelled");
        self.sync();
        quiet()
    }

    /// `ViewCaptureToFile <path>`: asks the host to capture the active view.
    pub(super) fn request_capture(
        &mut self,
        path: Option<std::path::PathBuf>,
    ) -> Result<String, String> {
        let path = path.ok_or("ViewCaptureToFile: type \"ViewCaptureToFile <path>.png\"")?;
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        {
            return Err("ViewCaptureToFile: only PNG files are implemented".into());
        }
        self.capture = Some(path);
        Ok(String::new())
    }

    /// The pending view capture's path (the host renders and writes it, then reports
    /// through [`App::capture_done`]).
    pub fn take_capture(&mut self) -> Option<std::path::PathBuf> {
        self.capture.take()
    }

    pub fn capture_done(&mut self, path: &std::path::Path, result: Result<(), String>) {
        self.hud.cmd.message(match result {
            Ok(()) => format!("Captured the view to {}", path.display()),
            Err(e) => format!("ViewCaptureToFile: {e}"),
        });
        self.sync();
    }
}

/// Renders the active viewport offscreen at its size and writes it as a PNG.
pub fn service_capture(app: &mut App, gpu: &crate::render::Gpu) {
    let Some(path) = app.take_capture() else {
        return;
    };
    let r = app
        .scene
        .capture(gpu, app.scene.active)
        .and_then(|(w, h, rgba)| crate::document::encode_png(w, h, &rgba))
        .and_then(|png| std::fs::write(&path, png).map_err(|e| e.to_string()));
    app.capture_done(&path, r);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rectangle_keeps_the_image_aspect_on_the_second_corners_side() {
        let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let (c, x, y) = rectangle([1.0, 1.0, 0.0], [5.0, 9.0, 0.0], axes, 0.5).unwrap();
        assert_eq!(
            (c, x, y),
            ([1.0, 1.0, 0.0], [4.0, 0.0, 0.0], [0.0, 2.0, 0.0])
        );
        // Second corner to the lower left: the rectangle extends there, not mirrored.
        let (c, x, y) = rectangle([1.0, 1.0, 0.0], [-3.0, -9.0, 0.0], axes, 0.5).unwrap();
        assert_eq!(
            (c, x, y),
            ([-3.0, -1.0, 0.0], [4.0, 0.0, 0.0], [0.0, 2.0, 0.0])
        );
        assert!(rectangle([1.0; 3], [1.0, 5.0, 1.0], axes, 0.5).is_none());
    }

    /// The options keep the image aspect: 3Point and EdgeMidpoint lie on the third point's
    /// side; Vertical stands on the CPlane along its z axis; Center is centred.
    #[test]
    fn the_options_place_the_rectangle() {
        let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let near = |a: (P3, P3, P3), b: (P3, P3, P3)| {
            let f = |p: P3, q: P3| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-12);
            f(a.0, b.0) && f(a.1, b.1) && f(a.2, b.2)
        };
        // 3Point: edge (0,0,0)-(0,4,0), opposite side at x < 0.
        let r = shaped(
            Shape::ThreePoint,
            &[[0.0; 3], [0.0, 4.0, 0.0], [-7.0, 1.0, 0.0]],
            axes,
            0.5,
        )
        .unwrap();
        assert!(
            near(r, ([0.0; 3], [0.0, 4.0, 0.0], [-2.0, 0.0, 0.0])),
            "{r:?}"
        );
        // EdgeMidpoint: midpoint (2,0,0), end (4,0,0): edge 0..4, side up in z.
        let r = shaped(
            Shape::EdgeMidpoint,
            &[[2.0, 0.0, 0.0], [4.0, 0.0, 0.0], [3.0, 0.0, 9.0]],
            axes,
            0.5,
        )
        .unwrap();
        assert!(
            near(r, ([0.0; 3], [4.0, 0.0, 0.0], [0.0, 0.0, 2.0])),
            "{r:?}"
        );
        // Vertical: the bottom edge's z is dropped; the picture rises along z.
        let r = shaped(Shape::Vertical, &[[0.0; 3], [0.0, 4.0, 3.0]], axes, 0.5).unwrap();
        assert!(
            near(r, ([0.0; 3], [0.0, 4.0, 0.0], [0.0, 0.0, 2.0])),
            "{r:?}"
        );
        // Center (1,1,0), corner (3,_,_): width 4, height 2.
        let r = shaped(
            Shape::Center,
            &[[1.0, 1.0, 0.0], [3.0, 7.0, 0.0]],
            axes,
            0.5,
        )
        .unwrap();
        assert!(
            near(r, ([-1.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 2.0, 0.0])),
            "{r:?}"
        );
        // A third point on the edge's line gives no side.
        assert!(shaped(
            Shape::ThreePoint,
            &[[0.0; 3], [4.0, 0.0, 0.0], [9.0, 0.0, 0.0]],
            axes,
            0.5
        )
        .is_none());
    }

    /// JPEG pictures decode (pure Rust) with the image's own size and colours; formats
    /// that are neither PNG nor JPEG are refused by name.
    #[test]
    fn jpeg_pictures_decode_and_others_are_refused() {
        let (w, h) = (16u16, 8u16);
        let mut rgb = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                rgb.extend(if x < 8 { [220, 0, 0] } else { [0, 0, 220] });
            }
        }
        let mut jpg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpg, 95)
            .encode(&rgb, w, h, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        let (dw, dh, px) = crate::document::decode_image(&jpg).unwrap();
        assert_eq!((dw, dh, px.len()), (16, 8, 16 * 8 * 4));
        let at = |x: usize, y: usize| &px[(y * 16 + x) * 4..(y * 16 + x) * 4 + 4];
        assert!(
            at(2, 4)[0] > 180 && at(2, 4)[2] < 50,
            "left red: {:?}",
            at(2, 4)
        );
        assert!(
            at(13, 4)[2] > 180 && at(13, 4)[0] < 50,
            "right blue: {:?}",
            at(13, 4)
        );
        assert_eq!(at(13, 4)[3], 255, "opaque");
        let gif = b"GIF89a\x01\x00\x01\x00";
        let e = crate::document::decode_image(gif).unwrap_err();
        assert!(e.contains("only PNG and JPEG"), "{e}");
        // Through the command: a JPEG picture keeps its 2:1 aspect.
        use super::super::tests::{four_views, typed};
        let dir = std::env::temp_dir().join(format!("nh-picture-jpg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ref.jpg");
        std::fs::write(&path, &jpg).unwrap();
        let mut a = four_views();
        a.scene.active = 0;
        typed(
            &mut a,
            &format!("Picture {}\n0,0,0\n4,3,0\n", path.display()),
        );
        let p = a
            .scene
            .doc
            .pictures
            .values()
            .next()
            .expect("a picture")
            .clone();
        assert_eq!(p.corners[2], [4.0, 2.0, 0.0]);
        assert_eq!((p.width, p.height), (16, 8));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// `Picture` with no path waits; Ctrl+V takes the clipboard image (aspect kept,
    /// embedded under its content name); an empty clipboard says so and keeps waiting.
    /// D09: a PDF is placed as its page-1 raster with today's notice; a refusing or
    /// missing rasterizer is an explicit failure. With an image on the clipboard the
    /// chooser waits: Ctrl+V uses it, Enter browses.
    #[test]
    fn pdf_pictures_and_the_clipboard_offer_beside_the_chooser() {
        use super::super::file_dialogs::tests::{chooser_app, scratch};
        use super::super::tests::{last, typed};
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("pdfpic");
        let cache = dir.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let png = crate::document::encode_png(2, 1, &[1u8, 2, 3, 255].repeat(2)).unwrap();
        std::fs::write(dir.join("page.png"), &png).unwrap();
        let helper = dir.join("helper.sh");
        std::fs::write(
            &helper,
            format!(
                "#!/bin/sh\ncase \"$1\" in *bad.pdf) echo 'encrypted PDF is not supported by Picture' >&2; exit 2;; esac\n\
                 cp {page} \"$2/p1.png\"\n\
                 echo '{{\"image\":\"'\"$2\"'/p1.png\",\"page\":1,\"pages\":3,\"width_inches\":8.5,\"height_inches\":4.25}}'\n",
                page = dir.join("page.png").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        PDF_TEST.with(|t| *t.borrow_mut() = Some((helper.clone(), cache.clone())));
        let pdf = dir.join("drawing.pdf");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();
        let (mut a, asked) = chooser_app(vec![Some(pdf.clone()), None]);
        typed(&mut a, "Picture\n");
        assert_eq!(asked.borrow().len(), 1, "the chooser asked");
        let said = a.hud.cmd.transcript().join("\n");
        assert!(
            said.contains("PDF: using page 1 of 3 as a raster reference picture; 2 other page(s) not imported"),
            "{said}"
        );
        assert_eq!(a.picturing.as_ref().map(|p| p.aspect), Some(0.5));
        typed(&mut a, "0,0,0\n4,1,0\n");
        assert_eq!(a.scene.doc.pictures.len(), 1);
        // Refused and missing rasterizers say so.
        typed(
            &mut a,
            &format!("Picture {}\n", dir.join("bad.pdf").display()),
        );
        assert!(
            last(&a).contains("encrypted PDF is not supported"),
            "{}",
            last(&a)
        );
        PDF_TEST.with(|t| *t.borrow_mut() = Some((dir.join("none"), cache.clone())));
        typed(&mut a, &format!("Picture {}\n", pdf.display()));
        assert!(
            last(&a).contains("rasterizer is not installed"),
            "{}",
            last(&a)
        );
        PDF_TEST.with(|t| *t.borrow_mut() = None);
        // An image on the clipboard: no chooser yet; Enter opens it (cancelled here).
        struct Img;
        impl crate::app::Clipboard for Img {
            fn get(&mut self) -> Option<String> {
                None
            }
            fn set(&mut self, _: String) {}
            fn get_image(&mut self) -> Option<(u32, u32, Vec<u8>)> {
                Some((1, 1, vec![9, 9, 9, 255]))
            }
        }
        a.clipboard = Box::new(Img);
        typed(&mut a, "Picture\n");
        assert_eq!(
            asked.borrow().len(),
            1,
            "no chooser while the clipboard image is offered"
        );
        assert!(
            a.picture_wait && last(&a).contains("Ctrl+V"),
            "{}",
            last(&a)
        );
        typed(&mut a, "\n");
        assert_eq!(asked.borrow().len(), 2, "Enter browses");
        assert_eq!(last(&a), "Picture cancelled");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ctrl_v_pictures_the_clipboard_image() {
        use super::super::tests::{four_views, typed};
        use narwhal_ui_core::routing::Key;
        struct Img(Option<(u32, u32, Vec<u8>)>);
        impl crate::app::Clipboard for Img {
            fn get(&mut self) -> Option<String> {
                None
            }
            fn set(&mut self, _: String) {}
            fn get_image(&mut self) -> Option<(u32, u32, Vec<u8>)> {
                self.0.clone()
            }
        }
        let mut a = four_views();
        a.scene.active = 0;
        a.clipboard = Box::new(Img(None));
        typed(&mut a, "Picture\n");
        assert!(a.picture_wait);
        a.key(Key::V, crate::camera::MOD_CTRL, "v");
        let said = a.hud.cmd.transcript().last().unwrap().clone();
        assert!(said.contains("no image"), "{said}");
        assert!(a.picture_wait, "still waiting");
        // 3 x 1 pixels: aspect 1/3.
        a.clipboard = Box::new(Img(Some((3, 1, [10u8, 20, 30, 255].repeat(3)))));
        a.key(Key::V, crate::camera::MOD_CTRL, "v");
        assert!(!a.picture_wait && a.picturing.is_some());
        typed(&mut a, "0,0,0\n6,1,0\n");
        let p = a
            .scene
            .doc
            .pictures
            .values()
            .next()
            .expect("a picture")
            .clone();
        assert_eq!(p.corners[2], [6.0, 2.0, 0.0]);
        assert_eq!(p.rgba, [10u8, 20, 30, 255].repeat(3));
        let d = &a.history.authority.as_ref().unwrap().doc;
        let id = d.object_ids()[0];
        let (name, _) = d.picture_image(id).unwrap().unwrap();
        assert!(
            name.starts_with("clipboard-") && name.ends_with(".png"),
            "{name}"
        );
        let expected = (*p).clone();
        let image = d.picture_image(id).unwrap().unwrap().1.to_vec();
        let dir = std::env::temp_dir().join(format!("h1137-clipboard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for extension in ["3dm", "narwhal"] {
            let path = dir.join(format!("clipboard.{extension}"));
            a.history.authority.as_mut().unwrap().save(&path).unwrap();
            let (reopened, shown) = crate::authority::Authority::open(&path).unwrap();
            assert_eq!(shown.pictures.get(&id.0).map(|p| &**p), Some(&expected));
            assert_eq!(reopened.doc.picture_image(id).unwrap().unwrap().1, image);
        }
        // Picture assets must travel with the object payload, not depend on a path.
        a.clipboard = Box::new(crate::app::MemoryClipboard::default());
        a.scene.selected = vec![0];
        typed(&mut a, "CopyToClipboard\n");
        let payload = a.clipboard.get().expect("object payload");
        let mut destination = four_views();
        destination.clipboard = Box::new(crate::app::MemoryClipboard(Some(payload)));
        typed(&mut destination, "Paste\n");
        assert_eq!(destination.scene.doc.pictures.len(), 1);
        assert_eq!(
            &**destination.scene.doc.pictures.values().next().unwrap(),
            &expected
        );
        typed(&mut destination, "Undo\n");
        assert!(destination.scene.doc.pictures.is_empty());
        typed(&mut destination, "Redo\n");
        assert_eq!(
            &**destination.scene.doc.pictures.values().next().unwrap(),
            &expected
        );
        std::fs::remove_dir_all(dir).unwrap();
        // Esc while waiting cancels.
        typed(&mut a, "Picture\n\u{1b}");
        assert!(!a.picture_wait);
    }

    /// Picture places the PNG exactly (aspect kept), saves it inside the document, and
    /// draws the image; ViewCaptureToFile writes the view as a PNG showing it.
    #[test]
    fn a_picture_shows_its_image_survives_save_and_is_captured() {
        use super::super::tests::{four_views, typed};
        let dir = std::env::temp_dir().join(format!("nh-picture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 4 x 2 pixels: left half red, right half blue.
        let mut rgba = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                rgba.extend(if x < 2 {
                    [220, 0, 0, 255]
                } else {
                    [0, 0, 220, 255]
                });
            }
        }
        let png = dir.join("ref.png");
        std::fs::write(&png, crate::document::encode_png(4, 2, &rgba).unwrap()).unwrap();
        let mut a = four_views();
        a.scene.active = 0; // Top
        typed(
            &mut a,
            &format!("Picture {}\n0,0,0\n4,3,0\n", png.display()),
        );
        assert!(a.picturing.is_none(), "{:?}", a.hud.cmd.transcript());
        assert_eq!(
            a.scene.doc.pictures.len(),
            1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let p = a.scene.doc.pictures.values().next().unwrap().clone();
        // Width 4 along CPlane x, height 2 (the image's 2:1 aspect), exactly.
        assert_eq!(
            p.corners,
            [[0.0; 3], [4.0, 0.0, 0.0], [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]]
        );
        // Typed options: Center, then 3Point (one picture each, exact corners).
        typed(
            &mut a,
            &format!("Picture {}\nCenter\n10,10,0\n12,0,0\n", png.display()),
        );
        typed(
            &mut a,
            &format!(
                "Picture {}\n3Point\n0,10,0\n0,14,0\n-5,12,0\n",
                png.display()
            ),
        );
        typed(&mut a, &format!("Picture {}\nAroundCurve\n", png.display()));
        let said = a.hud.cmd.transcript().last().unwrap().clone();
        assert!(said.contains("not implemented"), "{said}");
        typed(&mut a, "\u{1b}");
        let mut corners: Vec<_> = a.scene.doc.pictures.values().map(|q| q.corners).collect();
        corners.sort_by(|p, q| {
            p[0][0]
                .total_cmp(&q[0][0])
                .then(p[0][1].total_cmp(&q[0][1]))
        });
        assert_eq!(corners.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert_eq!(
            corners[1],
            [
                [0.0, 10.0, 0.0],
                [0.0, 14.0, 0.0],
                [-2.0, 14.0, 0.0],
                [-2.0, 10.0, 0.0]
            ],
            "3Point: {corners:?}"
        );
        assert_eq!(
            corners[2],
            [
                [8.0, 9.0, 0.0],
                [12.0, 9.0, 0.0],
                [12.0, 11.0, 0.0],
                [8.0, 11.0, 0.0]
            ],
            "Center"
        );
        typed(&mut a, "Undo\nUndo\n");
        assert_eq!(a.scene.doc.pictures.len(), 1);
        let expected = (**a.scene.doc.pictures.values().next().unwrap()).clone();
        let picture_id = *a.scene.doc.pictures.keys().next().unwrap();
        // Saved in the document: reopened elsewhere with the PNG deleted, it still shows.
        let saved = dir.join("pic.3dm");
        typed(&mut a, &format!("Save {}\n", saved.display()));
        std::fs::remove_file(&png).unwrap();
        let (_, shown) = crate::authority::Authority::open(&saved).unwrap();
        assert_eq!(
            shown.pictures.values().next().map(|q| q.rgba.clone()),
            Some(rgba.clone())
        );
        assert_eq!(&**shown.pictures.get(&picture_id).unwrap(), &expected);
        let native = dir.join("pic.narwhal");
        a.history.authority.as_mut().unwrap().save(&native).unwrap();
        let (_, reopened) = crate::authority::Authority::open(&native).unwrap();
        assert_eq!(&**reopened.pictures.get(&picture_id).unwrap(), &expected);
        // Hide is authoritative and persists without discarding the embedded image.
        a.scene.selected = vec![0];
        typed(&mut a, "Hide\n");
        assert!(a.scene.doc.pictures.is_empty());
        for extension in ["3dm", "narwhal"] {
            let path = dir.join(format!("hidden.{extension}"));
            a.history.authority.as_mut().unwrap().save(&path).unwrap();
            let (authority, hidden) = crate::authority::Authority::open(&path).unwrap();
            assert!(hidden.pictures.is_empty());
            assert!(authority
                .doc
                .picture_image(narwhal_host_document::Id(picture_id))
                .unwrap()
                .is_some());
        }
        typed(&mut a, "Show\n");
        assert_eq!(&**a.scene.doc.pictures.get(&picture_id).unwrap(), &expected);
        // Drawn: red on the left half, blue on the right (the face itself is not drawn).
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("a GPU");
        a.scene.views[0]
            .camera
            .zoom_extents([-1.0, -1.0, 0.0], [5.0, 3.0, 0.0]);
        a.scene.views[0].camera.width = 317.0;
        a.scene.views[0].camera.height = 193.0;
        let shot = dir.join("shot.png");
        typed(&mut a, &format!("ViewCaptureToFile {}\n", shot.display()));
        let (reference_w, reference_h, reference) = a
            .scene
            .render_readback(&gpu, a.scene.active)
            .map(|(w, h, rgba, _)| (w, h, rgba))
            .unwrap();
        service_capture(&mut a, &gpu);
        let last = a.hud.cmd.transcript().last().unwrap().clone();
        assert!(last.starts_with("Captured the view"), "{last}");
        let (w, h, px) = crate::document::decode_png(&std::fs::read(&shot).unwrap()).unwrap();
        assert_eq!((w, h), (reference_w, reference_h));
        assert_eq!(px.len(), reference.len());
        let max_error = px
            .iter()
            .zip(&reference)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(
            max_error <= 1,
            "capture differs from rendered frame: {max_error}"
        );
        let cam = a.scene.views[0].camera;
        assert_eq!(
            (w, h),
            (cam.width.round() as u32, cam.height.round() as u32)
        );
        let at = |q: P3| {
            let (x, y) = crate::snap::project(&cam, q).unwrap();
            let i = (((y - cam.y0) as u32 * w + (x - cam.x0) as u32) * 4) as usize;
            [px[i], px[i + 1], px[i + 2]]
        };
        let (l, r) = (at([1.0, 1.0, 0.0]), at([3.0, 1.0, 0.0]));
        assert!(l[0] > 150 && l[2] < 60, "left is red: {l:?}");
        assert!(r[2] > 150 && r[0] < 60, "right is blue: {r:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
