// SPDX-License-Identifier: GPL-3.0-or-later
//! The large document of the open and save measurements (#1263), always the same: curves,
//! surfaces, boxes, meshes and points on 50 layers, and nested blocks (1 object in 100).
use narwhal_host_document as hd;

pub fn document(count: usize) -> hd::Document {
    let mut doc = hd::Document::new().unwrap();
    let settings = doc.layers()[0].clone();
    let mut t = doc.begin("Fixture");
    let layers: Vec<_> = (0..50)
        .map(|k| {
            t.add_layer_path(&format!("Layer {k:02}"), &settings)
                .unwrap()
        })
        .collect();
    t.commit();
    let mut objects = Vec::new();
    for k in 0..count * 99 / 100 {
        let (x, y) = ((k % 100) as f64 * 10.0, (k / 100) as f64 * 10.0);
        let at = |i: f64, j: f64, z: f64| [x + i, y + j, z];
        let bytes = match k % 5 {
            0 => {
                let cv: Vec<f64> = (0..12)
                    .flat_map(|i| at(i as f64 * 0.7, ((i * 7 + k) % 5) as f64, (i % 3) as f64))
                    .collect();
                let knots: Vec<f64> = (0..14).map(|i| (i as f64 - 2.0).clamp(0.0, 9.0)).collect();
                hd::build::nurbs_curve(3, false, 4, 12, &cv, &knots)
            }
            1 => {
                let cv: Vec<f64> = (0..36)
                    .flat_map(|i| {
                        let (u, v) = (i / 6, i % 6);
                        at(u as f64, v as f64, ((u * v + k) % 4) as f64 * 0.3)
                    })
                    .collect();
                let knots: Vec<f64> = (0..8).map(|i| (i as f64 - 2.0).clamp(0.0, 3.0)).collect();
                hd::build::nurbs_surface(false, [4, 4], [6, 6], &cv, &knots, &knots)
            }
            2 => hd::build::brep_box([0, 1, 2, 3, 4, 5, 6, 7].map(|c| {
                let (i, j) = [(0., 0.), (5., 0.), (5., 4.), (0., 4.)][c % 4];
                at(i, j, (c / 4) as f64 * 3.0)
            })),
            3 => {
                let v: Vec<_> = (0..81)
                    .map(|i| {
                        at(
                            (i / 9) as f64,
                            (i % 9) as f64,
                            ((i * 5 + k) % 7) as f64 * 0.2,
                        )
                    })
                    .collect();
                let f: Vec<[u32; 4]> = (0..64u32)
                    .map(|q| (q / 8) * 9 + q % 8)
                    .map(|i| [i, i + 9, i + 10, i + 1])
                    .collect();
                hd::build::mesh(&v, &f)
            }
            _ => hd::build::point(at(1.0, 1.0, 1.0)),
        };
        let mut object = doc.new_object(bytes.unwrap(), layers[k % 50]).unwrap();
        object.id = hd::Id((k as u128 + 1).to_be_bytes());
        objects.push(object);
    }
    let mut t = doc.begin("Fixture");
    let ids: Vec<_> = objects
        .into_iter()
        .map(|o| t.add_object(o).unwrap())
        .collect();
    // Blocks of five objects, blocks of those, and instances of the outer ones.
    let place = |k: usize| {
        let mut m = [0.0; 16];
        (0..4).for_each(|i| m[i * 5] = 1.0);
        (m[3], m[7]) = ((k % 100) as f64 * 12.0, -20.0 - (k / 100) as f64 * 12.0);
        m
    };
    for b in 0..4 {
        let (_, inner) = t
            .create_block(&format!("Part {b}"), [0.0; 3], &ids[b * 5..b * 5 + 5])
            .unwrap();
        let (outer, _) = t
            .create_block(&format!("Group {b}"), [0.0; 3], &[inner])
            .unwrap();
        for k in 0..count / 400 {
            t.insert(outer, &place(k * 4 + b), layers[b]).unwrap();
        }
    }
    t.commit();
    doc
}
