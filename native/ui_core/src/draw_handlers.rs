//! Draw-handler registration manifest (blocker A6, #218).
//!
//! The ordered list of viewport/editor draw callbacks the add-on installs at
//! startup. Blender runs handlers of one space/stage in REGISTRATION order, so
//! order here is a paint-order contract (grid under pictures under previews
//! under curves; the sidebar flyout above every other POST_PIXEL overlay).
//! The host glue only resolves `space` to a `bpy.types` class and `callback`
//! to a function and calls `draw_handler_add` in this order.

/// One draw-handler registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawHandlerSpec {
    /// Host bookkeeping group; one record list per group, so detach and
    /// idempotent attach stay per group.
    pub group: &'static str,
    /// `bpy.types` space class name.
    pub space: &'static str,
    /// Host callback name.
    pub callback: &'static str,
    pub region: &'static str,
    pub stage: &'static str,
    /// Only registered when the host lacks a window-level draw handler
    /// (`Window.draw_handler_add`), which otherwise paints these itself.
    pub without_window_chrome: bool,
}

const fn h(
    group: &'static str,
    space: &'static str,
    callback: &'static str,
    stage: &'static str,
    without_window_chrome: bool,
) -> DrawHandlerSpec {
    DrawHandlerSpec {
        group,
        space,
        callback,
        region: "WINDOW",
        stage,
        without_window_chrome,
    }
}

const V3D: &str = "SpaceView3D";
const INFO: &str = "SpaceInfo";
const PIXEL: &str = "POST_PIXEL";
const VIEW: &str = "POST_VIEW";

/// The groups, in attach order.
pub const DRAW_HANDLER_GROUPS: &[&str] = &[
    "cmdbar",
    "view_label",
    "preview",
    "snap",
    "point",
    "gumball",
];

/// Every draw handler, in registration order.
pub const DRAW_HANDLERS: &[DrawHandlerSpec] = &[
    // command bar, left and right dock bands share the INFO space type
    h("cmdbar", INFO, "draw_command_bar", PIXEL, false),
    h("cmdbar", INFO, "draw_left_band", PIXEL, false),
    h("cmdbar", INFO, "draw_right_band", PIXEL, false),
    // pane labels, tab strip, then the completion list on top of both
    h("view_label", V3D, "draw_viewport_label", PIXEL, false),
    h("view_label", V3D, "draw_viewport_tabs", PIXEL, false),
    h("view_label", V3D, "draw_completion_overlay", PIXEL, false),
    h(
        "view_label",
        V3D,
        "draw_sidebar_tooltip_overlay",
        PIXEL,
        true,
    ),
    h(
        "view_label",
        INFO,
        "draw_sidebar_tooltip_overlay",
        PIXEL,
        true,
    ),
    h(
        "view_label",
        V3D,
        "draw_sidebar_flyout_overlay",
        PIXEL,
        true,
    ),
    // POST_VIEW world passes; grid first, pictures behind diagnostic shading,
    // previews and curves
    h("preview", V3D, "draw_cplane_grid", VIEW, false),
    h("preview", V3D, "draw_rendered_pictures", VIEW, false),
    h("preview", V3D, "draw_diagnostic_shading", VIEW, false),
    h("preview", V3D, "draw_command_preview", VIEW, false),
    h("preview", V3D, "draw_curves", VIEW, false),
    h("preview", V3D, "draw_ground_shadow", VIEW, false),
    h("snap", V3D, "draw_snap_marker", PIXEL, false),
    h("point", V3D, "draw_point_markers", PIXEL, false),
    h("point", V3D, "draw_picture_ghost", VIEW, false),
    h("gumball", V3D, "draw_gumball", VIEW, false),
];

/// JSON rows `[group, space, callback, region, stage, without_window_chrome]`.
pub fn draw_handlers_json() -> serde_json::Value {
    serde_json::Value::Array(
        DRAW_HANDLERS
            .iter()
            .map(|d| {
                serde_json::json!([
                    d.group,
                    d.space,
                    d.callback,
                    d.region,
                    d.stage,
                    d.without_window_chrome
                ])
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(callback: &str, space: &str) -> usize {
        DRAW_HANDLERS
            .iter()
            .position(|d| d.callback == callback && d.space == space)
            .unwrap_or_else(|| panic!("{callback} on {space} missing"))
    }

    /// Hand-derived from the retired `_attach_*` functions in `narwhal3d/ui.py`.
    #[test]
    fn manifest_matches_retired_attach_functions() {
        let rows: Vec<_> = DRAW_HANDLERS
            .iter()
            .map(|d| {
                (
                    d.group,
                    d.space,
                    d.callback,
                    d.stage,
                    d.without_window_chrome,
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("cmdbar", INFO, "draw_command_bar", PIXEL, false),
                ("cmdbar", INFO, "draw_left_band", PIXEL, false),
                ("cmdbar", INFO, "draw_right_band", PIXEL, false),
                ("view_label", V3D, "draw_viewport_label", PIXEL, false),
                ("view_label", V3D, "draw_viewport_tabs", PIXEL, false),
                ("view_label", V3D, "draw_completion_overlay", PIXEL, false),
                (
                    "view_label",
                    V3D,
                    "draw_sidebar_tooltip_overlay",
                    PIXEL,
                    true
                ),
                (
                    "view_label",
                    INFO,
                    "draw_sidebar_tooltip_overlay",
                    PIXEL,
                    true
                ),
                (
                    "view_label",
                    V3D,
                    "draw_sidebar_flyout_overlay",
                    PIXEL,
                    true
                ),
                ("preview", V3D, "draw_cplane_grid", VIEW, false),
                ("preview", V3D, "draw_rendered_pictures", VIEW, false),
                ("preview", V3D, "draw_diagnostic_shading", VIEW, false),
                ("preview", V3D, "draw_command_preview", VIEW, false),
                ("preview", V3D, "draw_curves", VIEW, false),
                ("preview", V3D, "draw_ground_shadow", VIEW, false),
                ("snap", V3D, "draw_snap_marker", PIXEL, false),
                ("point", V3D, "draw_point_markers", PIXEL, false),
                ("point", V3D, "draw_picture_ghost", VIEW, false),
                ("gumball", V3D, "draw_gumball", VIEW, false),
            ]
        );
        assert!(DRAW_HANDLERS.iter().all(|d| d.region == "WINDOW"));
    }

    #[test]
    fn paint_order_invariants() {
        // the CPlane grid writes no depth: it must be under every other world pass
        let grid = index("draw_cplane_grid", V3D);
        assert!(DRAW_HANDLERS
            .iter()
            .enumerate()
            .all(|(i, d)| d.space != V3D || d.stage != VIEW || i >= grid));
        // reference pictures behind diagnostic shading, live previews and committed
        // curves (bug 70)
        assert!(index("draw_rendered_pictures", V3D) < index("draw_diagnostic_shading", V3D));
        assert!(index("draw_diagnostic_shading", V3D) < index("draw_command_preview", V3D));
        assert!(index("draw_command_preview", V3D) < index("draw_curves", V3D));
        assert_eq!(
            DRAW_HANDLERS
                .iter()
                .filter(|d| d.callback == "draw_rendered_pictures")
                .count(),
            1
        );
        // completion list above labels and tabs; flyout above the tooltip
        assert!(index("draw_viewport_tabs", V3D) < index("draw_completion_overlay", V3D));
        assert!(
            index("draw_sidebar_tooltip_overlay", V3D) < index("draw_sidebar_flyout_overlay", V3D)
        );
    }

    #[test]
    fn groups_are_contiguous_and_in_attach_order() {
        let mut seen: Vec<&str> = Vec::new();
        for d in DRAW_HANDLERS {
            if seen.last() != Some(&d.group) {
                assert!(!seen.contains(&d.group), "group {} split", d.group);
                seen.push(d.group);
            }
        }
        assert_eq!(seen, DRAW_HANDLER_GROUPS);
    }

    #[test]
    fn json_rows_mirror_the_table() {
        let v = draw_handlers_json();
        let rows = v.as_array().unwrap();
        assert_eq!(rows.len(), DRAW_HANDLERS.len());
        assert_eq!(
            rows[6],
            serde_json::json!([
                "view_label",
                "SpaceView3D",
                "draw_sidebar_tooltip_overlay",
                "WINDOW",
                "POST_PIXEL",
                true
            ])
        );
    }
}
