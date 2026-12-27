// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact solids with recipe trees of depth 1 to 8, written as a document (#1266).
//! Shared by the benchmark and by `tests/open_solids.rs`.
use narwhal_host::authority::Authority;
use narwhal_host::exact::Source;
use serde_json::{json, Value};
use std::path::Path;

pub const DEPTHS: usize = 8;

fn boolean(op: &str, a: Value, b: Value) -> Value {
    json!({"kind": "boolean", "op": op, "a": a, "b": b})
}

fn placed(mut tree: Value, x: f64, y: f64, z: f64) -> Value {
    tree["xform"] = json!([1, 0, 0, x, 0, 1, 0, y, 0, 0, 1, z, 0, 0, 0, 1]);
    tree
}

fn cylinder(radius: f64, height: f64, at: [f64; 3]) -> Value {
    let c = json!({"kind": "cylinder", "radius": radius, "height": height});
    placed(c, at[0], at[1], at[2])
}

/// Solid `k`: a box or an extruded L, then one more operation per level (a fillet, holes,
/// a boss, a slot, a rib), placed in a grid. Depth is `1 + k % 8`. The tools are the same
/// in every solid, and every third solid from the 24th on is a copy of an earlier one.
pub fn recipe(k: usize) -> Value {
    let mut own = k;
    while own >= 24 && own % 3 == 2 {
        own -= 24;
    }
    let dx = 12.0 + 0.01 * own as f64;
    let mut tree = if own.is_multiple_of(2) {
        json!({"kind": "box", "dx": dx, "dy": 8, "dz": 4})
    } else {
        json!({"kind": "extrusion", "dir": [0, 0, 4], "profile": {"ctype": "polyline",
            "points": [[0,0,0],[dx,0,0],[dx,8,0],[9,8,0],[9,10,0],[0,10,0],[0,0,0]]}})
    };
    for level in 1..depth(k) {
        tree = match level {
            1 => json!({"kind": "fillet", "a": tree, "edges": [1], "size": 0.5}),
            2 => boolean("DIFFERENCE", tree, cylinder(0.75, 6.0, [2.0, 2.0, -1.0])),
            3 => boolean("UNION", tree, cylinder(1.5, 3.0, [6.0, 4.0, 3.0])),
            4 => boolean("DIFFERENCE", tree, cylinder(0.5, 9.0, [6.0, 4.0, -1.0])),
            5 => {
                let slot = json!({"kind": "box", "dx": 1, "dy": 3, "dz": 2});
                boolean("DIFFERENCE", tree, placed(slot, 9.5, 2.5, 3.0))
            }
            6 => {
                let rib = json!({"kind": "box", "dx": 0.5, "dy": 4, "dz": 1.5});
                boolean("UNION", tree, placed(rib, 3.5, 2.0, 3.0))
            }
            _ => boolean("DIFFERENCE", tree, cylinder(0.75, 6.0, [2.0, 6.0, -1.0])),
        };
    }
    placed(tree, (k % 20) as f64 * 16.0, (k / 20) as f64 * 14.0, 0.0)
}

pub fn depth(k: usize) -> usize {
    1 + k % DEPTHS
}

/// Writes `solids` as `path` (`.3dm` or `.narwhal`).
pub fn write(solids: std::ops::Range<usize>, path: &Path) {
    let mut authority = Authority::new().unwrap();
    let layer = authority.layer().unwrap();
    let objects: Vec<_> = solids
        .map(|k| {
            let source = Source::Recipe(recipe(k).to_string());
            authority
                .master_object(&source, layer)
                .unwrap_or_else(|e| panic!("solid {k}: {e}"))
        })
        .collect();
    authority
        .step("Solids", |t| {
            objects
                .into_iter()
                .try_for_each(|o| t.add_object(o).map(|_| ()))
        })
        .unwrap();
    if path.extension().is_some_and(|e| e == "narwhal") {
        authority.doc.save_narwhal(path).unwrap();
    } else {
        authority.doc.save_3dm(path).unwrap();
    }
}
