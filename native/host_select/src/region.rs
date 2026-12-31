// SPDX-License-Identifier: GPL-3.0-or-later
//! Selection by a drawn screen region (#1729 SelFence, #1730 SelCircular, #1732 Lasso):
//! a closed polygon, a circle or an open fence, tested against the same projected
//! display the drag window tests (polylines, points, faces). OURS: a fence catches a
//! point object within [`FENCE_POINT_PX`] of it (a line of zero width meets no point).
use super::{segs_cross, tri_depth, Display, Scene, View};

/// OURS: a fence catches a point object this close to it, in pixels.
pub const FENCE_POINT_PX: f64 = 1.0;

/// A region in window pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Region {
    /// A closed polygon (the last point joins the first).
    Polygon(Vec<[f64; 2]>),
    /// A circle: centre and radius.
    Circle([f64; 2], f64),
    /// An open polyline: only what it crosses.
    Fence(Vec<[f64; 2]>),
}

fn seg_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l2 = d[0] * d[0] + d[1] * d[1];
    let t = if l2 > 0.0 {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p[0] - a[0] - t * d[0]).hypot(p[1] - a[1] - t * d[1])
}

impl Region {
    fn edges(&self) -> Vec<([f64; 2], [f64; 2])> {
        match self {
            Region::Polygon(p) => (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()])).collect(),
            Region::Fence(p) => p.windows(2).map(|w| (w[0], w[1])).collect(),
            Region::Circle(..) => Vec::new(),
        }
    }

    /// Whether the pixel lies inside (a fence has no inside).
    pub fn contains(&self, q: [f64; 2]) -> bool {
        match self {
            Region::Circle(c, r) => (q[0] - c[0]).hypot(q[1] - c[1]) <= *r,
            Region::Fence(_) => false,
            Region::Polygon(_) => {
                let mut inside = false;
                for (a, b) in self.edges() {
                    if (a[1] > q[1]) != (b[1] > q[1])
                        && q[0] < a[0] + (q[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
                    {
                        inside = !inside;
                    }
                }
                inside
            }
        }
    }

    /// Whether the segment meets the region's boundary.
    fn seg_meets_boundary(&self, a: [f64; 2], b: [f64; 2]) -> bool {
        match self {
            Region::Circle(c, r) => {
                let (da, db) = (
                    (a[0] - c[0]).hypot(a[1] - c[1]),
                    (b[0] - c[0]).hypot(b[1] - c[1]),
                );
                seg_dist(*c, a, b) <= *r && (da >= *r || db >= *r)
            }
            _ => self.edges().iter().any(|&(p, q)| segs_cross(a, b, p, q)),
        }
    }

    /// Whether a drawn segment touches the region.
    fn seg_touches(&self, a: [f64; 2], b: [f64; 2]) -> bool {
        self.contains(a) || self.contains(b) || self.seg_meets_boundary(a, b)
    }

    /// Whether a lone point is caught.
    fn point_touches(&self, p: [f64; 2]) -> bool {
        match self {
            Region::Fence(_) => self
                .edges()
                .iter()
                .any(|&(a, b)| seg_dist(p, a, b) <= FENCE_POINT_PX),
            _ => self.contains(p),
        }
    }

    /// A pixel of the region that a face wholly around it would cover.
    fn probe(&self) -> Option<[f64; 2]> {
        match self {
            Region::Circle(c, _) => Some(*c),
            Region::Polygon(p) | Region::Fence(p) => p.first().copied(),
        }
    }
}

fn xy(p: [f64; 3]) -> [f64; 2] {
    [p[0], p[1]]
}

/// Crossing: anything drawn touches the region.
fn touches(d: &Display, v: &View, r: &Region) -> bool {
    for line in &d.polylines {
        let pts: Vec<Option<[f64; 3]>> = line.iter().map(|p| v.project(*p)).collect();
        if pts.len() == 1 {
            if let Some(a) = pts[0] {
                if r.point_touches(xy(a)) {
                    return true;
                }
            }
        }
        for w in pts.windows(2) {
            if let (Some(a), Some(b)) = (w[0], w[1]) {
                if r.seg_touches(xy(a), xy(b)) {
                    return true;
                }
            }
        }
    }
    if d.points
        .iter()
        .filter_map(|p| v.project(*p))
        .any(|p| r.point_touches(xy(p)))
    {
        return true;
    }
    for t in &d.triangles {
        if let (Some(a), Some(b), Some(c)) = (v.project(t[0]), v.project(t[1]), v.project(t[2])) {
            let (a2, b2, c2) = (xy(a), xy(b), xy(c));
            if r.seg_touches(a2, b2) || r.seg_touches(b2, c2) || r.seg_touches(c2, a2) {
                return true;
            }
            if r.probe().is_some_and(|q| tri_depth(q, [a, b, c]).is_some()) {
                return true;
            }
        }
    }
    false
}

/// Window: everything drawn lies inside (no drawn segment leaves the region).
fn within(d: &Display, v: &View, r: &Region) -> bool {
    let mut any = false;
    let inside_seg = |a: Option<[f64; 3]>, b: Option<[f64; 3]>| match (a, b) {
        (Some(a), Some(b)) => {
            r.contains(xy(a)) && r.contains(xy(b)) && !r.seg_meets_boundary(xy(a), xy(b))
        }
        _ => false,
    };
    for line in &d.polylines {
        let pts: Vec<Option<[f64; 3]>> = line.iter().map(|p| v.project(*p)).collect();
        for p in &pts {
            match p {
                Some(p) if r.contains(xy(*p)) => any = true,
                _ => return false,
            }
        }
        if pts.windows(2).any(|w| !inside_seg(w[0], w[1])) {
            return false;
        }
    }
    for p in &d.points {
        match v.project(*p) {
            Some(p) if r.contains(xy(p)) => any = true,
            _ => return false,
        }
    }
    for t in &d.triangles {
        let q = t.map(|p| v.project(p));
        if !(inside_seg(q[0], q[1]) && inside_seg(q[1], q[2]) && inside_seg(q[2], q[0])) {
            return false;
        }
        any = true;
    }
    any
}

impl Scene {
    /// The objects a region catches: `window` keeps those wholly inside (a fence has no
    /// window and catches what it crosses), otherwise those touching it. Hidden and
    /// locked objects never; groups expand, as for [`Scene::rectangle`].
    pub fn region(&self, v: &View, r: &Region, window: bool) -> Vec<u128> {
        let window = window && !matches!(r, Region::Fence(_));
        let hits: Vec<u128> = self
            .objects
            .iter()
            .filter(|o| !o.hidden && !o.locked)
            .filter(|o| {
                if window {
                    within(&o.display, v, r)
                } else {
                    touches(&o.display, v, r)
                }
            })
            .map(|o| o.id)
            .collect();
        self.expand_groups(&hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Object;

    /// Pixel = (x, 200 - y).
    fn view() -> View {
        let mut matrix = [0.0; 16];
        (matrix[0], matrix[3]) = (0.01, -1.0);
        (matrix[5], matrix[7]) = (0.01, -1.0);
        (matrix[10], matrix[15]) = (1.0, 1.0);
        View {
            matrix,
            x0: 0.0,
            y0: 0.0,
            width: 200.0,
            height: 200.0,
        }
    }

    fn obj(id: u128, display: Display) -> Object {
        Object {
            id,
            label: String::new(),
            group: None,
            locked: false,
            hidden: false,
            display,
            parts: vec![],
        }
    }

    fn line(id: u128, a: [f64; 2], b: [f64; 2]) -> Object {
        obj(
            id,
            Display {
                polylines: vec![vec![[a[0], a[1], 0.0], [b[0], b[1], 0.0]]],
                ..Default::default()
            },
        )
    }

    fn point(id: u128, p: [f64; 2]) -> Object {
        obj(
            id,
            Display {
                points: vec![[p[0], p[1], 0.0]],
                ..Default::default()
            },
        )
    }

    fn scene(objects: Vec<Object>) -> Scene {
        Scene {
            objects,
            wireframe: true,
        }
    }

    /// World (x, y) -> pixel (x, 200 - y).
    fn px(p: [f64; 2]) -> [f64; 2] {
        [p[0], 200.0 - p[1]]
    }

    #[test]
    fn fence_catches_what_it_crosses() {
        // Three vertical lines at x = 20, 50, 80; a fence from x 10 to 60 crosses two.
        let s = scene(vec![
            line(0, [20.0, 10.0], [20.0, 90.0]),
            line(1, [50.0, 10.0], [50.0, 90.0]),
            line(2, [80.0, 10.0], [80.0, 90.0]),
        ]);
        let f = Region::Fence(vec![px([10.0, 50.0]), px([60.0, 50.0])]);
        assert_eq!(s.region(&view(), &f, true), vec![0, 1]);
        // A fence ending short of a line misses it.
        let f = Region::Fence(vec![px([10.0, 50.0]), px([30.0, 50.0])]);
        assert_eq!(s.region(&view(), &f, false), vec![0]);
    }

    #[test]
    fn circle_window_and_crossing() {
        let s = scene(vec![
            point(0, [50.0, 50.0]),
            point(1, [55.0, 50.0]),
            point(2, [90.0, 50.0]),
            point(3, [10.0, 10.0]),
            line(4, [40.0, 50.0], [120.0, 50.0]),
        ]);
        let c = Region::Circle(px([50.0, 50.0]), 10.0);
        // Window: the two points; the line leaves the circle.
        assert_eq!(s.region(&view(), &c, true), vec![0, 1]);
        // Crossing: the line too.
        assert_eq!(s.region(&view(), &c, false), vec![0, 1, 4]);
    }

    #[test]
    fn lasso_window_needs_the_whole_curve_inside_a_concave_loop() {
        // A U-shaped loop: the notch between x 40..60 above y 30 is outside.
        let u = Region::Polygon(
            [
                [10.0, 10.0],
                [90.0, 10.0],
                [90.0, 90.0],
                [60.0, 90.0],
                [60.0, 30.0],
                [40.0, 30.0],
                [40.0, 90.0],
                [10.0, 90.0],
            ]
            .map(px)
            .to_vec(),
        );
        let s = scene(vec![
            line(0, [20.0, 20.0], [80.0, 20.0]),
            // Both ends inside the arms, but it passes through the notch.
            line(1, [20.0, 80.0], [80.0, 80.0]),
            line(2, [50.0, 50.0], [50.0, 80.0]),
        ]);
        assert_eq!(s.region(&view(), &u, true), vec![0]);
        assert_eq!(s.region(&view(), &u, false), vec![0, 1]);
    }

    #[test]
    fn locked_and_hidden_are_never_caught() {
        let mut s = scene(vec![point(0, [50.0, 50.0]), point(1, [51.0, 50.0])]);
        s.objects[0].locked = true;
        s.objects[1].hidden = true;
        let c = Region::Circle(px([50.0, 50.0]), 10.0);
        assert!(s.region(&view(), &c, false).is_empty());
    }
}
