//! Add-on class-registration manifest (blocker A6, #218).
//!
//! The ordered list of operator/menu classes `register()` hands to
//! `bpy.utils.register_class` (and `unregister()` removes in reverse), plus
//! the host sidebar categories whose panels are unregistered at startup. The
//! host glue only resolves each name to its class and calls the Blender API.

/// Every class the add-on registers, in registration order.
pub const REGISTERED_CLASSES: &[&str] = &[
    "NARWHAL_OT_command_input",
    "NARWHAL_OT_navigate",
    "NARWHAL_OT_navigate_mmb",
    "NARWHAL_OT_begin_typing",
    "NARWHAL_OT_start_command",
    "NARWHAL_OT_open_input",
    "NARWHAL_OT_set_display_mode",
    "NARWHAL_MT_recent_files",
    "NARWHAL_OT_run_command",
    "NARWHAL_OT_cancel",
    "NARWHAL_OT_repeat_last",
    "NARWHAL_OT_toggle_layer",
    "NARWHAL_OT_statusbar_click",
    "NARWHAL_OT_shell_theme",
    "NARWHAL_OT_show_unavailable",
    "NARWHAL_MT_shell_theme",
    "NARWHAL_OT_interface_scale",
    "NARWHAL_MT_interface_scale",
    "NARWHAL_OT_status_units",
    "NARWHAL_MT_status_units",
    "NARWHAL_OT_status_tolerance",
    "NARWHAL_MT_status_tolerance",
    "NARWHAL_OT_edge_radius",
    "NARWHAL_OT_menu_todo",
    "NARWHAL_OT_run_command_option",
    "NARWHAL_OT_maximize_viewport",
    "NARWHAL_OT_units_dialog",
    "NARWHAL_OT_options_dialog",
    "NARWHAL_OT_rebuild_dialog",
    "NARWHAL_OT_rebuild_preview",
    "NARWHAL_OT_extrude_dialog",
    "NARWHAL_OT_extrude_reset",
    "NARWHAL_OT_ai_refresh_models",
    "NARWHAL_OT_ai_settings",
    "NARWHAL_OT_ai_read_consent",
    "NARWHAL_OT_ai_box_approval",
    "NARWHAL_OT_layer_color",
    "NARWHAL_OT_ask_yes_no_cancel",
    "NARWHAL_OT_ai_modeling_approval",
    "NARWHAL_OT_ai_visual_consent",
    "NARWHAL_OT_ai_modeling_mode",
    "NARWHAL_OT_track_mouse",
    "NARWHAL_OT_osnap_toggle",
    "NARWHAL_OT_osnap_flag",
    "NARWHAL_OT_layer_menu_action",
    "NARWHAL_MT_layer_context",
    "NARWHAL_MT_sidebar_flyout",
    "NARWHAL_OT_gumball_menu",
    "NARWHAL_MT_gumball",
    "NARWHAL_OT_toolbar_tab",
    "NARWHAL_OT_toolbar_button",
    "NARWHAL_MT_toolbar_tabs",
    "NARWHAL_MT_context_viewport",
    "NARWHAL_MT_context_object",
    "NARWHAL_MT_context_control_point",
    "NARWHAL_MT_viewport_tab",
    "NARWHAL_MT_viewport_tab_add",
];

/// Host VIEW_3D sidebar categories whose panels are unregistered at startup
/// (the right dock replaces that sidebar). The application's own categories
/// must never appear here, so suppression can never catch a panel of ours.
pub const HOST_SIDEBAR_CATEGORIES: &[&str] = &["Tool", "View", "Item", "Animation"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_are_unique_named_and_ordered() {
        assert_eq!(REGISTERED_CLASSES.len(), 57);
        assert_eq!(REGISTERED_CLASSES[0], "NARWHAL_OT_command_input");
        assert_eq!(REGISTERED_CLASSES[56], "NARWHAL_MT_viewport_tab_add");
        for (i, name) in REGISTERED_CLASSES.iter().enumerate() {
            assert!(
                name.starts_with("NARWHAL_OT_") || name.starts_with("NARWHAL_MT_"),
                "{name}"
            );
            assert!(!REGISTERED_CLASSES[..i].contains(name), "duplicate {name}");
        }
    }

    /// The full order, pinned: it was measured equal to the retired Python
    /// `CLASSES` tuples, and any reorder must be a reviewed change here.
    #[test]
    fn full_registration_order_is_pinned() {
        const EXPECTED: [&str; 57] = [
            "NARWHAL_OT_command_input",
            "NARWHAL_OT_navigate",
            "NARWHAL_OT_navigate_mmb",
            "NARWHAL_OT_begin_typing",
            "NARWHAL_OT_start_command",
            "NARWHAL_OT_open_input",
            "NARWHAL_OT_set_display_mode",
            "NARWHAL_MT_recent_files",
            "NARWHAL_OT_run_command",
            "NARWHAL_OT_cancel",
            "NARWHAL_OT_repeat_last",
            "NARWHAL_OT_toggle_layer",
            "NARWHAL_OT_statusbar_click",
            "NARWHAL_OT_shell_theme",
            "NARWHAL_OT_show_unavailable",
            "NARWHAL_MT_shell_theme",
            "NARWHAL_OT_interface_scale",
            "NARWHAL_MT_interface_scale",
            "NARWHAL_OT_status_units",
            "NARWHAL_MT_status_units",
            "NARWHAL_OT_status_tolerance",
            "NARWHAL_MT_status_tolerance",
            "NARWHAL_OT_edge_radius",
            "NARWHAL_OT_menu_todo",
            "NARWHAL_OT_run_command_option",
            "NARWHAL_OT_maximize_viewport",
            "NARWHAL_OT_units_dialog",
            "NARWHAL_OT_options_dialog",
            "NARWHAL_OT_rebuild_dialog",
            "NARWHAL_OT_rebuild_preview",
            "NARWHAL_OT_extrude_dialog",
            "NARWHAL_OT_extrude_reset",
            "NARWHAL_OT_ai_refresh_models",
            "NARWHAL_OT_ai_settings",
            "NARWHAL_OT_ai_read_consent",
            "NARWHAL_OT_ai_box_approval",
            "NARWHAL_OT_layer_color",
            "NARWHAL_OT_ask_yes_no_cancel",
            "NARWHAL_OT_ai_modeling_approval",
            "NARWHAL_OT_ai_visual_consent",
            "NARWHAL_OT_ai_modeling_mode",
            "NARWHAL_OT_track_mouse",
            "NARWHAL_OT_osnap_toggle",
            "NARWHAL_OT_osnap_flag",
            "NARWHAL_OT_layer_menu_action",
            "NARWHAL_MT_layer_context",
            "NARWHAL_MT_sidebar_flyout",
            "NARWHAL_OT_gumball_menu",
            "NARWHAL_MT_gumball",
            "NARWHAL_OT_toolbar_tab",
            "NARWHAL_OT_toolbar_button",
            "NARWHAL_MT_toolbar_tabs",
            "NARWHAL_MT_context_viewport",
            "NARWHAL_MT_context_object",
            "NARWHAL_MT_context_control_point",
            "NARWHAL_MT_viewport_tab",
            "NARWHAL_MT_viewport_tab_add",
        ];
        assert_eq!(REGISTERED_CLASSES, EXPECTED);
    }

    #[test]
    fn no_panel_is_registered() {
        // A registered VIEW_3D Panel draws a category tab over the viewport;
        // the right dock and the drawn Osnap panel replace every one of them.
        assert!(REGISTERED_CLASSES.iter().all(|n| !n.contains("_PT_")));
    }

    #[test]
    fn host_sidebar_categories_exclude_our_own() {
        assert_eq!(
            HOST_SIDEBAR_CATEGORIES,
            ["Tool", "View", "Item", "Animation"]
        );
        for ours in ["Osnap", "Tools", "Layers"] {
            assert!(!HOST_SIDEBAR_CATEGORIES.contains(&ours));
        }
    }
}

#[cfg(test)]
mod json_tests {
    use super::*;

    #[test]
    fn tables_json_exports_the_manifest_in_order() {
        let v: serde_json::Value =
            serde_json::from_str(crate::keymap_policy::tables_json()).unwrap();
        assert_eq!(v["classes"], serde_json::json!(REGISTERED_CLASSES));
        assert_eq!(
            v["host_sidebar_categories"],
            serde_json::json!(HOST_SIDEBAR_CATEGORIES)
        );
    }
}
