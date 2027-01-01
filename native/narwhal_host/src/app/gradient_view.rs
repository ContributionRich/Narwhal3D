// SPDX-License-Identifier: GPL-3.0-or-later
//! GradientView (#1868): a two-colour gradient behind the viewports.
//!
//! * `GradientView` turns it on or off in every viewport that shows the application
//!   background. OURS: a Rendered pane keeps its white, Pen and Artistic their paper.
//! * `GradientView Top=R,G,B Bottom=#RRGGBB` (either or both, on the command's line)
//!   sets the colours and turns it on; `Default` follows the theme again. OURS: the
//!   theme's own colours are [`crate::render::Gradient`]'s.
//!
//! Display only: no document change and no Undo step. It is an application setting,
//! written to the preferences file at once ([`crate::prefs::save_gradient_view`]).
use super::{App, Changed};
use crate::render::Gradient;
use narwhal_command_core::selection::{parse_color, ColorQuery};
use narwhal_command_core::text::repr;

/// `now` after the words typed behind the command; the refusal names the bad word.
fn changed(now: Gradient, words: &str) -> Result<Gradient, String> {
    let mut g = now;
    let mut words = words.split_whitespace().peekable();
    if words.peek().is_none() {
        g.on = !g.on;
        return Ok(g);
    }
    for word in words {
        let (key, value) = word.split_once('=').unwrap_or((word, ""));
        let slot = if key.eq_ignore_ascii_case("Top") {
            &mut g.top
        } else if key.eq_ignore_ascii_case("Bottom") {
            &mut g.bottom
        } else {
            return Err(format!("unknown option {}", repr(word)));
        };
        *slot = if value.eq_ignore_ascii_case("Default") {
            None
        } else {
            match parse_color(value)? {
                ColorQuery::Rgb(c) => Some(c),
                ColorQuery::Rgba(_) => {
                    return Err(format!(
                        "{key}: a transparent colour is not implemented yet"
                    ))
                }
            }
        };
    }
    g.on = true;
    Ok(g)
}

impl App {
    /// `GradientView`, with its options on the same line or none.
    pub(super) fn gradient_view_command(&mut self, line: &str) -> Option<Changed> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let word = word.trim_start_matches(['_', '-', '!', '\'']);
        if !word.eq_ignore_ascii_case("GradientView") {
            return None;
        }
        self.hud.cmd.set_last("GradientView");
        let message = match changed(self.scene.gradient, rest) {
            Ok(g) => {
                self.scene.gradient = g;
                let saved = match &self.prefs_path {
                    Some(path) => crate::prefs::save_gradient_view(path, &g),
                    None => Ok(()),
                };
                if let Err(e) = saved {
                    self.hud.cmd.message(format!("GradientView: {e}"));
                }
                format!("Gradient background {}", if g.on { "on" } else { "off" })
            }
            Err(e) => format!("GradientView: {e}"),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, four_views, typed};
    use super::*;
    use crate::render::{background, Gpu, Mode, Offscreen, Renderer};
    use crate::ui::TEST_THEME;
    use narwhal_ui_core::theme::ThemeId;

    const RED: [u8; 3] = [200, 30, 10];
    const BLUE: [u8; 3] = [10, 90, 240];

    fn graphics() -> Option<Gpu> {
        let dev = Gpu::new(None, Gpu::instance()).ok();
        if dev.is_none() {
            eprintln!("no GPU: skipped");
        }
        dev
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// A bare pane's rows, each of one opaque colour.
    fn rows(a: &App, dev: &Gpu, k: usize) -> Vec<[u8; 3]> {
        let (w, _, px) = a.scene.capture(dev, k).unwrap();
        px.chunks_exact(4 * w as usize)
            .map(|row| {
                let c = [row[0], row[1], row[2]];
                assert!(row.chunks_exact(4).all(|p| p[..3] == c && p[3] == 255));
                c
            })
            .collect()
    }

    /// Four panes with nothing but their background.
    fn bare_views() -> App {
        let mut a = four_views();
        assert!(a.scene.doc.objects.is_empty());
        hide_grids(&mut a);
        a
    }

    /// Types `line`, which shows the document's grids again, and hides them.
    fn run(a: &mut App, line: &str) {
        typed(a, &format!("{line}\n"));
        hide_grids(a);
    }

    fn hide_grids(a: &mut App) {
        for v in &mut a.scene.views {
            v.grid.show_grid = false;
            v.grid.show_grid_axes = false;
        }
    }

    fn near(a: [u8; 3], b: [f64; 3], tol: f64) -> bool {
        (0..3).all(|i| (a[i] as f64 - b[i]).abs() <= tol)
    }

    fn background_255() -> [f64; 3] {
        let b = background().map(|v| v * 255.0);
        [b[0], b[1], b[2]]
    }

    /// Acceptance: on, every pane with the application background shows top to bottom
    /// colours in even steps; the modes with their own background do not; again, solid.
    #[test]
    fn the_gradient_shows_in_every_pane_with_the_application_background() {
        let Some(dev) = graphics() else { return };
        let mut a = bare_views();
        let modes = [Mode::Wireframe, Mode::Shaded, Mode::Technical, Mode::XRay];
        for (v, m) in a.scene.views.iter_mut().zip(modes) {
            v.mode = m;
        }
        let solid: Vec<_> = (0..4).map(|k| rows(&a, &dev, k)).collect();
        let thumbnail = |a: &App| a.scene.thumbnail(&dev, Mode::Shaded, 64, 64);
        let file_preview = thumbnail(&a);
        let cut_out = |a: &App| a.scene.capture_transparent(&dev, 1, 64, 64).unwrap().2;
        assert!(cut_out(&a).chunks_exact(4).all(|p| p[3] == 0));
        for r in solid.iter().flatten() {
            assert!(near(*r, background_255(), 1.0), "{r:?}");
        }
        run(&mut a, "GradientView Top=200,30,10 Bottom=#0a5af0");
        assert_eq!(last(&a), "Gradient background on");
        let (_, _, seen, _) = a.scene.render_readback(&dev, 1).unwrap();
        assert_eq!(seen, a.scene.capture(&dev, 1).unwrap().2);
        assert_eq!(
            thumbnail(&a),
            file_preview,
            "a file's preview keeps the theme background"
        );
        assert!(
            cut_out(&a).chunks_exact(4).all(|p| p[3] == 0),
            "a capture without background has no gradient either"
        );
        for (k, m) in modes.iter().enumerate() {
            let r = rows(&a, &dev, k);
            let n = r.len() as f64;
            for (y, c) in r.iter().enumerate() {
                let t = (y as f64 + 0.5) / n;
                let want = [0, 1, 2].map(|i| RED[i] as f64 * (1.0 - t) + BLUE[i] as f64 * t);
                assert!(near(*c, want, 1.5), "{m:?} row {y}: {c:?}, not {want:?}");
            }
        }
        run(&mut a, "GradientView");
        assert_eq!(last(&a), "Gradient background off");
        let now: Vec<_> = (0..4).map(|k| rows(&a, &dev, k)).collect();
        assert_eq!(now, solid, "the solid background again");
        for m in [Mode::Rendered, Mode::Pen, Mode::Artistic] {
            a.scene.views[0].mode = m;
            let own = a.scene.capture(&dev, 0).unwrap();
            run(&mut a, "GradientView");
            assert_eq!(
                a.scene.capture(&dev, 0).unwrap(),
                own,
                "{m:?} keeps its own"
            );
            run(&mut a, "GradientView");
        }
    }

    /// The window's picture is kept between frames: the toggle draws it again, and every
    /// pane has its own full gradient, also one drawn again alone.
    #[test]
    fn the_window_picture_follows_the_toggle_and_a_single_pane_redraw() {
        let Some(dev) = graphics() else { return };
        let mut a = bare_views();
        let (w, h) = (a.width, a.height);
        let format = crate::render::viewport_format(&dev);
        let mut r = Renderer::new(&dev, format);
        a.scene.upload(&dev, &mut r);
        let t = Offscreen::new(&dev, w, h);
        let mut cache = crate::SceneCache::default();
        let mut drawn = |a: &App| {
            let before = cache.views_drawn;
            let size = (w, h, format);
            cache.prepare(&a.scene, &dev, &r, &t.depth_view, size, None);
            cache.views_drawn - before
        };
        assert_eq!((drawn(&a), drawn(&a)), (4, 0));
        run(&mut a, "GradientView Top=200,30,10 Bottom=10,90,240");
        assert_eq!((drawn(&a), drawn(&a)), (4, 0), "on");
        run(&mut a, "GradientView Bottom=10,90,241");
        assert_eq!(drawn(&a), 4, "another colour");
        let ends = |a: &App| {
            let px = t.read(&dev);
            for v in &a.scene.views {
                let c = &v.camera;
                let at = |y: f64| {
                    let x = c.x0 + c.width / 2.0;
                    let i = 4 * (y as usize * w as usize + x as usize);
                    [px[i], px[i + 1], px[i + 2]]
                };
                let (top, bottom) = (at(c.y0 + 1.0), at(c.y0 + c.height - 2.0));
                assert!(near(top, RED.map(f64::from), 4.0), "{}: {top:?}", v.name);
                let blue = BLUE.map(f64::from);
                assert!(near(bottom, blue, 4.0), "{}: {bottom:?}", v.name);
            }
        };
        a.scene
            .redraw_panes(&dev, &r, &t.color_view, &t.depth_view, &[0, 1, 2, 3]);
        ends(&a);
        let mut new = Renderer::new(&dev, format);
        a.scene.upload(&dev, &mut new);
        a.scene.draw(&dev, &new, &t.color_view, &t.depth_view);
        ends(&a);
        run(&mut a, "GradientView");
        assert_eq!(drawn(&a), 4, "off");
    }

    /// Grid lines keep their colours over the gradient in both themes, also over one
    /// that runs from darker to lighter than the lines.
    #[test]
    fn the_grid_keeps_its_colours_over_the_gradient() {
        let Some(dev) = graphics() else { return };
        for theme in [ThemeId::Light, ThemeId::Dark] {
            TEST_THEME.with(|t| t.set(Some(theme)));
            for typed_colours in ["", " Top=0,0,0 Bottom=255,255,255"] {
                let mut a = four_views();
                let k = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
                a.scene.views[k].mode = Mode::Shaded;
                typed(&mut a, &format!("GradientView{typed_colours}\n"));
                a.scene.views[k].grid.show_grid_axes = false;
                let (w, h, with) = a.scene.capture(&dev, k).unwrap();
                hide_grids(&mut a);
                let without = a.scene.capture(&dev, k).unwrap().2;
                let (w, h) = (w as usize, h as usize);
                let ink =
                    ["GRID_MINOR", "GRID_MAJOR"].map(|n| crate::ui::token(n).map(|v| v * 255.0));
                // Per eighth of the height: pixels of the grid in a grid colour.
                for band in 0..8 {
                    let mut lines = 0;
                    for i in (band * h / 8 * w)..((band + 1) * h / 8 * w) {
                        let p = [with[4 * i], with[4 * i + 1], with[4 * i + 2]];
                        let moved = (0..3).any(|c| p[c].abs_diff(without[4 * i + c]) > 3);
                        lines += (moved && ink.iter().any(|c| near(p, [c[0], c[1], c[2]], 6.0)))
                            as usize;
                    }
                    assert!(
                        lines > w / 8,
                        "{theme:?}{typed_colours} band {band}: {lines} grid pixels"
                    );
                }
            }
        }
        TEST_THEME.with(|t| t.set(None));
    }

    /// Without chosen colours the gradient starts at the theme background and follows a
    /// theme change.
    #[test]
    fn the_default_colours_follow_the_theme() {
        let on = Gradient {
            on: true,
            ..Default::default()
        };
        assert_eq!(Gradient::default().colors(), None);
        let of = |theme| {
            TEST_THEME.with(|t| t.set(Some(theme)));
            let [top, bottom] = on.colors().unwrap();
            assert_eq!(top, background().map(|v| v as f32), "{theme:?}");
            (top, bottom)
        };
        let (top, bottom) = of(ThemeId::Light);
        assert!((0..3).all(|k| bottom[k] > top[k] + 0.1 && bottom[k] <= 1.0));
        let (top, bottom) = of(ThemeId::Dark);
        assert!((0..3).all(|k| bottom[k] < top[k] - 0.02 && bottom[k] >= 0.0));
        TEST_THEME.with(|t| t.set(None));
    }

    #[test]
    fn options_set_the_colours_and_a_bad_word_changes_nothing() {
        let mut a = app();
        let doc = a.scene.doc.clone();
        let undo = a.history.can_undo();
        typed(&mut a, "_gradientview top=200,30,10\n");
        let want = Gradient {
            on: true,
            top: Some(RED),
            bottom: None,
        };
        assert_eq!(a.scene.gradient, want);
        // On already: another colour keeps it on and keeps the first colour.
        typed(&mut a, "-GradientView BOTTOM=#0a5af0\n");
        let want = Gradient {
            bottom: Some(BLUE),
            ..want
        };
        assert_eq!(a.scene.gradient, want);
        for (bad, said) in [
            ("Top=300,0,0", "out of range"),
            ("Bottom=1,2", "invalid color"),
            ("Top=", "no color given"),
            ("Top=1,2,3 Middle=4,5,6", "unknown option 'Middle=4,5,6'"),
            ("Top=1,2,3,4", "not implemented yet"),
            ("Off", "unknown option 'Off'"),
        ] {
            typed(&mut a, &format!("GradientView {bad}\n"));
            assert_eq!(a.scene.gradient, want, "{bad}");
            let l = last(&a);
            assert!(l.starts_with("GradientView: ") && l.contains(said), "{l}");
        }
        // Off and on again keeps the colours; Default returns to the theme's.
        typed(&mut a, "GradientView\n");
        assert_eq!(a.scene.gradient, Gradient { on: false, ..want });
        typed(&mut a, "GradientView\n");
        assert_eq!(a.scene.gradient, want);
        typed(&mut a, "GradientView Top=Default\n");
        assert_eq!(a.scene.gradient, Gradient { top: None, ..want });
        assert_eq!(a.scene.doc, doc, "the document is untouched");
        assert_eq!(a.history.can_undo(), undo, "no Undo step");
    }

    #[test]
    fn the_background_is_saved_with_the_application_settings() {
        let dir = std::env::temp_dir().join(format!("nw-gradient-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"theme":"dark","gradient_view_top":7}"#).unwrap();
        let start = || {
            let mut a = app();
            a.load_prefs(prefs.clone());
            a
        };
        let mut a = start();
        assert_eq!(a.scene.gradient, Gradient::default(), "off when absent");
        typed(&mut a, "GradientView Top=200,30,10\n");
        let want = Gradient {
            on: true,
            top: Some(RED),
            bottom: None,
        };
        let mut b = start();
        assert_eq!(b.scene.gradient, want, "a restart keeps it");
        // A new document keeps it: it belongs to the application.
        typed(&mut b, "GradientView\n");
        let c = start();
        assert_eq!(c.scene.gradient, Gradient { on: false, ..want });
        let text = std::fs::read_to_string(&prefs).unwrap();
        assert!(text.contains("dark"), "other settings stay: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gradient_view_is_on_the_view_menu() {
        use narwhal_host_chrome::content::MenuRow;
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let (_, view) = menus.iter().find(|(name, _)| name == "View").unwrap();
        let rows = view.iter().find_map(|row| match row {
            MenuRow::Submenu { label, rows, .. } if label == "Camera and Viewports" => Some(rows),
            _ => None,
        });
        let row = rows.unwrap().iter().find_map(|row| match row {
            MenuRow::Item {
                label,
                command: Some(command),
                enabled,
                ..
            } if command == "gradientview" => Some((label.clone(), *enabled)),
            _ => None,
        });
        assert_eq!(row, Some(("Gradient Background".to_string(), true)));
        a.run_chrome_command("gradientview");
        assert!(a.scene.gradient.on);
        assert!(crate::help_lines::help_line("GradientView").is_some());
    }
}
