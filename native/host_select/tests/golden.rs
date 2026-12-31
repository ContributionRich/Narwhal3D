// SPDX-License-Identifier: GPL-3.0-or-later
//! Goldens from the app's selection tests (select.py rules, pick_candidates `at`,
//! test_pick_click_local's covered/visible cases, #1031), on hand-built display data.
use narwhal_host_select::*;

/// Top view, 1 unit = 1 px, origin at (500,500), y down; depth z' = -z/1000 so
/// larger world z is NEARER (smaller depth).
fn top() -> View {
    View {
        matrix: [
            1. / 500.,
            0.,
            0.,
            0.,
            0.,
            1. / 500.,
            0.,
            0.,
            0.,
            0.,
            -0.001,
            0.,
            0.,
            0.,
            0.,
            1.,
        ],
        x0: 0.,
        y0: 0.,
        width: 1000.,
        height: 1000.,
    }
}
fn px(x: f64, y: f64) -> [f64; 2] {
    [500. + x, 500. - y]
}
fn line(id: u128, a: P3, b: P3) -> Object {
    Object {
        id,
        label: format!("L{id}"),
        group: None,
        locked: false,
        hidden: false,
        display: Display {
            polylines: vec![vec![a, b]],
            ..Default::default()
        },
        parts: vec![],
    }
}
fn point(id: u128, p: P3) -> Object {
    Object {
        id,
        label: format!("P{id}"),
        group: None,
        locked: false,
        hidden: false,
        display: Display {
            points: vec![p],
            ..Default::default()
        },
        parts: vec![],
    }
}
/// A square face at height z, with its 4 edges and 4 vertices as parts.
fn plate(id: u128, c: [f64; 2], h: f64, z: f64) -> Object {
    let q = [
        [c[0] - h, c[1] - h, z],
        [c[0] + h, c[1] - h, z],
        [c[0] + h, c[1] + h, z],
        [c[0] - h, c[1] + h, z],
    ];
    let tris = vec![[q[0], q[1], q[2]], [q[0], q[2], q[3]]];
    let mut parts = vec![Part {
        kind: PartKind::Face,
        index: 0,
        display: Display {
            triangles: tris.clone(),
            ..Default::default()
        },
    }];
    for i in 0..4 {
        parts.push(Part {
            kind: PartKind::Edge,
            index: i as u32,
            display: Display {
                polylines: vec![vec![q[i], q[(i + 1) % 4]]],
                ..Default::default()
            },
        });
        parts.push(Part {
            kind: PartKind::Vertex,
            index: i as u32,
            display: Display {
                points: vec![q[i]],
                ..Default::default()
            },
        });
    }
    Object {
        id,
        label: format!("B{id}"),
        group: None,
        locked: false,
        hidden: false,
        display: Display {
            polylines: vec![q.to_vec(), vec![q[3], q[0]]],
            triangles: tris,
            ..Default::default()
        },
        parts,
    }
}
fn sel(objects: &[u128]) -> ClickResult {
    ClickResult::Selected(Selection {
        objects: objects.to_vec(),
        parts: vec![],
    })
}
const NONE: Mods = Mods {
    shift: false,
    ctrl: false,
    alt: false,
};
const SHIFT: Mods = Mods {
    shift: true,
    ctrl: false,
    alt: false,
};
const CTRL: Mods = Mods {
    shift: false,
    ctrl: true,
    alt: false,
};

#[test]
fn apply_matches_select_py() {
    use SelectionAction::*;
    assert_eq!(apply(&[1, 2], &[3], Add), vec![1, 2, 3]);
    assert_eq!(apply(&[1, 2], &[2, 2, 3], Add), vec![1, 2, 3]);
    assert_eq!(apply(&[1, 2, 3], &[2], Remove), vec![1, 3]);
    assert_eq!(apply(&[1, 2], &[3], Replace), vec![3]);
    assert_eq!(
        apply::<u32>(&[1, 2], &[], Replace),
        Vec::<u32>::new(),
        "click away deselects"
    );
    assert_eq!(apply::<u32>(&[1, 2], &[], Add), vec![1, 2]);
    assert_eq!(apply::<u32>(&[1, 2], &[], Remove), vec![1, 2]);
}

#[test]
fn click_select_add_remove_and_clear() {
    let s = Scene {
        objects: vec![
            line(1, [0., 0., 0.], [100., 0., 0.]),
            line(2, [0., 50., 0.], [100., 50., 0.]),
        ],
        wireframe: false,
    };
    let v = top();
    let mut k = Selector::default();
    assert_eq!(k.click(&s, &v, px(50., 4.), NONE), sel(&[1]));
    assert_eq!(
        k.click(&s, &v, px(50., 7.), NONE),
        sel(&[]),
        "6 px aperture: 7 px is a click away"
    );
    k.click(&s, &v, px(50., 0.), NONE);
    assert_eq!(k.click(&s, &v, px(50., 50.), SHIFT), sel(&[1, 2]));
    assert_eq!(k.click(&s, &v, px(50., 0.), CTRL), sel(&[2]));
    assert_eq!(
        k.click(&s, &v, px(50., 200.), SHIFT),
        ClickResult::Unchanged,
        "Shift on nothing keeps the set"
    );
    assert_eq!(k.click(&s, &v, px(50., 200.), NONE), sel(&[]));
}

#[test]
fn ambiguity_opens_the_menu_and_nothing_changes_until_chosen() {
    let s = Scene {
        objects: vec![
            line(1, [0., 0., 0.], [100., 0., 0.]),
            point(2, [50., 3., 0.]),
        ],
        wireframe: false,
    };
    let v = top();
    let mut k = Selector::default();
    match k.click(&s, &v, px(50., 1.), NONE) {
        ClickResult::Menu { candidates, anchor } => {
            assert_eq!(candidates.len(), 2);
            assert_eq!(candidates[0].key, Key::Object(1), "nearer first");
            assert_eq!(
                anchor,
                [px(50., 1.)[0] + 8., px(50., 1.)[1] - 8.],
                "anchor +8,-8 from the click"
            );
            assert_eq!(
                k.selection,
                Selection::default(),
                "no change before a row is confirmed"
            );
            assert_eq!(k.choose(&s, &candidates[1], NONE), sel(&[2]));
        }
        r => panic!("{r:?}"),
    }
    // Shift keeps genuine ambiguity, then adds the chosen row
    match k.click(&s, &v, px(50., 1.), SHIFT) {
        ClickResult::Menu { candidates, .. } => {
            assert_eq!(k.choose(&s, &candidates[0], SHIFT), sel(&[2, 1]))
        }
        r => panic!("{r:?}"),
    }
}

#[test]
fn covered_objects_are_not_candidates() {
    // a point under an opaque plate is hidden by it; the plate's centre picks the plate
    let s = Scene {
        objects: vec![
            plate(1, [0., 0.], 20., 5.),
            point(2, [0., 0., 0.]),
            point(3, [40., 0., 0.]),
        ],
        wireframe: false,
    };
    let v = top();
    let mut k = Selector::default();
    assert_eq!(
        k.click(&s, &v, px(0., 0.), NONE),
        sel(&[1]),
        "covered centre is not ambiguous"
    );
    // in wireframe there is no opaque face: both are candidates
    let w = Scene {
        wireframe: true,
        ..s.clone()
    };
    assert!(matches!(
        k.click(&w, &v, px(0., 0.), NONE),
        ClickResult::Menu { .. }
    ));
    // a point ABOVE the plate stays visible: ambiguous with the plate
    let mut up = s.clone();
    up.objects[1] = point(2, [0., 0., 9.]);
    assert!(matches!(
        k.click(&up, &v, px(0., 0.), NONE),
        ClickResult::Menu { .. }
    ));
}

#[test]
fn locked_and_hidden_are_excluded_but_still_occlude() {
    let mut s = Scene {
        objects: vec![
            plate(1, [0., 0.], 20., 5.),
            point(2, [0., 0., 0.]),
            line(3, [0., 60., 0.], [100., 60., 0.]),
        ],
        wireframe: false,
    };
    s.objects[0].locked = true;
    s.objects[2].hidden = true;
    let v = top();
    let mut k = Selector::default();
    assert_eq!(
        k.click(&s, &v, px(0., 0.), NONE),
        sel(&[]),
        "locked plate not pickable, still hides the point"
    );
    assert_eq!(
        k.click(&s, &v, px(50., 60.), NONE),
        sel(&[]),
        "hidden line not pickable"
    );
    assert!(s
        .rectangle(&v, px(-200., 200.), px(200., -200.), DragMode::Window)
        .contains(&2));
    assert_eq!(
        s.rectangle(&v, px(-200., 200.), px(200., -200.), DragMode::Window),
        vec![2]
    );
}

#[test]
fn window_versus_crossing() {
    let s = Scene {
        objects: vec![
            line(1, [0., 0., 0.], [100., 0., 0.]),
            line(2, [10., 20., 0.], [30., 20., 0.]),
            line(3, [0., 200., 0.], [100., 200., 0.]),
        ],
        wireframe: false,
    };
    let v = top();
    let mut k = Selector::default();
    // left-to-right over x 0..50: Window -> only the fully enclosed line 2
    assert_eq!(
        k.rectangle(&s, &v, px(5., 30.), px(50., -10.), NONE)
            .objects,
        vec![2]
    );
    // right-to-left over the same box: Crossing -> both
    assert_eq!(
        k.rectangle(&s, &v, px(50., 30.), px(5., -10.), NONE)
            .objects,
        vec![1, 2]
    );
    // crossing a face whose edges are all outside the rectangle (rectangle inside it)
    let p = Scene {
        objects: vec![plate(7, [0., 0.], 50., 0.)],
        wireframe: false,
    };
    assert_eq!(
        p.rectangle(&v, px(20., -5.), px(10., -15.), DragMode::Crossing),
        vec![7]
    );
    assert!(p
        .rectangle(&v, px(-5., 5.), px(5., -5.), DragMode::Window)
        .is_empty());
    // Ctrl removes window hits
    let mut k2 = Selector {
        selection: Selection {
            objects: vec![1, 2],
            parts: vec![],
        },
    };
    assert_eq!(
        k2.rectangle(&s, &v, px(5., 30.), px(50., -10.), CTRL)
            .objects,
        vec![1]
    );
}

#[test]
fn press_on_object_is_a_pick_unless_alt() {
    // #1031: press inside a face, hand drifts 6 px right: still a pick, not an empty Window
    let s = Scene {
        objects: vec![plate(1, [0., 0.], 20., 0.)],
        wireframe: false,
    };
    let v = top();
    let mut k = Selector::default();
    assert_eq!(k.release(&s, &v, px(0., 0.), px(6., 0.), NONE), sel(&[1]));
    // Alt forces the rectangle: a 6 px window encloses nothing
    let mut k = Selector::default();
    assert_eq!(
        k.release(&s, &v, px(0., 0.), px(6., -1.), Mods { alt: true, ..NONE }),
        sel(&[])
    );
    // press on empty space and drag: rectangle
    let mut k = Selector::default();
    assert_eq!(
        k.release(&s, &v, px(-30., 30.), px(30., -30.), NONE),
        sel(&[1])
    );
    assert!(
        press_is_pick(px(0., 0.), px(2., 3.), false, true),
        "within 3 px is a click anyway"
    );
}

#[test]
fn groups_select_whole_but_ctrl_shift_picks_a_member() {
    let mut a = line(1, [0., 0., 0.], [100., 0., 0.]);
    let mut b = line(2, [0., 50., 0.], [100., 50., 0.]);
    a.group = Some(9);
    b.group = Some(9);
    let s = Scene {
        objects: vec![a, b, line(3, [0., -50., 0.], [100., -50., 0.])],
        wireframe: false,
    };
    let v = top();
    let mut k = Selector::default();
    assert_eq!(k.click(&s, &v, px(50., 0.), NONE), sel(&[1, 2]));
    assert_eq!(
        k.click(&s, &v, px(50., 50.), CTRL),
        sel(&[]),
        "Ctrl removes the whole group"
    );
    assert_eq!(
        s.rectangle(&v, px(-5., 5.), px(105., -5.), DragMode::Window),
        vec![1, 2],
        "rectangle expands groups"
    );
}

#[test]
fn ctrl_shift_picks_faces_edges_vertices_with_priority() {
    let s = Scene {
        objects: vec![plate(1, [0., 0.], 20., 0.)],
        wireframe: false,
    };
    let v = top();
    let mut k = Selector::default();
    let cs = Mods {
        shift: true,
        ctrl: true,
        alt: false,
    };
    // face interior far from edges: only the face
    assert_eq!(
        k.click(&s, &v, px(0., 0.), cs),
        ClickResult::Selected(Selection {
            objects: vec![],
            parts: vec![(1, PartKind::Face, 0)]
        })
    );
    // near a corner: vertex, two edges and the face -> menu ordered Vertex, Edge, Edge, Face
    match k.click(&s, &v, px(19., -19.), cs) {
        ClickResult::Menu { candidates, .. } => {
            let kinds: Vec<Key> = candidates.iter().map(|c| c.key).collect();
            assert_eq!(kinds[0], Key::Part(1, PartKind::Vertex, 1));
            assert!(matches!(kinds[1], Key::Part(1, PartKind::Edge, _)));
            assert_eq!(*kinds.last().unwrap(), Key::Part(1, PartKind::Face, 0));
        }
        r => panic!("{r:?}"),
    }
    // the same face again toggles it off
    assert_eq!(
        k.click(&s, &v, px(0., 0.), cs),
        ClickResult::Selected(Selection::default())
    );
    // the 10 px sub-object aperture
    let only_edge = k.candidates_count(&s, &v, px(30., 0.));
    assert_eq!(only_edge, 1);
}

trait Count {
    fn candidates_count(&self, s: &Scene, v: &View, p: [f64; 2]) -> usize;
}
impl Count for Selector {
    fn candidates_count(&self, s: &Scene, v: &View, p: [f64; 2]) -> usize {
        s.candidates(v, p, true).len()
    }
}

/// A large face reaching behind the eye (a close zoom) is still picked where it shows,
/// and still hides what is behind it. Eye at the origin looking down -Z (w = -z); a
/// floor y = -1 from z = +5 (behind the eye) to z = -10.
#[test]
fn a_face_reaching_behind_the_eye_is_picked_where_it_shows() {
    let v = View {
        matrix: [
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1., -0.1, 0., 0., -1., 0.,
        ],
        x0: 0.,
        y0: 0.,
        width: 1000.,
        height: 1000.,
    };
    let floor = Object {
        id: 1,
        label: "F".into(),
        group: None,
        locked: false,
        hidden: false,
        display: Display {
            triangles: vec![[[-10., -1., 5.], [10., -1., 5.], [0., -1., -10.]]],
            ..Default::default()
        },
        parts: vec![],
    };
    // A point under the floor (y = -3 at z = -2): hidden by it.
    let under = point(2, [0., -3., -6.]);
    let s = Scene {
        objects: vec![floor, under],
        wireframe: false,
    };
    // (0, -1, -2) projects to x = 500, y = 500 + 0.5 * 500 = 750.
    let c = s.candidates(&v, [500., 750.], false);
    assert_eq!(
        c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
        ["F"]
    );
    // (0, -3, -6) lands on the same pixel, behind the floor: not offered.
}
