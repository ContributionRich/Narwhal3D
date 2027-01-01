// SPDX-License-Identifier: GPL-3.0-or-later
//! RepairMesh, typed and clicked as a user does.
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_edit::Face;

type P3 = [f64; 3];

const CUBE: [P3; 8] = [
    [0., 0., 0.],
    [1., 0., 0.],
    [1., 1., 0.],
    [0., 1., 0.],
    [0., 0., 1.],
    [1., 0., 1.],
    [1., 1., 1.],
    [0., 1., 1.],
];
const CUBE_FACES: [Face; 6] = [
    [0, 3, 2, 1],
    [4, 5, 6, 7],
    [0, 1, 5, 4],
    [1, 2, 6, 5],
    [2, 3, 7, 6],
    [3, 0, 4, 7],
];

fn stored_archive(a: &mut App, archive: std::sync::Arc<[u8]>, v: &[P3], f: &[Face]) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history.authority.as_mut().unwrap().pending_archive = Some(archive);
    let g = Geometry::Mesh {
        vertices: v.to_vec(),
        triangles: crate::app::meshcmds::drawn(f),
    };
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn add(a: &mut App, v: &[P3], f: &[Face]) -> hd::Id {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let archive = hd::build::mesh(v, f).unwrap();
    stored_archive(a, archive, v, f)
}

fn stored(a: &App, id: hd::Id) -> (Vec<P3>, Vec<Face>) {
    let doc = &a.history.authority.as_ref().unwrap().doc;
    doc.mesh_faces(id).unwrap()
}

/// The number of triangles drawn for object `k`.
fn drawn(a: &App, k: usize) -> usize {
    match &a.scene.doc.objects[k].geometry {
        Geometry::Mesh { triangles, .. } => triangles.len(),
        g => panic!("{g:?}"),
    }
}

fn undos(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

fn said(a: &App, what: &str) {
    let t = a.hud.cmd.transcript();
    assert!(t.iter().any(|l| l.contains(what)), "{what}: {t:?}");
}

/// The app with one selected mesh, RepairMesh typed.
fn begun(v: &[P3], f: &[Face]) -> (App, hd::Id, usize) {
    let mut a = app();
    let id = add(&mut a, v, f);
    let steps = undos(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "RepairMesh\n");
    (a, id, steps)
}

/// The cube with a face on three points of one line, `[0, 8, 1]`.
fn degenerate() -> (Vec<P3>, Vec<Face>) {
    let mut v = CUBE.to_vec();
    v.push([0.5, 0., 0.]);
    let mut f = CUBE_FACES.to_vec();
    f.push([0, 8, 1, 1]);
    (v, f)
}

/// The cube with a fin on its edge from 0 to 1.
fn fin() -> (Vec<P3>, Vec<Face>) {
    let mut v = CUBE.to_vec();
    v.extend([[0., -1., 0.], [1., -1., 0.]]);
    let mut f = CUBE_FACES.to_vec();
    f.push([8, 9, 1, 0]);
    (v, f)
}

/// The cube with vertices of its own for each face.
fn loose() -> (Vec<P3>, Vec<Face>) {
    let v = CUBE_FACES.iter().flatten().map(|&k| CUBE[k as usize]);
    let f = (0..6).map(|i| [0, 1, 2, 3].map(|k| 4 * i + k));
    (v.collect(), f.collect())
}

/// Acceptance: one degenerate face is reported and goes on Yes, with the vertex only it
/// used; no other vertex moves. One Undo brings it back.
#[test]
fn a_degenerate_face_is_reported_and_removed_on_yes() {
    let (v, f) = degenerate();
    let (mut a, id, steps) = begun(&v, &f);
    let prompt = a.prompt();
    assert!(prompt.starts_with("1 degenerate face in '"), "{prompt}");
    assert!(
        prompt.ends_with("Remove 1 face? Press Enter for Yes ( Yes  No ):"),
        "{prompt}"
    );
    assert_eq!(stored(&a, id), (v.clone(), f.clone()), "asked, not done");
    typed(&mut a, "Yes\n");
    said(&a, "RepairMesh: removed 1 degenerate face in '");
    assert!(a.crv_tool.is_none());
    assert_eq!(stored(&a, id), (CUBE.to_vec(), CUBE_FACES.to_vec()));
    assert_eq!((undos(&a), drawn(&a, 0)), (steps + 1, 12));
    assert_eq!(a.scene.selected, [0], "the selection stays");
    typed(&mut a, "Undo\n");
    assert_eq!(stored(&a, id), (v, f));
}

/// Acceptance: a clean mesh has no problems and leaves no Undo step.
#[test]
fn a_clean_mesh_reports_no_problems_and_records_nothing() {
    let (a, id, steps) = begun(&CUBE, &CUBE_FACES);
    said(&a, "RepairMesh: no problems found in '");
    assert!(a.crv_tool.is_none());
    assert_eq!(undos(&a), steps);
    assert_eq!(stored(&a, id), (CUBE.to_vec(), CUBE_FACES.to_vec()));
}

/// No, and Esc after an accepted step, change nothing and record nothing.
#[test]
fn no_and_esc_change_nothing() {
    let (mut v, mut f) = degenerate();
    let (mut a, id, steps) = begun(&v, &f);
    typed(&mut a, "maybe\n");
    said(&a, "RepairMesh: answer Yes or No");
    typed(&mut a, "No\n");
    // Declined, the face still lies on the edge from 0 to 1, so that edge has three. Its other
    // edges, naked now, are a crack.
    let prompt = a.prompt();
    assert!(prompt.starts_with("1 non-manifold edge in '"), "{prompt}");
    typed(&mut a, "No\n");
    assert!(a.crv_tool.is_none(), "{}", a.prompt());
    said(&a, "not changed; it has 1 degenerate face");
    assert_eq!((stored(&a, id), undos(&a)), ((v.clone(), f.clone()), steps));

    // A second problem: Esc at its question drops the first repair too.
    v.extend([[0., -1., 0.], [1., -1., 0.]]);
    f.push([9, 10, 1, 0]);
    let (mut a, id, steps) = begun(&v, &f);
    typed(&mut a, "Yes\n");
    assert!(a.prompt().contains("non-manifold"), "{}", a.prompt());
    a.curve_tool_escape();
    assert!(a.crv_tool.is_none());
    assert_eq!((stored(&a, id), undos(&a)), ((v, f), steps));
}

/// Every step in one run, each on what the one before left, stored as one Undo step.
#[test]
fn all_steps_run_in_order_as_one_undo_step() {
    // The cube without its top: its front with vertices of its own, its bottom twice, a
    // fin and a face without area.
    let (mut v, mut f) = fin();
    f.remove(1);
    v.extend([CUBE[0], CUBE[1], CUBE[5], CUBE[4], [0.5, 0., 0.]]);
    f[1] = [10, 11, 12, 13];
    f.push([1, 2, 3, 0]);
    f.push([10, 14, 11, 11]);
    let (mut a, id, steps) = begun(&v, &f);
    for (asks, answer) in [
        ("1 degenerate face in '", ""),
        ("1 duplicate face in '", ""),
        ("2 unwelded edges in '", "Yes"),
        ("1 non-manifold edge in '", ""),
    ] {
        assert!(a.prompt().starts_with(asks), "{asks}: {}", a.prompt());
        typed(&mut a, &format!("{answer}\n"));
    }
    // The fin was kept (Enter is No for edges), and beside it no border can be followed.
    said(&a, "not repaired");
    said(
        &a,
        "removed 1 degenerate face; removed 1 duplicate face; welded 2 unwelded edges in '",
    );
    said(&a, "still there: 1 non-manifold edge, 7 naked edges");
    assert_eq!(undos(&a), steps + 1);
    assert_eq!(stored(&a, id).1.len(), 6);

    // The rest in a second run: the fin goes, then the top is filled.
    a.scene.selected = vec![0];
    typed(&mut a, "RepairMesh\n");
    assert!(
        a.prompt()
            .contains("Delete 1 face hanging from them? Press Enter for No"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "y\n");
    assert!(
        a.prompt().contains("4 naked edges in '")
            && a.prompt().contains("Fill 1 hole with 2 faces?"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "y\n");
    said(
        &a,
        "deleted 1 hanging face; filled 1 hole with 2 faces in '",
    );
    let (v, f) = stored(&a, id);
    assert_eq!((v.len(), f.len(), undos(&a)), (8, 7, steps + 2));
    assert!(v.iter().all(|p| CUBE.contains(p)), "{v:?}");
    assert_eq!(drawn(&a, 0), 12);
    a.scene.selected = vec![0];
    typed(&mut a, "RepairMesh\n");
    said(&a, "no problems found in '");
}

/// The cube without its top is closed; the flat face beside it stays open, and is named.
#[test]
fn what_a_repair_leaves_is_named() {
    let mut v = CUBE.to_vec();
    v.extend([[5., 0., 0.], [6., 0., 0.], [6., 1., 0.]]);
    let mut f = CUBE_FACES.to_vec();
    f[1] = [8, 9, 10, 10];
    let (mut a, id, steps) = begun(&v, &f);
    assert!(a.prompt().starts_with("7 naked edges in '"));
    typed(&mut a, "Yes\n");
    said(&a, "filled 1 hole with 2 faces in '");
    said(&a, "; still there: 1 open border");
    assert_eq!((stored(&a, id).1.len(), undos(&a)), (8, steps + 1));
}

/// Welded: 8 vertices for 24, at their places, and normals of the welded corners. The
/// vertex colours of the vertices that stay are kept when nothing is welded.
#[test]
fn welding_shares_vertices_and_other_repairs_keep_the_colours() {
    let (v, f) = loose();
    let (mut a, id, _) = begun(&v, &f);
    assert!(
        a.prompt().contains("12 unwelded edges in '")
            && a.prompt()
                .ends_with("Weld them? Press Enter for No ( Yes  No ):"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "Yes\n");
    let (new, faces) = stored(&a, id);
    assert_eq!((new.len(), faces.len()), (8, 6));
    for (old, now) in f.iter().flatten().zip(faces.iter().flatten()) {
        assert_eq!(v[*old as usize], new[*now as usize]);
    }
    let archive = |a: &App, id| {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.geometry_archive(id).unwrap()
    };
    let normals = hd::testing::mesh_normals(&archive(&a, id))
        .unwrap()
        .vertices;
    let k = 1.0 / 3f64.sqrt();
    assert_eq!(normals.len(), 8);
    for (p, n) in new.iter().zip(&normals) {
        for i in 0..3 {
            let want = if p[i] > 0.5 { k } else { -k };
            assert!((n[i] - want).abs() < 1e-6, "{p:?} {n:?}");
        }
    }

    let (v, f) = degenerate();
    let mut a = app();
    let plain = hd::build::mesh(&v, &f).unwrap();
    let painted = hd::testing::mesh_painted(&plain).unwrap();
    let id = stored_archive(&mut a, painted.clone(), &v, &f);
    a.scene.selected = vec![0];
    typed(&mut a, "RepairMesh\nYes\n");
    let (old, _) = hd::testing::mesh_paint(&painted).unwrap();
    let (new, _) = hd::testing::mesh_paint(&archive(&a, id)).unwrap();
    assert_eq!((old.len(), &new[..]), (9, &old[..8]));
}

/// What has no repair is said with the reason, and nothing is asked or recorded.
#[test]
fn problems_without_a_repair_are_named() {
    let sheets = [[0, 1, 2, 2], [1, 0, 4, 4], [0, 1, 6, 6]];
    let (v, f) = degenerate();
    for (v, f, says) in [
        (&CUBE.to_vec(), &CUBE_FACES[..1], "4 naked edges in '"),
        (
            &CUBE.to_vec(),
            &CUBE_FACES[..1],
            "there is no hole that new faces can close",
        ),
        (&CUBE.to_vec(), &sheets[..], "no faces hang from a part"),
        (&v, &f[6..], "no face would be left"),
    ] {
        let (a, id, steps) = begun(v, f);
        said(&a, says);
        said(&a, "not changed; it has ");
        assert!(a.crv_tool.is_none(), "{says}: {}", a.prompt());
        assert_eq!((stored(&a, id).1, undos(&a)), (f.to_vec(), steps));
    }
    // Nothing is looked for in a mesh of degenerate faces only.
    let (a, ..) = begun(&v, &f[6..]);
    let t = a.hud.cmd.transcript();
    assert!(
        !t.iter()
            .any(|l| l.contains("' not changed") && l.contains("naked edge")),
        "{t:?}"
    );
    // An n-gon: not implemented yet, by name.
    let mut a = app();
    let plain = hd::build::mesh(&CUBE, &CUBE_FACES).unwrap();
    let ngon = hd::testing::mesh_with_normals(&plain, &[0, 3, 2, 1], &[0]).unwrap();
    stored_archive(&mut a, ngon, &CUBE, &CUBE_FACES);
    let steps = undos(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "RepairMesh\n");
    said(&a, "has n-gons: not implemented yet");
    assert_eq!(undos(&a), steps);
}

/// The mesh can be clicked after the command, and Yes clicked as an option; anything else
/// and two at once are refused.
#[test]
fn one_mesh_is_picked_and_nothing_else() {
    let mut a = app();
    let (v, f) = degenerate();
    let id = add(&mut a, &v, &f);
    add(&mut a, &CUBE.map(|p| [p[0] + 5.0, p[1], p[2]]), &CUBE_FACES);
    let line = Geometry::Curve(crate::geom::polyline(&[[0., 5., 0.], [1., 5., 0.]]));
    a.history.add(&mut a.scene.doc, line).unwrap();
    a.scene.rebuild();
    a.scene.selected = vec![0, 1];
    typed(&mut a, "RepairMesh\n");
    said(&a, "RepairMesh: select one mesh");
    assert_eq!(a.prompt(), "Select mesh to repair:");
    let line = a.scene.doc.objects[2].id_string();
    typed(&mut a, &format!("{line}\n"));
    said(&a, "is not a mesh");
    let (x, y) = crate::snap::project(a.scene.camera(), [0.5, 0.5, 0.5]).unwrap();
    a.click(x, y);
    assert!(a.prompt().contains("degenerate"), "{}", a.prompt());
    // A click in the view answers nothing.
    a.click(x, y);
    assert!(a.prompt().contains("degenerate"), "{}", a.prompt());
    a.curve_tool_option("Yes", None);
    assert_eq!(stored(&a, id).1, CUBE_FACES);
}

/// Acceptance: the command line runs it, it has a help line, and a menu row named for it
/// runs it.
#[test]
fn the_command_line_help_and_a_menu_reach_it() {
    use narwhal_host_chrome::content::MenuRow;
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let (_, mesh) = menus.iter().find(|(n, _)| *n == "Mesh").unwrap();
    let here = |rows: &[MenuRow]| {
        rows.iter().any(|r| {
            matches!(r, MenuRow::Item { label, command: Some(c), enabled: true }
                if label == "Repair Mesh" && c == "repairmesh")
        })
    };
    let row = mesh.iter().any(|r| {
        matches!(r, MenuRow::Submenu { label, rows, enabled: true }
            if label == "Mesh Edit" && here(rows))
    });
    // The old row for the whole group of commands is not a second way to run this one.
    let old = mesh
        .iter()
        .any(|r| matches!(r, MenuRow::Item { command: Some(c), .. } if c == "repairmesh"));
    let reached = (
        crate::app::HOST_RUN_COMMANDS.contains(&"RepairMesh"),
        crate::app::HOST_DISPATCH_KEYS.contains(&"repairmesh"),
        crate::help_lines::HELP
            .iter()
            .any(|(k, _)| *k == "RepairMesh"),
        row,
        old,
    );
    assert_eq!(reached, (true, true, true, true, false));
}
