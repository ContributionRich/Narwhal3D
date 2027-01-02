//! View > Text Size and Icon Size (#179): text and icons sized apart. Every check goes
//! through `Chrome::layout` and the hit map the host uses.

use narwhal_host_chrome::content::MenuRow;
use narwhal_host_chrome::*;
use narwhal_ui_core::draw_list::DrawList;
use narwhal_ui_core::theme::ThemeId;
use narwhal_ui_paint_wgpu::{decode_v4, PaintOp};
use std::collections::BTreeSet;

const W: u32 = 1920;
const H: u32 = 1048;

fn measure(text: &str, px: f64) -> f64 {
    text.chars().count() as f64 * px * 0.5
}

/// A chrome whose icons all count as loaded.
fn chrome() -> Chrome {
    let mut c = Chrome::new(&BTreeSet::new()).unwrap();
    let names: Vec<String> = c.icon_ids().keys().cloned().collect();
    for n in names {
        c.mark_icon_ready(&n);
    }
    c
}

/// Text and icons at `text` and `icons` times interface scale `s`.
fn state(s: f64, text: f64, icons: f64) -> ChromeState {
    ChromeState {
        scale: s * text,
        text_size: text,
        icon_size: icons,
        compact: false,
        toolbar_labels: true,
        osnap: vec![("End".into(), true, 0)],
        ..ChromeState::default()
    }
}

fn lay(c: &mut Chrome, s: &ChromeState) -> Vec<PaintOp> {
    let mut l = DrawList::new(W, H, 1).unwrap();
    c.layout(W, H, s, &mut measure, &mut l).unwrap();
    decode_v4(&l.finish().unwrap()).unwrap().ops
}

/// The images drawn inside `r`.
fn images_in(ops: &[PaintOp], r: Rect) -> Vec<Rect> {
    ops.iter()
        .filter_map(|o| match o {
            PaintOp::Image { rect, .. } => Some(rect.map(f64::from)),
            _ => None,
        })
        .filter(|q| {
            q[0] >= r[0] - 1.0 && q[2] <= r[2] + 1.0 && q[1] >= r[1] - 1.0 && q[3] <= r[3] + 1.0
        })
        .collect()
}

/// `(text, x, baseline, size)` of every text drawn.
fn texts(ops: &[PaintOp]) -> Vec<(String, f64, f64, f64)> {
    ops.iter()
        .filter_map(|o| match o {
            PaintOp::Text {
                text, x, y, size, ..
            } => Some((text.clone(), f64::from(*x), f64::from(*y), f64::from(*size))),
            _ => None,
        })
        .collect()
}

fn size_of(ops: &[PaintOp], name: &str) -> f64 {
    let all = texts(ops);
    let t = all.iter().find(|t| t.0 == name);
    t.unwrap_or_else(|| panic!("{name:?} not drawn")).3
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1.01
}

/// The widths of the icons in the category strip, the tool grid and the tab rail.
fn icon_widths(c: &Chrome, ops: &[PaintOp]) -> [f64; 3] {
    let r = c.frame().regions;
    let tab = c
        .frame()
        .rect_of(&Target::DockTab(DockTab::ALL[0]))
        .unwrap();
    [r.category, r.left, tab].map(|area| {
        let all = images_in(ops, area);
        assert!(!all.is_empty(), "no icon in {area:?}");
        let w = all[0][2] - all[0][0];
        assert!(all
            .iter()
            .all(|q| near(q[2] - q[0], w) && near(q[3] - q[1], w)));
        w
    })
}

#[test]
fn text_and_icon_size_rows_sit_under_interface_scale_and_show_the_choice() {
    let mut c = chrome();
    c.set_view_prefs(ThemeId::Light, 0, 100, [150, 90], true);
    let rows = c
        .menus()
        .iter()
        .find(|(t, _)| t == "View")
        .unwrap()
        .1
        .clone();
    for (label, prefix, on, off) in [
        ("Text Size", VIEW_TEXT_SIZE, 150, 90),
        ("Icon Size", VIEW_ICON_SIZE, 90, 150),
    ] {
        let sub = rows.iter().find(|r| r.label() == label).unwrap();
        let MenuRow::Submenu { rows: sub, .. } = sub else {
            panic!("{label} is a submenu")
        };
        let got: Vec<String> = sub
            .iter()
            .map(|r| match r {
                MenuRow::Item {
                    command: Some(k),
                    enabled: true,
                    ..
                } => k.clone(),
                r => panic!("{r:?}"),
            })
            .collect();
        let want: Vec<String> = SCALE_CHOICES
            .iter()
            .map(|p| format!("{prefix}{p}"))
            .collect();
        assert_eq!(got, want, "{label}");
        assert!(c.is_checked(&format!("{prefix}{on}")), "{label}");
        assert!(!c.is_checked(&format!("{prefix}{off}")), "{label}");
    }
}

#[test]
fn larger_icons_leave_the_text_and_get_room() {
    for s in [0.65, 1.0, 1.3] {
        let mut c = chrome();
        let base = lay(&mut c, &state(s, 1.0, 1.0));
        let (r0, w0) = (c.frame().regions, icon_widths(&c, &base));
        let ops = lay(&mut c, &state(s, 1.0, 2.0));
        let (r, w) = (c.frame().regions, icon_widths(&c, &ops));
        for k in 0..3 {
            assert!(near(w[k], 2.0 * w0[k]), "area {k} at {s}: {w0:?} {w:?}");
        }
        for name in ["File", "End", "Layers", "Standard"] {
            assert_eq!(size_of(&ops, name), size_of(&base, name), "{name} at {s}");
        }
        let h = |q: Rect| q[3] - q[1];
        assert_eq!(h(r.menubar), h(r0.menubar));
        assert_eq!(h(r.status), h(r0.status));
        assert!((h(r.console) - h(r0.console)).abs() < 1e-9);

        // Each icon stays inside its own button, above the name drawn there.
        let named = texts(&ops);
        let categories: Vec<(String, Rect)> = c
            .toolbar_tabs()
            .iter()
            .filter_map(|(n, _)| {
                let b = c.frame().rect_of(&Target::Category(n.clone()))?;
                Some((n.clone(), b))
            })
            .collect();
        let tabs = DockTab::ALL.iter().filter_map(|t| {
            let b = c.frame().rect_of(&Target::DockTab(*t))?;
            Some((t.name().to_owned(), b))
        });
        let mut seen = 0;
        for (name, b) in categories.into_iter().chain(tabs) {
            // The last ones may run out of the window.
            if b[2] > W as f64 || b[1] < r.status[3] {
                continue;
            }
            let icons = images_in(&ops, b);
            assert_eq!(icons.len(), 1, "{name} at {s}");
            // The test's letters are wide: a long name may stick out at the sides.
            let label = named.iter().find(|t| {
                t.0 == name && (b[0] - 10.0..b[2]).contains(&t.1) && (b[1]..b[3]).contains(&t.2)
            });
            let label = label.unwrap_or_else(|| panic!("{name} has no name drawn"));
            assert!(
                icons[0][1] >= label.2 + 0.72 * label.3,
                "{name} at {s}: the icon {:?} covers its name {label:?}",
                icons[0]
            );
            seen += 1;
        }
        assert!(seen > 8, "{seen} buttons looked at");
        // A tool cut off at the grid's end is not looked at.
        let cell = metrics::TOOL_CELL * s * 2.0;
        let tools: Vec<Rect> = (0..9)
            .filter_map(|i| c.frame().rect_of(&Target::Tool(i)))
            .filter(|b| b[3] - b[1] > cell - 0.01)
            .collect();
        assert!(tools.len() >= 6, "{} tools at {s}", tools.len());
        for (i, b) in tools.iter().enumerate() {
            assert_eq!(images_in(&ops, *b).len(), 1, "tool {i} at {s}");
            assert!(b[2] <= r.left[2] + 1e-9, "tool {i} is inside the panel");
        }
    }
}

#[test]
fn larger_text_leaves_the_icons_and_gets_room() {
    for s in [0.65, 1.0, 1.3] {
        let mut c = chrome();
        let base = lay(&mut c, &state(s, 1.0, 1.0));
        let (r0, w0) = (c.frame().regions, icon_widths(&c, &base));
        let ops = lay(&mut c, &state(s, 2.0, 1.0));
        let (r, w) = (c.frame().regions, icon_widths(&c, &ops));
        for k in 0..3 {
            assert!(near(w[k], w0[k]), "area {k} at {s}: {w0:?} {w:?}");
        }
        for name in ["File", "End", "Layers", "Standard"] {
            let (a, b) = (size_of(&base, name), size_of(&ops, name));
            assert!((b - 2.0 * a).abs() < 1e-4, "{name} at {s}: {a} {b}");
        }
        let h = |q: Rect| q[3] - q[1];
        assert!((h(r.menubar) - 2.0 * h(r0.menubar)).abs() < 1e-9);
        assert!((h(r.console) - 2.0 * h(r0.console)).abs() < 1e-9);
        // Names fit their buttons.
        for t in DockTab::ALL {
            let Some(b) = c.frame().rect_of(&Target::DockTab(t)) else {
                continue;
            };
            let w = measure(t.name(), size_of(&ops, t.name()));
            assert!(w <= b[2] - b[0], "{} is {w} wide in {b:?}", t.name());
        }
        // The wider panel holds more than three small tools in a row.
        let top = c.frame().rect_of(&Target::Tool(0)).unwrap();
        let row = (0..12)
            .filter_map(|i| c.frame().rect_of(&Target::Tool(i)))
            .filter(|b| (b[3] - top[3]).abs() < 1e-9)
            .collect::<Vec<_>>();
        assert!(row.len() > 3, "{} tools in the first row", row.len());
        assert!(row.iter().all(|b| b[2] <= r.left[2] + 1e-9));
    }
}

/// The bars do not shrink below scale 1, so in a small window the text size must still
/// show there, and not only once it has made up for the small scale.
#[test]
fn the_menu_bar_follows_the_text_size_in_a_small_window() {
    let mut c = chrome();
    let a = size_of(&lay(&mut c, &state(0.65, 1.0, 1.0)), "File");
    let b = size_of(&lay(&mut c, &state(0.65, 1.25, 1.0)), "File");
    assert!((b - 1.25 * a).abs() < 1e-4, "{a} {b}");
}

/// The compact strip has no names: only the icon size changes it.
#[test]
fn the_compact_strip_follows_the_icon_size_only() {
    let compact = |text, icons| ChromeState {
        compact: true,
        ..state(1.0, text, icons)
    };
    let h = |s: &ChromeState| {
        let r = Chrome::regions_state(W, H, s).category;
        r[3] - r[1]
    };
    let base = h(&compact(1.0, 1.0));
    assert!((h(&compact(2.0, 1.0)) - base).abs() < 1e-9);
    assert!((h(&compact(1.0, 2.0)) - base - metrics::CATEGORY_ICON).abs() < 1e-9);
}

#[test]
fn flyout_icons_follow_the_icon_size() {
    let widths = [1.0, 2.0].map(|icons| {
        let mut c = chrome();
        let st = state(1.0, 1.0, icons);
        lay(&mut c, &st);
        let b = c.frame().rect_of(&Target::ToolFlyout(1)).unwrap();
        c.event(Input::PointerDown {
            x: (b[0] + b[2]) / 2.0,
            y: H as f64 - (b[1] + b[3]) / 2.0,
            button: PointerButton::Left,
        });
        let ops = lay(&mut c, &st);
        let cell = c.frame().rect_of(&Target::FlyoutItem(0)).unwrap();
        let q = images_in(&ops, cell);
        assert_eq!(q.len(), 1, "one icon in {cell:?}");
        q[0][2] - q[0][0]
    });
    assert_eq!(widths, [metrics::FLYOUT_ICON, 2.0 * metrics::FLYOUT_ICON]);
}
