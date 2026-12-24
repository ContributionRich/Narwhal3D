//! Modal dialogs: the question answers by click, Enter, Esc and Y/N; the Units dialog
//! returns the chosen unit system and a validated tolerance.

use narwhal_host_chrome::panels::dialog::{unit_name, UNITS};
use narwhal_host_chrome::*;
use narwhal_ui_core::draw_list::DrawList;
use narwhal_ui_core::theme::ThemeId;
use narwhal_ui_paint_wgpu::{decode_v4, PaintOp};

const W: u32 = 1200;
const H: u32 = 800;

fn measure(text: &str, px: f64) -> f64 {
    text.chars().count() as f64 * px * 0.5
}

fn paint(d: &mut Dialog) -> Vec<PaintOp> {
    let mut l = DrawList::new(W, H, 1).unwrap();
    d.paint(&mut l, W, H, ThemeId::Light, 1.0, &mut measure)
        .unwrap();
    decode_v4(&l.finish().unwrap()).unwrap().ops
}

fn texts(ops: &[PaintOp]) -> Vec<String> {
    ops.iter()
        .filter_map(|o| match o {
            PaintOp::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Window point (y down) at the centre of the text's drawn position.
fn at_text(ops: &[PaintOp], want: &str) -> (f64, f64) {
    ops.iter()
        .find_map(|o| match o {
            PaintOp::Text { text, x, y, .. } if text == want => {
                Some((*x as f64 + 3.0, *y as f64 + 3.0))
            }
            _ => None,
        })
        .map(|(x, y)| (x, H as f64 - y))
        .unwrap_or_else(|| panic!("{want} drawn"))
}

fn press(d: &mut Dialog, (x, y): (f64, f64)) -> Outcome {
    assert_eq!(
        d.event(&DialogInput::Down { x, y }, H as f64),
        Outcome::Pending
    );
    d.event(&DialogInput::Up { x, y }, H as f64)
}

fn key(d: &mut Dialog, k: DialogKey) -> Outcome {
    d.event(&DialogInput::Key(k), H as f64)
}

#[test]
fn the_question_answers() {
    let mut d = Dialog::question(
        "Save changes to a.3dm?",
        "Your changes are lost if you don't save them.",
    );
    let ops = paint(&mut d);
    let t = texts(&ops);
    for want in ["Save changes to a.3dm?", "Cancel", "No", "Yes"] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    assert_eq!(
        press(&mut d, at_text(&ops, "No")),
        Outcome::Answer(Answer::No)
    );
    assert_eq!(
        press(&mut d, at_text(&ops, "Yes")),
        Outcome::Answer(Answer::Yes)
    );
    assert_eq!(
        press(&mut d, at_text(&ops, "Cancel")),
        Outcome::Answer(Answer::Cancel)
    );
    // A press outside every button answers nothing (the dialog is modal).
    assert_eq!(press(&mut d, (3.0, 3.0)), Outcome::Pending);
    // Keys on a fresh dialog: the focus starts on Yes.
    let mut d = Dialog::question("Save changes to a.3dm?", "");
    paint(&mut d);
    assert_eq!(
        key(&mut d, DialogKey::Enter),
        Outcome::Answer(Answer::Yes),
        "Yes is primary"
    );
    assert_eq!(
        key(&mut d, DialogKey::Escape),
        Outcome::Answer(Answer::Cancel)
    );
    assert_eq!(
        key(&mut d, DialogKey::Char('n')),
        Outcome::Answer(Answer::No)
    );
    assert_eq!(
        key(&mut d, DialogKey::Tab { shift: false }),
        Outcome::Pending
    );
    assert_eq!(
        key(&mut d, DialogKey::Enter),
        Outcome::Answer(Answer::Cancel),
        "focus moved on"
    );
}

#[test]
fn the_units_dialog_returns_units_and_tolerance() {
    assert_eq!(unit_name(2), Some("Millimeters"));
    assert_eq!(unit_name(8), Some("Inches"));
    let mut d = Dialog::units(2, 0.01);
    let ops = paint(&mut d);
    let t = texts(&ops);
    for want in [
        "Units and tolerances",
        "Model units",
        "Absolute tolerance",
        "0.01|",
        "OK",
        "Cancel",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    assert_eq!(UNITS.len(), 10);
    // Enter keeps what is shown.
    assert_eq!(
        key(&mut d, DialogKey::Enter),
        Outcome::Units {
            units: 2,
            tolerance: 0.01
        }
    );
    // Pick Inches, retype the tolerance, OK.
    assert_eq!(press(&mut d, at_text(&ops, "Inches")), Outcome::Pending);
    for _ in 0..4 {
        key(&mut d, DialogKey::Backspace);
    }
    for c in "0.001".chars() {
        key(&mut d, DialogKey::Char(c));
    }
    key(&mut d, DialogKey::Char('x'));
    assert!(
        texts(&paint(&mut d)).contains(&"0.001|".to_string()),
        "letters are not typed"
    );
    assert_eq!(
        press(&mut d, at_text(&ops, "OK")),
        Outcome::Units {
            units: 8,
            tolerance: 0.001
        }
    );
    // A tolerance that is not a positive number is refused, and said.
    for _ in 0..5 {
        key(&mut d, DialogKey::Backspace);
    }
    key(&mut d, DialogKey::Char('0'));
    assert_eq!(key(&mut d, DialogKey::Enter), Outcome::Pending);
    assert!(texts(&paint(&mut d)).contains(&"The tolerance must be a positive number".to_string()));
    assert_eq!(press(&mut d, at_text(&ops, "Cancel")), Outcome::Cancelled);
    assert_eq!(key(&mut d, DialogKey::Escape), Outcome::Cancelled);
}

/// MEASURED today's modal scrim (rebuild_popup.py `_palette`; a Save-changes pair took
/// a viewport pixel 240 -> 171): rgb(18, 27, 41) at 31 % in Light, a darkening, never
/// the lightening APP_BG wash.
#[test]
fn the_modal_scrim_darkens_like_today() {
    let mut d = Dialog::question("Save changes to Untitled?", "");
    let ops = paint(&mut d);
    let scrim = ops
        .iter()
        .find_map(|o| match o {
            PaintOp::Rect { color, .. } => Some(*color),
            _ => None,
        })
        .expect("a scrim");
    let want = [18.0 / 255.0, 27.0 / 255.0, 41.0 / 255.0, 0.31];
    for k in 0..4 {
        assert!((scrim[k] as f64 - want[k]).abs() < 0.01, "{scrim:?}");
    }
}
