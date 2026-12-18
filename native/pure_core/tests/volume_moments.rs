//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for exact volume moments of inertia, products of inertia,
//! principal moments/axes, and radii of gyration (`narwhal_pure_core::volume_moments`).

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::volume_moments::{
    combine_volume_moments, mesh_volume_moments, narwhal_pure_core_mesh_volume_moments_v1,
    nurbs_solid_volume_moments, NurbsFaceInput, VolumeMomentsError, MAX_TOTAL_RECORDS, RESULT_LEN,
};
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::mem::MaybeUninit;

type P3 = [f64; 3];

struct OwnedSurface {
    rational: bool,
    order: [usize; 2],
    count: [usize; 2],
    knots_u: Vec<f64>,
    knots_v: Vec<f64>,
    cvs: Vec<f64>,
    reversed: bool,
}

impl OwnedSurface {
    fn as_input(&self) -> NurbsFaceInput<'_> {
        NurbsFaceInput {
            rational: self.rational,
            order: self.order,
            count: self.count,
            knots_u: &self.knots_u,
            knots_v: &self.knots_v,
            cvs: &self.cvs,
            orientation_reversed: self.reversed,
        }
    }
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn rot_z(p: P3, theta: f64) -> P3 {
    let (s, c) = theta.dsin_cos();
    [c * p[0] - s * p[1], s * p[0] + c * p[1], p[2]]
}

fn bilinear_quad(p00: P3, p10: P3, p01: P3, p11: P3) -> OwnedSurface {
    let mut cvs = Vec::with_capacity(12);
    cvs.extend_from_slice(&p00);
    cvs.extend_from_slice(&p01);
    cvs.extend_from_slice(&p10);
    cvs.extend_from_slice(&p11);
    OwnedSurface {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots_u: vec![0.0, 1.0],
        knots_v: vec![0.0, 1.0],
        cvs,
        reversed: false,
    }
}

fn box_faces_transformed(min: P3, max: P3, theta_z: f64, shift: P3) -> [OwnedSurface; 6] {
    let xf = |p: P3| -> P3 {
        let r = rot_z(p, theta_z);
        [r[0] + shift[0], r[1] + shift[1], r[2] + shift[2]]
    };
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    [
        bilinear_quad(
            xf([x0, y0, z0]),
            xf([x0, y1, z0]),
            xf([x1, y0, z0]),
            xf([x1, y1, z0]),
        ),
        bilinear_quad(
            xf([x0, y0, z1]),
            xf([x1, y0, z1]),
            xf([x0, y1, z1]),
            xf([x1, y1, z1]),
        ),
        bilinear_quad(
            xf([x0, y0, z0]),
            xf([x1, y0, z0]),
            xf([x0, y0, z1]),
            xf([x1, y0, z1]),
        ),
        bilinear_quad(
            xf([x0, y1, z0]),
            xf([x0, y1, z1]),
            xf([x1, y1, z0]),
            xf([x1, y1, z1]),
        ),
        bilinear_quad(
            xf([x0, y0, z0]),
            xf([x0, y0, z1]),
            xf([x0, y1, z0]),
            xf([x0, y1, z1]),
        ),
        bilinear_quad(
            xf([x1, y0, z0]),
            xf([x1, y1, z0]),
            xf([x1, y0, z1]),
            xf([x1, y1, z1]),
        ),
    ]
}

fn rational_sphere(origin: P3, r: f64) -> OwnedSurface {
    let s = FRAC_1_SQRT_2;
    let circle: [(f64, f64, f64); 9] = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, s),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, s),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
    ];
    let meridian: [(f64, f64, f64); 5] = [
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 5 * 4);
    for &(cx, cy, wu) in &circle {
        for &(mr, mz, wv) in &meridian {
            let w = wu * wv;
            let x = origin[0] + r * mr * cx;
            let y = origin[1] + r * mr * cy;
            let z = origin[2] + r * mz;
            cvs.extend_from_slice(&[x * w, y * w, z * w, w]);
        }
    }
    OwnedSurface {
        rational: true,
        order: [3, 3],
        count: [9, 5],
        knots_u: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        knots_v: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
        cvs,
        reversed: false,
    }
}

fn rational_cylinder(origin: P3, r: f64, h: f64) -> [OwnedSurface; 3] {
    let s = FRAC_1_SQRT_2;
    let circle: [(f64, f64, f64); 9] = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, s),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, s),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
    ];
    let mut wall_cvs = Vec::with_capacity(9 * 2 * 4);
    let mut bot_cvs = Vec::with_capacity(9 * 2 * 4);
    let mut top_cvs = Vec::with_capacity(9 * 2 * 4);
    for &(cx, cy, w) in &circle {
        let x = origin[0] + r * cx;
        let y = origin[1] + r * cy;
        let z0 = origin[2];
        let z1 = origin[2] + h;
        wall_cvs.extend_from_slice(&[x * w, y * w, z0 * w, w]);
        wall_cvs.extend_from_slice(&[x * w, y * w, z1 * w, w]);

        bot_cvs.extend_from_slice(&[origin[0] * w, origin[1] * w, z0 * w, w]);
        bot_cvs.extend_from_slice(&[x * w, y * w, z0 * w, w]);

        top_cvs.extend_from_slice(&[origin[0] * w, origin[1] * w, z1 * w, w]);
        top_cvs.extend_from_slice(&[x * w, y * w, z1 * w, w]);
    }
    let ku = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    let kv = vec![0.0, 1.0];
    [
        OwnedSurface {
            rational: true,
            order: [3, 2],
            count: [9, 2],
            knots_u: ku.clone(),
            knots_v: kv.clone(),
            cvs: wall_cvs,
            reversed: false,
        },
        OwnedSurface {
            rational: true,
            order: [3, 2],
            count: [9, 2],
            knots_u: ku.clone(),
            knots_v: kv.clone(),
            cvs: bot_cvs,
            reversed: false,
        },
        OwnedSurface {
            rational: true,
            order: [3, 2],
            count: [9, 2],
            knots_u: ku,
            knots_v: kv,
            cvs: top_cvs,
            reversed: true,
        },
    ]
}

fn box_mesh(min: P3, max: P3) -> (Vec<f64>, Vec<u32>) {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let verts = vec![
        x0, y0, z0, x1, y0, z0, x1, y1, z0, x0, y1, z0, x0, y0, z1, x1, y0, z1, x1, y1, z1, x0, y1,
        z1,
    ];
    let tris = vec![
        0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 2, 3, 7, 2, 7, 6, 0, 4, 7, 0, 7, 3,
        1, 2, 6, 1, 6, 5,
    ];
    (verts, tris)
}

#[test]
fn acceptance_box_a_b_c_unit_density_within_1e_9() {
    let (a, b, c) = (2.0_f64, 3.0_f64, 5.0_f64);
    let m = a * b * c;
    let faces = box_faces_transformed([-1.0, -1.5, -2.5], [1.0, 1.5, 2.5], 0.0, [4.0, -3.0, 2.0]);
    let inputs: Vec<NurbsFaceInput<'_>> = faces.iter().map(OwnedSurface::as_input).collect();
    let res = nurbs_solid_volume_moments(&inputs).unwrap();

    let want_ixx_c = m * (b * b + c * c) / 12.0;
    let want_iyy_c = m * (a * a + c * c) / 12.0;
    let want_izz_c = m * (a * a + b * b) / 12.0;

    assert!((res.volume - m).abs() <= 1e-9);
    assert!((res.centroid[0] - 4.0).abs() <= 1e-9);
    assert!((res.centroid[1] + 3.0).abs() <= 1e-9);
    assert!((res.centroid[2] - 2.0).abs() <= 1e-9);
    assert!(
        (res.centroid_moments[0] - want_ixx_c).abs() <= 1e-9,
        "Ixx_c got {}, want {want_ixx_c}",
        res.centroid_moments[0]
    );
    assert!(
        (res.centroid_moments[1] - want_iyy_c).abs() <= 1e-9,
        "Iyy_c got {}, want {want_iyy_c}",
        res.centroid_moments[1]
    );
    assert!(
        (res.centroid_moments[2] - want_izz_c).abs() <= 1e-9,
        "Izz_c got {}, want {want_izz_c}",
        res.centroid_moments[2]
    );

    let [cx, cy, cz] = res.centroid;
    assert!((res.world_moments[0] - (want_ixx_c + m * (cy * cy + cz * cz))).abs() <= 1e-9);
    assert!((res.world_moments[1] - (want_iyy_c + m * (cx * cx + cz * cz))).abs() <= 1e-9);
    assert!((res.world_moments[2] - (want_izz_c + m * (cx * cx + cy * cy))).abs() <= 1e-9);
    assert!((res.world_products[0] - m * cx * cy).abs() <= 1e-9);
    assert!((res.world_products[1] - m * cx * cz).abs() <= 1e-9);
    assert!((res.world_products[2] - m * cy * cz).abs() <= 1e-9);
}

#[test]
fn acceptance_rotated_box_principal_moments_and_orthonormal_axes() {
    let (a, b, c) = (2.0_f64, 4.0_f64, 6.0_f64);
    let m = a * b * c;
    let theta = 0.61_f64;
    let shift = [100.0, -250.0, 40.0];
    let faces = box_faces_transformed([-1.0, -2.0, -3.0], [1.0, 2.0, 3.0], theta, shift);
    let inputs: Vec<NurbsFaceInput<'_>> = faces.iter().map(OwnedSurface::as_input).collect();
    let res = nurbs_solid_volume_moments(&inputs).unwrap();

    let want_p0 = m * (a * a + b * b) / 12.0;
    let want_p1 = m * (a * a + c * c) / 12.0;
    let want_p2 = m * (b * b + c * c) / 12.0;

    assert!((res.principal_moments[0] - want_p0).abs() <= 1e-9);
    assert!((res.principal_moments[1] - want_p1).abs() <= 1e-9);
    assert!((res.principal_moments[2] - want_p2).abs() <= 1e-9);
    assert!(res.centroid_products[0].abs() > 1.0);
    assert!(res.centroid_products[1].abs() <= 1e-8);
    assert!(res.centroid_products[2].abs() <= 1e-8);

    let [e0, e1, e2] = res.principal_axes;
    assert!((dot(e0, e0) - 1.0).abs() <= 1e-12);
    assert!((dot(e1, e1) - 1.0).abs() <= 1e-12);
    assert!((dot(e2, e2) - 1.0).abs() <= 1e-12);
    assert!(dot(e0, e1).abs() <= 1e-12);
    assert!(dot(e0, e2).abs() <= 1e-12);
    assert!(dot(e1, e2).abs() <= 1e-12);
    assert!((dot(cross(e0, e1), e2) - 1.0).abs() <= 1e-12);

    let rot_x = rot_z([1.0, 0.0, 0.0], theta);
    assert!(dot(e2, rot_x).abs() > 1.0 - 1e-10);
}

#[test]
fn acceptance_sphere_exact_rational_within_1e_9() {
    let r = 4.0_f64;
    let sphere = rational_sphere([-2.0, 5.0, 1.5], r);
    let res = nurbs_solid_volume_moments(&[sphere.as_input()]).unwrap();
    let m = (4.0 / 3.0) * PI * r * r * r;
    let want_i = 0.4 * m * r * r;
    let want_k = (0.4_f64).sqrt() * r;

    assert!((res.volume - m).abs() <= 1e-9);
    for k in 0..3 {
        assert!((res.centroid_moments[k] - want_i).abs() <= 1e-9);
        assert!((res.principal_moments[k] - want_i).abs() <= 1e-9);
        assert!((res.principal_radii_of_gyration[k] - want_k).abs() <= 1e-10);
    }
}

#[test]
fn acceptance_cylinder_exact_rational_within_1e_9() {
    let (r, h) = (3.0_f64, 8.0_f64);
    let cyl = rational_cylinder([1.0, -2.0, 4.0], r, h);
    let inputs: Vec<NurbsFaceInput<'_>> = cyl.iter().map(OwnedSurface::as_input).collect();
    let res = nurbs_solid_volume_moments(&inputs).unwrap();
    let m = PI * r * r * h;
    let want_axial = 0.5 * m * r * r;
    let want_trans = m * (3.0 * r * r + h * h) / 12.0;

    assert!((res.volume - m).abs() <= 1e-9);
    assert!((res.centroid[0] - 1.0).abs() <= 1e-9);
    assert!((res.centroid[1] + 2.0).abs() <= 1e-9);
    assert!((res.centroid[2] - (4.0 + 0.5 * h)).abs() <= 1e-9);
    assert!((res.centroid_moments[0] - want_trans).abs() <= 1e-9);
    assert!((res.centroid_moments[1] - want_trans).abs() <= 1e-9);
    assert!((res.centroid_moments[2] - want_axial).abs() <= 1e-9);
    assert!((res.centroid_radii_of_gyration[0] - (want_trans / m).sqrt()).abs() <= 1e-10);
    assert!((res.centroid_radii_of_gyration[2] - (want_axial / m).sqrt()).abs() <= 1e-10);
}

#[test]
fn closed_mesh_and_inward_mesh_and_open_mesh_refusals() {
    let (verts, tris) = box_mesh([10.0, 20.0, 30.0], [12.0, 23.0, 35.0]);
    let res = mesh_volume_moments(&verts, &tris).unwrap();
    let (a, b, c) = (2.0_f64, 3.0_f64, 5.0_f64);
    let m = a * b * c;
    assert!((res.volume - m).abs() <= 1e-11);
    assert!((res.centroid_moments[0] - m * (b * b + c * c) / 12.0).abs() <= 1e-10);
    assert!((res.centroid_moments[1] - m * (a * a + c * c) / 12.0).abs() <= 1e-10);
    assert!((res.centroid_moments[2] - m * (a * a + b * b) / 12.0).abs() <= 1e-10);

    let mut inward = tris.clone();
    for tri in inward.chunks_exact_mut(3) {
        tri.swap(1, 2);
    }
    let res_inward = mesh_volume_moments(&verts, &inward).unwrap();
    assert!((res_inward.volume - res.volume).abs() <= 1e-11);
    assert!((res_inward.centroid_moments[0] - res.centroid_moments[0]).abs() <= 1e-10);

    assert_eq!(
        mesh_volume_moments(&verts, &tris[..33]),
        Err(VolumeMomentsError::OpenSurfaceOrSolid)
    );

    let tube_faces = box_faces_transformed([0.0, 0.0, 0.0], [2.0, 3.0, 5.0], 0.0, [0.0; 3]);
    let open_tube: Vec<NurbsFaceInput<'_>> = tube_faces[2..6]
        .iter()
        .map(OwnedSurface::as_input)
        .collect();
    assert_eq!(
        nurbs_solid_volume_moments(&open_tube),
        Err(VolumeMomentsError::OpenSurfaceOrSolid)
    );
}

#[test]
fn cumulative_parallel_axis_combination_matches_exact_analytic() {
    let f1 = box_faces_transformed([0.0, 0.0, 0.0], [2.0, 2.0, 2.0], 0.0, [0.0; 3]);
    let f2 = box_faces_transformed([4.0, 0.0, 0.0], [6.0, 2.0, 2.0], 0.0, [0.0; 3]);
    let i1: Vec<NurbsFaceInput<'_>> = f1.iter().map(OwnedSurface::as_input).collect();
    let i2: Vec<NurbsFaceInput<'_>> = f2.iter().map(OwnedSurface::as_input).collect();
    let r1 = nurbs_solid_volume_moments(&i1).unwrap();
    let r2 = nurbs_solid_volume_moments(&i2).unwrap();
    let comb = combine_volume_moments(&[r1, r2]).unwrap();

    assert!((comb.volume - 16.0).abs() <= 1e-11);
    assert!((comb.centroid[0] - 3.0).abs() <= 1e-11);
    assert!((comb.centroid[1] - 1.0).abs() <= 1e-11);
    assert!((comb.centroid[2] - 1.0).abs() <= 1e-11);
    assert!((comb.centroid_moments[0] - 32.0 / 3.0).abs() <= 1e-10);
    assert!((comb.centroid_moments[1] - 224.0 / 3.0).abs() <= 1e-10);
    assert!((comb.centroid_moments[2] - 224.0 / 3.0).abs() <= 1e-10);
    assert!(comb.centroid_products.iter().all(|v| v.abs() <= 1e-10));
}

/// Contract note: `narwhal_pure_core_mesh_volume_moments_v1` enforces readable buffers per its
/// safety contract and tests documented null/alignment/overlap/limit rejection paths explicitly.
#[test]
fn c_abi_enforces_max_total_records_and_null_safety() {
    let (verts, tris) = box_mesh([0.0, 0.0, 0.0], [1.0, 2.0, 3.0]);
    let mut out = MaybeUninit::<[f64; RESULT_LEN]>::uninit();

    // Provide a fully readable index buffer meeting the safety contract for MAX_TOTAL_RECORDS.
    let big_tris = vec![0u32; MAX_TOTAL_RECORDS * 3];
    let rc_limit = unsafe {
        narwhal_pure_core_mesh_volume_moments_v1(
            verts.as_ptr(),
            8,
            big_tris.as_ptr(),
            MAX_TOTAL_RECORDS,
            out.as_mut_ptr().cast::<f64>(),
        )
    };
    assert_eq!(rc_limit, -2);

    let rc_null = unsafe {
        narwhal_pure_core_mesh_volume_moments_v1(
            verts.as_ptr(),
            8,
            tris.as_ptr(),
            12,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(rc_null, -1);

    let rc_ok = unsafe {
        narwhal_pure_core_mesh_volume_moments_v1(
            verts.as_ptr(),
            8,
            tris.as_ptr(),
            12,
            out.as_mut_ptr().cast::<f64>(),
        )
    };
    assert_eq!(rc_ok, 0);
    let vals = unsafe { out.assume_init() };
    assert!((vals[0] - 6.0).abs() < 1e-11);
}

#[test]
fn regression_unused_vertex_small_scale_rotated_split_seam_pinched_vertex_and_large_offset() {
    // 1. Unused vertex at [1e8, 0, 0] prepended to unit cube does not affect anchor/cutoff.
    let (mut verts, mut tris) = box_mesh([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let mut padded_verts = vec![1e8, 0.0, 0.0];
    padded_verts.append(&mut verts);
    for idx in &mut tris {
        *idx += 1;
    }
    let res_unused = mesh_volume_moments(&padded_verts, &tris).unwrap();
    assert!((res_unused.volume - 1.0).abs() <= 1e-12);

    // 2. Small-scale box (1e-6 cube) and small rotated box (2e-4 x 4e-4 x 6e-4 rotated 45 deg).
    let (tiny_v, tiny_t) = box_mesh([0.0, 0.0, 0.0], [1e-6, 1e-6, 1e-6]);
    let tiny_res = mesh_volume_moments(&tiny_v, &tiny_t).unwrap();
    assert!((tiny_res.volume - 1e-18).abs() <= 1e-29);

    let theta = PI / 4.0;
    let small_faces =
        box_faces_transformed([-1e-4, -2e-4, -3e-4], [1e-4, 2e-4, 3e-4], theta, [0.0; 3]);
    let small_inputs: Vec<NurbsFaceInput<'_>> =
        small_faces.iter().map(OwnedSurface::as_input).collect();
    let small_res = nurbs_solid_volume_moments(&small_inputs).unwrap();
    let rot_x = rot_z([1.0, 0.0, 0.0], theta);
    assert!(dot(small_res.principal_axes[2], rot_x).abs() > 1.0 - 1e-10);

    // 3. Pinched two cubes sharing one vertex index are non-manifold and refused.
    let (v1, t1) = box_mesh([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let (v2, t2) = box_mesh([1.0, 1.0, 1.0], [2.0, 2.0, 2.0]);
    // Share vertex 6 of box 1 (1,1,1) as vertex 0 of box 2.
    let mut pinch_verts = v1;
    pinch_verts.extend_from_slice(&v2[3..]);
    let mut pinch_tris = t1;
    for idx in t2 {
        pinch_tris.push(if idx == 0 { 6 } else { idx + 7 });
    }
    assert_eq!(
        mesh_volume_moments(&pinch_verts, &pinch_tris),
        Err(VolumeMomentsError::OpenSurfaceOrSolid)
    );

    // 4. Split-seam box: split top face (z=1) into x in [0, 0.5] and x in [0.5, 1.0].
    let base_faces = box_faces_transformed([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0, [0.0; 3]);
    let top_left = bilinear_quad(
        [0.0, 0.0, 1.0],
        [0.5, 0.0, 1.0],
        [0.0, 1.0, 1.0],
        [0.5, 1.0, 1.0],
    );
    let top_right = bilinear_quad(
        [0.5, 0.0, 1.0],
        [1.0, 0.0, 1.0],
        [0.5, 1.0, 1.0],
        [1.0, 1.0, 1.0],
    );
    let split_box = [
        base_faces[0].as_input(),
        top_left.as_input(),
        top_right.as_input(),
        base_faces[2].as_input(),
        base_faces[3].as_input(),
        base_faces[4].as_input(),
        base_faces[5].as_input(),
    ];
    let split_res = nurbs_solid_volume_moments(&split_box).unwrap();
    assert!((split_res.volume - 1.0).abs() <= 1e-12);
    // Missing one half of the split top face (omit `top_right` while retaining all 4 walls).
    let missing_top_half = [
        split_box[0],
        split_box[1],
        split_box[3],
        split_box[4],
        split_box[5],
        split_box[6],
    ];
    assert_eq!(
        nurbs_solid_volume_moments(&missing_top_half),
        Err(VolumeMomentsError::OpenSurfaceOrSolid)
    );

    // 5. Large-world offset combination preserves parallel-axis precision without rounding to 0/2.
    let p1 = mesh_volume_moments(
        &box_mesh([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]).0,
        &box_mesh([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]).1,
    )
    .unwrap();
    let mut a = p1;
    a.centroid = [1e15, 0.0, 0.0];
    let mut b = p1;
    b.centroid = [1e15 + 2.0, 0.0, 0.0];
    // Recompute world moments consistently? combine_volume_moments only uses centroid & centroid_moments!
    let comb = combine_volume_moments(&[a, b]).unwrap();
    // Each 1x1x1 cube has Iyy_c = 1/6; offset dx = +-1 gives 2 * (1/6 + 1*1^2) = 7/3.
    assert!((comb.centroid_moments[1] - 7.0 / 3.0).abs() <= 1e-9);

    // 6. Overflow-safe radii of gyration when I_world / volume > f64::MAX but sqrt(I_world / volume) fits.
    let mut extreme = p1;
    extreme.volume = 1e-100;
    extreme.volume_err = 1e-114;
    extreme.centroid = [1e155, 0.0, 0.0];
    extreme.centroid_err = [1e-114; 3];
    extreme.centroid_moments = [1e-100, 1e-100, 1e-100];
    extreme.centroid_moments_err = [1e-114; 3];
    extreme.centroid_products = [0.0; 3];
    extreme.centroid_products_err = [0.0; 3];
    let ext_comb = combine_volume_moments(&[extreme]).unwrap();
    assert!(ext_comb.is_valid());
    assert!(ext_comb.world_radii_of_gyration[1].is_finite());
    assert!((ext_comb.world_radii_of_gyration[1] - 1e155).abs() / 1e155 < 1e-12);
}

#[test]
fn regression_round2_disconnected_shells_cavity_duplicates_reparam_and_spatial_filter() {
    // 1. Disconnected outward unit cubes separated by 1e6 units in one indexed mesh.
    let (v1, t1) = box_mesh([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let (v2, t2) = box_mesh([1e6, 0.0, 0.0], [1e6 + 1.0, 1.0, 1.0]);
    let mut disc_v = v1;
    disc_v.extend_from_slice(&v2);
    let mut disc_t = t1;
    for idx in t2 {
        disc_t.push(idx + 8);
    }
    let disc_res = mesh_volume_moments(&disc_v, &disc_t).unwrap();
    assert!((disc_res.volume - 2.0).abs() <= 1e-11);
    assert!((disc_res.centroid[0] - (0.5e6 + 0.5)).abs() <= 1e-9);
    assert!((disc_res.centroid[1] - 0.5).abs() <= 1e-11);
    assert!((disc_res.centroid[2] - 0.5).abs() <= 1e-11);

    // 2. Nested inward cavity shell ([0,4]^3 outward minus [1,3]^3 inward cavity -> V = 64 - 8 = 56).
    let (vo, to) = box_mesh([0.0, 0.0, 0.0], [4.0, 4.0, 4.0]);
    let (vi, mut ti) = box_mesh([1.0, 1.0, 1.0], [3.0, 3.0, 3.0]);
    for tri in ti.chunks_exact_mut(3) {
        tri.swap(1, 2);
    }
    let mut cav_v = vo;
    cav_v.extend_from_slice(&vi);
    let mut cav_t = to;
    for idx in ti {
        cav_t.push(idx + 8);
    }
    let cav_res = mesh_volume_moments(&cav_v, &cav_t).unwrap();
    assert!((cav_res.volume - 56.0).abs() <= 1e-10);
    assert!((cav_res.centroid[0] - 2.0).abs() <= 1e-10);
    // Exact hollow cube Ixx_c = 64*(32/12) - 8*(8/12) = 512/3 - 16/3 = 496/3.
    assert!((cav_res.centroid_moments[0] - 496.0 / 3.0).abs() <= 1e-9);

    // 3. Open box side walls supplied twice with same orientation are refused (not paired!).
    let base = box_faces_transformed([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0, [0.0; 3]);
    let dup_walls: Vec<NurbsFaceInput<'_>> = base[2..6]
        .iter()
        .chain(base[2..6].iter())
        .map(OwnedSurface::as_input)
        .collect();
    assert_eq!(
        nurbs_solid_volume_moments(&dup_walls),
        Err(VolumeMomentsError::OpenSurfaceOrSolid)
    );

    // 4. Unit box with rational bilinear top face (U=0 weight 1, U=1 weight 2; fixed Cartesian corners).
    // Corner weights: p00 -> w=1, p10 -> w=2, p01 -> w=1, p11 -> w=2 (CVs stored u-major, v-minor).
    let p00 = [0.0, 0.0, 1.0];
    let p10 = [1.0, 0.0, 1.0];
    let p01 = [0.0, 1.0, 1.0];
    let p11 = [1.0, 1.0, 1.0];
    let mut top_rat_cvs = Vec::with_capacity(16);
    for (p, w) in [(p00, 1.0), (p01, 1.0), (p10, 2.0), (p11, 2.0)] {
        top_rat_cvs.extend_from_slice(&[p[0] * w, p[1] * w, p[2] * w, w]);
    }
    let top_rational = OwnedSurface {
        rational: true,
        order: [2, 2],
        count: [2, 2],
        knots_u: vec![0.0, 1.0],
        knots_v: vec![0.0, 1.0],
        cvs: top_rat_cvs,
        reversed: false,
    };
    let rat_box = [
        base[0].as_input(),
        top_rational.as_input(),
        base[2].as_input(),
        base[3].as_input(),
        base[4].as_input(),
        base[5].as_input(),
    ];
    let rat_res = nurbs_solid_volume_moments(&rat_box).unwrap();
    assert!((rat_res.volume - 1.0).abs() <= 1e-10);
    assert!((rat_res.centroid_moments[0] - 1.0 / 6.0).abs() <= 1e-10);
    assert!((rat_res.centroid_moments[1] - 1.0 / 6.0).abs() <= 1e-10);
    assert!((rat_res.centroid_moments[2] - 1.0 / 6.0).abs() <= 1e-10);
    // Missing one face from that box still refuses as open.
    assert_eq!(
        nurbs_solid_volume_moments(&rat_box[..5]),
        Err(VolumeMomentsError::OpenSurfaceOrSolid)
    );

    // 5. 1,000 separated unit squares are rejected quickly via spatial AABB filtering.
    let squares: Vec<OwnedSurface> = (0..1000)
        .map(|k| {
            let x = (k as f64) * 3.0;
            bilinear_quad(
                [x, 0.0, 0.0],
                [x + 1.0, 0.0, 0.0],
                [x, 1.0, 0.0],
                [x + 1.0, 1.0, 0.0],
            )
        })
        .collect();
    let square_inputs: Vec<NurbsFaceInput<'_>> =
        squares.iter().map(OwnedSurface::as_input).collect();
    assert_eq!(
        nurbs_solid_volume_moments(&square_inputs),
        Err(VolumeMomentsError::OpenSurfaceOrSolid)
    );
}

#[test]
fn regression_round3_subnormal_jacobi_2_pow_53_shells_thin_solid_zero_area_tri_and_ridge_seam() {
    // 1. Subnormal-inertia cube of side 1e-62 (I ~ 1e-310) normalizes without 1/scale overflow.
    let (v_tiny, t_tiny) = box_mesh([0.0, 0.0, 0.0], [1e-62, 1e-62, 1e-62]);
    let res_tiny = mesh_volume_moments(&v_tiny, &t_tiny).unwrap();
    assert!((res_tiny.volume - 1e-186).abs() / 1e-186 < 1e-11);
    assert!(res_tiny.principal_moments[0] > 0.0);

    // 2. Two outward cubes at 2^53 and 2^53 + 6 (side 2) keep local precision without ULP drift.
    let base_x = (1u64 << 53) as f64;
    let (va, ta) = box_mesh([base_x, 0.0, 0.0], [base_x + 2.0, 2.0, 2.0]);
    let (vb, tb) = box_mesh([base_x + 6.0, 0.0, 0.0], [base_x + 8.0, 2.0, 2.0]);
    let mut big_v = va;
    big_v.extend_from_slice(&vb);
    let mut big_t = ta;
    for idx in tb {
        big_t.push(idx + 8);
    }
    let big_res = mesh_volume_moments(&big_v, &big_t).unwrap();
    assert!((big_res.volume - 16.0).abs() <= 1e-11);
    // Expected centroidal Iyy = 2 * (8*(8/12) + 8*3^2) = 2 * (16/3 + 72) = 464/3.
    assert!((big_res.centroid_moments[1] - 464.0 / 3.0).abs() <= 1e-9);

    // 3. Thin closed 1 x 1 x 1e-7 NURBS box preserves short vertical edges & distinct seams.
    let thin_faces = box_faces_transformed([0.0, 0.0, 0.0], [1.0, 1.0, 1e-7], 0.0, [0.0; 3]);
    let thin_inputs: Vec<NurbsFaceInput<'_>> =
        thin_faces.iter().map(OwnedSurface::as_input).collect();
    let thin_res = nurbs_solid_volume_moments(&thin_inputs).unwrap();
    assert!((thin_res.volume - 1e-7).abs() <= 1e-17);

    // 4. Zero-area triangle with distinct vertex indices is rejected as MalformedMesh.
    let (mut zv, mut zt) = box_mesh([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    // Split triangle 0 (0, 2, 1) around new vertex 8 coinciding with corner 0 ([0,0,0]).
    zv.extend_from_slice(&[0.0, 0.0, 0.0]);
    zt.splice(0..3, [8, 2, 1, 0, 8, 1, 0, 2, 8]);
    assert_eq!(
        mesh_volume_moments(&zv, &zt),
        Err(VolumeMomentsError::MalformedMesh)
    );

    // 5. Piecewise-linear ridge returning to z=1 at all 5 sample points is refused as OpenSurfaceOrSolid.
    // Top face has 9 CVs along u in [0, 1] (`order=2`), peaking at u = 1/8 = 0.125 (z = 1.5),
    // while returning to z = 1.0 at u = 0.0, 0.25, 0.5, 0.75, 1.0.
    let base = box_faces_transformed([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0, [0.0; 3]);
    let u_vals = [0.0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875, 1.0];
    let z_vals = [1.0, 1.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0];
    let mut ridge_cvs = Vec::with_capacity(9 * 2 * 3);
    for (&u, &z) in u_vals.iter().zip(z_vals.iter()) {
        ridge_cvs.extend_from_slice(&[u, 0.0, z]);
        ridge_cvs.extend_from_slice(&[u, 1.0, z]);
    }
    let ridge_top = OwnedSurface {
        rational: false,
        order: [2, 2],
        count: [9, 2],
        knots_u: vec![0.0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875, 1.0],
        knots_v: vec![0.0, 1.0],
        cvs: ridge_cvs,
        reversed: false,
    };
    let ridge_box = [
        base[0].as_input(),
        ridge_top.as_input(),
        base[2].as_input(),
        base[3].as_input(),
        base[4].as_input(),
        base[5].as_input(),
    ];
    assert_eq!(
        nurbs_solid_volume_moments(&ridge_box),
        Err(VolumeMomentsError::OpenSurfaceOrSolid)
    );

    // 6. Malformed NURBS buffer length mismatches are rejected cleanly before cloning.
    let bad_nurbs = NurbsFaceInput {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots_u: &[0.0, 1.0],
        knots_v: &[0.0, 1.0],
        cvs: &[0.0; 100],
        orientation_reversed: false,
    };
    assert_eq!(
        nurbs_solid_volume_moments(&[bad_nurbs]),
        Err(VolumeMomentsError::InvalidSurface)
    );
}
