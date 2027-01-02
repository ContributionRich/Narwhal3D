// SPDX-License-Identifier: GPL-3.0-or-later
//! Safe wrappers over cpp/hostdoc.cpp. Without the openNURBS glue every call reports
//! "openNURBS glue not built" -- never a silent fallback.
#![allow(unsafe_code)]

#[cfg_attr(has_opennurbs, allow(dead_code))]
pub(crate) const NOT_BUILT: &str =
    "openNURBS glue not built (set NARWHAL_OPENNURBS_TREE and NARWHAL_OPENNURBS_BUILD)";

pub(crate) use crate::read_only_model::ReadOnly;

#[cfg(has_opennurbs)]
mod sys {
    use std::ffi::{c_char, c_int, c_void};
    extern "C" {
        pub fn nhd_free(p: *mut c_void);
        pub fn nhd_build_text(
            style: *const u8,
            text_height: f64,
            arrow_size: f64,
            plane: *const f64,
            text: *const c_char,
            n: usize,
            height: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_text_dot_v1(
            point: *const f64,
            text: *const c_char,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_leader(
            style: *const u8,
            text_height: f64,
            arrow_size: f64,
            plane: *const f64,
            points: *const f64,
            count: u32,
            text: *const c_char,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_dimension(
            style: *const u8,
            text_height: f64,
            arrow_size: f64,
            plane: *const f64,
            kind: u32,
            points: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_edit_text(
            bytes: *const u8,
            nb: usize,
            text_height: f64,
            arrow_size: f64,
            text: *const c_char,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_match_annotation(
            bytes: *const u8,
            nb: usize,
            style16: *const u8,
            text_height: f64,
            arrow_size: f64,
            height: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_dim_text_point(
            bytes: *const u8,
            nb: usize,
            mode: u32,
            x: f64,
            y: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_dim_text_state(
            bytes: *const u8,
            nb: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_hatch_base_v1(
            bytes: *const u8,
            nb: usize,
            x: f64,
            y: f64,
            z: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_set_model_scale_v1(
            bytes: *const u8,
            nb: usize,
            text_height: f64,
            arrow_size: f64,
            scale: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_set_text_height_v1(
            bytes: *const u8,
            nb: usize,
            text_height: f64,
            arrow_size: f64,
            height: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_hatch(
            model: crate::read_only_model::ReadOnly,
            plan: *const u8,
            n: usize,
            pattern: *const u8,
            rotation: f64,
            scale: f64,
            tolerance: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_edit_hatch(
            model: crate::read_only_model::ReadOnly,
            bytes: *const u8,
            nb: usize,
            pattern: *const u8,
            rotation: f64,
            scale: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_text_mask(
            model: crate::read_only_model::ReadOnly,
            bytes: *const u8,
            nb: usize,
            on: u32,
            fill: u32,
            rgb: *const u8,
            margin: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_annotation_info(
            model: crate::read_only_model::ReadOnly,
            bytes: *const u8,
            nb: usize,
            units: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_new_model() -> *mut c_void;
        pub fn nhd_open(path: *const c_char, error: *mut *mut c_char) -> *mut c_void;
        pub fn nhd_close(model: *mut c_void);
        pub fn nhd_export(
            model: crate::read_only_model::ReadOnly,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_dim_style_v1(
            model: crate::read_only_model::ReadOnly,
            id16: *const u8,
            scale: f64,
            unit: u32,
            as16: *const u8,
            name: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_write_styles_fixture(
            path: *const c_char,
            inches: c_int,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn nhd_testing_dim_style(
            path: *const c_char,
            name: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_write_layout_fixture(
            path: *const c_char,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn nhd_testing_view_table(
            path: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_object_archive(
            model: crate::read_only_model::ReadOnly,
            id: *const u8,
            attributes: c_int,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_default_attributes(size: *mut usize, error: *mut *mut c_char) -> *mut u8;
        pub fn nhd_archive_versions(v3dm: *mut u32, von: *mut u32);
        pub fn nhd_clip_component(
            kind: u32,
            plan: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_clip_read(
            bytes: *const u8,
            n: usize,
            v3dm: c_int,
            von: u32,
            kind: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_geometry_validity(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_data_raw(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_geometry_what(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_geometry_info(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_geometry_set_user_string(
            bytes: *const u8,
            n: usize,
            key: *const c_char,
            value: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_flip(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_face_params(
            bytes: *const u8,
            n: usize,
            ops: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_faces_v1(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_pieces_v1(
            bytes: *const u8,
            n: usize,
            piece: *const u32,
            faces: usize,
            pieces: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_turn_faces_v1(
            bytes: *const u8,
            n: usize,
            turn: *const u8,
            faces: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_curve_nhc(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_set_faces_v1(
            bytes: *const u8,
            n: usize,
            faces: *const u32,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_move_vertices_v1(
            bytes: *const u8,
            n: usize,
            points: *const f64,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_rebuild_normals_v1(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_colors_v1(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_set_colors_v1(
            bytes: *const u8,
            n: usize,
            rgb: *const u8,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_rebuild_v1(
            bytes: *const u8,
            n: usize,
            keep: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_subd_is_solid_v1(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_remove_face_colors_v1(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_add_vertex_v1(
            bytes: *const u8,
            n: usize,
            corners: *const u32,
            weights: *const f64,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_add_inner_vertices_v1(
            bytes: *const u8,
            n: usize,
            corners: *const u32,
            shares: *const f64,
            points: *const f64,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_copy_vertices_v1(
            bytes: *const u8,
            n: usize,
            sources: *const u32,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_mesh_set_normals(
            bytes: *const u8,
            n: usize,
            normals: *const f64,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_mesh_single(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_add_triangles_v1(
            bytes: *const u8,
            n: usize,
            vertices: usize,
            triangles: *const u32,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_nhf(
            bytes: *const u8,
            n: usize,
            topo: i32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_signed_volume(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_opennurbs_version() -> i32;
        pub fn nhd_geometry_transform(
            bytes: *const u8,
            n: usize,
            m16: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_nurbs_curve(
            dim: c_int,
            rational: c_int,
            order: c_int,
            count: c_int,
            cv: *const f64,
            knots: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_nurbs_surface(
            rational: c_int,
            order_u: c_int,
            order_v: c_int,
            count_u: c_int,
            count_v: c_int,
            cv: *const f64,
            knots_u: *const f64,
            knots_v: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_save(
            model: crate::read_only_model::ReadOnly,
            plan: *const u8,
            n: usize,
            path: *const c_char,
            file: *const c_char,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn nhd_testing_write_limit(bytes: usize);
        pub fn nhd_testing_save_bytes(
            model: crate::read_only_model::ReadOnly,
            plan: *const u8,
            n: usize,
            path: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_records(
            path: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_shrink_surfaces_v1(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_shrink_to_edge_v1(
            bytes: *const u8,
            n: usize,
            directions: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_extend_surfaces(
            bytes: *const u8,
            n: usize,
            by: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_cylinder(
            radius: f64,
            height: f64,
            t0: f64,
            t1: f64,
            transposed: c_int,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_mesh_with_normals(
            bytes: *const u8,
            n: usize,
            outline: *const u32,
            corners: u32,
            faces: *const u32,
            count: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_set_face_colors(
            bytes: *const u8,
            n: usize,
            colors: *const u32,
            count: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_subd(
            bytes: *const u8,
            n: usize,
            red: c_int,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_face_colors(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_mesh_painted(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_mesh_paint(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_mesh_normals(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_write_fixture(path: *const c_char, error: *mut *mut c_char) -> c_int;
        pub fn nhd_unit_scale(from: u32, to: u32) -> f64;
        pub fn nhd_local_stamp(secs: i64, out: *mut c_char) -> c_int;
        pub fn nhd_write_audit_fixture(path: *const c_char, error: *mut *mut c_char) -> c_int;
        pub fn nhd_write_nested_fixture(
            path: *const c_char,
            levels: c_int,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn nhd_reads_nested_xml(levels: c_int) -> c_int;
        pub fn nhd_write_structures_fixture(path: *const c_char, error: *mut *mut c_char) -> c_int;
        pub fn nhd_write_linetype_fixture(
            path: *const c_char,
            units: u32,
            model_distances: c_int,
            scale: f64,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn nhd_write_centermark_fixture(path: *const c_char, error: *mut *mut c_char) -> c_int;
        pub fn nhd_write_purge_fixture(path: *const c_char, error: *mut *mut c_char) -> c_int;
        pub fn nhd_annotation_bundle_extract(
            archive: *const u8,
            size_in: usize,
            ids: *const u8,
            count: usize,
            status: *mut c_int,
            offender: *mut u8,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_annotation_bundle_check(
            plan: *const u8,
            size_in: usize,
            status: *mut c_int,
            offender: *mut u8,
            error: *mut *mut c_char,
        );
        pub fn nhd_annotation_bundle_replace(
            archive: *const u8,
            size_in: usize,
            plan: *const u8,
            plan_size: usize,
            status: *mut c_int,
            offender: *mut u8,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_write_bundle_fixture(
            path: *const c_char,
            which: c_int,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn nhd_testing_bundle_in_words(
            path: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_fix_checksums(
            archive: *const u8,
            size_in: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_reference_resave(
            src: *const c_char,
            dst: *const c_char,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn nhd_display(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_special_make(
            kind: u32,
            base: *const u8,
            nb: usize,
            rec: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_polycurve_leaves(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_poly_curve(
            curves: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_point(
            xyz: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_point_cloud(
            xyz: *const f64,
            n: usize,
            rgb: *const u8,
            normals: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_point_cloud_parts(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_point_parts(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_box(
            corners: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_surface_brep(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_surface_grid_v1(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_surface_snapshot(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_planar_face(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_from_description(
            text: *const c_char,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_instance(
            id16: *const u8,
            m16: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_dxf_curve(
            kind: c_int,
            v: *const f64,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_curve_dxf(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_face_counts(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_split_quads_v1(
            bytes: *const u8,
            n: usize,
            cuts: *const u32,
            count: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_mesh_ngons_v1(
            bytes: *const u8,
            n: usize,
            mode: u32,
            tolerance: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_mesh_parts(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_mesh(
            verts: *const f64,
            nv: u32,
            faces: *const u32,
            nf: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_mesh_proxy(
            verts: *const f64,
            nv: u32,
            tris: *const u32,
            nt: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_extrusion(
            bytes: *const u8,
            n: usize,
            height: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
    }
}

#[cfg(has_opennurbs)]
mod imp {
    use super::sys;
    use super::ReadOnly;
    use crate::Error;
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::path::Path;

    fn cpath(path: &Path) -> Result<CString, Error> {
        CString::new(
            path.to_str()
                .ok_or_else(|| Error::new("path is not UTF-8"))?,
        )
        .map_err(|_| Error::new("path holds a NUL byte"))
    }
    fn cstr(s: &str) -> Result<CString, Error> {
        CString::new(s).map_err(|_| Error::new("text holds a NUL byte"))
    }
    unsafe fn take_error(error: *mut c_char) -> Error {
        if error.is_null() {
            return Error::new("native failure without a message");
        }
        let text = CStr::from_ptr(error).to_string_lossy().into_owned();
        sys::nhd_free(error.cast());
        Error::new(text)
    }
    unsafe fn take(buffer: *mut u8, size: usize, error: *mut c_char) -> Result<Vec<u8>, Error> {
        if buffer.is_null() {
            return Err(take_error(error));
        }
        let out = std::slice::from_raw_parts(buffer, size).to_vec();
        sys::nhd_free(buffer.cast());
        Ok(out)
    }
    /// openNURBS keeps process-wide state that is not thread-safe (MEASURED: the managed
    /// font list, ON_ManagedFonts, was corrupted by parallel reads and crashed at exit),
    /// so every call into it is serialised. A background save holds the lock only for its
    /// own write.
    static OPENNURBS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    pub fn locked<T>(f: impl FnOnce() -> T) -> T {
        WAITING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _g = OPENNURBS.lock().unwrap_or_else(|e| e.into_inner());
        WAITING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        f()
    }
    /// How many calls wait for the lock of [`locked`] (tests).
    static WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    pub fn waiting() -> usize {
        WAITING.load(std::sync::atomic::Ordering::SeqCst)
    }
    macro_rules! call {
        ($f:ident($($a:expr),*)) => {{
            let mut size = 0usize;
            let mut error: *mut c_char = std::ptr::null_mut();
            locked(|| unsafe { take(sys::$f($($a,)* &mut size, &mut error), size, error) })
        }};
    }

    pub struct Model(*mut c_void);
    // SAFETY: the pointer never leaves this type except as a ReadOnly handle (C++ const
    // access; see read_only_model), and only Drop (nhd_close) uses it mutably, so the
    // opened model may be shared with a background save (Document::narwhal_snapshot).
    unsafe impl Send for Model {}
    unsafe impl Sync for Model {}
    impl Drop for Model {
        fn drop(&mut self) {
            locked(|| unsafe { sys::nhd_close(self.0) })
        }
    }
    impl Model {
        pub fn new() -> Result<Self, Error> {
            Ok(Self(locked(|| unsafe { sys::nhd_new_model() })))
        }
        pub fn open(path: &Path) -> Result<Self, Error> {
            let p = cpath(path)?;
            let mut error: *mut c_char = std::ptr::null_mut();
            let m = locked(|| unsafe { sys::nhd_open(p.as_ptr(), &mut error) });
            if m.is_null() {
                return Err(unsafe { take_error(error) });
            }
            Ok(Self(m))
        }
        fn read(&self) -> ReadOnly {
            ReadOnly::new(self.0)
        }
        pub fn export(&self) -> Result<Vec<u8>, Error> {
            call!(nhd_export(self.read()))
        }
        /// Style `id` scaled into `unit`, as style `new_id` named `name` (hostdoc.cpp).
        pub fn dim_style(
            &self,
            id: &[u8; 16],
            (scale, unit): (f64, u32),
            new_id: &[u8; 16],
            name: &str,
        ) -> Result<Vec<u8>, Error> {
            let name = cstr(name)?;
            call!(nhd_dim_style_v1(
                self.read(),
                id.as_ptr(),
                scale,
                unit,
                new_id.as_ptr(),
                name.as_ptr()
            ))
        }
        pub fn object_archive(&self, id: &[u8; 16], attributes: bool) -> Result<Vec<u8>, Error> {
            call!(nhd_object_archive(
                self.read(),
                id.as_ptr(),
                attributes as i32
            ))
        }
        pub fn build_hatch(
            &self,
            plan: &[u8],
            pattern: &[u8; 16],
            rotation: f64,
            scale: f64,
            tolerance: f64,
        ) -> Result<Vec<u8>, Error> {
            call!(nhd_build_hatch(
                self.read(),
                plan.as_ptr(),
                plan.len(),
                pattern.as_ptr(),
                rotation,
                scale,
                tolerance
            ))
        }
        pub fn edit_hatch(
            &self,
            bytes: &[u8],
            pattern: &[u8; 16],
            rotation: f64,
            scale: f64,
        ) -> Result<Vec<u8>, Error> {
            call!(nhd_edit_hatch(
                self.read(),
                bytes.as_ptr(),
                bytes.len(),
                pattern.as_ptr(),
                rotation,
                scale
            ))
        }
        /// `color` None: the view's background.
        pub fn text_mask(
            &self,
            bytes: &[u8],
            on: bool,
            color: Option<[u8; 3]>,
            margin: f64,
        ) -> Result<Vec<u8>, Error> {
            let rgb = color.unwrap_or_default();
            call!(nhd_text_mask(
                self.read(),
                bytes.as_ptr(),
                bytes.len(),
                on.into(),
                color.is_some().into(),
                rgb.as_ptr(),
                margin
            ))
        }
        pub fn annotation_info(&self, bytes: &[u8], units: u32) -> Result<Vec<u8>, Error> {
            call!(nhd_annotation_info(
                self.read(),
                bytes.as_ptr(),
                bytes.len(),
                units
            ))
        }
        pub fn testing_save_bytes(&self, plan: &[u8], path: &Path) -> Result<Vec<u8>, Error> {
            let p = cpath(path)?;
            call!(nhd_testing_save_bytes(
                self.read(),
                plan.as_ptr(),
                plan.len(),
                p.as_ptr()
            ))
        }
        /// The file `path`, written to `file`: the same, or a temporary one beside it.
        pub fn save(&self, plan: &[u8], path: &Path, file: &Path) -> Result<(), Error> {
            let (p, f) = (cpath(path)?, cpath(file)?);
            let mut error: *mut c_char = std::ptr::null_mut();
            match locked(|| unsafe {
                sys::nhd_save(
                    self.read(),
                    plan.as_ptr(),
                    plan.len(),
                    p.as_ptr(),
                    f.as_ptr(),
                    &mut error,
                )
            }) {
                0 => Ok(()),
                _ => Err(unsafe { take_error(error) }),
            }
        }
    }
    pub fn testing_write_limit(bytes: usize) {
        unsafe { sys::nhd_testing_write_limit(bytes) }
    }
    /// `style`: (id, text height, arrow size); `plane`: origin, x axis, y axis.
    pub fn build_text(
        style: (&[u8; 16], f64, f64),
        plane: &[f64; 9],
        text: &str,
        height: f64,
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_build_text(
            style.0.as_ptr(),
            style.1,
            style.2,
            plane.as_ptr(),
            text.as_ptr().cast(),
            text.len(),
            height
        ))
    }
    pub fn build_text_dot(point: &[f64; 3], text: &str) -> Result<Vec<u8>, Error> {
        call!(nhd_build_text_dot_v1(
            point.as_ptr(),
            text.as_ptr().cast(),
            text.len()
        ))
    }
    pub fn build_leader(
        style: (&[u8; 16], f64, f64),
        plane: &[f64; 9],
        points: &[[f64; 3]],
        text: &str,
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_build_leader(
            style.0.as_ptr(),
            style.1,
            style.2,
            plane.as_ptr(),
            points.as_ptr().cast(),
            points.len() as u32,
            text.as_ptr().cast(),
            text.len()
        ))
    }
    pub fn build_dimension(
        style: (&[u8; 16], f64, f64),
        plane: &[f64; 9],
        kind: u32,
        points: &[[f64; 3]; 4],
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_build_dimension(
            style.0.as_ptr(),
            style.1,
            style.2,
            plane.as_ptr(),
            kind,
            points.as_ptr().cast()
        ))
    }
    pub fn edit_text(bytes: &[u8], style: (f64, f64), text: &str) -> Result<Vec<u8>, Error> {
        call!(nhd_edit_text(
            bytes.as_ptr(),
            bytes.len(),
            style.0,
            style.1,
            text.as_ptr().cast(),
            text.len()
        ))
    }
    /// MatchAnnotation: the annotation on `style` (id, text height, arrow size) with its
    /// own text height `height` (0: the style's).
    pub fn match_annotation(
        bytes: &[u8],
        style: (&[u8; 16], f64, f64),
        height: f64,
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_match_annotation(
            bytes.as_ptr(),
            bytes.len(),
            style.0.as_ptr(),
            style.1,
            style.2,
            height
        ))
    }
    /// A dimension's text back at its default point (`None`) or at a plane point.
    pub fn dim_text_point(bytes: &[u8], at: Option<[f64; 2]>) -> Result<Vec<u8>, Error> {
        let (mode, [x, y]) = at.map_or((0, [0.0, 0.0]), |p| (1, p));
        call!(nhd_dim_text_point(bytes.as_ptr(), bytes.len(), mode, x, y))
    }
    /// A dimension's text state: uses its default point, and the text point.
    pub fn dim_text_state(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_dim_text_state(bytes.as_ptr(), bytes.len()))
    }
    /// A hatch archive with its pattern base point at world point `p` (projected to the
    /// hatch plane by openNURBS `ON_Hatch::SetBasePoint`).
    pub fn hatch_base(bytes: &[u8], p: [f64; 3]) -> Result<Vec<u8>, Error> {
        call!(nhd_hatch_base_v1(
            bytes.as_ptr(),
            bytes.len(),
            p[0],
            p[1],
            p[2]
        ))
    }
    pub fn set_model_scale(bytes: &[u8], style: (f64, f64), scale: f64) -> Result<Vec<u8>, Error> {
        call!(nhd_set_model_scale_v1(
            bytes.as_ptr(),
            bytes.len(),
            style.0,
            style.1,
            scale
        ))
    }
    pub fn set_text_height(bytes: &[u8], style: (f64, f64), height: f64) -> Result<Vec<u8>, Error> {
        call!(nhd_set_text_height_v1(
            bytes.as_ptr(),
            bytes.len(),
            style.0,
            style.1,
            height
        ))
    }
    pub fn default_attributes() -> Result<Vec<u8>, Error> {
        call!(nhd_default_attributes())
    }
    /// The (3dm, openNURBS) versions every object archive of this crate is written with.
    pub fn archive_versions() -> Result<(u32, u32), Error> {
        let (mut a, mut b) = (0u32, 0u32);
        locked(|| unsafe { sys::nhd_archive_versions(&mut a, &mut b) });
        Ok((a, b))
    }
    /// A layer (0) / group (1) / material (2) record archive from host fields.
    pub fn clip_component(kind: u32, plan: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_clip_component(kind, plan.as_ptr(), plan.len()))
    }
    /// Reads a record archive written with versions `v3dm`/`von` (see hostdoc.cpp).
    pub fn clip_read(bytes: &[u8], v3dm: i32, von: u32, kind: u32) -> Result<Vec<u8>, Error> {
        call!(nhd_clip_read(bytes.as_ptr(), bytes.len(), v3dm, von, kind))
    }
    /// `YYYYmmdd-HHMMSS` of Unix time `secs` in local time.
    pub fn local_stamp(secs: i64) -> Result<String, Error> {
        let mut out = [0 as c_char; 16];
        if locked(|| unsafe { sys::nhd_local_stamp(secs, out.as_mut_ptr()) }) != 0 {
            return Err(Error::new("the local time cannot be formatted"));
        }
        Ok(unsafe { CStr::from_ptr(out.as_ptr()) }
            .to_string_lossy()
            .into_owned())
    }
    pub fn geometry_validity(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_geometry_validity(bytes.as_ptr(), bytes.len()))
    }
    /// A brep's or extrusion's raw edges, faces and loops (`nhd_brep_data_raw`).
    pub fn brep_data_raw(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_data_raw(bytes.as_ptr(), bytes.len()))
    }
    pub fn geometry_what(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_geometry_what(bytes.as_ptr(), bytes.len()))
    }
    pub fn geometry_info(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_geometry_info(bytes.as_ptr(), bytes.len()))
    }
    pub fn set_user_string(bytes: &[u8], key: &str, value: Option<&str>) -> Result<Vec<u8>, Error> {
        let k = cstr(key)?;
        let v = value.map(cstr).transpose()?;
        let vp = v.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        call!(nhd_geometry_set_user_string(
            bytes.as_ptr(),
            bytes.len(),
            k.as_ptr(),
            vp
        ))
    }
    pub fn flip(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_flip(bytes.as_ptr(), bytes.len()))
    }
    pub fn brep_face_params(bytes: &[u8], ops: u32) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_face_params(bytes.as_ptr(), bytes.len(), ops))
    }
    pub fn mesh_faces(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_faces_v1(bytes.as_ptr(), bytes.len()))
    }
    pub fn mesh_pieces(bytes: &[u8], piece: &[u32], pieces: u32) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_pieces_v1(
            bytes.as_ptr(),
            bytes.len(),
            piece.as_ptr(),
            piece.len(),
            pieces
        ))
    }
    pub fn mesh_turn_faces(bytes: &[u8], turn: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_turn_faces_v1(
            bytes.as_ptr(),
            bytes.len(),
            turn.as_ptr(),
            turn.len()
        ))
    }
    pub fn nhf(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_nhf(bytes.as_ptr(), bytes.len(), 0))
    }
    /// A curve or points as "NHC1" for geometry_core's exact edge/wire/vertex build.
    pub fn nhc(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_curve_nhc(bytes.as_ptr(), bytes.len()))
    }
    pub fn mesh_set_faces(bytes: &[u8], faces: &[[u32; 4]]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_set_faces_v1(
            bytes.as_ptr(),
            bytes.len(),
            faces.as_ptr().cast(),
            faces.len()
        ))
    }
    pub fn mesh_move_vertices(bytes: &[u8], points: &[[f64; 3]]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_move_vertices_v1(
            bytes.as_ptr(),
            bytes.len(),
            points.as_ptr().cast(),
            points.len()
        ))
    }
    pub fn mesh_rebuild_normals(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_rebuild_normals_v1(bytes.as_ptr(), bytes.len()))
    }
    pub fn mesh_colors(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_colors_v1(bytes.as_ptr(), bytes.len()))
    }
    pub fn mesh_set_colors(bytes: &[u8], rgb: &[[u8; 3]]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_set_colors_v1(
            bytes.as_ptr(),
            bytes.len(),
            rgb.as_ptr().cast(),
            rgb.len()
        ))
    }
    pub fn subd_is_solid(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_subd_is_solid_v1(bytes.as_ptr(), bytes.len()))
    }
    pub fn remove_face_colors(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_remove_face_colors_v1(bytes.as_ptr(), bytes.len()))
    }
    pub fn mesh_rebuild(bytes: &[u8], keep: u32) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_rebuild_v1(bytes.as_ptr(), bytes.len(), keep))
    }
    /// `corners` with their weights: two or three.
    pub fn mesh_add_vertex(bytes: &[u8], corners: &[(u32, f64)]) -> Result<Vec<u8>, Error> {
        let (at, w): (Vec<u32>, Vec<f64>) = corners.iter().copied().unzip();
        call!(nhd_mesh_add_vertex_v1(
            bytes.as_ptr(),
            bytes.len(),
            at.as_ptr(),
            w.as_ptr(),
            at.len()
        ))
    }
    /// `corners`, `shares` and `points` hold one entry per new vertex.
    pub fn mesh_add_inner_vertices(
        bytes: &[u8],
        corners: &[[u32; 3]],
        shares: &[[f64; 3]],
        points: &[[f64; 3]],
    ) -> Result<Vec<u8>, Error> {
        if shares.len() != corners.len() || points.len() != corners.len() {
            return Err(Error::new("three lists of one length are needed"));
        }
        call!(nhd_mesh_add_inner_vertices_v1(
            bytes.as_ptr(),
            bytes.len(),
            corners.as_ptr().cast(),
            shares.as_ptr().cast(),
            points.as_ptr().cast(),
            corners.len()
        ))
    }
    pub fn mesh_copy_vertices(bytes: &[u8], sources: &[u32]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_copy_vertices_v1(
            bytes.as_ptr(),
            bytes.len(),
            sources.as_ptr(),
            sources.len()
        ))
    }
    pub fn testing_mesh_set_normals(bytes: &[u8], normals: &[[f64; 3]]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_mesh_set_normals(
            bytes.as_ptr(),
            bytes.len(),
            normals.as_ptr().cast(),
            normals.len()
        ))
    }
    pub fn testing_mesh_single(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_mesh_single(bytes.as_ptr(), bytes.len()))
    }
    pub fn mesh_add_triangles(
        bytes: &[u8],
        vertices: usize,
        triangles: &[[u32; 3]],
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_add_triangles_v1(
            bytes.as_ptr(),
            bytes.len(),
            vertices,
            triangles.as_ptr().cast(),
            triangles.len()
        ))
    }
    /// The brep with its topology ("NHF2") for geometry_core's exact export build.
    pub fn nhf_topology(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_nhf(bytes.as_ptr(), bytes.len(), 1))
    }
    pub fn signed_volume(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_signed_volume(bytes.as_ptr(), bytes.len()))
    }
    pub fn opennurbs_version() -> Result<i32, Error> {
        // SAFETY: no arguments; returns a constant.
        Ok(unsafe { sys::nhd_opennurbs_version() })
    }
    pub fn transform(bytes: &[u8], m: &[f64; 16]) -> Result<Vec<u8>, Error> {
        call!(nhd_geometry_transform(
            bytes.as_ptr(),
            bytes.len(),
            m.as_ptr()
        ))
    }
    pub fn nurbs_curve(
        dim: i32,
        rational: bool,
        order: i32,
        count: i32,
        cv: &[f64],
        knots: &[f64],
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_nurbs_curve(
            dim,
            rational as i32,
            order,
            count,
            cv.as_ptr(),
            knots.as_ptr()
        ))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn nurbs_surface(
        rational: bool,
        order: [i32; 2],
        count: [i32; 2],
        cv: &[f64],
        ku: &[f64],
        kv: &[f64],
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_nurbs_surface(
            rational as i32,
            order[0],
            order[1],
            count[0],
            count[1],
            cv.as_ptr(),
            ku.as_ptr(),
            kv.as_ptr()
        ))
    }
    pub fn display(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_display(bytes.as_ptr(), bytes.len()))
    }
    pub fn special_make(kind: u32, base: &[u8], rec: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_special_make(
            kind,
            base.as_ptr(),
            base.len(),
            rec.as_ptr(),
            rec.len()
        ))
    }
    pub fn polycurve_leaves(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_polycurve_leaves(bytes.as_ptr(), bytes.len()))
    }
    pub fn build_poly_curve(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_poly_curve(bytes.as_ptr(), bytes.len()))
    }
    pub fn build_point(p: &[f64; 3]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_point(p.as_ptr()))
    }
    pub fn build_point_cloud(
        xyz: &[f64],
        rgb: Option<&[u8]>,
        normals: Option<&[f64]>,
    ) -> Result<Vec<u8>, Error> {
        let rgb = rgb.map_or(std::ptr::null(), |c| c.as_ptr());
        let nrm = normals.map_or(std::ptr::null(), |c| c.as_ptr());
        call!(nhd_build_point_cloud(xyz.as_ptr(), xyz.len() / 3, rgb, nrm))
    }
    pub fn point_cloud_parts(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_point_cloud_parts(bytes.as_ptr(), bytes.len()))
    }
    pub fn mesh_point_parts(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_point_parts(bytes.as_ptr(), bytes.len()))
    }
    pub fn build_box(c: &[f64; 24]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_box(c.as_ptr()))
    }
    pub fn build_surface_brep(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_surface_brep(bytes.as_ptr(), bytes.len()))
    }
    pub fn build_surface_grid(plan: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_surface_grid_v1(plan.as_ptr(), plan.len()))
    }
    pub fn brep_shrink_surfaces(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_shrink_surfaces_v1(bytes.as_ptr(), bytes.len()))
    }
    pub fn brep_shrink_to_edge(bytes: &[u8], directions: u32) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_shrink_to_edge_v1(
            bytes.as_ptr(),
            bytes.len(),
            directions
        ))
    }
    pub fn testing_extend_surfaces(bytes: &[u8], by: f64) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_extend_surfaces(bytes.as_ptr(), bytes.len(), by))
    }
    pub fn surface_snapshot(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_surface_snapshot(bytes.as_ptr(), bytes.len()))
    }
    pub fn build_planar_face(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_planar_face(bytes.as_ptr(), bytes.len()))
    }
    pub fn brep_from_description(text: &str) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_from_description(text.as_ptr().cast(), text.len()))
    }
    pub fn unit_scale(from: u32, to: u32) -> f64 {
        locked(|| unsafe { sys::nhd_unit_scale(from, to) })
    }
    pub fn build_instance(id: &[u8; 16], m: &[f64; 16]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_instance(id.as_ptr(), m.as_ptr()))
    }
    /// A document MESH object (`bridge.mesh_from_triangles`): `faces` are 4 indices each,
    /// the last equal to the third for a triangle.
    pub fn mesh_face_counts(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_face_counts(bytes.as_ptr(), bytes.len()))
    }
    pub fn mesh_split_quads(bytes: &[u8], cuts: &[[u32; 7]]) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_split_quads_v1(
            bytes.as_ptr(),
            bytes.len(),
            cuts.as_ptr().cast(),
            cuts.len()
        ))
    }
    /// AddNgonsToMesh / DeleteMeshNgons: `mode` 0 removes every n-gon, 1 adds planar ones.
    pub fn mesh_ngons(bytes: &[u8], mode: u32, tolerance: f64) -> Result<Vec<u8>, Error> {
        call!(nhd_mesh_ngons_v1(
            bytes.as_ptr(),
            bytes.len(),
            mode,
            tolerance
        ))
    }
    pub fn testing_mesh_parts(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_mesh_parts(bytes.as_ptr(), bytes.len()))
    }
    pub fn curve_dxf(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_curve_dxf(bytes.as_ptr(), bytes.len()))
    }
    pub fn build_dxf_curve(kind: i32, v: &[f64]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_dxf_curve(kind, v.as_ptr(), v.len()))
    }
    pub fn build_mesh(verts: &[f64], faces: &[u32]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_mesh(
            verts.as_ptr(),
            (verts.len() / 3) as u32,
            faces.as_ptr(),
            (faces.len() / 4) as u32
        ))
    }
    pub fn build_mesh_proxy(verts: &[f64], tris: &[u32]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_mesh_proxy(
            verts.as_ptr(),
            (verts.len() / 3) as u32,
            tris.as_ptr(),
            (tris.len() / 3) as u32
        ))
    }
    pub fn build_extrusion(bytes: &[u8], height: f64) -> Result<Vec<u8>, Error> {
        call!(nhd_build_extrusion(bytes.as_ptr(), bytes.len(), height))
    }
    pub fn records(path: &Path) -> Result<Vec<u8>, Error> {
        let p = cpath(path)?;
        call!(nhd_records(p.as_ptr()))
    }
    pub fn testing_cylinder(
        radius: f64,
        height: f64,
        t: [f64; 2],
        transposed: bool,
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_cylinder(
            radius,
            height,
            t[0],
            t[1],
            transposed as std::os::raw::c_int
        ))
    }
    pub fn testing_mesh_with_normals(
        bytes: &[u8],
        outline: &[u32],
        faces: &[u32],
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_mesh_with_normals(
            bytes.as_ptr(),
            bytes.len(),
            outline.as_ptr(),
            outline.len() as u32,
            faces.as_ptr(),
            faces.len() as u32
        ))
    }
    pub fn testing_set_face_colors(bytes: &[u8], colors: &[u32]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_set_face_colors(
            bytes.as_ptr(),
            bytes.len(),
            colors.as_ptr(),
            colors.len() as u32
        ))
    }
    pub fn testing_subd(mesh: &[u8], red: bool) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_subd(mesh.as_ptr(), mesh.len(), red.into()))
    }
    pub fn testing_face_colors(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_face_colors(bytes.as_ptr(), bytes.len()))
    }
    pub fn testing_mesh_painted(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_mesh_painted(bytes.as_ptr(), bytes.len()))
    }
    pub fn testing_mesh_paint(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_mesh_paint(bytes.as_ptr(), bytes.len()))
    }
    pub fn testing_mesh_normals(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_mesh_normals(bytes.as_ptr(), bytes.len()))
    }
    pub fn write_fixture(path: &Path) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match locked(|| unsafe { sys::nhd_write_fixture(p.as_ptr(), &mut error) }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn write_nested_fixture(path: &Path, levels: u16) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        let levels = i32::from(levels);
        match locked(|| unsafe { sys::nhd_write_nested_fixture(p.as_ptr(), levels, &mut error) }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn reads_nested_xml(levels: u16) -> Result<bool, Error> {
        Ok(locked(|| unsafe { sys::nhd_reads_nested_xml(i32::from(levels)) }) == 1)
    }
    pub fn write_audit_fixture(path: &Path) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match locked(|| unsafe { sys::nhd_write_audit_fixture(p.as_ptr(), &mut error) }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn reference_resave(src: &Path, dst: &Path) -> Result<(), Error> {
        let (s, d) = (cpath(src)?, cpath(dst)?);
        let mut error: *mut c_char = std::ptr::null_mut();
        match locked(|| unsafe { sys::nhd_reference_resave(s.as_ptr(), d.as_ptr(), &mut error) }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn write_styles_fixture(path: &Path, inches: bool) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        let inches = i32::from(inches);
        match locked(|| unsafe {
            sys::nhd_testing_write_styles_fixture(p.as_ptr(), inches, &mut error)
        }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    /// A refusal of cpp/annotation_bundle.inc: its status, the annotation it names (nil when
    /// it names none) and its words.
    pub type BundleRefusal = (i32, [u8; 16], String);
    type BundleOut<'a> = (
        &'a mut i32,
        &'a mut [u8; 16],
        &'a mut usize,
        &'a mut *mut c_char,
    );
    fn bundle_call(f: impl FnOnce(BundleOut) -> *mut u8) -> Result<Vec<u8>, BundleRefusal> {
        let (mut status, mut offender, mut size) = (0, [0u8; 16], 0usize);
        let mut error: *mut c_char = std::ptr::null_mut();
        let buffer = locked(|| f((&mut status, &mut offender, &mut size, &mut error)));
        if status != 0 {
            return Err((status, offender, unsafe { take_error(error) }.to_string()));
        }
        if buffer.is_null() {
            return Ok(Vec::new()); // a check gives nothing back
        }
        unsafe { take(buffer, size, error) }.map_err(|e| (7, offender, e.to_string()))
    }
    pub fn annotation_bundle_extract(
        archive: &[u8],
        ids: &[[u8; 16]],
    ) -> Result<Vec<u8>, BundleRefusal> {
        bundle_call(|(status, offender, size, error)| unsafe {
            sys::nhd_annotation_bundle_extract(
                archive.as_ptr(),
                archive.len(),
                ids.as_ptr().cast(),
                ids.len(),
                status,
                offender.as_mut_ptr(),
                size,
                error,
            )
        })
    }
    pub fn annotation_bundle_check(plan: &[u8]) -> Result<(), BundleRefusal> {
        bundle_call(|(status, offender, _, error)| unsafe {
            sys::nhd_annotation_bundle_check(
                plan.as_ptr(),
                plan.len(),
                status,
                offender.as_mut_ptr(),
                error,
            );
            std::ptr::null_mut()
        })
        .map(|_| ())
    }
    pub fn annotation_bundle_replace(
        archive: &[u8],
        plan: &[u8],
    ) -> Result<Vec<u8>, BundleRefusal> {
        bundle_call(|(status, offender, size, error)| unsafe {
            sys::nhd_annotation_bundle_replace(
                archive.as_ptr(),
                archive.len(),
                plan.as_ptr(),
                plan.len(),
                status,
                offender.as_mut_ptr(),
                size,
                error,
            )
        })
    }
    pub fn write_bundle_fixture(path: &Path, which: i32) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match locked(|| unsafe {
            sys::nhd_testing_write_bundle_fixture(p.as_ptr(), which, &mut error)
        }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn bundle_in_words(path: &Path) -> Result<Vec<u8>, Error> {
        let p = cpath(path)?;
        call!(nhd_testing_bundle_in_words(p.as_ptr()))
    }
    pub fn fix_checksums(archive: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_fix_checksums(archive.as_ptr(), archive.len()))
    }
    pub fn write_purge_fixture(path: &Path) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match locked(|| unsafe { sys::nhd_write_purge_fixture(p.as_ptr(), &mut error) }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn dim_style_in_words(path: &Path, name: &str) -> Result<Vec<u8>, Error> {
        let (p, name) = (cpath(path)?, cstr(name)?);
        call!(nhd_testing_dim_style(p.as_ptr(), name.as_ptr()))
    }
    pub fn write_layout_fixture(path: &Path) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match locked(|| unsafe { sys::nhd_testing_write_layout_fixture(p.as_ptr(), &mut error) }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn view_table(path: &Path) -> Result<Vec<u8>, Error> {
        let p = cpath(path)?;
        call!(nhd_testing_view_table(p.as_ptr()))
    }
    pub fn write_structures_fixture(path: &Path) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match locked(|| unsafe { sys::nhd_write_structures_fixture(p.as_ptr(), &mut error) }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn write_linetype_fixture(
        path: &Path,
        units: u32,
        model_distances: bool,
        scale: f64,
    ) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        let md = std::ffi::c_int::from(model_distances);
        match locked(|| unsafe {
            sys::nhd_write_linetype_fixture(p.as_ptr(), units, md, scale, &mut error)
        }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn write_centermark_fixture(path: &Path) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match locked(|| unsafe { sys::nhd_write_centermark_fixture(p.as_ptr(), &mut error) }) {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
}

#[cfg(not(has_opennurbs))]
mod imp {
    pub fn locked<T>(f: impl FnOnce() -> T) -> T {
        f()
    }
    pub fn waiting() -> usize {
        0
    }
    use super::NOT_BUILT;
    use crate::Error;
    use std::path::Path;
    pub struct Model;
    fn no<T>() -> Result<T, Error> {
        Err(Error::new(NOT_BUILT))
    }
    impl Model {
        pub fn new() -> Result<Self, Error> {
            no()
        }
        pub fn open(_: &Path) -> Result<Self, Error> {
            no()
        }
        pub fn export(&self) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn dim_style(
            &self,
            _: &[u8; 16],
            _: (f64, u32),
            _: &[u8; 16],
            _: &str,
        ) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn object_archive(&self, _: &[u8; 16], _: bool) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn save(&self, _: &[u8], _: &Path, _: &Path) -> Result<(), Error> {
            no()
        }
        pub fn testing_save_bytes(&self, _: &[u8], _: &Path) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn build_hatch(
            &self,
            _: &[u8],
            _: &[u8; 16],
            _: f64,
            _: f64,
            _: f64,
        ) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn edit_hatch(&self, _: &[u8], _: &[u8; 16], _: f64, _: f64) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn text_mask(
            &self,
            _: &[u8],
            _: bool,
            _: Option<[u8; 3]>,
            _: f64,
        ) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn annotation_info(&self, _: &[u8], _: u32) -> Result<Vec<u8>, Error> {
            no()
        }
    }
    pub fn default_attributes() -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn archive_versions() -> Result<(u32, u32), Error> {
        no()
    }
    pub fn clip_component(_: u32, _: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn clip_read(_: &[u8], _: i32, _: u32, _: u32) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_text(
        _: (&[u8; 16], f64, f64),
        _: &[f64; 9],
        _: &str,
        _: f64,
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_text_dot(_: &[f64; 3], _: &str) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_leader(
        _: (&[u8; 16], f64, f64),
        _: &[f64; 9],
        _: &[[f64; 3]],
        _: &str,
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_dimension(
        _: (&[u8; 16], f64, f64),
        _: &[f64; 9],
        _: u32,
        _: &[[f64; 3]; 4],
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn edit_text(_: &[u8], _: (f64, f64), _: &str) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn match_annotation(_: &[u8], _: (&[u8; 16], f64, f64), _: f64) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn dim_text_point(_: &[u8], _: Option<[f64; 2]>) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn dim_text_state(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn set_text_height(_: &[u8], _: (f64, f64), _: f64) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn hatch_base(_: &[u8], _: [f64; 3]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn set_model_scale(_: &[u8], _: (f64, f64), _: f64) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn geometry_info(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn geometry_what(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn geometry_validity(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn brep_data_raw(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn local_stamp(_: i64) -> Result<String, Error> {
        no()
    }
    pub fn set_user_string(_: &[u8], _: &str, _: Option<&str>) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn opennurbs_version() -> Result<i32, Error> {
        no()
    }
    pub fn transform(_: &[u8], _: &[f64; 16]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn flip(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn brep_face_params(_: &[u8], _: u32) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_faces(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_pieces(_: &[u8], _: &[u32], _: u32) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_turn_faces(_: &[u8], _: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn nhf(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_add_inner_vertices(
        _: &[u8],
        _: &[[u32; 3]],
        _: &[[f64; 3]],
        _: &[[f64; 3]],
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_copy_vertices(_: &[u8], _: &[u32]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_set_faces(_: &[u8], _: &[[u32; 4]]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_move_vertices(_: &[u8], _: &[[f64; 3]]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_rebuild_normals(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_colors(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_set_colors(_: &[u8], _: &[[u8; 3]]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn subd_is_solid(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn remove_face_colors(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_rebuild(_: &[u8], _: u32) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_add_vertex(_: &[u8], _: &[(u32, f64)]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_mesh_set_normals(_: &[u8], _: &[[f64; 3]]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_mesh_single(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_add_triangles(_: &[u8], _: usize, _: &[[u32; 3]]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn nhf_topology(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn nhc(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn signed_volume(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn nurbs_curve(
        _: i32,
        _: bool,
        _: i32,
        _: i32,
        _: &[f64],
        _: &[f64],
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn nurbs_surface(
        _: bool,
        _: [i32; 2],
        _: [i32; 2],
        _: &[f64],
        _: &[f64],
        _: &[f64],
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn records(_: &Path) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn display(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn special_make(_: u32, _: &[u8], _: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn polycurve_leaves(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_poly_curve(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_point(_: &[f64; 3]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_point_cloud(
        _: &[f64],
        _: Option<&[u8]>,
        _: Option<&[f64]>,
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn point_cloud_parts(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_point_parts(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_box(_: &[f64; 24]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_surface_brep(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_surface_grid(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn brep_shrink_surfaces(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn brep_shrink_to_edge(_: &[u8], _: u32) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_extend_surfaces(_: &[u8], _: f64) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn surface_snapshot(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_planar_face(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_extrusion(_: &[u8], _: f64) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_mesh_proxy(_: &[f64], _: &[u32]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_face_counts(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_split_quads(_: &[u8], _: &[[u32; 7]]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn mesh_ngons(_: &[u8], _: u32, _: f64) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_mesh_parts(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn curve_dxf(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_dxf_curve(_: i32, _: &[f64]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_mesh(_: &[f64], _: &[u32]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_instance(_: &[u8; 16], _: &[f64; 16]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn unit_scale(_: u32, _: u32) -> f64 {
        0.0
    }
    pub fn brep_from_description(_: &str) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn write_fixture(_: &Path) -> Result<(), Error> {
        no()
    }
    pub fn testing_write_limit(_: usize) {}
    pub fn write_styles_fixture(_: &Path, _: bool) -> Result<(), Error> {
        no()
    }
    pub fn dim_style_in_words(_: &Path, _: &str) -> Result<Vec<u8>, Error> {
        no()
    }
    pub type BundleRefusal = (i32, [u8; 16], String);
    fn no_bundle<T>() -> Result<T, BundleRefusal> {
        Err((15, [0; 16], NOT_BUILT.into()))
    }
    pub fn annotation_bundle_extract(_: &[u8], _: &[[u8; 16]]) -> Result<Vec<u8>, BundleRefusal> {
        no_bundle()
    }
    pub fn annotation_bundle_check(_: &[u8]) -> Result<(), BundleRefusal> {
        no_bundle()
    }
    pub fn annotation_bundle_replace(_: &[u8], _: &[u8]) -> Result<Vec<u8>, BundleRefusal> {
        no_bundle()
    }
    pub fn write_bundle_fixture(_: &Path, _: i32) -> Result<(), Error> {
        no()
    }
    pub fn bundle_in_words(_: &Path) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn fix_checksums(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn write_purge_fixture(_: &Path) -> Result<(), Error> {
        no()
    }
    pub fn write_layout_fixture(_: &Path) -> Result<(), Error> {
        no()
    }
    pub fn view_table(_: &Path) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn write_structures_fixture(_: &Path) -> Result<(), Error> {
        no()
    }
    pub fn write_linetype_fixture(_: &Path, _: u32, _: bool, _: f64) -> Result<(), Error> {
        no()
    }
    pub fn write_centermark_fixture(_: &Path) -> Result<(), Error> {
        no()
    }
    pub fn reference_resave(_: &Path, _: &Path) -> Result<(), Error> {
        no()
    }
    pub fn write_nested_fixture(_: &Path, _: u16) -> Result<(), Error> {
        no()
    }
    pub fn reads_nested_xml(_: u16) -> Result<bool, Error> {
        no()
    }
    pub fn write_audit_fixture(_: &Path) -> Result<(), Error> {
        no()
    }
    pub fn testing_cylinder(_: f64, _: f64, _: [f64; 2], _: bool) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_mesh_with_normals(_: &[u8], _: &[u32], _: &[u32]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_set_face_colors(_: &[u8], _: &[u32]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_subd(_: &[u8], _: bool) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_face_colors(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_mesh_painted(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_mesh_paint(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn testing_mesh_normals(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
}

pub(crate) use imp::*;

/// True when the openNURBS glue is linked.
pub const fn available() -> bool {
    cfg!(has_opennurbs)
}
