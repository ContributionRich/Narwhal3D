// SPDX-License-Identifier: GPL-3.0-or-later
//! ViewCaptureToFile's prompts and transparent image (#1799); the typed line, the size
//! and the PNG are in [`super::picture`].
//!
//! `ViewCaptureToFile` with no file name asks for one. The prompt shows the options:
//! * `Width`, `Height` -- the image size in pixels (one alone keeps the view's shape);
//! * `Scale` -- the image gets this many times that size on both sides (OURS: rendered at
//!   the larger size, so a line keeps its width in pixels);
//! * `TransparentBackground` -- the view's background is left out of the image, and with
//!   it (OURS) the grid and its axes, whose lines are blended into the background.
//!
//! OURS: the prompts and their wording; a click on `TransparentBackground` switches it and
//! one on a number asks for its value; Enter opens the file chooser, and ends the command
//! where there is none; every run starts with the view's size, Scale=1 and No. The
//! document is not changed, so there is no Undo step.
//!
//! The transparent image is measured, not guessed: the view is drawn over black and over
//! white, and [`cut_out`] solves each pixel's colour and alpha from the two. Laid on black
//! or on white, in the linear light the view is blended in, the image is the view drawn
//! there, soft edges and shadows included.
use super::picture::Capture;
use super::viewport_cmds::Running;
use super::{App, Changed, Chosen};
use narwhal_command_core::text::format_num;

/// What the running command is asking for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Ask {
    Name,
    Width,
    Height,
    Scale,
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// The displayed (sRGB) value of a linear one, 0..1.
fn encoded(v: f64) -> f64 {
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// RGBA pixels with straight alpha from the same picture over black and over white (RGBA
/// rows of the same size, their alpha ignored). Per channel, over black it is `a * c` and
/// over white `a * c + (1 - a)`, both in linear light when the view was blended in it
/// (`linear`); the alpha is the largest of the three channels', so no colour is brighter
/// than can be shown.
pub(crate) fn cut_out(black: &[u8], white: &[u8], linear: bool) -> Vec<u8> {
    let light: Vec<f64> = (0..=255u8)
        .map(|v| match v as f64 {
            v if linear => narwhal_ui_core::theme::srgb_to_linear(v),
            v => v / 255.0,
        })
        .collect();
    let byte = |v: f64| (v * 255.0).round() as u8;
    let mut out = Vec::with_capacity(black.len());
    for (b, w) in black.chunks_exact(4).zip(white.chunks_exact(4)) {
        if b[..3] == w[..3] {
            out.extend([b[0], b[1], b[2], 255]);
            continue;
        }
        let over = |k: usize| light[b[k] as usize];
        let alpha = (0..3)
            .map(|k| 1.0 - (light[w[k] as usize] - over(k)))
            .fold(0.0, f64::max)
            .min(1.0);
        if byte(alpha) == 0 {
            out.extend([0; 4]);
            continue;
        }
        let colour = |k: usize| {
            let v = (over(k) / alpha).min(1.0);
            byte(if linear { encoded(v) } else { v })
        };
        out.extend([colour(0), colour(1), colour(2), byte(alpha)]);
    }
    out
}

impl App {
    /// `ViewCaptureToFile`, with what was typed after it.
    pub(super) fn view_capture(&mut self, rest: &str) -> Changed {
        self.capture_draft = Capture::default();
        self.vpc = None;
        if let Err(e) = self.capture_draft.read(rest) {
            self.hud.cmd.message(e);
            self.sync();
            return redraw();
        }
        self.capture_or_ask()
    }

    /// Asks the host for the image once it has a file name, else asks for the name.
    fn capture_or_ask(&mut self) -> Changed {
        if self.capture_draft.has_path() {
            self.vpc = None;
            self.capture = Some(std::mem::take(&mut self.capture_draft));
            self.sync();
        } else {
            self.vpc = Some(Running::Capture(Ask::Name));
            self.vpc_ask();
        }
        redraw()
    }

    pub(super) fn capture_prompt(&self, ask: Ask) -> String {
        let cam = self.scene.camera();
        let c = &self.capture_draft;
        let (w, h) = c.unscaled((cam.width, cam.height));
        let scale = format_num(c.scale);
        match ask {
            Ask::Name => format!(
                "File name of the PNG image{} ( Width={w}  Height={h}  Scale={scale}  \
                 TransparentBackground={} ):",
                if self.dialogs {
                    ", or Enter to browse"
                } else {
                    ""
                },
                if c.transparent { "Yes" } else { "No" }
            ),
            Ask::Width => format!("Image width in pixels <{w}>:"),
            Ask::Height => format!("Image height in pixels <{h}>:"),
            Ask::Scale => format!("Scale of the image size <{scale}>:"),
        }
    }

    /// A line typed, or an option clicked, at one of the prompts.
    pub(super) fn capture_input(&mut self, ask: Ask, text: &str) -> Changed {
        let mut next = self.capture_draft.clone();
        let mut then = Ask::Name;
        let read = match (ask, text.to_ascii_lowercase().as_str()) {
            (Ask::Name, "") if self.dialogs => return self.capture_browse(),
            (Ask::Name, "") => return self.vpc_cancel(),
            (Ask::Name, "width") => {
                then = Ask::Width;
                Ok(())
            }
            (Ask::Name, "height") => {
                then = Ask::Height;
                Ok(())
            }
            (Ask::Name, "scale") => {
                then = Ask::Scale;
                Ok(())
            }
            (Ask::Name, "transparentbackground") => {
                next.transparent = !next.transparent;
                Ok(())
            }
            (Ask::Name, _) => next.read(text),
            // Enter keeps the value shown.
            (_, "") => Ok(()),
            (Ask::Width, v) => next.option(&format!("Width={v}")),
            (Ask::Height, v) => next.option(&format!("Height={v}")),
            (Ask::Scale, v) => next.option(&format!("Scale={v}")),
        };
        match read {
            Ok(()) => self.capture_draft = next,
            Err(e) => {
                self.hud.cmd.message(e);
                then = ask;
            }
        }
        if then == Ask::Name {
            return self.capture_or_ask();
        }
        self.vpc = Some(Running::Capture(then));
        self.vpc_ask();
        redraw()
    }

    /// Enter at the name prompt: the file chooser.
    fn capture_browse(&mut self) -> Changed {
        match self.choose_full(self.capture_request()) {
            Chosen::Path(mut p) => {
                if p.extension().is_none() {
                    p.set_extension("png");
                }
                if let Err(e) = self.capture_draft.set_path(p) {
                    self.hud.cmd.message(e);
                }
                self.capture_or_ask()
            }
            Chosen::Cancelled => self.vpc_cancel(),
            Chosen::Unavailable => {
                self.hud
                    .cmd
                    .message("ViewCaptureToFile: no file chooser here; type the file name");
                self.vpc_ask();
                redraw()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::picture::{service_capture, tests::quad_app};
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::render::{Gpu, Mode};
    use std::path::PathBuf;

    const ESC: &str = "\u{1b}";

    fn graphics() -> Gpu {
        Gpu::new(None, Gpu::instance()).expect("a GPU")
    }

    /// A folder of its own for one test.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nh-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn files(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    fn image(path: &std::path::Path) -> (u32, u32, Vec<u8>) {
        crate::document::decode_png(&std::fs::read(path).unwrap()).unwrap()
    }

    /// Acceptance: a 1200x800 capture writes a PNG of that size; here from the prompts,
    /// with the sizes typed as options, as values of a clicked option, and scaled.
    #[test]
    fn the_prompts_give_a_png_of_the_asked_size() {
        let dir = folder("capture-prompts");
        let graphics = graphics();
        let mut a = quad_app();
        let before = a.scene.doc.objects.clone();
        for (k, (lines, size)) in [
            ("Width=1200\nHeight=800\n", (1200, 800)),
            ("Width=1200 Height=800\n", (1200, 800)),
            ("Width\n1200\nHeight\n800\n", (1200, 800)),
            ("Width=600 Height=400\nScale=2\n", (1200, 800)),
            // The view is 300 x 200.
            ("Scale\n1.5\n", (450, 300)),
            ("Width=100 Scale=0.5\n", (50, 34)),
            ("", (300, 200)),
        ]
        .into_iter()
        .enumerate()
        {
            let shot = dir.join(format!("a shot {k}.png"));
            typed(&mut a, &format!("ViewCaptureToFile\n{lines}"));
            assert!(a.prompt().starts_with("File name of the PNG image ("));
            typed(&mut a, &format!("{}\n", shot.display()));
            assert!(a.vpc.is_none());
            service_capture(&mut a, &graphics);
            assert!(last(&a).starts_with("Captured the view"), "{}", last(&a));
            let (w, h, _) = image(&shot);
            assert_eq!((w, h), size, "{lines:?}");
        }
        // On one line too.
        let shot = dir.join("line.png");
        let line = format!(
            "ViewCaptureToFile Scale=4 {} Width=300 Height=200\n",
            shot.display()
        );
        typed(&mut a, &line);
        service_capture(&mut a, &graphics);
        let (w, h, _) = image(&shot);
        assert_eq!((w, h), (1200, 800));
        assert!(!a.history.can_undo(), "no Undo step");
        assert_eq!(a.scene.doc.objects, before);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_prompt_shows_the_options_and_starts_fresh_each_run() {
        let mut a = quad_app();
        let fresh = "File name of the PNG image ( Width=300  Height=200  Scale=1  \
                     TransparentBackground=No ):";
        typed(&mut a, "ViewCaptureToFile\n");
        assert_eq!(a.prompt(), fresh);
        typed(&mut a, "Width\n");
        assert_eq!(a.prompt(), "Image width in pixels <300>:");
        // Enter keeps the value.
        typed(&mut a, "\nWidth=600\nScale\n");
        assert_eq!(a.prompt(), "Scale of the image size <1>:");
        typed(&mut a, "2.5\nHeight\n");
        assert_eq!(a.prompt(), "Image height in pixels <400>:");
        typed(&mut a, "10\nTransparentBackground\n");
        assert_eq!(
            a.prompt(),
            "File name of the PNG image ( Width=600  Height=10  Scale=2.5  \
             TransparentBackground=Yes ):"
        );
        typed(&mut a, "TransparentBackground\n");
        assert!(a.prompt().contains("TransparentBackground=No"));
        typed(&mut a, ESC);
        typed(&mut a, "ViewCaptureToFile\n");
        assert_eq!(a.prompt(), fresh);
    }

    /// Acceptance: Esc writes nothing, at any of the prompts; nor does Enter without a
    /// name.
    #[test]
    fn esc_and_an_empty_name_write_nothing() {
        let dir = folder("capture-esc");
        let graphics = graphics();
        let mut a = quad_app();
        for lines in ["", "Width\n", "Height\n", "Scale\n", "Width=30\n"] {
            typed(&mut a, &format!("ViewCaptureToFile\n{lines}"));
            assert!(a.vpc.is_some());
            typed(&mut a, ESC);
            assert_eq!(last(&a), "ViewCaptureToFile cancelled");
            assert!(a.vpc.is_none() && a.capture.is_none());
            // The name is no longer waited for.
            typed(&mut a, &format!("{}\n", dir.join("late.png").display()));
            service_capture(&mut a, &graphics);
        }
        typed(&mut a, "ViewCaptureToFile\n\n");
        assert_eq!(last(&a), "ViewCaptureToFile cancelled");
        assert!(a.vpc.is_none() && a.capture.is_none());
        assert_eq!(files(&dir), 0);
        assert!(!a.history.can_undo());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A wrong answer is named and the question stays, with the values given before.
    #[test]
    fn a_wrong_answer_asks_again() {
        let mut a = quad_app();
        for (lines, said, prompt) in [
            ("shot.gif\n", "BMP, JPG, PNG or TIFF", "Width=300"),
            ("Scale=0\n", "Scale must be a number above 0", "Scale=1 "),
            ("Scale\n-1\n", "Scale must be a number above 0", "Scale of"),
            (
                "Width\nwide\n",
                "Width must be a whole number",
                "Image width",
            ),
            (
                "Height\n0\n",
                "Height must be a whole number",
                "Image height",
            ),
            ("TransparentBackground=1\n", "must be Yes or No", "=No"),
            (
                "DrawGrid=No\n",
                "DrawGrid is not implemented yet",
                "Width=300",
            ),
            // One wrong word: the others on its line are not taken either.
            ("Width=5 Scale=x\n", "Scale must be", "Width=300"),
        ] {
            typed(&mut a, &format!("ViewCaptureToFile\n{lines}"));
            let told = a.hud.cmd.transcript();
            assert!(told.iter().any(|l| l.contains(said)), "{lines:?}: {told:?}");
            assert!(a.prompt().contains(prompt), "{lines:?}: {}", a.prompt());
            assert!(a.capture.is_none());
            typed(&mut a, ESC);
        }
    }

    /// With the desktop's dialogs, Enter asks the file chooser.
    #[test]
    fn enter_opens_the_file_chooser() {
        use super::super::file_dialogs::tests::chooser_app;
        let answers = vec![Some("/x/one.png".into()), Some("/x/two".into()), None];
        let (mut a, asked) = chooser_app(answers);
        typed(&mut a, "ViewCaptureToFile\n");
        assert!(a
            .prompt()
            .starts_with("File name of the PNG image, or Enter to browse ("));
        assert!(asked.borrow().is_empty());
        typed(&mut a, "Width=40 Height=30\n\n");
        assert_eq!(asked.borrow().len(), 1);
        let request = asked.borrow()[0].clone();
        assert!(!request.open);
        assert_eq!(request.filters, [("PNG Images".into(), vec!["png".into()])]);
        assert_eq!(request.file_name.as_deref(), Some("View.png"));
        let mut asked_for = Capture::default();
        asked_for.read("/x/one.png Width=40 Height=30").unwrap();
        assert_eq!(a.take_capture(), Some(asked_for));
        // A name without an extension is a PNG.
        typed(&mut a, "ViewCaptureToFile\n\n");
        let mut asked_for = Capture::default();
        asked_for.read("/x/two.png").unwrap();
        assert_eq!(a.take_capture(), Some(asked_for));
        typed(&mut a, "ViewCaptureToFile\n\n");
        assert_eq!(last(&a), "ViewCaptureToFile cancelled");
        assert!(a.take_capture().is_none());
    }

    /// By hand: empty, solid, half-covered red, a soft shadow, and channels that differ.
    #[test]
    fn colour_and_alpha_are_solved_from_black_and_white() {
        let black = [
            [0, 0, 0, 255],
            [10, 200, 30, 255],
            [128, 0, 0, 255],
            [0, 0, 0, 9],
            [50, 120, 0, 255],
        ];
        let white = [
            [255, 255, 255, 255],
            [10, 200, 30, 255],
            [255, 127, 127, 255],
            [155, 155, 155, 9],
            [205, 175, 255, 255],
        ];
        assert_eq!(
            cut_out(&black.concat(), &white.concat(), false),
            [
                [0, 0, 0, 0],
                [10, 200, 30, 255],
                [255, 0, 0, 128],
                [0, 0, 0, 100],
                [64, 153, 0, 200],
            ]
            .concat()
        );
    }

    /// The same in linear light: a half-covered red (linear 0.5 is shown as 188) and the
    /// solid and empty pixels, which are taken as they are.
    #[test]
    fn soft_edges_are_solved_in_linear_light() {
        let black = [[188, 0, 0, 255], [10, 200, 30, 255], [0, 0, 0, 255]];
        let white = [[255, 188, 188, 255], [10, 200, 30, 255], [255; 4]];
        let cut = cut_out(&black.concat(), &white.concat(), true);
        assert_eq!(cut[4..], [10, 200, 30, 255, 0, 0, 0, 0]);
        assert_eq!(cut[1..3], [0, 0]);
        assert!(cut[0] >= 254 && cut[3].abs_diff(128) <= 1, "{cut:?}");
    }

    /// In every display mode the background is gone, the quad stays as solid as it is,
    /// and the image laid on black or white is the view drawn there.
    #[test]
    fn a_transparent_image_has_the_objects_without_the_background() {
        let dir = folder("capture-transparent");
        let graphics = graphics();
        let linear = crate::render::viewport_format(&graphics).is_srgb();
        let light = |v: u8| match v as f64 {
            v if linear => narwhal_ui_core::theme::srgb_to_linear(v),
            v => v / 255.0,
        };
        let mut a = quad_app();
        for mode in [
            Mode::Wireframe,
            Mode::Shaded,
            Mode::Rendered,
            Mode::Ghosted,
            Mode::Pen,
            Mode::Artistic,
            Mode::Monochrome,
        ] {
            a.scene.views[0].mode = mode;
            let shot = dir.join(format!("{mode:?}.png"));
            typed(
                &mut a,
                &format!(
                    "ViewCaptureToFile {} TransparentBackground=Yes\n",
                    shot.display()
                ),
            );
            service_capture(&mut a, &graphics);
            let (w, h, cut) = image(&shot);
            assert_eq!((w, h), (300, 200), "{mode:?}");
            let (_, _, opaque) = a.scene.capture_sized(&graphics, 0, 300, 200).unwrap();
            let at = |px: &[u8], x: usize, y: usize| -> [u8; 4] {
                px[(y * 300 + x) * 4..][..4].try_into().unwrap()
            };
            // The quad covers x 167..267, y 66..116; its diagonal ends at the top right.
            // Around it there is nothing: no background, paper, grid or axis. A Rendered
            // view's ground shadow stays: black, and partly clear.
            let (mut shadow, mut other) = (0, 0);
            for y in 0..200 {
                for x in 0..300 {
                    if (164..270).contains(&x) && (63..119).contains(&y) {
                        continue;
                    }
                    match at(&cut, x, y) {
                        [0, 0, 0, 0] => {}
                        [0, 0, 0, 1..=254] => shadow += 1,
                        _ => other += 1,
                    }
                }
            }
            assert_eq!(other, 0, "{mode:?}");
            assert_eq!(shadow > 0, mode == Mode::Rendered, "{mode:?}: {shadow}");
            assert_eq!(at(&cut, 10, 10), [0; 4], "{mode:?}");
            assert_eq!(at(&opaque, 20, 20)[3], 255, "{mode:?}");
            let inside = at(&cut, 190, 80);
            match mode {
                Mode::Wireframe => assert_eq!(inside, [0; 4]),
                Mode::Ghosted => assert!((1..255).contains(&inside[3]), "{inside:?}"),
                _ => assert_eq!(inside[3], 255, "{mode:?}"),
            }
            if matches!(mode, Mode::Shaded | Mode::Rendered | Mode::Monochrome) {
                assert_eq!(inside[..3], at(&opaque, 190, 80)[..3], "{mode:?}");
            }
            let both = [Some(0.0), Some(1.0)];
            let drawn = a.scene.capture_over(&graphics, 0, 300, 200, &both).unwrap();
            for (ground, over) in [(0.0, &drawn[0]), (1.0, &drawn[1])] {
                let worst = cut
                    .chunks_exact(4)
                    .zip(over.chunks_exact(4))
                    .flat_map(|(c, o)| {
                        let alpha = c[3] as f64 / 255.0;
                        (0..3).map(move |k| {
                            let laid = light(c[k]) * alpha + ground * (1.0 - alpha);
                            (laid - light(o[k])).abs()
                        })
                    })
                    .fold(0.0, f64::max);
                assert!(worst <= 0.01, "{mode:?} on {ground}: {worst}");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn it_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "viewcapturetofile" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line("ViewCaptureToFile").is_some());
        assert!(super::super::HOST_RUN_COMMANDS.contains(&"ViewCaptureToFile"));
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
        a.run_chrome_command("viewcapturetofile");
        assert!(a.prompt().starts_with("File name of the PNG image"));
    }
}
