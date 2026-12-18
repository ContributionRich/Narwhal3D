//! R4 (OURS): the command bar region painted by this library at paint time.
//!
//! The host asks for the command bar's draw list while it composes the region
//! (`host_hooks::set_region_painter`); this module answers from state it owns. The
//! application publishes plain values only when they change
//! (`narwhal_ui_cmdbar_paint_publish`, one JSON object holding any subset of the parts
//! below) and never draws. Text is measured with the host's own BLF measurement service,
//! so widths, layout and the encoded list are exactly what the host painter would get.
//!
//! The list is the same sequence of operations the former application-side painter
//! recorded: background, category strip (chips, separators, icons, labels), framed console
//! (history rows, prompt segments with option underlines, selection, input text, caret).
//! After each paint the layouts stay in the command-bar and toolbar registries, so hit
//! tests read the exact geometry that was painted (`narwhal_ui_cmdbar_paint_hit`).
use crate::cmdbar::{
    DrawItem, SegmentInput, HIT_OPTION, ITEM_CARET_RECT, ITEM_CONSOLE_BOX, ITEM_FLAG_HIGHLIGHTED,
    ITEM_FOCUS_LINE, ITEM_HISTORY_ROW, ITEM_INPUT_TEXT, ITEM_MODE_UNDERLINE, ITEM_OPTION_SEGMENT,
    ITEM_SELECTION_RECT, ITEM_TEXT_SEGMENT, REQ_CONSOLE_LAYOUT, REQ_HAS_SELECTION,
    REQ_INPUT_ACTIVE, SEG_ACTIVE_MODE, SEG_HOVERED,
};
use crate::cmdbar_ffi::{CmdbarReply, CmdbarRequest};
use crate::draw_list::DrawList;
use crate::layout_algorithm::{try_caret_xy, try_selection_rects, LayoutError};
use crate::toolbar::{ToolbarCell, ToolbarHit, HIT_FLAG_TAB_ROW, HIT_NONE};
use crate::toolbar_ffi::{ToolbarReply, ToolbarRequest};
use serde_json::Value;
use std::sync::Mutex;

/// Host measurement service: width of UTF-32 `text[0..len)` under `context`.
pub type MeasureFn =
    unsafe extern "C" fn(*const u32, usize, *mut std::ffi::c_void, *mut f64) -> u32;

pub type Rgba = [f64; 4];

/// Resolved metrics (pixels at the current interface scale) and colours.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Theme {
    pub font_id: u32,
    /// IMAGE flags of the category icons (the dark theme tones them).
    pub icon_flags: u32,
    pub scale: f64,
    pub font_size: f64,
    pub input_font: f64,
    pub margin: f64,
    pub radius: f64,
    pub option_band_h: f64,
    pub strip_h: f64,
    pub tab_pad: f64,
    pub button_w: f64,
    pub gap: f64,
    pub pad_x: f64,
    pub chip_radius: f64,
    pub icon_px: f64,
    pub label_size: f64,
    pub sep_x0: f64,
    pub sep_x1: f64,
    pub inset8: f64,
    pub icon_drop: f64,
    pub bg: Rgba,
    pub box_bg: Rgba,
    pub box_border: Rgba,
    pub focus: Rgba,
    pub history: Rgba,
    pub text: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub input: Rgba,
    pub cursor: Rgba,
    pub tab_bg: Rgba,
    pub bar_border: Rgba,
    pub bar_border_soft: Rgba,
    pub tab_active_bg: Rgba,
    pub tab_hover_bg: Rgba,
    pub tab_text: Rgba,
    pub tab_active_text: Rgba,
}

/// Everything the command bar shows; owned here, replaced part by part.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub measure: usize,
    pub theme: Option<Theme>,
    pub history: Vec<String>,
    /// `None`: no running command (the idle "Command: " prompt).
    pub prompt: Option<Vec<(String, Option<String>)>>,
    pub active_modes: Vec<String>,
    pub hovered_option: Option<String>,
    pub input_text: String,
    pub caret: i64,
    pub selection: Option<(i64, i64)>,
    pub input_active: bool,
    pub tabs: Vec<String>,
    pub tab_icons: Vec<u32>,
    pub active_tab: Option<String>,
    pub hovered_tab: Option<String>,
    pub tab_scroll: f64,
    /// Mouse text selection over the history rows and the input line (#1028).
    pub text_select: crate::cmdbar_paint_select::Selection,
}

/// What the last paint laid out; hit tests and the application read this.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Painted {
    pub serial: u64,
    pub width: f64,
    pub height: f64,
    pub cmdbar: (u64, u64),
    pub option_names: Vec<String>,
    pub option_boxes: Vec<(String, f64, f64)>,
    /// Painted prompt segments: (text, x, baseline y, right edge).
    pub prompt: Vec<(String, f64, f64, f64)>,
    pub prompt_y: f64,
    pub toolbar: (u64, u64),
    pub tab_names: Vec<String>,
    pub tab_boxes: Vec<(String, f64, f64)>,
    pub row_top: f64,
    pub row_h: f64,
    pub scroll: f64,
    pub scroll_max: f64,
    /// Painted history rows: (history index, rect), and the input text rect.
    pub history_rows: Vec<(i64, [f64; 4])>,
    pub input_rect: Option<[f64; 4]>,
}

pub(crate) static STATE: Mutex<Option<State>> = Mutex::new(None);
pub(crate) static PAINTED: Mutex<Painted> = Mutex::new(Painted {
    serial: 0,
    width: 0.0,
    height: 0.0,
    cmdbar: (0, 0),
    option_names: Vec::new(),
    option_boxes: Vec::new(),
    prompt: Vec::new(),
    prompt_y: 0.0,
    toolbar: (0, 0),
    tab_names: Vec::new(),
    tab_boxes: Vec::new(),
    row_top: 0.0,
    row_h: 0.0,
    scroll: 0.0,
    scroll_max: 0.0,
    history_rows: Vec::new(),
    input_rect: None,
});

#[derive(Debug, PartialEq, Eq)]
pub enum PublishError {
    Malformed,
}

fn num(v: &Value, key: &str) -> Result<f64, PublishError> {
    v.get(key)
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .ok_or(PublishError::Malformed)
}

fn rgba(v: &Value, key: &str) -> Result<Rgba, PublishError> {
    let a = v
        .get(key)
        .and_then(Value::as_array)
        .ok_or(PublishError::Malformed)?;
    if a.len() != 4 {
        return Err(PublishError::Malformed);
    }
    let mut out = [0.0; 4];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x
            .as_f64()
            .filter(|x| x.is_finite())
            .ok_or(PublishError::Malformed)?;
    }
    Ok(out)
}

fn opt_str(v: &Value) -> Result<Option<String>, PublishError> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(PublishError::Malformed),
    }
}

fn strings(v: &Value) -> Result<Vec<String>, PublishError> {
    v.as_array()
        .ok_or(PublishError::Malformed)?
        .iter()
        .map(|s| s.as_str().map(str::to_owned).ok_or(PublishError::Malformed))
        .collect()
}

fn parse_theme(v: &Value) -> Result<Theme, PublishError> {
    let font_id = v
        .get("font_id")
        .and_then(Value::as_u64)
        .filter(|f| *f <= u64::from(crate::draw_list::MAX_FONT_ID))
        .ok_or(PublishError::Malformed)? as u32;
    let icon_flags = v
        .get("icon_flags")
        .and_then(Value::as_u64)
        .filter(|f| *f <= u64::from(crate::draw_list::IMAGE_TONE | crate::draw_list::IMAGE_DARK))
        .ok_or(PublishError::Malformed)? as u32;
    Ok(Theme {
        font_id,
        icon_flags,
        scale: num(v, "scale")?,
        font_size: num(v, "font_size")?,
        input_font: num(v, "input_font")?,
        margin: num(v, "margin")?,
        radius: num(v, "radius")?,
        option_band_h: num(v, "option_band_h")?,
        strip_h: num(v, "strip_h")?,
        tab_pad: num(v, "tab_pad")?,
        button_w: num(v, "button_w")?,
        gap: num(v, "gap")?,
        pad_x: num(v, "pad_x")?,
        chip_radius: num(v, "chip_radius")?,
        icon_px: num(v, "icon_px")?,
        label_size: num(v, "label_size")?,
        sep_x0: num(v, "sep_x0")?,
        sep_x1: num(v, "sep_x1")?,
        inset8: num(v, "inset8")?,
        icon_drop: num(v, "icon_drop")?,
        bg: rgba(v, "bg")?,
        box_bg: rgba(v, "box_bg")?,
        box_border: rgba(v, "box_border")?,
        focus: rgba(v, "focus")?,
        history: rgba(v, "history")?,
        text: rgba(v, "text")?,
        accent: rgba(v, "accent")?,
        accent_soft: rgba(v, "accent_soft")?,
        input: rgba(v, "input")?,
        cursor: rgba(v, "cursor")?,
        tab_bg: rgba(v, "tab_bg")?,
        bar_border: rgba(v, "bar_border")?,
        bar_border_soft: rgba(v, "bar_border_soft")?,
        tab_active_bg: rgba(v, "tab_active_bg")?,
        tab_hover_bg: rgba(v, "tab_hover_bg")?,
        tab_text: rgba(v, "tab_text")?,
        tab_active_text: rgba(v, "tab_active_text")?,
    })
}

/// Apply one publication (a JSON object with any subset of the parts) to `state`.
/// Validates everything before changing anything.
pub fn apply(state: &State, json: &[u8]) -> Result<State, PublishError> {
    let v: Value = serde_json::from_slice(json).map_err(|_| PublishError::Malformed)?;
    let obj = v.as_object().ok_or(PublishError::Malformed)?;
    let mut s = state.clone();
    for (key, part) in obj {
        match key.as_str() {
            "measure" => {
                s.measure = part.as_u64().ok_or(PublishError::Malformed)? as usize;
            }
            "theme" => s.theme = Some(parse_theme(part)?),
            "history" => s.history = strings(part)?,
            "prompt" => {
                s.prompt = match part {
                    Value::Null => None,
                    Value::Array(segs) => Some(
                        segs.iter()
                            .map(|seg| {
                                let pair = seg.as_array().filter(|p| p.len() == 2);
                                let pair = pair.ok_or(PublishError::Malformed)?;
                                let text = pair[0].as_str().ok_or(PublishError::Malformed)?;
                                Ok((text.to_owned(), opt_str(&pair[1])?))
                            })
                            .collect::<Result<_, _>>()?,
                    ),
                    _ => return Err(PublishError::Malformed),
                }
            }
            "active_modes" => s.active_modes = strings(part)?,
            "hovered_option" => s.hovered_option = opt_str(part)?,
            "input" => {
                s.input_text = part
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or(PublishError::Malformed)?
                    .to_owned();
                s.caret = part
                    .get("caret")
                    .and_then(Value::as_i64)
                    .ok_or(PublishError::Malformed)?;
                s.selection = match part.get("selection") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(p)) if p.len() == 2 => Some((
                        p[0].as_i64().ok_or(PublishError::Malformed)?,
                        p[1].as_i64().ok_or(PublishError::Malformed)?,
                    )),
                    _ => return Err(PublishError::Malformed),
                };
                s.input_active = part
                    .get("active")
                    .and_then(Value::as_bool)
                    .ok_or(PublishError::Malformed)?;
            }
            "tabs" => {
                s.tabs = strings(part.get("names").ok_or(PublishError::Malformed)?)?;
                s.tab_icons = part
                    .get("icons")
                    .and_then(Value::as_array)
                    .ok_or(PublishError::Malformed)?
                    .iter()
                    .map(|i| {
                        i.as_u64()
                            .filter(|i| *i <= u64::from(crate::draw_list::MAX_IMAGE_ID))
                            .map(|i| i as u32)
                            .ok_or(PublishError::Malformed)
                    })
                    .collect::<Result<_, _>>()?;
                if s.tab_icons.len() != s.tabs.len() {
                    return Err(PublishError::Malformed);
                }
                s.active_tab = opt_str(part.get("active").ok_or(PublishError::Malformed)?)?;
            }
            "hovered_tab" => s.hovered_tab = opt_str(part)?,
            "tab_scroll" => {
                s.tab_scroll = part
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or(PublishError::Malformed)?
            }
            _ => return Err(PublishError::Malformed),
        }
    }
    Ok(s)
}

/// Text measurement for one (font, size): the host service or a test double.
pub trait Measure {
    fn width(&mut self, font: u32, size: f64, text: &[u32]) -> Result<f64, LayoutError>;
}

/// The host BLF measurement service (`WM_narwhal_text_measure`).
pub struct HostMeasure(pub MeasureFn);

impl Measure for HostMeasure {
    fn width(&mut self, font: u32, size: f64, text: &[u32]) -> Result<f64, LayoutError> {
        // Same pointer-free context the host encodes (`WM_narwhal_text_measure_context`).
        let context = ((font as usize) << 32) | ((size as f32).to_bits() as usize);
        let mut out = 0.0;
        let status = unsafe { (self.0)(text.as_ptr(), text.len(), context as *mut _, &mut out) };
        if status != 0 || !out.is_finite() {
            return Err(LayoutError::MetricFailed);
        }
        Ok(out)
    }
}

fn points(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

/// The former painter's rounded rectangle: a fan of `segments` steps per corner.
pub fn round_rect_tris(x0: f64, y0: f64, x1: f64, y1: f64, radius: f64) -> Vec<f32> {
    const SEGMENTS: u32 = 6;
    let r = 0.0f64.max(radius.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0));
    let flat = |pts: &[(f64, f64)]| {
        pts.iter()
            .flat_map(|&(x, y)| [x as f32, y as f32])
            .collect()
    };
    if r <= 0.0 {
        return flat(&[(x0, y0), (x1, y0), (x0, y1), (x1, y0), (x1, y1), (x0, y1)]);
    }
    let pi = std::f64::consts::PI;
    let corners = [
        (x1 - r, y1 - r, 0.0),
        (x0 + r, y1 - r, 0.5 * pi),
        (x0 + r, y0 + r, pi),
        (x1 - r, y0 + r, 1.5 * pi),
    ];
    let mut outline = Vec::new();
    for (cx, cy, start) in corners {
        for k in 0..=SEGMENTS {
            let a = start + 0.5 * pi * f64::from(k) / f64::from(SEGMENTS);
            outline.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    let centre = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let mut tris = Vec::with_capacity(outline.len() * 3);
    for k in 0..outline.len() {
        tris.extend([centre, outline[k], outline[(k + 1) % outline.len()]]);
    }
    flat(&tris)
}

fn round_rect(
    list: &mut DrawList,
    r: [f64; 4],
    radius: f64,
    color: Rgba,
    border: Option<Rgba>,
) -> Result<(), PaintError> {
    let [mut x0, mut y0, mut x1, mut y1] = r;
    let mut radius = radius;
    if let Some(border) = border {
        list.tris(&round_rect_tris(x0, y0, x1, y1, radius), border)?;
        (x0, y0, x1, y1) = (x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0);
        radius = 0.0f64.max(radius - 1.0);
    }
    list.tris(&round_rect_tris(x0, y0, x1, y1, radius), color)?;
    Ok(())
}

fn text(
    list: &mut DrawList,
    x: f64,
    y: f64,
    s: &str,
    size: f64,
    font: u32,
    color: Rgba,
) -> Result<(), PaintError> {
    if !s.is_empty() {
        list.text(x, y, size, font, color, s.as_bytes())?;
    }
    Ok(())
}

#[derive(Debug)]
pub enum PaintError {
    NotReady,
    List,
    Layout,
}

impl From<crate::draw_list::DrawListError> for PaintError {
    fn from(_: crate::draw_list::DrawListError) -> Self {
        PaintError::List
    }
}

impl From<LayoutError> for PaintError {
    fn from(_: LayoutError) -> Self {
        PaintError::Layout
    }
}

/// Lay out and encode the command bar for a `width` x `height` region. `previous` keeps
/// the registry handles so a new paint publishes a new revision of the same layouts.
pub fn paint(
    state: &State,
    width: u32,
    height: u32,
    measure: &mut dyn Measure,
    previous: &Painted,
) -> Result<(Vec<u8>, Painted), PaintError> {
    let theme = state.theme.as_ref().ok_or(PaintError::NotReady)?;
    let (w, h) = (f64::from(width), f64::from(height));
    let font = theme.font_id;
    let mut list = DrawList::new(width, height, 0)?;
    let mut painted = Painted {
        serial: previous.serial.wrapping_add(1),
        width: w,
        height: h,
        cmdbar: previous.cmdbar,
        toolbar: previous.toolbar,
        ..Painted::default()
    };
    list.blend(true)?;
    list.rect([0.0, 0.0, w, h], theme.bg)?;

    let tab_row_h = paint_tab_row(state, theme, w, h, &mut list, measure, &mut painted)?;

    let mut size_measure = |size: f64, s: &[u32]| -> Result<f64, LayoutError> {
        if s.is_empty() {
            return Ok(0.0);
        }
        measure.width(font, size, s)
    };
    let idle = [("Command: ".to_owned(), None)];
    let (segments, trailing_space): (&[(String, Option<String>)], f64) = match &state.prompt {
        Some(segs) => (segs, size_measure(theme.font_size, &[u32::from(' ')])?),
        None => (&idle, 0.0),
    };
    let input = points(&state.input_text);
    let spans = [(0i64, input.len() as i64)];
    let mut input_measure = |s: &[u32]| size_measure(theme.input_font, s);
    let sel = state.selection.map(|(a, b)| (a.min(b), a.max(b)));
    let rects = try_selection_rects(&spans, &input, sel, &mut input_measure)?;
    let sel_range = rects.first().map(|r| (r.1, r.2));
    let (caret_x, _) = try_caret_xy(&spans, &input, state.caret, &mut input_measure)?;

    let mut option_names = Vec::new();
    let mut seg_inputs = Vec::with_capacity(segments.len());
    for (s, opt) in segments {
        let width = size_measure(theme.font_size, &points(s))?;
        let (option_index, flags) = match opt {
            Some(name) => {
                let mut f = 0;
                if state.prompt.is_some() && state.active_modes.contains(name) {
                    f |= SEG_ACTIVE_MODE;
                }
                if state.hovered_option.as_ref() == Some(name) {
                    f |= SEG_HOVERED;
                }
                option_names.push(name.clone());
                ((option_names.len() - 1) as i64, f)
            }
            None => (-1, 0),
        };
        seg_inputs.push(SegmentInput {
            width,
            option_index,
            flags,
            reserved: 0,
        });
    }
    let mut flags = REQ_CONSOLE_LAYOUT;
    if state.input_active {
        flags |= REQ_INPUT_ACTIVE;
    }
    let (sel_x0, sel_x1) = match sel_range {
        Some((a, b)) => {
            flags |= REQ_HAS_SELECTION;
            (a, b)
        }
        None => (0.0, 0.0),
    };
    let (handle, op) = match painted.cmdbar.0 {
        0 => (0, crate::cmdbar_ffi::OP_CREATE),
        handle => (handle, crate::cmdbar_ffi::OP_PUBLISH),
    };
    let req = CmdbarRequest {
        op,
        flags,
        width: w,
        height: h,
        scale: theme.scale,
        line_h: theme.option_band_h,
        pad_x: theme.margin,
        pad_y: theme.input_font,
        top_inset: tab_row_h,
        history_count: state.history.len() as u64,
        scroll_offset: 0,
        max_completions: 0,
        prompt_x_offset: trailing_space,
        input_x: 0.0,
        selection_x0: sel_x0,
        selection_x1: sel_x1,
        caret_x,
    };
    let mut reply = CmdbarReply::default();
    let mut status = unsafe {
        crate::cmdbar_ffi::narwhal_ui_cmdbar_apply(
            handle,
            &req,
            std::mem::size_of::<CmdbarRequest>(),
            seg_inputs.as_ptr(),
            seg_inputs.len(),
            std::ptr::null(),
            0,
            &mut reply,
            std::mem::size_of::<CmdbarReply>(),
        )
    };
    if status == 2 && handle != 0 {
        // Destroyed under us: start a fresh handle.
        let req = CmdbarRequest {
            op: crate::cmdbar_ffi::OP_CREATE,
            ..req
        };
        status = unsafe {
            crate::cmdbar_ffi::narwhal_ui_cmdbar_apply(
                0,
                &req,
                std::mem::size_of::<CmdbarRequest>(),
                seg_inputs.as_ptr(),
                seg_inputs.len(),
                std::ptr::null(),
                0,
                &mut reply,
                std::mem::size_of::<CmdbarReply>(),
            )
        };
    }
    if status != 0 {
        return Err(PaintError::Layout);
    }
    painted.cmdbar = (reply.handle, reply.revision);
    painted.prompt_y = reply.prompt_y;
    let items = read_items(reply.handle, reply.revision, reply.item_count as usize)?;
    for it in &items {
        if it.kind == ITEM_OPTION_SEGMENT {
            if let Some(name) = usize::try_from(it.index)
                .ok()
                .and_then(|i| option_names.get(i))
            {
                painted
                    .option_boxes
                    .push((name.clone(), it.rect[0], it.rect[2]));
            }
        }
    }
    painted.option_names = option_names;

    for it in &items {
        let r = it.rect;
        let ink = if it.flags & ITEM_FLAG_HIGHLIGHTED != 0 {
            theme.accent
        } else {
            theme.text
        };
        match it.kind {
            ITEM_CONSOLE_BOX => round_rect(
                &mut list,
                r,
                theme.radius,
                theme.box_bg,
                Some(theme.box_border),
            )?,
            ITEM_FOCUS_LINE => list.rect(r, theme.focus)?,
            ITEM_HISTORY_ROW => {
                if let Some(line) = usize::try_from(it.index)
                    .ok()
                    .and_then(|i| state.history.get(i))
                {
                    painted.history_rows.push((it.index, r));
                    let cps = points(line);
                    if let Some((lo, hi)) = state.text_select.history.row_span(it.index, cps.len())
                    {
                        let xs = crate::cmdbar_paint_select::span_x(
                            measure,
                            font,
                            theme.font_size,
                            &cps,
                            lo as i64,
                            hi as i64,
                        )?;
                        if let Some((a, b)) = xs {
                            let x0 = r[0].round() + a;
                            list.blend(true)?;
                            list.rect(
                                [x0, r[1], (x0 + 1.0).max(r[0].round() + b), r[3]],
                                theme.accent_soft,
                            )?;
                        }
                    }
                    text(
                        &mut list,
                        r[0],
                        r[1],
                        line,
                        theme.font_size,
                        font,
                        theme.history,
                    )?;
                }
            }
            ITEM_TEXT_SEGMENT => {
                if let Some((s, _)) = usize::try_from(it.index).ok().and_then(|i| segments.get(i)) {
                    let ur = it.unclipped_rect;
                    let w = seg_inputs[it.index as usize].width;
                    painted.prompt.push((s.clone(), ur[0], ur[1], ur[0] + w));
                    text(&mut list, ur[0], ur[1], s, theme.font_size, font, ink)?;
                }
            }
            ITEM_MODE_UNDERLINE => list.rect(r, ink)?,
            ITEM_SELECTION_RECT => {
                list.blend(true)?;
                list.rect(r, theme.accent_soft)?;
            }
            ITEM_INPUT_TEXT => {
                painted.input_rect = Some(r);
                text(
                    &mut list,
                    r[0],
                    r[1],
                    &state.input_text,
                    theme.input_font,
                    font,
                    theme.input,
                )?;
            }
            ITEM_CARET_RECT => list.rect(r, theme.cursor)?,
            _ => {}
        }
    }
    list.blend(true)?;
    Ok((list.finish()?, painted))
}

fn read_items(handle: u64, revision: u64, count: usize) -> Result<Vec<DrawItem>, PaintError> {
    let mut items = vec![DrawItem::default(); count];
    let mut total = 0usize;
    let status = unsafe {
        crate::cmdbar_ffi::narwhal_ui_cmdbar_read(
            handle,
            revision,
            0,
            items.as_mut_ptr(),
            count,
            &mut total,
        )
    };
    if status != 0 || total != count {
        return Err(PaintError::Layout);
    }
    Ok(items)
}

fn paint_tab_row(
    state: &State,
    theme: &Theme,
    w: f64,
    h: f64,
    list: &mut DrawList,
    measure: &mut dyn Measure,
    painted: &mut Painted,
) -> Result<f64, PaintError> {
    let strip_h = theme.strip_h;
    if state.tabs.is_empty() || h < strip_h + 20.0 {
        painted.toolbar = (0, 0);
        return Ok(0.0);
    }
    let (row_top, row_bot) = (h, h - strip_h);
    let (handle, op) = match painted.toolbar.0 {
        0 => (0, crate::toolbar_ffi::OP_CREATE_CATEGORY_SCROLL),
        handle => (handle, crate::toolbar_ffi::OP_PUBLISH_CATEGORY_SCROLL),
    };
    let mut req = ToolbarRequest {
        op,
        count: state.tabs.len() as u64,
        viewport: [0.0, row_bot, w, row_top],
        offset: state.tab_scroll,
        item_size: theme.button_w,
        gap: theme.gap,
        pad: theme.pad_x,
        ..ToolbarRequest::default()
    };
    let mut reply = ToolbarReply::default();
    let apply = |handle: u64, req: &ToolbarRequest, reply: &mut ToolbarReply| unsafe {
        crate::toolbar_ffi::narwhal_ui_toolbar_apply(
            handle,
            req,
            std::mem::size_of::<ToolbarRequest>(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            reply,
            std::mem::size_of::<ToolbarReply>(),
        )
    };
    let mut status = apply(handle, &req, &mut reply);
    if status == 2 && handle != 0 {
        req.op = crate::toolbar_ffi::OP_CREATE_CATEGORY_SCROLL;
        status = apply(0, &req, &mut reply);
    }
    if status != 0 {
        return Err(PaintError::Layout);
    }
    let count = reply.cell_count as usize;
    let mut cells = vec![ToolbarCell::default(); count];
    let mut total = 0usize;
    let status = unsafe {
        crate::toolbar_ffi::narwhal_ui_toolbar_read(
            reply.handle,
            reply.revision,
            0,
            cells.as_mut_ptr(),
            count,
            &mut total,
        )
    };
    if (count != 0 && status != 0) || total != count {
        return Err(PaintError::Layout);
    }
    painted.toolbar = (reply.handle, reply.revision);
    painted.scroll = reply.offset;
    painted.scroll_max = reply.max_offset;
    painted.row_top = row_top;
    painted.row_h = strip_h;
    painted.tab_names = state.tabs.clone();
    let name_of = |c: &ToolbarCell| state.tabs.get(c.index as usize);
    painted.tab_boxes = cells
        .iter()
        .filter_map(|c| name_of(c).map(|n| (n.clone(), c.hit_rect[0], c.hit_rect[2])))
        .collect();

    list.rect([0.0, row_bot, w, row_top], theme.tab_bg)?;
    list.rect([0.0, row_bot, w, row_bot + 1.0], theme.bar_border)?;
    for cell in &cells {
        let i = cell.index as usize;
        let Some(name) = state.tabs.get(i) else {
            continue;
        };
        let (x0, x1) = (cell.rect[0], cell.rect[2]);
        let (y0, y1) = (row_bot + theme.tab_pad, row_top - theme.tab_pad);
        let active = state.active_tab.as_ref() == Some(name);
        if active {
            round_rect(
                list,
                [x0, y0, x1, y1],
                theme.chip_radius,
                theme.tab_active_bg,
                None,
            )?;
        } else {
            if state.hovered_tab.as_ref() == Some(name) {
                round_rect(
                    list,
                    [x0, y0, x1, y1],
                    theme.chip_radius,
                    theme.tab_hover_bg,
                    None,
                )?;
            }
            list.rect(
                [
                    x1 + theme.sep_x0,
                    y0 + theme.inset8,
                    x1 + theme.sep_x1,
                    y1 - theme.inset8,
                ],
                theme.bar_border_soft,
            )?;
        }
        let cx = (x0 + x1) / 2.0;
        let icon_top = y1 - theme.icon_drop;
        list.blend(true)?;
        let icon = state.tab_icons.get(i).copied().unwrap_or(0);
        if icon != 0 {
            let half = theme.icon_px / 2.0;
            list.image(
                [cx - half, icon_top - theme.icon_px, cx + half, icon_top],
                [0.0, 0.0, 1.0, 1.0],
                icon,
                theme.icon_flags,
            )?;
        }
        let label = points(name);
        let text_w = if label.is_empty() {
            0.0
        } else {
            measure.width(theme.font_id, theme.label_size, &label)?
        };
        let ink = if active {
            theme.tab_active_text
        } else {
            theme.tab_text
        };
        text(
            list,
            cx - text_w / 2.0,
            y0 + theme.inset8,
            name,
            theme.label_size,
            theme.font_id,
            ink,
        )?;
    }
    Ok(strip_h)
}

/// Hit kinds of `hit`.
pub const PAINT_HIT_NONE: u32 = 0;
pub const PAINT_HIT_OPTION: u32 = 1;
pub const PAINT_HIT_TAB: u32 = 2;

/// What is under region-local (x, y) in the last painted layout: (kind, index into the
/// painted option names / tab names).
pub fn hit(painted: &Painted, x: f64, y: f64) -> (u32, i64) {
    if painted.toolbar.0 != 0 {
        let mut out = ToolbarHit::default();
        let status = unsafe {
            crate::toolbar_ffi::narwhal_ui_toolbar_hit(
                painted.toolbar.0,
                painted.toolbar.1,
                x,
                y,
                HIT_FLAG_TAB_ROW,
                0.0,
                0.0,
                0.0,
                &mut out,
                std::mem::size_of::<ToolbarHit>(),
            )
        };
        if status == 0
            && out.kind != HIT_NONE
            && usize::try_from(out.index).is_ok_and(|i| i < painted.tab_names.len())
        {
            return (PAINT_HIT_TAB, out.index);
        }
    }
    if painted.cmdbar.0 != 0 {
        let mut out = crate::cmdbar::HitResult::default();
        let status = unsafe {
            crate::cmdbar_ffi::narwhal_ui_cmdbar_hit(
                painted.cmdbar.0,
                painted.cmdbar.1,
                x,
                y,
                &mut out,
                std::mem::size_of::<crate::cmdbar::HitResult>(),
            )
        };
        if status == 0
            && out.kind == HIT_OPTION
            && usize::try_from(out.index).is_ok_and(|i| i < painted.option_names.len())
        {
            return (PAINT_HIT_OPTION, out.index);
        }
    }
    (PAINT_HIT_NONE, -1)
}

/// JSON view of the last paint, for the application's hit tests and introspection.
pub fn painted_json(p: &Painted) -> Vec<u8> {
    serde_json::json!({
        "serial": p.serial,
        "width": p.width,
        "height": p.height,
        "prompt_y": p.prompt_y,
        "options": p.option_boxes,
        "prompt": p.prompt,
        "option_names": p.option_names,
        "tabs": p.tab_boxes,
        "tab_names": p.tab_names,
        "row_top": p.row_top,
        "row_h": p.row_h,
        "scroll": p.scroll,
        "scroll_max": p.scroll_max,
        "history_rows": p.history_rows,
        "input_rect": p.input_rect,
    })
    .to_string()
    .into_bytes()
}

/// The region painter registered for the command bar (INFO main region). The dock bands
/// are INFO areas too, tall and narrow where the command bar is wide and short.
pub fn region_painter(request: &crate::host_hooks::RegionPaintRequest) -> Option<Vec<u8>> {
    if request.height > request.width || request.width < 4 || request.height < 4 {
        return None;
    }
    paint_current(request.width, request.height)
}

/// Paint from the published state with the host measurement service, recording the
/// layout for hit tests.
pub fn paint_current(width: u32, height: u32) -> Option<Vec<u8>> {
    let state = STATE.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
    if state.measure == 0 {
        return None;
    }
    let f: MeasureFn = unsafe { std::mem::transmute::<usize, MeasureFn>(state.measure) };
    let previous = PAINTED.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let (bytes, painted) = paint(&state, width, height, &mut HostMeasure(f), &previous).ok()?;
    *PAINTED.lock().unwrap_or_else(|p| p.into_inner()) = painted;
    Some(bytes)
}

/// Run a selection event against the published state and the last paint with the host
/// measurement service, storing the selection it leaves. `None` when nothing is painted.
pub fn with_selection<T>(
    event: impl FnOnce(
        &State,
        &Painted,
        &mut crate::cmdbar_paint_select::Selection,
        &mut dyn Measure,
    ) -> Result<T, LayoutError>,
) -> Option<T> {
    let state = STATE.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
    if state.measure == 0 {
        return None;
    }
    let f: MeasureFn = unsafe { std::mem::transmute::<usize, MeasureFn>(state.measure) };
    let painted = PAINTED.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let mut selection = state.text_select;
    let out = event(&state, &painted, &mut selection, &mut HostMeasure(f)).ok()?;
    if let Some(s) = STATE.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        s.text_select = selection;
    }
    Some(out)
}
