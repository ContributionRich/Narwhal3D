// SPDX-License-Identifier: GPL-3.0-or-later
//! Overlapping-pick decisions (display data only): which measured hits and drawn faces
//! under the cursor are visible, the order overlapping candidates are offered in, the
//! padded display bounds of the reach test, and what a crossing window touches.
//!
//! The host measures hits on the DRAWN display and projects them; nothing here reads
//! or changes document geometry.

use crate::occlusion::{hidden, occlusion_ray};
use crate::ray_bvh::TriangleBvh;
use crate::{project_point, valid_matrix, ERR_INPUT, ERR_NULL, STATUS_MISS, STATUS_NO_EVIDENCE};
use std::cmp::Ordering;
use std::slice;

type V3 = [f64; 3];

/// Candidate kinds in the order they win: vertex, segment, edge, face, whole object.
pub const PICK_KIND_COUNT: u8 = 5;

/// World padding of a solid's display bounds, as a fraction of its diagonal. Exact parts
/// (edge samples, face triangles) and the display mesh are both inscribed in the same
/// exact surfaces at display deflection, so they differ by far less.
const REACH_PAD: f64 = 0.02;

/// One measured hit of a candidate: its pixel distance and view depth, the depth of the
/// nearest drawn face on the hit's own ray (NaN: none), and that ray's depth slack.
#[derive(Clone, Copy, Debug)]
struct Hit {
    candidate: u32,
    kind: u8,
    distance: f64,
    depth: f64,
    front: f64,
    slack: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ViewRay {
    origin: V3,
    direction: V3,
    length: f64,
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Solve `matrix * x = rhs` for both right-hand sides (partial pivoting).
fn solve(matrix: &[f64], rhs: [[f64; 4]; 2]) -> Option<[[f64; 4]; 2]> {
    let mut rows = [[0.0_f64; 6]; 4];
    for (r, row) in rows.iter_mut().enumerate() {
        row[..4].copy_from_slice(&matrix[4 * r..4 * r + 4]);
        row[4] = rhs[0][r];
        row[5] = rhs[1][r];
    }
    for column in 0..4 {
        let pivot =
            (column..4).max_by(|&a, &b| rows[a][column].abs().total_cmp(&rows[b][column].abs()))?;
        if rows[pivot][column] == 0.0 {
            return None;
        }
        rows.swap(column, pivot);
        let lead = rows[column];
        for row in rows.iter_mut().skip(column + 1) {
            let factor = row[column] / lead[column];
            for (value, base) in row.iter_mut().zip(lead).skip(column) {
                *value -= factor * base;
            }
        }
    }
    let mut out = [[0.0_f64; 4]; 2];
    for (side, answer) in out.iter_mut().enumerate() {
        for r in (0..4).rev() {
            let known: f64 = (r + 1..4).map(|c| rows[r][c] * answer[c]).sum();
            answer[r] = (rows[r][4 + side] - known) / rows[r][r];
        }
    }
    Some(out)
}

/// The ray through region pixel `xy`, from the near clip plane (not behind clipped
/// foreground geometry) to the far one, which bounds traversal too.
fn view_ray(matrix: &[f64], width: f64, height: f64, xy: [f64; 2]) -> Option<ViewRay> {
    let nx = xy[0] * 2.0 / width - 1.0;
    let ny = xy[1] * 2.0 / height - 1.0;
    let [near, far] = solve(matrix, [[nx, ny, -1.0, 1.0], [nx, ny, 1.0, 1.0]])?;
    let point = |v: [f64; 4]| [v[0] / v[3], v[1] / v[3], v[2] / v[3]];
    let (origin, end) = (point(near), point(far));
    let delta = [end[0] - origin[0], end[1] - origin[1], end[2] - origin[2]];
    let length = dot(delta, delta).sqrt();
    let direction = delta.map(|v| v / length);
    (length > 0.0 && length.is_finite() && origin.iter().chain(&direction).all(|v| v.is_finite()))
        .then_some(ViewRay {
            origin,
            direction,
            length,
        })
}

/// Candidates with a visible hit, best first: by kind, then pixel distance, then depth
/// (nearer first), then candidate index. A candidate counts by its best visible hit, so a
/// hidden nearest branch never erases another visible one.
fn rank(hits: &[Hit]) -> Vec<u32> {
    let order = |a: &Hit, b: &Hit| -> Ordering {
        a.kind
            .cmp(&b.kind)
            .then(
                a.distance
                    .partial_cmp(&b.distance)
                    .unwrap_or(Ordering::Equal),
            )
            .then(a.depth.partial_cmp(&b.depth).unwrap_or(Ordering::Equal))
            .then(a.candidate.cmp(&b.candidate))
    };
    let mut visible: Vec<Hit> = hits
        .iter()
        .copied()
        .filter(|hit| hit.front.is_nan() || !hidden(hit.depth, hit.front, hit.slack))
        .collect();
    visible.sort_by(order);
    let mut seen = std::collections::HashSet::new();
    visible
        .into_iter()
        .filter_map(|hit| seen.insert(hit.candidate).then_some(hit.candidate))
        .collect()
}

/// World bounds of a display box's 8 local corners, padded for the reach test.
fn padded_bounds(world: &[f64], corners: &[f64]) -> (V3, V3) {
    let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for corner in corners.chunks_exact(3) {
        for axis in 0..3 {
            let row = &world[4 * axis..4 * axis + 4];
            let value = row[0] * corner[0] + row[1] * corner[1] + row[2] * corner[2] + row[3];
            low[axis] = low[axis].min(value);
            high[axis] = high[axis].max(value);
        }
    }
    let size = [high[0] - low[0], high[1] - low[1], high[2] - low[2]];
    let pad = REACH_PAD * dot(size, size).sqrt().max(1e-9) + 1e-6;
    (low.map(|v| v - pad), high.map(|v| v + pad))
}

/// The pane: its matrices, size, cursor pixel and drawing mode.
struct View<'a> {
    perspective: &'a [f64],
    /// Third row of the view matrix: depth in front of the camera is minus its product.
    depth_row: [f64; 4],
    width: f64,
    height: f64,
    cursor: [f64; 2],
    /// Drawn faces are opaque (every mode but wireframe).
    shaded: bool,
}

impl View<'_> {
    fn depth(&self, p: V3) -> f64 {
        -(dot([self.depth_row[0], self.depth_row[1], self.depth_row[2]], p) + self.depth_row[3])
    }

    fn ray(&self, xy: [f64; 2]) -> Option<ViewRay> {
        view_ray(self.perspective, self.width, self.height, xy)
    }

    /// The pixel of `p`, when it lies inside the region.
    fn pixel(&self, p: V3) -> Option<[f64; 2]> {
        let (x, y) = project_point(self.perspective, p[0], p[1], p[2], self.width, self.height)?;
        ((0.0..self.width).contains(&x) && (0.0..self.height).contains(&y)).then_some([x, y])
    }
}

/// A distance-tested point of a candidate's drawn edges or points.
struct Measured {
    candidate: u32,
    kind: u8,
    distance: f64,
    point: V3,
}

/// The candidates to offer under the cursor, best first. `None`: the view has no rays.
///
/// Visibility is judged AT each hit, not at the cursor: a tiny foreground face may cover
/// one and not the other. A face-interior hit is judged on the cursor ray that found it;
/// a second ray through its pixel could land elsewhere on an oblique face and hide it.
fn pick(
    view: &View,
    measured: &[Measured],
    faces: &[(u32, u8, &TriangleBvh)],
    drawn: Option<&TriangleBvh>,
) -> Option<Vec<u32>> {
    let bounds = drawn.and_then(TriangleBvh::bounds);
    let clip = |ray: &ViewRay| {
        let (low, high) = bounds?;
        occlusion_ray(ray.origin, ray.direction, ray.length, low, high)
    };
    let cursor = view.ray(view.cursor)?;
    let front_of = |ray: &ViewRay| -> (f64, f64) {
        let (Some(tree), Some(clipped)) = (drawn.filter(|_| view.shaded), clip(ray)) else {
            return (f64::NAN, 0.0);
        };
        let hit = tree.ray_cast(clipped.origin, ray.direction, clipped.limit);
        (hit.map_or(f64::NAN, |p| view.depth(p)), clipped.slack)
    };
    let mut hits = Vec::with_capacity(measured.len() + faces.len());
    for hit in measured {
        let Some(pixel) = view.pixel(hit.point) else {
            continue;
        };
        let (front, slack) = front_of(&view.ray(pixel)?);
        hits.push(Hit {
            candidate: hit.candidate,
            kind: hit.kind,
            distance: hit.distance,
            depth: view.depth(hit.point),
            front,
            slack,
        });
    }
    // Only a real triangle intersection can establish a face-interior hit.
    if let Some(clipped) = clip(&cursor) {
        let (front, slack) = front_of(&cursor);
        for &(candidate, kind, tree) in faces {
            let hit = tree.ray_cast(clipped.origin, cursor.direction, clipped.limit);
            let Some(point) = hit.filter(|p| view.pixel(*p).is_some()) else {
                continue;
            };
            hits.push(Hit {
                candidate,
                kind,
                distance: 0.0,
                depth: view.depth(point),
                front,
                slack,
            });
        }
    }
    Some(rank(&hits))
}

/// The candidates to offer under the cursor, best first (see [`pick`]).
///
/// `view[0..24]` = perspective matrix (row major), third row of the view matrix, region
/// width and height, cursor x and y. `shaded`: nonzero when drawn faces are opaque.
/// Rows `0..measured` are distance-tested points, `points[4 * i..]` = pixel distance and
/// world xyz; rows `measured..measured + faces` are face-interior tests of
/// `trees[i - measured]`. Row `i` belongs to candidate `candidates[i]` of kind `kinds[i]`
/// (0 vertex, 1 segment, 2 edge, 3 face, 4 object). `drawn` holds every drawn face,
/// locked ones too; null when there is none.
///
/// Writes the candidates to `out` and returns their number, or a negative error (a
/// singular view included) with `out` untouched.
///
/// # Safety
///
/// `view` points to 24 readable f64, `candidates` and `kinds` to `measured + faces`
/// values, `points` to `4 * measured`, `trees` to `faces` pointers, and `out` to
/// `measured + faces` writable u32, all aligned and not overlapping. `drawn` (unless null)
/// and each tree come from `narwhal_triangle_bvh_build_f64` and are not freed.
#[no_mangle]
pub unsafe extern "C" fn narwhal_pick_hits_v1(
    view: *const f64,
    shaded: u8,
    candidates: *const u32,
    kinds: *const u8,
    points: *const f64,
    measured: usize,
    trees: *const *const TriangleBvh,
    faces: usize,
    drawn: *const TriangleBvh,
    out: *mut u32,
) -> i64 {
    if view.is_null() {
        return i64::from(ERR_NULL);
    }
    let Some(count) = measured
        .checked_add(faces)
        .filter(|n| *n <= isize::MAX as usize / 32)
    else {
        return i64::from(crate::ERR_SIZE);
    };
    if count == 0 {
        return 0;
    }
    if candidates.is_null()
        || kinds.is_null()
        || out.is_null()
        || (measured != 0 && points.is_null())
        || (faces != 0 && trees.is_null())
    {
        return i64::from(ERR_NULL);
    }
    let v = slice::from_raw_parts(view, 24);
    let candidates = slice::from_raw_parts(candidates, count);
    let kinds = slice::from_raw_parts(kinds, count);
    let points = if measured == 0 {
        &[][..]
    } else {
        slice::from_raw_parts(points, 4 * measured)
    };
    if !v.iter().chain(points).all(|value| value.is_finite())
        || v[20] <= 0.0
        || v[21] <= 0.0
        || kinds.iter().any(|kind| *kind >= PICK_KIND_COUNT)
    {
        return i64::from(ERR_INPUT);
    }
    let mut face_rows = Vec::with_capacity(faces);
    for i in 0..faces {
        let Some(tree) = (*trees.add(i)).as_ref() else {
            return i64::from(ERR_NULL);
        };
        face_rows.push((candidates[measured + i], kinds[measured + i], tree));
    }
    let measured_rows: Vec<Measured> = points
        .chunks_exact(4)
        .enumerate()
        .map(|(i, p)| Measured {
            candidate: candidates[i],
            kind: kinds[i],
            distance: p[0],
            point: [p[1], p[2], p[3]],
        })
        .collect();
    let view = View {
        perspective: &v[..16],
        depth_row: [v[16], v[17], v[18], v[19]],
        width: v[20],
        height: v[21],
        cursor: [v[22], v[23]],
        shaded: shaded != 0,
    };
    let Some(ranked) = pick(&view, &measured_rows, &face_rows, drawn.as_ref()) else {
        return i64::from(ERR_INPUT);
    };
    slice::from_raw_parts_mut(out, ranked.len()).copy_from_slice(&ranked);
    ranked.len() as i64
}

/// Padded world bounds of a display box: `out[0..6] = lower, upper`.
///
/// # Safety
///
/// `world` points to 16 readable f64 (row major), `corners` to 24 (8 local corners) and
/// `out` to 6 writable f64, all aligned and not overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_pick_padded_bounds_f64(
    world: *const f64,
    corners: *const f64,
    out: *mut f64,
) -> i32 {
    if world.is_null() || corners.is_null() || out.is_null() {
        return ERR_NULL;
    }
    let world = slice::from_raw_parts(world, 16);
    let corners = slice::from_raw_parts(corners, 24);
    if !valid_matrix(world) || !corners.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let (low, high) = padded_bounds(world, corners);
    if !low.iter().chain(&high).all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let out = slice::from_raw_parts_mut(out, 6);
    out[..3].copy_from_slice(&low);
    out[3..].copy_from_slice(&high);
    0
}

/// Which shapes a crossing window touches: `out[i]` is 1 when `statuses[i]` (the drawn
/// boundary query) is not a miss, or when the ray through the window's centre meets
/// `trees[i]`: a window wholly inside one face touches no boundary. Missing evidence
/// (status 2) never drops a shape, and depth is ignored: a crossing reaches occluded
/// shapes too. A null tree has no faces.
///
/// # Safety
///
/// `matrix` points to 16 readable f64 (row major), `rect` to 4 (x0, y0, x1, y1),
/// `statuses` and `trees` to `count` readable values, `out` to `count` writable bytes, and
/// each non-null tree comes from `narwhal_triangle_bvh_build_f64` and is not freed.
#[no_mangle]
pub unsafe extern "C" fn narwhal_pick_crossing_touched_v1(
    matrix: *const f64,
    width: f64,
    height: f64,
    rect: *const f64,
    statuses: *const u8,
    trees: *const *const TriangleBvh,
    count: usize,
    out: *mut u8,
) -> i32 {
    if count == 0 {
        return 0;
    }
    if matrix.is_null() || rect.is_null() || statuses.is_null() || trees.is_null() || out.is_null()
    {
        return ERR_NULL;
    }
    let matrix = slice::from_raw_parts(matrix, 16);
    let rect = slice::from_raw_parts(rect, 4);
    let statuses = slice::from_raw_parts(statuses, count);
    if !(valid_matrix(matrix) && width > 0.0 && height > 0.0)
        || statuses.iter().any(|status| *status > STATUS_NO_EVIDENCE)
    {
        return ERR_INPUT;
    }
    let centre = [(rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0];
    let Some(ray) = view_ray(matrix, width, height, centre) else {
        return ERR_INPUT;
    };
    let trees = slice::from_raw_parts(trees, count);
    let out = slice::from_raw_parts_mut(out, count);
    for ((touched, status), tree) in out.iter_mut().zip(statuses).zip(trees) {
        *touched = u8::from(
            *status != STATUS_MISS
                || tree
                    .as_ref()
                    .is_some_and(|t| t.ray_cast(ray.origin, ray.direction, ray.length).is_some()),
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ray_bvh::narwhal_triangle_bvh_build_f64 as build;
    use crate::ray_bvh::narwhal_triangle_bvh_free as free;

    const NONE: f64 = f64::NAN;

    /// Half-width 2, half-height 1, near plane z = 5, far plane z = -5, looking down -Z.
    const ORTHO: [f64; 16] = [
        0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -0.2, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    /// Eye at the origin looking down -Z, 90 degrees both ways, near 1, far 3: with
    /// (f+n)/(n-f) = -2 and 2fn/(n-f) = -3.
    const PERSPECTIVE: [f64; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -2.0, -3.0, 0.0, 0.0, -1.0, 0.0,
    ];

    fn ranked(rows: &[(u32, u8, [f64; 4])]) -> Vec<u32> {
        let hit = |r: &(u32, u8, [f64; 4])| Hit {
            candidate: r.0,
            kind: r.1,
            distance: r.2[0],
            depth: r.2[1],
            front: r.2[2],
            slack: r.2[3],
        };
        rank(&rows.iter().map(hit).collect::<Vec<_>>())
    }

    fn close(actual: &[f64], expected: &[f64]) {
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() < 1e-12, "{actual:?} != {expected:?}");
        }
    }

    fn ray(matrix: &[f64; 16], xy: [f64; 2]) -> [f64; 7] {
        let r = view_ray(matrix, 400.0, 200.0, xy).unwrap();
        let (o, d) = (r.origin, r.direction);
        [o[0], o[1], o[2], d[0], d[1], d[2], r.length]
    }

    #[test]
    fn kind_beats_distance_beats_depth_beats_index() {
        // Each row loses to the one ranked before it on exactly one key.
        assert_eq!(
            ranked(&[
                (9, 4, [0.0, 0.0, NONE, 0.0]), // object: nearest, but the last kind
                (8, 3, [0.0, 1.0, NONE, 0.0]), // face
                (7, 2, [5.0, 1.0, NONE, 0.0]), // edge, farther pixel
                (6, 2, [4.0, 9.0, NONE, 0.0]), // edge, nearer pixel, deeper
                (5, 1, [7.0, 3.0, NONE, 0.0]), // segment, deeper
                (4, 1, [7.0, 2.0, NONE, 0.0]), // segment, nearer
                (3, 0, [7.5, 2.0, NONE, 0.0]), // vertex, equal to 2 but later
                (2, 0, [7.5, 2.0, NONE, 0.0]), // vertex
            ]),
            [2, 3, 4, 5, 6, 7, 8, 9]
        );
    }

    #[test]
    fn a_candidate_counts_once_by_its_best_visible_hit() {
        // Candidate 0's 1-pixel branch is behind a face at depth 2; its 6-pixel branch is
        // clear. Candidate 1 at 3 pixels therefore comes first.
        let rows = [
            (0, 2, [1.0, 5.0, 2.0, 0.0]),
            (0, 2, [6.0, 5.0, NONE, 0.0]),
            (1, 2, [3.0, 5.0, NONE, 0.0]),
            (1, 2, [4.0, 1.0, NONE, 0.0]),
        ];
        assert_eq!(ranked(&rows), [1, 0]);
        // With nothing in front, the near branch wins.
        let mut open = rows;
        open[0].2[2] = NONE;
        assert_eq!(ranked(&open), [0, 1]);
        // With only its hidden branch left, candidate 0 is not offered at all.
        assert_eq!(ranked(&[rows[0], rows[2]]), [1]);
    }

    #[test]
    fn depth_tolerance_is_relative_with_a_floor_and_widened_by_slack() {
        let visible = |depth, front, slack| ranked(&[(0, 4, [0.0, depth, front, slack])]) == [0];
        // Equal depths: an edge ON its own face is visible.
        assert!(visible(100.0, 100.0, 0.0));
        // At depth 100 the tolerance is 1e-3.
        assert!(visible(100.0009, 100.0, 0.0));
        assert!(!visible(100.0011, 100.0, 0.0));
        // Below depth 1 it stays 1e-5.
        assert!(visible(0.010009, 0.01, 0.0));
        assert!(!visible(0.010011, 0.01, 0.0));
        // The ray's binary32 slack replaces it when larger.
        assert!(visible(100.4, 100.0, 0.5));
        assert!(!visible(100.6, 100.0, 0.5));
        // In front of the face, at any distance.
        assert!(visible(-50.0, 100.0, 0.0));
    }

    #[test]
    fn orthographic_ray_runs_from_near_to_far_plane() {
        // Pixel (300, 50) of 400 x 200 is NDC (0.5, -0.5): world x = 1, y = -0.5.
        close(
            &ray(&ORTHO, [300.0, 50.0]),
            &[1.0, -0.5, 5.0, 0.0, 0.0, -1.0, 10.0],
        );
    }

    #[test]
    fn perspective_ray_starts_on_the_near_plane() {
        // NDC (0.5, 0): the ray through (0.5, 0, -1) and (1.5, 0, -3), so its direction
        // is (1, 0, -2) / sqrt 5 and its length 2 sqrt(1.25) = sqrt 5.
        let r = 5.0_f64.sqrt();
        close(
            &ray(&PERSPECTIVE, [300.0, 100.0]),
            &[0.5, 0.0, -1.0, 1.0 / r, 0.0, -2.0 / r, r],
        );
    }

    #[test]
    fn padded_bounds_follow_the_world_matrix() {
        // Box 0..3 x 0..4 x 0..12 (diagonal 13), turned a quarter about Z (x' = -y,
        // y' = x) and moved by (10, 20, 30). Padding is 0.02 * 13 + 1e-6 = 0.260001.
        let world = [
            0.0, -1.0, 0.0, 10.0, 1.0, 0.0, 0.0, 20.0, 0.0, 0.0, 1.0, 30.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let mut corners = Vec::new();
        for i in 0..8 {
            corners.extend([
                if i & 1 == 0 { 0.0 } else { 3.0 },
                if i & 2 == 0 { 0.0 } else { 4.0 },
                if i & 4 == 0 { 0.0 } else { 12.0 },
            ]);
        }
        let mut out = [0.0; 6];
        let code = unsafe {
            narwhal_pick_padded_bounds_f64(world.as_ptr(), corners.as_ptr(), out.as_mut_ptr())
        };
        assert_eq!(code, 0);
        close(
            &out,
            &[
                5.739999, 19.739999, 29.739999, 10.260001, 23.260001, 42.260001,
            ],
        );
        // A single point still gets the 1e-6 floor (plus 0.02 * 1e-9).
        let point = [1.0; 24];
        let mut unit = [0.0; 16];
        for i in 0..4 {
            unit[5 * i] = 1.0;
        }
        unsafe { narwhal_pick_padded_bounds_f64(unit.as_ptr(), point.as_ptr(), out.as_mut_ptr()) };
        assert!(
            (out[3] - 1.000_001_000_02).abs() < 1e-14 && (out[0] - 0.999_998_999_98).abs() < 1e-14
        );
    }

    #[test]
    fn crossing_window_inside_a_face_touches_it_and_an_empty_hole_does_not() {
        // A 2 x 1 rectangle around the origin at z = 0, drawn as two triangles, and one
        // far to the right. Pixels: the first covers x 100..300, y 50..150.
        let quad = |x: f64| {
            [
                x - 1.0,
                -0.5,
                0.0,
                x + 1.0,
                -0.5,
                0.0,
                x + 1.0,
                0.5,
                0.0, //
                x - 1.0,
                -0.5,
                0.0,
                x + 1.0,
                0.5,
                0.0,
                x - 1.0,
                0.5,
                0.0,
            ]
        };
        let (centre, right) = (quad(0.0), quad(5.0));
        unsafe {
            let trees = [
                build(centre.as_ptr(), 2) as *const TriangleBvh,
                build(right.as_ptr(), 2) as *const TriangleBvh,
                build(right.as_ptr(), 2) as *const TriangleBvh,
                build(right.as_ptr(), 2) as *const TriangleBvh,
                std::ptr::null(),
            ];
            let mut out = [9_u8; 5];
            let mut touched = |rect: [f64; 4]| {
                let code = narwhal_pick_crossing_touched_v1(
                    ORTHO.as_ptr(),
                    400.0,
                    200.0,
                    rect.as_ptr(),
                    [0_u8, 0, 1, 2, 0].as_ptr(),
                    trees.as_ptr(),
                    5,
                    out.as_mut_ptr(),
                );
                assert_eq!(code, 0);
                out
            };
            // Wholly inside the first face: no boundary, but its interior is touched. A
            // boundary hit and missing evidence are kept; a plain miss and no faces drop.
            assert_eq!(touched([190.0, 90.0, 210.0, 110.0]), [1, 0, 1, 1, 0]);
            // Its centre (90, 100) lies left of the first face.
            assert_eq!(touched([80.0, 90.0, 100.0, 110.0]), [0, 0, 1, 1, 0]);
            // Centre (110, 100) inside the first face, left edge outside it: the centre decides.
            assert_eq!(touched([90.0, 90.0, 130.0, 110.0]), [1, 0, 1, 1, 0]);
            for tree in &trees[..4] {
                free(tree.cast_mut());
            }
        }
    }

    /// A drawn axis-parallel rectangle as two triangles.
    fn sheet(x: [f64; 2], y: [f64; 2], z: f64) -> Vec<f64> {
        let p = |i: usize, j: usize| [x[i], y[j], z];
        [p(0, 0), p(1, 0), p(1, 1), p(0, 0), p(1, 1), p(0, 1)].concat()
    }

    /// Cursor (200, 100), the middle of a 400 x 200 region, looking down -Z. `measured`
    /// rows are edges at (pixel distance, point); each sheet is one face candidate,
    /// numbered after them, and all sheets are the drawn faces.
    fn offered(
        matrix: &[f64; 16],
        shaded: bool,
        measured: &[(f64, V3)],
        sheets: &[Vec<f64>],
    ) -> Vec<u32> {
        let mut view = matrix.to_vec();
        view.extend([0.0, 0.0, 1.0, 0.0, 400.0, 200.0, 200.0, 100.0]);
        let count = measured.len() + sheets.len();
        let ids: Vec<u32> = (0..count as u32).collect();
        let kinds: Vec<u8> = (0..count)
            .map(|i| if i < measured.len() { 2 } else { 3 })
            .collect();
        let points: Vec<f64> = measured
            .iter()
            .flat_map(|(d, p)| [*d, p[0], p[1], p[2]])
            .collect();
        let mut out = vec![u32::MAX; count];
        unsafe {
            let tree = |v: &[f64]| build(v.as_ptr(), v.len() / 9);
            let trees: Vec<_> = sheets.iter().map(|s| tree(s)).collect();
            let handles: Vec<_> = trees.iter().map(|t| t.cast_const()).collect();
            let drawn = tree(&sheets.concat());
            let n = narwhal_pick_hits_v1(
                view.as_ptr(),
                u8::from(shaded),
                ids.as_ptr(),
                kinds.as_ptr(),
                points.as_ptr(),
                measured.len(),
                handles.as_ptr(),
                sheets.len(),
                drawn,
                out.as_mut_ptr(),
            );
            for t in trees {
                free(t);
            }
            free(drawn);
            out.truncate(usize::try_from(n).expect("the pick accepted its input"));
        }
        out
    }

    #[test]
    fn stacked_faces_offer_the_front_one_shaded_and_all_in_wireframe() {
        let sheets = [
            sheet([-1.0, 1.0], [-0.5, 0.5], -1.0),
            sheet([-1.0, 1.0], [-0.5, 0.5], 2.0),
        ];
        assert_eq!(offered(&ORTHO, true, &[], &sheets), [1]);
        assert_eq!(offered(&ORTHO, false, &[], &sheets), [1, 0]);
        // The cursor is outside both faces: nothing, however large their box.
        let aside = [
            sheet([-1.0, -0.5], [-0.5, 0.5], 0.0),
            sheet([0.5, 1.0], [-0.5, 0.5], 0.0),
        ];
        assert_eq!(offered(&ORTHO, true, &[], &aside), [0_u32; 0]);
    }

    #[test]
    fn a_hit_is_hidden_by_what_covers_it_and_not_by_what_covers_the_cursor() {
        // The strip covers x 0.02..0.06 at z = 2. Edges behind it at x = 0.04 (hidden) and
        // x = -0.04 (clear); the cursor at x = 0 is clear.
        let strip = [sheet([0.02, 0.06], [-0.5, 0.5], 2.0)];
        let edges = [(8.0, [0.04, 0.0, -1.0]), (8.0, [-0.04, 0.0, -1.0])];
        assert_eq!(offered(&ORTHO, true, &edges, &strip), [1]);
        assert_eq!(offered(&ORTHO, false, &edges, &strip), [0, 1]);
        // A strip over the cursor only: both edges stay, then the strip itself.
        let middle = [sheet([-0.01, 0.01], [-0.5, 0.5], 2.0)];
        assert_eq!(offered(&ORTHO, true, &edges, &middle), [0, 1, 2]);
        // Perspective, eye at the origin: the strip x 0.1..0.2 at z = -1 covers
        // x 0.2..0.4 at z = -2, so x = 0.3 is hidden there and x = 0.15 is clear.
        let near = [sheet([0.1, 0.2], [-0.5, 0.5], -1.001)];
        let far = [(8.0, [0.3, 0.0, -2.0]), (8.0, [0.15, 0.0, -2.0])];
        assert_eq!(offered(&PERSPECTIVE, true, &far, &near), [1]);
    }

    #[test]
    fn an_edge_on_its_own_face_is_offered_before_the_face() {
        let face = [sheet([-1.0, 1.0], [-0.5, 0.0], 1.0)];
        let edge = [(0.0, [0.0, 0.0, 1.0])];
        assert_eq!(offered(&ORTHO, true, &edge, &face), [0, 1]);
    }

    #[test]
    fn faces_before_the_near_plane_and_hits_outside_the_region_do_not_count() {
        // z = 6 is in front of the near plane (z = 5): clipped, so it hides nothing.
        let clipped = [sheet([-1.0, 1.0], [-0.5, 0.5], 6.0)];
        let edge = [(0.0, [0.0, 0.0, 0.0])];
        assert_eq!(offered(&ORTHO, true, &edge, &clipped), [0]);
        // x = 2 is pixel 400, one past the last of 400; x = -2 is pixel 0.
        let sides = [(1.0, [2.0, 0.0, 0.0]), (1.0, [-2.0, 0.0, 0.0])];
        assert_eq!(offered(&ORTHO, true, &sides, &[]), [1]);
    }

    #[test]
    fn invalid_input_is_refused_and_leaves_the_output_untouched() {
        let mut good = ORTHO.to_vec();
        good.extend([0.0, 0.0, 1.0, 0.0, 400.0, 200.0, 200.0, 100.0]);
        let call = |view: &[f64], kind: u8, point: [f64; 4]| {
            let mut out = [77_u32];
            let code = unsafe {
                narwhal_pick_hits_v1(
                    view.as_ptr(),
                    0,
                    [0].as_ptr(),
                    &kind,
                    point.as_ptr(),
                    1,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    out.as_mut_ptr(),
                )
            };
            (code, out[0])
        };
        let refused = (i64::from(ERR_INPUT), 77);
        assert_eq!(call(&good, 0, [0.0; 4]), (1, 0));
        assert_eq!(call(&good, 5, [0.0; 4]), refused);
        assert_eq!(call(&good, 0, [NONE, 0.0, 0.0, 0.0]), refused);
        for (index, value) in [(0, NONE), (20, 0.0), (21, -1.0)] {
            let mut bad = good.clone();
            bad[index] = value;
            assert_eq!(call(&bad, 0, [0.0; 4]), refused);
        }
        // A singular view has no rays.
        let mut singular = good.clone();
        singular[..16].fill(0.0);
        assert_eq!(call(&singular, 0, [0.0; 4]), refused);
    }
}
