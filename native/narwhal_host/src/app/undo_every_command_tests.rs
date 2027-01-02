// SPDX-License-Identifier: GPL-3.0-or-later
//! Undo and Redo across every command (#1269).
use super::tests::{app, typed};
use super::*;
use narwhal_host_document as hd;

/// Everything Undo has to bring back: the whole authoritative document.
#[derive(Clone, Debug, PartialEq)]
struct State {
    objects: Vec<hd::Object>,
    layers: Vec<hd::Layer>,
    groups: Vec<hd::Group>,
    tables: Vec<(&'static str, String)>,
}

fn state(a: &App) -> State {
    let d = &a.history.authority.as_ref().unwrap().doc;
    let t = |name, v: &dyn std::fmt::Debug| (name, format!("{v:?}"));
    let of_layer = |f: &dyn Fn(hd::Id) -> String| -> Vec<String> {
        d.layers().iter().map(|l| f(l.id)).collect()
    };
    // How the viewports are set up is kept in reserved document text outside the history
    // (`bind_viewport_cplanes`, `set_viewport_grids`, the layout a save writes), so the
    // construction planes themselves are compared, not those entries.
    let text: Vec<_> = d
        .document_text_entries()
        .iter()
        .filter(|e| !format!("{e:?}").contains("Narwhal3D:Viewport"))
        .collect();
    let planes: Vec<_> = a.scene.views.iter().map(|v| v.camera.cplane).collect();
    State {
        objects: d.objects().cloned().collect(),
        layers: d.layers().to_vec(),
        groups: d.groups().to_vec(),
        tables: vec![
            t("units", &d.units()),
            t("angle", &d.angle_tolerance_degrees()),
            t("relative", &d.relative_tolerance()),
            t("text", &text),
            t("viewport planes", &planes),
            t("cplanes", &d.named_cplanes()),
            t("views", &d.named_views()),
            t("materials", &d.materials()),
            t(
                "layer materials",
                &of_layer(&|l| format!("{:?}", d.layer_material(l))),
            ),
            t("linetypes", &d.linetypes()),
            t(
                "layer linetypes",
                &of_layer(&|l| format!("{:?}", d.layer_linetype(l))),
            ),
            t("layouts", &d.layouts()),
            t("dimension styles", &d.dim_styles()),
            t("current dimension style", &d.current_dim_style()),
            t("blocks", &d.blocks()),
            t("current layer", &d.current_layer()),
            t("embedded files", &d.embedded_files()),
        ],
    }
}

/// What differs, in words.
fn difference(a: &State, b: &State) -> Option<String> {
    let mut out = Vec::new();
    let ids = |s: &State| s.objects.iter().map(|o| o.id).collect::<Vec<_>>();
    let (x, y) = (ids(a), ids(b));
    if x != y {
        let gone = x.iter().filter(|i| !y.contains(i)).count();
        let new = y.iter().filter(|i| !x.contains(i)).count();
        out.push(format!(
            "objects: {gone} missing, {new} too many, order {}",
            gone + new > 0
        ));
    } else {
        for (p, q) in a.objects.iter().zip(&b.objects) {
            if p != q {
                let part = if p.attributes != q.attributes {
                    "attributes"
                } else {
                    "geometry"
                };
                out.push(format!("{} of {}", part, p.attributes.name));
            }
        }
    }
    if a.layers != b.layers {
        out.push("layers".into());
    }
    if a.groups != b.groups {
        out.push("groups".into());
    }
    out.extend(
        a.tables
            .iter()
            .zip(&b.tables)
            .filter(|(p, q)| p != q)
            .map(|(p, q)| format!("{} {}", p.0, apart(&p.1, &q.1))),
    );
    (!out.is_empty()).then(|| out.join("; "))
}

/// Where the two written forms start to differ.
fn apart(x: &dyn std::fmt::Debug, y: &dyn std::fmt::Debug) -> String {
    let (x, y) = (format!("{x:?}"), format!("{y:?}"));
    let n = x.chars().zip(y.chars()).take_while(|(p, q)| p == q).count();
    let cut = |s: &str| {
        s.chars()
            .skip(n.saturating_sub(60))
            .take(130)
            .collect::<String>()
    };
    format!("<{}> <{}>", cut(&x), cut(&y))
}

/// What the document as it now is looks like when it is shown from nothing.
fn fresh(a: &App) -> std::collections::BTreeMap<[u8; 16], crate::document::Object> {
    let d = &a.history.authority.as_ref().unwrap().doc;
    let shown = crate::authority::display_cache(d).unwrap();
    shown.objects.iter().map(|o| (o.id, o.clone())).collect()
}

/// What the app shows, by id: the display has to follow the document.
fn shown(a: &App) -> std::collections::BTreeMap<[u8; 16], crate::document::Object> {
    a.scene
        .doc
        .objects
        .iter()
        .map(|o| (o.id, o.clone()))
        .collect()
}

fn steps(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

/// A new folder with the files the recorded commands read: `$DIR` in a line. Meshes: a
/// plate with a hole, two plates in one object, faces that face apart, a face without area.
fn files(wanted: bool) -> Files {
    if !wanted {
        return Files(String::new());
    }
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("narwhal-undo-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut plate = String::new();
    for i in 0..16 {
        plate += &format!("v {} {} 0\n", i % 4, i / 4);
    }
    for i in [0, 1, 2, 4, 6, 8, 9, 10] {
        plate += &format!("f {} {} {} {}\n", i + 1, i + 2, i + 6, i + 5);
    }
    let square = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n";
    let away = "v 5 0 0\nv 6 0 0\nv 6 1 0\n";
    for (name, text) in [
        ("plate.obj", plate),
        ("two.obj", format!("{square}{away}f 1 2 3 4\nf 5 6 7\n")),
        (
            "turned.obj",
            format!("{square}f 1 2 3\nf 1 3 4\n").replace("1 3 4", "1 4 3"),
        ),
        ("flat.obj", format!("{square}v 2 0 0\nf 1 2 3 4\nf 1 2 5\n")),
        ("pair.obj", format!("{square}f 1 2 3\nf 1 3 4\n")),
        // Two triangles with a seam: the fifth vertex is the third, 1e-4 away.
        (
            "seam.obj",
            format!("{square}v 1 1.0001 0\nf 1 2 3\nf 1 5 4\n"),
        ),
        (
            "twice.obj",
            format!("{square}{away}f 1 2 3 4\nf 5 6 7\nf 7 6 5\n"),
        ),
        // A thin quad between two good ones.
        (
            "sliver.obj",
            "v 0 0 0\nv 4 0 0\nv 4 4 0\nv 0 4 0\nv 4.1 0 0\nv 4.1 4 0\nv 8 0 0\nv 8 4 0\n\
                 f 1 2 3 4\nf 2 5 6 3\nf 5 7 8 6\n"
                .into(),
        ),
        ("alias.txt", "zz Line\n".into()),
    ] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let mut rgba = vec![255u8; 40 * 20 * 4];
    for i in (0..40 * 20).filter(|i| i % 40 > 10 && i % 40 < 30 && i / 40 > 5 && i / 40 < 15) {
        rgba[i * 4..i * 4 + 3].fill(0);
    }
    let styles = dir.join("styles.3dm");
    narwhal_host_document::testing::write_styles_fixture(&styles, false).ok();
    // A square with texture coordinates, which no command of the app makes.
    let corners = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    let square = hd::build::mesh(&corners.map(|[x, y]| [x, y, 0.]), &[[0, 1, 2, 3]]).unwrap();
    let mut doc = hd::Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let square = hd::testing::mesh_set_texture(&square, &corners).unwrap();
    let mut object = doc.new_object(square, layer).unwrap();
    object.attributes.name = "Textured".into();
    let mut t = doc.begin("Test");
    t.add_object(object).unwrap();
    assert!(t.commit());
    doc.save_3dm_copy(&dir.join("textured.3dm")).unwrap();
    let png = crate::document::encode_png(40, 20, &rgba).unwrap();
    std::fs::write(dir.join("block.png"), png).unwrap();
    Files(dir.to_string_lossy().replace('\\', "/"))
}

/// The folder, which goes when this does.
struct Files(String);

impl Drop for Files {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
}

/// The document every recorded command starts from.
fn fixture() -> App {
    let mut a = app();
    a.clipboard = Box::new(MemoryClipboard(None));
    for line in FIXTURE.lines() {
        run(&mut a, line);
    }
    sheets(&mut a);
    a.scene.selected.clear();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    a.sync();
    a
}

/// Surfaces which no command draws without the exact kernel: the untrimmed `Sheet1` and
/// `Sheet2` side by side, `Sheet3` above the first and the closed `Pipe1`; and `Disc1`, a disc
/// on a plane much larger than it.
fn sheets(a: &mut App) {
    let flat = |x: f64, z: f64| {
        let cv = [[x, 10., z], [x, 13., z], [x + 3., 10., z], [x + 3., 13., z]];
        let ends = [0.0, 3.0];
        hd::build::nurbs_surface(false, [2, 2], [2, 2], &cv.concat(), &ends, &ends).unwrap()
    };
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let ring = [
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
        (1, 0),
    ];
    let mut cv = Vec::new();
    for (i, (x, y)) in ring.into_iter().enumerate() {
        let w = if i % 2 == 1 { w } else { 1.0 };
        for z in [0.0, 5.0] {
            cv.extend([f64::from(x) * w + 12. * w, f64::from(y) * w, z * w, w]);
        }
    }
    let around = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
    let pipe = hd::build::nurbs_surface(true, [3, 2], [9, 2], &cv, &around, &[0., 5.]).unwrap();
    // The first height of the pipe is a circle about (12, 0); its poles, moved to (10, 11).
    let rim: Vec<f64> = (cv.chunks(8))
        .flat_map(|p| [p[0] - 2. * p[3], p[1] + 11. * p[3], p[2], p[3]])
        .collect();
    let rim = hd::build::nurbs_curve(3, true, 3, 9, &rim, &around).unwrap();
    let disc = hd::build::planar_face(&rim, &[]).unwrap();
    let disc = hd::testing::extended_surfaces(&disc, 10.0).unwrap();
    let auth = a.history.authority.as_mut().unwrap();
    let layer = auth.doc.layers()[0].id;
    for (name, bytes) in [
        ("Sheet1", flat(0., 0.)),
        ("Sheet2", flat(3., 0.)),
        ("Sheet3", flat(0., 4.)),
        ("Pipe1", pipe),
        ("Disc1", disc),
    ] {
        let mut object = auth.doc.new_object(bytes, layer).unwrap();
        object.attributes.name = name.into();
        auth.step("Test", |t| t.add_object(object)).unwrap();
    }
    // A dashed linetype (ExtractLineTypeSegments' row sets it on a line).
    auth.step("Test", |t| {
        t.add_linetype("Dash1", vec![(1.0, true), (1.0, false)])
    })
    .unwrap();
}

const FIXTURE: &str = include_str!("undo_fixture.txt");

/// The object of that name; `*` is the newest one that is shown.
fn named(a: &App, name: &str) -> Option<[u8; 16]> {
    let d = &a.history.authority.as_ref().unwrap().doc;
    let o = match name {
        "*" => {
            let shown = |id| a.scene.doc.objects.iter().any(|o| o.id == id);
            d.objects().filter(|o| shown(o.id.0)).last()
        }
        _ => d.objects().find(|o| o.attributes.name == name),
    };
    o.map(|o| o.id.0)
}

/// Its place in what is shown.
fn place(a: &App, name: &str) -> Option<usize> {
    let id = named(a, name)?;
    a.scene.doc.objects.iter().position(|o| o.id == id)
}

/// The names a line selects or types ids of.
fn names(keys: &str) -> impl Iterator<Item = &str> {
    let words = keys.split(';').map(str::trim);
    words
        .filter_map(|w| w.strip_prefix(['+', '#']))
        .flat_map(str::split_whitespace)
}

fn select(a: &mut App, names: &str) {
    let at = |n| place(a, n).unwrap_or_else(|| panic!("{n} is not shown")) as u32;
    a.scene.selected = names.split_whitespace().map(at).collect();
    a.sync();
}

fn selected(a: &App) -> std::collections::BTreeSet<[u8; 16]> {
    a.scene
        .selected
        .iter()
        .map(|i| a.scene.doc.objects[*i as usize].id)
        .collect()
}

/// Types the parts of `keys` between `;`, each with Enter. `@x,y,z` clicks that point,
/// `^x,y,z` picks the face there (Ctrl+Shift+click),
/// `+Name Name` selects, `#Name` types the object's id, `=Top` makes that view the active
/// one and `Esc` is the key.
fn run(a: &mut App, keys: &str) {
    for part in keys.split(';').map(str::trim) {
        if let Some(p) = part.strip_prefix(['@', '^']) {
            let v: Vec<f64> = p.split(',').map(|x| x.parse().unwrap()).collect();
            let (x, y) = snap::project(a.scene.camera(), [v[0], v[1], v[2]]).unwrap();
            let face = part.starts_with('^');
            a.click_with(x, y, face, face);
        } else if let Some(n) = part.strip_prefix('+') {
            select(a, n);
        } else if let Some(n) = part.strip_prefix('#') {
            let id = a.scene.doc.objects[place(a, n).unwrap()].id_string();
            typed(a, &format!("{id}\n"));
        } else if let Some(n) = part.strip_prefix('=') {
            a.scene.active = a.scene.views.iter().position(|v| v.name == n).expect(n);
        } else if part == "Esc" {
            a.key(Key::Esc, 0, "");
        } else {
            typed(a, &format!("{part}\n"));
        }
    }
}

/// One line of `undo_commands.txt`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// Changes the document, in exactly one Undo step.
    Edit,
    /// Writes its objects again as they are: exactly one Undo step, and no change.
    Same,
    /// Changes nothing in the document and adds no Undo step.
    View,
    /// Needs the exact kernel (or the picture tracer), which this build does not have:
    /// whatever it does has to undo. Where it is there, such a line is an [`Kind::Edit`] or
    /// a [`Kind::View`] and has to make its Undo step.
    Exact,
    /// Not run, with the reason.
    Skip,
}

#[derive(Clone, Copy, Debug)]
struct Row<'a> {
    kind: Kind,
    name: &'a str,
    before: &'a str,
    keys: &'a str,
}

/// `kind [setup >>] keys`; the command is the first typed word after the setup.
fn rows(text: &str) -> Vec<Row<'_>> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (kind, rest) = l.split_once(' ').unwrap_or_else(|| panic!("no kind: {l}"));
            let kind = match kind {
                "edit" => Kind::Edit,
                "same" => Kind::Same,
                "view" => Kind::View,
                "exact" if cfg!(feature = "exact") => Kind::Edit,
                "exact-view" if cfg!(feature = "exact") => Kind::View,
                "exact" | "exact-view" => Kind::Exact,
                "skip" => Kind::Skip,
                _ => panic!("unknown kind: {l}"),
            };
            let (before, keys) = rest.split_once(">>").unwrap_or(("", rest));
            let (before, keys) = (before.trim(), keys.trim());
            let mut words = keys.split(';').map(str::trim);
            let first = words
                .find(|w| !w.starts_with(['+', '=', '^']))
                .unwrap_or_default();
            // `-Layer` is `Layer` typed out, without its panel.
            let name = first.trim_start_matches('-');
            let name = name.split([' ', ':']).next().unwrap_or_default();
            // TracePicture runs a program of its own, which is not built everywhere.
            let kind = match kind {
                Kind::Edit if name == "TracePicture" && !super::tracecmd::has_helper() => {
                    Kind::Exact
                }
                k => k,
            };
            Row {
                kind,
                name,
                before,
                keys,
            }
        })
        .collect()
}

/// Whether the app shows what the document holds; else what is off.
fn display(a: &App) -> Option<String> {
    let (now, want) = (shown(a), fresh(a));
    let ids: std::collections::BTreeSet<_> = now.keys().chain(want.keys()).collect();
    let odd: Vec<String> = ids
        .into_iter()
        .filter_map(|k| match (want.get(k), now.get(k)) {
            (None, Some(o)) => Some(format!("{} is still shown", o.id_string())),
            (Some(o), None) => Some(format!("{} is not shown", o.id_string())),
            (Some(x), Some(y)) if x != y => Some(apart(x, y)),
            _ => None,
        })
        .collect();
    (!odd.is_empty()).then(|| odd.join(", "))
}

/// Undo or Redo, once; what it does wrong by itself: the display has to be that of the
/// document, and what was selected stays selected as long as it is there.
fn step(a: &mut App, word: &str) -> Vec<String> {
    let chosen = selected(a);
    typed(a, &format!("{word}\n"));
    let mut wrong = Vec::new();
    if let Some(d) = display(a) {
        wrong.push(format!("the display after {word}: {d}"));
    }
    let there = shown(a);
    let want: std::collections::BTreeSet<_> = chosen
        .into_iter()
        .filter(|id| there.contains_key(id))
        .collect();
    if selected(a) != want {
        wrong.push(format!("the selection after {word}"));
    }
    wrong
}

fn asks(a: &App) -> bool {
    a.busy().is_some() || a.prompt() != "Command:"
}

/// What one recorded command did.
struct Found {
    wrong: Vec<String>,
    /// Whether it changed the document, so that Undo and Redo were tried.
    undone: bool,
    said: String,
}

/// Runs one recorded command, then Undo, Redo and Undo again.
fn check(row: &Row) -> Found {
    let mut a = fixture();
    let a = &mut a;
    let dir = files(row.before.contains("$DIR") || row.keys.contains("$DIR"));
    if !row.before.is_empty() {
        run(a, &row.before.replace("$DIR", &dir.0));
    }
    let mut wrong = Vec::new();
    if asks(a) && row.kind != Kind::Exact {
        wrong.push(format!("the setup still asks: {}", a.prompt()));
    }
    // New objects are shown as they were drawn, later as the document has them: the same
    // shape, written another way.
    a.refresh_display().unwrap();
    let (before, n0) = (state(a), steps(a));
    let from = a.hud.cmd.transcript().len();
    run(a, &row.keys.replace("$DIR", &dir.0));
    if asks(a) {
        if row.kind != Kind::Exact {
            wrong.push(format!("still asks: {}", a.prompt()));
        }
        for _ in 0..4 {
            a.key(Key::Esc, 0, "");
        }
    }
    let (after, n1) = (state(a), steps(a));
    let said = a.hud.cmd.transcript()[from..].join(" / ");
    let made = n1 as i64 - n0 as i64;
    let changed = difference(&before, &after);
    match (made, row.kind) {
        (0, Kind::View | Kind::Exact) | (1, Kind::Edit | Kind::Same | Kind::Exact) => {}
        _ => wrong.push(format!("{made} Undo steps")),
    }
    match (&changed, made) {
        (None, 1..) if row.kind == Kind::Same => {}
        (Some(d), _) if row.kind == Kind::Same => wrong.push(format!("changed {d}")),
        (None, 1..) => wrong.push("an Undo step without a change".into()),
        (Some(d), ..1) => wrong.push(format!("no Undo step, but changed {d}")),
        _ => {}
    }
    if shown(a).into_keys().ne(fresh(a).into_keys()) {
        wrong.push("the display lacks or keeps an object after the command".into());
    }
    a.refresh_display().unwrap();
    // Everything is selected, so Undo and Redo have to keep all that is still there.
    a.scene.selected = (0..a.scene.doc.objects.len() as u32).collect();
    for (word, want) in [("Undo", &before), ("Redo", &after), ("Undo", &before)] {
        for _ in 0..made {
            wrong.extend(step(a, word));
        }
        if let Some(d) = difference(want, &state(a)).filter(|_| made > 0) {
            wrong.push(format!("{word}: {d}"));
        }
    }
    Found {
        wrong,
        undone: made > 0,
        said,
    }
}

const COMMANDS: &str = include_str!("undo_commands.txt");

/// Every registered command is on the list, runs, and undoes and redoes; those that could
/// not be tried are named.
#[test]
fn every_command_is_one_undo_step_that_undo_and_redo_reproduce() {
    let rows = rows(COMMANDS);
    let r = Runner::new();
    let all: std::collections::BTreeSet<&str> = r
        .catalog()
        .entries()
        .iter()
        .map(|e| &*e.name)
        .chain(HOST_RUN_COMMANDS.iter().copied())
        .collect();
    let listed: std::collections::BTreeSet<&str> = rows.iter().map(|r| r.name).collect();
    let missing: Vec<_> = all.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "no line in undo_commands.txt for {missing:?}"
    );
    let unknown: Vec<_> = listed.difference(&all).collect();
    assert!(
        unknown.is_empty(),
        "undo_commands.txt names no command: {unknown:?}"
    );
    // Each line has its own document, so four at a time.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found: Vec<(usize, Found)> = std::thread::scope(|s| {
        let work = || {
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(row) = rows.get(i) else { return out };
                if row.kind != Kind::Skip {
                    let one = std::panic::catch_unwind(|| check(row)).unwrap_or_else(|_| Found {
                        wrong: vec!["it panics".into()],
                        undone: false,
                        said: String::new(),
                    });
                    out.push((i, one));
                }
            }
        };
        let threads: Vec<_> = (0..4).map(|_| s.spawn(work)).collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect()
    });
    let (mut wrong, mut tried) = (Vec::new(), std::collections::BTreeSet::new());
    for (i, f) in &found {
        let row = &rows[*i];
        if row.kind != Kind::Exact || f.undone {
            tried.insert(row.name);
        }
        if !f.wrong.is_empty() {
            wrong.push(format!(
                "{} >> {}: {:?}\n  {}",
                row.before, row.keys, f.wrong, f.said
            ));
        }
    }
    let not: Vec<_> = all.iter().filter(|n| !tried.contains(*n)).collect();
    println!(
        "{} commands, not covered in this build: {} {not:?}",
        all.len(),
        not.len()
    );
    assert!(
        wrong.is_empty(),
        "{} of {}:\n{}",
        wrong.len(),
        found.len(),
        wrong.join("\n")
    );
}

/// Whether the layer new objects go on is off. A restored layer state can leave it so.
fn current_is_off(a: &App) -> bool {
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let current = doc.current_layer();
    doc.layers().iter().any(|l| l.id == current && !l.visible)
}

/// Fifty commands in a row, drawn from the list by a fixed seed, and all of them undone one
/// by one; then done again.
#[test]
fn fifty_commands_in_a_row_undo_back_to_the_start() {
    let rows = rows(COMMANDS);
    for seed in [1u64, 2, 3] {
        let mut a = fixture();
        let a = &mut a;
        let dir = files(true);
        let mut random = seed;
        let mut states = vec![(state(a), steps(a), "the start")];
        let mut tries = 0;
        while states.len() <= 50 {
            tries += 1;
            assert!(tries < 5000, "no more Undo steps after {}", states.len());
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let row = &rows[(random >> 33) as usize % rows.len()];
            if row.kind != Kind::Edit {
                continue;
            }
            for keys in [row.before, row.keys] {
                if keys.is_empty() || !names(keys).all(|n| n == "*" || place(a, n).is_some()) {
                    break;
                }
                run(a, &keys.replace("$DIR", &dir.0));
                for _ in 0..4 {
                    a.key(Key::Esc, 0, "");
                }
                let done = states.last().unwrap().1;
                if steps(a) > done && current_is_off(a) {
                    // What is drawn on a layer that is off is shown until the next redraw,
                    // which is not for this test: go back and draw another command.
                    for _ in done..steps(a) {
                        typed(a, "Undo\n");
                    }
                    break;
                }
                if steps(a) > done {
                    states.push((state(a), steps(a), keys));
                }
            }
        }
        a.refresh_display().unwrap();
        let mut wrong = Vec::new();
        for (word, back) in [("Undo", true), ("Redo", false)] {
            for i in 1..states.len() {
                let i = if back { states.len() - i } else { i };
                let (was, now) = (&states[i - 1], &states[i]);
                for _ in was.1..now.1 {
                    wrong.extend(step(a, word));
                }
                let want = if back { was } else { now };
                wrong.extend(difference(&want.0, &state(a)));
                assert!(
                    wrong.is_empty(),
                    "seed {seed}, {word} of {}: {wrong:?}",
                    now.2
                );
            }
        }
        assert_eq!(steps(a), states.last().unwrap().1);
    }
}

/// `Point1` on a layer of its own, and what is shown.
fn on_its_own_layer() -> (App, [u8; 16]) {
    let mut a = fixture();
    run(&mut a, "-Layer;L2;+Point1;ChangeLayer;L2");
    let id = named(&a, "Point1").unwrap();
    (a, id)
}

/// Undo and Redo of a step that turns a layer off or on show and hide the layer's objects,
/// whatever the step is called: before, only one called "Layer" did.
#[test]
fn undo_of_a_switched_layer_shows_what_was_shown() {
    let (mut a, id) = on_its_own_layer();
    let all = shown(&a).len();
    run(&mut a, "+Point1;OneLayerOff");
    assert_eq!(shown(&a).len(), all - 1);
    typed(&mut a, "Undo\n");
    assert!(shown(&a).contains_key(&id), "the layer is on again");
    typed(&mut a, "Redo\n");
    assert!(!shown(&a).contains_key(&id), "and off again");

    let (mut a, id) = on_its_own_layer();
    run(&mut a, "OneLayerOn;L2");
    assert_eq!(shown(&a).into_keys().collect::<Vec<_>>(), [id]);
    typed(&mut a, "Undo\n");
    assert_eq!(shown(&a).len(), all);
    typed(&mut a, "Redo\n");
    assert_eq!(shown(&a).len(), 1);
}

/// The same for a layer state put back.
#[test]
fn undo_of_a_restored_layer_state_hides_the_layers_again() {
    let (mut a, _) = on_its_own_layer();
    let all = shown(&a).len();
    run(
        &mut a,
        "LayerStateManager;Save;One;OneLayerOn;L2;LayerStateManager;Restore;One",
    );
    assert_eq!(shown(&a).len(), all);
    typed(&mut a, "Undo\n");
    assert_eq!(shown(&a).len(), 1);
    typed(&mut a, "Redo\n");
    assert_eq!(shown(&a).len(), all);
}
