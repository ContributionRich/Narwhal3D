// SPDX-License-Identifier: GPL-3.0-or-later
//! Commands acting on picked sub-objects of exact solids (faces and edges): Move and
//! the Gumball translate them through geometry_core's exact topology-local move, as one
//! Undo record. Anything that cannot stay exact is refused by name.

use super::App;
use crate::document::Geometry;
use crate::exact;
use narwhal_host_select::PartKind;

impl App {
    /// Moves the one picked face or edge by the translation `m` (row-major); returns how
    /// many objects changed.
    pub(super) fn move_parts(&mut self, m: &[f64; 16]) -> Result<usize, String> {
        let identity_part =
            (0..3).all(|r| (0..3).all(|c| m[4 * r + c] == f64::from(u8::from(r == c))));
        if !identity_part || m[12] != 0.0 || m[13] != 0.0 || m[14] != 0.0 || m[15] != 1.0 {
            return Err(
                "rotating or scaling faces and edges of a solid is not implemented yet".into(),
            );
        }
        let v = [m[3], m[7], m[11]];
        let [(obj, kind, index)] = self.sel_parts[..] else {
            return Err("moving several faces or edges at once is not implemented yet".into());
        };
        let component = match kind {
            PartKind::Face => exact::COMPONENT_FACE,
            PartKind::Edge => exact::COMPONENT_EDGE,
            PartKind::Vertex => {
                return Err("moving a vertex of a solid is not implemented yet".into());
            }
        };
        let o = self
            .scene
            .doc
            .objects
            .get(obj as usize)
            .ok_or("the picked object is gone")?;
        let Geometry::Solid(source) = &o.geometry else {
            return Err(
                "moving faces and edges of surfaces and meshes is not implemented yet".into(),
            );
        };
        let moved = exact::move_component(source, component, index, v)?;
        let name = o.id_string();
        let n = self.history.modify(&mut self.scene.doc, &[name], |g| {
            *g = Geometry::Solid(moved.clone());
            Ok(())
        })?;
        if n > 0 {
            self.scene.rebuild();
        }
        Ok(n)
    }

    /// The bounding-box centre of the picked parts' drawn points.
    pub(super) fn parts_centre(&self) -> Option<crate::exact::P3> {
        let parts = crate::mouse::scene(&self.scene, false, &[]);
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for &(obj, kind, index) in &self.sel_parts {
            let Some(p) = parts
                .objects
                .get(obj as usize)
                .and_then(|o| o.parts.iter().find(|p| p.kind == kind && p.index == index))
            else {
                continue;
            };
            let d = &p.display;
            for q in d
                .polylines
                .iter()
                .flatten()
                .chain(d.triangles.iter().flatten())
                .chain(&d.points)
            {
                for i in 0..3 {
                    lo[i] = lo[i].min(q[i]);
                    hi[i] = hi[i].max(q[i]);
                }
            }
        }
        (lo[0] <= hi[0]).then(|| [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0))
    }
}
