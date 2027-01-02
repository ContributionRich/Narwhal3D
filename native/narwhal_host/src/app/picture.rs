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
//! * 1to1 (reference help: the size comes from the image's resolution; one point): the
//!   first corner only; the width is pixels / DPI inches in model units, along the CPlane
//!   x axis, and the height follows. The DPI is the PNG `pHYs` chunk or the JPEG JFIF
//!   density ([`image_dpi`]); with none recorded, 72 DPI (OURS);
//! * AroundCurve (MATCH `narwhal3d/commands.py` `PictureCmd`, OURS #71 there): select a
//!   curve (a click on it, or its typed name), pick the center (snapped to the curve's
//!   exact closest point), then a corner or a positive width; the picture stands
//!   perpendicular to the curve's tangent, framed by pure_core
//!   `picture_frame::around_curve_frame` with the CPlane z axis as the up hint (the same
//!   Rust as today's `picture.around_curve_frame`). A refusal ends the command, as today.
//!
//! `Picture` with no path waits for a typed path, or Ctrl+V for the clipboard image.
//!
//! `ViewCaptureToFile <path>.png|.jpg|.bmp|.tif [Width=<pixels>] [Height=<pixels>] [Scale=<factor>]
//! [TransparentBackground=Yes|No]` writes the active view as a PNG; with no path it asks
//! ([`super::view_capture`]). MEASURED (help: commands/viewcapture): it "saves the contents of the
//! view with a specified width and height, disregarding the current viewport size"; the
//! size is in pixels by default. The help does not settle the rest, so OURS:
//! * the options are typed on the command's line, before or after the path;
//! * with neither option the image has the viewport's size; with one, the other side
//!   follows the viewport's aspect;
//! * the frame shows what the viewport would show at that size
//!   ([`crate::Scene::capture_sized`]).
//!
//! The help's other options ([`NOT_YET`]) are refused by name. The host renders the view
//! offscreen when the frame is serviced ([`App::take_capture`]).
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
    /// AroundCurve: the selected curve, then the center's tangent (`first` is the center).
    curve: Option<crate::document::NurbsCurve>,
    tangent: Option<P3>,
    /// The image's recorded resolution (1to1), when it has one.
    dpi: Option<f64>,
}

/// 1to1 with no resolution in the image (OURS).
const DEFAULT_DPI: f64 = 72.0;

/// The resolution recorded in a PNG (`pHYs`, unit metre) or JPEG (JFIF APP0, dots per
/// inch or per centimetre) image, in dots per inch. None when the image records none.
pub(crate) fn image_dpi(bytes: &[u8]) -> Option<f64> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut at = 8;
        while at + 8 <= bytes.len() {
            let n = u32::from_be_bytes(bytes[at..at + 4].try_into().ok()?) as usize;
            let kind = &bytes[at + 4..at + 8];
            let body = bytes.get(at + 8..at + 8 + n)?;
            if kind == b"pHYs" && n == 9 && body[8] == 1 {
                let x = u32::from_be_bytes(body[0..4].try_into().ok()?);
                return (x > 0).then(|| f64::from(x) * 0.0254);
            }
            if kind == b"IDAT" || kind == b"IEND" {
                return None;
            }
            at += 12 + n;
        }
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut at = 2;
        while at + 4 <= bytes.len() && bytes[at] == 0xFF {
            let marker = bytes[at + 1];
            let n = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
            let body = bytes.get(at + 4..at + 2 + n)?;
            if marker == 0xE0 && body.starts_with(b"JFIF\0") && body.len() >= 12 {
                let x = f64::from(u16::from_be_bytes([body[8], body[9]]));
                return match body[7] {
                    1 if x > 0.0 => Some(x),
                    2 if x > 0.0 => Some(x * 2.54),
                    _ => None,
                };
            }
            if marker == 0xDA {
                return None;
            }
            at += 2 + n;
        }
    }
    None
}

/// How the picked points define the rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Corners,
    ThreePoint,
    EdgeMidpoint,
    Vertical,
    Center,
    AroundCurve,
    OneToOne,
}

impl Shape {
    /// Points after the first.
    fn more(self) -> usize {
        match self {
            Shape::ThreePoint | Shape::EdgeMidpoint => 2,
            Shape::OneToOne => 0,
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
    "First corner of the picture (3Point EdgeMidpoint Vertical Center AroundCurve 1to1):";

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

/// The persistent PDF Picture asset folder. Windows has no `HOME` (MEASURED: the 0.5.1
/// host resolved a CWD-relative `.local/share`), so there it is the per-user local data
/// folder, as `library::library_root_in` uses: `%LOCALAPPDATA%\narwhal3d\picture-assets\pdf`.
fn pdf_cache_in(windows: bool, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    let var = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let data = if windows {
        var("LOCALAPPDATA").unwrap_or_else(|| {
            var("USERPROFILE")
                .unwrap_or_default()
                .join("AppData")
                .join("Local")
        })
    } else {
        var("XDG_DATA_HOME")
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| var("HOME").unwrap_or_default().join(".local/share"))
    };
    data.join("narwhal3d").join("picture-assets").join("pdf")
}

/// Page 1 of a PDF as a PNG in persistent user data, and today's notice
/// (picture.prepare_image: 20 s limit, validated result, never vector import).
pub(crate) fn rasterize_pdf(path: &std::path::Path) -> Result<(PathBuf, String), String> {
    let helper = pdf_helper()
        .ok_or("Picture: PDF Picture rasterizer is not installed for this platform yet")?;
    #[allow(unused_mut)]
    let mut cache = pdf_cache_in(cfg!(windows), |name| std::env::var_os(name));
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

/// The AroundCurve size answer (`PictureCmd._frame`'s `size_or_corner`).
#[derive(Clone, Copy, Debug)]
enum Arg {
    Corner(P3),
    Width(f64),
}

fn picture_corners(corner: P3, x: P3, y: P3) -> [P3; 4] {
    let add = |a: P3, b: P3| [0, 1, 2].map(|i| a[i] + b[i]);
    [
        corner,
        add(corner, x),
        add(add(corner, x), y),
        add(corner, y),
    ]
}

/// `PictureCmd._around_curve_point_and_tangent`: the exact closest point of `c` to
/// `pick` and the curve's tangent there, or today's refusal text.
pub(super) fn around_point(c: &crate::document::NurbsCurve, pick: P3) -> Result<(P3, P3), String> {
    use narwhal_pure_core::nearest;
    let bad = || "cannot evaluate point on curve (the curve cannot be evaluated)".to_string();
    let n = nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).ok_or_else(bad)?;
    let s = crate::tess::sample_curve(c, 0.0);
    let closed = s.len() > 2 && narwhal_command_core::text::dist(s[0], s[s.len() - 1]) <= 1e-12;
    let t = nearest::search(&n, pick, closed).t;
    let core = narwhal_command_core::object_cmds::Curve {
        order: c.order,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
        rational: c.rational,
    };
    let d = narwhal_command_core::object_cmds::derivatives(&core, t, 1).ok_or_else(bad)?;
    let tan = d[1];
    if !tan.iter().all(|v| v.is_finite()) || len(tan) <= 1e-12 {
        return Err("the curve has a degenerate tangent at that point".into());
    }
    Ok((d[0], tan))
}

/// `PictureCmd._frame`'s AroundCurve branch: pure_core `around_curve_frame` (today's
/// Rust), with the CPlane z axis as the up hint and today's width/height aspect.
fn around_frame(p: &Pending, arg: Arg) -> Result<(P3, P3, P3), String> {
    let (Some(center), Some(tangent)) = (p.first, p.tangent) else {
        return Err(
            "AroundCurve requires a curve, a point on the curve, and a corner or length".into(),
        );
    };
    let (size, corner) = match arg {
        Arg::Corner(q) => (q, true),
        Arg::Width(w) => {
            if !w.is_finite() || w <= 1e-12 {
                return Err("the rectangle size must be positive".into());
            }
            ([w, 0.0, 0.0], false)
        }
    };
    let aspect = p.image.width as f64 / p.image.height as f64;
    narwhal_pure_core::picture_frame::around_curve_frame(
        center, tangent, p.axes[2], aspect, size, corner,
    )
    .map(|[o, u, v]| (o, u, v))
    .ok_or_else(|| "the rectangle has no size".to_string())
}

impl App {
    /// Ends the running Picture with today's `Picture: <refusal>` (the command is done).
    fn picture_refuse(&mut self, why: &str) -> Changed {
        self.picturing = None;
        self.hud.cmd.message(format!("Picture: {why}"));
        self.sync();
        quiet()
    }

    /// AroundCurve "Select curve:" answered by a typed object name.
    fn picture_around_named(&mut self, name: &str) -> Changed {
        let found = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .map(|o| o.geometry.clone());
        match found {
            None => self.picture_refuse(&format!("no object named '{name}'")),
            Some(crate::document::Geometry::Curve(c)) => self.picture_around_curve(c),
            Some(_) => self.picture_refuse(&format!("'{name}' is not a curve")),
        }
    }

    fn picture_around_curve(&mut self, c: crate::document::NurbsCurve) -> Changed {
        if let Some(p) = self.picturing.as_mut() {
            p.curve = Some(c);
        }
        self.hud.cmd.message("Center of picture:");
        self.sync();
        quiet()
    }

    /// An AroundCurve pick: the curve (a click on it), the center, then the corner.
    fn picture_around_point(&mut self, q: P3) -> Changed {
        let Some(p) = self.picturing.as_ref() else {
            return Changed::default();
        };
        let Some(curve) = p.curve.clone() else {
            return match self.objc_curve_under_pick(q) {
                Ok((_, c)) => self.picture_around_curve(c),
                Err(e) => self.picture_refuse(&e),
            };
        };
        if p.first.is_none() {
            return match around_point(&curve, q) {
                Ok((at, tangent)) => {
                    let p = self.picturing.as_mut().expect("checked above");
                    p.first = Some(at);
                    p.tangent = Some(tangent);
                    self.hud.cmd.message("Corner or length:");
                    self.sync();
                    quiet()
                }
                Err(e) => self.picture_refuse(&e),
            };
        }
        self.picture_around_size(Arg::Corner(q))
    }

    fn picture_around_size(&mut self, arg: Arg) -> Changed {
        let Some(p) = self.picturing.as_ref() else {
            return Changed::default();
        };
        match around_frame(p, arg) {
            Ok((corner, x, y)) => self.picture_finish(corner, x, y),
            Err(e) => self.picture_refuse(&e),
        }
    }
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
        let dpi = image_dpi(&bytes);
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
            curve: None,
            tangent: None,
            dpi,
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
        if pending.mode == Shape::AroundCurve {
            // `PictureCmd.live_frame`: the final step only, through the same frame.
            let (corner, x, y) = around_frame(pending, Arg::Corner(at)).ok()?;
            return Some(crate::preview::PicturePreview {
                image: pending.image.clone(),
                corners: picture_corners(corner, x, y),
            });
        }
        if pending.mode == Shape::OneToOne {
            let (corner, x, y) = self.picture_one_to_one(at)?;
            return Some(crate::preview::PicturePreview {
                image: pending.image.clone(),
                corners: picture_corners(corner, x, y),
            });
        }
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
        if self
            .picturing
            .as_ref()
            .is_some_and(|p| p.mode == Shape::AroundCurve)
        {
            return self.picture_around_point(q);
        }
        if let Some((corner, x, y)) = self
            .picturing
            .as_ref()
            .filter(|p| p.mode == Shape::OneToOne)
            .and_then(|_| self.picture_one_to_one(q))
        {
            return self.picture_finish(corner, x, y);
        }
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
                Shape::AroundCurve => "Select curve:",
                Shape::OneToOne => "First corner of the picture:",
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
        if p.first.is_some() || p.curve.is_some() {
            return None;
        }
        let mode = match word.to_ascii_lowercase().as_str() {
            "3point" => Shape::ThreePoint,
            "edgemidpoint" => Shape::EdgeMidpoint,
            "vertical" => Shape::Vertical,
            "center" => Shape::Center,
            "aroundcurve" => Shape::AroundCurve,
            "1to1" => Shape::OneToOne,
            _ => return None,
        };
        p.mode = mode;
        self.hud.cmd.message(match mode {
            Shape::EdgeMidpoint => "Midpoint of edge:",
            Shape::Center => "Center of the picture:",
            Shape::AroundCurve => "Select curve:",
            _ => "First corner of the picture:",
        });
        Some(quiet())
    }

    /// 1to1: the rectangle at `corner`, pixels / DPI inches wide in model units along the
    /// CPlane x axis, the height by the image aspect. None without a known model unit.
    fn picture_one_to_one(&self, corner: P3) -> Option<(P3, P3, P3)> {
        let p = self.picturing.as_ref()?;
        let code = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.units().0);
        let per_unit = super::measure::meters_per_unit(code);
        if per_unit <= 0.0 {
            return None;
        }
        let inch = 0.0254 / per_unit;
        let dpi = p.dpi.unwrap_or(DEFAULT_DPI);
        let w = f64::from(p.image.width) / dpi * inch;
        let h = f64::from(p.image.height) / dpi * inch;
        let ax = p.axes;
        Some((corner, ax[0].map(|v| v * w), ax[1].map(|v| v * h)))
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
        if let Some(p) = self
            .picturing
            .as_ref()
            .filter(|p| p.mode == Shape::AroundCurve)
        {
            if p.curve.is_none() {
                return self.picture_around_named(line);
            }
            if p.first.is_some() && v.len() == 1 && n == 1 {
                return self.picture_around_size(Arg::Width(v[0]));
            }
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
                       or Enter to browse for a file (PNG, JPEG or PDF):"
                .into());
        }
        Ok("Picture: type the image path (PNG, JPEG or PDF), or press Ctrl+V to use the clipboard image:".into())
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
        let dpi = image_dpi(&png);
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
            curve: None,
            tangent: None,
            dpi,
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

    /// Asks the host to capture the active view.
    pub(super) fn request_capture(&mut self, capture: Capture) -> Result<String, String> {
        self.capture = Some(capture);
        Ok(String::new())
    }

    /// The pending view capture (the host renders and writes it, then reports through
    /// [`App::capture_done`]).
    pub fn take_capture(&mut self) -> Option<Capture> {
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

/// A view capture asked for: its PNG path and the typed size in pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Capture {
    path: std::path::PathBuf,
    width: Option<u32>,
    height: Option<u32>,
    /// The image is this many times the size on both sides.
    pub(super) scale: f64,
    /// The view's background is left out (alpha 0).
    pub(super) transparent: bool,
    /// ViewCaptureToClipboard (#1401): the image goes to the clipboard, not a file.
    clipboard: bool,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            path: Default::default(),
            width: None,
            height: None,
            scale: 1.0,
            transparent: false,
            clipboard: false,
        }
    }
}

/// The options this build has; ViewCaptureToClipboard has the first two.
const OPTIONS: &[&str] = &["Width", "Height", "Scale", "TransparentBackground"];

/// The reference command's options the native host does not have.
const NOT_YET: &[&str] = &[
    "Units",
    "Resolution",
    "LockAspectRatio",
    "DrawGrid",
    "DrawWorldAxes",
    "DrawCPlaneAxes",
    "NumberOfPasses",
    "Autoname",
];

impl Capture {
    /// At the viewport's own size.
    pub(super) fn viewport(path: std::path::PathBuf) -> Self {
        Self {
            path,
            ..Self::default()
        }
    }

    /// `ViewCaptureToClipboard [Width=<pixels>] [Height=<pixels>]`: the same size
    /// options as ViewCaptureToFile, the image to the clipboard.
    pub(super) fn parse_clipboard(text: &str) -> Result<Self, String> {
        let mut c = Self {
            clipboard: true,
            ..Self::default()
        };
        for word in text.split_whitespace() {
            c.option(word)?;
        }
        Ok(c)
    }

    fn command(&self) -> &'static str {
        if self.clipboard {
            "ViewCaptureToClipboard"
        } else {
            "ViewCaptureToFile"
        }
    }

    pub(super) fn has_path(&self) -> bool {
        !self.path.as_os_str().is_empty()
    }

    /// Takes the image's file name; only `.png` is written.
    pub(super) fn set_path(&mut self, path: PathBuf) -> Result<(), String> {
        if capture_format(&path).is_none() {
            return Err(
                "ViewCaptureToFile: the file must be BMP, JPG, PNG or TIFF (reference help)".into(),
            );
        }
        self.path = path;
        Ok(())
    }

    /// Reads `<path>.png`, quoted or not (an unquoted path may hold spaces), with
    /// `Name=value` options before or after it. The path may be missing.
    pub(super) fn read(&mut self, text: &str) -> Result<(), String> {
        let mut text = text.trim();
        // Only a known name is an option here: a path may start with "a=b".
        while !text.is_empty() {
            let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
            let known = word.split_once('=').is_some_and(|(name, _)| {
                let is = |n: &&str| n.eq_ignore_ascii_case(name);
                OPTIONS.iter().chain(NOT_YET).any(is)
            });
            if !known {
                break;
            }
            self.option(word)?;
            text = rest.trim_start();
        }
        let (path, options) = match text.strip_prefix('"') {
            Some(t) => t.split_once('"').unwrap_or((t, "")),
            None => text.split_at(unquoted_end(text)),
        };
        if !path.is_empty() {
            self.set_path(path.into())?;
        }
        for word in options.split_whitespace() {
            self.option(word)?;
        }
        Ok(())
    }

    /// One `Name=value`.
    pub(super) fn option(&mut self, word: &str) -> Result<(), String> {
        let (name, value) = word.split_once('=').unwrap_or((word, ""));
        let have = if self.clipboard {
            &OPTIONS[..2]
        } else {
            OPTIONS
        };
        let is = |n: &&&str| n.eq_ignore_ascii_case(name);
        let Some(option) = have.iter().find(is) else {
            return Err(match OPTIONS.iter().chain(NOT_YET).find(is) {
                Some(n) => format!("{}: {n} is not implemented yet", self.command()),
                None => format!("{}: unknown option \"{word}\"", self.command()),
            });
        };
        let pixels = value.parse::<u32>().ok().filter(|n| *n > 0);
        let (taken, needs) = match *option {
            "Scale" => {
                let scale = value.parse::<f64>().ok();
                let scale = scale.filter(|s| s.is_finite() && *s > 0.0);
                self.scale = scale.unwrap_or(self.scale);
                (scale.is_some(), "a number above 0")
            }
            "TransparentBackground" => {
                let yes = match value.to_ascii_lowercase().as_str() {
                    "yes" => Some(true),
                    "no" => Some(false),
                    _ => None,
                };
                self.transparent = yes.unwrap_or(self.transparent);
                (yes.is_some(), "Yes or No")
            }
            side => {
                let slot = if side == "Width" {
                    &mut self.width
                } else {
                    &mut self.height
                };
                *slot = pixels.or(*slot);
                (pixels.is_some(), "a whole number of pixels, 1 or more")
            }
        };
        if taken {
            return Ok(());
        }
        Err(format!("{}: {option} must be {needs}", self.command()))
    }

    /// The image size for a viewport of `view` pixels, `Scale` included.
    pub(super) fn size(&self, view: (f64, f64)) -> (u32, u32) {
        let (w, h) = self.unscaled(view);
        let scaled = |v: u32| whole(v as f64 * self.scale);
        (scaled(w), scaled(h))
    }

    /// The image size before `Scale`.
    pub(super) fn unscaled(&self, view: (f64, f64)) -> (u32, u32) {
        match (self.width, self.height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, whole(w as f64 * view.1 / view.0)),
            (None, Some(h)) => (whole(h as f64 * view.0 / view.1), h),
            (None, None) => (whole(view.0), whole(view.1)),
        }
    }
}

/// A whole number of pixels, at least one.
fn whole(v: f64) -> u32 {
    v.round().max(1.0) as u32
}

/// Where an unquoted path ends: after its last ".png" that ends a word, else at the end.
fn unquoted_end(text: &str) -> usize {
    let lower = text.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".bmp", ".tif", ".tiff"]
        .iter()
        .flat_map(|ext| lower.match_indices(ext))
        .map(|(i, m)| i + m.len())
        .filter(|&i| lower[i..].chars().next().is_none_or(char::is_whitespace))
        .max()
        .unwrap_or(text.len())
}

/// Renders the active view offscreen at the asked size and writes it as a PNG.
pub fn service_capture(app: &mut App, gpu: &crate::render::Gpu) {
    let Some(capture) = app.take_capture() else {
        return;
    };
    let cam = app.scene.camera();
    let (w, h) = capture.size((cam.width, cam.height));
    let shoot = if capture.transparent {
        crate::Scene::capture_transparent
    } else {
        crate::Scene::capture_sized
    };
    let image = shoot(&app.scene, gpu, app.scene.active, w, h);
    finish_capture(app, &capture, image);
}

/// Delivers a rendered capture: a PNG file, or the clipboard's image.
pub(super) fn finish_capture(
    app: &mut App,
    capture: &Capture,
    image: Result<(u32, u32, Vec<u8>), String>,
) {
    if capture.clipboard {
        let r = image.and_then(|(w, h, rgba)| {
            app.clipboard.set_image(w, h, rgba)?;
            Ok((w, h))
        });
        app.hud.cmd.message(match r {
            Ok((w, h)) => format!("Copied a {w} x {h} image of the view to the clipboard"),
            Err(e) => format!("ViewCaptureToClipboard: {e}"),
        });
        app.sync();
        return;
    }
    let r = image
        .and_then(|(w, h, rgba)| encode_capture(&capture.path, w, h, &rgba))
        .and_then(|bytes| std::fs::write(&capture.path, bytes).map_err(|e| e.to_string()));
    app.capture_done(&capture.path, r);
}

/// The capture file types of the reference help, by extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaptureFormat {
    Bmp,
    Jpeg,
    Png,
    Tiff,
}

pub(super) fn capture_format(path: &std::path::Path) -> Option<CaptureFormat> {
    let e = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match e.as_str() {
        "bmp" => CaptureFormat::Bmp,
        "jpg" | "jpeg" => CaptureFormat::Jpeg,
        "png" => CaptureFormat::Png,
        "tif" | "tiff" => CaptureFormat::Tiff,
        _ => return None,
    })
}

/// Encodes an RGBA capture for `path`'s type. BMP and JPEG carry no alpha, so a
/// transparent background is flattened onto white; TIFF keeps it.
pub(super) fn encode_capture(
    path: &std::path::Path,
    w: u32,
    h: u32,
    rgba: &[u8],
) -> Result<Vec<u8>, String> {
    let flat = || -> Vec<u8> {
        rgba.chunks_exact(4)
            .flat_map(|p| {
                let a = u32::from(p[3]);
                [0, 1, 2].map(|i| ((u32::from(p[i]) * a + 255 * (255 - a) + 127) / 255) as u8)
            })
            .collect()
    };
    match capture_format(path).ok_or("the file must be BMP, JPG, PNG or TIFF")? {
        CaptureFormat::Png => crate::document::encode_png(w, h, rgba),
        CaptureFormat::Jpeg => {
            let (jw, jh) = (
                u16::try_from(w).map_err(|_| "the image is too wide for JPEG")?,
                u16::try_from(h).map_err(|_| "the image is too tall for JPEG")?,
            );
            let mut out = Vec::new();
            jpeg_encoder::Encoder::new(&mut out, 95)
                .encode(&flat(), jw, jh, jpeg_encoder::ColorType::Rgb)
                .map_err(|e| e.to_string())?;
            Ok(out)
        }
        CaptureFormat::Bmp => {
            // 24-bit BI_RGB, bottom-up rows padded to 4 bytes, BGR order.
            let rgb = flat();
            let row = (w as usize * 3).div_ceil(4) * 4;
            let size = 54 + row * h as usize;
            let mut b = Vec::with_capacity(size);
            b.extend(b"BM");
            b.extend((size as u32).to_le_bytes());
            b.extend([0u8; 4]);
            b.extend(54u32.to_le_bytes());
            b.extend(40u32.to_le_bytes());
            b.extend((w as i32).to_le_bytes());
            b.extend((h as i32).to_le_bytes());
            b.extend(1u16.to_le_bytes());
            b.extend(24u16.to_le_bytes());
            b.extend([0u8; 4]);
            b.extend(((row * h as usize) as u32).to_le_bytes());
            b.extend(2835u32.to_le_bytes());
            b.extend(2835u32.to_le_bytes());
            b.extend([0u8; 8]);
            for y in (0..h as usize).rev() {
                let start = b.len();
                for p in rgb[y * w as usize * 3..(y + 1) * w as usize * 3].chunks_exact(3) {
                    b.extend([p[2], p[1], p[0]]);
                }
                b.resize(start + row, 0);
            }
            Ok(b)
        }
        CaptureFormat::Tiff => {
            // Baseline little-endian TIFF: one uncompressed RGBA strip.
            let data = rgba.len() as u32;
            let entries: [(u16, u16, u32, u32); 11] = [
                (256, 4, 1, w),
                (257, 4, 1, h),
                (258, 3, 4, 0), // BitsPerSample -> offset below
                (259, 3, 1, 1), // no compression
                (262, 3, 1, 2), // RGB
                (273, 4, 1, 0), // StripOffsets -> below
                (277, 3, 1, 4), // SamplesPerPixel
                (278, 4, 1, h), // RowsPerStrip
                (279, 4, 1, data),
                (284, 3, 1, 1), // chunky
                (338, 3, 1, 2), // unassociated alpha
            ];
            let ifd = 8u32;
            let ifd_len = 2 + 12 * entries.len() as u32 + 4;
            let bits_at = ifd + ifd_len;
            let pixels_at = bits_at + 8;
            let mut b = Vec::with_capacity((pixels_at + data) as usize);
            b.extend(b"II");
            b.extend(42u16.to_le_bytes());
            b.extend(ifd.to_le_bytes());
            b.extend((entries.len() as u16).to_le_bytes());
            for (tag, kind, count, value) in entries {
                let value = match tag {
                    258 => bits_at,
                    273 => pixels_at,
                    _ => value,
                };
                b.extend(tag.to_le_bytes());
                b.extend(kind.to_le_bytes());
                b.extend(count.to_le_bytes());
                if kind == 3 && count == 1 {
                    b.extend((value as u16).to_le_bytes());
                    b.extend([0u8; 2]);
                } else {
                    b.extend(value.to_le_bytes());
                }
            }
            b.extend(0u32.to_le_bytes());
            for _ in 0..4 {
                b.extend(8u16.to_le_bytes());
            }
            b.extend(rgba);
            Ok(b)
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    /// Reference help: ViewCaptureToFile saves BMP, JPG, PNG or TIFF. Each file reads
    /// back with the capture's size and colours.
    #[test]
    fn capture_files_in_every_listed_format() {
        use super::encode_capture as enc;
        use std::path::Path;
        let (w, h) = (5u32, 3u32);
        let mut rgba = Vec::new();
        for y in 0..h {
            for _ in 0..w {
                rgba.extend(if y == 0 {
                    [200, 10, 10, 255]
                } else {
                    [10, 10, 200, 255]
                });
            }
        }
        let jpg = enc(Path::new("x.jpg"), w, h, &rgba).unwrap();
        let (jw, jh, px) = crate::document::decode_image(&jpg).unwrap();
        assert_eq!((jw, jh), (5, 3));
        assert!(px[0] > 150 && px[2] < 80, "{:?}", &px[..4]);
        let png = enc(Path::new("x.PNG"), w, h, &rgba).unwrap();
        assert_eq!(crate::document::decode_image(&png).unwrap().2, rgba);
        // BMP: bottom-up BGR, so the first stored pixel is the last row's (blue).
        let bmp = enc(Path::new("x.bmp"), w, h, &rgba).unwrap();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(bmp.len(), 54 + 16 * 3);
        assert_eq!(
            u32::from_le_bytes(bmp[2..6].try_into().unwrap()) as usize,
            bmp.len()
        );
        assert_eq!(&bmp[54..57], &[200, 10, 10]);
        let top = 54 + 16 * 2;
        assert_eq!(&bmp[top..top + 3], &[10, 10, 200]);
        // TIFF: the header, then the strip holds the pixels as given.
        let tif = enc(Path::new("x.tiff"), w, h, &rgba).unwrap();
        assert_eq!(&tif[..4], b"II*\0");
        assert!(tif.ends_with(&rgba));
        assert!(enc(Path::new("x.gif"), w, h, &rgba).is_err());
        // A transparent pixel flattens onto white where there is no alpha.
        let clear = [0u8, 0, 0, 0].repeat(15);
        let bmp = enc(Path::new("x.bmp"), w, h, &clear).unwrap();
        assert_eq!(&bmp[54..57], &[255, 255, 255]);
    }

    #[test]
    fn pdf_cache_is_per_user_data_on_every_platform() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |n: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let tail = |p: PathBuf| p.join("narwhal3d").join("picture-assets").join("pdf");
        assert_eq!(
            pdf_cache_in(true, env(&[("LOCALAPPDATA", r"C:\L"), ("HOME", "/h")])),
            tail(PathBuf::from(r"C:\L"))
        );
        assert_eq!(
            pdf_cache_in(true, env(&[("USERPROFILE", r"C:\U")])),
            tail(PathBuf::from(r"C:\U").join("AppData").join("Local"))
        );
        assert_eq!(
            pdf_cache_in(false, env(&[("HOME", "/h"), ("XDG_DATA_HOME", "rel")])),
            tail(PathBuf::from("/h/.local/share"))
        );
        assert_eq!(
            pdf_cache_in(false, env(&[("HOME", "/h"), ("XDG_DATA_HOME", "/d")])),
            tail(PathBuf::from("/d"))
        );
    }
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

    /// 1to1 (reference help: sized by the image resolution, one point): a 254 x 127 PNG at
    /// 254 DPI (`pHYs` 10000 per metre) is exactly 1 x 0.5 inch in model units from the
    /// one picked corner; a JFIF density is read in dots per inch and per centimetre.
    #[test]
    fn one_to_one_sizes_the_picture_by_its_dpi() {
        use super::super::tests::{four_views, typed};
        fn crc(b: &[u8]) -> u32 {
            let mut c = !0u32;
            for &x in b {
                c ^= u32::from(x);
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        let plain =
            crate::document::encode_png(254, 127, &[9u8, 9, 9, 255].repeat(254 * 127)).unwrap();
        assert_eq!(image_dpi(&plain), None);
        let mut chunk = b"pHYs".to_vec();
        chunk.extend(10000u32.to_be_bytes());
        chunk.extend(10000u32.to_be_bytes());
        chunk.push(1);
        let mut png = plain[..33].to_vec();
        png.extend(9u32.to_be_bytes());
        png.extend(&chunk);
        png.extend(crc(&chunk).to_be_bytes());
        png.extend(&plain[33..]);
        assert_eq!(image_dpi(&png), Some(254.0));
        let jfif = |unit: u8| {
            let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
            j.extend(b"JFIF\0");
            j.extend([1, 1, unit, 0, 118, 0, 118, 0, 0]);
            j
        };
        assert_eq!(image_dpi(&jfif(1)), Some(118.0));
        assert!((image_dpi(&jfif(2)).unwrap() - 118.0 * 2.54).abs() < 1e-12);
        assert_eq!(image_dpi(&jfif(0)), None);

        let dir = std::env::temp_dir().join(format!("nh-picture-1to1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dpi.png");
        std::fs::write(&path, &png).unwrap();
        let mut a = four_views();
        a.scene.active = 0;
        a.ensure_authority().unwrap();
        let code = a.history.authority.as_ref().unwrap().doc.units().0;
        let inch = 0.0254 / super::super::measure::meters_per_unit(code);
        typed(&mut a, &format!("Picture {}\n", path.display()));
        assert!(a.hud.cmd.transcript().iter().any(|l| l.contains("1to1")));
        typed(&mut a, "1to1\n2,3,0\n");
        let p = a
            .scene
            .doc
            .pictures
            .values()
            .next()
            .expect("a picture")
            .clone();
        let want = [2.0 + inch, 3.0 + 0.5 * inch, 0.0];
        for k in 0..3 {
            assert!(
                (p.corners[2][k] - want[k]).abs() < 1e-9,
                "{:?} vs {want:?}",
                p.corners
            );
        }
        assert_eq!(p.corners[0], [2.0, 3.0, 0.0]);
        std::fs::remove_dir_all(&dir).ok();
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

    /// MATCH `PictureCmd` AroundCurve: the curve, the center snapped to its exact closest
    /// point, then a width (or a corner) -- the picture stands perpendicular to the
    /// tangent, centred, CPlane z as up, keeping the image aspect. Refusals end it.
    #[test]
    fn picture_around_curve_stands_perpendicular_to_the_curve() {
        use super::super::tests::{four_views, typed};
        let dir = std::env::temp_dir().join(format!("nh-picture-ac-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("ac.png");
        let rgba = vec![200u8; 4 * 2 * 4];
        std::fs::write(&png, crate::document::encode_png(4, 2, &rgba).unwrap()).unwrap();
        let mut a = four_views();
        a.scene.active = 0; // Top
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let line = a.scene.doc.objects[0].id_string();
        let last = |a: &App| a.hud.cmd.transcript().last().unwrap().clone();
        // A typed name that is no object ends the command, as today.
        typed(
            &mut a,
            &format!("Picture {}\nAroundCurve\nnope\n", png.display()),
        );
        assert_eq!(last(&a), "Picture: no object named 'nope'");
        assert!(a.picturing.is_none());
        // Typed curve name, a center off the curve (snapped), a typed width.
        typed(
            &mut a,
            &format!("Picture {}\nAroundCurve\n{line}\n", png.display()),
        );
        assert_eq!(last(&a), "Center of picture:");
        typed(&mut a, "3,1,0\n");
        assert_eq!(last(&a), "Corner or length:");
        typed(&mut a, "-1\n");
        assert_eq!(last(&a), "Picture: the rectangle size must be positive");
        assert!(a.scene.doc.pictures.is_empty());
        typed(
            &mut a,
            &format!("Picture {}\nAroundCurve\n{line}\n3,1,0\n4\n", png.display()),
        );
        assert_eq!(
            a.scene.doc.pictures.len(),
            1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = a.scene.doc.pictures.values().next().unwrap().corners;
        let want = [
            [3.0, -2.0, -1.0],
            [3.0, 2.0, -1.0],
            [3.0, 2.0, 1.0],
            [3.0, -2.0, 1.0],
        ];
        for (p, q) in c.iter().zip(want) {
            assert!((0..3).all(|k| (p[k] - q[k]).abs() < 1e-9), "{c:?}");
        }
        // A corner pick: twice its in-plane offset, aspect-locked (fit_size).
        typed(
            &mut a,
            &format!(
                "Picture {}\nAroundCurve\n{line}\n7,0,0\n7,3,0.5\n",
                png.display()
            ),
        );
        assert_eq!(
            a.scene.doc.pictures.len(),
            2,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let _ = std::fs::remove_dir_all(&dir);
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
        assert_eq!(said, "Select curve:");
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

    /// One blue quad, x 1..7 and y -1..2, in a Top view of 300 x 200 pixels.
    pub(in crate::app) fn quad_app() -> App {
        let mut a = super::super::tests::four_views();
        a.scene.doc.objects.push(crate::document::Object {
            id: [9; 16],
            color: [50, 50, 200, 255],
            geometry: crate::document::Geometry::Mesh {
                vertices: vec![
                    [1.0, -1.0, 0.0],
                    [7.0, -1.0, 0.0],
                    [7.0, 2.0, 0.0],
                    [1.0, 2.0, 0.0],
                ],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        });
        a.scene.rebuild();
        a.scene.active = 0;
        let cam = &mut a.scene.views[0].camera;
        cam.target = [0.0; 3];
        // A 50 mm lens on a 36 mm sensor at today's x2 viewport zoom sees
        // 2 x 0.72 x 12.5 = 18 units across the larger side.
        cam.distance = 12.5;
        (cam.width, cam.height) = (300.0, 200.0);
        a
    }

    /// Width and Height give a PNG of exactly that size, rendered at that size: every
    /// pixel of the quad is where the 50 mm lens puts it (18 world units across the
    /// larger side), worked out by hand for frames whose aspects differ from the view's.
    #[test]
    fn a_capture_has_the_typed_size_and_exact_framing() {
        use super::super::tests::typed;
        let dir = std::env::temp_dir().join(format!("nh-capture-size-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let graphics =
            crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("a GPU");
        let mut a = quad_app();
        let before = a.scene.views[0].camera;
        // Options, image size, then the quad's left, right, top and bottom pixel edges.
        type Case = (&'static str, (u32, u32), [i32; 4]);
        let cases: [Case; 5] = [
            // 50 px per unit, centre (450, 150).
            ("Width=900 Height=300", (900, 300), [500, 800, 50, 200]),
            // Taller than wide: 40 px per unit, centre (300, 360).
            ("height=720 WIDTH=600", (600, 720), [340, 580, 280, 400]),
            // One side: the other keeps the viewport's 3:2.
            ("Width=1800", (1800, 1200), [1000, 1600, 400, 700]),
            ("Height=600", (900, 600), [500, 800, 200, 350]),
            // The viewport's own size: 50/3 px per unit, centre (150, 100).
            ("", (300, 200), [167, 267, 67, 117]),
        ];
        for (k, (options, size, [x0, x1, y0, y1])) in cases.into_iter().enumerate() {
            // A path with spaces, unquoted.
            let shot = dir.join(format!("a shot {k}.png"));
            typed(
                &mut a,
                &format!("ViewCaptureToFile {} {options}\n", shot.display()),
            );
            service_capture(&mut a, &graphics);
            let last = a.hud.cmd.transcript().last().unwrap().clone();
            assert!(last.starts_with("Captured the view"), "{options}: {last}");
            let (w, h, px) = crate::document::decode_png(&std::fs::read(&shot).unwrap()).unwrap();
            assert_eq!((w, h), size, "{options}");
            // Today's framing (`Camera::region`) centres the view 1 px higher, and its
            // 2 px wider region changes the scale by under 0.5 px across the quad.
            let (y0, y1) = (y0 - 1, y1 - 1);
            let mut wrong = 0;
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    // The dark edge wires and rounding: 2 pixels each side of an edge.
                    let deep = x >= x0 + 2 && x < x1 - 2 && y >= y0 + 2 && y < y1 - 2;
                    let clear = x < x0 - 2 || x >= x1 + 2 || y < y0 - 2 || y >= y1 + 2;
                    if !deep && !clear {
                        continue;
                    }
                    // The quad is a mesh of two triangles: its diagonal mesh wire (from
                    // the top-right to the bottom-left corner) is drawn dark too.
                    let (dx, dy) = ((x0 - x1) as f64, (y1 - y0) as f64);
                    let off = ((x - x1) as f64 * dy - (y - y0) as f64 * dx).abs() / dx.hypot(dy);
                    if deep && off < 2.5 {
                        continue;
                    }
                    let i = ((y * w as i32 + x) * 4) as usize;
                    let blue = px[i + 2] as i32 > px[i + 1] as i32 + 60;
                    wrong += (blue != deep) as u32;
                }
            }
            assert_eq!(wrong, 0, "{options}: pixels not where the lens puts them");
        }
        assert_eq!(a.scene.views[0].camera, before, "the viewport is untouched");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// What cannot be captured as asked is refused by name, and no file is written.
    #[test]
    fn a_capture_refuses_what_it_cannot_do() {
        use super::super::tests::typed;
        let dir = std::env::temp_dir().join(format!("nh-capture-refuse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let graphics =
            crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("a GPU");
        let mut a = quad_app();
        let shot = dir.join("no.png");
        for (options, said) in [
            ("Width=0", "Width must be a whole number"),
            ("Height=-5", "Height must be a whole number"),
            ("Width=12.5", "Width must be a whole number"),
            ("Width", "Width must be a whole number"),
            ("Width=99999999999", "Width must be a whole number"),
            ("Scale=0", "Scale must be a number above 0"),
            ("Scale=-2", "Scale must be a number above 0"),
            ("Scale=inf", "Scale must be a number above 0"),
            ("Scale=big", "Scale must be a number above 0"),
            (
                "TransparentBackground=Maybe",
                "TransparentBackground must be Yes or No",
            ),
            (
                "TransparentBackground",
                "TransparentBackground must be Yes or No",
            ),
            ("Width=800 DrawGrid=No", "DrawGrid is not implemented yet"),
            ("Width=800 Scale=1e9", "too large"),
            ("Colour=Red", "unknown option \"Colour=Red\""),
            ("Width=4000000 Height=10", "too large"),
            ("Width=8000 Height=8000", "too large"),
        ] {
            typed(
                &mut a,
                &format!("ViewCaptureToFile {} {options}\n", shot.display()),
            );
            service_capture(&mut a, &graphics);
            let last = a.hud.cmd.transcript().last().unwrap().clone();
            assert!(last.contains(said), "{options}: {last}");
            assert!(!shot.exists(), "{options} wrote a file");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Where the path ends and the options start.
    #[test]
    fn a_capture_line_splits_into_path_and_options() {
        let of = |t: &str| {
            let mut c = Capture::default();
            c.read(t)
                .map(|()| (c.path.display().to_string(), c.width, c.height))
        };
        let ok = |p: &str, w, h| Ok((p.to_string(), w, h));
        assert_eq!(of("a.png"), ok("a.png", None, None));
        assert_eq!(of(" my a=b.PNG  Width=8 "), ok("my a=b.PNG", Some(8), None));
        assert_eq!(of("x.png y.png Height=9"), ok("x.png y.png", None, Some(9)));
        assert_eq!(
            of("\"q r.png\" Width=8 Height=9"),
            ok("q r.png", Some(8), Some(9))
        );
        assert_eq!(
            of("Width=8 Height=9 q r.png"),
            ok("q r.png", Some(8), Some(9))
        );
        assert_eq!(
            of("\"Width=8 r.png\""),
            ok("Width=8 r.png", None, None),
            "quoted: a file name"
        );
        assert_eq!(of("Width=8"), ok("", Some(8), None), "no path yet");
        assert_eq!(of(""), ok("", None, None));
        assert_eq!(of("q r.jpg Width=8"), ok("q r.jpg", Some(8), None));
        assert!(of("a.gif Width=8")
            .unwrap_err()
            .contains("BMP, JPG, PNG or TIFF"));
    }
}
