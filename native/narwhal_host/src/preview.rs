// SPDX-License-Identifier: GPL-3.0-or-later
//! Shaded DRAG previews (display only, never geometry): the selection's display
//! triangles under the running Gumball matrix, and a Gumball extrusion's side strips.
//! They are rebuilt from the display mesh on every pointer move; the exact edit happens
//! at release (the exact-geometry rule: a viewport mesh only draws).
use crate::tess::{Shaded, Wires, P3};

/// A disposable draw layer, deliberately not a document object or geometry archive.
/// Only Scene::set_preview replaces it; callers may read it for GPU upload, but
/// cannot insert objects or mutate the authoritative scene through this layer.
///
/// A Gumball move keeps the selection's triangles UNMOVED with the running matrix
/// ([`TransientPreview::moved`]): the renderer draws them under it, so a pointer move
/// rewrites one matrix instead of rebuilding and uploading every moved triangle
/// (MEASURED 200 objects, all selected: ~17 ms per pointer move, which starved frames).
#[derive(Clone, Debug, Default)]
pub struct TransientPreview {
    shaded: Shaded,
    /// The world-space matrix the triangles draw under (None: as stored).
    matrix: Option<[f64; 16]>,
    /// What the stored moved triangles were taken from: the owners and the display
    /// generation ([`crate::Scene::shaded_generation`]).
    source: Option<(Vec<u32>, u64)>,
    /// Times the moved triangles were (re)built (tests: once per drag, not per move).
    pub(crate) builds: u64,
}

impl std::ops::Deref for TransientPreview {
    type Target = Shaded;
    fn deref(&self) -> &Shaded {
        &self.shaded
    }
}

const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

impl TransientPreview {
    pub(crate) fn replace(&mut self, next: Shaded) -> bool {
        if next.triangles.is_empty() && self.shaded.triangles.is_empty() {
            self.matrix = None;
            self.source = None;
            return false;
        }
        self.shaded = next;
        self.matrix = None;
        self.source = None;
        true
    }

    /// `owners`' triangles from `shaded` (display generation `generation`) under `m`.
    /// Returns true when the triangles were rebuilt (they need an upload), false when
    /// only the matrix changed.
    pub(crate) fn moved(
        &mut self,
        shaded: &Shaded,
        generation: u64,
        owners: &[u32],
        m: &[f64; 16],
    ) -> bool {
        self.matrix = Some(*m);
        if self
            .source
            .as_ref()
            .is_some_and(|(o, g)| o == owners && *g == generation)
        {
            return false;
        }
        self.shaded = transformed(shaded, owners, &IDENTITY);
        self.source = Some((owners.to_vec(), generation));
        self.builds += 1;
        true
    }

    /// The matrix the triangles draw under (None: as stored).
    pub fn matrix(&self) -> Option<[f64; 16]> {
        self.matrix
    }

    /// The positions as drawn (under the matrix).
    pub fn world_positions(&self) -> Vec<P3> {
        match &self.matrix {
            Some(m) => self.shaded.positions.iter().map(|p| apply(m, *p)).collect(),
            None => self.shaded.positions.clone(),
        }
    }

    /// The normals as drawn (under the matrix's cofactors, unit length).
    pub fn world_normals(&self) -> Vec<P3> {
        match &self.matrix {
            Some(m) => self.shaded.normals.iter().map(|n| normal(m, *n)).collect(),
            None => self.shaded.normals.clone(),
        }
    }
}

/// Which object indices are in a list, answered in O(1): the per-triangle and per-wire
/// loops of a drag preview asked `list.contains` instead, O(triangles x selected) on
/// every pointer move (MEASURED 200 objects, all selected: ~11 ms per Gumball drag move).
pub struct Owners(Vec<bool>);

impl Owners {
    pub fn new(owners: &[u32]) -> Owners {
        let n = owners.iter().max().map_or(0, |&m| m as usize + 1);
        let mut set = vec![false; n];
        for &k in owners {
            set[k as usize] = true;
        }
        Owners(set)
    }

    pub fn contains(&self, k: u32) -> bool {
        self.0.get(k as usize).copied().unwrap_or(false)
    }
}

fn apply(m: &[f64; 16], p: P3) -> P3 {
    [0, 1, 2].map(|r| m[4 * r] * p[0] + m[4 * r + 1] * p[1] + m[4 * r + 2] * p[2] + m[4 * r + 3])
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(v: P3) -> P3 {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if n > 0.0 {
        v.map(|c| c / n)
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// The normal under the affine `m`: transformed by its linear part's cofactor matrix
/// (the inverse transpose up to scale), which keeps it perpendicular under non-uniform
/// scale and flips it with a mirror.
fn normal(m: &[f64; 16], n: P3) -> P3 {
    let c = |r: usize| [m[4 * r], m[4 * r + 1], m[4 * r + 2]];
    let (r0, r1, r2) = (c(0), c(1), c(2));
    // Columns of the cofactor matrix are cross products of the rows.
    let cof = [cross(r1, r2), cross(r2, r0), cross(r0, r1)];
    unit([0, 1, 2].map(|i| cof[i][0] * n[0] + cof[i][1] * n[1] + cof[i][2] * n[2]))
}

/// The triangles of `owners` from `shaded`, moved by `m` (owner indices kept).
pub fn transformed(shaded: &Shaded, owners: &[u32], m: &[f64; 16]) -> Shaded {
    let mut out = Shaded::default();
    let owners = Owners::new(owners);
    // Each source vertex's index in `out` (first use order), u32::MAX: not yet used.
    let mut map = vec![u32::MAX; shaded.positions.len()];
    for (k, t) in shaded.triangles.iter().enumerate() {
        if !owners.contains(shaded.owner[k]) {
            continue;
        }
        let tri = t.map(|i| {
            let at = &mut map[i as usize];
            if *at == u32::MAX {
                out.positions.push(apply(m, shaded.positions[i as usize]));
                out.normals.push(normal(m, shaded.normals[i as usize]));
                *at = (out.positions.len() - 1) as u32;
            }
            *at
        });
        out.triangles.push(tri);
        out.owner.push(shaded.owner[k]);
        out.tint.push(shaded.tint.get(k).copied().flatten());
    }
    out
}

/// A Gumball extrusion's sides: every display polyline of `owners` swept by `v`, as
/// quads (two triangles each) with their face normals.
pub fn extruded(wires: &Wires, owners: &[u32], v: P3) -> Shaded {
    let mut out = Shaded::default();
    let owners = Owners::new(owners);
    for k in 0..wires.owner.len() {
        if !owners.contains(wires.owner[k]) {
            continue;
        }
        let pts = &wires.points[wires.offsets[k] as usize..wires.offsets[k + 1] as usize];
        for s in pts.windows(2) {
            let (a, b) = (s[0], s[1]);
            let a2 = [a[0] + v[0], a[1] + v[1], a[2] + v[2]];
            let b2 = [b[0] + v[0], b[1] + v[1], b[2] + v[2]];
            let n = unit(cross([b[0] - a[0], b[1] - a[1], b[2] - a[2]], v));
            let base = out.positions.len() as u32;
            out.positions.extend([a, b, b2, a2]);
            out.normals.extend([n; 4]);
            for t in [[base, base + 1, base + 2], [base, base + 2, base + 3]] {
                out.triangles.push(t);
                out.owner.push(wires.owner[k]);
                out.tint.push(None);
            }
        }
    }
    out
}

/// The preview of ONE face extruded by `v`: the walls over its outline (the edges that only
/// one of its display triangles has) and the face at its far end.
pub fn extruded_face(face: &[[P3; 3]], owner: u32, v: P3) -> Shaded {
    let bits = |p: P3| p.map(f64::to_bits);
    let mut uses = std::collections::HashMap::new();
    let edges = || {
        face.iter()
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
    };
    let key = |a: P3, b: P3| {
        let (a, b) = (bits(a), bits(b));
        if a < b {
            (a, b)
        } else {
            (b, a)
        }
    };
    for (a, b) in edges() {
        *uses.entry(key(a, b)).or_insert(0) += 1;
    }
    let moved = |p: P3| [p[0] + v[0], p[1] + v[1], p[2] + v[2]];
    let mut out = Shaded::default();
    let mut add = |points: &[P3], n: P3| {
        let base = out.positions.len() as u32;
        out.positions.extend_from_slice(points);
        out.normals.extend(points.iter().map(|_| n));
        for k in 2..points.len() as u32 {
            out.triangles.push([base, base + k - 1, base + k]);
            out.owner.push(owner);
            out.tint.push(None);
        }
    };
    let across = |a: P3, b: P3| [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    for (a, b) in edges().filter(|&(a, b)| uses[&key(a, b)] == 1) {
        add(&[a, b, moved(b), moved(a)], unit(cross(across(a, b), v)));
    }
    for t in face {
        let n = unit(cross(across(t[0], t[1]), across(t[0], t[2])));
        add(&t.map(moved), n);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(owner: u32) -> Shaded {
        Shaded {
            face_spans: Vec::new(),
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            triangles: vec![[0, 1, 2]],
            owner: vec![owner],
            tint: vec![None],
            ..Default::default()
        }
    }

    /// A square of two triangles: a wall over each side, none over the diagonal, and the
    /// far face; every normal stands square on its triangle.
    #[test]
    fn an_extruded_face_has_walls_on_its_outline_only() {
        let [a, b, c, d] = [[0.0; 3], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 2.0, 0.0]];
        let s = extruded_face(&[[a, b, c], [a, c, d]], 7, [1.0, 0.0, 3.0]);
        assert_eq!(s.triangles.len(), 4 * 2 + 2);
        assert!(s.owner.iter().all(|o| *o == 7));
        let far = s.positions.iter().filter(|p| p[2] == 3.0).count();
        assert_eq!(far, 4 * 2 + 2 * 3);
        for t in &s.triangles {
            let [p, q, r] = t.map(|k| s.positions[k as usize]);
            let side = |a: P3, b: P3| [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let n = unit(cross(side(p, q), side(p, r)));
            let given = s.normals[t[0] as usize];
            let along: f64 = (0..3).map(|i| n[i] * given[i]).sum();
            assert!((along - 1.0).abs() < 1e-12, "{n:?} {given:?}");
        }
    }

    #[test]
    fn only_the_selection_moves_and_normals_stay_perpendicular() {
        let mut s = quad(0);
        let other = quad(1);
        s.positions.extend(other.positions);
        s.normals.extend(other.normals);
        s.triangles.push([3, 4, 5]);
        s.owner.push(1);
        s.tint.push(None);
        // Non-uniform scale x2 then a shear-free rotation: the plane z=0 stays z=0 after
        // scaling; translate +5 in z.
        let m = [
            2., 0., 0., 0., 0., 1., 0., 0., 0., 0., 3., 5., 0., 0., 0., 1.,
        ];
        let p = transformed(&s, &[0], &m);
        assert_eq!(p.triangles.len(), 1);
        assert_eq!(p.owner, vec![0]);
        assert_eq!(p.positions[1], [2.0, 0.0, 5.0]);
        assert_eq!(p.normals[0], [0.0, 0.0, 1.0]);
        // A tilted face under non-uniform scale: the normal follows the inverse transpose.
        let mut t = quad(0);
        t.normals = vec![unit([1.0, 0.0, 1.0]); 3];
        let n = transformed(&t, &[0], &m).normals[0];
        let e = unit([0.5, 0.0, 1.0 / 3.0]);
        assert!((0..3).all(|i| (n[i] - e[i]).abs() < 1e-12), "{n:?}");
    }

    #[test]
    fn an_extrusion_preview_is_the_swept_strip() {
        let w = Wires {
            points: vec![[0.0; 3], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0]],
            offsets: vec![0, 3],
            owner: vec![4],
            tint: vec![None],
            solid_edge: vec![],
            ..Default::default()
        };
        let s = extruded(&w, &[4], [0.0, 0.0, 3.0]);
        assert_eq!(s.triangles.len(), 4);
        assert_eq!(
            &s.positions[..4],
            &[[0.0; 3], [2.0, 0.0, 0.0], [2.0, 0.0, 3.0], [0.0, 0.0, 3.0]]
        );
        assert_eq!(s.normals[0], [0.0, -1.0, 0.0]);
        assert!(extruded(&w, &[0], [0.0, 0.0, 3.0]).triangles.is_empty());
    }

    /// The list-membership form these previews had (O(triangles x selected)), kept as
    /// the reference: the owner-set form must give the identical preview.
    fn by_list(shaded: &Shaded, owners: &[u32], m: &[f64; 16]) -> Shaded {
        let mut out = Shaded::default();
        let mut map = std::collections::HashMap::new();
        for (k, t) in shaded.triangles.iter().enumerate() {
            if !owners.contains(&shaded.owner[k]) {
                continue;
            }
            let tri = t.map(|i| {
                *map.entry(i).or_insert_with(|| {
                    out.positions.push(apply(m, shaded.positions[i as usize]));
                    out.normals.push(normal(m, shaded.normals[i as usize]));
                    (out.positions.len() - 1) as u32
                })
            });
            out.triangles.push(tri);
            out.owner.push(shaded.owner[k]);
            out.tint.push(shaded.tint.get(k).copied().flatten());
        }
        out
    }

    /// 40 objects of shared-vertex strips, owners interleaved; several selections
    /// (unsorted, the last object, an index past every owner, none).
    #[test]
    fn the_owner_set_preview_is_the_list_preview() {
        let mut s = Shaded::default();
        for k in 0..120u32 {
            let x = k as f64;
            s.positions
                .extend([[x, 0.0, 0.0], [x, 1.0, 0.5], [x + 1.0, 0.0, 0.25]]);
            s.normals
                .extend([[0.0, 0.0, 1.0], [0.0, 0.6, 0.8], [1.0, 0.0, 0.0]]);
        }
        let n = s.positions.len() as u32;
        for t in 0..300u32 {
            let a = (t * 7) % n;
            s.triangles.push([a, (a + 1) % n, (t * 13 + 2) % n]);
            s.owner.push((t * 11) % 40);
            s.tint.push((t % 5 == 0).then_some([255, 0, 0, 255]));
        }
        let m = [
            0., -2., 0., 3., 1., 0., 0., -1., 0., 0., 0.5, 2., 0., 0., 0., 1.,
        ];
        for owners in [
            vec![39, 3, 17, 0],
            vec![39],
            vec![5, 200],
            vec![],
            (0..40).collect(),
        ] {
            let got = transformed(&s, &owners, &m);
            let want = by_list(&s, &owners, &m);
            assert_eq!(got.triangles, want.triangles, "{owners:?}");
            assert_eq!(got.positions, want.positions, "{owners:?}");
            assert_eq!(got.normals, want.normals, "{owners:?}");
            assert_eq!(got.owner, want.owner, "{owners:?}");
            assert_eq!(got.tint, want.tint, "{owners:?}");
            if !owners.is_empty() && owners != [5, 200] {
                assert!(
                    !got.triangles.is_empty(),
                    "fixture: {owners:?} has triangles"
                );
            }
        }
        let o = Owners::new(&[4, 1]);
        assert_eq!(
            (0..7).map(|k| o.contains(k)).collect::<Vec<_>>(),
            [false, true, false, false, true, false, false]
        );
    }
}

/// A live Picture placement: shared decoded image and disposable world-space corners.
/// It has no object ID and is neither saved nor considered by document picking.
#[derive(Clone, Debug, PartialEq)]
pub struct PicturePreview {
    pub image: std::sync::Arc<crate::document::Picture>,
    pub corners: [[f64; 3]; 4],
}
