// SPDX-License-Identifier: GPL-3.0-or-later
//! Live command previews (#1140): display only, never document geometry.
//!
//! Transform commands (Move, Copy, Rotate, Scale, Mirror) ghost the selection under
//! command_core's `transform_preview` matrix -- the wireframe today's app draws
//! (`ui._draw_transform_ghost`); no shaded copy (today draws none).

impl super::App {
    /// Sample exact construction data only for drawing. Neither these curves nor their
    /// samples enter document objects, the analytic master store, or Undo history.
    pub(super) fn command_curve_preview(
        &self,
        cursor: crate::tess::P3,
    ) -> Option<Vec<Vec<crate::tess::P3>>> {
        // TracePicture draws its cut lines on the picture (`preview_curves`).
        if let Some(r) = self.tracing.as_ref().filter(|r| !r.preview.is_empty()) {
            return Some(r.preview.clone());
        }
        if let Some(w) = self.array_srf_preview() {
            return Some(w);
        }
        let curves = if let Some(c) = self.offset_preview(cursor) {
            c
        } else if let Some(degree) = self.runner.control_curve_degree() {
            let mut points = self.runner.preview_points();
            if points.is_empty() {
                return Some(Vec::new());
            }
            points.push(cursor);
            vec![super::curve_cmds::control_point_curve(&points, degree)]
        } else {
            // Only a session that draws its own curves claims the preview; an empty
            // list falls through to the command's dynamic preview (Arc, Box, ...).
            Some(self.runner.preview_curves(cursor)?).filter(|c| !c.is_empty())?
        };
        Some(
            curves
                .iter()
                .map(|c| crate::tess::sample_curve(c, 0.0))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use crate::snap;

    fn top_cursor(a: &mut crate::app::App, p: [f64; 3]) {
        a.scene.active = 0;
        let (x, y) = snap::project(&a.scene.views[0].camera, p).unwrap();
        a.cursor(x, y);
    }

    fn ghost_has(a: &crate::app::App, p: [f64; 3]) -> bool {
        let (x, y) = snap::project(&a.scene.views[0].camera, p).unwrap();
        a.hud.marks.preview.iter().any(|s| {
            s.iter()
                .any(|q| (q.0 - x).abs() < 1.5 && (q.1 - y).abs() < 1.5)
        })
    }

    /// The transform ghost, drawn in the selection colour (`marks.ghost`).
    fn yellow_ghost_has(a: &crate::app::App, view: usize, p: [f64; 3]) -> bool {
        let (x, y) = snap::project(&a.scene.views[view].camera, p).unwrap();
        a.hud.marks.ghost.iter().any(|s| {
            s.iter()
                .any(|q| (q.0 - x).abs() < 1.5 && (q.1 - y).abs() < 1.5)
        })
    }

    /// MEASURED today `ui.GHOST_COLOR` = SELECT_COLOR (parity transform/move_mouse/01,
    /// copy/rotate/scale_mouse/02): Move, Copy, Rotate and Scale ghost the selection in
    /// the selection yellow in every pane, never in the (black) band colour.
    #[test]
    fn transform_ghosts_draw_in_the_selection_colour_in_every_view() {
        // (command, cursor, the ghost of corner (1,1,0), the ghost of corner (1,1,1))
        for (cmd, cursor, corner, up) in [
            (
                "Move\n0,0,0\n",
                [5.0, 3.0, 0.0],
                [6.0, 4.0, 0.0],
                [6.0, 4.0, 1.0],
            ),
            (
                "Copy\n0,0,0\n",
                [5.0, 3.0, 0.0],
                [6.0, 4.0, 0.0],
                [6.0, 4.0, 1.0],
            ),
            (
                "Rotate\n0,0,0\n1,0,0\n",
                [0.0, 3.0, 0.0],
                [-1.0, 1.0, 0.0],
                [-1.0, 1.0, 1.0],
            ),
            (
                "Scale\n0,0,0\n1,0,0\n",
                [2.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [2.0, 2.0, 2.0],
            ),
        ] {
            let mut a = four_views();
            a.scene.active = 0;
            typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
            a.scene.selected = vec![0];
            a.sync();
            typed(&mut a, cmd);
            top_cursor(&mut a, cursor);
            assert!(
                yellow_ghost_has(&a, 0, corner),
                "{cmd:?} Top: {}",
                a.prompt()
            );
            assert!(
                !ghost_has(&a, corner),
                "{cmd:?}: ghost not in the band colour"
            );
            for v in 1..a.scene.views.len() {
                assert!(yellow_ghost_has(&a, v, up), "{cmd:?} view {v}");
            }
            typed(&mut a, "\u{1b}");
            top_cursor(&mut a, cursor);
            assert!(a.hud.marks.ghost.is_empty(), "{cmd:?} cancelled ghost");
        }
    }

    #[test]
    fn move_ghosts_the_selection_until_the_pick_and_cancel_leaves_no_trace() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let before = a.scene.doc.objects[0].geometry.clone();
        let tris = a.scene.shaded.triangles.len();
        assert!(tris > 0);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Move\n");
        typed(&mut a, "0,0,0\n");
        top_cursor(&mut a, [5.0, 3.0, 0.0]);
        // The wire ghost: the box's corner (1,1,0) drawn at (6,4,0).
        assert!(yellow_ghost_has(&a, 0, [6.0, 4.0, 0.0]), "{:?}", a.prompt());
        // MEASURED `ui._draw_transform_ghost` (parity transform/move_mouse/01): only the
        // wire ghost; no shaded (selection-yellow) copy of the solid.
        assert!(a.scene.preview.triangles.is_empty(), "no shaded ghost");
        assert_eq!(a.scene.shaded.triangles.len(), tris);
        // Display only: the document has not moved.
        assert_eq!(a.scene.doc.objects[0].geometry, before);
        // Esc: no ghost, no change.
        typed(&mut a, "\u{1b}");
        top_cursor(&mut a, [5.0, 3.0, 0.0]);
        assert!(a.scene.preview.triangles.is_empty());
        assert!(!ghost_has(&a, [6.0, 4.0, 0.0]));
        assert!(!yellow_ghost_has(&a, 0, [6.0, 4.0, 0.0]));
        assert_eq!(a.scene.doc.objects[0].geometry, before);
    }

    /// MEASURED today `preview.preview_scale` / `preview_rotate` (parity
    /// transform/scale_mouse/02, rotate_mouse/02): after a reference point the band runs
    /// from the BASE point to the cursor (Rotate also keeps the base-to-reference line),
    /// never from the last picked point.
    #[test]
    fn scale_and_rotate_bands_start_at_the_base_point() {
        for (cmd, cursor) in [
            ("Scale\n0,0,0\n3,0,0\n", [4.0, 2.0, 0.0]),
            ("Rotate\n0,0,0\n3,0,0\n", [0.0, 3.0, 0.0]),
        ] {
            let mut a = four_views();
            a.scene.active = 0;
            typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
            a.scene.selected = vec![0];
            a.sync();
            typed(&mut a, cmd);
            top_cursor(&mut a, cursor);
            let cam = &a.scene.views[0].camera;
            let px = |p: [f64; 3]| snap::project(cam, p).unwrap();
            let near =
                |q: (f64, f64), r: (f64, f64)| (q.0 - r.0).abs() < 1.5 && (q.1 - r.1).abs() < 1.5;
            let (o, c, r) = (px([0.0; 3]), px(cursor), px([3.0, 0.0, 0.0]));
            let has = |a0, b0| {
                a.hud.marks.preview.iter().any(|s| {
                    (near(s[0], a0) && near(s[1], b0)) || (near(s[0], b0) && near(s[1], a0))
                })
            };
            assert!(has(o, c), "{cmd:?}: base-to-cursor band");
            assert!(!has(r, c), "{cmd:?}: no band from the reference point");
            if cmd.starts_with("Rotate") {
                assert!(has(o, r), "Rotate keeps the reference line");
            }
        }
    }

    /// MEASURED today `_line_width(.., CURVE_WIRE_WIDTH = 1.0)` (parity
    /// transform/scale_mouse/02 at interface scale 1.3): the preview band and the ghost
    /// cover one physical pixel across at any interface scale.
    #[test]
    fn preview_lines_stay_one_pixel_at_interface_scale_2() {
        let mut a = four_views();
        a.hud.chrome_state.scale = 2.0;
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let (w, h) = (super::super::tests::W, super::super::tests::H);
        a.hud.marks = Default::default();
        a.hud.marks.preview.push([(50.0, 100.5), (300.0, 100.5)]);
        a.hud.marks.moved.push([(50.0, 140.5), (300.0, 140.5)]);
        a.hud.marks.ghost.push([(50.0, 180.0), (300.0, 180.0)]);
        let t = crate::render::Offscreen::new(&gpu, w, h);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, w, h).unwrap();
        let px = t.read(&gpu);
        for y0 in [100u32, 140] {
            let cover: u32 = (y0 - 4..y0 + 5)
                .map(|y| px[((y * w + 200) * 4 + 3) as usize] as u32)
                .sum();
            assert!(
                (240..=270).contains(&cover),
                "line at {y0}: coverage {cover}/255"
            );
        }
        // The ghost: ONE fully covered pixel row, no anti-aliased fringe.
        let rows: Vec<u8> = (176u32..186)
            .map(|y| px[((y * w + 200) * 4 + 3) as usize])
            .collect();
        assert_eq!(rows.iter().filter(|&&a| a > 0).count(), 1, "{rows:?}");
        assert!(rows.contains(&255), "{rows:?}");
    }

    /// MEASURED parity transform/mirror_mouse/02 (Front): a selected object's edges
    /// behind ANOTHER object's faces show through them, dimmed (the selection yellow at
    /// ~1/3 alpha); an unselected object's do not, and the visible edges stay full yellow.
    #[test]
    fn selected_edges_show_dimmed_through_objects_in_front() {
        let mut a = four_views();
        a.scene.active = 0;
        // A (behind, y 10..12) and B (in front in Front, y 0..2, covering A).
        typed(&mut a, "Box\n0,10,0\n4,12,0\n4\n");
        typed(&mut a, "Box\n-3,0,-1\n7,2,0\n6\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        // The strongest yellow tint (red minus blue) near A's right edge at x=4, z=2.
        let tint = |a: &crate::app::App| {
            let (w, _h, px) = a.scene.capture(&gpu, 2).unwrap();
            let cam = a.scene.views[2].camera;
            let (x, y) = snap::project(&cam, [4.0, 10.0, 2.0]).unwrap();
            let (x, y) = (x - cam.x0, y - cam.y0);
            let mut best = (i32::MIN, 0u8);
            for dx in -3i32..=3 {
                let k = (((y as i32) as u32) * w + (x as i32 + dx) as u32) as usize * 4;
                let t = px[k] as i32 - px[k + 2] as i32;
                if t > best.0 {
                    best = (t, px[k]);
                }
            }
            best
        };
        let (t, _) = tint(&a);
        assert!(t < 15, "unselected A: hidden, no tint ({t})");
        a.scene.selected = vec![0];
        a.sync();
        let (t, r) = tint(&a);
        assert!(t > 40, "selected A: its hidden edge shows ({t})");
        // One layer at SELECTED_HIDDEN_ALPHA over B's face (~159 red); A's front and back
        // edges coincide in Front and must not stack (two layers: ~197).
        assert!(
            r < 180,
            "dimmed once, not full or stacked yellow (r {r}, tint {t})"
        );
        // B selected instead: A stays hidden; B's own back edges are not drawn dimmed
        // over B's own faces (none behind another object).
        a.scene.selected = vec![1];
        a.sync();
        let (t, _) = tint(&a);
        assert!(t < 15, "A unselected again ({t})");
    }

    /// MEASURED parity transform/mirror_mouse/02 (today `_copy_set` leaves the selection
    /// alone): Mirror with its default Copy=Yes keeps the ORIGINAL selected, with its
    /// Gumball; the mirrored copy is not selected.
    #[test]
    fn mirror_copy_keeps_the_original_selected() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Mirror\n0,0,0\n0,1,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.scene.selected_ids(), vec![id]);
        assert!(!a.hud.marks.gumball.is_empty(), "the Gumball stays");
    }

    /// MEASURED parity transform/rotate_mouse 03-04: Move / Rotate / Scale in place keep
    /// the transformed objects selected (yellow edges, Gumball), and so does their Undo.
    #[test]
    fn transforms_and_their_undo_keep_the_selection() {
        for cmd in [
            "Move\n0,0,0\n5,0,0\n",
            "Rotate\n0,0,0\n90\n",
            "Scale\n0,0,0\n2\n",
        ] {
            let mut a = four_views();
            a.scene.active = 0;
            typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
            typed(&mut a, "Line\n5,5,0\n6,6,0\n");
            let id = a.scene.doc.objects[0].id;
            a.scene.selected = vec![0];
            a.sync();
            typed(&mut a, cmd);
            assert_eq!(
                a.scene.selected_ids(),
                vec![id],
                "{cmd:?} done: {:?}",
                a.hud.cmd.transcript()
            );
            assert!(
                !a.hud.marks.gumball.is_empty(),
                "{cmd:?}: the Gumball stays"
            );
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.selected_ids(), vec![id], "{cmd:?} undone");
            assert!(
                !a.hud.marks.gumball.is_empty(),
                "{cmd:?} undone: the Gumball stays"
            );
        }
    }

    /// MEASURED today's NARWHAL_OT_cancel: an idle Esc keeps the selected objects.
    #[test]
    fn an_idle_esc_keeps_the_selected_objects() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "\u{1b}");
        assert_eq!(a.scene.selected, vec![0]);
        assert!(!a.hud.marks.gumball.is_empty(), "the Gumball stays");
    }

    #[test]
    fn rotate_scale_and_mirror_ghost_the_selection() {
        for (cmd, cursor, at) in [
            // Rotate about the origin: reference (1,0,0), cursor at 90 degrees.
            ("Rotate\n0,0,0\n1,0,0\n", [0.0, 3.0, 0.0], [-1.0, 1.0, 0.0]),
            // Scale x2 about the origin from reference (1,0,0).
            ("Scale\n0,0,0\n1,0,0\n", [2.0, 0.0, 0.0], [2.0, 2.0, 0.0]),
            ("Copy\n0,0,0\n", [5.0, 3.0, 0.0], [6.0, 4.0, 0.0]),
            // Mirror across the Y axis.
            ("Mirror\n0,0,0\n", [0.0, 5.0, 0.0], [-1.0, 1.0, 0.0]),
        ] {
            let mut a = four_views();
            a.scene.active = 0;
            typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
            a.scene.selected = vec![0];
            a.sync();
            typed(&mut a, cmd);
            top_cursor(&mut a, cursor);
            assert!(yellow_ghost_has(&a, 0, at), "{cmd:?} at {:?}", a.prompt());
            assert!(
                a.scene.preview.triangles.is_empty(),
                "{cmd:?}: wires only, no shaded ghost"
            );
        }
    }

    #[test]
    fn rotate_angle_stage_draws_the_reference_circle_through_the_cursor() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Rotate\n0,0,0\n");
        top_cursor(&mut a, [3.0, 0.0, 0.0]);
        // MEASURED preview.preview_rotate: the circle of radius 3 about the centre.
        for p in [[0.0, 3.0, 0.0], [-3.0, 0.0, 0.0], [0.0, -3.0, 0.0]] {
            assert!(ghost_has(&a, p), "{p:?}");
        }
        // ...and the radius line from the centre.
        assert!(ghost_has(&a, [0.0, 0.0, 0.0]));
    }

    #[test]
    fn arc_previews_the_arc_by_route() {
        let r = 4.0 / 2f64.sqrt();
        // StartPoint: the arc through start, end and the cursor (pure_core op 7).
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Arc\nStartPoint\n-4,0,0\n4,0,0\n");
        top_cursor(&mut a, [0.0, 4.0, 0.0]);
        assert!(ghost_has(&a, [r, r, 0.0]), "{}", a.prompt());
        assert!(a.scene.doc.objects.is_empty());
        // Center (the default): the CCW arc from the start to the cursor's angle (op 8).
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Arc\n0,0,0\n4,0,0\n");
        top_cursor(&mut a, [0.0, 7.0, 0.0]);
        assert!(ghost_has(&a, [r, r, 0.0]), "{}", a.prompt());
        assert!(!ghost_has(&a, [r, -r, 0.0]), "only the swept quarter");
        assert!(a.scene.doc.objects.is_empty());
    }

    #[test]
    fn ellipse_and_polygon_preview_their_shape() {
        // Ellipse: centre, first axis end, then the ring through the cursor (op 4).
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Ellipse\n0,0,0\n6,0,0\n");
        top_cursor(&mut a, [0.0, 2.0, 0.0]);
        assert!(ghost_has(&a, [-6.0, 0.0, 0.0]), "{}", a.prompt());
        assert!(ghost_has(&a, [0.0, -2.0, 0.0]));
        // Polygon (inscribed, NumSides=4): corners at the cursor and every quarter turn.
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Polygon\nNumSides\n4\n0,0,0\n");
        top_cursor(&mut a, [4.0, 0.0, 0.0]);
        for p in [[0.0, 4.0, 0.0], [-4.0, 0.0, 0.0], [0.0, -4.0, 0.0]] {
            assert!(ghost_has(&a, p), "{p:?} {}", a.prompt());
        }
        assert!(a.scene.doc.objects.is_empty());
    }

    /// #1140 acceptance 1-3 for the drawing commands: each previews at the cursor
    /// before its last pick, and Esc leaves no ghost and an empty document.
    #[test]
    fn drawing_commands_preview_at_the_cursor_and_cancel_cleanly() {
        for (cmd, cursor, at) in [
            ("Line\n0,0,0\n", [4.0, 0.0, 0.0], [4.0, 0.0, 0.0]),
            ("Polyline\n0,0,0\n4,0,0\n", [4.0, 4.0, 0.0], [4.0, 4.0, 0.0]),
            ("Curve\n0,0,0\n4,0,0\n", [4.0, 4.0, 0.0], [4.0, 4.0, 0.0]),
            ("Circle\n0,0,0\n", [3.0, 0.0, 0.0], [0.0, 3.0, 0.0]),
            ("Rectangle\n0,0,0\n", [4.0, 2.0, 0.0], [4.0, 0.0, 0.0]),
            ("Box\n0,0,0\n", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]),
            ("Cylinder\n0,0,0\n", [3.0, 0.0, 0.0], [-3.0, 0.0, 0.0]),
            ("Sphere\n0,0,0\n", [3.0, 0.0, 0.0], [0.0, -3.0, 0.0]),
        ] {
            let mut a = four_views();
            a.scene.active = 0;
            typed(&mut a, cmd);
            top_cursor(&mut a, cursor);
            assert!(ghost_has(&a, at), "{cmd:?} at {:?}", a.prompt());
            assert!(a.scene.doc.objects.is_empty(), "{cmd:?} display only");
            typed(&mut a, "\u{1b}");
            top_cursor(&mut a, cursor);
            assert!(a.hud.marks.preview.is_empty(), "{cmd:?} cancelled ghost");
            assert!(a.scene.doc.objects.is_empty(), "{cmd:?} cancelled doc");
        }
    }

    #[test]
    fn h1140_control_curve_previews_the_curve_not_just_the_last_control_edge() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Curve\n0,0,0\n0,4,0\n4,4,0\n");
        top_cursor(&mut a, [4.0, 0.0, 0.0]);
        assert!(
            ghost_has(&a, [2.0, 3.0, 0.0]),
            "cubic midpoint missing: {}",
            a.prompt()
        );
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "\u{1b}");
        assert!(a.hud.marks.preview.is_empty());
        assert!(a.scene.doc.objects.is_empty());
    }

    #[test]
    fn h1140_box_height_previews_all_edges_before_committing() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n2,1,0\n");
        let (x, y) = snap::project(&a.scene.views[2].camera, [2.0, 0.0, 3.0]).unwrap();
        a.cursor(x, y);
        // In Front the lifted left corner is distinct from the old rubber band at x=2.
        let (x, y) = snap::project(&a.scene.views[2].camera, [0.0, 0.0, 3.0]).unwrap();
        assert!(
            a.hud
                .marks
                .preview
                .iter()
                .flatten()
                .any(|q| (q.0 - x).abs() < 1.5 && (q.1 - y).abs() < 1.5),
            "top left edge missing: {}",
            a.prompt()
        );
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "\u{1b}");
        assert!(a.hud.marks.preview.is_empty());
        assert!(a.scene.doc.objects.is_empty());
    }
    #[test]
    fn h1140_preview_motion_cancel_and_commit_preserve_exact_document_state() {
        for (command, first, second, finish) in [
            (
                "Curve\n0,0,0\n0,4,0\n4,4,0\n",
                [4.0, 0.0, 0.0],
                [6.0, 0.0, 0.0],
                "6,0,0\n\n",
            ),
            (
                "Rectangle\n0,0,0\n",
                [2.0, 1.0, 0.0],
                [4.0, 3.0, 0.0],
                "4,3,0\n",
            ),
            (
                "Plane\n0,0,0\n",
                [2.0, 1.0, 0.0],
                [4.0, 3.0, 0.0],
                "4,3,0\n",
            ),
            (
                "Box\n0,0,0\n",
                [2.0, 1.0, 0.0],
                [4.0, 3.0, 0.0],
                "4,3,0\n2\n",
            ),
        ] {
            let mut a = four_views();
            a.scene.active = 0;
            typed(&mut a, "Line\n-8,-8,0\n-7,-7,0\n");
            let before = a.scene.doc.objects[0].clone();
            let history = (a.history.can_undo(), a.history.can_redo());
            typed(&mut a, command);
            let picks = a.runner.preview_points();
            top_cursor(&mut a, first);
            let old = a.hud.marks.preview.clone();
            top_cursor(&mut a, second);
            assert_ne!(
                old, a.hud.marks.preview,
                "{command}: cursor must move the shape"
            );
            assert_eq!(
                a.runner.preview_points(),
                picks,
                "motion must not answer a prompt"
            );
            assert_eq!(a.scene.doc.objects.len(), 1);
            assert_eq!(a.scene.doc.objects[0], before);
            assert_eq!((a.history.can_undo(), a.history.can_redo()), history);
            typed(&mut a, "\u{1b}");
            assert!(a.hud.marks.preview.is_empty(), "{command}: cancellation");
            assert!(a.scene.preview.triangles.is_empty());
            assert_eq!(a.scene.doc.objects, vec![before.clone()]);
            // No preview record may intercept Undo of the preceding real edit.
            typed(&mut a, "Undo\n");
            assert!(a.scene.doc.objects.is_empty());
            typed(&mut a, "Redo\n");
            assert_eq!(a.scene.doc.objects, vec![before.clone()]);
            typed(&mut a, command);
            top_cursor(&mut a, second);
            typed(&mut a, finish);
            assert_eq!(
                a.scene.doc.objects.len(),
                2,
                "{command}: only final input publishes"
            );
            assert!(a.hud.marks.preview.is_empty());
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects, vec![before], "{command}: one Undo");
        }
    }

    #[test]
    fn h1140_curve_preview_uses_the_live_degree_and_exact_commit_builder() {
        for degree in [2, 3] {
            let mut a = four_views();
            a.scene.active = 0;
            typed(
                &mut a,
                &format!("Curve\nDegree={degree}\n0,0,0\n0,4,0\n4,4,0\n"),
            );
            let cursor = [4.0, 0.0, 0.0];
            let wires = a.command_curve_preview(cursor).unwrap();
            typed(&mut a, "4,0,0\n\n");
            let crate::document::Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
                panic!("Curve must publish NURBS, never preview samples");
            };
            assert_eq!(c.order, degree + 1);
            assert_eq!(c.cvs.len(), 16);
            assert_eq!(wires, vec![crate::tess::sample_curve(c, 0.0)]);
        }
    }

    /// I-F11: the Move ghost follows a TYPED point immediately (no pointer motion), is
    /// drawn in every visible view, survives neither focus loss nor a command change,
    /// and accepting it is one Undo step that leaves no ghost behind.
    #[test]
    fn move_ghost_qualification_typed_views_focus_change_and_undo() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        let before = a.scene.doc.objects[0].geometry.clone();
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Move\n0,0,0\n");
        top_cursor(&mut a, [5.0, 3.0, 0.0]);
        // Every visible view draws the ghost: preview segments land in each pane.
        let views = a.scene.visible_views();
        assert!(views.len() == 4);
        for k in &views {
            let cam = &a.scene.views[*k].camera;
            let hit = a
                .hud
                .marks
                .preview
                .iter()
                .flatten()
                .any(|&(x, y)| cam.contains(x, y));
            assert!(hit, "view {k} has no ghost");
        }
        // Focus loss: the ghost goes, the command keeps running (prompt unchanged).
        let prompt = a.prompt();
        a.focus_lost();
        assert!(
            a.scene.preview.triangles.is_empty(),
            "shaded ghost survived focus loss"
        );
        assert_eq!(a.prompt(), prompt);
        // A command change (Esc, then Line) leaves no transform ghost.
        typed(&mut a, "\u{1b}Line\n");
        top_cursor(&mut a, [5.0, 3.0, 0.0]);
        assert!(
            a.scene.preview.triangles.is_empty(),
            "ghost survived a command change"
        );
        typed(&mut a, "\u{1b}");
        // Accept by typing the destination: one Undo restores, no ghost remains.
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Move\n0,0,0\n5,3,0\n");
        assert_ne!(a.scene.doc.objects[0].geometry, before);
        assert!(a.scene.preview.triangles.is_empty() && a.hud.marks.preview.is_empty());
        typed(&mut a, "Undo\n");
        // Order-independent: the history may hand faces back in another order.
        let key = |g: &crate::document::Geometry| {
            let crate::document::Geometry::Brep { faces, .. } = g else {
                return vec![format!("{g:?}")];
            };
            let mut k: Vec<String> = faces.iter().map(|f| format!("{:?}", f.surface)).collect();
            k.sort();
            k
        };
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(
            key(&a.scene.doc.objects[0].geometry),
            key(&before),
            "one Undo restores"
        );
    }

    /// Owner bug (native app, Perspective): moving the mouse at Box's height prompt did
    /// nothing. The height step is an AXIS step (`HeightAxisMixin`): the cursor rides the
    /// CPlane normal through the base, so a Perspective cursor above the base lifts the
    /// preview, and the click through the same pointer route (press + release) commits
    /// that height.
    fn persp_px(a: &crate::app::App, p: [f64; 3]) -> (f64, f64) {
        snap::project(&a.scene.views[1].camera, p).unwrap()
    }

    fn persp_ghost_has(a: &crate::app::App, p: [f64; 3]) -> bool {
        let (x, y) = persp_px(a, p);
        a.hud.marks.preview.iter().any(|s| {
            s.iter()
                .any(|q| (q.0 - x).abs() < 1.5 && (q.1 - y).abs() < 1.5)
        })
    }

    fn pointer_click(a: &mut crate::app::App, (x, y): (f64, f64)) {
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        a.release(x, y);
    }

    #[test]
    fn height_prompts_follow_the_pointer_in_perspective() {
        for (cmd, top) in [
            ("Box\n0,0,0\n2,1,0\n", [0.0, 0.0, 3.0]),
            ("Cylinder\n0,0,0\n1\n", [1.0, 0.0, 3.0]),
            ("Cone\n0,0,0\n1\n", [0.0, 0.0, 3.0]),
        ] {
            let mut a = four_views();
            if a.hud.flag("osnap") {
                a.hud.toggle("osnap");
            }
            if a.hud.flag("grid_snap") {
                a.hud.toggle("grid_snap");
            }
            typed(&mut a, cmd);
            a.scene.active = 1;
            let at = if cmd.starts_with("Box") {
                [2.0, 1.0, 3.0]
            } else {
                [0.0, 0.0, 3.0]
            };
            let (x, y) = persp_px(&a, at);
            a.cursor(x, y);
            assert!(
                persp_ghost_has(&a, top),
                "{cmd:?}: no lifted preview at {}",
                a.prompt()
            );
            assert!(a.scene.doc.objects.is_empty(), "{cmd:?}: display only");
            if !cmd.starts_with("Box") {
                continue; // Cylinder/Cone effects need the exact (OCCT) build.
            }
            pointer_click(&mut a, (x, y));
            assert_eq!(
                a.scene.doc.objects.len(),
                1,
                "{cmd:?}: {:?}",
                a.hud
                    .cmd
                    .transcript()
                    .iter()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
            );
            let (_, max) = crate::geom::bounds(&a.scene.doc.objects[0].geometry).unwrap();
            assert!((max[2] - 3.0).abs() < 1e-6, "{cmd:?}: height {max:?}");
        }
    }

    #[cfg(feature = "exact")]
    #[test]
    fn extrudecrv_distance_follows_the_pointer_in_perspective() {
        let mut a = four_views();
        if a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        if a.hud.flag("grid_snap") {
            a.hud.toggle("grid_snap");
        }
        typed(&mut a, "Circle\n0,0,0\n1\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\n");
        a.scene.active = 1;
        let px = persp_px(&a, [1.0, 0.0, 2.0]);
        pointer_click(&mut a, px);
        assert_eq!(
            a.scene.doc.objects.len(),
            2,
            "{:?}",
            a.hud
                .cmd
                .transcript()
                .iter()
                .rev()
                .take(3)
                .collect::<Vec<_>>()
        );
        let (_, max) = crate::geom::bounds(&a.scene.doc.objects.last().unwrap().geometry).unwrap();
        assert!((max[2] - 2.0).abs() < 1e-6, "extruded to {max:?}");
    }

    /// ExtrudeSrf's distance follows the pointer along the surface normal: the surface
    /// ghosts at the cursor's height before the click, and the click sets the distance.
    #[cfg(feature = "exact")]
    #[test]
    fn extrudesrf_distance_follows_the_pointer_with_a_ghost() {
        let mut a = four_views();
        if a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        if a.hud.flag("grid_snap") {
            a.hud.toggle("grid_snap");
        }
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let c = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("PlanarSrf\n{c}\n\n"));
        a.scene.selected = vec![1];
        typed(&mut a, "ExtrudeSrf\n");
        a.scene.active = 1;
        // The distance rides the surface normal through the surface's frame point.
        let (o, z) = a.runner.axis_constraint().expect("the distance axis");
        assert!(
            (z[2] - 1.0).abs() < 1e-12 && o[2].abs() < 1e-12,
            "{o:?} {z:?}"
        );
        let top = [o[0], o[1], 2.0];
        let px = persp_px(&a, top);
        a.cursor(px.0, px.1);
        // The disc's rim ghosts lifted by that distance.
        let (x, y) = persp_px(&a, [1.0, 0.0, 2.0]);
        let ghost_at = |a: &crate::app::App| {
            a.hud.marks.ghost.iter().any(|s| {
                s.iter()
                    .any(|q| (q.0 - x).abs() < 1.5 && (q.1 - y).abs() < 1.5)
            })
        };
        assert!(ghost_at(&a), "no ghost at {}", a.prompt());
        pointer_click(&mut a, px);
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let (_, max) = crate::geom::bounds(&a.scene.doc.objects.last().unwrap().geometry).unwrap();
        assert!((max[2] - 2.0).abs() < 1e-6, "extruded to {max:?}");
    }

    /// Owner bug: object snaps stopped once a curve was started. Every next point of
    /// Line / Polyline / Curve must still snap (today's app: `snap_at` on every hover).
    #[test]
    fn osnaps_keep_working_after_the_first_point() {
        for (cmd, view) in ["Line", "Polyline", "Curve", "InterpCrv"]
            .into_iter()
            .flat_map(|c| [(c, 0usize), (c, 1usize)])
        {
            let mut a = four_views();
            a.scene.active = view;
            typed(&mut a, "Line\n5,5,0\n7,5,0\n");
            if !a.hud.flag("osnap") {
                a.hud.toggle("osnap");
            }
            typed(&mut a, &format!("{cmd}\n"));
            // The first point is a real pointer click, as in the app.
            let cam = a.scene.views[view].camera;
            let first = snap::project(&cam, [0.0, 0.0, 0.0]).unwrap();
            pointer_click(&mut a, first);
            let (x, y) = snap::project(&cam, [7.0, 5.0, 0.0]).unwrap();
            a.cursor(x + 3.0, y + 2.0);
            assert!(
                a.hud.marks.snap.is_some(),
                "{cmd} view {view}: no snap marker after the first point"
            );
            assert!(
                a.hud
                    .marks
                    .preview
                    .iter()
                    .flatten()
                    .any(|q| (q.0 - x).abs() < 1.5 && (q.1 - y).abs() < 1.5),
                "{cmd} view {view}: preview not at the snap"
            );
        }
    }

    /// Owner bug: Curve creation lagged while the mouse moved. One pointer move (the
    /// full preview frame rebuild) must stay well inside a frame budget. Release builds
    /// only: the app ships optimised, and a debug build's timing says nothing about it.
    #[test]
    #[cfg(not(debug_assertions))]
    fn a_curve_preview_frame_is_fast() {
        let mut a = four_views();
        a.scene.active = 0;
        for k in 0..20 {
            let x = -9.0 + k as f64;
            typed(&mut a, &format!("Line\n{x},-9,0\n{x},9,0\n"));
        }
        let mut cmd = String::from("Curve\n");
        for k in 0..30 {
            cmd += &format!("{},{},0\n", k as f64 * 0.3 - 4.0, (k % 2) as f64);
        }
        typed(&mut a, &cmd);
        let (x, y) = snap::project(&a.scene.views[0].camera, [5.0, 5.0, 0.0]).unwrap();
        a.cursor(x, y);
        let t = std::time::Instant::now();
        let n = 40;
        for k in 0..n {
            a.cursor(x + k as f64, y);
        }
        let per = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        assert!(!a.hud.marks.preview.is_empty());
        assert!(per < 16.0, "pointer move took {per:.2} ms");
    }

    /// `_in_progress_snap_targets`: a polyline closes on its own start point -- the picked
    /// points of the running command are End snaps before they reach the document.
    #[test]
    fn a_running_curve_snaps_to_its_own_picked_points() {
        for cmd in ["Polyline", "Curve", "InterpCrv"] {
            let mut a = four_views();
            a.scene.active = 0;
            if !a.hud.flag("osnap") {
                a.hud.toggle("osnap");
            }
            typed(&mut a, cmd);
            typed(&mut a, "\n");
            for p in [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0]] {
                let px = snap::project(&a.scene.views[0].camera, p).unwrap();
                pointer_click(&mut a, px);
            }
            let (x, y) = snap::project(&a.scene.views[0].camera, [0.0, 0.0, 0.0]).unwrap();
            a.cursor(x + 4.0, y - 3.0);
            assert!(
                a.hud.marks.snap.is_some(),
                "{cmd}: no snap to its own start"
            );
            assert!(ghost_has(&a, [0.0, 0.0, 0.0]), "{cmd}: preview not closed");
        }
    }

    /// Mouse QA #8: after a CLICKED centre, Circle's preview is the circle through the
    /// cursor plus the radius line (today's rubber band), in Top and Perspective.
    #[test]
    fn circle_preview_follows_the_pointer_after_a_clicked_centre() {
        for view in [0usize, 1] {
            let mut a = four_views();
            a.scene.active = view;
            if a.hud.flag("osnap") {
                a.hud.toggle("osnap");
            }
            typed(&mut a, "Circle\n");
            let cam = a.scene.views[view].camera;
            let px = |p| snap::project(&cam, p).unwrap();
            pointer_click(&mut a, px([0.0, 0.0, 0.0]));
            for r in [3.0, 6.0] {
                let (x, y) = px([r, 0.0, 0.0]);
                a.cursor(x, y);
                let near = |p: [f64; 3]| {
                    let (x, y) = px(p);
                    a.hud
                        .marks
                        .preview
                        .iter()
                        .flatten()
                        .any(|q| (q.0 - x).abs() < 2.0 && (q.1 - y).abs() < 2.0)
                };
                assert!(
                    near([0.0, r, 0.0]),
                    "view {view} r={r}: circle not through the cursor"
                );
                let (c, e) = (px([0.0, 0.0, 0.0]), (x, y));
                let close = |q: (f64, f64), t: (f64, f64)| {
                    (q.0 - t.0).abs() < 2.0 && (q.1 - t.1).abs() < 2.0
                };
                assert!(
                    a.hud
                        .marks
                        .preview
                        .iter()
                        .any(|s| (close(s[0], c) && close(s[1], e))
                            || (close(s[1], c) && close(s[0], e))),
                    "view {view} r={r}: no radius line"
                );
            }
        }
    }

    /// `RectangleCmd.axis_constraint`: after a typed length the Width pick rides the far
    /// side, so a Perspective click sets the width from the pointer.
    #[test]
    fn rectangle_width_rides_the_far_side_after_a_typed_length() {
        let mut a = four_views();
        if a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        a.scene.active = 0;
        typed(&mut a, "Rectangle\n0,0,0\n4\n");
        let (x, y) = snap::project(&a.scene.views[0].camera, [7.0, 2.0, 0.0]).unwrap();
        a.cursor(x, y);
        let p = a.snapped(x, y).unwrap().point;
        assert!(
            (p[0] - 4.0).abs() < 1e-6 && (p[1] - 2.0).abs() < 1e-6,
            "{p:?} {}",
            a.prompt()
        );
        pointer_click(&mut a, (x, y));
        let (_, max) = crate::geom::bounds(&a.scene.doc.objects[0].geometry).unwrap();
        assert!(
            (max[0] - 4.0).abs() < 1e-6 && (max[1] - 2.0).abs() < 1e-6,
            "{max:?}"
        );
    }

    /// `_CoilCmd.axis_constraint`: Helix Vertical's axis end follows the pointer up the
    /// CPlane normal in Perspective.
    #[test]
    fn helix_vertical_axis_follows_the_pointer_in_perspective() {
        let mut a = four_views();
        if a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        typed(&mut a, "Helix\nVertical\n0,0,0\n");
        a.scene.active = 1;
        let before = a.hud.marks.preview.clone();
        let (x, y) = persp_px(&a, [0.0, 0.0, 4.0]);
        a.cursor(x, y);
        let snapped = a.snapped(x, y).unwrap().point;
        assert!(
            (snapped[2] - 4.0).abs() < 1e-6 && snapped[0].abs() < 1e-6,
            "{snapped:?} {before:?}"
        );
    }

    /// Owner/QA report: every hover or menu frame repainted the whole 3D scene (500-1000
    /// ms under load). With a loaded scene a chrome-only frame must reuse the cached
    /// viewport image (no scene draw) within a frame budget, and a camera change must
    /// draw the scene again.
    #[test]
    fn a_chrome_only_frame_reuses_the_viewport_image() {
        use crate::render::Gpu;
        let mut a = four_views();
        for k in 0..60 {
            let x = (k % 10) as f64 * 3.0 - 15.0;
            let y = (k / 10) as f64 * 3.0 - 9.0;
            typed(&mut a, &format!("Circle\n{x},{y},0\n1\n"));
        }
        let Ok(gpu) = Gpu::new(None, Gpu::instance()) else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let format = crate::render::viewport_format(&gpu);
        let mut renderer = crate::render::Renderer::new(&gpu, format);
        a.scene.upload(&gpu, &mut renderer);
        let (w, h) = (1280u32, 800u32);
        a.resize(w, h);
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let depth = crate::render::depth_view(&gpu, w, h);
        let mut cache = crate::SceneCache::default();
        cache.present(&a.scene, &gpu, &renderer, &depth, &target, None);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        assert_eq!(cache.scene_draws, 1);
        // Chrome-only frames: hover over the menubar and the toolbar.
        let t = std::time::Instant::now();
        for k in 0..20 {
            a.cursor(20.0 + k as f64 * 15.0, 8.0);
            cache.present(&a.scene, &gpu, &renderer, &depth, &target, None);
        }
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        let per = t.elapsed().as_secs_f64() * 1000.0 / 20.0;
        assert_eq!(cache.scene_draws, 1, "a hover frame redrew the scene");
        assert!(per < 16.0, "chrome-only frame took {per:.2} ms");
        // A camera change draws the scene again.
        let (x, y) = snap::project(&a.scene.views[0].camera, [0.0, 0.0, 0.0]).unwrap();
        a.wheel(x, y, 1.0, 0);
        cache.present(&a.scene, &gpu, &renderer, &depth, &target, None);
        assert_eq!(cache.scene_draws, 2, "a zoom must redraw the viewports");
        // A frame draws the views before it has a window image (the wait for one then
        // overlaps the drawing); presenting that frame only copies them.
        a.wheel(x, y, 1.0, 0);
        cache.prepare(&a.scene, &gpu, &renderer, &depth, (w, h, format), None);
        assert_eq!(
            cache.scene_draws, 3,
            "preparing did not draw the changed views"
        );
        cache.present(&a.scene, &gpu, &renderer, &depth, &target, None);
        assert_eq!(cache.scene_draws, 3, "the prepared views were drawn again");
    }

    /// Reads a COPY_SRC texture back as RGBA8 rows (tests).
    fn read_texture(dev: &crate::render::Gpu, t: &wgpu::Texture) -> Vec<u8> {
        let (w, h) = (t.width(), t.height());
        let padded = (w * 4).div_ceil(256) * 256;
        let buffer = dev.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (padded * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = dev.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            t.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            t.size(),
        );
        dev.queue.submit([enc.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        dev.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        let data = buffer.slice(..).get_mapped_range().expect("mapped");
        (0..h as usize)
            .flat_map(|r| data[r * padded as usize..][..w as usize * 4].to_vec())
            .collect()
    }

    /// An orbit or zoom in one pane redraws that pane only (one view, not four), and the
    /// picture is exactly the one a whole redraw gives (byte for byte). A draw through
    /// the renderer between frames (a capture) makes the next frame redraw every view.
    #[test]
    fn a_change_in_one_pane_redraws_only_that_pane() {
        use crate::render::Gpu;
        let mut a = four_views();
        for k in 0..24 {
            let x = (k % 6) as f64 * 3.0 - 9.0;
            let y = (k / 6) as f64 * 3.0 - 6.0;
            let cmd = match k % 3 {
                0 => format!("Box\n{x},{y},0\n{},{},0\n1\n", x + 1.0, y + 1.0),
                1 => format!("Sphere\n{x},{y},1\n0.9\n"),
                _ => format!("Circle\n{x},{y},0\n0.7\n"),
            };
            typed(&mut a, &cmd);
        }
        a.scene.selected = vec![0, 1, 2];
        a.sync();
        // Every pane in its own mode (Rendered paints its own fill, Wireframe draws
        // silhouettes, Shaded the hidden selected edges).
        a.scene.views[0].mode = crate::render::Mode::Wireframe;
        a.scene.views[2].mode = crate::render::Mode::Rendered;
        let Ok(dev) = Gpu::new(None, Gpu::instance()) else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let format = crate::render::viewport_format(&dev);
        let mut renderer = crate::render::Renderer::new(&dev, format);
        let (w, h) = (1280u32, 800u32);
        a.resize(w, h);
        a.scene.upload(&dev, &mut renderer);
        // The whole redraws compared against go through their own renderer (its own
        // multisampled targets), so they leave `renderer` alone.
        let mut wholes = crate::render::Renderer::new(&dev, format);
        a.scene.upload(&dev, &mut wholes);
        let texture = || {
            dev.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let depth = crate::render::depth_view(&dev, w, h);
        let (target, whole) = (texture(), texture());
        let mut cache = crate::SceneCache::default();
        cache.present(&a.scene, &dev, &renderer, &depth, &target, None);
        assert_eq!(cache.views_drawn, 4, "the first frame draws every view");
        let check = |a: &crate::app::App, cache_target: &wgpu::Texture, what: &str| {
            let mut fresh = crate::SceneCache::default();
            fresh.present(&a.scene, &dev, &wholes, &depth, &whole, None);
            let (got, want) = (read_texture(&dev, cache_target), read_texture(&dev, &whole));
            let differ = got.iter().zip(&want).filter(|(x, y)| x != y).count();
            assert!(
                differ == 0,
                "{what}: {differ} bytes differ from a whole redraw"
            );
        };
        for (k, pane) in [1usize, 0, 2, 3, 1].into_iter().enumerate() {
            // Two frames in a row each change one pane (an orbit, then a zoom in the
            // next pane): each draws one view.
            for (n, p) in [pane, (pane + 1) % 4].into_iter().enumerate() {
                let before = cache.views_drawn;
                let cam = &mut a.scene.views[p].camera;
                if n == 0 {
                    cam.orbit(25.0, 10.0);
                } else {
                    cam.zoom(1.0);
                }
                cache.present(&a.scene, &dev, &renderer, &depth, &target, None);
                assert_eq!(cache.views_drawn - before, 1, "step {k}: pane {p} changed");
            }
            check(&a, &target, &format!("step {k}, panes {pane} and next"));
            // Another draw through `renderer`, into a smaller target (its multisampled
            // targets are made again): the next frame of `cache` cannot keep its other
            // panes.
            let small = crate::render::Offscreen::new(&dev, w / 2, h / 2);
            a.scene
                .draw(&dev, &renderer, &small.color_view, &small.depth_view);
            let before = cache.views_drawn;
            a.scene.views[pane].camera.orbit(-5.0, 0.0);
            cache.present(&a.scene, &dev, &renderer, &depth, &target, None);
            assert_eq!(
                cache.views_drawn - before,
                4,
                "step {k}: another draw used the renderer's targets in between"
            );
            check(&a, &target, &format!("step {k}, after another draw"));
        }
        // A frame with no change draws nothing.
        let before = cache.views_drawn;
        cache.present(&a.scene, &dev, &renderer, &depth, &target, None);
        assert_eq!(cache.views_drawn, before);
    }

    /// Mouse QA: today's app keeps drawing the Gumball on the selection while Rotate and
    /// Scale pick their points (`draw_gumball` has no command check); its handles do not
    /// react to a press until the command ends.
    #[test]
    fn the_gumball_stays_drawn_while_a_transform_picks_points() {
        for cmd in ["Rotate", "Scale"] {
            let mut a = four_views();
            a.scene.active = 0;
            if !a.hud.flag("gumball") {
                a.hud.toggle("gumball");
            }
            typed(&mut a, "Line\n0,0,0\n4,0,0\n");
            a.scene.selected = vec![0];
            a.sync();
            typed(&mut a, &format!("{cmd}\n"));
            assert!(a.runner.active_name().is_some(), "{cmd}: {}", a.prompt());
            let w = a
                .gumball_widget(0)
                .expect("the Gumball is drawn during the command");
            let (x, y) = snap::project(&a.scene.views[0].camera, w.frame.origin).unwrap();
            assert!(
                !a.gumball_press(x, y, false, false),
                "{cmd}: a handle took the pick"
            );
        }
    }

    /// Mouse QA (offset_mouse pair): today draws the offset curve live at "Side to offset"
    /// on the cursor's side at the Distance; it flips with the cursor and adds nothing.
    #[test]
    fn offset_previews_the_curve_on_the_cursor_side() {
        let mut a = four_views();
        a.scene.active = 0;
        if a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        typed(&mut a, "Line\n-4,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Offset\nDistance=2\n");
        assert!(a.prompt().starts_with("Side to offset"), "{}", a.prompt());
        top_cursor(&mut a, [0.0, 3.0, 0.0]);
        assert!(
            ghost_has(&a, [-4.0, 2.0, 0.0]) && ghost_has(&a, [4.0, 2.0, 0.0]),
            "above"
        );
        top_cursor(&mut a, [0.0, -3.0, 0.0]);
        assert!(ghost_has(&a, [4.0, -2.0, 0.0]), "flips below");
        assert!(!ghost_has(&a, [4.0, 2.0, 0.0]));
        assert_eq!(a.scene.doc.objects.len(), 1, "display only");
    }
    /// MitCad's dimension popup: pressing `d` starts Dimension at once,
    /// the picks open the floating value field (measured value selected,
    /// bottom-left of the view), typing goes to the field not the command
    /// line, Up/Down step it, Enter applies it.
    #[test]
    fn sketch_dimension_popup_opens_steps_and_applies() {
        use narwhal_ui_core::routing::Key;
        let mut a = four_views();
        a.scene.active = 0;
        let px =
            |a: &crate::app::App, p: [f64; 3]| snap::project(&a.scene.views[0].camera, p).unwrap();
        typed(&mut a, "SketchLine\n");
        for p in [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        // Pressing d (no Enter, no command line) starts Dimension.
        a.key(Key::Other, 0, "d");
        typed(&mut a, "");
        assert!(
            a.prompt().contains("Dimension: pick"),
            "instant d: {}",
            a.prompt()
        );
        for p in [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "");
        assert!(
            a.hud.chrome_state.sketch_value.is_none(),
            "after 2 picks Dimension is in Place preview, editor not open yet"
        );
        assert!(
            a.prompt().contains("click where the value goes"),
            "{}",
            a.prompt()
        );
        // Click where the value goes (above the line): popup opens AT that point.
        let place = [4.0, 6.0, 0.0];
        let place_screen = px(&a, place);
        pointer_click(&mut a, place_screen);
        typed(&mut a, "");
        let popup = a
            .hud
            .chrome_state
            .sketch_value
            .as_ref()
            .expect("dimension popup open after placement click");
        assert_eq!(popup.label, "distance");
        assert_eq!(popup.text.text(), "10", "the measured value, selected");
        assert_eq!(popup.text.selection(), Some((0, 2)));
        // Popup floats AT the pick point (MitCad openValueEditor(toScreen(at))).
        assert_eq!(popup.screen_at, Some([place_screen.0, place_screen.1]));
        // And its drawn rectangle on the view is centered near that point.
        a.enable_chrome().unwrap();
        a.hud
            .encode(a.width, a.height, &mut |t: &str, px: f64| {
                crate::app::tests::mono(t, px)
            })
            .unwrap();
        let rect = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&narwhal_host_chrome::Target::SketchValueField)
            .expect("field rect");
        let cx = (rect[0] + rect[2]) * 0.5;
        assert!(
            (cx - place_screen.0).abs() < 12.0,
            "field centred on pick point: field cx={cx} pick x={}",
            place_screen.0
        );
        // Typing fills the popup, never the command line.
        typed(&mut a, "25");
        assert_eq!(a.hud.cmd.text(), "", "command line untouched");
        assert_eq!(
            a.hud
                .chrome_state
                .sketch_value
                .as_ref()
                .unwrap()
                .text
                .text(),
            "25"
        );
        // Up/Down step a plain value by one (MitCad's steppers).
        a.key(Key::Up, 0, "");
        assert_eq!(
            a.hud
                .chrome_state
                .sketch_value
                .as_ref()
                .unwrap()
                .text
                .text(),
            "26"
        );
        a.key(Key::Down, 0, "");
        typed(&mut a, "");
        // Enter accepts: the dimension drives the line to 25, popup closes.
        typed(&mut a, "\n");
        assert!(
            a.hud.chrome_state.sketch_value.is_none(),
            "popup closed after Enter: {:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "Finish\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        match &a.scene.doc.objects[0].geometry {
            crate::document::Geometry::Curve(c) => {
                let a0 = &c.cvs[0..3];
                let a1 = &c.cvs[4..7];
                let len = ((a1[0] - a0[0]).powi(2) + (a1[1] - a0[1]).powi(2)).sqrt();
                assert!((len - 25.0).abs() < 1e-6, "driven to 25, got {len}");
            }
            g => panic!("line curve expected: {g:?}"),
        }
    }

    #[test]
    fn sketch_dimension_popup_switches_and_refuses() {
        use narwhal_ui_core::routing::{Key, CTRL};
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.scene.views[0]
            .camera
            .zoom_extents([-10.0, -10.0, 0.0], [10.0, 10.0, 2.0]);
        a.scene.active = 0;
        let px =
            |a: &crate::app::App, p: [f64; 3]| snap::project(&a.scene.views[0].camera, p).unwrap();
        typed(&mut a, "SketchCircle\n");
        for p in [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        a.key(Key::Other, 0, "d");
        typed(&mut a, "");
        // Pick the circle's rim (not its centre) -> Place, then click where value goes.
        let xy = px(&a, [3.5355339059327378, 3.5355339059327378, 0.0]);
        pointer_click(&mut a, xy);
        let place_screen = px(&a, [8.0, 8.0, 0.0]);
        pointer_click(&mut a, place_screen);
        typed(&mut a, "");
        let popup = a.hud.chrome_state.sketch_value.as_ref().expect("popup");
        assert_eq!(
            popup.diameter,
            Some(true),
            "MitCad Auto: circle defaults to diameter"
        );
        assert_eq!(popup.text.text(), "10");
        // Ctrl+D switches to radius; the untouched text follows.
        a.key(Key::Other, CTRL, "d");
        typed(&mut a, "");
        let popup = a.hud.chrome_state.sketch_value.as_ref().expect("popup");
        assert_eq!(popup.diameter, Some(false), "radius after Ctrl+D");
        assert_eq!(popup.text.text(), "5");
        // The Ø button in the field switches back to diameter.
        let rect = a
            .hud
            .chrome
            .as_ref()
            .expect("chrome")
            .frame()
            .rect_of(&narwhal_host_chrome::Target::SketchValueDiameter)
            .expect("D button recorded");
        let (cx, cy) = (
            (rect[0] + rect[2]) / 2.0,
            a.height as f64 - (rect[1] + rect[3]) / 2.0,
        );
        a.press_with(cx, cy, false, false);
        typed(&mut a, "");
        let popup = a.hud.chrome_state.sketch_value.as_ref().expect("popup");
        assert_eq!(popup.diameter, Some(true), "diameter after Ø button");
        assert_eq!(popup.text.text(), "10");
        // Esc cancels the value stage and closes the popup, returning
        // Dimension to Pick (still in the sketch and in Dimension tool).
        a.key(Key::Esc, 0, "");
        typed(&mut a, "");
        assert!(a.hud.chrome_state.sketch_value.is_none(), "Esc closes it");
        assert!(
            a.prompt().contains("Dimension: pick"),
            "Esc returned Dimension to Pick (MitCad): {}",
            a.prompt()
        );
    }

    /// Real physical keyboard path (`keys::press_key`, winit keys and
    /// modifiers): letters a/c/x/z and spaces reach the popup, Cmd+A
    /// selects field text (not SelAll), and Cmd+D switches R/Ø (not text).
    #[test]
    fn sketch_value_popup_real_keyboard_keys_and_shortcuts() {
        use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
        let mut a = four_views();
        a.scene.active = 0;
        let px =
            |a: &crate::app::App, p: [f64; 3]| snap::project(&a.scene.views[0].camera, p).unwrap();
        typed(&mut a, "SketchCircle\n");
        for p in [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        crate::keys::press_key(
            &mut a,
            &WKey::Character("d".into()),
            Some("d"),
            ModifiersState::empty(),
            false,
            false,
        );
        assert!(a.prompt().contains("Dimension: pick"), "{}", a.prompt());
        let xy = px(&a, [3.5355339059327378, 3.5355339059327378, 0.0]);
        pointer_click(&mut a, xy);
        let ps = px(&a, [12.0, 8.0, 0.0]);
        pointer_click(&mut a, ps);
        typed(&mut a, "");
        assert!(a.hud.chrome_state.sketch_value.is_some(), "popup open");
        assert_eq!(
            a.hud.chrome_state.sketch_value.as_ref().unwrap().diameter,
            Some(true)
        );
        for ch in ['x', ' ', 'c', ' ', 'a'] {
            crate::keys::press_key(
                &mut a,
                &WKey::Character(ch.to_string().into()),
                Some(&ch.to_string()),
                ModifiersState::empty(),
                false,
                false,
            );
        }
        assert_eq!(
            a.hud
                .chrome_state
                .sketch_value
                .as_ref()
                .unwrap()
                .text
                .text(),
            "x c a"
        );
        assert_eq!(a.hud.cmd.text(), "", "nothing typed into command line");
        assert!(a.runner.active_is_sketch(), "sketch still active");
        let mut cmd = ModifiersState::empty();
        cmd.set(ModifiersState::SUPER, true);
        crate::keys::press_key(
            &mut a,
            &WKey::Character("d".into()),
            Some("d"),
            cmd,
            false,
            false,
        );
        assert_eq!(
            a.hud.chrome_state.sketch_value.as_ref().unwrap().diameter,
            Some(false),
            "Cmd+D switches to radius"
        );
        crate::keys::press_key(
            &mut a,
            &WKey::Character("a".into()),
            Some("a"),
            cmd,
            false,
            false,
        );
        assert_eq!(
            a.hud
                .chrome_state
                .sketch_value
                .as_ref()
                .unwrap()
                .text
                .selection(),
            Some((0, 5)),
            "Cmd+A selected popup text"
        );
        assert!(
            a.scene.selected.is_empty(),
            "SelAll did NOT run behind popup"
        );
        crate::keys::press_key(
            &mut a,
            &WKey::Named(NamedKey::Escape),
            None,
            ModifiersState::empty(),
            false,
            false,
        );
        assert!(
            a.hud.chrome_state.sketch_value.is_none(),
            "Esc closed popup"
        );
    }

    #[test]
    fn sketch_finish_exports_spline_and_arc() {
        let mut a = four_views();
        a.scene.active = 0;
        let px =
            |a: &crate::app::App, p: [f64; 3]| snap::project(&a.scene.views[0].camera, p).unwrap();
        typed(&mut a, "Sketch\n");
        // Arc centre (0,0), start (5,0), end (0,5): quarter arc.
        a.run_chrome_command("sketcharc");
        for p in [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [0.0, 5.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        // Spline through three fit points.
        a.run_chrome_command("sketchespline");
        for p in [[-8.0, -6.0, 0.0], [-4.0, -2.0, 0.0], [0.0, -6.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        a.run_chrome_command("sketchfinish");
        assert_eq!(a.runner.active_name(), None, "{:?}", a.prompt());
        assert_eq!(
            a.scene.doc.objects.len(),
            2,
            "arc + spline: {:?}",
            a.hud.cmd.transcript()
        );
        let spline = a
            .scene
            .doc
            .objects
            .iter()
            .find_map(|o| match &o.geometry {
                crate::document::Geometry::Curve(c) if c.order == 4 => Some(c),
                _ => None,
            })
            .expect("cubic spline curve in the document");
        assert_eq!(
            spline.cvs.len() / 4,
            5,
            "3 fit points fit to 5 control points"
        );
    }

    /// Host-level MitCad flow: ribbon switches tools inside the live sketch
    /// (never finishes it), clicking bodies selects, and a constraint
    /// button applies to the selection.
    #[test]
    fn sketch_ribbon_switches_tools_and_selection_constrains() {
        let mut a = four_views();
        a.scene.active = 0;
        let px =
            |a: &crate::app::App, p: [f64; 3]| snap::project(&a.scene.views[0].camera, p).unwrap();
        typed(&mut a, "Sketch\n");
        assert!(a.sketch_plane_pick, "plain Sketch asks for a plane first");
        typed(&mut a, "\n");
        assert_eq!(a.runner.active_name(), Some("Sketch"));
        // Ribbon-like host dispatch while in the session switches tools.
        a.run_chrome_command("sketchline");
        for p in [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        a.run_chrome_command("sketchline");
        for p in [[0.0, 5.0, 0.0], [4.0, 5.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        assert_eq!(
            a.runner.active_name(),
            Some("Sketch"),
            "ribbon clicks never finish the sketch"
        );
        // Click both line bodies at idle: in-session selection.
        for p in [[5.0, 0.0, 0.0], [2.0, 5.0, 0.0]] {
            let xy = px(&a, p);
            pointer_click(&mut a, xy);
        }
        assert!(
            a.prompt().contains("selected"),
            "prompt={} transcript={:?}",
            a.prompt(),
            a.hud.cmd.transcript()
        );
        a.run_chrome_command("sketchequal");
        assert_eq!(
            a.runner.active_name(),
            Some("Sketch"),
            "constraint applied inside the sketch"
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("Equal") && l.contains("applied")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        // Still nothing published until Finish.
        assert!(a.scene.doc.objects.is_empty());
        a.run_chrome_command("sketchfinish");
        assert_eq!(a.runner.active_name(), None, "{:?}", a.prompt());
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
    }

    #[test]
    fn sketch_session_builds_and_reopens_a_parametric_profile() {
        let mut a = four_views();
        a.scene.active = 0;
        let pts: Vec<(f64, f64)> = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]
            .iter()
            .map(|p| snap::project(&a.scene.views[0].camera, *p).unwrap())
            .collect();
        typed(&mut a, "SketchLine\n");
        for xy in pts {
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        // Driving dimension (MitCad): pick two points -> Place -> click
        // where the value goes -> type in the floating editor -> Enter.
        typed(&mut a, "SketchDimension\n0,0\n10,0\n0,8\n20\n");
        // Drag the joint (the constrained solve put it near 13.3,0) to (13,5).
        typed(&mut a, "SketchDrag\n13,0\n13,5\n");
        typed(&mut a, "\n");
        assert!(
            a.scene.doc.objects.is_empty(),
            "nothing publishes before Finish: prompt={} active={:?} transcript={:?}",
            a.prompt(),
            a.runner.active_name(),
            a.hud.cmd.transcript()
        );
        typed(&mut a, "Finish\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            2,
            "{:?} prompt={}",
            a.hud.cmd.transcript(),
            a.prompt()
        );
        // Tagged output + stored definition (parametric reopen data).
        {
            let auth = a.history.authority.as_ref().expect("authority");
            let tagged = auth
                .doc
                .objects()
                .filter(|o| {
                    o.attributes
                        .user_strings
                        .iter()
                        .any(|(k, _)| k == "NarwhalSketchId")
                })
                .count();
            assert_eq!(tagged, 2, "both curves carry NarwhalSketchId");
            assert!(
                auth.doc
                    .document_user_text()
                    .iter()
                    .any(|(k, _)| k.starts_with("NarwhalSketch/")),
                "definition stored as document user text"
            );
            assert_eq!(auth.doc.groups().len(), 1, "one Sketch group");
        }
        let before: Vec<_> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| format!("{:?}", o.geometry))
            .collect();
        // Parametric reopen: select the output, edit, finish replaces it.
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Sketch\n");
        assert_eq!(a.runner.active_name(), Some("Sketch"), "{}", a.prompt());
        typed(&mut a, "SketchDrag\n13,5\n13,9\n");
        typed(&mut a, "\nFinish\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", a.prompt());
        let after: Vec<_> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| format!("{:?}", o.geometry))
            .collect();
        assert_ne!(before, after, "re-edit moved the geometry");
    }

    /// Sketch lines never disappear when the mouse leaves a viewport to
    /// hover the left tools bar or chrome (flicker regression).
    #[test]
    fn sketch_lines_stay_drawn_over_tools_bar_and_chrome() {
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.resize(1600, 1000);
        a.scene.active = 0;
        typed(&mut a, "Sketch\n");
        a.run_chrome_command("sketchline");
        // typed() leaves a 640x400 chrome frame; refresh at real size so
        // chrome hit-testing matches the resized window.
        a.hud
            .encode(a.width, a.height, &mut |t: &str, px: f64| {
                crate::app::tests::mono(t, px)
            })
            .unwrap();
        for p in [[-5.0, 0.0, 0.0], [5.0, 0.0, 0.0]] {
            let xy = snap::project(&a.scene.views[0].camera, p).unwrap();
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        // Cursor inside Top pane over the line.
        let mid = snap::project(&a.scene.views[0].camera, [0.0, 0.0, 0.0]).unwrap();
        a.cursor(mid.0, mid.1);
        a.sync();
        let in_vp = a.hud.marks.preview.len();
        assert!(
            in_vp >= 4,
            "sketch lines drawn in preview: {in_vp} transcript={:?} prompt={:?}",
            a.hud.cmd.transcript(),
            a.prompt()
        );
        // Move onto left tools bar (chrome area, outside any viewport).
        a.cursor(20.0, 400.0);
        a.sync();
        a.hud
            .encode(a.width, a.height, &mut |t: &str, px: f64| {
                crate::app::tests::mono(t, px)
            })
            .unwrap();
        assert_eq!(
            a.hud.marks.preview.len(),
            in_vp,
            "sketch preview segments stay drawn when mouse is on the tools bar"
        );
        assert!(
            ghost_has(&a, [-5.0, 0.0, 0.0]) || ghost_has(&a, [5.0, 0.0, 0.0]),
            "the drawn sketch line still renders while hovering the tools bar"
        );
        // Pointer outside window entirely: still drawn.
        a.cursor_left();
        a.sync();
        assert!(
            a.hud.marks.preview.len() >= in_vp / 2
                && (ghost_has(&a, [-5.0, 0.0, 0.0]) || ghost_has(&a, [5.0, 0.0, 0.0])),
            "sketch lines stay drawn when cursor leaves the window"
        );
    }

    /// Switching to the Sketch ribbon re-lays viewports into chrome's
    /// viewport region, so Top and Perspective title chips all exist and
    /// never land under chrome's console/ribbon bands.
    #[test]
    fn sketch_ribbon_keeps_all_four_viewport_title_chips() {
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.resize(1800, 1000);
        for tab in [Some("Sketch".to_string()), None] {
            a.hud.chrome_state.active_tab = tab.clone();
            a.sync();
            a.hud
                .encode(a.width, a.height, &mut |t: &str, px: f64| {
                    crate::app::tests::mono(t, px)
                })
                .unwrap();
            let b = a.hud.bands(a.width, a.height);
            // scene.area matches chrome's viewport band.
            assert!(
                (a.scene.area[0] - b.viewport[0]).abs() < 1e-3
                    && (a.scene.area[1] - b.viewport[1]).abs() < 1e-3
                    && (a.scene.area[2] - b.viewport[2]).abs() < 1e-3,
                "scene area {:?} == bands viewport {:?} (tab={tab:?})",
                a.scene.area,
                b.viewport
            );
            for i in 0..4 {
                let pc = a
                    .hud
                    .view_chrome(i)
                    .unwrap_or_else(|| panic!("chip {i} exists for tab={tab:?}"));
                let r = &a.hud.marks.views[i].0;
                // Chip window-y-down rect lies inside its pane's top strip.
                assert!(pc.menu[0] >= r[0] - 1.0 && pc.menu[1] >= r[1]);
                assert!(
                    pc.menu[3] <= r[1] + 50.0,
                    "chip within pane top: {:?} vs {r:?}",
                    pc.menu
                );
            }
        }
    }

    /// MitCad hotkeys in sketch (L, T, O, D, Shift+E Equal, A annotations,
    /// Delete delete, Ctrl+Z in-session Undo) -- and model shortcuts (M/R
    /// etc.) do not hijack them.
    #[test]
    fn sketch_mitcad_hotkeys_and_shortcut_gating() {
        use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.scene.active = 0;
        typed(&mut a, "Sketch\n");
        typed(&mut a, "\n"); // Enter confirms the smart (current) plane
        let press = |a: &mut crate::app::App, ch: &str, shift: bool| {
            let mut m = ModifiersState::empty();
            if shift {
                m.set(ModifiersState::SHIFT, true);
            }
            crate::keys::press_key(
                a,
                &WKey::Character(ch.to_string().into()),
                Some(ch),
                m,
                false,
                false,
            );
        };
        press(&mut a, "l", false);
        assert!(a.prompt().contains("Line:"), "l -> Line: {}", a.prompt());
        for p in [[0.0, 0.0, 0.0], [12.0, 0.0, 0.0]] {
            let xy = snap::project(&a.scene.views[0].camera, p).unwrap();
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        press(&mut a, "t", false);
        assert!(
            a.prompt().contains("Trim:"),
            "t -> Trim (not model shortcut): {}",
            a.prompt()
        );
        press(&mut a, "o", false);
        assert!(
            a.prompt().contains("Offset:"),
            "o -> Offset: {}",
            a.prompt()
        );
        press(&mut a, "d", false);
        assert!(
            a.prompt().contains("Dimension: pick"),
            "d -> Dimension: {}",
            a.prompt()
        );
        typed(&mut a, "\n"); // leave Dimension tool to Idle (Step prompt via Esc better)
                             // Press a: annotations cycle message.
        press(&mut a, "a", false);
        assert!(
            a.hud
                .cmd
                .transcript()
                .last()
                .map(|s| s.contains("dimensions"))
                .unwrap_or(false),
            "A toggles annotations: {:?}",
            a.hud.cmd.transcript().last()
        );

        // Draw second line, select both, Shift+E applies Equal.
        a.run_chrome_command("sketchline");
        for p in [[0.0, 8.0, 0.0], [12.0, 8.0, 0.0]] {
            let xy = snap::project(&a.scene.views[0].camera, p).unwrap();
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        a.scene.views[0]
            .camera
            .zoom_extents([-4.0, -16.0, 0.0], [16.0, 16.0, 2.0]);
        a.sync();
        for q in [[6.0, 0.0, 0.0], [6.0, 8.0, 0.0]] {
            let xy = snap::project(&a.scene.views[0].camera, q).unwrap();
            pointer_click(&mut a, xy);
        }
        assert!(
            a.prompt().contains("2 selected"),
            "two lines selected before Shift+E: {} ({:?})",
            a.prompt(),
            a.hud.cmd.transcript()
        );
        press(&mut a, "E", true);
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .rev()
                .take(4)
                .any(|s| s.contains("Equal")),
            "Shift+E Equal applied: {:?}",
            &a.hud.cmd.transcript()[a.hud.cmd.transcript().len().saturating_sub(5)..]
        );

        // Delete deletes selected sketch line; Ctrl+Z undoes inside sketch.
        // Select first line at (3,0) if not selected.
        let xy = snap::project(&a.scene.views[0].camera, [9.0, 0.0, 0.0]).unwrap();
        pointer_click(&mut a, xy);
        crate::keys::press_key(
            &mut a,
            &WKey::Named(NamedKey::Delete),
            None,
            ModifiersState::empty(),
            false,
            false,
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .last()
                .map(|s| s.contains("deleted"))
                .unwrap_or(false),
            "Delete deletes sketch selection: {:?}",
            a.hud.cmd.transcript().last()
        );
        let mut ctrl = ModifiersState::empty();
        ctrl.set(ModifiersState::CONTROL, true);
        crate::keys::press_key(
            &mut a,
            &WKey::Character("z".into()),
            Some("z"),
            ctrl,
            false,
            false,
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .last()
                .map(|s| s.contains("undo"))
                .unwrap_or(false),
            "Ctrl+Z did in-sketch undo: {:?}",
            a.hud.cmd.transcript().last()
        );
        assert_eq!(a.runner.active_name(), Some("Sketch"), "sketch still open");
    }

    /// Sketch on MitCad world XZ datum plane: draws and finishes exact
    /// curves on world y=0 plane (x=+X, y=-Z local).
    #[test]
    fn sketch_on_world_xz_datum_plane() {
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.scene.active = 2; // Front, looking square at XZ (no camera alignment anymore)
        a.run_chrome_command("sketchxz");
        assert_eq!(a.runner.active_name(), Some("Sketch"));
        let plane = a.runner.sketch_plane().expect("sketch plane XZ");
        assert!(
            (plane.z[1] - 1.0).abs() < 1e-9,
            "XZ normal +Y: {:?}",
            plane.z
        );
        // Local line (2, 3) -> (10, 7) maps to world (2, 0, -3) -> (10, 0, -7).
        let w1 = plane.to_world(2.0, 3.0, 0.0);
        let w2 = plane.to_world(10.0, 7.0, 0.0);
        a.run_chrome_command("sketchline");
        for p in [w1, w2] {
            let xy = snap::project(&a.scene.views[2].camera, p).unwrap();
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        a.run_chrome_command("sketchfinish");
        assert_eq!(
            a.runner.active_name(),
            None,
            "sketch finished: {:?}",
            a.prompt()
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        match &a.scene.doc.objects[0].geometry {
            crate::document::Geometry::Curve(c) => {
                for h in c.cvs.chunks_exact(4) {
                    assert!(h[1].abs() < 1e-6, "point lies on XZ plane y=0: {h:?}");
                }
            }
            g => panic!("curve expected: {g:?}"),
        }
    }

    /// Sketch on a picked planar model face (`SketchPlane` pick): picks the
    /// top face of a box-like planar Brep face, draws on it, and its
    /// timeline card re-opens it with double-click (single click selects,
    /// timeline Finish exits).
    #[test]
    fn sketch_on_face_pick_and_timeline_edit_cycle() {
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.scene.active = 0;
        // Build a planar Brep face at z = 6 via a box (or planar surface).
        typed(&mut a, "Box\n-10,-10,0\n10,10,0\n6\n");
        assert!(
            !a.scene.doc.objects.is_empty(),
            "box created: {:?}",
            a.hud.cmd.transcript()
        );
        let has_brep_faces = a
            .scene
            .doc
            .objects
            .iter()
            .any(|o| matches!(o.geometry, crate::document::Geometry::Brep { .. }));
        assert!(has_brep_faces, "box display has Brep faces");
        // Project top-face interior point (0, 0, 6) and click it in SketchPlane pick.
        let top_screen = snap::project(&a.scene.views[0].camera, [0.0, 0.0, 6.0]).unwrap();
        a.run_chrome_command("sketchplane");
        assert!(a.sketch_plane_pick, "plane pick active");
        pointer_click(&mut a, top_screen);
        typed(&mut a, "");
        assert_eq!(
            a.runner.active_name(),
            Some("Sketch"),
            "sketch started on face: {:?}",
            a.hud.cmd.transcript()
        );
        let plane = a.runner.sketch_plane().expect("face sketch plane");
        assert!(
            (plane.origin[2] - 6.0).abs() < 1e-4,
            "sketch plane on face z=6: {plane:?} transcript={:?}",
            a.hud.cmd.transcript()
        );
        assert!(
            (plane.z[2].abs() - 1.0).abs() < 1e-5,
            "normal vertical: {:?}",
            plane.z
        );

        // Draw a line on the face (u,v from -3,0 to 4,0 on face plane).
        a.run_chrome_command("sketchline");
        for p in [[-3.0, 0.0, 6.0], [4.0, 0.0, 6.0]] {
            // Project through sketch plane local coords for exactness.
            let [u, v, _] = plane.from_world(p);
            let w = plane.to_world(u, v, 0.0);
            let xy = snap::project(&a.scene.views[0].camera, w).unwrap();
            pointer_click(&mut a, xy);
        }
        typed(&mut a, "\n");
        a.run_chrome_command("sketchfinish");
        assert_eq!(a.runner.active_name(), None, "finished: {}", a.prompt());
        assert_eq!(
            a.scene
                .doc
                .objects
                .iter()
                .filter(|o| matches!(o.geometry, crate::document::Geometry::Curve(_)))
                .count(),
            1
        );
        // Timeline now has 1 sketch card; simulate double click via press_with.
        a.hud
            .encode(a.width, a.height, &mut |t: &str, px: f64| {
                crate::app::tests::mono(t, px)
            })
            .unwrap();
        let tl = a.hud.timeline_layout();
        let card = tl.iter().find_map(|(h, r)| match h {
            crate::ui::TimelineHit::Sketch(0) => Some(*r),
            _ => None,
        });
        let card = card.expect("timeline Sketch(0) card rect");
        let (cx, cy) = ((card[0] + card[2]) / 2.0, (card[1] + card[3]) / 2.0);
        a.press_with(cx, cy, false, false);
        assert!(
            a.runner.active_name().is_none(),
            "single click selects, does not open"
        );
        assert!(
            !a.scene.selected.is_empty(),
            "single click selects sketch output"
        );
        a.press_with(cx, cy, false, false);
        assert_eq!(
            a.runner.active_name(),
            Some("Sketch"),
            "double click reopens sketch for edit"
        );
        // Timeline Finish button exits sketch cleanly and replaces output.
        a.hud
            .encode(a.width, a.height, &mut |t: &str, px: f64| {
                crate::app::tests::mono(t, px)
            })
            .unwrap();
        let fb = a
            .hud
            .timeline_layout()
            .into_iter()
            .find(|(h, _)| *h == crate::ui::TimelineHit::Finish)
            .map(|(_, r)| r)
            .expect("timeline Finish button while editing");
        a.press_with((fb[0] + fb[2]) / 2.0, (fb[1] + fb[3]) / 2.0, false, false);
        typed(&mut a, "");
        assert_eq!(
            a.runner.active_name(),
            None,
            "timeline Finish exits sketch: {}",
            a.prompt()
        );
        assert_eq!(
            a.scene
                .doc
                .objects
                .iter()
                .filter(|o| matches!(o.geometry, crate::document::Geometry::Curve(_)))
                .count(),
            1,
            "re-edit replaced output (no duplicate curves)"
        );
    }

    /// `SketchPlane` keyboard plane choice (`1`/`2`/`3` -> XY/XZ/YZ) starts
    /// on MitCad's YZ datum frame (x = -Z, y = +Y, normal +X).
    #[test]
    fn sketch_plane_pick_key_yz() {
        use winit::keyboard::{Key as WKey, ModifiersState};
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.scene.active = 0;
        a.run_chrome_command("sketchplane");
        assert!(a.sketch_plane_pick);
        crate::keys::press_key(
            &mut a,
            &WKey::Character("3".into()),
            Some("3"),
            ModifiersState::empty(),
            false,
            false,
        );
        assert!(!a.sketch_plane_pick);
        assert_eq!(a.runner.active_name(), Some("Sketch"));
        let plane = a.runner.sketch_plane().expect("YZ sketch plane");
        assert!((plane.z[0] - 1.0).abs() < 1e-9, "YZ normal +X: {plane:?}");
        assert!((plane.x[2] + 1.0).abs() < 1e-9, "YZ x axis -Z: {plane:?}");
    }

    /// MitCad `Mode::PickPlane`: clicking empty viewport space on a drawn
    /// origin datum plane picks it (Front view -> XZ), and the datum
    /// quads are drawn while picking.
    #[test]
    fn sketch_plane_pick_clicks_datum_plane_in_viewport() {
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.scene.active = 2; // Front
        a.run_chrome_command("sketchplane");
        assert!(a.sketch_plane_pick);
        // Datum quads are drawn as preview segments in every view.
        a.cursor(300.0, 200.0);
        a.sync();
        assert!(
            !a.hud.marks.preview.is_empty() || !a.hud.marks.ghost.is_empty(),
            "datum plane quads drawn while picking"
        );
        // Click empty Front-view space on the XZ datum plane (world (15, 0, 10)).
        let xy = snap::project(&a.scene.views[2].camera, [15.0, 0.0, 10.0]).unwrap();
        pointer_click(&mut a, xy);
        typed(&mut a, "");
        assert_eq!(
            a.runner.active_name(),
            Some("Sketch"),
            "sketch started on clicked datum: {:?}",
            a.hud.cmd.transcript()
        );
        let plane = a.runner.sketch_plane().expect("XZ datum plane");
        assert!(
            (plane.z[1] - 1.0).abs() < 1e-9,
            "clicked Front space picks XZ (normal +Y): {plane:?}"
        );
    }

    /// The 3D view gizmo is on by default (product decision; toggled by the
    /// ViewGizmo command) and draws in the Perspective pane. The shared
    /// `app()` test helper turns it off for its own tests, so the default is
    /// asserted on a fresh `HostUi` and the drawing with it re-enabled.
    #[test]
    fn view_cube_gizmo_is_on_by_default() {
        assert!(
            crate::ui::HostUi::new().view_gizmo_enabled,
            "view gizmo on by default"
        );
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.resize(1600, 1000);
        a.hud.view_gizmo_enabled = true;
        a.sync();
        assert!(a.hud.view_gizmo_enabled, "view cube gizmo on by default");
        assert_eq!(a.hud.view_gizmos.len(), 1, "only the Perspective pane");
        for (k, cube) in &a.hud.view_gizmos {
            assert_eq!(*k, 1);
            let list = cube.list().expect("cube draw list");
            assert!(!list.ops.is_empty(), "pane {k} cube draws ops");
        }
    }

    /// MitCad `Mode::PickPlane` in Perspective: clicking empty 3D space on
    /// a drawn datum plane picks that datum; clicking a model face in
    /// Perspective picks the face.
    #[test]
    fn sketch_plane_pick_in_perspective_viewport() {
        // Datum: click empty space over the XY datum in Perspective.
        let mut a = four_views();
        a.enable_chrome().unwrap();
        a.resize(1600, 1000);
        // The gizmo preference persists to the real prefs file on this
        // machine and parallel tests race on it; force it on here.
        a.hud.view_gizmo_enabled = true;
        a.sync();
        a.scene.active = 1; // Perspective
        a.run_chrome_command("sketchplane");
        assert!(a.sketch_plane_pick);
        let xy = snap::project(&a.scene.views[1].camera, [25.0, -15.0, 0.0]).unwrap();
        pointer_click(&mut a, xy);
        typed(&mut a, "");
        assert_eq!(
            a.runner.active_name(),
            Some("Sketch"),
            "started from Perspective pick: {:?}",
            a.hud.cmd.transcript()
        );
        let plane = a
            .runner
            .sketch_plane()
            .expect("XY datum from Perspective click");
        assert!(
            (plane.z[2] - 1.0).abs() < 1e-9,
            "XY picked in Perspective: {plane:?}"
        );
        assert!(
            !a.scene.views[1].camera.parallel,
            "sketching in Perspective keeps perspective projection (gizmo stays 3D)"
        );
        let cube_ops = a
            .hud
            .view_gizmos
            .iter()
            .find(|(pp, _)| *pp == 1)
            .map(|(_, c)| c.list().map(|l| l.ops.len()).unwrap_or(0))
            .unwrap_or(0);
        assert!(
            cube_ops > 0,
            "3D gizmo cube still drawn in Perspective during sketch: {cube_ops} ops cubes={:?} enabled={} cams={:?} marksviews={:?}",
            a.hud
                .view_gizmos
                .iter()
                .map(|(pp, c)| (*pp, c.box_, c.inside, c.list().map(|l| l.ops.len())))
                .collect::<Vec<_>>(),
            a.hud.view_gizmo_enabled,
            a.scene
                .views
                .iter()
                .map(|v| (v.camera.x0, v.camera.y0, v.camera.width, v.camera.height))
                .collect::<Vec<_>>(),
            a.hud.marks.views
        );

        // Face: click the top face of a box in Perspective.
        let mut b = four_views();
        b.enable_chrome().unwrap();
        b.resize(1600, 1000);
        b.scene.active = 0;
        typed(&mut b, "Box\n-10,-10,0\n10,10,0\n6\n");
        b.scene.active = 1; // Perspective
        b.run_chrome_command("sketchplane");
        let xy = snap::project(&b.scene.views[1].camera, [3.0, -8.0, 6.0]).unwrap();
        pointer_click(&mut b, xy);
        typed(&mut b, "");
        assert_eq!(
            b.runner.active_name(),
            Some("Sketch"),
            "started from Perspective face pick: {:?}",
            b.hud.cmd.transcript()
        );
        let plane = b
            .runner
            .sketch_plane()
            .expect("face plane from Perspective click");
        assert!(
            (plane.origin[2] - 6.0).abs() < 1e-4,
            "picked box top face z=6 in Perspective: {plane:?}"
        );
    }
}
