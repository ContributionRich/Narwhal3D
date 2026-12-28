// SPDX-License-Identifier: GPL-3.0-or-later
//! The solids of the frame time measurement (#1264), always the same: boxes, cylinders and
//! boxes with four filleted edges on a square grid, as exact closed breps.
use narwhal_host_document as hd;

/// A closed curve of lines and quarter circles as one exact rational quadratic: the
/// `w` x `d` rectangle from `(x, y)` with its corners rounded by `r`.
fn rounded(x: f64, y: f64, w: f64, d: f64, r: f64) -> Vec<u8> {
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let mut cv = Vec::new();
    // Around each corner: where its arc begins, the corner itself, where the arc ends.
    let corners = [
        ([x + w, y], [-r, 0.0], [0.0, r]),
        ([x + w, y + d], [0.0, -r], [-r, 0.0]),
        ([x, y + d], [r, 0.0], [0.0, -r]),
        ([x, y], [0.0, r], [r, 0.0]),
    ];
    let mut point = |p: [f64; 2], weight: f64| {
        cv.extend([p[0] * weight, p[1] * weight, 0.0, weight]);
    };
    let first = [corners[0].0[0] + corners[0].1[0], corners[0].0[1]];
    point(first, 1.0);
    for k in 0..4 {
        let (c, _, to) = corners[k];
        let (next, from, _) = corners[(k + 1) % 4];
        let end = [c[0] + to[0], c[1] + to[1]];
        let start = [next[0] + from[0], next[1] + from[1]];
        point(c, half);
        point(end, 1.0);
        if end != start {
            point([(end[0] + start[0]) / 2.0, (end[1] + start[1]) / 2.0], 1.0);
            point(start, 1.0);
        }
    }
    let spans = (cv.len() / 4 - 1) / 2;
    let knots: Vec<f64> = (0..=spans).flat_map(|k| [k as f64; 2]).collect();
    let points = (cv.len() / 4) as i32;
    let curve = hd::build::nurbs_curve(3, true, 3, points, &cv, &knots);
    curve.unwrap().to_vec()
}

pub fn document(count: usize) -> hd::Document {
    let mut doc = hd::Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let side = (count as f64).sqrt().ceil() as usize;
    let mut objects = Vec::new();
    for k in 0..count {
        let (x, y) = ((k % side) as f64 * 3.0, (k / side) as f64 * 3.0);
        let height = 1.0 + (k % 4) as f64 * 0.5;
        let solid = match k % 3 {
            0 => hd::build::brep_box([0, 1, 2, 3, 4, 5, 6, 7].map(|c| {
                let (i, j) = [(0., 0.), (2., 0.), (2., 2.), (0., 2.)][c % 4];
                [x + i, y + j, (c / 4) as f64 * height]
            })),
            1 => hd::build::extrusion(&rounded(x, y, 2.0, 2.0, 1.0), &[], height),
            _ => hd::build::extrusion(&rounded(x, y, 2.0, 2.0, 0.4), &[], height),
        };
        objects.push(doc.new_object(solid.unwrap(), layer).unwrap());
    }
    let mut t = doc.begin("Fixture");
    for o in objects {
        t.add_object(o).unwrap();
    }
    t.commit();
    doc
}
