//! The in-app question dialog ("Save changes to …?"): layout, input and draw list.
//!
//! Stateless: the host passes the interaction state and (optionally) one event, and gets
//! back the next state, the answer if the event gave one, and everything to paint.
//! Coordinates are window pixels with y up, as in the Rebuild popup whose look it shares.

use crate::rebuild_popup::{fit_text, wrap_words, RebuildPopupError, Rect};
use serde_json::{json, Map, Value};

/// Visual order, left to right. The affirmative answer is the rightmost, primary button.
const ANSWERS: [&str; 3] = ["cancel", "no", "yes"];
const PRIMARY: usize = 2;

const WIDTH: f64 = 420.0;
const MARGIN: f64 = 16.0;
const PAD: f64 = 22.0;
const RADIUS: f64 = 10.0;
const HEADING: f64 = 16.0;
const BODY: f64 = 13.0;
const BUTTON_TEXT: f64 = 13.0;
const LINE: f64 = 1.4;
const BODY_GAP: f64 = 8.0;
const BUTTON_TOP: f64 = 22.0;
const BUTTON_H: f64 = 32.0;
const BUTTON_PAD: f64 = 16.0;
const BUTTON_MIN_W: f64 = 84.0;
const BUTTON_GAP: f64 = 8.0;
/// Baseline offset below a line's centre, as a share of the font size.
const TEXT_BASE: f64 = 0.36;
const MAX_LINES: usize = 12;

type Measured<T> = Result<T, RebuildPopupError>;

#[derive(Debug)]
pub struct Spec {
    pub w: f64,
    pub h: f64,
    pub scale: f64,
    pub heading: String,
    pub body: String,
    /// Labels in `ANSWERS` order.
    pub labels: [String; 3],
}

/// Interaction state, owned by the host between calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub focus: usize,
    pub hover: Option<usize>,
    pub pressed: Option<usize>,
    /// The focus ring appears once the keyboard has moved the focus.
    pub ring: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            focus: PRIMARY,
            hover: None,
            pressed: None,
            ring: false,
        }
    }
}

pub struct Event<'a> {
    pub kind: &'a str,
    pub value: &'a str,
    pub text: &'a str,
    pub x: f64,
    pub y: f64,
    pub shift: bool,
    pub modifier: bool,
    pub repeat: bool,
}

#[derive(Debug)]
pub struct Layout {
    pub card: Rect,
    pub buttons: [Rect; 3],
    heading: Vec<(f64, String)>,
    body: Vec<(f64, String)>,
    labels: [(f64, String); 3],
    text_x: f64,
}

fn lines<F>(text: &str, width: f64, size: f64, measure: &mut F) -> Measured<Vec<String>>
where
    F: FnMut(&str, f64) -> Measured<f64>,
{
    let mut wrapped = wrap_words(text, width, &mut |t: &str| measure(t, size))?;
    if wrapped.len() > MAX_LINES {
        let rest = wrapped.split_off(MAX_LINES - 1).join(" ");
        wrapped.push(rest);
    }
    // A single word (a long file name) can still be wider than the card.
    wrapped
        .iter()
        .map(|line| fit_text(line, width, size, measure))
        .collect()
}

pub fn layout<F>(spec: &Spec, measure: &mut F) -> Measured<Layout>
where
    F: FnMut(&str, f64) -> Measured<f64>,
{
    let s = spec.scale;
    if !(s.is_finite() && s > 0.0) {
        return Err(RebuildPopupError::InvalidScale);
    }
    if !(spec.w.is_finite() && spec.h.is_finite() && spec.w > 0.0 && spec.h > 0.0) {
        return Err(RebuildPopupError::InvalidCoordinate);
    }
    let w = (WIDTH * s).min(spec.w - 2.0 * MARGIN * s).max(1.0);
    let inner = (w - 2.0 * PAD * s).max(1.0);
    let heading = lines(&spec.heading, inner, HEADING * s, measure)?;
    let body = lines(&spec.body, inner, BODY * s, measure)?;
    let (head_h, body_h) = (HEADING * LINE * s, BODY * LINE * s);
    let gap = if body.is_empty() { 0.0 } else { BODY_GAP * s };
    let h = 2.0 * PAD * s
        + head_h * heading.len() as f64
        + gap
        + body_h * body.len() as f64
        + (BUTTON_TOP + BUTTON_H) * s;
    let card = Rect {
        x: ((spec.w - w) / 2.0).round(),
        y: ((spec.h - h) / 2.0).round(),
        w,
        h,
    };

    let mut widths = [0.0; 3];
    for (width, label) in widths.iter_mut().zip(&spec.labels) {
        *width = (measure(label, BUTTON_TEXT * s)? + 2.0 * BUTTON_PAD * s).max(BUTTON_MIN_W * s);
    }
    let room = inner - 2.0 * BUTTON_GAP * s;
    let total: f64 = widths.iter().sum();
    if total > room {
        widths.iter_mut().for_each(|v| *v *= room / total);
    }
    let mut right = card.right() - PAD * s;
    let mut buttons = [card; 3];
    for i in (0..3).rev() {
        buttons[i] = Rect {
            x: right - widths[i],
            y: card.y + PAD * s,
            w: widths[i],
            h: BUTTON_H * s,
        };
        right -= widths[i] + BUTTON_GAP * s;
    }
    let mut labels: [(f64, String); 3] = Default::default();
    for (i, slot) in labels.iter_mut().enumerate() {
        let size = BUTTON_TEXT * s;
        let shown = fit_text(&spec.labels[i], buttons[i].w - 8.0 * s, size, measure)?;
        *slot = (
            buttons[i].x + (buttons[i].w - measure(&shown, size)?) / 2.0,
            shown,
        );
    }

    let mut top = card.top() - PAD * s;
    let mut place = |text: Vec<String>, line_h: f64, size: f64| {
        text.into_iter()
            .map(|t| {
                top -= line_h;
                (top + line_h / 2.0 - TEXT_BASE * size, t)
            })
            .collect::<Vec<_>>()
    };
    let heading = place(heading, head_h, HEADING * s);
    let mut body = place(body, body_h, BODY * s);
    body.iter_mut().for_each(|(y, _)| *y -= gap);
    Ok(Layout {
        card,
        buttons,
        heading,
        body,
        labels,
        text_x: card.x + PAD * s,
    })
}

/// What one event does: the next state, the answer it gave, and whether the dialog
/// keeps the event. Everything but timers and window notices is kept: the dialog is modal.
pub fn handle(
    state: State,
    event: &Event,
    buttons: &[Rect; 3],
    labels: &[String; 3],
) -> (State, Option<&'static str>, bool) {
    let mut next = state;
    let under = buttons.iter().position(|r| r.contains(event.x, event.y));
    match event.kind {
        "NONE" | "WINDOW_DEACTIVATE" => return (next, None, false),
        k if k.starts_with("TIMER") => return (next, None, false),
        "MOUSEMOVE" | "INBETWEEN_MOUSEMOVE" => {
            next.hover = under;
            return (next, None, true);
        }
        "LEFTMOUSE" => {
            next.hover = under;
            if event.value == "RELEASE" {
                let hit = state.pressed.filter(|p| under == Some(*p));
                next.pressed = None;
                return (next, hit.map(|i| ANSWERS[i]), true);
            }
            next.pressed = under;
            if let Some(i) = under {
                next.focus = i;
                next.ring = false;
            }
            return (next, None, true);
        }
        _ => {}
    }
    // A key still held from before the dialog opened (Enter after typing Exit) only
    // repeats; it must never answer.
    if event.value != "PRESS" || event.repeat {
        return (next, None, true);
    }
    let mut step = |by: usize| {
        next.focus = (next.focus + by) % ANSWERS.len();
        next.ring = true;
    };
    match event.kind {
        "ESC" => return (next, Some("cancel"), true),
        "RET" | "NUMPAD_ENTER" | "SPACE" => return (next, Some(ANSWERS[next.focus]), true),
        "TAB" => step(if event.shift { 2 } else { 1 }),
        "RIGHT_ARROW" => step(1),
        "LEFT_ARROW" => step(2),
        _ if !event.modifier => {
            if let Some(c) = event
                .text
                .chars()
                .next()
                .and_then(|c| c.to_lowercase().next())
            {
                let by_label = || {
                    let first = |l: &String| l.chars().next().and_then(|f| f.to_lowercase().next());
                    labels.iter().position(|l| first(l) == Some(c))
                };
                let hit = match c {
                    'y' => Some(2),
                    'n' => Some(1),
                    _ => by_label(),
                };
                return (next, hit.map(|i| ANSWERS[i]), true);
            }
        }
        _ => {}
    }
    (next, None, true)
}

/// Paint commands; colours are names from the host's theme palette.
pub fn draw_list(spec: &Spec, lay: &Layout, state: State, dark: bool) -> Vec<Value> {
    let s = spec.scale;
    let round = |r: &Rect, grow: f64, radius: f64, fill: Value, border: Value| {
        json!([
            "round",
            r.x - grow,
            r.y - grow,
            r.right() + grow,
            r.top() + grow,
            radius,
            fill,
            border,
            s
        ])
    };
    let mut out = vec![json!(["rect", 0.0, 0.0, spec.w, spec.h, "scrim"])];
    let strength = if dark { 2.0 } else { 1.0 };
    for (grow, alpha) in [(20.0, 0.035), (12.0, 0.05), (5.0, 0.07)] {
        let shadow = Rect {
            y: lay.card.y - 8.0 * s,
            ..lay.card
        };
        out.push(round(
            &shadow,
            grow * s,
            (RADIUS + grow) * s,
            json!(["shadow", alpha * strength]),
            Value::Null,
        ));
    }
    out.push(round(
        &lay.card,
        0.0,
        RADIUS * s,
        json!("panel"),
        json!("border_strong"),
    ));
    for (rows, size, ink) in [
        (&lay.heading, HEADING, "text_strong"),
        (&lay.body, BODY, "text_muted"),
    ] {
        for (y, text) in rows {
            out.push(json!(["text", lay.text_x, y, text, size * s, ink]));
        }
    }
    for (i, r) in lay.buttons.iter().enumerate() {
        if state.ring && state.focus == i {
            out.push(round(r, 4.0 * s, 10.0 * s, json!("accent"), Value::Null));
            out.push(round(r, 2.0 * s, 8.0 * s, json!("panel"), Value::Null));
        }
        let primary = i == PRIMARY;
        let (fill, border, ink) = if primary {
            ("accent", "accent", "on_accent")
        } else {
            ("chip", "border_strong", "text_strong")
        };
        out.push(round(r, 0.0, 6.0 * s, json!(fill), json!(border)));
        let held = state.pressed == Some(i) && state.hover == Some(i);
        if held || (state.pressed.is_none() && state.hover == Some(i)) {
            let shade = if held { 0.18 } else { 0.10 };
            let ink = if dark && !held { "white" } else { "shadow" };
            out.push(round(r, 0.0, 6.0 * s, json!([ink, shade]), Value::Null));
        }
        let (x, text) = &lay.labels[i];
        let size = BUTTON_TEXT * s;
        out.push(json!([
            "text",
            x,
            r.y + r.h / 2.0 - TEXT_BASE * size,
            text,
            size,
            ink
        ]));
    }
    out
}

fn index(v: Option<&Value>) -> Result<Option<usize>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64() {
            Some(i) if (i as usize) < ANSWERS.len() => Ok(Some(i as usize)),
            _ => Err(()),
        },
    }
}

/// One JSON call: `Err(())` is a malformed request.
pub(crate) fn call<F>(obj: &Map<String, Value>, measure: &mut F) -> Result<Value, ()>
where
    F: FnMut(&str, f64) -> Measured<f64>,
{
    let number = |o: &Map<String, Value>, k: &str| o.get(k).and_then(Value::as_f64).ok_or(());
    let string = |o: &Map<String, Value>, k: &str| {
        o.get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(())
    };
    let flag = |o: &Map<String, Value>, k: &str| o.get(k).and_then(Value::as_bool).ok_or(());
    let spec = Spec {
        w: number(obj, "w")?,
        h: number(obj, "h")?,
        scale: number(obj, "scale")?,
        heading: string(obj, "heading")?,
        body: string(obj, "body")?,
        labels: ["Cancel".to_owned(), string(obj, "no")?, string(obj, "yes")?],
    };
    let state = match obj.get("state") {
        None | Some(Value::Null) => State::default(),
        Some(Value::Object(o)) => State {
            focus: index(o.get("focus"))?.ok_or(())?,
            hover: index(o.get("hover"))?,
            pressed: index(o.get("pressed"))?,
            ring: flag(o, "ring")?,
        },
        Some(_) => return Err(()),
    };
    let lay = layout(&spec, measure).map_err(|_| ())?;
    let (next, answer, consumed) = match obj.get("event") {
        None | Some(Value::Null) => (state, None, false),
        Some(Value::Object(e)) => {
            let (kind, value, text) = (string(e, "type")?, string(e, "value")?, string(e, "text")?);
            let event = Event {
                kind: &kind,
                value: &value,
                text: &text,
                x: number(e, "x")?,
                y: number(e, "y")?,
                shift: flag(e, "shift")?,
                modifier: flag(e, "modifier")?,
                repeat: flag(e, "repeat")?,
            };
            handle(state, &event, &lay.buttons, &spec.labels)
        }
        Some(_) => return Err(()),
    };
    let rect = |r: &Rect| json!([r.x, r.y, r.right(), r.top()]);
    Ok(json!({
        "state": {"focus": next.focus, "hover": next.hover, "pressed": next.pressed,
                  "ring": next.ring},
        "changed": next != state,
        "answer": answer,
        "consumed": consumed,
        "card": rect(&lay.card),
        "buttons": {"cancel": rect(&lay.buttons[0]), "no": rect(&lay.buttons[1]),
                    "yes": rect(&lay.buttons[2])},
        "draw": draw_list(&spec, &lay, next, flag(obj, "dark")?),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(text: &str, size: f64) -> Measured<f64> {
        Ok(text.chars().count() as f64 * size * 0.5)
    }

    fn spec(heading: &str) -> Spec {
        Spec {
            w: 1600.0,
            h: 900.0,
            scale: 2.0,
            heading: heading.into(),
            body: "Your changes will be lost if you don't save them.".into(),
            labels: ["Cancel".into(), "Don't Save".into(), "Save".into()],
        }
    }

    fn event<'a>(kind: &'a str, value: &'a str, at: (f64, f64)) -> Event<'a> {
        Event {
            kind,
            value,
            text: "",
            x: at.0,
            y: at.1,
            shift: false,
            modifier: false,
            repeat: false,
        }
    }

    fn run(state: State, e: &Event) -> (State, Option<&'static str>, bool) {
        let sp = spec("Save changes to clock?");
        let lay = layout(&sp, &mut measure).unwrap();
        handle(state, e, &lay.buttons, &sp.labels)
    }

    #[test]
    fn card_is_centred_and_everything_stays_inside_it() {
        let long = "Save changes to ".to_owned() + &"very_long_file_name".repeat(12) + "?";
        for (w, h, scale) in [
            (1600.0, 900.0, 2.0),
            (300.0, 400.0, 1.0),
            (3840.0, 2160.0, 3.0),
        ] {
            for heading in ["Save changes to clock?", long.as_str()] {
                let mut sp = spec(heading);
                (sp.w, sp.h, sp.scale) = (w, h, scale);
                let lay = layout(&sp, &mut measure).unwrap();
                let card = lay.card;
                assert!((card.x + card.w / 2.0 - w / 2.0).abs() <= 1.0);
                assert!((card.y + card.h / 2.0 - h / 2.0).abs() <= 1.0);
                assert!(card.x >= 0.0 && card.right() <= w);
                for pair in lay.buttons.windows(2) {
                    assert!(pair[0].right() < pair[1].x, "buttons never overlap");
                }
                assert!(lay.buttons[0].x >= card.x && lay.buttons[2].right() <= card.right());
                let button_top = lay.buttons[0].top();
                for (rows, size) in [(&lay.heading, HEADING), (&lay.body, BODY)] {
                    assert!(!rows.is_empty());
                    for (y, text) in rows {
                        assert!(*y > button_top && y + size * scale < card.top());
                        let end = lay.text_x + measure(text, size * scale).unwrap();
                        assert!(end <= card.right(), "{text}");
                    }
                }
                let lowest_heading = lay.heading.last().unwrap().0;
                assert!(
                    lay.body[0].0 < lowest_heading,
                    "body sits below the heading"
                );
            }
        }
    }

    #[test]
    fn a_click_answers_only_when_released_on_the_same_button() {
        let sp = spec("Save changes to clock?");
        let lay = layout(&sp, &mut measure).unwrap();
        let mid = |i: usize| {
            let r = lay.buttons[i];
            (r.x + r.w / 2.0, r.y + r.h / 2.0)
        };
        for (i, want) in ANSWERS.iter().enumerate() {
            let (held, none, kept) = run(State::default(), &event("LEFTMOUSE", "PRESS", mid(i)));
            assert_eq!((none, kept, held.pressed), (None, true, Some(i)));
            let (_, answer, _) = run(held, &event("LEFTMOUSE", "RELEASE", mid(i)));
            assert_eq!(answer, Some(*want));
            let (after, answer, _) = run(held, &event("LEFTMOUSE", "RELEASE", mid((i + 1) % 3)));
            assert_eq!((answer, after.pressed), (None, None));
        }
        // Clicking beside the card, or releasing a press made before it opened: nothing.
        assert_eq!(
            run(State::default(), &event("LEFTMOUSE", "PRESS", (2.0, 2.0))).1,
            None
        );
        assert_eq!(
            run(State::default(), &event("LEFTMOUSE", "RELEASE", mid(2))).1,
            None
        );
    }

    #[test]
    fn keys_answer_and_move_the_focus() {
        let at = (0.0, 0.0);
        let key = |k| event(k, "PRESS", at);
        assert_eq!(run(State::default(), &key("RET")).1, Some("yes"));
        assert_eq!(run(State::default(), &key("ESC")).1, Some("cancel"));
        let (left, none, _) = run(State::default(), &key("LEFT_ARROW"));
        assert_eq!((none, left.focus, left.ring), (None, 1, true));
        assert_eq!(run(left, &key("RET")).1, Some("no"));
        let (wrapped, _, _) = run(State::default(), &key("TAB"));
        assert_eq!(run(wrapped, &key("NUMPAD_ENTER")).1, Some("cancel"));
        let mut back = key("TAB");
        back.shift = true;
        assert_eq!(run(State::default(), &back).0.focus, 1);
        for (text, want) in [
            ("y", "yes"),
            ("S", "yes"),
            ("n", "no"),
            ("d", "no"),
            ("c", "cancel"),
        ] {
            let mut typed = key("A");
            typed.text = text;
            assert_eq!(run(State::default(), &typed).1, Some(want), "{text}");
            typed.modifier = true;
            assert_eq!(run(State::default(), &typed).1, None, "Ctrl+{text}");
        }
    }

    #[test]
    fn a_held_key_never_answers_and_timers_pass() {
        let mut held = event("RET", "PRESS", (0.0, 0.0));
        held.repeat = true;
        assert_eq!(run(State::default(), &held), (State::default(), None, true));
        let released = event("RET", "RELEASE", (0.0, 0.0));
        assert_eq!(run(State::default(), &released).1, None);
        for kind in ["TIMER", "TIMER1", "WINDOW_DEACTIVATE"] {
            assert!(!run(State::default(), &event(kind, "NOTHING", (0.0, 0.0))).2);
        }
        assert!(
            run(
                State::default(),
                &event("WHEELUPMOUSE", "PRESS", (0.0, 0.0))
            )
            .2
        );
    }

    #[test]
    fn call_refuses_malformed_requests() {
        let good = json!({"w": 1600, "h": 900, "scale": 2, "heading": "H", "body": "", "no": "No",
            "yes": "Yes", "dark": true, "state": null, "event": null});
        let ask = |v: &Value| call(v.as_object().unwrap(), &mut measure);
        let out = ask(&good).unwrap();
        assert_eq!(out["state"]["focus"], 2);
        assert!(out["draw"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d[3] == "Yes"));
        for (key, bad) in [
            ("scale", json!(0)),
            ("w", json!("wide")),
            ("yes", Value::Null),
            ("state", json!({"focus": 3, "ring": false})),
            ("event", json!({"type": "RET"})),
        ] {
            let mut v = good.clone();
            v[key] = bad;
            assert!(ask(&v).is_err(), "{key}");
        }
    }
}
