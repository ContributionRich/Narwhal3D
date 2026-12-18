//! Draw lists shared by the golden test and the reference capture: each is encoded with
//! ui_core's ABI 4 encoder, so the current host painter and this painter receive the
//! same bytes. Lists are authored bottom-left anchored at `width` x `height`; the
//! capture script re-targets the header to its window size, which moves nothing.

use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::statusbar;
use narwhal_ui_core::theme::{token_rgb, ThemeId};
use std::collections::BTreeSet;

/// One golden case: encoded list plus the crop the reference was captured with.
pub struct GoldenList {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
    /// Whether the list draws text (text has its own, looser tolerance).
    pub has_text: bool,
}

fn token(theme: ThemeId, name: &str) -> [f64; 4] {
    let c = token_rgb(theme, name).unwrap_or_else(|| panic!("theme token {name}"));
    [
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        1.0,
    ]
}

/// Primitives only, no text: rects with and without blending, triangles, 1 px and
/// 3 px lines, nested clips.
pub fn shapes() -> Result<GoldenList, DrawListError> {
    let (w, h) = (320u32, 160u32);
    let mut l = DrawList::new(w, h, 1)?;
    l.rect([0.0, 0.0, w as f64, h as f64], [0.20, 0.25, 0.32, 1.0])?;
    l.rect([10.0, 10.0, 110.0, 70.0], [0.85, 0.30, 0.20, 1.0])?;
    l.rect([60.0, 40.0, 160.0, 100.0], [0.10, 0.60, 0.95, 0.5])?;
    l.blend(false)?;
    l.rect([170.0, 10.0, 230.0, 60.0], [0.95, 0.95, 0.20, 0.5])?;
    l.blend(true)?;
    l.tris(
        &[
            240.0, 10.0, 310.0, 10.0, 275.0, 70.0, 240.0, 80.0, 310.0, 80.0, 275.0, 150.0,
        ],
        [0.30, 0.85, 0.40, 1.0],
    )?;
    l.lines(
        &[
            10.0, 120.0, 150.0, 120.0, 10.0, 125.0, 150.0, 150.0, 20.0, 80.0, 20.0, 150.0,
        ],
        [1.0, 1.0, 1.0, 1.0],
    )?;
    l.line_width(3.0)?;
    l.lines(
        &[30.0, 20.0, 100.0, 60.0, 120.0, 15.0, 120.0, 65.0],
        [0.1, 0.1, 0.1, 1.0],
    )?;
    l.line_width(1.0)?;
    l.clip_push(170, 70, 60, 80)?;
    l.rect([150.0, 60.0, 250.0, 160.0], [0.6, 0.2, 0.8, 1.0])?;
    l.clip_push(190, 90, 100, 20)?;
    l.rect([150.0, 60.0, 250.0, 160.0], [0.9, 0.9, 0.9, 1.0])?;
    l.clip_pop()?;
    l.clip_pop()?;
    Ok(GoldenList {
        name: "shapes",
        width: w,
        height: h,
        bytes: l.finish()?,
        has_text: false,
    })
}

/// The status bar model (ui_core::statusbar, canonical screenshot state) laid out the
/// way the bar reads: one cell per pane, `ui_units_x` x 20 px wide, depressed panes on
/// a chip, separators between cells, 11 px text. Dark bar palette.
pub fn statusbar_bar() -> Result<GoldenList, DrawListError> {
    let theme = ThemeId::Dark;
    let cells = statusbar_cells()?;
    let (w, h) = (1200u32, 26u32);
    let mut l = DrawList::new(w, h, 1)?;
    draw_statusbar(&mut l, theme, &cells, w as f64, 0.0, h as f64)?;
    Ok(GoldenList {
        name: "statusbar",
        width: w,
        height: h,
        bytes: l.finish()?,
        has_text: true,
    })
}

/// Status bar cells from ui_core's model at the canonical screenshot state.
pub fn statusbar_cells() -> Result<Vec<serde_json::Value>, DrawListError> {
    let state = statusbar::screenshot_state();
    let state = state.as_object().expect("state object");
    let unimplemented: BTreeSet<String> = statusbar::STATUSBAR_UNIMPLEMENTED
        .iter()
        .map(|s| s.to_string())
        .collect();
    statusbar::layout_cells(
        state,
        200.0,
        statusbar::STATUSBAR_UNITS_PER_CHAR,
        &unimplemented,
    )
    .map_err(|_| DrawListError::BadArg)
}

/// Horizontal extent `(x0, x1)` of each status bar cell: `ui_units_x` x 20 px wide,
/// from a 4 px left margin. Hosts hit-test clicks with the same spans.
pub fn statusbar_spans(cells: &[serde_json::Value]) -> Vec<(f64, f64)> {
    let mut x = 4.0f64;
    cells
        .iter()
        .map(|cell| {
            let width = (cell["ui_units_x"].as_f64().unwrap_or(1.0) * 20.0).round();
            x += width;
            (x - width, x)
        })
        .collect()
}

/// Draws the status bar band `w` x `h` with its bottom edge at `y0` (bottom-left list
/// coordinates): background, top border, one cell per pane. Shared by the golden list
/// and the native host.
pub fn draw_statusbar(
    l: &mut DrawList,
    theme: ThemeId,
    cells: &[serde_json::Value],
    w: f64,
    y0: f64,
    h: f64,
) -> Result<(), DrawListError> {
    l.rect([0.0, y0, w, y0 + h], token(theme, "STATUS_BG"))?;
    l.rect([0.0, y0 + h - 1.0, w, y0 + h], token(theme, "BAR_BORDER"))?;
    for (cell, (x, end)) in cells.iter().zip(statusbar_spans(cells)) {
        let width = end - x;
        let active = cell["active"].as_bool().unwrap_or(true);
        if cell["depress"].as_bool().unwrap_or(false) {
            l.rect(
                [x + 1.0, y0 + 3.0, x + width - 1.0, y0 + h - 4.0],
                token(theme, "BAR_CHIP"),
            )?;
        }
        let colour = if active {
            token(theme, "BAR_TEXT")
        } else {
            token(theme, "BAR_TEXT_MUTED")
        };
        let text = cell["text"].as_str().unwrap_or("");
        if cell["clip"].as_bool().unwrap_or(false) {
            l.clip_push(x as i32, y0 as i32, width as i32, h as i32)?;
            l.text(x + 6.0, y0 + 8.0, 11.0, 0, colour, text.as_bytes())?;
            l.clip_pop()?;
        } else {
            l.text(x + 6.0, y0 + 8.0, 11.0, 0, colour, text.as_bytes())?;
        }
        l.lines(
            &[
                end as f32 - 0.5,
                (y0 + 5.0) as f32,
                end as f32 - 0.5,
                (y0 + h - 6.0) as f32,
            ],
            token(theme, "BAR_BORDER"),
        )?;
    }
    Ok(())
}

/// Sample strings at 11, 12 and 13 px, dark-on-light and light-on-dark: the text
/// quality spike's input.
pub const SPIKE_SIZES: [f64; 3] = [11.0, 12.0, 13.0];
pub const SPIKE_TEXT: &str = "Command: Line  Start of line ( Both Normal Angled )  0.125 mm";
pub const SPIKE_ROW: u32 = 24;

pub fn text_sizes(theme: ThemeId) -> Result<GoldenList, DrawListError> {
    let (bg, fg, name) = match theme {
        ThemeId::Light => (token(theme, "PANEL_BG"), token(theme, "TEXT"), "text_light"),
        ThemeId::Dark => (
            token(theme, "STATUS_BG"),
            token(theme, "BAR_TEXT"),
            "text_dark",
        ),
    };
    let w = 460u32;
    let h = SPIKE_ROW * SPIKE_SIZES.len() as u32;
    let mut l = DrawList::new(w, h, 1)?;
    l.rect([0.0, 0.0, w as f64, h as f64], bg)?;
    for (i, size) in SPIKE_SIZES.iter().enumerate() {
        // Row i is counted from the top; baselines 7 px above each row's bottom.
        let bottom = (h - SPIKE_ROW * (i as u32 + 1)) as f64;
        l.text(6.0, bottom + 7.0, *size, 0, fg, SPIKE_TEXT.as_bytes())?;
    }
    Ok(GoldenList {
        name,
        width: w,
        height: h,
        bytes: l.finish()?,
        has_text: true,
    })
}

pub fn all() -> Result<Vec<GoldenList>, DrawListError> {
    Ok(vec![
        shapes()?,
        statusbar_bar()?,
        text_sizes(ThemeId::Light)?,
        text_sizes(ThemeId::Dark)?,
    ])
}
