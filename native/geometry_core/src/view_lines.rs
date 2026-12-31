//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: the lines of a parallel view for `Make2D` (#1750): which parts of the edges and
//! outlines of a list of shapes are seen and which are hidden, by OCCT's exact hidden-line
//! removal, each as the exact projection of its own 3-D curve (`cpp/view_lines.inc`).
use crate::exact_conversion::edge_records_json;
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_view_lines(
        data: *const u8,
        length: usize,
        frame: *const f64,
        output: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The lines of the children of a caller-owned BinTools COMPOUND, hidden together. `frame` is
/// the view's normal toward the eye, its right and its up, each xyz, orthonormal. UTF-8 JSON
/// in the `edge_curves_v1` record format, in the view's own plane (u, v, 0); `index` is
/// `8 * child + kind + 1` with both from 0, and kind 0 a sharp edge, 1 an outline that is a
/// line, circle or ellipse, 2 any other outline (fitted by OCCT), 3 a tangent edge, and 4 more
/// when hidden. Returns the byte length (writing it when `capacity` suffices) or a negative
/// error.
/// # Safety
/// `data` readable for `length` bytes, `frame` for nine f64s, `output` writable for
/// `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_view_lines_v1(
    data: *const u8,
    length: usize,
    frame: *const f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if !span_metadata_is_valid(frame, 9) {
        return ERROR_INVALID_ARGUMENT;
    }
    let f = unsafe { std::slice::from_raw_parts(frame, 9) };
    let dot = |a: usize, b: usize| (0..3).map(|k| f[3 * a + k] * f[3 * b + k]).sum::<f64>();
    let orthonormal =
        (0..3).all(|a| (0..3).all(|b| (dot(a, b) - f64::from(u8::from(a == b))).abs() <= 1e-9));
    if !orthonormal {
        return ERROR_INVALID_ARGUMENT;
    }
    unsafe {
        edge_records_json(data, length, output, capacity, |out, room, required| {
            narwhal_occt_adapter_view_lines(data, length, frame, out, room, required)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const TOP: [f64; 9] = [0., 0., 1., 1., 0., 0., 0., 1., 0.];

    fn call(bytes: &[u8], frame: &[f64; 9]) -> Result<Vec<Value>, i64> {
        let run = |out: *mut u8, room: usize| unsafe {
            narwhal_geometry_core_view_lines_v1(
                bytes.as_ptr(),
                bytes.len(),
                frame.as_ptr(),
                out,
                room,
            )
        };
        let n = run(std::ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(run(out.as_mut_ptr(), out.len()), n);
        Ok(serde_json::from_slice(&out).unwrap())
    }

    /// The recipes as one compound, in order.
    fn shapes(recipes: &[&str]) -> Vec<u8> {
        let mut packed = Vec::new();
        for r in recipes {
            let b = crate::recipe::replay_recipe(r.as_bytes(), 0).expect("the recipe replays");
            packed.extend((b.len() as u64).to_le_bytes());
            packed.extend(b);
        }
        let run = |out: *mut u8, room: usize| unsafe {
            crate::exact_conversion::narwhal_geometry_core_compound_v1(
                packed.as_ptr(),
                packed.len(),
                out,
                room,
            )
        };
        let n = run(std::ptr::null_mut(), 0);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(run(out.as_mut_ptr(), out.len()), n);
        out
    }

    fn of(lines: &[Value], child: u64, kind: u64) -> Vec<&Value> {
        (lines.iter())
            .filter(|l| l["index"].as_u64() == Some(8 * child + kind + 1))
            .collect()
    }

    fn poles(l: &Value) -> Vec<[f64; 3]> {
        (l["poles"].as_array().unwrap().iter())
            .map(|p| [0, 1, 2].map(|k| p[k].as_f64().unwrap()))
            .collect()
    }

    #[test]
    fn view_lines_of_a_box_from_the_top_are_its_square() {
        let b = shapes(&[r#"{"kind":"box","dx":10,"dy":10,"dz":4}"#]);
        let lines = call(&b, &TOP).unwrap();
        let seen = of(&lines, 0, 0);
        assert_eq!(seen.len(), 4, "{lines:?}");
        for l in seen {
            let p = poles(l);
            assert_eq!(p.len(), 2);
            let side = (p[1][0] - p[0][0]).abs() + (p[1][1] - p[0][1]).abs();
            assert_eq!(side, 10.0);
            assert_eq!((p[0][2], p[1][2]), (0.0, 0.0));
        }
        // The four edges of the bottom lie under them; those along the view are no lines.
        assert_eq!(of(&lines, 0, 4).len(), 4);
    }

    #[test]
    fn view_lines_hide_one_shape_behind_another() {
        let behind =
            r#"{"kind":"box","dx":2,"dy":2,"dz":1,"xform":[1,0,0,9,0,1,0,4,0,0,1,-5,0,0,0,1]}"#;
        let b = shapes(&[r#"{"kind":"box","dx":10,"dy":10,"dz":4}"#, behind]);
        let lines = call(&b, &TOP).unwrap();
        let length = |kind: u64| -> f64 {
            (of(&lines, 1, kind).iter())
                .map(|l| {
                    let p = poles(l);
                    (p[1][0] - p[0][0]).abs() + (p[1][1] - p[0][1]).abs()
                })
                .sum()
        };
        // Of each square of 2 by 2 half lies under the large box; its own top hides the bottom.
        assert!((length(0) - 4.0).abs() < 1e-6, "{}", length(0));
        assert!((length(4) - 12.0).abs() < 1e-6, "{}", length(4));
    }

    #[test]
    fn view_lines_keep_circles_exact_from_every_side() {
        let b = shapes(&[r#"{"kind":"cylinder","radius":3,"height":5}"#]);
        let h = 0.5f64.sqrt();
        let slanted = [0., -h, h, 1., 0., 0., 0., h, h];
        let lines = call(&b, &slanted).unwrap();
        // The top circle is an ellipse with half axes 3 and 3h about (0, 5h).
        let top: Vec<_> = (of(&lines, 0, 0).into_iter())
            .filter(|l| poles(l).iter().all(|p| p[1] > 5.0 * h - 3.0 * h - 1e-9))
            .collect();
        assert!(!top.is_empty(), "{lines:?}");
        for l in top {
            assert_eq!(l["degree"], 2, "{l}");
            let p = poles(l);
            let on = |q: [f64; 3]| {
                let (x, y) = (q[0] / 3.0, (q[1] - 5.0 * h) / (3.0 * h));
                x * x + y * y
            };
            assert!((on(p[0]) - 1.0).abs() < 1e-9 && (on(p[p.len() - 1]) - 1.0).abs() < 1e-9);
        }
        // The two sides are outlines, straight and exact; nothing is fitted.
        assert_eq!(of(&lines, 0, 1).len(), 2, "{lines:?}");
        assert!(of(&lines, 0, 2).is_empty() && of(&lines, 0, 6).is_empty());
        // Seen from its edge a circle is still no chain of points.
        let front = [0., -1., 0., 1., 0., 0., 0., 0., 1.];
        for l in call(&b, &front).unwrap() {
            assert!(
                l["degree"] == 1 && poles(&l).len() == 2 || l["degree"] == 2,
                "{l}"
            );
        }
    }

    #[test]
    fn view_lines_tell_fitted_outlines_apart() {
        let b = shapes(&[r#"{"kind":"torus","major":5,"minor":2}"#]);
        let h = 0.5f64.sqrt();
        let lines = call(&b, &[0., -h, h, 1., 0., 0., 0., h, h]).unwrap();
        assert!(!of(&lines, 0, 2).is_empty(), "{lines:?}");
        let ball = shapes(&[r#"{"kind":"sphere","radius":5}"#]);
        let lines = call(&ball, &TOP).unwrap();
        assert!(
            !of(&lines, 0, 1).is_empty() && of(&lines, 0, 2).is_empty(),
            "{lines:?}"
        );
    }

    #[test]
    fn view_lines_refuse_a_bare_solid_and_a_skewed_view() {
        let solid = crate::recipe::replay_recipe(br#"{"kind":"box","dx":1,"dy":1,"dz":1}"#, 0);
        assert_eq!(call(&solid.unwrap(), &TOP), Err(ERROR_INVALID_ARGUMENT));
        let b = shapes(&[r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#]);
        let skewed = [0., 0., 1., 1., 0., 0., 0.1, 1., 0.];
        assert_eq!(call(&b, &skewed), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(call(b"nothing", &TOP), Err(ERROR_MALFORMED_BREP));
    }
}
