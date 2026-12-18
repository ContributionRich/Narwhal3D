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
//! with it. Only PNG images are implemented; others are refused by name. Not
//! implemented yet: the 3Point / EdgeMidpoint / Vertical / Center / AroundCurve
//! options and Ctrl+V from the clipboard.
//!
//! `ViewCaptureToFile <path>` writes the active viewport as a PNG of its own size
//! (OURS: none of the reference Picture options -- width, height, scale, transparent background --
//! yet). The host renders it offscreen when the frame is serviced ([`App::take_capture`]).
use super::{App, Changed};

type P3 = [f64; 3];

pub(super) struct Pending {
    path: String,
    bytes: Vec<u8>,
    aspect: f64,
    first: Option<P3>,
    /// The active CPlane's x and y axes.
    axes: [P3; 2],
}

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

impl App {
    /// `Picture <path>`: read the image and ask for the first corner.
    pub(super) fn begin_picture(&mut self, path: std::path::PathBuf) -> Result<String, String> {
        let bytes =
            std::fs::read(&path).map_err(|e| format!("Picture: {}: {e}", path.display()))?;
        let (w, h, _) = crate::document::decode_png(&bytes).map_err(|e| format!("Picture: {e}"))?;
        let cam = &self.scene.views[self.scene.active].camera;
        self.picturing = Some(Pending {
            path: path.display().to_string(),
            bytes,
            aspect: h as f64 / w as f64,
            first: None,
            axes: [cam.cplane[1], cam.cplane[2]],
        });
        self.hud.cmd.set_last("Picture");
        Ok("First corner of the picture:".into())
    }

    /// A picked or typed point for the running Picture.
    pub(super) fn picture_point(&mut self, q: P3) -> Changed {
        let Some(p) = self.picturing.as_mut() else {
            return Changed::default();
        };
        let Some(first) = p.first else {
            p.first = Some(q);
            self.hud.cmd.message("Other corner or length:");
            self.sync();
            return quiet();
        };
        let Some((corner, x, y)) = rectangle(first, q, p.axes, p.aspect) else {
            self.hud
                .cmd
                .message("Picture: the other corner must be off the first along the CPlane x axis");
            return quiet();
        };
        self.picture_finish(corner, x, y)
    }

    /// A typed length: the width along the CPlane x axis from the first corner.
    fn picture_length(&mut self, len: f64) -> Changed {
        let Some(p) = self.picturing.as_ref() else {
            return Changed::default();
        };
        let (Some(first), true) = (p.first, len.is_finite() && len != 0.0) else {
            self.hud.cmd.message("Picture: type a non-zero length");
            return quiet();
        };
        let ax = p.axes;
        let q = [0, 1, 2].map(|k| first[k] + len * ax[0][k]);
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
        if v.len() == 1 && n == 1 && self.picturing.as_ref().is_some_and(|p| p.first.is_some()) {
            return self.picture_length(v[0]);
        }
        self.hud.cmd.message(format!("Unknown answer \"{line}\""));
        quiet()
    }

    pub(super) fn picture_cancel(&mut self) -> Changed {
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
        // Saved in the document: reopened elsewhere with the PNG deleted, it still shows.
        let saved = dir.join("pic.3dm");
        typed(&mut a, &format!("Save {}\n", saved.display()));
        std::fs::remove_file(&png).unwrap();
        let (_, shown) = crate::authority::Authority::open(&saved).unwrap();
        assert_eq!(
            shown.pictures.values().next().map(|q| q.rgba.clone()),
            Some(rgba.clone())
        );
        // Drawn: red on the left half, blue on the right (the face itself is not drawn).
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("a GPU");
        a.scene.views[0]
            .camera
            .zoom_extents([-1.0, -1.0, 0.0], [5.0, 3.0, 0.0]);
        let shot = dir.join("shot.png");
        typed(&mut a, &format!("ViewCaptureToFile {}\n", shot.display()));
        service_capture(&mut a, &gpu);
        let last = a.hud.cmd.transcript().last().unwrap().clone();
        assert!(last.starts_with("Captured the view"), "{last}");
        let (w, h, px) = crate::document::decode_png(&std::fs::read(&shot).unwrap()).unwrap();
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
