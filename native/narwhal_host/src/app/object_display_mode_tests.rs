// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::tests::{app, typed};
use super::*;
use crate::render::{Gpu, Offscreen, Renderer};
use crate::{camera, snap, viewport_id};

const SHADED: Option<Mode> = Some(Mode::Shaded);
const WIREFRAME: Option<Mode> = Some(Mode::Wireframe);

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

fn steps(a: &App) -> usize {
    doc(a).undo_count()
}

fn said(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn select(a: &mut App, ids: &[[u8; 16]]) {
    a.scene.selected.clear();
    a.scene.reselect(ids);
    a.sync();
}

fn run(a: &mut App, ids: &[[u8; 16]], command: &str) {
    select(a, ids);
    typed(a, &format!("{command}\n"));
}

/// An app with `n` 2 x 2 x 2 boxes along x, 6 apart.
fn boxes(n: usize) -> (App, Vec<[u8; 16]>) {
    let mut a = app();
    for k in 0..n {
        typed(
            &mut a,
            &format!("Box\n{},0,0\n{},2,0\n2\n", 6 * k, 6 * k + 2),
        );
    }
    let ids: Vec<_> = a.scene.doc.objects.iter().map(|o| o.id).collect();
    assert_eq!(ids.len(), n, "{:?}", a.hud.cmd.transcript());
    (a, ids)
}

/// The modes object `id` draws in, view by view.
fn drawn(a: &App, id: [u8; 16]) -> Vec<Option<Mode>> {
    let own = a.scene.own_modes();
    let k = a.scene.doc.objects.iter().position(|o| o.id == id).unwrap();
    (a.scene.views.iter())
        .map(|v| own.of(v.id).get(k).copied().flatten())
        .collect()
}

fn stored(d: &hd::Document, id: [u8; 16]) -> Vec<(hd::Id, hd::Id)> {
    d.object(hd::Id(id))
        .unwrap()
        .attributes
        .display_modes
        .clone()
}

#[test]
fn wireframe_on_a_box_in_a_shaded_view_survives_save_and_reopen_in_one_undo_step() {
    let (mut a, ids) = boxes(2);
    let n = steps(&a);
    // As the document gives it: a new box may list its faces in another order.
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    let shape = a.scene.doc.objects[0].geometry.clone();
    run(
        &mut a,
        &[ids[0]],
        "SetObjectDisplayMode Mode=Wireframe Viewport=All",
    );
    assert_eq!(
        said(&a),
        "SetObjectDisplayMode: 1 object(s) set to Wireframe in all viewports"
    );
    assert_eq!(steps(&a), n + 1);
    assert_eq!(drawn(&a, ids[0]), [WIREFRAME; 4]);
    assert_eq!(drawn(&a, ids[1]), [None; 4]);
    assert!(a.scene.views.iter().all(|v| v.mode == Mode::Shaded));
    assert_eq!(a.scene.doc.objects[0].geometry, shape, "geometry unchanged");
    assert_eq!(a.scene.selected_ids(), [ids[0]], "still selected");
    assert!(
        a.scene.keep_after_rebuild.is_empty(),
        "the display is rebuilt"
    );
    // The same again changes nothing and is no Undo step.
    typed(&mut a, "SetObjectDisplayMode Wireframe Viewport=All\n");
    assert_eq!(said(&a), "SetObjectDisplayMode: nothing to change");
    assert_eq!(steps(&a), n + 1);

    let dir = std::env::temp_dir().join(format!("narwhal-object-mode-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let authority = a.history.authority.as_mut().unwrap();
    authority.doc.save_3dm(&dir.join("a.3dm")).unwrap();
    authority.doc.save_narwhal(&dir.join("a.narwhal")).unwrap();
    for again in [
        hd::Document::open_3dm(&dir.join("a.3dm")).unwrap(),
        hd::Document::open_narwhal(&dir.join("a.narwhal")).unwrap(),
    ] {
        assert_eq!(
            stored(&again, ids[0]),
            [(hd::Id::NIL, Mode::Wireframe.document_id())]
        );
        assert_eq!(stored(&again, ids[1]), []);
        let shown = crate::authority::display_cache(&again).unwrap();
        let scene = crate::Scene::new(shown, 400.0, 400.0);
        assert_eq!(scene.own_modes().of(1), [WIREFRAME, None]);
    }
    let _ = std::fs::remove_dir_all(&dir);

    typed(&mut a, "Undo\n");
    assert_eq!(drawn(&a, ids[0]), [None; 4]);
    assert!(a.scene.doc.display_modes.is_empty());
    typed(&mut a, "Redo\n");
    assert_eq!(drawn(&a, ids[0]), [WIREFRAME; 4]);
}

#[test]
fn what_it_does_not_know_is_refused_by_name() {
    let (mut a, ids) = boxes(1);
    let n = steps(&a);
    for (line, why) in [
        ("Mode=Sketchy", "unknown display mode 'Sketchy'"),
        ("Arctic", "the Arctic display mode is not implemented yet"),
        (
            "Wireframe Viewport=Some",
            "Viewport must be Active or All, not \"Some\"",
        ),
        ("Wireframe Colour=Red", "unknown option \"Colour=Red\""),
        ("Wireframe Shaded", "unknown option \"Shaded\""),
    ] {
        run(&mut a, &[ids[0]], &format!("SetObjectDisplayMode {line}"));
        let said = said(&a);
        assert!(
            said.starts_with(&format!("SetObjectDisplayMode: {why}")),
            "{said}"
        );
        assert!(a.prop_prompt.is_none(), "{line}: not asking");
    }
    assert_eq!(steps(&a), n);
    assert_eq!(stored(doc(&a), ids[0]), []);
}

#[test]
fn it_asks_for_objects_then_for_the_mode() {
    let (mut a, ids) = boxes(1);
    let n = steps(&a);
    select(&mut a, &[]);
    typed(&mut a, "SetObjectDisplayMode\n");
    assert_eq!(a.prompt(), "Select objects to set the display mode of:");
    a.scene.reselect(&ids);
    typed(&mut a, "\n");
    let asks = |all: &str| {
        format!(
            "Display mode ( UseViewport  Wireframe  Shaded  Rendered  Ghosted  XRay  Technical  \
             Pen  Artistic  Monochrome  Viewport={all} ):"
        )
    };
    assert_eq!(said(&a), asks("Active"));
    typed(&mut a, "Viewport\n");
    assert_eq!(said(&a), asks("All"), "a bare option takes the other value");
    typed(&mut a, "Viewport=Active\n");
    assert_eq!(said(&a), asks("Active"));
    typed(&mut a, "Sketchy\n");
    assert!((a.hud.cmd.transcript().join("\n"))
        .contains("SetObjectDisplayMode: unknown display mode 'Sketchy'"));
    assert_eq!(said(&a), asks("Active"), "asks again");
    a.key(crate::app::Key::Esc, 0, "");
    assert!(a.prop_prompt.is_none());
    assert_eq!(steps(&a), n, "Esc records nothing");
    assert_eq!(stored(doc(&a), ids[0]), []);
    run(&mut a, &ids, "SetObjectDisplayMode");
    typed(&mut a, "\n");
    assert_eq!((a.prop_prompt, steps(&a)), (None, n), "Enter alone cancels");
    // A clicked option is the typed one; the Viewport choice of the last run is not kept.
    run(&mut a, &ids, "SetObjectDisplayMode Viewport=All");
    a.prompt_option_clicked("XRay");
    assert_eq!(steps(&a), n + 1);
    assert_eq!(drawn(&a, ids[0]), [Some(Mode::XRay); 4]);
    run(&mut a, &ids, "SetObjectDisplayMode");
    assert_eq!(said(&a), asks("Active"));
}

/// Its row is on Edit > Object Data, once in that menu, enabled, and starts the command.
#[test]
fn the_edit_menu_has_an_enabled_row_for_it() {
    use narwhal_host_chrome::content::MenuRow;
    fn rows_of(rows: &[MenuRow], popup: &str, out: &mut Vec<(String, String, bool)>) {
        for r in rows {
            match r {
                MenuRow::Item {
                    label,
                    command: Some(c),
                    enabled,
                    ..
                } if c == "setobjectdisplaymode" => {
                    out.push((popup.to_string(), label.clone(), *enabled))
                }
                MenuRow::Submenu { label, rows, .. } => rows_of(rows, label, out),
                _ => {}
            }
        }
    }
    let (mut a, ids) = boxes(1);
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let (_, edit) = menus.iter().find(|(name, _)| name == "Edit").unwrap();
    let mut found = Vec::new();
    rows_of(edit, "", &mut found);
    let row = ("Object Data".into(), "Object Display Mode".into(), true);
    assert_eq!(found, [row]);
    select(&mut a, &ids);
    a.run_chrome_command("setobjectdisplaymode");
    assert_eq!(a.prop_prompt, Some(NAME));
}

/// The command line, the help line and the toolbar button all lead to the command.
#[test]
fn the_app_offers_it_on_the_command_line_the_help_line_and_a_toolbar() {
    assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
    assert!(crate::help_lines::help_line(NAME).is_some());
    let bars = narwhal_host_chrome::content::toolbars().unwrap();
    let button = (bars.tabs.iter().map(|(_, b)| b))
        .chain(bars.flyouts.values())
        .flatten()
        .find(|b| b.command.as_deref() == Some("setobjectdisplaymode"))
        .expect("a toolbar button");
    let (lines, _) = narwhal_host_chrome::content::activation(button, false);
    let (mut a, ids) = boxes(1);
    select(&mut a, &ids);
    a.run_toolbar(&lines[0], &lines[1..], false);
    assert_eq!(a.prop_prompt, Some(NAME));
    typed(&mut a, "Wireframe\n");
    assert_eq!(drawn(&a, ids[0])[a.scene.active], WIREFRAME);
}

#[test]
fn active_sets_one_viewport_and_use_viewport_takes_it_back() {
    let (mut a, ids) = boxes(1);
    let id = ids[0];
    a.scene.active = 2;
    let name = a.scene.views[2].name.clone();
    run(&mut a, &ids, "SetObjectDisplayMode Wireframe");
    assert_eq!(
        said(&a),
        format!("SetObjectDisplayMode: 1 object(s) set to Wireframe in {name}")
    );
    assert_eq!(drawn(&a, id), [None, None, WIREFRAME, None]);
    run(&mut a, &ids, "SetObjectDisplayMode UseViewport");
    assert_eq!(drawn(&a, id), [None; 4]);
    assert_eq!(stored(doc(&a), id), []);
    let n = steps(&a);
    run(&mut a, &ids, "SetObjectDisplayMode UseViewport");
    assert_eq!(steps(&a), n, "nothing to take back");
    // In all viewports, then not in this one.
    run(&mut a, &ids, "SetObjectDisplayMode Shaded Viewport=All");
    run(
        &mut a,
        &ids,
        "SetObjectDisplayMode Mode=UseViewport Viewport=Active",
    );
    assert_eq!(drawn(&a, id), [SHADED, SHADED, None, SHADED]);
    run(
        &mut a,
        &ids,
        "SetObjectDisplayMode UseViewport Viewport=All",
    );
    assert_eq!(stored(doc(&a), id), []);
}

/// The other entries of openNURBS' list stay: what hides an object in a layout's detail, and
/// a mode of another program (the object then draws in the viewport's).
#[test]
fn entries_it_does_not_own_stay() {
    let hidden = hd::Id::parse_uuid(hd::HIDDEN_IN_DETAIL).unwrap();
    let [detail, one, two] = [90, 91, 92].map(|n| hd::Id([n; 16]));
    let [wire, ghost] = [Mode::Wireframe, Mode::Ghosted].map(Mode::document_id);
    let views = [one, two];
    let nil = hd::Id::NIL;
    let start = [(detail, hidden), (nil, wire)];
    let set = |now: &[_], view, mode| changed(now, view, mode, &views);
    assert_eq!(set(&start, None, None), [(detail, hidden)]);
    assert_eq!(
        set(&start, None, Some(ghost)),
        [(detail, hidden), (nil, ghost)]
    );
    assert_eq!(
        set(&start, Some(one), Some(ghost)),
        [(detail, hidden), (nil, wire), (one, ghost)]
    );
    assert_eq!(
        set(&start, Some(one), Some(wire)),
        start,
        "it has that mode"
    );
    assert_eq!(
        set(&start, Some(one), None),
        [(detail, hidden), (two, wire)]
    );
    assert_eq!(
        set(&start, Some(detail), Some(ghost))[0],
        (detail, hidden),
        "hidden there all the same"
    );

    let (mut a, ids) = boxes(1);
    let foreign = hd::Id([7; 16]);
    let authority = a.history.authority.as_mut().unwrap();
    let mut t = authority.doc.begin("foreign");
    t.set_object_display_modes(hd::Id(ids[0]), vec![(nil, foreign)])
        .unwrap();
    assert!(t
        .set_object_display_modes(hd::Id(ids[0]), vec![(one, wire), (one, ghost)])
        .is_err());
    t.commit();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    assert_eq!(drawn(&a, ids[0]), [None; 4]);
    run(&mut a, &ids, "SetObjectDisplayMode Wireframe");
    assert_eq!(stored(doc(&a), ids[0])[0], (nil, foreign));
    assert!(drawn(&a, ids[0]).contains(&WIREFRAME));
}

/// A viewport keeps its id while others open and close, and through a saved layout: the
/// object's mode stays with the viewport it was set in.
#[test]
fn the_mode_stays_with_its_viewport() {
    let (mut a, ids) = boxes(1);
    let id = ids[0];
    a.scene.active = 3;
    run(&mut a, &ids, "SetObjectDisplayMode Wireframe");
    a.scene.active = 0;
    a.scene.close_view().unwrap();
    assert_eq!(drawn(&a, id), [None, None, WIREFRAME]);
    // The next new viewport is another one than the closed one's neighbour.
    a.scene.active = 2;
    a.scene.split_view(true).unwrap();
    assert_eq!(drawn(&a, id), [None, None, WIREFRAME, None]);
    let layout = a.scene.layout_json();
    a.scene.four_views();
    assert_eq!(drawn(&a, id), [None, None, None, WIREFRAME]);
    a.scene.restore_layout(&layout).unwrap();
    assert_eq!(drawn(&a, id), [None, None, WIREFRAME, None]);
    let ids: Vec<_> = a.scene.document_views().iter().map(|v| v.id).collect();
    let of = |k: usize| viewport_id(a.scene.views[k].id);
    assert_eq!(ids, [of(0), of(1), of(2), of(3)]);
    // The viewport with an object's mode is closed: a new one does not take it over.
    a.scene.active = 2;
    a.scene.close_view().unwrap();
    a.scene.split_view(true).unwrap();
    assert_eq!(drawn(&a, id), [None; 4]);
    // A layout saved before views had ids: their places.
    let mut old: serde_json::Value = serde_json::from_str(&layout).unwrap();
    for v in old["views"].as_array_mut().unwrap() {
        v.as_object_mut().unwrap().remove("id");
    }
    a.scene.restore_layout(&old.to_string()).unwrap();
    assert_eq!(drawn(&a, id), [None, None, None, WIREFRAME]);
}

/// A click inside a Wireframe object's outline hits nothing, or what is behind it; its edges
/// still pick, and it hides nothing. The other way round in a Wireframe view.
#[test]
fn picking_follows_the_objects_own_mode() {
    let mut a = app();
    typed(&mut a, "Box\n0,0,5\n4,4,5\n1\n");
    typed(&mut a, "Box\n1,1,0\n3,3,0\n1\n");
    typed(&mut a, "Point\n2.5,2.5,2\n");
    let ids: Vec<_> = a.scene.doc.objects.iter().map(|o| o.id).collect();
    a.scene.active = 0;
    let cam = &mut a.scene.views[0].camera;
    cam.zoom_extents([-1.0, -1.0, 0.0], [5.0, 5.0, 6.0]);
    let cam = *cam;
    let at = |p| snap::project(&cam, p).unwrap();
    let pick = |a: &App, p| {
        let (x, y) = at(p);
        a.pick_object(x, y)
    };
    // What a click in the view chooses from.
    let clicked = |a: &App, p| {
        let (x, y) = at(p);
        let sc = a.select_scene(crate::mouse::Gesture::Click(&cam, [x, y], false));
        let found = sc.candidates(&crate::mouse::view(&cam), [x, y], false);
        let mut ids: Vec<_> = (found.iter())
            .map(|c| match c.key {
                narwhal_host_select::Key::Object(k) => k,
                _ => unreachable!("only objects are asked for"),
            })
            .collect();
        ids.sort_unstable();
        ids
    };
    let (inside, on_edge, over) = ([1.7, 1.7, 5.0], [0.0, 2.0, 6.0], [2.5, 2.5, 2.0]);
    let visible = |a: &mut App| {
        a.scene.selected.clear();
        let hits: Vec<u128> = (0..3).collect();
        let (p, q) = (at([-0.5, -0.5, 0.0]), at([4.5, 4.5, 0.0]));
        a.select_visible(&cam, [p.0, p.1], [q.0, q.1], &hits);
        a.scene.selected.clone()
    };
    for (pane, own) in [
        (Mode::Shaded, "Wireframe"),
        (Mode::Wireframe, "Wireframe"),
        (Mode::Shaded, "UseViewport"),
        (Mode::Wireframe, "Shaded"),
        (Mode::Monochrome, "UseViewport"),
        (Mode::Wireframe, "Monochrome"),
    ] {
        a.set_mode(pane);
        run(&mut a, &ids[..1], &format!("SetObjectDisplayMode {own}"));
        a.scene.selected.clear();
        let solid = own != "Wireframe";
        let what = format!("{own} in {pane:?}");
        let below = (pane == Mode::Shaded).then_some(1);
        assert_eq!(
            pick(&a, inside),
            if solid { Some(0) } else { below },
            "{what}"
        );
        assert_eq!(pick(&a, on_edge), Some(0), "{what}");
        assert_eq!(pick(&a, over), Some(if solid { 0 } else { 2 }), "{what}");
        assert_eq!(
            clicked(&a, over),
            if solid { vec![0] } else { vec![0, 1, 2] },
            "{what}"
        );
        let seen = visible(&mut a);
        assert!(seen.contains(&0), "{what}: {seen:?}");
        assert_eq!(seen.contains(&1), !solid, "{what}: {seen:?}");
    }
    // Behind a filled object a see-through one is hidden as before.
    a.set_mode(Mode::Shaded);
    run(&mut a, &ids[..1], "SetObjectDisplayMode UseViewport");
    run(&mut a, &ids[1..2], "SetObjectDisplayMode Wireframe");
    assert_eq!(visible(&mut a), [0]);
    // In a Wireframe view, an object that follows the view hides nothing either.
    a.set_mode(Mode::Wireframe);
    run(&mut a, &ids[1..2], "SetObjectDisplayMode Shaded");
    assert_eq!(clicked(&a, over), [0, 1, 2]);
}

/// The pictures of a view: a renderer, and the camera they are seen from.
struct Shots {
    dev: Gpu,
    renderer: Renderer,
    cam: camera::Camera,
}

const SIZE: u32 = 480;

impl Shots {
    fn new() -> Self {
        let dev = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let renderer = Renderer::new(&dev, crate::render::viewport_format(&dev));
        let mut cam = camera::Camera::named("Perspective", SIZE as f64, SIZE as f64).unwrap();
        cam.zoom_extents([0.0, 0.0, 0.0], [15.0, 5.0, 3.0]);
        Shots { dev, renderer, cam }
    }

    /// View 1 of `scene` in `mode`, without a grid; `then` acts between upload and drawing.
    fn take(
        &mut self,
        scene: &crate::Scene,
        mode: Mode,
        then: impl FnOnce(&mut Renderer, &Gpu),
    ) -> Vec<u8> {
        self.renderer.set_moving(None);
        scene.upload(&self.dev, &mut self.renderer);
        then(&mut self.renderer, &self.dev);
        let grid = narwhal_ui_core::grid_render::GridSettings {
            show_grid: false,
            show_axes: false,
            ..Default::default()
        };
        let t = Offscreen::new(&self.dev, SIZE, SIZE);
        let pane = crate::render::PaneMode { mode, view: 1 };
        let (color, depth) = (&t.color_view, &t.depth_view);
        (self.renderer).draw_view_grid(&self.dev, &self.cam, pane, grid, color, depth, true);
        t.read(&self.dev)
    }

    /// The pixels around the 6 x 5 x 3 block at `x`.
    fn block(&self, x: f64) -> [usize; 4] {
        let mut r = [usize::MAX, usize::MAX, 0, 0];
        for k in 0..8 {
            let p = [
                x + if k & 1 == 0 { -1.2 } else { 5.2 },
                if k & 2 == 0 { -0.2 } else { 5.2 },
                if k & 4 == 0 { 0.0 } else { 3.2 },
            ];
            let (x, y) = snap::project(&self.cam, p).unwrap();
            let (x, y) = (x as usize, y as usize);
            r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
        }
        r
    }
}

fn pixel(px: &[u8], x: usize, y: usize) -> [u8; 3] {
    let k = (y * SIZE as usize + x) * 4;
    [px[k], px[k + 1], px[k + 2]]
}

/// How many pixels of `r` differ between two pictures (by more than rounding).
fn differ(a: &[u8], b: &[u8], r: [usize; 4]) -> usize {
    (r[1]..r[3])
        .flat_map(|y| (r[0]..r[2]).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let (p, q) = (pixel(a, x, y), pixel(b, x, y));
            (0..3).any(|c| p[c].abs_diff(q[c]) > 2)
        })
        .count()
}

/// Two alike groups, at x = 0 and x = 10, each a red box with a blue one behind it, a green
/// see-through one beside them, a sphere and a line; the objects of the first group.
fn groups() -> (App, Vec<[u8; 16]>) {
    let mut a = app();
    for x in [0, 10] {
        let boxes = [
            ([0, 0, 2, 2], 2, [220, 40, 40, 255]),
            ([-1, 3, 1, 5], 3, [40, 40, 220, 255]),
            ([3, 1, 4, 3], 2, [40, 200, 40, 255]),
        ];
        for ([x0, y0, x1, y1], h, color) in boxes {
            typed(
                &mut a,
                &format!("Box\n{},{y0},0\n{},{y1},0\n{h}\n", x + x0, x + x1),
            );
            let authority = a.history.authority.as_mut().unwrap();
            let id = *authority.doc.object_ids().last().unwrap();
            let mut t = authority.doc.begin("colour");
            t.set_object_color(id, 1, color).unwrap();
            t.commit();
            a.history.refresh_all(&mut a.scene.doc).unwrap();
        }
        // Spheres need the exact kernel: a small box takes its place without it.
        typed(
            &mut a,
            &match cfg!(feature = "exact") {
                true => format!("Sphere\n{},4,1\n0.7\n", x + 4),
                false => format!("Box\n{}.5,3.5,0.5\n{}.5,4.5,0.5\n1\n", x + 3, x + 4),
            },
        );
        typed(&mut a, &format!("Line\n{},2.5,0.5\n{},2.5,2.5\n", x, x + 5));
    }
    a.scene.selected.clear();
    for k in [2, 7] {
        a.scene.doc.objects[k].color[3] = 110;
    }
    a.scene.rebuild();
    let ids: Vec<_> = a.scene.doc.objects.iter().map(|o| o.id).collect();
    assert_eq!(ids.len(), 10, "{:?}", a.hud.cmd.transcript());
    (a, ids[..5].to_vec())
}

fn give(a: &mut App, ids: &[[u8; 16]], mode: Mode) {
    a.scene.doc.display_modes = (ids.iter())
        .map(|&id| (id, vec![([0; 16], mode.document_id().0)]))
        .collect();
}

/// In every pane mode, objects with a mode of their own draw exactly as a pane of that mode
/// draws them, and the others exactly as before: nothing selected, selected, and moved by a
/// Gumball drag.
#[test]
fn objects_draw_as_in_a_pane_of_their_own_mode() {
    let (mut a, ids) = groups();
    let mut shots = Shots::new();
    let (first, second) = (shots.block(0.0), shots.block(10.0));
    assert!(
        first[2] < second[0],
        "apart on the screen: {first:?} {second:?}"
    );
    // The theme's background; the others paint their own.
    let plain = |m: Mode| m == Mode::Technical || (m != Mode::Rendered && m.line_style().is_none());
    let movable = |m| {
        matches!(
            m,
            Mode::Shaded | Mode::Rendered | Mode::Ghosted | Mode::XRay | Mode::Monochrome
        )
    };
    let shift = [
        1.0, 0.0, 0.0, 0.4, 0.0, 1.0, 0.0, 0.2, 0.0, 0.0, 1.0, 0.3, 0.0, 0.0, 0.0, 1.0,
    ];
    for state in ["", "selected", "moving"] {
        a.scene.selected.clear();
        if !state.is_empty() {
            // The hidden blue boxes and the spheres, of both groups.
            a.scene.selected = vec![1, 3, 6, 8];
        }
        let moving = state == "moving";
        let then = |r: &mut Renderer, _: &Gpu| r.set_moving(moving.then_some(shift));
        let modes = Mode::IMPLEMENTED.into_iter();
        let modes: Vec<Mode> = modes.filter(|&m| !moving || movable(m)).collect();
        a.scene.doc.display_modes.clear();
        let whole: Vec<_> = (modes.iter())
            .map(|&m| shots.take(&a.scene, m, then))
            .collect();
        for (k, &own) in modes.iter().enumerate() {
            give(&mut a, &ids, own);
            for (j, &pane) in modes.iter().enumerate() {
                let what = format!("{own:?} in {pane:?} {state}");
                let mixed = shots.take(&a.scene, pane, then);
                assert_eq!(differ(&mixed, &whole[j], second), 0, "{what}: the others");
                if plain(own) == plain(pane) && (plain(own) || own == pane) {
                    assert_eq!(differ(&mixed, &whole[k], first), 0, "{what}: its own");
                    if own != pane {
                        assert!(differ(&mixed, &whole[j], first) > 50, "{what}: differs");
                    }
                } else if own.opaque() && !moving {
                    // Another background: the middle of the front box' top and front.
                    for p in [[1.0, 1.0, 2.0], [0.6, 0.0, 1.0]] {
                        let (x, y) = snap::project(&shots.cam, p).unwrap();
                        let (x, y) = (x as usize, y as usize);
                        let r = [x - 2, y - 2, x + 3, y + 3];
                        assert_eq!(differ(&mixed, &whole[k], r), 0, "{what}: at {p:?}");
                    }
                }
            }
        }
    }
}

/// See-through faces blend from the farthest to the nearest, whatever object and mode they
/// are of: what is behind shows, and the order the objects were made in does not.
#[test]
fn see_through_faces_of_two_modes_blend_back_to_front() {
    let (mut a, ids) = groups();
    let mut shots = Shots::new();
    // Points of the red box' top and front, away from its edges.
    let points: Vec<_> = (0..40)
        .flat_map(|k| {
            let (u, v) = (0.3 + 0.2 * f64::from(k % 8), 0.3 + 0.3 * f64::from(k / 8));
            [[u, v, 2.0], [u, 0.0, v]]
        })
        .map(|p| {
            let (x, y) = snap::project(&shots.cam, p).unwrap();
            [x as usize, y as usize, x as usize + 1, y as usize + 1]
        })
        .collect();
    let apart = |p: &[u8], q: &[u8]| points.iter().filter(|r| differ(p, q, **r) > 0).count();
    let start = a.scene.doc.clone();
    // The red box in front, the blue one behind it.
    for (red, blue) in [
        (Mode::Ghosted, Mode::XRay),
        (Mode::XRay, Mode::Ghosted),
        (Mode::Ghosted, Mode::Ghosted),
    ] {
        a.scene.doc = start.clone();
        a.scene.doc.display_modes = [(ids[0], red), (ids[1], blue)]
            .map(|(id, m)| (id, vec![([0; 16], m.document_id().0)]))
            .into();
        a.scene.rebuild();
        let made = shots.take(&a.scene, Mode::Shaded, |_, _| {});
        a.scene.doc.objects.reverse();
        a.scene.rebuild();
        let reversed = shots.take(&a.scene, Mode::Shaded, |_, _| {});
        assert_eq!(apart(&made, &reversed), 0, "{red:?} before {blue:?}");
        a.scene.doc.objects.retain(|o| o.id != ids[1]);
        a.scene.rebuild();
        let alone = shots.take(&a.scene, Mode::Shaded, |_, _| {});
        let shows = apart(&made, &alone);
        assert!(shows > 5, "{blue:?} behind {red:?} shows at {shows} points");
    }
}

/// In a Rendered pane only what draws Rendered casts the ground shadow.
#[test]
fn an_object_in_another_mode_casts_no_rendered_shadow() {
    let (mut a, _) = groups();
    // Lifted off the ground plane, only its shadow is under it.
    typed(&mut a, "Box\n5,-4,2\n7,-2,2\n1\n");
    let high = a.scene.doc.objects.last().unwrap().id;
    a.scene.selected.clear();
    let mut shots = Shots::new();
    shots.cam.zoom_extents([0.0, -5.0, 0.0], [15.0, 5.0, 3.0]);
    let (x, y) = snap::project(&shots.cam, [5.2, -3.8, 0.0]).unwrap();
    let (x, y) = (x as usize, y as usize);
    let dark = |px: Vec<u8>| pixel(&px, x, y)[0] < 250;
    assert!(dark(shots.take(&a.scene, Mode::Rendered, |_, _| {})));
    give(&mut a, &[high], Mode::Wireframe);
    assert!(!dark(shots.take(&a.scene, Mode::Rendered, |_, _| {})));
    give(&mut a, &[high], Mode::Rendered);
    assert!(dark(shots.take(&a.scene, Mode::Rendered, |_, _| {})));
}

/// A drag's preview of an object draws in the object's mode: a Wireframe one stays without
/// faces in a Shaded pane.
#[test]
fn a_drags_preview_draws_in_the_objects_own_mode() {
    let (mut a, ids) = groups();
    let mut shots = Shots::new();
    let (first, second) = (shots.block(0.0), shots.block(10.0));
    let faces = a.scene.shaded.clone();
    let colors = a.scene.colors(Mode::Shaded, false);
    let then = |r: &mut Renderer, dev: &Gpu| {
        r.set_preview(dev, &faces, Some(&colors));
        r.set_preview_matrix(Some([
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.5, 0.0, 0.0, 0.0, 1.0,
        ]));
    };
    let [shaded, wire] = [Mode::Shaded, Mode::Wireframe].map(|m| shots.take(&a.scene, m, then));
    give(&mut a, &ids, Mode::Wireframe);
    let mixed = shots.take(&a.scene, Mode::Shaded, then);
    assert_eq!(differ(&mixed, &wire, first), 0);
    assert_eq!(differ(&mixed, &shaded, second), 0);
    // The renderer itself moves only what draws from the shaded faces.
    a.scene.selected = vec![0];
    assert!(!a.scene.renderer_can_move());
    give(&mut a, &ids, Mode::Ghosted);
    assert!(a.scene.renderer_can_move());
}

/// An upload built on the display worker shows the same picture, silhouettes included.
#[test]
fn a_build_off_the_event_loop_draws_the_same() {
    let (mut a, ids) = groups();
    give(&mut a, &ids, Mode::Wireframe);
    let mut shots = Shots::new();
    let now = shots.take(&a.scene, Mode::Shaded, |_, _| {});
    let mut input = a.scene.upload_input(Mode::Shaded);
    let pane = crate::render::PaneMode {
        mode: Mode::Shaded,
        view: 1,
    };
    input.panes = vec![(shots.cam, pane)];
    let later = shots.take(&a.scene, Mode::Shaded, |r, dev| {
        let job = r.begin_build(input);
        r.commit(dev, crate::render::build(job));
    });
    assert!(now == later);
}

// Monochrome (#65): its pictures are taken and compared with the same helpers.
#[path = "monochrome_tests.rs"]
mod monochrome;
