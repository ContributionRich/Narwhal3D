//! Offline native command-state/planning modules.
//!
//! Each sibling owns its family-local versioned Rust session namespace.
//! No root facade or production CommandId is registered here. Three routes are activated:
//! `nc_mode_plan` drives `mode_swaps` and `selected_modes` (#729, #730),
//! `nc_planarsrf_plan` drives `planarsrf` (#715), and `nc_dir_plan` decides `Dir`. Every other module still requires
//! separately qualified host integration.
pub mod add_objects_to_block;
pub mod area_moments;
pub mod attribute_usertext;
pub mod audit_3dm_file;
pub mod block;
pub mod block_edit;
pub mod block_manager;
pub mod block_reset_scale;
pub mod cage_session;
pub mod cap;
pub mod center_mark;
pub mod check;
pub mod clipboard_commands;
pub mod cone;
pub mod create_unique_block;
pub mod dim;
pub mod dim_aligned;
pub mod dim_angle;
pub mod dim_area;
pub mod dim_curve_length;
pub mod dim_diameter;
pub mod dim_ordinate;
pub mod dim_radius;
pub mod dim_rotated;
pub mod dimension;
pub mod dimension_solve;
pub mod dir_plan;
pub mod document_usertext;
pub mod dxf_export;
pub mod dxf_import;
pub mod edgesrf;
pub mod ellipsoid;
pub mod explode_block;
pub mod explode_surfaces;
pub mod export_with_origin;
pub mod groups;
pub mod hatch;
pub mod history_commands;
pub mod hydrostatics;
pub mod insert;
pub mod join_surfaces;
pub mod layer_states_session;
pub mod leader;
pub mod mode_plan;
pub mod mode_swaps;
pub mod obj_export;
pub mod obj_import;
pub mod object_names;
pub mod orient;
pub mod planarsrf;
pub mod planarsrf_plan;
pub mod plane;
pub mod purge_session;
pub mod pyramid;
pub mod replace_block;
pub mod sel_block_instance;
pub mod sel_block_instance_named;
pub mod sel_mirrored_blocks;
pub mod selected_modes;
pub mod show_edges;
pub mod show_edges_off;
pub mod sphere;
pub mod stl_export;
pub mod stl_import;
pub mod sweep_sessions;
pub mod text_annotation;
pub mod torus;
pub mod truncated_cone;
pub mod tube;
pub mod units_session;
pub mod volume_moments;
