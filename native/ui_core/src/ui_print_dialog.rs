//! Print dialog layout, dropdown placement, hit test and preview geometry (OURS ABI 1, A4 #3).
//!
//! GPL-3.0-or-later.
//!
//! Owns what used to be `narwhal3d/printdialog.py` `text_width`, `_column_needs`,
//! `layout`, `dropdown_items`, `notes_rect`, `hit`, `page_rect` and `preview_lines`.
//! The dialog STATE (settings, labels, choices, fields) stays with the host; it sends
//! the texts the columns must fit and receives rectangles. Region coordinates: origin
//! bottom-left, y up. A rectangle is `[x, y, w, h]`. Arithmetic follows the retired
//! Python operation for operation, so results are bit-identical. Error policy is OURS:
//! invalid UTF-8/JSON, a missing field or a non-finite number fails closed with
//! `STATUS_ERR_ARG` and no output.

use serde_json::{json, Value};

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_SHORT: u32 = 3;

pub const OP_TEXT_WIDTH: u32 = 0;
pub const OP_LAYOUT: u32 = 1;
pub const OP_DROPDOWN: u32 = 2;
pub const OP_HIT: u32 = 3;
pub const OP_NOTES: u32 = 4;
pub const OP_PAGE_RECT: u32 = 5;
pub const OP_PREVIEW_LINES: u32 = 6;

const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// `[x, y, w, h]`.
pub type Rect = [f64; 4];

/// Advance widths in em of Blender's bundled UI font (blf font 0), MEASURED on Blender
/// 5.2.2 as blf.dimensions at size 1000 / 1000 for U+0020..U+007E.
const EM_ASCII: [f64; 95] = [
    0.269, 0.220, 0.403, 0.600, 0.614, 0.844, 0.609, 0.254, 0.391, 0.391, 0.645, 0.645, 0.269,
    0.645, 0.269, 0.325, 0.645, 0.645, 0.645, 0.645, 0.645, 0.645, 0.645, 0.645, 0.645, 0.645,
    0.269, 0.269, 0.645, 0.645, 0.645, 0.524, 0.974, 0.653, 0.638, 0.722, 0.689, 0.580, 0.554,
    0.730, 0.708, 0.339, 0.535, 0.634, 0.535, 0.857, 0.710, 0.749, 0.612, 0.749, 0.632, 0.614,
    0.610, 0.703, 0.653, 0.949, 0.646, 0.643, 0.613, 0.391, 0.325, 0.391, 0.438, 0.455, 0.241,
    0.518, 0.565, 0.523, 0.565, 0.536, 0.306, 0.565, 0.547, 0.206, 0.234, 0.510, 0.230, 0.839,
    0.547, 0.549, 0.565, 0.565, 0.322, 0.475, 0.311, 0.547, 0.512, 0.752, 0.507, 0.512, 0.479,
    0.391, 0.296, 0.391, 0.645,
];
/// Summed advances run up to 7 % under the drawn width (kerning) and blf rounds each
/// advance to whole pixels at small sizes; margin + half a pixel per glyph keep every
/// estimate wide (MEASURED to bound blf for every dialog string at scales 0.6 to 2.5).
const TEXT_MARGIN: f64 = 1.10;
const GLYPH_PX: f64 = 0.5;
/// Glyphs the dialog never draws are costed as wide.
const DEFAULT_EM: f64 = 0.70;

const LABEL_GAP: f64 = 12.0;
const ARROW_ZONE: f64 = 20.0;
const FIELD_TEXT_PAD: f64 = 6.0;
const ROW_H: f64 = 30.0;
const ROW_MIN_H: f64 = 24.0;
const ITEM_H: f64 = 24.0;
const LIST_MIN_W: f64 = 300.0;
const NOTES_RESERVE: f64 = 62.0;
/// Buttons along the bottom, left to right (the host names them).
const BUTTON_COUNT: usize = 2;

fn advance_em(c: char) -> f64 {
    match c {
        ' '..='~' => EM_ASCII[c as usize - 32],
        '\u{2713}' => 0.850,
        '\u{25be}' => 0.370,
        _ => DEFAULT_EM,
    }
}

/// Estimated drawn width in px of `text` at font `size` px (a conservative upper bound).
pub fn text_width(text: &str, size: f64) -> f64 {
    // Neumaier-compensated, exactly as CPython 3.12+ `sum()` of floats, which the
    // retired Python used; a plain running sum differs in the last bit.
    let (mut sum, mut comp) = (0.0f64, 0.0f64);
    let mut n = 0usize;
    for c in text.chars() {
        let x = advance_em(c);
        let t = sum + x;
        comp += if sum.abs() >= x.abs() {
            (sum - t) + x
        } else {
            (x - t) + sum
        };
        sum = t;
        n += 1;
    }
    if comp != 0.0 && comp.is_finite() {
        sum += comp;
    }
    sum * size * TEXT_MARGIN + GLYPH_PX * n as f64
}

fn contains(r: &Rect, px: f64, py: f64) -> bool {
    r[0] <= px && px < r[0] + r[2] && r[1] <= py && py < r[1] + r[3]
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub panel: Rect,
    pub title: Rect,
    /// `(label, value)` per visible row, top-down.
    pub rows: Vec<(Rect, Rect)>,
    pub preview: Rect,
    pub buttons: Vec<Rect>,
    pub dropdown: Vec<Rect>,
    pub scale: f64,
}

/// What the columns must fit: every row label, and per non-check row the texts its
/// value box may show (`None` for a check box).
pub struct ColumnTexts<'a> {
    pub labels: &'a [String],
    pub values: &'a [Option<Vec<String>>],
}

fn column_needs(texts: &ColumnTexts, s: f64) -> (f64, f64) {
    let fs = 13.0 * s;
    let label = texts
        .labels
        .iter()
        .map(|t| text_width(t, fs))
        .fold(f64::NEG_INFINITY, f64::max);
    let mut value = 16.0 * s;
    for row in texts.values.iter().flatten() {
        let widest = row
            .iter()
            .map(|t| text_width(t, fs))
            .fold(f64::NEG_INFINITY, f64::max);
        value = value.max(widest + (FIELD_TEXT_PAD + ARROW_ZONE) * s);
    }
    (label, value)
}

/// Where everything goes in a region of this size; `visible` rows are laid out
/// top-down and, when `dropdown` names a visible row index and its item labels, its
/// open list is placed by [`dropdown_items`].
pub fn layout(
    region_w: f64,
    region_h: f64,
    ui_scale: f64,
    texts: &ColumnTexts,
    visible: usize,
    dropdown: Option<(usize, &[String])>,
) -> Option<Layout> {
    if visible == 0 || texts.labels.is_empty() {
        return None;
    }
    let s = ui_scale.max(0.5);
    let pw = (region_w - 40.0 * s).min(1100.0 * s);
    let ph = (region_h - 40.0 * s).min(720.0 * s);
    let px = (region_w - pw) / 2.0;
    let py = (region_h - ph) / 2.0;
    let panel = [px, py, pw, ph];
    let title_h = 30.0 * s;
    let title = [px, py + ph - title_h, pw, title_h];
    let pad = 14.0 * s;
    let btn_h = 30.0 * s;
    let (label_need, value_need) = column_needs(texts, s);
    let label_col = pad + label_need + LABEL_GAP * s;
    let left_w = (pw * 0.44).max(label_col + value_need + pad);
    let top = py + ph - title_h - pad;
    let row_h =
        (ROW_H * s).min((ROW_MIN_H * s).max((top - py - NOTES_RESERVE * s) / visible as f64));
    let rows = (0..visible)
        .map(|i| {
            let y = top - (i + 1) as f64 * row_h;
            (
                [px + pad, y, label_col - pad, row_h - 4.0 * s],
                [px + label_col, y, left_w - label_col - pad, row_h - 4.0 * s],
            )
        })
        .collect();
    let bw = 110.0 * s;
    let mut buttons: Vec<Rect> = (0..BUTTON_COUNT)
        .map(|j| {
            let bx = px + pw - pad - (j + 1) as f64 * bw - (j * 10) as f64 * s;
            [bx, py + pad, bw, btn_h]
        })
        .collect();
    buttons.reverse();
    let prev_x = px + left_w + pad;
    let preview = [
        prev_x,
        py + pad + btn_h + pad,
        (px + pw - pad - prev_x).max(0.0),
        ph - title_h - 3.0 * pad - btn_h,
    ];
    let mut lay = Layout {
        panel,
        title,
        rows,
        preview,
        buttons,
        dropdown: Vec::new(),
        scale: s,
    };
    if let Some((row, labels)) = dropdown {
        if let Some(&(_, value)) = lay.rows.get(row) {
            lay.dropdown = dropdown_items(&lay, &value, labels.len(), region_h, Some(labels));
        }
    }
    Some(lay)
}

/// Rects for an open list of `n` items under (or over) the value box `bx`. The list
/// opens on the side with room for every item at full height; otherwise it takes the
/// larger side and its items shrink to fit. It never leaves the panel's content area;
/// `labels` widen it to fit their text.
pub fn dropdown_items(
    lay: &Layout,
    bx: &Rect,
    n: usize,
    region_h: f64,
    labels: Option<&[String]>,
) -> Vec<Rect> {
    let s = lay.scale;
    let pad = 14.0 * s;
    let lo = lay.panel[1] + pad;
    let hi = lay.title[1].min(region_h);
    let below = bx[1] - lo;
    let above = hi - (bx[1] + bx[3]);
    let mut item_h = ITEM_H * s;
    let downward = if n as f64 * item_h <= below {
        true
    } else if n as f64 * item_h <= above {
        false
    } else {
        item_h = 0.0f64.max(below.max(above)) / n.max(1) as f64;
        below >= above
    };
    let mut width = bx[2].max(LIST_MIN_W * s);
    if let Some(labels) = labels.filter(|l| !l.is_empty()) {
        let widest = labels
            .iter()
            .map(|t| text_width(&format!("    {t}"), 13.0 * s))
            .fold(f64::NEG_INFINITY, f64::max);
        width = width.max(widest + 12.0 * s);
    }
    let mut x = bx[0];
    let right = lay.panel[0] + lay.panel[2] - pad;
    if x + width > right {
        x = (lay.panel[0] + pad).max(right - width);
    }
    (0..n)
        .map(|i| {
            let y = if downward {
                bx[1] - (i + 1) as f64 * item_h
            } else {
                bx[1] + bx[3] + (n - 1 - i) as f64 * item_h
            };
            [x, y, width, item_h]
        })
        .collect()
}

/// The free space under the controls for the status text; it stops short of the
/// preview and of the buttons.
pub fn notes_rect(lay: &Layout) -> Rect {
    let last = lay
        .rows
        .iter()
        .map(|(_, v)| v[1])
        .reduce(f64::min)
        .unwrap_or(lay.panel[1] + lay.panel[3]);
    let left = lay.panel[0] + 14.0 * lay.scale;
    let right = lay
        .buttons
        .iter()
        .map(|b| b[0])
        .fold(lay.preview[0], f64::min);
    [
        left,
        lay.panel[1] + 14.0 * lay.scale,
        right - 14.0 * lay.scale - left,
        last - lay.panel[1] - 28.0 * lay.scale,
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Item(usize),
    Row(usize),
    Button(usize),
    Panel,
}

/// What is under `(x, y)`: an open-list item, a row (label or value), a button, the
/// panel, or nothing. Every box is half-open.
pub fn hit(lay: &Layout, x: f64, y: f64) -> Option<Hit> {
    if let Some(i) = lay.dropdown.iter().position(|r| contains(r, x, y)) {
        return Some(Hit::Item(i));
    }
    if let Some(i) = lay
        .rows
        .iter()
        .position(|(l, v)| contains(v, x, y) || contains(l, x, y))
    {
        return Some(Hit::Row(i));
    }
    if let Some(i) = lay.buttons.iter().position(|r| contains(r, x, y)) {
        return Some(Hit::Button(i));
    }
    contains(&lay.panel, x, y).then_some(Hit::Panel)
}

/// The sheet inside the preview pane: the largest rectangle of the page's aspect.
pub fn page_rect(preview: &Rect, page_w_mm: f64, page_h_mm: f64, margin_px: f64) -> Rect {
    let aw = (preview[2] - 2.0 * margin_px).max(1.0);
    let ah = (preview[3] - 2.0 * margin_px).max(1.0);
    let k = (aw / page_w_mm).min(ah / page_h_mm);
    let (w, h) = (page_w_mm * k, page_h_mm * k);
    [
        preview[0] + (preview[2] - w) / 2.0,
        preview[1] + (preview[3] - h) / 2.0,
        w,
        h,
    ]
}

/// One stroke of a print page: its cubic Bezier segments and line width in mm.
pub struct Stroke {
    pub beziers: Vec<[[f64; 2]; 4]>,
    pub width_mm: f64,
}

fn cubic(c: &[[f64; 2]; 4], t: f64) -> [f64; 2] {
    let s = 1.0 - t;
    let mut out = [0.0; 2];
    for (k, o) in out.iter_mut().enumerate() {
        let (a, b, cc, d) = (c[0][k], c[1][k], c[2][k], c[3][k]);
        *o = s * s * s * a + 3.0 * s * s * t * b + 3.0 * s * t * t * cc + t * t * t * d;
    }
    out
}

/// The page's strokes as screen polylines inside `sheet` with their pixel widths:
/// what will print, sampled `samples` times per segment.
pub fn preview_lines(
    strokes: &[Stroke],
    page_width_mm: f64,
    sheet: &Rect,
    samples: usize,
) -> Vec<(Vec<[f64; 2]>, f64)> {
    let k = if page_width_mm != 0.0 {
        sheet[2] / page_width_mm
    } else {
        1.0
    };
    strokes
        .iter()
        .map(|st| {
            let mut pts: Vec<[f64; 2]> = Vec::new();
            for c in &st.beziers {
                for i in 0..=samples {
                    if !pts.is_empty() && i == 0 {
                        continue;
                    }
                    let [x, y] = cubic(c, i as f64 / samples as f64);
                    pts.push([sheet[0] + x * k, sheet[1] + y * k]);
                }
            }
            (pts, (st.width_mm * k).max(1.0))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// JSON call ABI
// ---------------------------------------------------------------------------

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|f| f.is_finite())
}

fn field(v: &Value, key: &str) -> Option<f64> {
    num(v.get(key)?)
}

fn rect(v: &Value) -> Option<Rect> {
    let a = v.as_array().filter(|a| a.len() == 4)?;
    Some([num(&a[0])?, num(&a[1])?, num(&a[2])?, num(&a[3])?])
}

fn rects(v: &Value) -> Option<Vec<Rect>> {
    v.as_array()?.iter().map(rect).collect()
}

fn strings(v: &Value) -> Option<Vec<String>> {
    v.as_array()?
        .iter()
        .map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn parse_layout(v: &Value) -> Option<Layout> {
    let rows = v
        .get("rows")?
        .as_array()?
        .iter()
        .map(|r| {
            let pair = r.as_array().filter(|a| a.len() == 2)?;
            Some((rect(&pair[0])?, rect(&pair[1])?))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Layout {
        panel: rect(v.get("panel")?)?,
        title: rect(v.get("title")?)?,
        rows,
        preview: rect(v.get("preview")?)?,
        buttons: rects(v.get("buttons")?)?,
        dropdown: rects(v.get("dropdown")?)?,
        scale: field(v, "scale")?,
    })
}

fn layout_json(lay: &Layout) -> Value {
    json!({
        "panel": lay.panel, "title": lay.title,
        "rows": lay.rows.iter().map(|(l, v)| json!([l, v])).collect::<Vec<_>>(),
        "preview": lay.preview, "buttons": lay.buttons, "dropdown": lay.dropdown,
        "scale": lay.scale,
    })
}

fn bezier(v: &Value) -> Option<[[f64; 2]; 4]> {
    let a = v.as_array().filter(|a| a.len() == 4)?;
    let mut out = [[0.0; 2]; 4];
    for (o, p) in out.iter_mut().zip(a) {
        let p = p.as_array().filter(|p| p.len() == 2)?;
        *o = [num(&p[0])?, num(&p[1])?];
    }
    Some(out)
}

/// Runs one op on a parsed request; `None` is a refused request.
pub fn call(op: u32, req: &Value) -> Option<Value> {
    match op {
        OP_TEXT_WIDTH => {
            let size = field(req, "size")?;
            let widths: Vec<f64> = strings(req.get("texts")?)?
                .iter()
                .map(|t| text_width(t, size))
                .collect();
            Some(json!(widths))
        }
        OP_LAYOUT => {
            let labels = strings(req.get("labels")?)?;
            let values = req
                .get("values")?
                .as_array()?
                .iter()
                .map(|v| {
                    if v.is_null() {
                        Some(None)
                    } else {
                        strings(v).map(Some)
                    }
                })
                .collect::<Option<Vec<_>>>()?;
            let visible = usize::try_from(req.get("visible")?.as_u64()?).ok()?;
            let dropdown = match req.get("dropdown") {
                None | Some(Value::Null) => None,
                Some(d) => Some((
                    usize::try_from(d.get("row")?.as_u64()?).ok()?,
                    strings(d.get("labels")?)?,
                )),
            };
            let texts = ColumnTexts {
                labels: &labels,
                values: &values,
            };
            let lay = layout(
                field(req, "region_w")?,
                field(req, "region_h")?,
                field(req, "scale")?,
                &texts,
                visible,
                dropdown.as_ref().map(|(r, l)| (*r, l.as_slice())),
            )?;
            Some(layout_json(&lay))
        }
        OP_DROPDOWN => {
            let lay = parse_layout(req.get("layout")?)?;
            let labels = match req.get("labels") {
                None | Some(Value::Null) => None,
                Some(l) => Some(strings(l)?),
            };
            let n = usize::try_from(req.get("n")?.as_u64()?).ok()?;
            Some(json!(dropdown_items(
                &lay,
                &rect(req.get("box")?)?,
                n,
                field(req, "region_h")?,
                labels.as_deref(),
            )))
        }
        OP_HIT => {
            let lay = parse_layout(req.get("layout")?)?;
            Some(match hit(&lay, field(req, "x")?, field(req, "y")?) {
                None => Value::Null,
                Some(Hit::Item(i)) => json!(["item", i]),
                Some(Hit::Row(i)) => json!(["row", i]),
                Some(Hit::Button(i)) => json!(["button", i]),
                Some(Hit::Panel) => json!(["panel", null]),
            })
        }
        OP_NOTES => Some(json!(notes_rect(&parse_layout(req.get("layout")?)?))),
        OP_PAGE_RECT => Some(json!(page_rect(
            &rect(req.get("preview")?)?,
            field(req, "page_w")?,
            field(req, "page_h")?,
            field(req, "margin")?,
        ))),
        OP_PREVIEW_LINES => {
            let strokes = req
                .get("strokes")?
                .as_array()?
                .iter()
                .map(|s| {
                    let pair = s.as_array().filter(|a| a.len() == 2)?;
                    Some(Stroke {
                        beziers: pair[0]
                            .as_array()?
                            .iter()
                            .map(bezier)
                            .collect::<Option<_>>()?,
                        width_mm: num(&pair[1])?,
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            let samples = usize::try_from(req.get("samples")?.as_u64()?).ok()?;
            if samples == 0 {
                return None;
            }
            let lines = preview_lines(
                &strokes,
                field(req, "page_width")?,
                &rect(req.get("sheet")?)?,
                samples,
            );
            Some(json!(lines
                .iter()
                .map(|(p, w)| json!([p, w]))
                .collect::<Vec<_>>()))
        }
        _ => None,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_ui_print_dialog_abi() -> u32 {
    1
}

/// Runs `op` on a UTF-8 JSON request and writes the UTF-8 JSON answer.
///
/// Status: 0 OK; 1 ERR_ARG (null pointer, bad op, invalid UTF-8/JSON/schema,
/// non-finite number; nothing written); 3 ERR_SHORT (`out_cap` too small; the
/// needed byte count is written to `*required_out`, nothing else).
///
/// # Safety
/// `input` must hold `input_len` bytes, `out` must hold `out_cap` writable bytes
/// (may be null when `out_cap` is 0) and `required_out` must be valid.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_print_dialog_call(
    op: u32,
    input: *const u8,
    input_len: usize,
    out: *mut u8,
    out_cap: usize,
    required_out: *mut usize,
) -> u32 {
    if required_out.is_null()
        || input.is_null()
        || input_len > MAX_INPUT_BYTES
        || (out.is_null() && out_cap > 0)
    {
        return STATUS_ERR_ARG;
    }
    let bytes = std::slice::from_raw_parts(input, input_len);
    let Ok(req) = serde_json::from_slice::<Value>(bytes) else {
        return STATUS_ERR_ARG;
    };
    let Some(answer) = call(op, &req) else {
        return STATUS_ERR_ARG;
    };
    let Ok(text) = serde_json::to_vec(&answer) else {
        return STATUS_ERR_ARG;
    };
    *required_out = text.len();
    if text.len() > out_cap {
        return STATUS_ERR_SHORT;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    STATUS_OK
}
