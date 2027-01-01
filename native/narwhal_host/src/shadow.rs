//! DISPLAY-only Rendered ground-shadow input. Never a document geometry producer.
//! MEASURED ui.py ground_shadow_objects: one XY hull and z bounds per visible
//! meshable object. Curves, points and transient helpers cast no shadow.
use crate::tess::Shaded;
#[cfg(test)]
use narwhal_pure_core::ground_shadow::scene_shadow;
use narwhal_pure_core::ground_shadow::{
    convex_hull, scene_ground, shadow_triangles, ShadowBatch, ShadowObject,
};
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::HashMap;

/// An object's distinct XY points and z bounds, as scanned.
type OwnerPoints = (Vec<[f64; 2]>, f64, f64);

/// One object's shadow input: its distinct vertices' XY (first-use order), z bounds and hull.
struct OwnerHull {
    points: Vec<[f64; 2]>,
    low: f64,
    high: f64,
    hull: Vec<[f64; 2]>,
    /// Its shadow triangles and the ground (bits) they were made on.
    rings: Option<(u64, ShadowBatch)>,
}

/// Per-owner hulls kept across scene uploads (OURS): an owner whose vertices did not
/// change reuses its hull, so an upload sorts only the changed owners' points
/// (MEASURED 200 objects: hulling every object's triangle corners was ~130 ms per
/// scene upload on the UI thread).
#[derive(Default)]
pub(crate) struct HullCache {
    owners: HashMap<u32, OwnerHull>,
    /// Points hulled (sorted) since the cache was made: the work it saves (tests).
    pub(crate) hull_work: u64,
    /// The last shadow built, reused while no object's hull or z bounds change (the
    /// ground and the rings depend on every owner, but on nothing else).
    last: Option<ShadowBatch>,
    /// Its vertices by object: (owner, count) in order.
    runs: Vec<(u32, u32)>,
    /// Shadows built (not reused) since the cache was made (tests).
    pub(crate) shadow_builds: u64,
    /// Owners' shadow triangles made (not reused) since the cache was made (tests).
    pub(crate) ring_work: u64,
}

impl HullCache {
    /// The scene's ground shadow, equal to [`batch`].
    #[cfg(test)]
    pub(crate) fn batch(&mut self, shaded: &Shaded) -> ShadowBatch {
        self.update(shaded);
        self.last.clone().unwrap_or_default()
    }

    /// The scene's ground shadow (equal to [`batch`]) and whether it changed since the
    /// last call.
    pub(crate) fn update(&mut self, shaded: &Shaded) -> (&ShadowBatch, bool) {
        let changed = self.rebuild(shaded);
        if changed || self.last.is_none() {
            self.last = Some(self.shadow());
            self.shadow_builds += 1;
            return (self.last.as_ref().expect("built"), true);
        }
        (self.last.as_ref().expect("kept"), false)
    }

    /// The shadow the last [`HullCache::update`] gave.
    pub(crate) fn last(&self) -> &ShadowBatch {
        static NONE: ShadowBatch = ShadowBatch {
            positions: Vec::new(),
            alphas: Vec::new(),
        };
        self.last.as_ref().unwrap_or(&NONE)
    }

    /// The vertices of [`HullCache::last`] by object: (owner, count) in order.
    pub(crate) fn runs(&self) -> &[(u32, u32)] {
        &self.runs
    }

    /// Updates the per-owner hulls; true when any object's hull or bounds changed (or the
    /// input was invalid, which clears them).
    fn rebuild(&mut self, shaded: &Shaded) -> bool {
        // Each object's distinct vertices: the hull of a triangle soup's corners is the
        // hull of its distinct vertices.
        // Owners are object indices (dense): a slot per owner, not a map lookup per
        // triangle corner.
        let mut seen = vec![u32::MAX; shaded.positions.len()];
        let n = shaded.owner.iter().max().map_or(0, |&m| m as usize + 1);
        let mut objects: Vec<Option<OwnerPoints>> = vec![None; n];
        for (triangle, owner) in shaded.triangles.iter().zip(&shaded.owner) {
            let slot = &mut objects[*owner as usize];
            for index in triangle {
                let Some(p) = shaded.positions.get(*index as usize) else {
                    self.owners.clear();
                    return true;
                };
                let (points, low, high) = slot.get_or_insert_with(|| (Vec::new(), p[2], p[2]));
                *low = low.min(p[2]);
                *high = high.max(p[2]);
                let s = &mut seen[*index as usize];
                if *s != *owner {
                    *s = *owner;
                    points.push([p[0], p[1]]);
                }
            }
        }
        let mut keep = HashMap::with_capacity(objects.len());
        let mut changed = false;
        let objects = objects
            .into_iter()
            .enumerate()
            .filter_map(|(o, v)| v.map(|v| (o as u32, v)));
        for (owner, (points, low, high)) in objects {
            let entry = match self.owners.remove(&owner) {
                Some(o) if o.points == points => {
                    let moved = o.low != low || o.high != high;
                    changed |= moved;
                    OwnerHull {
                        low,
                        high,
                        rings: if moved { None } else { o.rings },
                        ..o
                    }
                }
                _ => {
                    changed = true;
                    self.hull_work += points.len() as u64;
                    OwnerHull {
                        hull: convex_hull(&points),
                        points,
                        low,
                        high,
                        rings: None,
                    }
                }
            };
            keep.insert(owner, entry);
        }
        // An owner gone changes the shadow too.
        changed |= !self.owners.is_empty();
        self.owners = keep;
        changed
    }

    /// `scene_shadow` of the owners in order, reusing each object's triangles while its
    /// hull, bounds and the ground stay (the ground moves only with the lowest object
    /// or the largest one).
    fn shadow(&mut self) -> ShadowBatch {
        let mut order: Vec<u32> = self.owners.keys().copied().collect();
        order.sort_unstable();
        let objects: Vec<ShadowObject> = order
            .iter()
            .map(|o| {
                let h = &self.owners[o];
                ShadowObject {
                    hull: &h.hull,
                    zmin: h.low,
                    zmax: h.high,
                }
            })
            .collect();
        self.runs.clear();
        let Some(z) = scene_ground(&objects) else {
            return ShadowBatch::default();
        };
        let mut out = ShadowBatch::default();
        for o in &order {
            let h = self.owners.get_mut(o).expect("listed");
            if h.rings.as_ref().is_none_or(|(g, _)| *g != z.to_bits()) {
                self.ring_work += 1;
                h.rings = Some((z.to_bits(), shadow_triangles(&h.hull, h.low, h.high, z)));
            }
            let (_, sub) = h.rings.as_ref().expect("made above");
            self.runs.push((*o, sub.positions.len() as u32));
            out.positions.extend_from_slice(&sub.positions);
            out.alphas.extend_from_slice(&sub.alphas);
        }
        out
    }
}

#[cfg(test)]
pub(crate) fn batch(shaded: &Shaded) -> ShadowBatch {
    let mut objects: BTreeMap<u32, (Vec<[f64; 2]>, f64, f64)> = BTreeMap::new();
    for (triangle, owner) in shaded.triangles.iter().zip(&shaded.owner) {
        for index in triangle {
            let Some(p) = shaded.positions.get(*index as usize) else {
                return ShadowBatch::default();
            };
            let (points, low, high) = objects.entry(*owner).or_insert((Vec::new(), p[2], p[2]));
            points.push([p[0], p[1]]);
            *low = low.min(p[2]);
            *high = high.max(p[2]);
        }
    }
    let hulls: Vec<_> = objects
        .values()
        .map(|(points, lo, hi)| (convex_hull(points), *lo, *hi))
        .collect();
    scene_shadow(
        &hulls
            .iter()
            .map(|(hull, zmin, zmax)| ShadowObject {
                hull,
                zmin: *zmin,
                zmax: *zmax,
            })
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(at: [f64; 3], size: f64, id: u32, s: &mut Shaded) {
        let b = s.positions.len() as u32;
        let [x, y, z] = at;
        s.positions.extend([
            [x, y, z],
            [x + size, y, z],
            [x + size, y + size, z + size],
            [x, y + size, z],
        ]);
        s.normals.extend([[0.0, 0.0, 1.0]; 4]);
        for t in [[b, b + 1, b + 2], [b, b + 2, b + 3]] {
            s.triangles.push(t);
            s.owner.push(id);
            s.tint.push(None);
        }
    }

    /// The cached shadow equals the one-shot scan, and a second upload with one owner
    /// changed hulls only that object's points (O(changed), not O(scene)).
    #[test]
    fn cached_hulls_equal_the_scan_and_rehull_only_changed_owners() {
        let mut s = Shaded::default();
        for k in 0..50u32 {
            quad([k as f64 * 3.0, 0.0, 0.5], 1.0 + k as f64 * 0.01, k, &mut s);
        }
        let mut cache = HullCache::default();
        let a = cache.batch(&s);
        let b = batch(&s);
        assert_eq!((a.positions, a.alphas), (b.positions, b.alphas));
        assert_eq!(
            cache.hull_work,
            50 * 4,
            "first upload hulls every distinct vertex"
        );
        // Unchanged scene: no hull rebuilt.
        let again = cache.batch(&s);
        assert_eq!(cache.hull_work, 200, "an unchanged scene hulls nothing");
        assert_eq!(
            cache.shadow_builds, 1,
            "an unchanged scene reuses its shadow"
        );
        assert_eq!(again.positions, batch(&s).positions);
        // One owner moved: only its four points are hulled again.
        for p in &mut s.positions[8..12] {
            p[0] += 0.25;
        }
        let moved = cache.batch(&s);
        assert_eq!(cache.hull_work, 204);
        assert_eq!(
            cache.ring_work, 51,
            "the ground stayed: one object's rings remade"
        );
        let scan = batch(&s);
        assert_eq!(
            (moved.positions, moved.alphas),
            (scan.positions, scan.alphas)
        );
        // A raised owner keeps its hull but its z bounds follow.
        for p in &mut s.positions[0..4] {
            p[2] += 2.0;
        }
        let raised = cache.batch(&s);
        assert_eq!(cache.hull_work, 204, "a pure z change reuses the hull");
        assert_eq!(cache.shadow_builds, 3, "but rebuilds the shadow");
        assert_eq!(raised.positions, batch(&s).positions);
        // An owner removed changes the shadow.
        let n = s.triangles.len() - 2;
        s.triangles.truncate(n);
        s.owner.truncate(n);
        s.tint.truncate(n);
        let fewer = cache.batch(&s);
        assert_eq!(cache.shadow_builds, 4);
        assert_eq!(fewer.positions, batch(&s).positions);
        // A bad index clears the shadow (as the scan does).
        s.triangles.push([0, 1, 9999]);
        s.owner.push(0);
        s.tint.push(None);
        assert!(cache.batch(&s).positions.is_empty());
        assert!(batch(&s).positions.is_empty());
    }
}
