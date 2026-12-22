//! DISPLAY-only Rendered ground-shadow input. Never a document geometry producer.
//! MEASURED ui.py ground_shadow_objects: one XY hull and z bounds per visible
//! meshable object. Curves, points and transient helpers cast no shadow.
use crate::tess::Shaded;
use narwhal_pure_core::ground_shadow::{convex_hull, scene_shadow, ShadowBatch, ShadowObject};
use std::collections::BTreeMap;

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
