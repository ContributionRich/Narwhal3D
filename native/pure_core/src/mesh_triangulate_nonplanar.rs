// SPDX-License-Identifier: GPL-3.0-or-later
//! TriangulateNonPlanarQuads on stored mesh faces, never display tessellation.
use crate::mesh_edit::{Face, P3};

#[derive(Clone, Debug, PartialEq)]
pub struct SplitQuads {
    pub faces: Vec<Face>,
    pub split: usize,
}

/// Test the fourth vertex against the plane of the first three, in document units.
/// Keep the same winding and diagonal as the host's displayed quad; a triangle repeats
/// its last corner. Refuse an undefined plane instead of guessing at a triangulation.
pub fn split_nonplanar_quads(
    vertices: &[P3],
    faces: &[Face],
    tolerance: f64,
) -> Result<SplitQuads, &'static str> {
    if !(tolerance.is_finite() && tolerance > 0.0) {
        return Err("invalid document tolerance");
    }
    let mut result = SplitQuads {
        faces: Vec::new(),
        split: 0,
    };
    for &f in faces {
        let corners = crate::mesh_edit::corners(&f);
        for (i, &v) in corners.iter().enumerate() {
            if corners[..i].contains(&v)
                || !vertices
                    .get(v as usize)
                    .is_some_and(|p| p.iter().all(|c| c.is_finite()))
            {
                return Err("a face has an invalid corner");
            }
        }
        if corners.len() == 3 {
            result.faces.push(f);
            continue;
        }
        let [a, b, c, d] = f.map(|i| vertices[i as usize]);
        let sub = |p: P3| std::array::from_fn::<_, 3, _>(|i| p[i] - a[i]);
        let (u, v, w) = (sub(b), sub(c), sub(d));
        // Scale the two plane edges together before computing their cross product so
        // large finite coordinates do not overflow the normal's squared length.
        let scale = u
            .iter()
            .chain(v.iter())
            .map(|x| x.abs())
            .fold(0.0_f64, f64::max);
        if scale == 0.0 || !scale.is_finite() || !w.iter().all(|x| x.is_finite()) {
            return Err("a quad does not define a finite plane");
        }
        let [ux, uy, uz] = u.map(|x| x / scale);
        let [vx, vy, vz] = v.map(|x| x / scale);
        let normal = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
        let length = normal.iter().map(|n| n * n).sum::<f64>().sqrt();
        if length == 0.0 || !length.is_finite() {
            return Err("the first three corners of a quad do not define a plane");
        }
        let distance = normal
            .iter()
            .zip(w)
            .map(|(n, x)| (n / length) * x)
            .sum::<f64>()
            .abs();
        if !distance.is_finite() {
            return Err("a quad's distance from its plane is not finite");
        }
        if distance > tolerance {
            result
                .faces
                .extend([[f[0], f[1], f[2], f[2]], [f[0], f[2], f[3], f[3]]]);
            result.split += 1;
        } else {
            result.faces.push(f);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUBE: [P3; 8] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [0., 0., 1.],
        [1., 0., 1.],
        [1., 1., 1.],
        [0., 1., 1.],
    ];
    const CUBE_FACES: [Face; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    #[test]
    fn flat_cube_is_unchanged() {
        let split = split_nonplanar_quads(&CUBE, &CUBE_FACES, 0.01).unwrap();
        assert_eq!(split.split, 0);
        assert_eq!(split.faces, CUBE_FACES);
    }

    #[test]
    fn split_only_warped_quad_preserving_winding() {
        let mut v = CUBE;
        v[3][2] = 0.1;
        let f = [[0, 1, 2, 3], [4, 5, 6, 7], [0, 1, 5, 5]];
        let split = split_nonplanar_quads(&v, &f, 0.01).unwrap();
        assert_eq!(split.split, 1);
        assert_eq!(
            split.faces,
            [[0, 1, 2, 2], [0, 2, 3, 3], [4, 5, 6, 7], [0, 1, 5, 5]]
        );
        assert_eq!(split_nonplanar_quads(&v, &f, 0.1).unwrap().faces, f);
    }

    #[test]
    fn refuse_undefined_plane_or_invalid_input() {
        let collinear = [[0., 0., 0.], [1., 0., 0.], [2., 0., 0.], [0., 1., 1.]];
        assert!(split_nonplanar_quads(&collinear, &[[0, 1, 2, 3]], 0.01).is_err());
        assert!(split_nonplanar_quads(&CUBE, &[[0, 1, 2, 8]], 0.01).is_err());
        assert!(split_nonplanar_quads(&CUBE, &CUBE_FACES, f64::NAN).is_err());
    }
}
