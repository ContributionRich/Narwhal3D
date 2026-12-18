//! Command-bar painter (R4): publication, painted sequence and hit tests.
use crate::cmdbar_paint::*;
use crate::draw_list::{validate, OP_BLEND, OP_IMAGE, OP_RECT, OP_TEXT, OP_TRIS};
use crate::layout_algorithm::LayoutError;

/// 7 px per code point at size 13, proportional to the size.
struct Fake;
impl Measure for Fake {
    fn width(&mut self, _: u32, size: f64, text: &[u32]) -> Result<f64, LayoutError> {
        Ok(text.len() as f64 * 7.0 * size / 13.0)
    }
}

fn theme_json() -> String {
    let c = "[0.5,0.25,0.125,1.0]";
    let colours = [
        "bg",
        "box_bg",
        "box_border",
        "focus",
        "history",
        "text",
        "accent",
        "accent_soft",
        "input",
        "cursor",
        "tab_bg",
        "bar_border",
        "bar_border_soft",
        "tab_active_bg",
        "tab_hover_bg",
        "tab_text",
        "tab_active_text",
    ];
    let mut parts: Vec<String> = colours.iter().map(|k| format!("\"{k}\":{c}")).collect();
    for (k, v) in [
        ("scale", 1.0),
        ("font_size", 13.0),
        ("input_font", 14.0),
        ("margin", 5.0),
        ("radius", 6.0),
        ("option_band_h", 16.0),
        ("strip_h", 78.0),
        ("tab_pad", 5.0),
        ("button_w", 80.0),
        ("gap", 3.0),
        ("pad_x", 7.0),
        ("chip_radius", 4.0),
        ("icon_px", 26.0),
        ("label_size", 11.0),
        ("sep_x0", 0.5),
        ("sep_x1", 1.5),
        ("inset8", 8.0),
        ("icon_drop", 10.0),
    ] {
        parts.push(format!("\"{k}\":{v}"));
    }
    parts.push("\"font_id\":0".into());
    parts.push("\"icon_flags\":3".into());
    format!("{{{}}}", parts.join(","))
}

fn state(extra: &str) -> State {
    let json = format!("{{\"measure\":1,\"theme\":{}{extra}}}", theme_json());
    apply(&State::default(), json.as_bytes()).expect("publication")
}

fn ops(bytes: &[u8]) -> Vec<u32> {
    let n = validate(bytes).expect("valid list").records;
    (0..n)
        .map(|i| u32::from_le_bytes(bytes[32 + 48 * i..36 + 48 * i].try_into().unwrap()))
        .collect()
}

#[test]
fn publication_is_validated_before_anything_changes() {
    let s = state(",\"history\":[\"a\",\"b\"]");
    assert_eq!(s.history, ["a", "b"]);
    for bad in [
        "{\"history\":[1]}",
        "{\"unknown\":1}",
        "{\"history\":[\"x\"],\"theme\":{}}",
        "{\"tabs\":{\"names\":[\"A\"],\"icons\":[],\"active\":null}}",
        "{\"input\":{\"text\":\"x\",\"caret\":0,\"selection\":[1],\"active\":true}}",
        "[]",
    ] {
        assert_eq!(
            apply(&s, bad.as_bytes()),
            Err(PublishError::Malformed),
            "{bad}"
        );
    }
    let s2 = apply(&s, b"{\"hovered_option\":\"Mode\",\"tab_scroll\":12.5}").unwrap();
    assert_eq!(
        (s2.hovered_option.as_deref(), s2.tab_scroll, &s2.history),
        (Some("Mode"), 12.5, &s.history)
    );
}

#[test]
fn idle_bar_paints_background_box_prompt_and_caret() {
    let s = state(",\"input\":{\"text\":\"\",\"caret\":0,\"selection\":null,\"active\":true}");
    let (bytes, painted) = paint(&s, 800, 92, &mut Fake, &Painted::default()).unwrap();
    // blend, background, framed box (border + fill), "Command: ", caret, final blend.
    let o = ops(&bytes);
    assert_eq!(o.first(), Some(&OP_BLEND));
    assert_eq!(o[1], OP_RECT);
    assert_eq!(o.iter().filter(|&&k| k == OP_TRIS).count(), 2);
    assert_eq!(o.iter().filter(|&&k| k == OP_TEXT).count(), 1, "{o:?}");
    assert_eq!(o.last(), Some(&OP_BLEND));
    assert!(painted.cmdbar.0 != 0 && painted.option_boxes.is_empty());
    // No tab row: a short region (78 + 20 > 92).
    assert_eq!(painted.toolbar, (0, 0));
}

#[test]
fn tab_row_options_selection_and_hits() {
    let s = state(concat!(
        ",\"tabs\":{\"names\":[\"Standard\",\"Curve\",\"Solid\"],\"icons\":[3,0,4],\"active\":\"Curve\"}",
        ",\"hovered_tab\":\"Solid\"",
        ",\"prompt\":[[\"Start point \",null],[\"(\",null],[\"Mode\",\"Mode\"],[\")\",null]]",
        ",\"active_modes\":[\"Mode\"],\"hovered_option\":null",
        ",\"history\":[\"one\",\"two\"]",
        ",\"input\":{\"text\":\"abcdef\",\"caret\":4,\"selection\":[4,1],\"active\":true}"
    ));
    let (bytes, painted) = paint(&s, 1200, 190, &mut Fake, &Painted::default()).unwrap();
    let o = ops(&bytes);
    assert_eq!(
        o.iter().filter(|&&k| k == OP_IMAGE).count(),
        2,
        "two tabs have icons"
    );
    // Icons carry the theme's IMAGE flags (the record's second word).
    let flags: Vec<u32> = (0..o.len())
        .filter(|i| o[*i] == OP_IMAGE)
        .map(|i| u32::from_le_bytes(bytes[36 + 48 * i..40 + 48 * i].try_into().unwrap()))
        .collect();
    assert_eq!(flags, [3, 3]);
    // active chip + hovered chip + console border + console fill
    assert_eq!(o.iter().filter(|&&k| k == OP_TRIS).count(), 4);
    assert_eq!(painted.tab_boxes.len(), 3);
    assert_eq!(painted.option_boxes.len(), 1);
    assert_eq!(painted.option_names, ["Mode"]);
    let prompt: String = painted.prompt.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(prompt, "Start point (Mode)");
    assert!(painted.prompt.iter().all(|p| p.3 > p.1));
    // A selection is a blend followed by its rect.
    assert!(o.windows(2).filter(|w| w == &[OP_BLEND, OP_RECT]).count() >= 1);

    let (name, x0, x1) = painted.option_boxes[0].clone();
    assert_eq!(name, "Mode");
    let y = painted.prompt_y + 4.0;
    assert_eq!(hit(&painted, (x0 + x1) / 2.0, y), (PAINT_HIT_OPTION, 0));
    let (tab, t0, t1) = painted.tab_boxes[2].clone();
    assert_eq!(tab, "Solid");
    assert_eq!(
        hit(&painted, (t0 + t1) / 2.0, 190.0 - 39.0),
        (PAINT_HIT_TAB, 2)
    );
    assert_eq!(hit(&painted, 1199.0, 1.0).0, PAINT_HIT_NONE);

    // Repaint reuses the same layout handles with a new revision.
    let (_, again) = paint(&s, 1200, 190, &mut Fake, &painted).unwrap();
    assert_eq!(again.cmdbar.0, painted.cmdbar.0);
    assert_eq!(again.cmdbar.1, painted.cmdbar.1 + 1);
    assert_eq!(again.serial, painted.serial + 1);
}

#[test]
fn band_regions_and_unready_state_paint_nothing() {
    let req = crate::host_hooks::RegionPaintRequest {
        width: 114,
        height: 862,
        ..Default::default()
    };
    assert!(region_painter(&req).is_none());
    assert!(paint(&State::default(), 800, 92, &mut Fake, &Painted::default()).is_err());
}

#[test]
fn rounded_rect_matches_the_fan_shape() {
    let tris = round_rect_tris(0.0, 0.0, 40.0, 20.0, 6.0);
    assert_eq!(tris.len(), 28 * 3 * 2);
    assert_eq!(&tris[..2], &[20.0, 10.0]);
    assert_eq!(&tris[2..4], &[40.0, 14.0]);
    assert_eq!(round_rect_tris(0.0, 0.0, 4.0, 4.0, 0.0).len(), 12);
}
