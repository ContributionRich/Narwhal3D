//! Interface scale, DPI, sRGB/linear colour conversion, design token palettes,
//! and Blender theme field maps (#386).
//!
//! Pure Rust computation with no host/Blender dependency.

use serde_json::{json, Map, Value};

pub const REFERENCE_W: f64 = 1920.0;
pub const REFERENCE_H: f64 = 1048.0;
pub const MIN_SCALE: f64 = 0.6;
pub const MAX_SCALE: f64 = 2.5;
pub const STEP: f64 = 0.05;
pub const DEFAULT_THEME: &str = "light";

/// IEC 61966-2-1 sRGB transfer function breakpoint and constants.
pub const SRGB_BREAKPOINT: f64 = 0.04045;
const SRGB_LINEAR_DIVISOR: f64 = 12.92;
const SRGB_OFFSET: f64 = 0.055;
const SRGB_SCALE: f64 = 1.055;
const SRGB_GAMMA: f64 = 2.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeId {
    Light,
    Dark,
}

impl ThemeId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

pub fn normalize_theme_name(raw: &str) -> Option<ThemeId> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("light") {
        Some(ThemeId::Light)
    } else if trimmed.eq_ignore_ascii_case("dark") {
        Some(ThemeId::Dark)
    } else {
        None
    }
}

/// True for a saved interface-scale preference: 0 (Automatic) or a percentage
/// on the 5% step grid within 60..=250.
pub fn valid_percent(percent: i64) -> bool {
    percent == 0 || ((60..=250).contains(&percent) && percent % 5 == 0)
}

/// The interface scale for a window of size `(window_w, window_h)`:
/// 1.0 at 1920x1048, snapped to 0.05 with round-half-to-even, clamped to 0.6..=2.5.
pub fn auto_scale(window_w: f64, window_h: f64) -> f64 {
    if !window_w.is_finite() || !window_h.is_finite() || window_w <= 0.0 || window_h <= 0.0 {
        return 1.0;
    }
    let s = (window_w / REFERENCE_W).min(window_h / REFERENCE_H);
    let snapped = (s / STEP).round_ties_even() * STEP;
    let clamped = snapped.clamp(MIN_SCALE, MAX_SCALE);
    (clamped * 10_000.0).round_ties_even() / 10_000.0
}

/// The scale for a saved preference: `auto_scale` for 0 (Automatic) or an
/// invalid value, else `percent / 100.0`.
pub fn chosen_scale(percent: i64, is_valid_int: bool, window_w: f64, window_h: f64) -> f64 {
    if !is_valid_int || !valid_percent(percent) || percent == 0 {
        auto_scale(window_w, window_h)
    } else {
        (percent as f64) / 100.0
    }
}

/// `view.ui_scale` that makes Blender's effective scale (`view * DPI / 72`)
/// equal `target`, clamped to `[0.25, 4.0]` and rounded to 4 decimal places.
pub fn blender_view_scale(target: f64, effective_now: f64, view_now: f64) -> f64 {
    let mut dpi_factor = if view_now == 0.0 || !effective_now.is_finite() || !view_now.is_finite() {
        1.0
    } else {
        effective_now / view_now
    };
    if !dpi_factor.is_finite() || dpi_factor <= 0.0 {
        dpi_factor = 1.0;
    }
    let raw = if target.is_finite() {
        target / dpi_factor
    } else {
        1.0
    };
    let clamped = raw.clamp(0.25, 4.0);
    (clamped * 10_000.0).round_ties_even() / 10_000.0
}

/// Clamp an environment-provided scale override into `[MIN_SCALE, MAX_SCALE]`.
pub fn clamp_env_scale(scale: f64) -> Option<f64> {
    if scale.is_finite() {
        Some(scale.clamp(MIN_SCALE, MAX_SCALE))
    } else {
        None
    }
}

/// Scale a logical pixel measurement.
pub fn px(value: f64, scale: f64) -> f64 {
    value * scale
}

/// Scale an integer pixel constant (round-half-to-even, never below 1).
pub fn scale_int_px(base: i64, scale: f64) -> i64 {
    if !scale.is_finite() {
        return base.max(1);
    }
    (((base as f64) * scale).round_ties_even() as i64).max(1)
}

/// One 0..255 sRGB channel -> linear 0.0..1.0 using IEC 61966-2-1.
pub fn srgb_to_linear(component: f64) -> f64 {
    let c = component / 255.0;
    if c <= SRGB_BREAKPOINT {
        c / SRGB_LINEAR_DIVISOR
    } else {
        ((c + SRGB_OFFSET) / SRGB_SCALE).powf(SRGB_GAMMA)
    }
}

/// sRGB byte triple as 0..1 floats (Blender UI widgets and immediate-mode `gpu`).
pub fn rgb01(r: f64, g: f64, b: f64, alpha: f64) -> [f64; 4] {
    [r / 255.0, g / 255.0, b / 255.0, alpha]
}

/// sRGB byte triple as linear 0..1 floats (colour-managed viewport theme colours).
pub fn linear_rgba(r: f64, g: f64, b: f64, alpha: f64) -> [f64; 4] {
    [
        srgb_to_linear(r),
        srgb_to_linear(g),
        srgb_to_linear(b),
        alpha,
    ]
}

/// `MULTIPLY` when the grid is darker than (or equal to) the viewport background
/// on all channels, else `ADDITIVE`.
pub fn grid_blend_for_rgb(grid_minor: [u8; 3], viewport_bg: [u8; 3]) -> &'static str {
    if grid_minor[0] <= viewport_bg[0]
        && grid_minor[1] <= viewport_bg[1]
        && grid_minor[2] <= viewport_bg[2]
    {
        "MULTIPLY"
    } else {
        "ADDITIVE"
    }
}

pub const LIGHT_TOKENS: &[(&str, [u8; 3])] = &[
    ("APP_BG", [0xD6, 0xDE, 0xE8]),
    ("BAR_BG", [0x33, 0x41, 0x51]),
    ("STATUS_BG", [0x35, 0x42, 0x52]),
    ("RIBBON_BG", [0x45, 0x53, 0x64]),
    ("RIBBON_HOVER", [0x58, 0x6A, 0x80]),
    ("BAR_BORDER", [0x66, 0x77, 0x8C]),
    ("BAR_CHIP", [0x45, 0x56, 0x6B]),
    ("CONTROL_BG", [0xF2, 0xF5, 0xFA]),
    ("COMMAND_FRAME", [0xCF, 0xD9, 0xE5]),
    ("PANEL_BG", [0xF2, 0xF5, 0xFA]),
    ("PANEL_HEADER_BG", [0xE5, 0xEC, 0xF5]),
    ("RAIL_BG", [0xE8, 0xEE, 0xF6]),
    ("LIST_BG", [0xF8, 0xFA, 0xFD]),
    ("CHIP_BG", [0xE5, 0xEB, 0xF4]),
    ("FIELD_BG", [0xEF, 0xF3, 0xF9]),
    ("MENU_BG", [0xFF, 0xFF, 0xFF]),
    ("TITLE_CHIP_BG", [0x68, 0x78, 0x8A]),
    ("VIEWPORT_BORDER", [0x9A, 0xA7, 0xB6]),
    ("BORDER", [0xD0, 0xD9, 0xE5]),
    ("BORDER_STRONG", [0x99, 0xAA, 0xBD]),
    ("ACCENT", [0x26, 0x6C, 0xE2]),
    ("ACCENT_DEEP", [0x26, 0x6C, 0xE2]),
    ("ACCENT_TITLE", [0x25, 0x73, 0xE5]),
    ("ACCENT_SOFT", [0xD9, 0xE7, 0xFF]),
    ("RAIL_ACTIVE_TEXT", [0x23, 0x62, 0xCE]),
    ("TOOL_HOVER", [0xDD, 0xEB, 0xFF]),
    ("TOOL_ICON", [0x23, 0x65, 0xBF]),
    ("TEXT", [0x25, 0x33, 0x43]),
    ("TEXT_STRONG", [0x20, 0x2B, 0x3A]),
    ("TEXT_MUTED", [0x52, 0x62, 0x75]),
    ("TEXT_DISABLED", [0xA3, 0xAE, 0xBB]),
    ("BAR_TEXT", [0xED, 0xF3, 0xFC]),
    ("BAR_TEXT_STRONG", [0xFF, 0xFF, 0xFF]),
    ("BAR_TEXT_MUTED", [0xB8, 0xC4, 0xD2]),
    ("CHIP_TEXT", [0xFF, 0xFF, 0xFF]),
    ("ACTIVE_TITLE_TEXT", [0xFF, 0xFF, 0xFF]),
    ("CONSOLE_BG", [0xF7, 0xF9, 0xFC]),
    ("CONSOLE_TEXT", [0x34, 0x44, 0x56]),
    ("CONSOLE_INPUT", [0x16, 0x25, 0x3A]),
    ("PROMPT", [0x25, 0x39, 0x50]),
    ("PROMPT_OPTION", [0x25, 0x39, 0x50]),
    ("CONSOLE_BORDER", [0xB5, 0xC3, 0xD3]),
    ("CONSOLE_FRAME_BORDER", [0xA9, 0xB8, 0xCB]),
    ("CONSOLE_FOCUS", [0x32, 0x79, 0xDF]),
    ("PANEL_OUTLINE", [0xBF, 0xCB, 0xD9]),
    ("TOOL_CELL_HOVER", [0xD7, 0xE7, 0xFF]),
    ("OSNAP_BG", [0xF4, 0xF7, 0xFB]),
    ("LAYER_HOVER", [0xEE, 0xF4, 0xFC]),
    ("VIEWPORT_BG", [0xAA, 0xB5, 0xC1]),
    ("VIEWPORT_TEXT", [0x20, 0x2B, 0x3A]),
    ("GRID_MINOR", [0x9D, 0xA8, 0xB4]),
    ("GRID_MAJOR", [0x8F, 0x9B, 0xA8]),
    ("AXIS_X", [0xDB, 0x59, 0x63]),
    ("AXIS_Y", [0x68, 0xA5, 0x80]),
    ("AXIS_Z", [0x3A, 0x78, 0xD4]),
    ("WIRE", [0x00, 0x00, 0x00]),
    ("POINT", [0x0D, 0x0D, 0x0D]),
    ("PREVIEW", [0x1A, 0x1A, 0x1A]),
    ("CONTROL_POINT", [0x1A, 0x1A, 0x8C]),
    ("CONTROL_POLYGON", [0x38, 0x38, 0x40]),
    ("SUBOBJECT_PREVIEW", [0x38, 0x3D, 0x45]),
];

pub const DARK_TOKENS: &[(&str, [u8; 3])] = &[
    ("APP_BG", [0x2B, 0x2B, 0x2B]),
    ("BAR_BG", [0x3A, 0x3A, 0x3A]),
    ("STATUS_BG", [0x3A, 0x3A, 0x3A]),
    ("RIBBON_BG", [0x4A, 0x4A, 0x4A]),
    ("RIBBON_HOVER", [0x5A, 0x5A, 0x5A]),
    ("BAR_BORDER", [0x5F, 0x5F, 0x5F]),
    ("BAR_CHIP", [0x4A, 0x4A, 0x4A]),
    ("CONTROL_BG", [0x2F, 0x2F, 0x2F]),
    ("COMMAND_FRAME", [0x24, 0x24, 0x24]),
    ("PANEL_BG", [0x33, 0x33, 0x33]),
    ("PANEL_HEADER_BG", [0x3B, 0x3B, 0x3B]),
    ("RAIL_BG", [0x31, 0x31, 0x31]),
    ("LIST_BG", [0x2F, 0x2F, 0x2F]),
    ("CHIP_BG", [0x44, 0x44, 0x44]),
    ("FIELD_BG", [0x2B, 0x2B, 0x2B]),
    ("MENU_BG", [0x3A, 0x3A, 0x3A]),
    ("TITLE_CHIP_BG", [0x5E, 0x5E, 0x5E]),
    ("VIEWPORT_BORDER", [0x6C, 0x6C, 0x6C]),
    ("BORDER", [0x4B, 0x4B, 0x4B]),
    ("BORDER_STRONG", [0x5E, 0x5E, 0x5E]),
    ("ACCENT", [0x4E, 0xA1, 0xFF]),
    ("ACCENT_DEEP", [0x4E, 0xA1, 0xFF]),
    ("ACCENT_TITLE", [0x6B, 0xB3, 0xFF]),
    ("ACCENT_SOFT", [0x20, 0x32, 0x48]),
    ("RAIL_ACTIVE_TEXT", [0x4E, 0xA1, 0xFF]),
    ("TOOL_HOVER", [0x45, 0x45, 0x45]),
    ("TOOL_ICON", [0x12, 0x5B, 0xF0]),
    ("TEXT", [0xD0, 0xD0, 0xD0]),
    ("TEXT_STRONG", [0xF0, 0xF0, 0xF0]),
    ("TEXT_MUTED", [0xA3, 0xA3, 0xA3]),
    ("TEXT_DISABLED", [0x70, 0x70, 0x70]),
    ("BAR_TEXT", [0xD8, 0xD8, 0xD8]),
    ("BAR_TEXT_STRONG", [0x15, 0x25, 0x3A]),
    ("BAR_TEXT_MUTED", [0xA2, 0xA8, 0xB3]),
    ("CHIP_TEXT", [0xFF, 0xFF, 0xFF]),
    ("ACTIVE_TITLE_TEXT", [0x15, 0x25, 0x3A]),
    ("CONSOLE_BG", [0x26, 0x26, 0x26]),
    ("CONSOLE_TEXT", [0xD9, 0xD9, 0xD9]),
    ("CONSOLE_INPUT", [0xF0, 0xF0, 0xF0]),
    ("PROMPT", [0xE6, 0xE6, 0xE6]),
    ("PROMPT_OPTION", [0xE6, 0xE6, 0xE6]),
    ("CONSOLE_BORDER", [0x51, 0x51, 0x51]),
    ("CONSOLE_FRAME_BORDER", [0x5E, 0x5E, 0x5E]),
    ("CONSOLE_FOCUS", [0x4E, 0xA1, 0xFF]),
    ("PANEL_OUTLINE", [0x4B, 0x4B, 0x4B]),
    ("TOOL_CELL_HOVER", [0x45, 0x45, 0x45]),
    ("OSNAP_BG", [0x30, 0x30, 0x30]),
    ("LAYER_HOVER", [0x3A, 0x3A, 0x3A]),
    ("VIEWPORT_BG", [0x2C, 0x2C, 0x2C]),
    ("VIEWPORT_TEXT", [0xD7, 0xDE, 0xE7]),
    ("GRID_MINOR", [0x3A, 0x3A, 0x3A]),
    ("GRID_MAJOR", [0x51, 0x51, 0x51]),
    ("AXIS_X", [0xC8, 0x3A, 0x3A]),
    ("AXIS_Y", [0x3A, 0xB8, 0x4A]),
    ("AXIS_Z", [0x4A, 0x8F, 0xE8]),
    ("WIRE", [0xC9, 0xD1, 0xDB]),
    ("POINT", [0xE6, 0xEA, 0xF0]),
    ("PREVIEW", [0xFF, 0xFF, 0xFF]),
    ("CONTROL_POINT", [0x73, 0xA6, 0xFF]),
    ("CONTROL_POLYGON", [0x9E, 0xAD, 0xC2]),
    ("SUBOBJECT_PREVIEW", [0xC7, 0xD1, 0xE0]),
];

pub fn palette_tokens(theme: ThemeId) -> &'static [(&'static str, [u8; 3])] {
    match theme {
        ThemeId::Light => LIGHT_TOKENS,
        ThemeId::Dark => DARK_TOKENS,
    }
}

pub fn token_rgb(theme: ThemeId, name: &str) -> Option<[u8; 3]> {
    palette_tokens(theme)
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| *v)
}

fn require_token(theme: ThemeId, name: &str) -> [u8; 3] {
    token_rgb(theme, name).unwrap_or([0, 0, 0])
}

fn rgb_rgba_json(rgb: [u8; 3], alpha: f64) -> Value {
    let c = rgb01(
        f64::from(rgb[0]),
        f64::from(rgb[1]),
        f64::from(rgb[2]),
        alpha,
    );
    json!([c[0], c[1], c[2], c[3]])
}

#[allow(clippy::too_many_arguments)]
fn widget_json(
    theme: ThemeId,
    inner: [u8; 3],
    inner_sel: [u8; 3],
    text: [u8; 3],
    text_sel: [u8; 3],
    outline: Option<[u8; 3]>,
    item: Option<[u8; 3]>,
    roundness: f64,
    inner_alpha: f64,
    outline_alpha: f64,
) -> Value {
    let border = require_token(theme, "BORDER");
    let out = outline.unwrap_or(border);
    let it = item.unwrap_or(text);
    json!({
        "inner": rgb_rgba_json(inner, inner_alpha),
        "inner_sel": rgb_rgba_json(inner_sel, 1.0),
        "outline": rgb_rgba_json(out, outline_alpha),
        "outline_sel": rgb_rgba_json(out, outline_alpha),
        "item": rgb_rgba_json(it, 1.0),
        "text": rgb_rgba_json(text, 1.0),
        "text_sel": rgb_rgba_json(text_sel, 1.0),
        "roundness": roundness,
        "show_shaded": false,
    })
}

/// Complete palettes JSON: `{"light": {token: [r, g, b], ...}, "dark": {...}}`.
pub fn palettes_json() -> Value {
    let mut root = Map::new();
    for theme in [ThemeId::Light, ThemeId::Dark] {
        let mut tbl = Map::new();
        for &(name, rgb) in palette_tokens(theme) {
            tbl.insert(name.to_string(), json!([rgb[0], rgb[1], rgb[2]]));
        }
        root.insert(theme.as_str().to_string(), Value::Object(tbl));
    }
    Value::Object(root)
}

/// `{user_interface widget: {property: value}}` for the requested theme.
pub fn blender_theme_json(theme: ThemeId) -> Value {
    let t = |name: &str| require_token(theme, name);
    let menu_bg = t("MENU_BG");
    let accent = t("ACCENT");
    let accent_deep = t("ACCENT_DEEP");
    let accent_soft = t("ACCENT_SOFT");
    let text = t("TEXT");
    let text_strong = t("TEXT_STRONG");
    let text_muted = t("TEXT_MUTED");
    let bar_bg = t("BAR_BG");
    let bar_text = t("BAR_TEXT");
    let bar_text_strong = t("BAR_TEXT_STRONG");
    let bar_chip = t("BAR_CHIP");
    let bar_border = t("BAR_BORDER");
    let ribbon_bg = t("RIBBON_BG");
    let title_chip_bg = t("TITLE_CHIP_BG");
    let chip_text = t("CHIP_TEXT");
    let chip_bg = t("CHIP_BG");
    let field_bg = t("FIELD_BG");
    let panel_bg = t("PANEL_BG");
    let list_bg = t("LIST_BG");
    let border = t("BORDER");
    let border_strong = t("BORDER_STRONG");

    let mut out = Map::new();
    out.insert(
        "wcol_menu_back".into(),
        widget_json(
            theme,
            menu_bg,
            accent,
            text,
            bar_text_strong,
            Some(border_strong),
            Some(border),
            0.15,
            1.0,
            1.0,
        ),
    );
    out.insert(
        "wcol_menu_item".into(),
        widget_json(
            theme,
            menu_bg,
            accent,
            text,
            bar_text_strong,
            Some(menu_bg),
            None,
            0.2,
            0.0,
            0.0,
        ),
    );
    out.insert(
        "wcol_pulldown".into(),
        widget_json(
            theme,
            bar_bg,
            accent_deep,
            bar_text,
            bar_text_strong,
            Some(bar_bg),
            None,
            0.2,
            0.0,
            0.0,
        ),
    );
    out.insert(
        "wcol_menu".into(),
        widget_json(
            theme,
            title_chip_bg,
            accent,
            chip_text,
            bar_text_strong,
            None,
            None,
            0.3,
            1.0,
            1.0,
        ),
    );
    out.insert(
        "wcol_tool".into(),
        widget_json(
            theme,
            bar_chip,
            accent,
            bar_text,
            bar_text_strong,
            Some(bar_border),
            None,
            0.3,
            1.0,
            1.0,
        ),
    );
    out.insert(
        "wcol_toolbar_item".into(),
        widget_json(
            theme,
            ribbon_bg,
            accent_deep,
            bar_text,
            bar_text_strong,
            Some(ribbon_bg),
            None,
            0.3,
            1.0,
            1.0,
        ),
    );
    for key in ["wcol_regular", "wcol_toggle", "wcol_radio"] {
        out.insert(
            key.into(),
            widget_json(
                theme,
                chip_bg,
                accent,
                text,
                bar_text_strong,
                None,
                None,
                0.3,
                1.0,
                1.0,
            ),
        );
    }
    out.insert(
        "wcol_option".into(),
        widget_json(
            theme,
            chip_bg,
            accent,
            text_muted,
            text,
            None,
            Some(bar_text_strong),
            0.3,
            1.0,
            1.0,
        ),
    );
    out.insert(
        "wcol_text".into(),
        widget_json(
            theme,
            field_bg,
            field_bg,
            text,
            text_strong,
            None,
            None,
            0.3,
            1.0,
            1.0,
        ),
    );
    for key in ["wcol_num", "wcol_numslider"] {
        out.insert(
            key.into(),
            widget_json(
                theme,
                field_bg,
                accent,
                text,
                bar_text_strong,
                None,
                None,
                0.3,
                1.0,
                1.0,
            ),
        );
    }
    out.insert(
        "wcol_box".into(),
        widget_json(
            theme,
            panel_bg,
            panel_bg,
            text,
            text_strong,
            None,
            None,
            0.3,
            1.0,
            1.0,
        ),
    );
    out.insert(
        "wcol_list_item".into(),
        widget_json(
            theme,
            list_bg,
            accent_soft,
            text,
            text_strong,
            None,
            None,
            0.3,
            1.0,
            1.0,
        ),
    );
    out.insert(
        "wcol_tooltip".into(),
        widget_json(
            theme,
            menu_bg,
            menu_bg,
            text,
            text_strong,
            Some(border_strong),
            None,
            0.2,
            1.0,
            1.0,
        ),
    );
    Value::Object(out)
}

/// `{Blender editor theme space: [background_rgb, text_rgb, strong_text_rgb]}`.
pub fn space_colours_json(theme: ThemeId) -> Value {
    let t = |name: &str| require_token(theme, name);
    let triple = |a: [u8; 3], b: [u8; 3], c: [u8; 3]| {
        json!([[a[0], a[1], a[2]], [b[0], b[1], b[2]], [c[0], c[1], c[2]]])
    };
    json!({
        "topbar": triple(t("BAR_BG"), t("BAR_TEXT"), t("BAR_TEXT_STRONG")),
        "info": triple(t("RIBBON_BG"), t("BAR_TEXT"), t("BAR_TEXT_STRONG")),
        "statusbar": triple(t("STATUS_BG"), t("BAR_TEXT"), t("BAR_TEXT_STRONG")),
        "view_3d": triple(t("APP_BG"), t("TEXT"), t("TEXT_STRONG")),
    })
}

/// Complete Blender menu/editor theme write plan for `apply_menu_theme`.
pub fn blender_theme_plan_json(theme: ThemeId) -> Value {
    let t = |name: &str| require_token(theme, name);
    let space_entries = [
        ("topbar", t("BAR_BG"), t("BAR_TEXT"), t("BAR_TEXT_STRONG")),
        ("info", t("RIBBON_BG"), t("BAR_TEXT"), t("BAR_TEXT_STRONG")),
        (
            "statusbar",
            t("STATUS_BG"),
            t("BAR_TEXT"),
            t("BAR_TEXT_STRONG"),
        ),
        ("view_3d", t("APP_BG"), t("TEXT"), t("TEXT_STRONG")),
    ];
    let mut spaces = Map::new();
    for (editor, bg, text, strong) in space_entries {
        let bg01 = rgb_rgba_json(bg, 1.0);
        let text01 = rgb_rgba_json(text, 1.0);
        let strong01 = rgb_rgba_json(strong, 1.0);
        spaces.insert(
            editor.to_string(),
            json!({
                "header": bg01,
                "back": bg01,
                "text": text01,
                "header_text": text01,
                "title": text01,
                "text_hi": strong01,
                "header_text_hi": strong01,
            }),
        );
    }
    let app_bg01 = rgb_rgba_json(t("APP_BG"), 1.0);
    json!({
        "widgets": blender_theme_json(theme),
        "menu_shadow_fac": 0.25,
        "menu_shadow_width": 4,
        "spaces": Value::Object(spaces),
        "editor_border": app_bg01,
        "editor_outline": app_bg01,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_to_linear_matches_iec_61966_2_1_closed_form() {
        // Independent closed-form verification on endpoints, breakpoint neighborhood, and midtones.
        assert_eq!(srgb_to_linear(0.0), 0.0);
        assert!((srgb_to_linear(255.0) - 1.0).abs() < 1e-12);
        // Below breakpoint: 10/255 = 0.03921568627... <= 0.04045 -> linear segment c / 12.92
        let low = 10.0 / 255.0;
        assert!((srgb_to_linear(10.0) - (low / 12.92)).abs() < 1e-12);
        // Above breakpoint: 11/255 = 0.04313725490... > 0.04045 -> gamma segment
        let high = 11.0 / 255.0;
        let expected_high = ((high + 0.055) / 1.055_f64).powf(2.4);
        assert!((srgb_to_linear(11.0) - expected_high).abs() < 1e-12);
        // Documented Blender datapoint: 157 -> ~0.34
        assert!((srgb_to_linear(157.0) - 0.34).abs() < 0.005);
        // Round-trip inverse for all 256 sRGB bytes within 1e-12.
        for byte in 0..=255u8 {
            let lin = srgb_to_linear(f64::from(byte));
            let srgb_back = if lin <= 0.0031308 {
                lin * 12.92
            } else {
                1.055 * lin.powf(1.0 / 2.4) - 0.055
            };
            assert!(
                (srgb_back - f64::from(byte) / 255.0).abs() < 1e-12,
                "round-trip mismatch at byte {byte}"
            );
        }
    }

    #[test]
    fn auto_scale_and_dpi_view_scale_independent_values() {
        // Reference 1080p window -> 1.0
        assert_eq!(auto_scale(1920.0, 1048.0), 1.0);
        // DPI-scaled reference windows (72=1x, 96=4/3x -> 1.35, 144=2x -> 2.0, 192=8/3x -> 2.5 clamped)
        assert_eq!(auto_scale(1920.0, 1048.0), 1.0);
        assert_eq!(auto_scale(1920.0 * 96.0 / 72.0, 1048.0 * 96.0 / 72.0), 1.35);
        assert_eq!(
            auto_scale(1920.0 * 144.0 / 72.0, 1048.0 * 144.0 / 72.0),
            2.0
        );
        assert_eq!(
            auto_scale(1920.0 * 192.0 / 72.0, 1048.0 * 192.0 / 72.0),
            2.5
        );
        // Invalid dimensions fall back to 1.0
        assert_eq!(auto_scale(0.0, 1048.0), 1.0);
        assert_eq!(auto_scale(-50.0, 1048.0), 1.0);
        assert_eq!(auto_scale(f64::NAN, 1048.0), 1.0);

        // blender_view_scale for DPI 72, 96, 144, 192 at target=1.5
        assert_eq!(blender_view_scale(1.5, 1.0 * 72.0 / 72.0, 1.0), 1.5);
        assert_eq!(blender_view_scale(1.5, 1.0 * 96.0 / 72.0, 1.0), 1.125);
        assert_eq!(blender_view_scale(1.5, 1.0 * 144.0 / 72.0, 1.0), 0.75);
        assert_eq!(blender_view_scale(1.5, 1.0 * 192.0 / 72.0, 1.0), 0.5625);
        // Zero/negative DPI factor defaults to 1.0
        assert_eq!(blender_view_scale(1.25, 0.0, 1.0), 1.25);
        assert_eq!(blender_view_scale(1.25, 1.0, 0.0), 1.25);
    }

    #[test]
    fn palettes_have_identical_token_sets_and_grid_blend_rules() {
        assert_eq!(LIGHT_TOKENS.len(), DARK_TOKENS.len());
        for (l, d) in LIGHT_TOKENS.iter().zip(DARK_TOKENS.iter()) {
            assert_eq!(l.0, d.0);
        }
        assert_eq!(
            grid_blend_for_rgb(
                require_token(ThemeId::Light, "GRID_MINOR"),
                require_token(ThemeId::Light, "VIEWPORT_BG"),
            ),
            "MULTIPLY"
        );
        assert_eq!(
            grid_blend_for_rgb(
                require_token(ThemeId::Dark, "GRID_MINOR"),
                require_token(ThemeId::Dark, "VIEWPORT_BG"),
            ),
            "ADDITIVE"
        );
    }
}
