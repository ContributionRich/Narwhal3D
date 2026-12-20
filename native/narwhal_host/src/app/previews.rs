// SPDX-License-Identifier: GPL-3.0-or-later
//! Live command previews (#1140): display only, never document geometry.
//!
//! Transform commands (Move, Copy, Rotate, Scale, Mirror) ghost the selection under
//! command_core's `transform_preview` matrix -- the wireframe today's app draws
//! (`ui._draw_transform_ghost`) and the selection's shaded display triangles.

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
        assert!(ghost_has(&a, [6.0, 4.0, 0.0]), "{:?}", a.prompt());
        // The shaded ghost: the box's display triangles, moved.
        let p = &a.scene.preview;
        assert_eq!(p.triangles.len(), tris);
        assert!(p
            .positions
            .iter()
            .any(|q| (q[0] - 6.0).abs() < 1e-9 && (q[1] - 4.0).abs() < 1e-9));
        // Display only: the document has not moved.
        assert_eq!(a.scene.doc.objects[0].geometry, before);
        // Esc: no ghost, no change.
        typed(&mut a, "\u{1b}");
        top_cursor(&mut a, [5.0, 3.0, 0.0]);
        assert!(a.scene.preview.triangles.is_empty());
        assert!(!ghost_has(&a, [6.0, 4.0, 0.0]));
        assert_eq!(a.scene.doc.objects[0].geometry, before);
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
            assert!(ghost_has(&a, at), "{cmd:?} at {:?}", a.prompt());
            assert!(!a.scene.preview.triangles.is_empty(), "{cmd:?} shaded");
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
}
