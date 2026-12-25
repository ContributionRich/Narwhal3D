const HOST_CORE_SOURCES: &[&str] = &[
    "blender_patches/apply_host_core.rs",
    "blender_patches/apply_native_startup.rs",
    "blender_patches/apply_native_painter.rs",
    "blender_patches/native_painter/WM_narwhal_painter.hh",
    "blender_patches/native_painter/wm_narwhal_painter.cc",
    "blender_patches/native_painter/bpy_narwhal_painter.hh",
    "blender_patches/native_painter/bpy_narwhal_painter.cc",
    "native/host_core/.gitignore",
    "native/host_core/Cargo.toml",
    "native/host_core/Cargo.lock",
    "native/host_core/README.md",
    "native/host_core/src/lib.rs",
    "native/host_core/src/scheduler.rs",
    "native/host_core/src/timers.rs",
    "native/host_core/tests/scheduler.rs",
    "native/host_core/tests/timers.rs",
    "native/host_core/src/services.rs",
    "native/host_core/tests/services.rs",
    "native/host_core/src/input.rs",
    "native/host_core/tests/input.rs",
    "native/host_core/src/startup.rs",
    "native/host_core/tests/startup.rs",
    "native/host_core/src/scene.rs",
    "native/host_core/tests/scene.rs",
    "native/host_core/host/test_support/WM_api.hh",
    "native/host_core/include/host_core.h",
    "native/host_core/tests/abi.c",
    "native/host_core/host/WM_narwhal_host_core.hh",
    "native/host_core/host/wm_narwhal_host_core.cc",
    "native/host_core/host/wm_narwhal_hooks.cc",
    "native/host_core/host/WM_narwhal_startup.hh",
    "native/host_core/host/wm_narwhal_startup.cc",
    "native/host_core/host/wm_narwhal_scene.cc",
    "native/host_core/host/README.md",
    "native/host_core/host/tests.rs",
    "native/host_core/host/test_support/BKE_context.hh",
    "native/host_core/host/test_support/BLI_threads.h",
    "native/host_core/host/test_support/WM_types.hh",
    "native/host_core/host/test_support/DNA_windowmanager_types.h",
    "native/host_core/host/test_support/witness.cc",
];

const HOST_SDK_SOURCES: &[&str] = &[
    "native/host_sdk/.gitignore",
    "native/host_sdk/Cargo.toml",
    "native/host_sdk/Cargo.lock",
    "native/host_sdk/README.md",
    "native/host_sdk/src/lib.rs",
    "native/host_sdk/src/abi.rs",
    "native/host_sdk/src/input.rs",
    "native/host_sdk/src/facade.rs",
    "native/host_sdk/src/fake_host.rs",
    "native/host_sdk/examples/minimal_extension.rs",
    "native/host_sdk/tests/conformance.rs",
];

const COMMAND_CORE_SOURCES: &[&str] = &[
    "native/command_core/.gitignore",
    "native/command_core/Cargo.toml",
    "native/command_core/Cargo.lock",
    "native/command_core/README.md",
    "native/command_core/src/lib.rs",
    "native/command_core/src/ellipse.rs",
    "native/command_core/src/engine.rs",
    "native/command_core/include/command_core.h",
    "native/command_core/tests/sessions.rs",
    "native/command_core/tests/limit.rs",
    "native/command_core/tests/abi.c",
    "native/command_core/src/protocol.rs",
    "native/command_core/src/text.rs",
    "native/command_core/tests/protocol.rs",
    "native/command_core/src/catalog.rs",
    "native/command_core/src/controller.rs",
    "native/command_core/tests/catalog.rs",
    "native/command_core/tests/controller.rs",
    "native/command_core/tests/data/command_registry_base.tsv",
    "native/command_core/tests/data/command_registry_final.tsv",
    "native/command_core/tests/data/command_aliases.tsv",
    "native/command_core/tests/data/command_resolution.tsv",
    "native/command_core/src/catalog_abi.rs",
    "native/command_core/tests/catalog_abi.rs",
    "native/command_core/src/controller_abi.rs",
    "native/command_core/tests/controller_abi.rs",
    "native/command_core/src/selection.rs",
    "native/command_core/src/selection_visibility.rs",
    "native/command_core/tests/selection.rs",
    "native/command_core/src/other_commands/mod.rs",
    "native/command_core/src/other_commands/area_moments.rs",
    "native/command_core/tests/other_commands_area_moments.rs",
    "native/command_core/src/other_commands/edgesrf.rs",
    "native/command_core/tests/other_commands_edgesrf.rs",
    "native/command_core/src/other_commands/sweep_sessions.rs",
    "native/command_core/tests/other_commands_sweep_sessions.rs",
    "native/command_core/src/other_commands/explode_surfaces.rs",
    "native/command_core/tests/other_commands_explode_surfaces.rs",
    "native/command_core/src/other_commands/planarsrf.rs",
    "native/command_core/tests/other_commands_planarsrf.rs",
    "native/command_core/src/other_commands/mode_swaps.rs",
    "native/command_core/tests/other_commands_mode_swaps.rs",
    "native/command_core/src/other_commands/plane.rs",
    "native/command_core/tests/other_commands_plane.rs",
    "native/command_core/src/other_commands/pyramid.rs",
    "native/command_core/tests/other_commands_pyramid.rs",
    "native/command_core/src/other_commands/tube.rs",
    "native/command_core/tests/other_commands_tube.rs",
    "native/command_core/src/other_commands/torus.rs",
    "native/command_core/tests/other_commands_torus.rs",
    "native/command_core/src/other_commands/ellipsoid.rs",
    "native/command_core/tests/other_commands_ellipsoid.rs",
    "native/command_core/src/other_commands/volume_moments.rs",
    "native/command_core/tests/other_commands_volume_moments.rs",
    "native/command_core/src/other_commands/check.rs",
    "native/command_core/tests/other_commands_check.rs",
    "native/command_core/src/other_commands/show_edges.rs",
    "native/command_core/tests/other_commands_show_edges.rs",
    "native/command_core/src/other_commands/hydrostatics.rs",
    "native/command_core/tests/other_commands_hydrostatics.rs",
    "native/command_core/src/other_commands/stl_import.rs",
    "native/command_core/tests/other_commands_stl_import.rs",
    "native/command_core/src/other_commands/obj_import.rs",
    "native/command_core/tests/other_commands_obj_import.rs",
    "native/command_core/src/other_commands/stl_export.rs",
    "native/command_core/tests/other_commands_stl_export.rs",
    "native/command_core/src/other_commands/leader.rs",
    "native/command_core/tests/other_commands_leader.rs",
    "native/command_core/src/other_commands/hatch.rs",
    "native/command_core/tests/other_commands_hatch.rs",
    "native/command_core/src/other_commands/cone.rs",
    "native/command_core/tests/other_commands_cone.rs",
    "native/command_core/src/other_commands/truncated_cone.rs",
    "native/command_core/tests/other_commands_truncated_cone.rs",
    "native/command_core/src/other_commands/dxf_export.rs",
    "native/command_core/tests/other_commands_dxf_export.rs",
    "native/command_core/src/other_commands/center_mark.rs",
    "native/command_core/tests/other_commands_center_mark.rs",
    "native/command_core/src/other_commands/audit_3dm_file.rs",
    "native/command_core/tests/other_commands_audit_3dm_file.rs",
    "native/command_core/src/other_commands/dim.rs",
    "native/command_core/tests/other_commands_dim.rs",
    "native/command_core/src/other_commands/dim_aligned.rs",
    "native/command_core/tests/other_commands_dim_aligned.rs",
    "native/command_core/src/other_commands/dim_angle.rs",
    "native/command_core/tests/other_commands_dim_angle.rs",
    "native/command_core/src/other_commands/dim_radius.rs",
    "native/command_core/tests/other_commands_dim_radius.rs",
    "native/command_core/src/other_commands/dim_rotated.rs",
    "native/command_core/tests/other_commands_dim_rotated.rs",
    "native/command_core/src/other_commands/dim_diameter.rs",
    "native/command_core/tests/other_commands_dim_diameter.rs",
    "native/command_core/src/other_commands/dim_ordinate.rs",
    "native/command_core/tests/other_commands_dim_ordinate.rs",
    "native/command_core/src/other_commands/dim_curve_length.rs",
    "native/command_core/tests/other_commands_dim_curve_length.rs",
    "native/command_core/src/other_commands/dim_area.rs",
    "native/command_core/tests/other_commands_dim_area.rs",
    "native/command_core/src/other_commands/export_with_origin.rs",
    "native/command_core/tests/other_commands_export_with_origin.rs",
    "native/command_core/src/other_commands/block.rs",
    "native/command_core/tests/other_commands_block.rs",
    "native/command_core/src/other_commands/insert.rs",
    "native/command_core/tests/other_commands_insert.rs",
    "native/command_core/src/extrude.rs",
    "native/command_core/src/polygon.rs",
    "native/command_core/tests/polygon.rs",
    "native/command_core/src/arc.rs",
    "native/command_core/tests/arc.rs",
    "native/command_core/src/evaluate_uv_pt.rs",
    "native/command_core/tests/evaluate_uv_pt.rs",
    "native/command_core/src/mesh_box.rs",
    "native/command_core/src/mesh_sphere.rs",
    "native/command_core/tests/mesh_box.rs",
    "native/command_core/tests/mesh_sphere.rs",
    "native/command_core/src/other_commands/selected_modes.rs",
    "native/command_core/tests/other_commands_selected_modes.rs",
    "native/command_core/src/other_commands/show_edges_off.rs",
    "native/command_core/tests/other_commands_show_edges_off.rs",
    "native/command_core/src/other_commands/sel_block_instance.rs",
    "native/command_core/tests/other_commands_sel_block_instance.rs",
    "native/command_core/src/other_commands/history_commands.rs",
    "native/command_core/tests/other_commands_history_commands.rs",
    "native/command_core/src/other_commands/document_usertext.rs",
    "native/command_core/tests/other_commands_document_usertext.rs",
    "native/command_core/src/other_commands/dxf_import.rs",
    "native/command_core/tests/other_commands_dxf_import.rs",
    "native/command_core/src/other_commands/object_names.rs",
    "native/command_core/tests/other_commands_object_names.rs",
    "native/command_core/src/other_commands/attribute_usertext.rs",
    "native/command_core/tests/other_commands_attribute_usertext.rs",
    "native/command_core/src/extract_curve_controls_v1.rs",
    "native/command_core/tests/extract_curve_controls_v1.rs",
    "native/command_core/src/other_commands/units_session.rs",
    "native/command_core/tests/other_commands_units_session.rs",
    "native/command_core/src/other_commands/layer_states_session.rs",
    "native/command_core/tests/other_commands_layer_states_session.rs",
    "native/command_core/src/other_commands/sphere.rs",
    "native/command_core/tests/other_commands_sphere.rs",
    "native/command_core/src/curve_through_points_v1.rs",
    "native/command_core/tests/curve_through_points_v1.rs",
    "native/command_core/src/other_commands/purge_session.rs",
    "native/command_core/tests/other_commands_purge_session.rs",
    "native/command_core/src/handle_curve_session_v1.rs",
    "native/command_core/tests/handle_curve_session_v1.rs",
    "native/command_core/src/other_commands/groups.rs",
    "native/command_core/tests/other_commands_groups.rs",
    "native/command_core/src/other_commands/cage_session.rs",
    "native/command_core/tests/other_commands_cage_session.rs",
    "native/command_core/src/other_commands/obj_export.rs",
    "native/command_core/tests/other_commands_obj_export.rs",
    "native/command_core/src/other_commands/join_surfaces.rs",
    "native/command_core/tests/other_commands_join_surfaces.rs",
    "native/command_core/src/other_commands/cap.rs",
    "native/command_core/tests/other_commands_cap.rs",
    "native/command_core/src/other_commands/clipboard_commands.rs",
    "native/command_core/tests/other_commands_clipboard_commands.rs",
    "native/command_core/src/other_commands/text_annotation.rs",
    "native/command_core/tests/other_commands_text_annotation.rs",
    "native/command_core/src/other_commands/orient.rs",
    "native/command_core/tests/other_commands_orient.rs",
    "native/command_core/src/other_commands/sel_mirrored_blocks.rs",
    "native/command_core/tests/other_commands_sel_mirrored_blocks.rs",
    "native/command_core/src/other_commands/sel_block_instance_named.rs",
    "native/command_core/tests/other_commands_sel_block_instance_named.rs",
    "native/command_core/src/other_commands/block_reset_scale.rs",
    "native/command_core/tests/other_commands_block_reset_scale.rs",
    "native/command_core/src/other_commands/create_unique_block.rs",
    "native/command_core/tests/other_commands_create_unique_block.rs",
    "native/command_core/src/other_commands/replace_block.rs",
    "native/command_core/tests/other_commands_replace_block.rs",
    "native/command_core/src/other_commands/add_objects_to_block.rs",
    "native/command_core/tests/other_commands_add_objects_to_block.rs",
    "native/command_core/src/other_commands/explode_block.rs",
    "native/command_core/tests/other_commands_explode_block.rs",
    "native/command_core/src/other_commands/block_edit.rs",
    "native/command_core/tests/other_commands_block_edit.rs",
    "native/command_core/src/other_commands/block_manager.rs",
    "native/command_core/tests/other_commands_block_manager.rs",
    "native/command_core/src/rectangle.rs",
    "native/command_core/src/extract_control_polygon_v1.rs",
    "native/command_core/tests/extract_control_polygon_v1.rs",
    "native/command_core/src/curve_endpoint_markers_v1.rs",
    "native/command_core/tests/curve_endpoint_markers_v1.rs",
    "native/command_core/src/match_curve_direction_v1.rs",
    "native/command_core/tests/match_curve_direction_v1.rs",
    "native/command_core/src/catenary_command_v1.rs",
    "native/command_core/tests/catenary_command_v1.rs",
    "native/command_core/src/create_interpolated_curve_v1.rs",
    "native/command_core/tests/create_interpolated_curve_v1.rs",
    "native/command_core/src/create_control_curve_v1.rs",
    "native/command_core/tests/create_control_curve_v1.rs",
    "native/command_core/src/curvature.rs",
    "native/command_core/tests/curvature.rs",
    "native/command_core/src/crv_deviation.rs",
    "native/command_core/tests/crv_deviation.rs",
    "native/command_core/src/close_curves_command_v1.rs",
    "native/command_core/tests/close_curves_command_v1.rs",
    "native/command_core/src/insert_knot_command_v1.rs",
    "native/command_core/tests/insert_knot_command_v1.rs",
    "native/command_core/src/join_curves_command_v1.rs",
    "native/command_core/src/make_nonperiodic.rs",
    "native/command_core/tests/join_curves_command_v1.rs",
    "native/command_core/src/coil_command_v1.rs",
    "native/command_core/tests/coil_command_v1.rs",
];

const SMART_PATCH_SOURCES: &[&str] = &[
    "native/smart_patch/.gitignore",
    "native/smart_patch/Cargo.lock",
    "native/smart_patch/Cargo.toml",
    "native/smart_patch/MUTATIONS.md",
    "native/smart_patch/README.md",
    "native/smart_patch/crates/patch_cli/Cargo.toml",
    "native/smart_patch/crates/patch_cli/src/main.rs",
    "native/smart_patch/crates/patch_cli/tests/cli.rs",
    "native/smart_patch/crates/patch_ffi/Cargo.toml",
    "native/smart_patch/crates/patch_ffi/src/lib.rs",
    "native/smart_patch/crates/patch_ffi/tests/abi.rs",
    "native/smart_patch/crates/patch_ui/Cargo.toml",
    "native/smart_patch/crates/patch_ui/src/controller.rs",
    "native/smart_patch/crates/patch_ui/src/lib.rs",
    "native/smart_patch/crates/patch_ui/src/main.rs",
    "native/smart_patch/crates/patch_ui/src/persist.rs",
    "native/smart_patch/crates/patch_ui/src/preview.rs",
    "native/smart_patch/src/analyze.rs",
    "native/smart_patch/src/boundary.rs",
    "native/smart_patch/src/demo.rs",
    "native/smart_patch/src/energy.rs",
    "native/smart_patch/src/fuzz.rs",
    "native/smart_patch/src/lib.rs",
    "native/smart_patch/src/math.rs",
    "native/smart_patch/src/nurbs.rs",
    "native/smart_patch/src/project.rs",
    "native/smart_patch/src/refine.rs",
    "native/smart_patch/src/render.rs",
    "native/smart_patch/src/solver.rs",
    "native/smart_patch/src/spec.rs",
    "native/smart_patch/tests/fuzz.rs",
    "native/smart_patch/tests/geometry.rs",
    "native/smart_patch/tests/proptest.rs",
    "native/smart_patch/tests/smoke.rs",
];

const COMPLETENESS_SOURCES: &[&str] = &[
    "docs/UI_DESIGNER_BUNDLE.md",
    "narwhal3d/native_cmdbar.py",
    "narwhal3d/native_completion_layout.py",
    "narwhal3d/native_keymap_policy.py",
    "narwhal3d/native_selection_gesture.py",
    "narwhal3d/native_abi.py",
    "narwhal3d/native_curve_pass.py",
    "narwhal3d/native_navigation.py",
    "narwhal3d/native_toolbars.py",
    "narwhal3d/native_viewport_chrome.py",
    "narwhal3d/native_orbit_pivot.py",
    "narwhal3d/native_snap_marker.py",
    "narwhal3d/native_picture_ghost.py",
    "narwhal3d/native_preview_pass.py",
    "narwhal3d/native_grip_visibility.py",
    "narwhal3d/native_hover_highlight.py",
    "narwhal3d/native_sweep_markers.py",
    "narwhal3d/native_popup_paint.py",
    "narwhal3d/native_layers_panel.py",
    "narwhal3d/native_ui_content.py",
    "native/ui_core/src/cmdbar.rs",
    "native/ui_core/src/cmdbar_ffi.rs",
    "native/ui_core/src/cmdbar_tests.rs",
    "native/ui_core/src/cmdbar_select.rs",
    "native/ui_core/src/cmdbar_select_ffi.rs",
    "native/ui_core/src/cmdbar_select_tests.rs",
    "native/ui_core/src/cmdbar_paint.rs",
    "native/ui_core/src/cmdbar_paint_ffi.rs",
    "native/ui_core/src/cmdbar_paint_select.rs",
    "native/ui_core/src/cmdbar_paint_tests.rs",
    "native/ui_core/tests/cmdbar_completion_layout.rs",
    "native/ui_core/src/completion.rs",
    "native/ui_core/src/completion_ffi.rs",
    "native/ui_core/src/completion_tests.rs",
    "native/ui_core/src/completion_overlay_tests.rs",
    "native/ui_core/tests/data/completion_overlay_parity.json",
    "native/ui_core/tests/editor_popup_abi.rs",
    "native/ui_core/src/keymap_policy.rs",
    "native/ui_core/src/keymap_policy_ffi.rs",
    "native/ui_core/src/keymap_policy_tests.rs",
    "native/ui_core/tests/data/keymap_policy_trace.json",
    "native/ui_core/tests/data/keymap_policy_trace.provenance.json",
    "native/ui_core/src/ai_panel.rs",
    "native/ui_core/src/ai_panel_ffi.rs",
    "native/ui_core/src/ai_panel_tests.rs",
    "native/ui_core/tests/data/ai_panel_trace.json",
    "native/ui_core/tests/data/ai_panel_trace.provenance.json",
    "spike/test_ui_keymap_policy.py",
    "native/ui_core/src/selection_gesture.rs",
    "native/ui_core/src/selection_gesture_ffi.rs",
    "native/ui_core/src/selection_gesture_tests.rs",
    "native/ui_core/tests/data/selection_gesture_trace.json",
    "native/ui_core/tests/data/selection_gesture_trace.provenance.json",
    "spike/test_ui_selection_gesture.py",
    "native/ui_core/src/curve_pass.rs",
    "native/ui_core/src/curve_pass_ffi.rs",
    "native/ui_core/src/curve_pass_tests.rs",
    "native/ui_core/src/grid_render.rs",
    "native/ui_core/src/grid_render_ffi.rs",
    "native/ui_core/src/grid_render_tests.rs",
    "native/ui_core/src/sidebar_layout.rs",
    "native/ui_core/src/sidebar_layout_ffi.rs",
    "native/ui_core/src/sidebar_layout_tests.rs",
    "native/ui_core/src/ui_subobject_preview_snapshot.rs",
    "native/ui_core/tests/ui_subobject_preview_snapshot.rs",
    "native/ui_core/tests/data/brep_preview_wireframe_golden.json",
    "native/ui_core/src/ui_snap_marker.rs",
    "native/ui_core/tests/ui_snap_marker.rs",
    "native/ui_core/src/ui_picture_ghost.rs",
    "native/ui_core/tests/ui_picture_ghost.rs",
    "native/ui_core/src/ui_preview_pass_consumer.rs",
    "native/ui_core/tests/ui_preview_pass_consumer.rs",
    "native/ui_core/src/ui_grip_visibility_model.rs",
    "native/ui_core/tests/ui_grip_visibility_model.rs",
    "spike/test_ui_grip_visibility.py",
    "native/ui_core/src/ui_hover_highlight_snapshot.rs",
    "native/ui_core/tests/ui_hover_highlight_snapshot.rs",
    "native/ui_core/src/ui_sweep_marker_draw_hit.rs",
    "native/ui_core/src/ui_gumball_widget.rs",
    "native/ui_core/src/gumball_policy.rs",
    "native/ui_core/src/gumball_policy_ffi.rs",
    "native/ui_core/src/gumball_policy_tests.rs",
    "native/ui_core/tests/data/gumball_policy_trace.json",
    "native/ui_core/tests/data/gumball_policy_trace.provenance.json",
    "spike/test_gumball_policy.py",
    "native/ui_core/src/ui_right_dock.rs",
    "native/ui_core/tests/ui_sweep_marker_draw_hit.rs",
    "native/ui_core/tests/ui_gumball_widget.rs",
    "native/ui_core/tests/ui_right_dock.rs",
    "native/ui_core/src/ui_print_dialog.rs",
    "native/ui_core/tests/ui_print_dialog.rs",
    "native/ui_core/tests/data/print_dialog_golden.json",
    "native/ui_core/src/ui_ai_settings_popup.rs",
    "native/ui_core/tests/ui_ai_settings_popup.rs",
    "native/ui_core/tests/data/ai_settings_popup_golden.json",
    "native/ui_core/tests/data/gumball_drag_golden.json",
    "native/ui_core/tests/data/gumball_drag_golden.provenance.json",
    "native/ui_core/tests/data/gumball_widget_golden.json",
    "native/ui_core/tests/data/right_dock_golden.json",
    "spike/test_ui_sweep_markers.py",
    "native/ui_core/src/ui_popup_paint_workspace_snapshot.rs",
    "native/ui_core/tests/ui_popup_paint_workspace_snapshot.rs",
    "native/ui_core/tests/data/curve_pass_golden.json",
    "native/ui_core/tests/data/curve_pass_golden.provenance.json",
    "native/ui_core/src/question_dialog.rs",
    "native/ui_core/src/rebuild_popup.rs",
    "native/ui_core/src/rebuild_popup_ffi.rs",
    "native/ui_core/src/rebuild_popup_tests.rs",
    "native/ui_core/tests/data/rebuild_popup_golden.json",
    "native/ui_core/tests/data/rebuild_popup_golden.provenance.json",
    "native/ui_core/src/report_panel.rs",
    "native/ui_core/src/report_panel_ffi.rs",
    "native/ui_core/src/report_panel_tests.rs",
    "native/ui_core/tests/data/report_panel_golden.json",
    "native/ui_core/tests/data/report_panel_golden.provenance.json",
    "native/ui_core/tests/data/pointer_plan_golden.json",
    "native/ui_core/tests/data/pointer_plan_golden.provenance.json",
    "native/ui_core/tests/data/text_fit_golden.json",
    "native/ui_core/tests/data/text_fit_golden.provenance.json",
    "spike/test_ui_curve_pass.py",
    "native/ui_core/src/library_panel.rs",
    "native/ui_core/src/library_panel_ffi.rs",
    "native/ui_core/src/library_panel_tests.rs",
    "native/ui_core/src/statusbar.rs",
    "native/ui_core/src/statusbar_ffi.rs",
    "native/ui_core/src/statusbar_tests.rs",
    "native/ui_core/tests/data/statusbar370_golden.json",
    "native/ui_core/tests/data/statusbar370_provenance.json",
    "spike/test_ui_statusbar.py",
    "native/ui_core/src/navigation.rs",
    "native/ui_core/src/navigation_ffi.rs",
    "native/ui_core/src/navigation_tests.rs",
    "native/ui_core/src/view_math.rs",
    "spike/test_ui_navigate_views.py",
    "spike/test_ui_navigate_views_gui.py",
    "native/ui_core/src/toolbar.rs",
    "native/ui_core/src/toolbar_ffi.rs",
    "native/ui_core/src/toolbar_tests.rs",
    "spike/test_ui_toolbars.py",
    "native/ui_core/src/viewport_chrome.rs",
    "native/ui_core/src/viewport_chrome_ffi.rs",
    "native/ui_core/src/viewport_chrome_tests.rs",
    "spike/test_ui_viewport_chrome.py",
    "native/ui_core/src/object_properties.rs",
    "native/ui_core/src/object_properties_ffi.rs",
    "native/ui_core/src/object_properties_tests.rs",
    "spike/test_object_properties_native.py",
    "native/ui_core/src/grid_settings.rs",
    "native/ui_core/src/grid_settings_ffi.rs",
    "native/ui_core/src/grid_settings_tests.rs",
    "spike/test_grid_settings_native.py",
    "native/ui_core/src/orbit_pivot.rs",
    "native/ui_core/src/orbit_pivot_ffi.rs",
    "native/ui_core/src/orbit_pivot_tests.rs",
    "spike/test_gumball_rotate_view.py",
    "native/ui_core/src/layers_panel.rs",
    "native/ui_core/src/layers_panel_ffi.rs",
    "native/ui_core/src/layers_panel_tests.rs",
    "native/ui_core/tests/data/layers_panel_golden.json",
    "native/ui_core/tests/data/layers_panel_golden.provenance.json",
    "narwhal3d/native_text_layout.py",
    "narwhal3d/native_painter.py",
    "native/ui_core/src/text_metrics.rs",
    "native/ui_core/src/text_metrics_ffi.rs",
    "native/ui_core/tests/text_metrics_layout.rs",
    "spike/test_ui_core_text_metrics.py",
    "spike/test_ui_cmdbar_layout.py",
    "native/ui_core/src/draw_list.rs",
    "narwhal3d/native_ui_theme.py",
    "native/ui_core/src/theme.rs",
    "native/ui_core/src/theme_ffi.rs",
    "native/ui_core/tests/theme_parity.rs",
    "native/ui_core/tests/data/theme_parity_golden.json",
    "native/ui_core/tests/data/theme_parity_provenance.json",
    "spike/test_ui_theme_abi.py",
    "native/automation_test_driver/README.md",
    "native/automation_test_driver/tests/cli.rs",
    "native/automation_test_driver/tests/registration.rs",
    "native/automation_test_driver/tests/runner_timing.rs",
    "native/ui_core/src/content.rs",
    "native/ui_core/src/content_data/content.json",
    "native/ui_core/tests/content13.rs",
    "native/ui_core/tests/content13_host.rs",
    "native/ui_core/tests/content13_mutations.rs",
    "native/ui_core/tests/data/content13_golden.json",
    "native/ui_core/tests/data/content13_provenance.json",
    "scripts/build_ui_bundle.py",
    "scripts/ui_bundle/index.html",
    "scripts/ui_bundle/test_preview.cjs",
    "scripts/ui_bundle_export.py",
    "scripts/ui_bundle_shots.py",
    "scripts/validate_windows_icon.py",
    "spike/test_ai_cad.py",
    "spike/test_ai_http_cancel_native.py",
    "spike/test_ai_responses.py",
    "spike/test_ai_responses_settings.py",
    "spike/test_ai_ui_workflow.py",
    "spike/test_ai_ui_workflow_gui.py",
    "spike/test_ai_verify_geometry.py",
    "spike/test_ai_workflow.py",
    "spike/test_ai_workflow_transport.py",
    "spike/test_ai_workspace.py",
    "spike/test_automation_bridge.py",
    "spike/test_automation_context.py",
    "spike/test_automation_host.py",
    "native/automation_core/src/mcp_private_lifecycle.rs",
    "native/automation_core/tests/mcp_private_lifecycle.rs",
    "spike/test_automation_lifecycle.py",
    "spike/test_automation_live.py",
    "spike/test_automation_mcp.py",
    "spike/test_automation_modern.py",
    "spike/test_mcp_visual_consent.py",
    "spike/test_ai_organic_control_net.py",
    "spike/test_automation_native.py",
    "spike/test_automation_startup.py",
    "spike/test_group_discovery.py",
    "spike/test_automation_windows_transport.py",
    "native/automation_core/src/windows_mcp_supervisor.rs",
    "native/automation_core/tests/windows_mcp_supervisor.rs",
    "spike/test_boolean_multiple.py",
    "spike/test_brep_picker_source_cache.py",
    "spike/test_curve_display_copy_explode.py",
    "spike/test_import_narwhal.py",
    "spike/test_pick_candidates.py",
    "spike/test_properties_source_cache.py",
    "spike/test_report141_snap.py",
    "spike/test_selection_menu.py",
    "spike/test_selection_menu_gui.py",
    "spike/test_surfacing_freeform.py",
    "spike/test_surfacing_freeform_mutations.py",
    "spike/test_surfacing_integration.py",
    "spike/test_surfacing_interior.py",
    "spike/surfacing_fixture.json",
    "spike/surfacing_fixture.py",
    "spike/test_surfacing_parallel.py",
    "spike/test_surfacing_preparation.py",
    "spike/test_surfacing_step_roundtrip.py",
    "spike/test_sweep1_command_gui.py",
    "spike/test_sweep1_command_integration.py",
    "spike/test_sweep1_interaction_checks.py",
    "spike/test_sweep1_interaction_gui.py",
    "spike/test_sweep1_mouse_inputs.py",
    "spike/test_ui_bundle.py",
    "spike/test_ui_v44_icons.py",
    "spike/test_ui_v44_panels.py",
    "spike/test_undo.py",
    "spike/test_welcome_v44.py",
    "spike/test_windows_build.py",
    "spike/test_windows_release.py",
    "native/document_mirror/include/narwhal_group_archive.h",
    "native/document_mirror/src/group_archive.rs",
    "native/document_mirror/src/group_restore.rs",
    "native/document_mirror/tests/group_archive.rs",
    "native/document_mirror/group_archive.cpp",
];

const PROJECT_SOURCE_GROUPS: &[(&str, &[&str])] = &[
    (
        "shell-runner native fixture and retained host assertions are public",
        &[
            "native/automation_test_driver/src/bin/runner-fixture.rs",
            "spike/test_release_harness.py",
            "native/automation_test_driver/Cargo.toml",
        ],
    ),
    (
        "source-tools mutation build qualification is public",
        &[
            "native/source_tools/Cargo.toml",
            "native/source_tools/tests/mutation_build.rs",
            "native/source_tools/tests/mutations.rs",
            "native/source_tools/tests/pure_mutations.rs",
        ],
    ),
    (
        "native host-core actual GUI qualification source (not a linked runtime input)",
        &[
            "native/host_core/host/actual_host.rs",
            "native/host_core/host/actual_hooks.rs",
        ],
    ),
    (
        "native host-core pilot patcher, ABI, shim and witness source closure",
        HOST_CORE_SOURCES,
    ),
    (
        "native contributor SDK facade, example and offline conformance closure",
        HOST_SDK_SOURCES,
    ),
    (
        "native command-core session engine, C ABI and witness source closure",
        COMMAND_CORE_SOURCES,
    ),
    (
        "the public allowlist includes regressions for interaction, exact local moves, and scaling",
        &[
            "spike/test_bug102_live.py",
            "spike/test_bug103_curved_move.py",
            "spike/test_bug104_subobject_move.py",
            "spike/test_bug105.py",
            "spike/test_bug106.py",
            "spike/test_cmdbar_hits.py",
            "spike/test_extrude_distance.py",
            "spike/test_extrude_options.py",
            "spike/test_divide_split_equal_chord.py",
            "spike/test_extrude_plan_options.py",
            "spike/test_extend_dynamic_host.py",
            "spike/test_changedegree_lower.py",
            "spike/test_extrude_tapered_smooth.py",
            "spike/test_gumball_alt_copy_perf.py",
            "spike/test_toolbar_ui_actions.py",
            "spike/test_gumball_region_extrude.py",
            "spike/test_local_move_scale.py",
            "spike/test_picture.py",
            "spike/test_picture_around_curve.py",
            "spike/test_picture_display.py",
        ],
    ),
    (
        "the public allowlist includes exact native welcome sources but no build tree",
        &[
            "native/welcome/.gitignore",
            "native/welcome/Cargo.lock",
            "native/welcome/Cargo.toml",
            "native/welcome/src/main.rs",
            "native/welcome/src/child_process.rs",
            "native/welcome/src/desktop.rs",
            "native/welcome/src/launch_env.rs",
            "native/welcome/src/native_paths.rs",
            "native/welcome/src/native_stacking.rs",
            "native/welcome/src/recent_previews.rs",
            "native/startup/.gitignore",
            "native/startup/Cargo.lock",
            "native/startup/Cargo.toml",
            "native/startup/src/lib.rs",
            "native/startup/src/admission.rs",
            "native/startup/src/recent_files.rs",
            "native/startup/src/request.rs",
            "native/startup/src/fixtures.rs",
            "native/startup/src/pe.rs",
            "native/startup/src/windows_packaging.rs",
            "native/startup/src/windows_qualification.rs",
            "spike/test_welcome.py",
        ],
    ),
    (
        "the public allowlist includes bounded BRep helper source but no linked binary",
        &[
            "native/brep_writer/README.md",
            "native/brep_writer/main.cpp",
            "scripts/build_brep_writer_source.sh",
            "scripts/verify_brep_writer.py",
        ],
    ),
    (
        "the public allowlist includes native document source and exact round-trip tests",
        &[
            "narwhal3d/document_worker.py",
            "narwhal3d/narwhal_document.py",
            "narwhal3d/native_document.py",
            "narwhal3d/mirror_job.py",
            "native/document_core/Cargo.toml",
            "native/document_core/README.md",
            "native/document_core/src/blocks.rs",
            "native/document_core/src/container.rs",
            "native/document_core/src/main.rs",
            "native/document_core/src/sha256.rs",
            "native/document_core/src/png.rs",
            "native/document_core/src/preview.rs",
            "native/document_core/src/shadow.rs",
            "native/document_core/src/units.rs",
            "native/document_core/src/zlib.rs",
            "native/document_core/tests/blocks.rs",
            "native/document_core/tests/document_core.rs",
            "native/document_core/tests/file_preview.rs",
            "native/document_core/tests/custom_units.rs",
            "native/document_core/tests/thumbnailer_install.rs",
            "native/document_core/tests/support/mod.rs",
            "native/document_core/tests/support/opennurbs_preview_probe.cpp",
            "narwhal3d/file_preview.py",
            "launch/narwhal3d.thumbnailer.in",
            "native/source_tools/src/document_core_artifacts.rs",
            "native/source_tools/tests/document_core_artifacts.rs",
            "native/pure_core/src/preview_compute_coil.rs",
            "native/application_core/src/load_admission.rs",
            "native/application_core/include/narwhal_load_admission.h",
            "native/application_core/tests/load_admission.rs",
            "spike/test_narwhal_document.py",
        ],
    ),
    (
        "the public allowlist includes pure-core source and never-slower route gates",
        &[
            "native/pure_core/src/preview_compute_affine_coordination.rs",
            "native/pure_core/Cargo.toml",
            "native/pure_core/README.md",
            "native/pure_core/src/arclength.rs",
            "native/pure_core/src/array_linear.rs",
            "native/pure_core/src/array_polar_spec.rs",
            "native/pure_core/src/audit_3dm.rs",
            "native/pure_core/tests/audit_3dm_cases.rs",
            "native/pure_core/src/bevel_options.rs",
            "native/pure_core/src/bounding_box.rs",
            "native/pure_core/src/bspline.rs",
            "native/pure_core/src/cage.rs",
            "native/pure_core/src/catenary.rs",
            "native/pure_core/src/center_mark.rs",
            "native/pure_core/tests/center_mark_exact.rs",
            "native/pure_core/src/circle_modes.rs",
            "native/pure_core/src/coil.rs",
            "native/pure_core/src/command_search.rs",
            "native/pure_core/src/cplane.rs",
            "native/pure_core/src/cplane_ops.rs",
            "narwhal3d/native_cplane_ops.py",
            "narwhal3d/native_dxf_export_plan.py",
            "native/pure_core/src/curve_fillet.rs",
            "native/pure_core/src/curve_input.rs",
            "native/pure_core/src/curvex.rs",
            "native/pure_core/src/curvex_cut_policy.rs",
            "native/pure_core/src/curvex_polyline_cases.rs",
            "native/pure_core/src/dim_angle.rs",
            "native/pure_core/tests/dim_angle_golden.rs",
            "native/pure_core/src/dim_radius.rs",
            "native/pure_core/tests/dim_radius_golden.rs",
            "native/pure_core/src/dim_rotated.rs",
            "native/pure_core/tests/dim_rotated.rs",
            "native/pure_core/src/display.rs",
            "native/pure_core/src/preview_compute_display_piece_needs.rs",
            "native/pure_core/src/display_modes.rs",
            "native/pure_core/src/distribute.rs",
            "native/pure_core/src/divide.rs",
            "native/pure_core/src/crv_deviation.rs",
            "native/pure_core/src/dim_aligned.rs",
            "native/pure_core/src/dim_curve_length.rs",
            "native/pure_core/src/divide_chord.rs",
            "native/pure_core/src/dxf.rs",
            "native/pure_core/src/dxf_export_plan.rs",
            "native/pure_core/tests/dxf_export_plan.h",
            "native/pure_core/tests/dxf_export_plan.rs",
            "native/pure_core/src/dxf_import.rs",
            "native/pure_core/tests/dxf_import_cases.rs",
            "native/pure_core/src/earclip.rs",
            "native/pure_core/src/ellipse_around_curve.rs",
            "native/pure_core/src/extend.rs",
            "native/pure_core/src/export_with_origin.rs",
            "native/pure_core/tests/export_with_origin_exact.rs",
            "native/pure_core/src/extend_command.rs",
            "native/pure_core/src/extrude_plan.rs",
            "native/pure_core/src/fillet_dynamic_preview.rs",
            "native/pure_core/tests/fillet_dynamic_preview.rs",
            "native/pure_core/src/fit.rs",
            "native/pure_core/src/gridsnap.rs",
            "native/pure_core/src/ground_shadow.rs",
            "native/pure_core/src/blend_crv.rs",
            "native/pure_core/src/gumball_frame.rs",
            "native/pure_core/src/handlecurve.rs",
            "native/pure_core/src/hatch.rs",
            "native/pure_core/tests/hatch_exact.rs",
            "native/pure_core/src/interpolate.rs",
            "native/pure_core/src/joinchain.rs",
            "native/pure_core/src/lib.rs",
            "native/pure_core/src/line_modes.rs",
            "native/pure_core/src/line_samples.rs",
            "native/pure_core/src/linetype_table.rs",
            "native/pure_core/src/loft.rs",
            "native/pure_core/src/macro_parse.rs",
            "native/pure_core/src/macro_plan.rs",
            "native/pure_core/src/make_nonperiodic.rs",
            "native/pure_core/src/nearest.rs",
            "native/pure_core/src/nearest_polyline_cases.rs",
            "native/pure_core/src/nearest_primitive.rs",
            "native/pure_core/src/nearest_record.rs",
            "native/pure_core/src/numparse.rs",
            "native/pure_core/src/nurbs_record.rs",
            "native/pure_core/src/nurbs_trim.rs",
            "native/pure_core/src/obj.rs",
            "native/pure_core/src/obj_import.rs",
            "native/pure_core/tests/obj_import.rs",
            "native/pure_core/src/obj_export.rs",
            "native/pure_core/tests/obj_export.rs",
            "native/pure_core/src/offset.rs",
            "native/pure_core/src/offset_boundary.rs",
            "native/pure_core/src/offset_loose.rs",
            "native/pure_core/tests/offset_loose.rs",
            "native/pure_core/src/offset_corners.rs",
            "native/pure_core/src/patch.rs",
            "native/pure_core/src/fit_patch.rs",
            "native/pure_core/tests/offset_smooth_corner.rs",
            "native/pure_core/src/preview_compute_curve.rs",
            "native/pure_core/src/preview_compute_interpcrv.rs",
            "native/pure_core/tests/preview_compute_interpcrv.rs",
            "native/pure_core/src/preview_compute_tube.rs",
            "native/pure_core/src/dim_linear.rs",
            "native/pure_core/tests/dim_linear.rs",
            "native/pure_core/src/stl.rs",
            "native/pure_core/src/stl_import.rs",
            "native/pure_core/tests/stl_import.rs",
            "native/pure_core/src/stl_export.rs",
            "native/pure_core/tests/stl_export.rs",
            "native/pure_core/src/subcrv.rs",
            "native/pure_core/src/surface.rs",
            "native/pure_core/src/surface_display.rs",
            "native/pure_core/src/dxf_approx.rs",
            "native/pure_core/src/dxf_export.rs",
            "native/pure_core/tests/dxf_export.rs",
            "native/pure_core/src/handlecurve_spec.rs",
            "native/pure_core/src/picture_frame.rs",
            "native/pure_core/src/picture_metadata.rs",
            "native/pure_core/src/pipe_options.rs",
            "native/pure_core/src/planar_area.rs",
            "native/pure_core/src/dim_area.rs",
            "native/pure_core/tests/dim_area_exact.rs",
            "native/pure_core/src/preview_compute_polyhedron_winding.rs",
            "native/pure_core/src/check_report.rs",
            "native/pure_core/tests/check_report.rs",
            "native/pure_core/src/preview_compute_plane_loop_projection.rs",
            "native/pure_core/src/plane_fit.rs",
            "native/pure_core/src/surface_mass.rs",
            "native/pure_core/src/area_moments.rs",
            "native/pure_core/tests/area_moments.rs",
    "native/pure_core/src/volume_moments.rs",
    "native/pure_core/tests/volume_moments.rs",
            "native/pure_core/src/hydrostatics.rs",
            "native/pure_core/tests/hydrostatics_golden.rs",
            "native/pure_core/src/pointdisplay.rs",
            "native/pure_core/src/polyline_helpers.rs",
            "native/pure_core/src/preview_compute_polycurve_stitch.rs",
            "native/pure_core/tests/preview_compute_polycurve_stitch.rs",
            "native/pure_core/src/preview_compute_exact_admission.rs",
            "native/pure_core/src/preview_compute_array.rs",
            "native/pure_core/src/preview_compute_extrudesrf.rs",
            "native/pure_core/src/preview_compute_truncatedcone.rs",
            "native/pure_core/tests/preview_compute_truncatedcone.rs",
            "native/pure_core/src/preview_compute_pyramid.rs",
            "native/pure_core/src/preview_compute_torus.rs",
            "native/pure_core/src/preview_compute_arraypolar.rs",
            "native/pure_core/src/preview_compute_rotate3d.rs",
            "native/pure_core/tests/preview_compute_rotate3d.rs",
            "native/pure_core/src/preview_compute_catenary.rs",
            "native/pure_core/tests/preview_compute_catenary.rs",
            "native/pure_core/src/preview_compute_extrudecrv.rs",
            "native/pure_core/src/preview_compute_extrusion_canonical.rs",
            "native/pure_core/src/preview_compute_rigid_display.rs",
            "native/pure_core/src/preview_compute_mesh_record.rs",
            "native/pure_core/src/preview_compute_mesh_tree.rs",
            "native/pure_core/src/preview_compute_trim_loop_display.rs",
            "native/pure_core/src/preview_compute_sphere.rs",
            "native/pure_core/src/preview_compute_angle.rs",
            "native/pure_core/src/preview_compute_picture.rs",
            "native/pure_core/src/primitive_modes.rs",
            "native/pure_core/src/conic_modes.rs",
            "native/pure_core/src/project_ops.rs",
            "native/pure_core/src/gumball_extrude.rs",
            "native/pure_core/src/purge_groups.rs",
            "native/pure_core/src/curve_degree_approx.rs",
            "native/pure_core/src/curve_direction.rs",
            "native/pure_core/src/dim_ordinate.rs",
            "native/pure_core/tests/dim_ordinate_golden.rs",
            "native/pure_core/src/direction_arrows.rs",
            "native/pure_core/src/curve_extend.rs",
            "native/pure_core/src/offset_shell.rs",
            "native/pure_core/src/options_coerce.rs",
            "native/pure_core/src/preview_compute_revolve.rs",
            "native/pure_core/src/revolve_options.rs",
            "native/pure_core/src/show_edges.rs",
            "native/pure_core/tests/show_edges.rs",
            "native/pure_core/src/non_manifold.rs",
            "native/pure_core/src/solid_constraints.rs",
            "native/pure_core/src/edgepick.rs",
            "native/pure_core/src/split_isocurve.rs",
            "native/pure_core/src/evaluate_uv_pt.rs",
            "native/pure_core/tests/evaluate_uv_pt.rs",
            "native/pure_core/src/mesh_box.rs",
            "native/pure_core/src/mesh_sphere.rs",
            "native/pure_core/tests/mesh_box.rs",
            "native/pure_core/tests/mesh_sphere.rs",
            "native/pure_core/src/units_layer_states.rs",
            "native/pure_core/src/surface_intersect_policy.rs",
            "native/pure_core/src/surface_offset.rs",
            "native/pure_core/src/pdf_import.rs",
            "native/pure_core/src/svg_import.rs",
            "native/pure_core/src/svgpath.rs",
            "native/pure_core/src/sweep_frames.rs",
            "native/pure_core/src/sweep_options.rs",
            "native/pure_core/src/sweep_plan.rs",
            "native/pure_core/src/tangent_circle.rs",
            "native/pure_core/src/tapered_smooth_corners.rs",
            "native/pure_core/src/text_annotation.rs",
            "native/pure_core/tests/text_annotation_exact.rs",
            "native/pure_core/tests/sweep_frames.rs",
            "native/pure_core/tests/offset_cap.rs",
            "native/pure_core/tests/dim_aligned_golden.rs",
            "native/pure_core/src/transform_normal.rs",
            "native/pure_core/src/tween.rs",
            "native/pure_core/src/user_text_policy.rs",
            "native/pure_core/src/incremental_save.rs",
            "native/pure_core/src/vector_export.rs",
            "native/pure_core/src/vector_export_job.rs",
            "native/pure_core/tests/vector_export_job.h",
            "native/pure_core/tests/vector_export_job.rs",
            "native/pure_core/src/zoom_dynamic.rs",
            "native/pure_core/src/print2d.rs",
            "native/pure_core/src/preview_compute_srfpt.rs",
            "native/pure_core/tests/preview_compute_srfpt.rs",
            "native/pure_core/src/preview_compute_cone.rs",
            "native/pure_core/tests/preview_compute_cone.rs",
            "native/pure_core/src/curvature.rs",
            "native/pure_core/tests/curvature.rs",
            "native/pure_core/src/leader.rs",
            "native/pure_core/src/library_asset.rs",
            "native/pure_core/tests/leader_exact.rs",
            "native/pure_core/src/dim_diameter.rs",
            "native/pure_core/tests/dim_diameter.rs",
            "scripts/check_pure_core.py",
            "scripts/capture_nearest_fixtures.py",
            "spike/test_cage_controllers.py",
            "spike/test_catenary.py",
            "spike/test_circle_modes.py",
            "spike/test_plane_through_pt.py",
            "spike/test_arc_native.py",
            "spike/test_coil_around_curve.py",
            "spike/test_coil_preview.py",
            "spike/test_conic.py",
            "spike/test_conic_modes.py",
            "spike/test_cplane_options.py",
            "spike/test_plan_gui.py",
            "spike/test_curve_options.py",
            "spike/test_curve_through_polyline.py",
            "spike/test_curve_through_pt.py",
            "spike/test_curve_through_srf_control_pt.py",
            "spike/test_blend_crv_options.py",
            "spike/test_ellipse_around_curve.py",
            "spike/test_rectangle_plane_around_curve.py",
            "spike/test_ellipse_native.py",
            "spike/test_line_native.py",
            "spike/test_handlecurve.py",
            "spike/test_helix.py",
            "spike/test_hyperbola.py",
            "spike/test_native_arclength.py",
            "spike/test_native_coil_preview.py",
            "spike/test_native_search02_adapter.py",
            "spike/test_native_curve_samples.py",
            "spike/test_native_display_samples.py",
            "spike/test_pointdisplay.py",
            "spike/test_native_dxf.py",
            "spike/test_native_gridsnap.py",
            "spike/test_native_intersect.py",
            "spike/test_surface_intersect.py",
            "spike/test_native_joinchain.py",
            "spike/test_native_nearest.py",
            "spike/test_surface_nearest.py",
            "spike/test_surface_mass.py",
            "spike/test_native_obj.py",
            "spike/test_native_picture_frame.py",
            "spike/test_native_rebuild_fit.py",
            "spike/test_native_stl.py",
            "spike/test_native_tessellate.py",
            "spike/test_native_tween.py",
            "spike/test_native_unit_table.py",
            "spike/test_native_vector_export.py",
            "spike/test_native_print2d.py",
            "spike/test_svg_import_native.py",
            "spike/test_nurbs_data.py",
            "spike/test_parabola.py",
            "spike/test_parabola3pt.py",
            "spike/test_preview_curve_native.py",
            "spike/test_pure_core_line_modes.py",
            "spike/test_sequential_object_steps.py",
            "spike/test_spiral.py",
            "spike/test_tween_curves.py",
            "spike/test_bounding_box_command.py",
            "spike/test_ground_shadow.py",
            "spike/test_gumball_align_object.py",
            "spike/test_gumball_align_object_ui.py",
            "spike/test_primitive_modes.py",
            "spike/test_closec_endpoints_not_closed.py",
            "spike/test_primitive_mode_enter_cancels.py",
            "spike/test_fitpoints_typed_dropped.py",
            "spike/test_cylinder_vertical_semantics.py",
            "spike/test_revolve_tangent_default_fails.py",
            "spike/test_undo_identity_phantoms.py",
            "spike/test_polygon_automatic_ignored.py",
            "spike/test_deformable_silent_noop.py",
            "spike/test_ellipse_markfoci_ignored.py",
            "spike/test_pipe_options.py",
            "spike/test_loft_closed_point.py",
            "spike/test_project_cmd.py",
            "spike/test_gumball_extrude_face.py",
            "spike/test_sweep_frames_native.py",
            "spike/test_purge_groups.py",
            "spike/test_matchcrvdir.py",
            "spike/test_flip_dir.py",
            "spike/test_layer_commands_host.py",
            "spike/test_dir_display.py",
            "spike/test_dir_gui.py",
            "spike/test_offset_shell.py",
            "spike/test_revolve_options.py",
            "spike/test_array_linear_spacing.py",
            "spike/test_transform_normal_options.py",
            "spike/test_distribute.py",
            "spike/test_array_polar_partial_fill.py",
            "spike/test_subcrv_input.py",
            "spike/test_split_isocurve_pick_gui.py",
            "spike/test_split_isocurve_shrink.py",
            "spike/test_units_custom_and_layer_state_import.py",
            "spike/test_sweep_options.py",
            "spike/test_move_face_edge_constraints.py",
            "spike/test_cut_policy.py",
            "spike/test_fillet_chamfer_options.py",
            "spike/test_rebuild_surface.py",
            "spike/test_tangent_circle.py",
        ],
    ),
    (
        "the public allowlist includes cross-platform geometry and dialog native source only",
        &[
            "narwhal3d/native_geometry.py",
            "narwhal3d/native_platform.py",
            "native/geometry_core/Cargo.toml",
            "native/geometry_core/build.rs",
            "native/geometry_core/cpp/occt_adapter.cpp",
            "native/geometry_core/include/narwhal_geometry_core.h",
            "native/geometry_core/src/height_field.rs",
            "native/geometry_core/src/lib.rs",
            "native/platform_core/Cargo.toml",
            "native/platform_core/include/narwhal_platform_core.h",
            "native/platform_core/src/lib.rs",
            "native/platform_core/src/portal.rs",
            "native/platform_core/src/fonts.rs",
            "native/platform_core/src/dialog_start.rs",
            "native/platform_core/src/default_extension.rs",
            "native/platform_core/src/dialog_regressions.rs",
            "native/platform_core/examples/qualify_windows_dialogs.rs",
            "native/platform_host/Cargo.toml",
            "native/platform_host/src/lib.rs",
            "native/platform_host/src/instance.rs",
            "native/geometry_core/src/local_move_oracle.rs",
            "spike/test_native_geometry.py",
            "spike/test_native_recipe_replay.py",
            "spike/test_native_platform.py",
        ],
    ),
    (
        "the public allowlist includes the native exact master/recipe store and its tests",
        &[
            "native/application_core/src/master_store.rs",
            "native/application_core/src/master_store_tests.rs",
            "native/application_core/tests/master_store_protocol.rs",
            "native/application_core/src/master_read_leases.rs",
            "native/application_core/include/narwhal_master_read_leases.h",
            "native/application_core/tests/master_read_leases.rs",
            "native/application_core/include/narwhal_save_staging_plan.h",
            "native/application_core/src/save_staging_plan.rs",
            "native/application_core/tests/save_staging_plan.rs",
            "native/application_core/src/history_table_bundles.rs",
            "native/application_core/include/narwhal_history_table_bundles.h",
            "native/application_core/tests/history_table_bundles.rs",
            "native/application_core/src/binding_switch_prepare.rs",
            "native/application_core/include/narwhal_binding_switch_prepare.h",
            "native/application_core/tests/binding_switch_prepare.rs",
            "native/application_core/src/user_settings.rs",
            "native/application_core/tests/user_settings_protocol.rs",
            "native/application_core/src/clipboard_envelope.rs",
            "native/application_core/tests/clipboard_envelope_protocol.rs",
            "native/application_core/include/narwhal_file_option_models.h",
            "native/application_core/src/file_option_models.rs",
            "native/application_core/tests/file_option_models.rs",
            "native/application_core/src/import_diagnostics.rs",
            "native/application_core/include/narwhal_import_diagnostics.h",
            "native/application_core/tests/import_diagnostics.rs",
            "native/application_core/src/step_export_job.rs",
            "native/application_core/include/narwhal_step_export_job.h",
            "native/application_core/tests/step_export_job.rs",
            "spike/test_native_master_store.py",
        ],
    ),
    (
        "the public allowlist includes the native selection_state state machine and its tests",
        &[
            "native/application_core/src/selection_state.rs",
            "native/application_core/tests/selection_state_protocol.rs",
            "spike/test_native_selection_state.py",
        ],
    ),
    (
        "the public allowlist includes the native import_layer_plan module, header and tests",
        &[
            "native/application_core/src/import_layer_plan.rs",
            "native/application_core/include/narwhal_import_layer_plan.h",
            "native/application_core/tests/import_layer_plan.rs",
        ],
    ),
    (
        "the public allowlist includes the native 3DM fragment import preflight, header and tests",
        &[
            "native/application_core/src/fragment_import_preflight.rs",
            "native/application_core/include/narwhal_fragment_import_preflight.h",
            "native/application_core/tests/fragment_import_preflight.rs",
        ],
    ),
    (
        "the public allowlist includes the native STL/OBJ mesh export job worker and its tests",
        &[
            "native/application_core/src/mesh_export_job.rs",
            "native/application_core/include/narwhal_mesh_export_job.h",
            "native/application_core/tests/mesh_export_job.rs",
        ],
    ),
    (
        "the public allowlist includes the native save-state receipt coordinator and its tests",
        &[
            "native/application_core/src/save_state_receipts.rs",
            "native/application_core/include/narwhal_save_state_receipts.h",
            "native/application_core/tests/save_state_receipts.rs",
        ],
    ),
    (
        "the public allowlist includes the native load payload executor (#685) and its tests",
        &[
            "native/application_core/src/load_payload_executor.rs",
            "native/application_core/include/narwhal_load_payload_executor.h",
            "native/application_core/tests/load_payload_executor.rs",
        ],
    ),
    (
        "the public allowlist includes the stage-S2 native document save shadow suite",
        &[
            "native/application_core/src/shadow_job_queue.rs",
            "native/application_core/include/narwhal_shadow_job_queue.h",
            "native/application_core/tests/shadow_job_queue.rs",
            "spike/test_native_document_mirror_shadow.py",
        ],
    ),
    (
        "the public allowlist includes the CPython-free owned mirror facade (#663) and its tests",
        &[
            "native/document_mirror/include/owned_mirror_facade.h",
            "native/document_mirror/owned_mirror_facade.cpp",
            "native/document_mirror/src/owned_mirror_facade.rs",
            "native/document_mirror/tests/owned_mirror_facade.rs",
        ],
    ),
    (
        "the public allowlist includes the A1 attribute-batch foundation source, SDK glue, header, and tests",
        &[
            "native/document_mirror/include/narwhal_attribute_records.h",
            "native/document_mirror/src/attribute_records.rs",
            "native/document_mirror/attribute_records.cpp",
            "native/document_mirror/tests/attribute_records.rs",
            "native/document_mirror/tests/attribute_records_abi.c",
        ],
    ),
    (
        "the public allowlist includes A1 geometry-records foundation sources and tests",
        &[
            "native/document_mirror/include/narwhal_geometry_records.h",
            "native/document_mirror/src/geometry_records.rs",
            "native/document_mirror/geometry_records.cpp",
            "native/document_mirror/tests/geometry_records.rs",
        ],
    ),
    (
        "the public allowlist includes A1 embedded-file/image resource bundle source, header, SDK glue and tests",
        &[
            "native/document_mirror/include/narwhal_resource_bundle.h",
            "native/document_mirror/resource_bundle.cpp",
            "native/document_mirror/src/resource_bundle.rs",
            "native/document_mirror/tests/resource_bundle.rs",
        ],
    ),
    (
        "the public allowlist includes exact material archive and transactional replacement sources",
        &[
            "native/document_mirror/include/narwhal_material_archive.h",
            "native/document_mirror/src/material_archive.rs",
            "native/document_mirror/tests/material_archive.rs",
            "native/document_mirror/material_archive.cpp",
        ],
    ),
    (
        "the public allowlist includes #670 exact block-definition/member closure bundles",
        &[
            "native/document_mirror/include/narwhal_definition_bundle.h",
            "native/document_mirror/src/definition_bundle.rs",
            "native/document_mirror/tests/definition_bundle.rs",
            "native/document_mirror/definition_bundle.cpp",
        ],
    ),
    (
        "the public allowlist includes the selected-object 3DM dependency-closure writer closure",
        &[
            "native/document_mirror/include/narwhal_selected_archive.h",
            "native/document_mirror/selected_archive.cpp",
            "native/document_mirror/src/selected_archive.rs",
            "native/document_mirror/tests/selected_archive.rs",
        ],
    ),
    (
        "the public allowlist includes bounded AI Assistant state and transport tests",
        &["spike/test_ai_assistant.py", "spike/test_ai_transport.py"],
    ),
    (
        "the public allowlist includes selection-core source, verifier and tests",
        &[
            "native/selection_core/Cargo.toml",
            "native/selection_core/src/lib.rs",
            "native/selection_core/tests/osnap_retirement.rs",
            "native/selection_core/src/subobject.rs",
            "native/source_tools/src/selection_activate.rs",
            "native/source_tools/src/selection_core.rs",
            "native/source_tools/tests/selection_activate.rs",
            "native/source_tools/tests/selection_core.rs",
            "native/source_tools/tests/selection_core_literals.rs",
            "spike/test_native_selection.py",
            "spike/test_rust_selection_core.py",
            "spike/test_selection_core_retirement.py",
        ],
    ),
    (
        "the public allowlist includes native CDR helpers/vendored source and no build trees",
        &[
            "licenses/TraceDraw-MIT.txt",
            "licenses/TraceDraw-Rust-Dependencies.txt",
            "narwhal3d/cdr_reader.py",
            "narwhal3d/cdr_writer.py",
            "narwhal3d/embedded_cdr.py",
            "native/cdr_core/Cargo.toml",
            "native/cdr_core/src/lib.rs",
            "native/cdr_core/src/reader.rs",
            "native/cdr_multiversion/Cargo.toml",
            "native/cdr_multiversion/src/main.rs",
            "native/converter_supervisor/Cargo.toml",
            "native/converter_supervisor/src/main.rs",
            "native/converter_supervisor/src/serve.rs",
            "native/converter_supervisor/tests/serve.rs",
            "native/vendor/tracedraw/LICENSE-APACHE",
            "native/vendor/tracedraw/LICENSE-MIT",
            "native/vendor/tracedraw/SOURCE_MANIFEST.json",
            "native/vendor/tracedraw/cdr/Cargo.toml",
            "native/vendor/tracedraw/core/Cargo.toml",
            "spike/test_cdr.py",
            "spike/test_converter_supervisor.py",
            "spike/test_embedded_cdr.py",
            "spike/test_native_cdr.py",
        ],
    ),
    (
        "the public allowlist includes the historical render-bundle C ABI, SDK glue and tests",
        &[
            "native/document_mirror/include/narwhal_render_bundle.h",
            "native/document_mirror/render_bundle.cpp",
            "native/document_mirror/src/render_bundle.rs",
            "native/document_mirror/tests/render_bundle.rs",
        ],
    ),
    (
        "the public allowlist includes the native smart-patch solver core, host-neutral UI controller, CLI and C ABI",
        SMART_PATCH_SOURCES,
    ),
];

#[cfg(test)]
mod host_core_registration_tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        std::env::var_os("NARWHAL_SOURCE_TEST_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .to_path_buf()
            })
    }

    #[test]
    fn selection_literals_registration_is_required() {
        let path = "native/source_tools/tests/selection_core_literals.rs";
        let c = config();
        assert!(strings(&c["NATIVE_FILES"]).iter().any(|p| p == path));
        assert!(strings(&c["REQUIRED"]).iter().any(|p| p == path));
        assert!(PROJECT_SOURCE_GROUPS
            .iter()
            .any(|(_, paths)| paths.contains(&path)));
    }

    fn wiring_problems(build: &str, gate: &str) -> Vec<&'static str> {
        let mut problems = Vec::new();
        for (label, needle) in [
            ("compile patcher", "rustc +1.95.0 --edition 2024 \"$HOST_CORE_PATCH\" -o \"$PRECLOSE_TOOL_DIR/apply_host_core\""),
            ("apply patcher", "\"$PRECLOSE_TOOL_DIR/apply_host_core\" \"$SOURCE_DIR/source/blender\"\n"),
            ("record-installed check", "\"$PRECLOSE_TOOL_DIR/apply_host_core\" \"$SOURCE_DIR/source/blender\" --check"),
            ("locked archive build", "cargo +1.95.0 build --manifest-path \"$ROOT_DIR/native/host_core/Cargo.toml\""),
            ("release archive", "--release --locked --offline --target x86_64-unknown-linux-gnu --target-dir \"$HOST_CORE_TARGET\""),
            ("cmake archive", "-DNARWHAL_HOST_CORE_ARCHIVE=\"$HOST_CORE_ARCHIVE\""),
            ("required inputs", "\"$HOST_CORE_PATCH\" \"$NATIVE_STARTUP_PATCH\" \"${HOST_CORE_INPUTS[@]}\" \"$NATIVE_PAINTER_PATCH\" \"${NATIVE_PAINTER_INPUTS[@]}\"; do"),
            ("self-check inputs", "\"$HOST_CORE_PATCH\" \"$NATIVE_STARTUP_PATCH\" \"${HOST_CORE_INPUTS[@]}\" \"$NATIVE_PAINTER_PATCH\" \"${NATIVE_PAINTER_INPUTS[@]}\" <<'PY'"),
            ("provenance inputs", "\"$ROOT_DIR\" \"$WINDOW_ICON_BUNDLE\" \"$HOST_CORE_PATCH\" \"$NATIVE_STARTUP_PATCH\" \"${HOST_CORE_INPUTS[@]}\" \"$NATIVE_PAINTER_PATCH\" \"${NATIVE_PAINTER_INPUTS[@]}\" <<'PY'"),
            ("binary marker", "narwhal_defer_close NARWHAL_HOST_CORE_PILOT_V1 NARWHAL_NATIVE_STARTUP_V1 NARWHAL_NATIVE_PAINTER_V1; do"),
            ("compile startup patcher", "rustc +1.95.0 --edition 2024 \"$NATIVE_STARTUP_PATCH\" -o \"$PRECLOSE_TOOL_DIR/apply_native_startup\""),
            ("apply startup patcher", "\"$PRECLOSE_TOOL_DIR/apply_native_startup\" \"$SOURCE_DIR/source/blender\"\n"),
            ("record-installed startup check", "\"$PRECLOSE_TOOL_DIR/apply_native_startup\" \"$SOURCE_DIR/source/blender\" --check"),
            ("compile painter patcher", "rustc +1.95.0 --edition 2024 \"$NATIVE_PAINTER_PATCH\" -o \"$PRECLOSE_TOOL_DIR/apply_native_painter\""),
            ("apply painter patcher", "\"$PRECLOSE_TOOL_DIR/apply_native_painter\" \"$SOURCE_DIR/source/blender\"\n"),
            ("record-installed painter check", "\"$PRECLOSE_TOOL_DIR/apply_native_painter\" \"$SOURCE_DIR/source/blender\" --check"),
        ] {
            if !build.contains(needle) { problems.push(label); }
        }
        for needle in [
            "Rust host-core format",
            "Rust host-core Clippy",
            "Rust host-core contracts",
            "Rust host-core static archive",
            "C host-core ABI witness compilation",
            "C host-core ABI witness",
            "Rust host-core patcher compilation",
            "Rust host-core patcher tests",
            "Rust host-core C++ witness compilation",
            "C++ host-core shim and real Rust ABI witness",
            "Rust host-core actual-host harness compilation",
            "Rust host-core actual-host trace admission",
            "Native host-core owned GUI lifecycle",
            "Rust host-core native hooks harness compilation",
            "Rust host-core native hooks trace admission",
            "Rust native-startup patcher compilation",
            "Rust native-startup patcher tests",
            "Native startup hook in the owned runtime",
            "Rust native-painter patcher compilation",
            "Rust native-painter patcher tests",
        ] {
            if !gate.contains(&format!("run \"{needle}\"")) {
                problems.push(needle);
            }
        }
        if build.find("\"$PRECLOSE_TOOL_DIR/apply_host_core\" \"$SOURCE_DIR/source/blender\"\n")
            >= build.find("cmake -S")
        {
            problems.push("patch before cmake");
        }
        if gate.find("Rust host-core contracts")
            >= gate.find("if [[ -n \"${NARWHAL_BLENDER_SOURCE:-}\" ]]")
        {
            problems.push("unconditional host gate near preclose");
        }
        if !gate.contains("if [[ -n \"${NARWHAL_HOST_CORE_BLENDER:-}\" ]]; then") {
            problems.push("actual host must be explicitly opted in");
        }
        for path in HOST_CORE_SOURCES
            .iter()
            .filter(|p| p.starts_with("native/host_core/"))
        {
            if !build.contains(&format!("\"$ROOT_DIR/{path}\"")) {
                problems.push("source absent from build provenance closure");
            }
        }
        problems
    }

    #[test]
    fn host_sdk_publication_audit_and_gate_closure() {
        let config = config();
        let native = strings(&config["NATIVE_FILES"]);
        let required = strings(&config["REQUIRED"]);
        for path in HOST_SDK_SOURCES {
            assert!(
                native.iter().any(|p| p == path),
                "publication missing {path}"
            );
            assert!(required.iter().any(|p| p == path), "audit missing {path}");
            assert!(root().join(path).is_file(), "source missing {path}");
        }
        assert!(PROJECT_SOURCE_GROUPS
            .iter()
            .any(|(_, paths)| *paths == HOST_SDK_SOURCES));
        assert!(!native
            .iter()
            .any(|p| p.starts_with("native/host_sdk/target/")));
        let gate = std::fs::read_to_string(root().join("run_tests.sh")).unwrap();
        for suite in [
            "Rust host-sdk format",
            "Rust host-sdk Clippy",
            "Rust host-sdk conformance",
            "Rust host-sdk minimal example",
        ] {
            assert!(gate.contains(suite), "gate missing {suite}");
        }
    }

    #[test]
    fn smart_patch_publication_audit_and_group_closure() {
        let config = config();
        let native = strings(&config["NATIVE_FILES"]);
        let required = strings(&config["REQUIRED"]);
        for path in SMART_PATCH_SOURCES {
            assert!(native.iter().any(|p| p == path), "publication missing {path}");
            assert!(required.iter().any(|p| p == path), "audit missing {path}");
            assert!(root().join(path).is_file(), "source missing {path}");
        }
        assert!(PROJECT_SOURCE_GROUPS
            .iter()
            .any(|(_, paths)| *paths == SMART_PATCH_SOURCES));
        assert!(!native
            .iter()
            .any(|p| p.starts_with("native/smart_patch/target/")));
        let lock = root().join("native/smart_patch/Cargo.lock");
        let lock_text = std::fs::read_to_string(lock).unwrap();
        assert!(lock_text.contains("name = \"patch_core\""), "solver core crate not locked");
        for removed in [
            "eframe",
            "egui",
            "winit",
            "wgpu",
            "criterion",
            "proptest",
        ] {
            assert!(
                !lock_text.contains(&format!("name = \"{removed}\"")),
                "unexpected dependency {removed} in smart-patch lock"
            );
        }
    }

    #[test]
    fn command_core_publication_audit_and_gate_closure() {
        let config = config();
        let native = strings(&config["NATIVE_FILES"]);
        let required = strings(&config["REQUIRED"]);
        for path in COMMAND_CORE_SOURCES {
            assert!(
                native.iter().any(|p| p == path),
                "publication missing {path}"
            );
            assert!(required.iter().any(|p| p == path), "audit missing {path}");
            assert!(root().join(path).is_file(), "source missing {path}");
        }
        assert!(PROJECT_SOURCE_GROUPS
            .iter()
            .any(|(_, paths)| *paths == COMMAND_CORE_SOURCES));
        assert!(!native
            .iter()
            .any(|p| p.starts_with("native/command_core/target/")));
        let gate = std::fs::read_to_string(root().join("run_tests.sh")).unwrap();
        for suite in [
            "Rust command-core session contracts",
            "C command-core ABI witness",
        ] {
            assert!(gate.contains(suite), "gate missing {suite}");
        }
    }

    #[test]
    fn host_core_publication_and_audit_closure() {
        let config = config();
        let native = strings(&config["NATIVE_FILES"]);
        let required = strings(&config["REQUIRED"]);
        for path in HOST_CORE_SOURCES
            .iter()
            .copied()
            .chain(std::iter::once("native/host_core/host/actual_host.rs"))
            .chain(std::iter::once("native/host_core/host/actual_hooks.rs"))
        {
            assert!(
                native.iter().any(|p| p == path),
                "publication missing {path}"
            );
            assert!(required.iter().any(|p| p == path), "audit missing {path}");
            assert!(root().join(path).is_file(), "source missing {path}");
        }
        assert!(PROJECT_SOURCE_GROUPS
            .iter()
            .any(|(_, paths)| *paths == HOST_CORE_SOURCES));
        assert!(PROJECT_SOURCE_GROUPS
            .iter()
            .any(|(_, paths)| paths.contains(&"native/host_core/host/actual_host.rs")));
        assert!(PROJECT_SOURCE_GROUPS
            .iter()
            .any(|(_, paths)| paths.contains(&"native/host_core/host/actual_hooks.rs")));
        assert!(!native
            .iter()
            .any(|p| p.starts_with("native/host_core/target/")));
    }

    #[test]
    fn render_bundle_publication_and_audit_closure() {
        let config = config();
        let native = strings(&config["NATIVE_FILES"]);
        let required = strings(&config["REQUIRED"]);
        let render_bundle_sources = [
            "native/document_mirror/include/narwhal_render_bundle.h",
            "native/document_mirror/render_bundle.cpp",
            "native/document_mirror/src/render_bundle.rs",
            "native/document_mirror/tests/render_bundle.rs",
        ];
        for path in render_bundle_sources {
            assert!(
                native.iter().any(|p| p == path),
                "publication missing {path}"
            );
            assert!(required.iter().any(|p| p == path), "audit missing {path}");
            assert!(root().join(path).is_file(), "source missing {path}");
            assert!(PROJECT_SOURCE_GROUPS
                .iter()
                .any(|(_, paths)| paths.contains(&path)));
        }
    }

    #[test]
    fn host_core_build_and_gate_wiring() {
        let build = fs::read_to_string(root().join("scripts/build_blender_linux.sh")).unwrap();
        let gate = fs::read_to_string(root().join("run_tests.sh")).unwrap();
        assert!(
            wiring_problems(&build, &gate).is_empty(),
            "{:?}",
            wiring_problems(&build, &gate)
        );
        // Each simulated removed registration must be detectable independently.
        for needle in [
            "-DNARWHAL_HOST_CORE_ARCHIVE",
            "--check",
            "NARWHAL_HOST_CORE_PILOT_V1",
            "--release --locked --offline",
            "\"${HOST_CORE_INPUTS[@]}\"",
            "NARWHAL_NATIVE_STARTUP_V1",
            "\"$NATIVE_STARTUP_PATCH\"",
            "apply_native_startup\" \"$SOURCE_DIR/source/blender\" --check",
            "NARWHAL_NATIVE_PAINTER_V1",
            "\"${NATIVE_PAINTER_INPUTS[@]}\"",
            "apply_native_painter\" \"$SOURCE_DIR/source/blender\" --check",
        ] {
            assert!(
                !wiring_problems(&build.replace(needle, "REMOVED"), &gate).is_empty(),
                "undetected build mutation: {needle}"
            );
        }
        for needle in [
            "Rust host-core contracts",
            "C host-core ABI witness",
            "Rust host-core patcher tests",
            "C++ host-core shim and real Rust ABI witness",
            "Rust native-startup patcher tests",
            "Native startup hook in the owned runtime",
            "Rust native-painter patcher tests",
        ] {
            assert!(
                !wiring_problems(&build, &gate.replace(needle, "REMOVED")).is_empty(),
                "undetected gate mutation: {needle}"
            );
        }
    }
}

#[cfg(test)]
mod host_core_provenance_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    #[test]
    fn host_core_existing_provenance_writer_hashes_complete_closure() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let build = fs::read_to_string(root.join("scripts/build_blender_linux.sh")).unwrap();
        // Exercise the existing serializer verbatim, not a second implementation.
        let script = build
            .split("from datetime import datetime, timezone\n")
            .nth(1)
            .unwrap()
            .split("\nPY\n")
            .next()
            .unwrap();
        let script = format!("from datetime import datetime, timezone\n{script}");
        let scratch = std::env::temp_dir().join(format!("host-provenance-{}", std::process::id()));
        fs::create_dir_all(&scratch).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(scratch.clone());
        let base = [
            "blender_patches/apply_narwhal3d_branding.py",
            "blender_patches/apply_deferred_first_present.py",
            "blender_patches/apply_statusbar_height.rs",
            "blender_patches/narwhal3d_app_icon.svg",
            "blender_patches/apply_window_overlay.rs",
            "blender_patches/apply_preclose.rs",
        ];
        let bundle = "blender_patches/narwhal3d_window_icons.json";
        let paths: Vec<_> = base
            .iter()
            .copied()
            .chain(std::iter::once(bundle))
            .chain(HOST_CORE_SOURCES.iter().copied())
            .collect();
        for path in &paths {
            let dest = scratch.join(path);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::copy(root.join(path), dest).unwrap();
        }
        let marker = scratch.join("receipt.json");
        let binary = scratch.join("blender");
        fs::write(&binary, b"owned serializer test fixture, not Blender").unwrap();
        let generate = || {
            let mut child = Command::new("python3")
                .arg("-")
                .arg(&marker)
                .arg(&binary)
                .arg("d13f752e3b9c4f8c261cda552b1021f8bcc0382c")
                .arg("0")
                .arg("Narwhal 3D 5.2.2")
                .args(base.iter().map(|p| scratch.join(p)))
                .arg(&scratch)
                .arg(scratch.join(bundle))
                .args(HOST_CORE_SOURCES.iter().map(|p| scratch.join(p)))
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(script.as_bytes())
                .unwrap();
            assert!(child.wait().unwrap().success());
            serde_json::from_slice::<Value>(&fs::read(&marker).unwrap()).unwrap()
        };
        let first = generate();
        let records = first["patch_inputs"].as_array().unwrap();
        assert_eq!(records.len(), paths.len());
        let mut aggregate = Sha256::new();
        for (record, expected) in records.iter().zip({
            let mut p = paths.clone();
            p.sort();
            p
        }) {
            assert_eq!(record["path"].as_str().unwrap(), expected);
            let digest = format!(
                "{:x}",
                Sha256::digest(fs::read(scratch.join(expected)).unwrap())
            );
            assert_eq!(record["sha256"].as_str().unwrap(), digest);
            aggregate.update(format!("{expected}\0{digest}\n").as_bytes());
        }
        assert_eq!(
            first["patch_aggregate_sha256"],
            format!("{:x}", aggregate.finalize())
        );
        // A changed C++ source must change the receipt, not merely its patcher hash.
        fs::write(
            scratch.join("native/host_core/host/wm_narwhal_host_core.cc"),
            b"owned mutation",
        )
        .unwrap();
        let changed = generate();
        assert_ne!(
            first["patch_aggregate_sha256"],
            changed["patch_aggregate_sha256"]
        );
    }
}
