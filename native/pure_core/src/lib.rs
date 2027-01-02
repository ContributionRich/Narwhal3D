//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Native acceleration core for Narwhal 3D's pure interchange and parsing modules.
//!
//! This crate is a dependency-free C ABI. It never owns document geometry and
//! never lets a Rust-owned pointer cross the call boundary: every input is a
//! caller-owned array, every output is a caller-owned buffer sized by a checked
//! two-pass query, and all fixed-width types are validated before any slice is
//! formed. Python owns file I/O and ABI orchestration. Some older modules still
//! retain compatibility paths; native-only number/length parsing requires its
//! ABI explicitly and never replays a failure through a Python parser.
//!
//! `lib.rs` holds export shims only; the implementations live in focused modules
//! under `src/`.

// Without the C ABI, its private wrappers are legitimately unused.
#![cfg_attr(not(feature = "c-abi"), allow(dead_code))]
pub mod aci_colors;
pub mod alias_owned;
pub mod align;
pub mod apply_crv;
pub mod arc_blend;
pub mod arclength;
pub mod area_moments;
pub mod array_linear;
pub mod array_polar_spec;
pub mod audit_3dm;
pub mod bearing_owned;
pub mod bend;
pub mod bevel_options;
pub mod blend;
pub mod blend_crv;
pub mod bounding_box;
pub mod bspline;
pub mod cage;
pub mod calc_owned;
pub mod catenary;
pub mod center_mark;
pub mod check_report;
pub mod circle_modes;
pub mod closed_sweep;
pub mod coil;
pub mod command_search;
pub mod conic_modes;
pub mod connect_srf;
pub mod coords_message;
pub mod coords_owned;
pub mod cplane;
pub mod cplane_ops;
pub mod crv_deviation;
pub mod curvature;
pub mod curve_chain;
pub mod curve_degree_approx;
pub mod curve_direction;
pub mod curve_extend;
pub mod curve_fillet;
pub mod curve_input;
pub mod curve_join;
pub mod curve_offset;
pub mod curve_regions;
pub mod curvex;
pub mod curvex_cut_policy;
/// Re-exported so `crate::detmath::DetMath` paths keep working.
pub use narwhal_detmath as detmath;
pub mod array_crv_srf;
pub mod crease_split;
pub mod crv_seam;
pub mod cull_control_polygon;
pub mod cv_weights;
pub mod dev_loft;
pub mod dim_aligned;
pub mod dim_angle;
pub mod dim_area;
pub mod dim_curve_length;
pub mod dim_diameter;
pub mod dim_linear;
pub mod dim_ordinate;
pub mod dim_radius;
pub mod dim_rotated;
pub mod direction_arrows;
pub mod display;
pub mod display_modes;
pub mod distribute;
pub mod divide;
pub mod divide_chord;
pub mod drape;
pub mod dxf;
pub mod dxf_approx;
pub mod dxf_export;
pub mod dxf_export_plan;
pub mod dxf_import;
pub mod earclip;
pub mod edge_continuity;
pub mod edgepick;
pub mod edit_points;
pub mod ellipse_around_curve;
pub mod evaluate_uv_pt;
pub mod export_with_origin;
pub mod extend;
pub mod extend_command;
pub mod extrude_plan;
pub mod fair_crv;
pub mod fillet_dynamic_preview;
pub mod fillet_to_rail;
pub mod fit;
pub mod fit_crv;
pub mod fit_patch;
pub mod fit_to_surface;
pub mod fixed_length_edit;
pub mod flow_curve;
pub mod flow_surface;
pub mod gridsnap;
pub mod ground_shadow;
pub mod gumball_extrude;
pub mod gumball_frame;
pub mod handlebar;
pub mod handlecurve;
pub mod handlecurve_spec;
pub mod hatch;
/// Heightfield (#1719): exact sampled heights from an image.
pub mod heightfield;
pub mod hydrostatics;
pub mod incremental_save;
pub mod insert_line;
pub mod insert_moved;
pub mod interpolate;
pub mod joinchain;
pub mod leader;
pub mod library_asset;
pub mod line_fit;
pub mod line_modes;
pub mod line_samples;
pub mod linetype_table;
pub mod loft;
pub mod macro_parse;
pub mod macro_plan;
pub mod maelstrom;
pub mod make_nonperiodic;
pub mod make_periodic;
pub mod make_uniform;
pub mod mapped_fit;
pub mod merge_curves;
pub mod merge_srf;
pub mod mesh_boolean;
pub mod mesh_boundary;
pub mod mesh_box;
pub mod mesh_collapse;
pub mod mesh_edge_chain;
pub mod mesh_edit;
pub mod mesh_extract;
pub mod mesh_from_points;
pub mod mesh_holes;
pub mod mesh_insert;
pub mod mesh_match;
pub mod mesh_merge;
pub mod mesh_offset;
pub mod mesh_orient;
pub mod mesh_patch;
pub mod mesh_path;
pub mod mesh_pieces;
pub mod mesh_polyline;
pub mod mesh_quadrics;
pub mod mesh_quads;
pub mod mesh_reduce;
pub mod mesh_repair;
pub mod mesh_self_intersect;
pub mod mesh_sphere;
pub mod mesh_split;
pub mod mesh_to_nurb;
pub mod mesh_torus;
pub mod mesh_weld;
mod metadata_ffi;
pub mod move_uvn;
pub mod nearest;
pub mod nearest_primitive;
pub mod nearest_record;
pub mod non_manifold;
pub mod numparse;
pub mod numparse_owned;
pub mod nurbs_kinks;
pub mod nurbs_record;
pub mod nurbs_trim;
pub mod obj;
pub mod obj_export;
pub mod obj_import;
pub mod offset;
mod offset_boundary;
pub mod offset_corners;
pub mod offset_loose;
pub mod offset_shell;
pub mod options_coerce;
pub mod options_ffi;
pub mod options_owned;
pub mod options_prompt;
pub mod patch;
pub mod pdf_import;
pub mod pickconstraint;
pub mod picture_frame;
pub mod picture_metadata;
pub mod pipe_options;
pub mod planar_area;
pub mod planar_union;
pub mod plane_fit;
pub mod point_contour;
pub mod pointdisplay;
pub mod polycurve_breaks;
pub mod polyline_helpers;
/// Portable-math overrides for the frozen captures, shared with `tests/`.
#[cfg(test)]
mod portable_fixtures;
pub mod preview_compute_affine_coordination;
pub mod preview_compute_angle;
pub mod preview_compute_array;
pub mod preview_compute_arraypolar;
pub mod preview_compute_catenary;
pub mod preview_compute_coil;
pub mod preview_compute_cone;
pub mod preview_compute_curve;
pub mod preview_compute_display_piece_needs;
pub mod preview_compute_exact_admission;
pub mod preview_compute_extrudecrv;
pub mod preview_compute_extrudesrf;
pub mod preview_compute_extrusion_canonical;
pub mod preview_compute_interpcrv;
pub mod preview_compute_mesh_record;
pub mod preview_compute_mesh_tree;
pub mod preview_compute_picture;
pub mod preview_compute_plane_loop_projection;
pub mod preview_compute_polycurve_stitch;
pub mod preview_compute_polyhedron_winding;
pub mod preview_compute_pyramid;
pub mod preview_compute_revolve;
pub mod preview_compute_rigid_display;
pub mod preview_compute_rotate3d;
pub mod preview_compute_sphere;
pub mod preview_compute_srfpt;
pub mod preview_compute_torus;
pub mod preview_compute_trim_loop_display;
pub mod preview_compute_truncatedcone;
pub mod preview_compute_tube;
pub mod preview_primitives;
pub mod primitive_modes;
pub mod print2d;
pub mod printwidths;
pub mod project_ops;
pub mod purge_groups;
pub mod python_norm;
mod python_text;
pub mod rail_revolve;
pub mod rebuild_curve;
pub mod rebuild_nonuniform;
pub mod reduce_polyline;
pub mod remove_control_point;
pub mod remove_join_cv;
pub mod remove_knot;
pub mod rescue_3dm;
pub mod revolve_options;
pub mod ribbon;
pub mod select_volume;
pub mod set_coordinates;
pub mod short_path;
pub mod show_edges;
pub mod shrink_wrap;
pub mod simplify_crv;
pub mod single_span;
pub mod smash;
pub mod soft_move;
pub mod soft_transform;
pub mod solid_constraints;
pub mod split_isocurve;
pub mod split_refit;
pub mod srf_extend;
pub mod srf_pt_grid;
pub mod srf_seam;
pub mod stl;
pub mod stl_export;
pub mod stl_import;
pub mod stretch;
pub mod subcrv;
pub mod surface;
/// RebuildUV, FitSrf and SetSurfaceTangent (#1712, #1711, #1715): one-direction surface edits.
pub mod surface_dir;
pub mod surface_display;
pub mod surface_fillet;
pub mod surface_intersect_policy;
pub mod surface_mass;
pub mod surface_offset;
pub(crate) mod surface_record;
pub mod svg_import;
pub mod svgpath;
pub mod sweep_frames;
pub mod sweep_options;
pub mod sweep_plan;
pub mod symmetry;
pub mod tangent_circle;
pub mod tangent_pair;
pub mod taper;
pub mod tapered_smooth_corners;
pub mod text_annotation;
pub mod transform_normal;
pub mod tween;
pub mod tween_surfaces;
pub mod unit_ops;
pub mod unitformat;
pub mod units_layer_states;
pub mod user_text_policy;
pub mod vector_export;
pub mod vector_export_job;
pub mod volume_moments;
pub mod weld;
pub mod xform_affine;
pub mod zoom_dynamic;

use std::mem::{align_of, size_of};
use std::slice;

const ABI_VERSION: u32 = 1;

/// Validate the metadata needed to form a Rust slice from an ABI pointer.
///
/// Rust requires the complete byte span to fit in `isize`, the pointer to be
/// aligned, and the address calculation not to wrap. Allocation provenance and
/// readability/writability remain requirements of the C ABI contract.
pub(crate) fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

/// Form a shared slice only after validating all metadata controlled by the ABI
/// caller. A null pointer is accepted only for an empty slice.
///
/// # Safety
///
/// For non-empty spans, `ptr` must reference `len` initialized `T` values for
/// the returned lifetime.
pub(crate) unsafe fn checked_slice<'a, T>(ptr: *const T, len: usize) -> Option<&'a [T]> {
    if len == 0 {
        return Some(&[]);
    }
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    Some(unsafe { slice::from_raw_parts(ptr, len) })
}

/// Form a mutable slice only after validating all metadata controlled by the
/// ABI caller. A null pointer is accepted only for an empty slice.
///
/// # Safety
///
/// For non-empty spans, `ptr` must exclusively reference `len` writable `T`
/// values for the returned lifetime.
pub(crate) unsafe fn checked_slice_mut<'a, T>(ptr: *mut T, len: usize) -> Option<&'a mut [T]> {
    if len == 0 {
        return Some(&mut []);
    }
    if !raw_span_is_valid(ptr.cast_const(), len) {
        return None;
    }
    Some(unsafe { slice::from_raw_parts_mut(ptr, len) })
}

/// Return the stable ABI version for the pure-core interface.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_abi_version() -> u32 {
    ABI_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_slice_metadata_rejects_null_typed_overflow_and_address_wrap() {
        assert!(unsafe { checked_slice::<u8>(std::ptr::null(), 0) }.is_some());
        assert!(unsafe { checked_slice::<u8>(std::ptr::null(), 1) }.is_none());

        let f64_ptr = std::ptr::NonNull::<f64>::dangling().as_ptr();
        let too_many_f64 = (isize::MAX as usize / size_of::<f64>()) + 1;
        assert!(unsafe { checked_slice(f64_ptr, too_many_f64) }.is_none());

        let wrapping = usize::MAX as *const u8;
        assert!(unsafe { checked_slice(wrapping, 1) }.is_none());
    }
}
