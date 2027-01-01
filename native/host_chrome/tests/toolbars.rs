//! Toolbars as today's app shows them: the Standard favorites (SIDEBAR, 37 tools in
//! order with approved art), linked flyout toolbars opened from the tool corner, macro /
//! preset answers, left vs right click, and hover descriptions. Every button and every
//! flyout icon is driven through `Chrome::event`, the path the host uses.

use narwhal_host_chrome::*;
use narwhal_ui_core::draw_list::DrawList;
use narwhal_ui_paint_wgpu::{decode_v4, PaintOp};
use std::collections::BTreeSet;

const W: u32 = 1600;
const H: u32 = 900;

fn measure(text: &str, px: f64) -> f64 {
    text.chars().count() as f64 * px * 0.5
}

fn registry(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|s| s.to_string()).collect()
}

fn lay(c: &mut Chrome, s: &ChromeState) -> Vec<PaintOp> {
    let mut l = DrawList::new(W, H, 1).unwrap();
    c.layout(W, H, s, &mut measure, &mut l).unwrap();
    decode_v4(&l.finish().unwrap()).unwrap().ops
}

fn centre(r: Rect) -> (f64, f64) {
    ((r[0] + r[2]) / 2.0, H as f64 - (r[1] + r[3]) / 2.0)
}

fn press(c: &mut Chrome, t: &Target, button: PointerButton) -> Vec<Action> {
    let r = c
        .frame()
        .rect_of(t)
        .unwrap_or_else(|| panic!("{t:?} not drawn"));
    let (x, y) = centre(r);
    c.event(Input::PointerDown { x, y, button })
}

fn hover(c: &mut Chrome, t: &Target) {
    let r = c.frame().rect_of(t).unwrap();
    let (x, y) = centre(r);
    c.event(Input::PointerMove { x, y });
}

fn texts(ops: &[PaintOp]) -> Vec<String> {
    ops.iter()
        .filter_map(|o| match o {
            PaintOp::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// MEASURED today's app (`toolbars.sidebar_buttons()`, toolbar_data.SIDEBAR): the 37
/// favorites in order -- (label, left, right, icon after approved art, link).
const STANDARD: [(&str, &str, Option<&str>, &str, Option<&str>); 37] = [
    (
        "Cancel",
        "cancel",
        Some("pointsoff"),
        "narwhal-cancel.png",
        None,
    ),
    (
        "Point",
        "point",
        Some("points"),
        "narwhal-point.png",
        Some("Point"),
    ),
    (
        "Polyline",
        "polyline",
        Some("lines"),
        "narwhal-polyline.png",
        Some("Lines"),
    ),
    (
        "Control point curve",
        "curve",
        Some("curvethroughpt"),
        "narwhal-curve.png",
        Some("Curve"),
    ),
    (
        "Circle: center, radius",
        "circle",
        None,
        "narwhal-circle.png",
        Some("Circle"),
    ),
    (
        "Ellipse: From center",
        "ellipse",
        None,
        "narwhal-ellipse.png",
        Some("Ellipse"),
    ),
    (
        "Arc: Center, Start, Angle",
        "arc",
        None,
        "narwhal-arc.png",
        Some("Arc"),
    ),
    (
        "Rectangle: Corner to corner",
        "rectangle",
        None,
        "narwhal-rectangle_corner.png",
        Some("Rectangle"),
    ),
    (
        "Polygon: Center, Radius",
        "polygon",
        None,
        "narwhal-polygon.png",
        Some("Polygon"),
    ),
    (
        "Fillet curves",
        "fillet",
        None,
        "narwhal-fillet.png",
        Some("Curve Tools"),
    ),
    (
        "Surface from 3 or 4 corner points",
        "srfpt",
        None,
        "narwhal-srfpt.png",
        Some("Surface Creation"),
    ),
    (
        "Fillet surface",
        "filletsrf",
        None,
        "narwhal-filletsrf.png",
        Some("Surface Tools"),
    ),
    (
        "Box: Corner to corner, height",
        "box",
        None,
        "narwhal-box.png",
        Some("Solid Creation"),
    ),
    (
        "Boolean union",
        "booleanunion",
        None,
        "narwhal-booleanunion.png",
        Some("Solid Tools"),
    ),
    (
        "Project to surface",
        "project",
        None,
        "narwhal-project.png",
        Some("Curve From Object"),
    ),
    (
        "Mesh from surface/polysurface",
        "mesh",
        Some("tonurbs"),
        "narwhal-mesh.png",
        Some("Mesh Tools"),
    ),
    (
        "Join",
        "join",
        Some("joincopy"),
        "narwhal-join.png",
        Some("Join"),
    ),
    (
        "Explode",
        "explode",
        Some("extractsrf"),
        "narwhal-explode.png",
        None,
    ),
    ("Trim", "trim", Some("untrim"), "narwhal-trim.png", None),
    ("Split", "split", Some("split"), "narwhal-split.png", None),
    (
        "Group",
        "group",
        None,
        "generated-group.png",
        Some("Grouping"),
    ),
    (
        "Ungroup",
        "ungroup",
        Some("ungroupall"),
        "generated-ungroup.png",
        None,
    ),
    (
        "Edit points on",
        "editpton",
        Some("pointsoff"),
        "narwhal-editpton.png",
        None,
    ),
    (
        "Control points on",
        "pointson",
        Some("pointsoff"),
        "narwhal-pointson.png",
        Some("Point Edit"),
    ),
    (
        "Text object",
        "textobject",
        None,
        "narwhal-textobject.png",
        None,
    ),
    ("Move", "move", None, "narwhal-move.png", Some("Transform")),
    ("Copy", "copy", Some("copy"), "generated-copy.png", None),
    (
        "Rotate 2-D",
        "rotate",
        Some("rotate3d"),
        "narwhal-rotate.png",
        None,
    ),
    (
        "Scale 3-D",
        "scale",
        Some("scale2d"),
        "narwhal-scale.png",
        Some("Scale"),
    ),
    (
        "Analyze direction",
        "dir",
        Some("flip"),
        "narwhal-direction.png",
        Some("Analyze"),
    ),
    (
        "Rectangular array",
        "array",
        None,
        "narwhal-array.png",
        Some("Array"),
    ),
    (
        "Align top",
        "align",
        None,
        "narwhal-align.png",
        Some("Align and Distribute"),
    ),
    (
        "Flow along surface",
        "flowalongsrf",
        None,
        "narwhal-flowalongsrf.png",
        Some("Deformation Tools"),
    ),
    (
        "PushPull",
        "pushpull",
        None,
        "narwhal-pushpull.png",
        Some("PushPull"),
    ),
    (
        "Check objects",
        "check",
        None,
        "narwhal-check.png",
        Some("Diagnostics"),
    ),
    (
        "Block definition",
        "block",
        None,
        "narwhal-block.png",
        Some("Block"),
    ),
    (
        "History settings",
        "history",
        None,
        "narwhal-history.png",
        Some("History"),
    ),
];

#[test]
fn standard_is_todays_37_favorites_in_order_with_approved_art() {
    let c = Chrome::new(&registry(&[])).unwrap();
    let (name, buttons) = &c.toolbar_tabs()[0];
    assert_eq!(name, "Standard");
    let got: Vec<_> = buttons
        .iter()
        .map(|b| {
            (
                b.text.as_str(),
                b.command.as_deref().unwrap_or(""),
                b.right_command.as_deref(),
                b.icon.as_deref().unwrap_or(""),
                b.link.as_deref(),
            )
        })
        .collect();
    assert_eq!(got, STANDARD.to_vec());
    // Right-click descriptions come with the favorites.
    assert_eq!(buttons[1].right_tooltip, "Multiple points");
}

#[test]
fn approved_art_and_left_view_correction_apply_to_categories() {
    let c = Chrome::new(&registry(&[])).unwrap();
    let tab = |n: &str| &c.toolbar_tabs().iter().find(|(t, _)| t == n).unwrap().1;
    let set_view = tab("Set View");
    assert_eq!(set_view[12].text, "Right view");
    assert_eq!(
        set_view[12].icon.as_deref(),
        Some("generated-right-view.png")
    );
    assert_eq!(set_view[13].text, "Left view");
    assert_eq!(
        set_view[13].icon.as_deref(),
        Some("generated-left-view.png")
    );
    assert_eq!(
        tab("Visibility")[1].icon.as_deref(),
        Some("generated-show.png")
    );
    // Every approved icon is a known, registered icon id.
    for (_, b) in c.toolbar_tabs() {
        for b in b {
            if let Some(i) = &b.icon {
                assert!(c.icon_ids().contains_key(i), "{i} has no image id");
            }
        }
    }
}

#[test]
fn all_28_flyouts_load_with_their_icons() {
    let c = Chrome::new(&registry(&[])).unwrap();
    assert_eq!(c.flyouts().len(), 28);
    for (name, buttons) in c.flyouts() {
        assert!(!buttons.is_empty(), "{name} empty");
        assert!(buttons.iter().all(|b| !b.is_separator()));
        for b in buttons.iter().filter_map(|b| b.icon.as_ref()) {
            assert!(c.icon_ids().contains_key(b), "{name}: {b} has no image id");
        }
    }
    // Every favorite with a linked toolbar has its flyout.
    for (_, _, _, _, link) in STANDARD {
        if let Some(l) = link {
            assert!(c.flyouts().contains_key(l), "{l}");
        }
    }
    let lines = &c.flyouts()["Lines"];
    assert_eq!(lines[0].text, "Line");
    assert_eq!(lines[0].icon.as_deref(), Some("narwhal-line.png"));
}

/// Every Standard favorite: left runs its command (or says it is not implemented),
/// right runs its alternate; the linked corner opens exactly its flyout; every flyout
/// icon runs on left and right press and closes the flyout.
#[test]
fn every_favorite_and_every_flyout_icon_acts_through_events() {
    let all: Vec<&str> = STANDARD.iter().map(|s| s.1).collect();
    for registered in [registry(&[]), registry(&all)] {
        let mut c = Chrome::new(&registered).unwrap();
        let s = ChromeState::default();
        lay(&mut c, &s);
        for (i, (label, left, right, _, link)) in STANDARD.iter().enumerate() {
            let a = press(&mut c, &Target::Tool(i), PointerButton::Left);
            let ok = registered.contains(*left);
            match &a[..] {
                [Action::RunCommand(k)] => assert!(ok && k == left, "{label}: {a:?}"),
                [Action::RunToolbar { command, .. }] => {
                    assert!(ok && command == left, "{label}: {a:?}")
                }
                [Action::NotImplemented(k)] => assert!(!ok && k == left, "{label}: {a:?}"),
                _ => panic!("{label}: {a:?}"),
            }
            let a = press(&mut c, &Target::Tool(i), PointerButton::Right);
            match (right, &a[..]) {
                (None, [Action::Unbound(_)]) => {}
                (Some(r), [Action::NotImplemented(k)]) => assert_eq!(k, r),
                (Some(r), [Action::RunCommand(k)])
                | (Some(r), [Action::RunToolbar { command: k, .. }]) => {
                    assert_eq!(k, r);
                    assert!(registered.contains(*r));
                }
                _ => panic!("{label} right: {a:?}"),
            }
            match link {
                None => assert!(c.frame().rect_of(&Target::ToolFlyout(i)).is_none()),
                Some(link) => {
                    assert_eq!(
                        press(&mut c, &Target::ToolFlyout(i), PointerButton::Left),
                        [Action::Redraw]
                    );
                    assert_eq!(c.open_flyout(), Some(*link));
                    lay(&mut c, &s);
                    let n = c.flyouts()[*link].len();
                    for k in 0..n {
                        for button in [PointerButton::Left, PointerButton::Right] {
                            if c.open_flyout().is_none() {
                                press(&mut c, &Target::ToolFlyout(i), PointerButton::Left);
                                lay(&mut c, &s);
                            }
                            let b = c.flyouts()[*link][k].clone();
                            let a = press(&mut c, &Target::FlyoutItem(k), button);
                            assert_eq!(c.open_flyout(), None, "{link}[{k}] stays open");
                            assert_eq!(a.last(), Some(&Action::Redraw));
                            let right = button == PointerButton::Right;
                            let cmd = if right { &b.right_command } else { &b.command };
                            match (&a[0], cmd) {
                                (Action::Unbound(_), None) => {}
                                (Action::NotImplemented(x), Some(c2)) => {
                                    assert_eq!(x, c2);
                                    assert!(!c.button_enabled(&b, right));
                                }
                                (Action::RunCommand(x), Some(c2))
                                | (Action::RunToolbar { command: x, .. }, Some(c2)) => {
                                    assert_eq!(x, c2);
                                    assert!(c.button_enabled(&b, right));
                                }
                                other => panic!("{link}[{k}] {button:?}: {other:?}"),
                            }
                            lay(&mut c, &s);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn flyout_dismissal_matches_todays_app() {
    let mut c = Chrome::new(&registry(&["circle", "line"])).unwrap();
    let s = ChromeState::default();
    lay(&mut c, &s);
    // Escape closes.
    press(&mut c, &Target::ToolFlyout(2), PointerButton::Left);
    lay(&mut c, &s);
    assert!(c.frame().rect_of(&Target::FlyoutPanel).is_some());
    assert_eq!(c.event(Input::Escape), [Action::Redraw]);
    assert_eq!(c.open_flyout(), None);
    lay(&mut c, &s);
    assert!(c.frame().rect_of(&Target::FlyoutPanel).is_none());
    // A press on the flyout background is taken and keeps it open.
    press(&mut c, &Target::ToolFlyout(2), PointerButton::Left);
    lay(&mut c, &s);
    let p = c.frame().rect_of(&Target::FlyoutPanel).unwrap();
    let a = c.event(Input::PointerDown {
        x: p[0] + 1.5,
        y: H as f64 - (p[3] - 2.0),
        button: PointerButton::Left,
    });
    assert_eq!(a, [Action::Consumed]);
    assert_eq!(c.open_flyout(), Some("Lines"));
    // A right press elsewhere only closes it.
    let a = press(&mut c, &Target::Tool(4), PointerButton::Right);
    assert_eq!(a, [Action::Redraw]);
    assert_eq!(c.open_flyout(), None);
    // A left press elsewhere closes it and goes through to what is under it.
    lay(&mut c, &s);
    press(&mut c, &Target::ToolFlyout(2), PointerButton::Left);
    lay(&mut c, &s);
    let a = press(&mut c, &Target::Tool(4), PointerButton::Left);
    assert_eq!(a, [Action::RunCommand("circle".into()), Action::Redraw]);
    assert_eq!(c.open_flyout(), None);
    // The Line icon of the Lines flyout runs Line.
    lay(&mut c, &s);
    press(&mut c, &Target::ToolFlyout(2), PointerButton::Left);
    lay(&mut c, &s);
    assert_eq!(
        press(&mut c, &Target::FlyoutItem(0), PointerButton::Left),
        [Action::RunCommand("line".into()), Action::Redraw]
    );
}

#[test]
fn macros_and_presets_answer_the_prompts() {
    let mut c = Chrome::new(&registry(&["circle", "polygon", "split", "align"])).unwrap();
    let s = ChromeState::default();
    lay(&mut c, &s);
    // Polygon's macro sets the mode (`! _Polygon _Mode=_Inscribed`).
    assert_eq!(
        press(&mut c, &Target::Tool(8), PointerButton::Left),
        [Action::RunToolbar {
            command: "polygon".into(),
            answers: vec!["Mode=Inscribed".into()],
            has_rest: false,
        }]
    );
    // Split's right-click macro pauses for a pick (`_Split _Pause _Isocurve`).
    assert_eq!(
        press(&mut c, &Target::Tool(19), PointerButton::Right),
        [Action::RunToolbar {
            command: "split".into(),
            answers: vec![],
            has_rest: true,
        }]
    );
    // The Circle flyout's named modes apply their preset; unrouted rows say so.
    press(&mut c, &Target::ToolFlyout(4), PointerButton::Left);
    lay(&mut c, &s);
    let circle = c.flyouts()["Circle"].clone();
    let k = circle
        .iter()
        .position(|b| b.text == "Circle: 3 points")
        .unwrap();
    assert_eq!(
        press(&mut c, &Target::FlyoutItem(k), PointerButton::Left),
        [
            Action::RunToolbar {
                command: "circle".into(),
                answers: vec!["3Point".into()],
                has_rest: false,
            },
            Action::Redraw
        ]
    );
    // The preset wins over the row's macro (`_Circle _Diameter`), as today.
    lay(&mut c, &s);
    press(&mut c, &Target::ToolFlyout(4), PointerButton::Left);
    lay(&mut c, &s);
    let k = circle
        .iter()
        .position(|b| b.text == "Circle: diameter")
        .unwrap();
    assert_eq!(
        press(&mut c, &Target::FlyoutItem(k), PointerButton::Left)[0],
        Action::RunToolbar {
            command: "circle".into(),
            answers: vec!["Radius/Diameter=Diameter".into()],
            has_rest: false,
        }
    );
    let k = circle.iter().position(|b| !b.available).unwrap();
    lay(&mut c, &s);
    press(&mut c, &Target::ToolFlyout(4), PointerButton::Left);
    lay(&mut c, &s);
    assert!(matches!(
        &press(&mut c, &Target::FlyoutItem(k), PointerButton::Left)[0],
        Action::NotImplemented(_)
    ));
}

#[test]
fn hover_describes_both_clicks_and_the_linked_toolbar() {
    let mut c = Chrome::new(&registry(&["point"])).unwrap();
    let s = ChromeState::default();
    lay(&mut c, &s);
    assert!(!texts(&lay(&mut c, &s)).iter().any(|t| t == "Single point"));
    hover(&mut c, &Target::Tool(1));
    let t = texts(&lay(&mut c, &s));
    assert!(t.iter().any(|x| x == "Single point"), "{t:?}");
    assert!(t
        .iter()
        .any(|x| x == "right-click: Multiple points - not implemented yet"));
    // The flyout mark is drawn as a triangle (host_chrome 21403da15), not a glyph.
    assert!(t.iter().any(|x| x == " opens the Point toolbar"), "{t:?}");
    assert!(t.iter().all(|x| !x.contains('\u{25E2}')), "{t:?}");
    // Flyout icons describe themselves beside the flyout.
    press(&mut c, &Target::ToolFlyout(1), PointerButton::Left);
    lay(&mut c, &s);
    // Once the flyout opens, the button's own tooltip is gone even while the pointer
    // still rests on the button (MEASURED run4 left_toolbar/99-hold-flyout: it covered
    // half the flyout's icons).
    hover(&mut c, &Target::Tool(1));
    assert!(c.open_flyout().is_some());
    let t = texts(&lay(&mut c, &s));
    assert!(!t.iter().any(|x| x == "Single point"), "{t:?}");
    hover(&mut c, &Target::FlyoutItem(0));
    let first = c.flyouts()["Point"][0].tooltip.clone();
    let t = texts(&lay(&mut c, &s));
    assert!(t.iter().any(|x| x.starts_with(&first)), "{first}: {t:?}");
}

/// MEASURED ui.py `_draw_view_preferences`: Theme, Interface Scale and Show Unavailable
/// sit before the View menu's first separator, and each row runs a host command.
#[test]
fn view_menu_carries_todays_preferences_block() {
    use narwhal_host_chrome::content::MenuRow;
    let c = Chrome::new(&registry(&[])).unwrap();
    let rows = &c.menus().iter().find(|(t, _)| t == "View").unwrap().1;
    let first_sep = rows.iter().position(|r| *r == MenuRow::Separator).unwrap();
    let labels: Vec<&str> = rows[first_sep..first_sep + 5]
        .iter()
        .map(|r| r.label())
        .collect();
    assert_eq!(
        labels,
        ["", "Theme", "Interface Scale", "Show Unavailable", ""]
    );
    let MenuRow::Submenu { rows: theme, .. } = &rows[first_sep + 1] else {
        panic!()
    };
    let cmds: Vec<_> = theme
        .iter()
        .map(|r| match r {
            MenuRow::Item {
                command,
                enabled: true,
                ..
            } => command.clone().unwrap(),
            r => panic!("{r:?}"),
        })
        .collect();
    assert_eq!(
        cmds,
        [format!("{VIEW_THEME}light"), format!("{VIEW_THEME}dark")]
    );
    let MenuRow::Submenu { rows: scale, .. } = &rows[first_sep + 2] else {
        panic!()
    };
    let labels: Vec<&str> = scale.iter().map(|r| r.label()).collect();
    assert_eq!(
        labels,
        [
            "Automatic",
            "75%",
            "90%",
            "100%",
            "110%",
            "125%",
            "150%",
            "175%",
            "200%"
        ]
    );
    assert!(rows[first_sep + 1..first_sep + 4]
        .iter()
        .all(|r| r.enabled()));
}

/// The View rows click through `Chrome::event` to their host commands, and the chosen
/// theme / scale / hiding state carry check marks (ui.py's CHECKMARK icons).
#[test]
fn view_preference_rows_run_and_show_their_choice() {
    use narwhal_host_chrome::content::MenuRow;
    let mut c = Chrome::new(&registry(&[])).unwrap();
    let s = ChromeState::default();
    c.set_view_prefs(narwhal_ui_core::theme::ThemeId::Dark, 125, 130, true);
    let view = c.menus().iter().position(|(t, _)| t == "View").unwrap();
    let rows = &c.menus()[view].1;
    let sep = rows.iter().position(|r| *r == MenuRow::Separator).unwrap();
    let MenuRow::Submenu { rows: scale, .. } = &rows[sep + 2] else {
        panic!()
    };
    assert_eq!(scale[0].label(), "Automatic (130%)");
    assert!(c.is_checked(&format!("{VIEW_THEME}dark")));
    assert!(!c.is_checked(&format!("{VIEW_THEME}light")));
    assert!(c.is_checked(&format!("{VIEW_SCALE}125")));
    assert!(
        !c.is_checked(VIEW_SHOW_UNAVAILABLE),
        "ticked only while hiding"
    );
    lay(&mut c, &s);
    press(&mut c, &Target::MenuTitle(view), PointerButton::Left);
    let ticks = |ops: &[PaintOp]| {
        ops.iter()
            .filter(|o| matches!(o, PaintOp::Lines { xy, .. } if xy.len() == 8))
            .count()
    };
    let before = ticks(&lay(&mut c, &s));
    press(
        &mut c,
        &Target::MenuRow(vec![view, sep + 1]),
        PointerButton::Left,
    );
    let ops = lay(&mut c, &s);
    let a = press(
        &mut c,
        &Target::MenuRow(vec![view, sep + 1, 1]),
        PointerButton::Left,
    );
    assert_eq!(a[0], Action::RunCommand(format!("{VIEW_THEME}dark")));
    // The open Theme submenu drew one tick (two line segments) for Dark.
    assert_eq!(
        ticks(&ops) - before,
        1,
        "one checked row in the open Theme submenu"
    );
}

/// Bug report: View > Theme > Dark "is stuck on light". The natural diagonal path from
/// the Theme row to Dark crosses the Interface Scale row, which swapped the submenu, so
/// the click landed on Interface Scale > Automatic. A step heading into the open
/// submenu keeps it; a step straight down still switches.
#[test]
fn a_diagonal_path_to_the_theme_submenu_keeps_it_open() {
    use narwhal_host_chrome::content::MenuRow;
    let mut c = Chrome::new(&registry(&[])).unwrap();
    let s = ChromeState::default();
    lay(&mut c, &s);
    let view = c.menus().iter().position(|(t, _)| t == "View").unwrap();
    let sep = {
        let rows = &c.menus()[view].1;
        rows.iter().position(|r| *r == MenuRow::Separator).unwrap()
    };
    press(&mut c, &Target::MenuTitle(view), PointerButton::Left);
    lay(&mut c, &s);
    let theme_row = c
        .frame()
        .rect_of(&Target::MenuRow(vec![view, sep + 1]))
        .unwrap();
    let scale_row = c
        .frame()
        .rect_of(&Target::MenuRow(vec![view, sep + 2]))
        .unwrap();
    hover(&mut c, &Target::MenuRow(vec![view, sep + 1]));
    lay(&mut c, &s);
    let dark = c
        .frame()
        .rect_of(&Target::MenuRow(vec![view, sep + 1, 1]))
        .expect("Theme submenu open");
    // Walk from the Theme row's middle toward Dark in small steps, the way a hand does.
    let (x0, y0) = centre(theme_row);
    let (x1, y1) = centre(dark);
    let mut crossed_scale = false;
    for k in 1..=24 {
        let f = k as f64 / 24.0;
        let (x, y) = (x0 + (x1 - x0) * f, y0 + (y1 - y0) * f);
        let ly = H as f64 - y;
        crossed_scale |= x < scale_row[2] && ly >= scale_row[1] && ly < scale_row[3];
        c.event(Input::PointerMove { x, y });
        lay(&mut c, &s);
    }
    assert!(
        crossed_scale,
        "the path must cross Interface Scale to test anything"
    );
    let a = press(
        &mut c,
        &Target::MenuRow(vec![view, sep + 1, 1]),
        PointerButton::Left,
    );
    assert_eq!(a[0], Action::RunCommand(format!("{VIEW_THEME}dark")));

    // Moving straight down onto Interface Scale (not toward the submenu) still opens it.
    press(&mut c, &Target::MenuTitle(view), PointerButton::Left);
    lay(&mut c, &s);
    hover(&mut c, &Target::MenuRow(vec![view, sep + 1]));
    lay(&mut c, &s);
    hover(&mut c, &Target::MenuRow(vec![view, sep + 2]));
    lay(&mut c, &s);
    assert!(
        c.frame()
            .rect_of(&Target::MenuRow(vec![view, sep + 2, 0]))
            .is_some(),
        "Interface Scale opened on a direct hover"
    );
}

/// ui.py `set_show_unavailable`: off hides unavailable menu rows, tools and flyout
/// tools; on shows them again, their icons toned grey and faint (`_draw_icon` with
/// the unavailable tone shader -> draw-list IMAGE_TONE | IMAGE_UNAVAILABLE).
#[test]
fn show_unavailable_hides_or_greys_unavailable_items() {
    use narwhal_ui_core::draw_list::{IMAGE_DARK, IMAGE_TONE, IMAGE_UNAVAILABLE};
    use narwhal_ui_core::theme::ThemeId;
    let mut c = Chrome::new(&registry(&["line", "circle"])).unwrap();
    let names: Vec<String> = c.icon_ids().keys().cloned().collect();
    for n in &names {
        c.mark_icon_ready(n);
    }
    let all_rows: usize = c.menus().iter().map(|(_, r)| r.len()).sum();
    let standard = c.toolbar_tabs()[0].1.len();
    let s = ChromeState::default();
    let flags = |ops: &[PaintOp]| -> Vec<u32> {
        ops.iter()
            .filter_map(|o| match o {
                PaintOp::Image { flags, .. } => Some(*flags),
                _ => None,
            })
            .collect()
    };
    let f = flags(&lay(&mut c, &s));
    assert!(f.contains(&0), "available tools draw plain");
    assert!(
        f.contains(&(IMAGE_TONE | IMAGE_UNAVAILABLE)),
        "unavailable tools greyed: {f:?}"
    );
    let dark = ChromeState {
        theme: ThemeId::Dark,
        ..ChromeState::default()
    };
    let f = flags(&lay(&mut c, &dark));
    assert!(f.contains(&(IMAGE_TONE | IMAGE_DARK)));
    assert!(f.contains(&(IMAGE_TONE | IMAGE_DARK | IMAGE_UNAVAILABLE)));

    c.set_view_prefs(ThemeId::Light, 0, 100, false);
    assert!(c.is_checked(VIEW_SHOW_UNAVAILABLE));
    let shown = c.toolbar_tabs()[0].1.clone();
    assert!(
        !shown.is_empty() && shown.len() < standard,
        "{} of {standard}",
        shown.len()
    );
    assert!(shown.iter().all(|b| c.button_enabled(b, false)));
    assert!(c
        .flyouts()
        .values()
        .flatten()
        .all(|b| c.button_enabled(b, false)));
    let hidden_rows: usize = c.menus().iter().map(|(_, r)| r.len()).sum();
    assert!(hidden_rows < all_rows);
    fn none_disabled(rows: &[narwhal_host_chrome::content::MenuRow]) -> bool {
        use narwhal_host_chrome::content::MenuRow;
        rows.iter().all(|r| match r {
            MenuRow::Separator => true,
            MenuRow::Submenu { rows, enabled, .. } => *enabled && none_disabled(rows),
            r => r.enabled(),
        })
    }
    assert!(c.menus().iter().all(|(_, r)| none_disabled(r)));
    let f = flags(&lay(&mut c, &s));
    assert!(!f.iter().any(|x| x & IMAGE_UNAVAILABLE != 0), "{f:?}");

    c.set_view_prefs(ThemeId::Light, 0, 100, true);
    assert_eq!(c.toolbar_tabs()[0].1.len(), standard);
    assert_eq!(
        c.menus().iter().map(|(_, r)| r.len()).sum::<usize>(),
        all_rows
    );
}

/// The recent-files list survives View > Show Unavailable being toggled (the list is
/// kept in the full menus, then re-filtered), and a list set while hiding shows too.
#[test]
fn recent_files_survive_show_unavailable_toggle() {
    use narwhal_host_chrome::content::MenuRow;
    use narwhal_ui_core::theme::ThemeId;
    fn recent(rows: &[MenuRow]) -> Option<Vec<String>> {
        rows.iter().find_map(|r| match r {
            MenuRow::Submenu { label, rows, .. }
                if label == narwhal_host_chrome::RECENT_FILES_LABEL =>
            {
                Some(
                    rows.iter()
                        .filter_map(|r| match r {
                            MenuRow::Item { label, .. } => Some(label.clone()),
                            _ => None,
                        })
                        .collect(),
                )
            }
            MenuRow::Submenu { rows, .. } => recent(rows),
            _ => None,
        })
    }
    let listed = |c: &Chrome| c.menus().iter().find_map(|(_, r)| recent(r));
    let mut c = Chrome::new(&registry(&[])).unwrap();
    let files = [("1 a.3dm".to_string(), "Open \"/tmp/a.3dm\"".to_string())];
    c.set_recent_files(&files);
    assert_eq!(listed(&c), Some(vec!["1 a.3dm".to_string()]));
    c.set_view_prefs(ThemeId::Light, 0, 100, false);
    assert_eq!(
        listed(&c),
        Some(vec!["1 a.3dm".to_string()]),
        "hidden-unavailable"
    );
    c.set_view_prefs(ThemeId::Light, 0, 100, true);
    assert_eq!(listed(&c), Some(vec!["1 a.3dm".to_string()]), "shown again");
    c.set_view_prefs(ThemeId::Light, 0, 100, false);
    let more = [
        ("1 b.3dm".to_string(), "Open \"/tmp/b.3dm\"".to_string()),
        files[0].clone(),
    ];
    c.set_recent_files(&more);
    assert_eq!(listed(&c).map(|v| v.len()), Some(2), "set while hiding");
    c.set_view_prefs(ThemeId::Light, 0, 100, true);
    assert_eq!(listed(&c).map(|v| v.len()), Some(2));
}

/// Today's app has no flyout data for the linked toolbars outside the 28 (`toolbar_data.FLYOUTS`
/// holds 28; `sidebar_flyout_rows` gives `[]` and the app logs "<name> toolbar is
/// unavailable"). The native chrome shows exactly that: nothing opens, it says so.
#[test]
fn linked_toolbars_without_flyout_data_are_unavailable_like_todays_app() {
    let tabs = content::toolbar_tabs().unwrap();
    let c = Chrome::new(&registry(&[])).unwrap();
    let mut linked = BTreeSet::new();
    for (_, buttons) in &tabs {
        linked.extend(buttons.iter().filter_map(|b| b.link.clone()));
    }
    // The Standard tab holds today's favorites; the other tabs link further.
    let missing: Vec<&String> = linked
        .iter()
        .filter(|l| !c.flyouts().contains_key(*l))
        .collect();
    assert!(missing.len() == 35, "{missing:?}");
    let mut driven = 0;
    for (name, buttons) in &tabs {
        let mut c = Chrome::new(&registry(&[])).unwrap();
        let s = ChromeState {
            active_tab: Some(name.clone()),
            ..ChromeState::default()
        };
        lay(&mut c, &s);
        for (i, b) in buttons.iter().enumerate() {
            let Some(link) = &b.link else { continue };
            if c.flyouts().contains_key(link) || c.frame().rect_of(&Target::ToolFlyout(i)).is_none()
            {
                continue;
            }
            let a = press(&mut c, &Target::ToolFlyout(i), PointerButton::Left);
            assert_eq!(
                a,
                [
                    Action::NotImplemented(format!("{link} toolbar")),
                    Action::Redraw
                ]
            );
            assert_eq!(c.open_flyout(), None, "{link}");
            driven += 1;
        }
    }
    assert!(driven >= 10, "{driven}");
}

/// MEASURED ui.py `_draw_left_sidebar`: the linked corner plate is the light accent on
/// hover and the BORDER colour while pressed (`SIDEBAR_FLYOUT_PRESSED_COLOR`); it is not
/// lit just because its flyout is open; the press ends when the pointer moves on.
#[test]
fn linked_corner_press_state_matches_todays_plate() {
    let tabs = content::toolbar_tabs().unwrap();
    let (name, idx, link) = tabs
        .iter()
        .find_map(|(n, bs)| {
            let ci = Chrome::new(&registry(&[])).ok()?;
            bs.iter().enumerate().find_map(|(i, b)| {
                let l = b.link.clone()?;
                (!ci.flyouts().contains_key(&l) && i < 6).then(|| (n.clone(), i, l))
            })
        })
        .expect("an unavailable linked tool near the top");
    let _ = link;
    let mut c = Chrome::new(&registry(&[])).unwrap();
    let s = ChromeState {
        active_tab: Some(name),
        ..ChromeState::default()
    };
    let plate = |c: &mut Chrome| -> Vec<[f32; 4]> {
        let ops = lay(c, &s);
        let r = c.frame().rect_of(&Target::ToolFlyout(idx)).unwrap();
        ops.iter()
            .filter_map(|o| match o {
                PaintOp::Rect { rect, color }
                    if (rect[0] as f64 - r[0]).abs() < 1.5
                        && (rect[1] as f64 - r[1]).abs() < 1.5 =>
                {
                    Some(*color)
                }
                _ => None,
            })
            .collect()
    };
    lay(&mut c, &s);
    let idle = plate(&mut c);
    hover(&mut c, &Target::ToolFlyout(idx));
    let hovered = plate(&mut c);
    press(&mut c, &Target::ToolFlyout(idx), PointerButton::Left);
    let pressed = plate(&mut c);
    assert_eq!(hovered.len(), idle.len() + 2);
    assert_eq!(pressed.len(), hovered.len());
    // Frame (BORDER) first, then the fill: ACCENT_SOFT on hover, BORDER when pressed.
    let (hf, pf) = (hovered[hovered.len() - 1], pressed[pressed.len() - 1]);
    assert_eq!(
        hovered[hovered.len() - 2],
        pressed[pressed.len() - 2],
        "frame is BORDER"
    );
    assert_eq!(pressed[pressed.len() - 2], pf, "pressed fill is BORDER");
    assert_ne!(hf, pf);
    // Moving the pointer off ends the press.
    c.event(Input::PointerMove { x: 1.0, y: 1.0 });
    assert_eq!(plate(&mut c).len(), idle.len());
}

/// An open flyout does not light its tool's corner (today lights it on hover / press only).
#[test]
fn open_flyout_does_not_light_its_corner() {
    let mut c = Chrome::new(&registry(&[])).unwrap();
    let s = ChromeState::default();
    let rects = |c: &mut Chrome| {
        let ops = lay(c, &s);
        let r = c.frame().rect_of(&Target::ToolFlyout(2)).unwrap();
        ops.iter()
            .filter(|o| {
                matches!(o, PaintOp::Rect { rect, .. }
                if (rect[0] as f64 - r[0]).abs() < 1.5 && (rect[1] as f64 - r[1]).abs() < 1.5)
            })
            .count()
    };
    let idle = rects(&mut c);
    press(&mut c, &Target::ToolFlyout(2), PointerButton::Left);
    c.event(Input::PointerMove { x: 1.0, y: 1.0 });
    assert_eq!(c.open_flyout(), Some("Lines"));
    assert_eq!(rects(&mut c), idle);
}

/// MEASURED ui.py sidebar_click (run6 buttons_nav 02): a right click on Box, which has
/// no right command, says "Box: Corner to corner, height: nothing bound to that button".
#[test]
fn right_click_on_a_button_with_no_right_command_names_it() {
    let mut c = Chrome::new(&registry(&["box"])).unwrap();
    let s = ChromeState::default();
    lay(&mut c, &s);
    let i = STANDARD
        .iter()
        .position(|(l, ..)| *l == "Box: Corner to corner, height")
        .unwrap();
    assert_eq!(STANDARD[i].2, None);
    assert_eq!(
        press(&mut c, &Target::Tool(i), PointerButton::Right),
        [Action::Unbound("Box: Corner to corner, height".into())]
    );
}

/// OURS (MitCad look): with the Sketch category active the chrome draws a
/// ribbon band under the category strip (grouped buttons, Tool targets in
/// the band) and the dock gains the Sketch palette tab.
#[test]
fn sketch_tab_shows_a_ribbon_and_the_sketch_palette_tab() {
    use narwhal_host_chrome::DockTab;
    assert!(DockTab::ALL.contains(&DockTab::Sketch));
    let s = ChromeState {
        active_tab: Some("Sketch".into()),
        ..ChromeState::default()
    };
    let mut c = Chrome::new(&registry(&[])).unwrap();
    lay(&mut c, &s);
    let f = c.frame().clone();
    assert!(
        f.regions.ribbon[3] - f.regions.ribbon[1] > 0.0,
        "ribbon band present: {:?}",
        f.regions.ribbon
    );
    let tool0 = f
        .rect_of(&Target::Tool(0))
        .expect("first ribbon tool drawn");
    assert!(
        tool0[1] >= f.regions.ribbon[1] && tool0[3] <= f.regions.ribbon[3],
        "{tool0:?} inside ribbon {:?}",
        f.regions.ribbon
    );
    // Without the Sketch category there is no ribbon.
    let plain = ChromeState::default();
    let mut c2 = Chrome::new(&registry(&[])).unwrap();
    lay(&mut c2, &plain);
    assert_eq!(
        c2.frame().regions.ribbon[3] - c2.frame().regions.ribbon[1],
        0.0
    );
    // Ribbon buttons run their command when registered (Line in Create,
    // and XY Plane in the Plane group).
    let mut c3 = Chrome::new(&registry(&["sketchline", "sketchxy"])).unwrap();
    lay(&mut c3, &s);
    let flat = content::sketch_groups()
        .into_iter()
        .flat_map(|(_, bs)| bs)
        .collect::<Vec<_>>();
    let line_idx = flat
        .iter()
        .position(|b| b.command.as_deref() == Some("sketchline"))
        .expect("Line button in sketch groups");
    let a = press(&mut c3, &Target::Tool(line_idx), PointerButton::Left);
    assert_eq!(a[0], Action::RunCommand("sketchline".into()), "{a:?}");
    let xy_idx = flat
        .iter()
        .position(|b| b.command.as_deref() == Some("sketchxy"))
        .expect("XY Plane button in sketch groups");
    let a_xy = press(&mut c3, &Target::Tool(xy_idx), PointerButton::Left);
    assert_eq!(a_xy[0], Action::RunCommand("sketchxy".into()), "{a_xy:?}");
}
