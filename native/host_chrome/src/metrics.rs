//! Chrome metrics in logical pixels (multiplied by the UI scale at layout time).
//!
//! MEASURED = copied from the current app's single source (file named per constant);
//! OURS = no measured value exists for the native host yet (the Blender host drew these
//! with Blender's own widgets), chosen here and flagged.

// narwhal3d/design.py
pub const MENUBAR_H: f64 = 26.0; // MEASURED design.MENUBAR_H
pub const BRAND_ICON_PX: f64 = 16.0; // MEASURED 16 px mark at scale 1, 21 at 1.3, centred
pub const BRAND_ICON_X: f64 = 6.0; // MEASURED left edge 6 px at scale 1
pub const BRAND_ADVANCE: f64 = 20.0; // MEASURED "File" 20 px further right with the mark
pub const CATEGORY_H: f64 = 78.0; // MEASURED design.CATEGORY_H
pub const CATEGORY_BUTTON_W: f64 = 80.0; // MEASURED design.CATEGORY_BUTTON_W
                                         // OURS (#1815): the compact layout preset's category strip -- icons only, the name
                                         // in a hover tooltip -- and its narrower buttons.
pub const COMPACT_CATEGORY_H: f64 = 44.0;
pub const COMPACT_CATEGORY_BUTTON_W: f64 = 46.0;
pub const CATEGORY_TIP_GAP: f64 = 4.0; // OURS gap between a button and its name tooltip
pub const CATEGORY_GAP: f64 = 3.0; // MEASURED design.CATEGORY_GAP
pub const CATEGORY_PAD_X: f64 = 7.0; // MEASURED design.CATEGORY_PAD_X
pub const CATEGORY_WHEEL_STEP: f64 = 83.0; // MEASURED ui.py `_fpx(83)` per wheel notch
pub const COMMAND_BOX_H: f64 = 65.0; // MEASURED design.COMMAND_BOX_H
pub const COMMAND_MARGIN: f64 = 5.0; // MEASURED design.COMMAND_MARGIN
pub const CHIP_RADIUS: f64 = 4.0; // MEASURED design.CHIP_RADIUS

// MEASURED today's app at 1920 x 1048 and 2560 x 1348 (scale 1 and 1.3): the left
// panel's card ends at 124 x scale (design.LEFT_PANEL_W is 126, but Blender's area edge
// takes 2 px of it), and it starts LEFT_CARD_X physical px in from the window's edge.
pub const LEFT_PANEL_W: f64 = 124.0;
pub const LEFT_CARD_X: f64 = 3.0; // MEASURED physical px, every scale

// MEASURED: the status bar's dark band is STATUS_H - STATUS_TRIM tall (Blender's area
// edge takes 2 physical px of design.STATUS_H at every scale).
pub const STATUS_TRIM: f64 = 2.0;
// MEASURED: the side panels and viewport panes stop BODY_GAP_BOTTOM physical px above
// the status bar, and start BODY_GAP_TOP physical px under the console box (its bottom
// edge row included), at every scale.
pub const BODY_GAP_BOTTOM: f64 = 3.0;
pub const BODY_GAP_TOP: f64 = 6.0;
pub const TOOL_CELL: f64 = 35.0; // MEASURED design.TOOL_CELL
pub const TOOL_GAP: f64 = 3.0; // MEASURED design.TOOL_GAP
pub const RIGHT_RAIL_W: f64 = 72.0; // MEASURED design.RIGHT_RAIL_W
pub const RIGHT_PANEL_W: f64 = 208.0; // MEASURED design.RIGHT_PANEL_W
pub const STATUS_H: f64 = 37.0; // MEASURED design.STATUS_H

// narwhal3d/ui.py _draw_toolbar_tab_row / left panel
pub const CATEGORY_INSET: f64 = 5.0; // MEASURED ui.py `pad = _fpx(5.0)`
pub const CATEGORY_ICON_TOP: f64 = 10.0; // MEASURED `icon_top = y1 - _fpx(10)`
pub const CATEGORY_LABEL_BASE: f64 = 8.0; // MEASURED `y0 + _fpx(8)`
pub const TOOL_PAD: f64 = 4.0; // MEASURED left panel `gap = _fpx(4.0)` (grid pad)
pub const HEADER_TEXT_X: f64 = 10.0; // MEASURED `_draw_text(_fpx(10), ... + _fpx(10)`
pub const HEADER_TEXT_FONT: f64 = 12.0; // MEASURED `_fpx(12)`

// narwhal3d/toolbars.py
pub const CATEGORY_ICON: f64 = 26.0; // MEASURED toolbars.CATEGORY_ICON
pub const CATEGORY_LABEL_FONT: f64 = 11.0; // MEASURED toolbars.CATEGORY_LABEL_FONT
pub const CONTEXT_HEADER_H: f64 = 30.0; // MEASURED toolbars.CONTEXT_HEADER_H
pub const SIDEBAR_ICON: f64 = 24.0; // MEASURED toolbars.SIDEBAR_ICON
pub const SIDEBAR_MARK: f64 = 5.0; // MEASURED toolbars.SIDEBAR_MARK

// narwhal3d/rightpanel.py
pub const TAB_PITCH: f64 = 63.0; // MEASURED rightpanel.TAB_PITCH
pub const TAB_ICON: f64 = 20.0; // MEASURED rightpanel.TAB_ICON
pub const TAB_LABEL_FONT: f64 = 11.0; // MEASURED rightpanel.TAB_LABEL_FONT
pub const TAB_LABEL_INSET: f64 = 6.0; // MEASURED rightpanel.TAB_LABEL_INSET
pub const PANEL_TITLE_H: f64 = 34.0; // MEASURED rightpanel.PANEL_TITLE_H
pub const GLYPH: f64 = 12.0; // MEASURED ui.py layers panel `glyph = _fpx(12.0)`
pub const SWATCH_HALF: f64 = 6.0; // MEASURED layers panel `half = min(_fpx(6.0), ...)`

// OURS: the Blender host drew these with Blender's menu widgets.
pub const MENU_TITLE_PAD_X: f64 = 7.5; // MEASURED ~21 px between title texts at scale 1.3
pub const MENU_FONT: f64 = 11.0; // DERIVED Blender header pulldown text (11 pt); MEASURED widths at 1.3
                                 // MEASURED today's dropdowns (mouse_qa menus_click, 100 % scale, panel border at
                                 // x=25 y=22): rows 20 px apart, separators 7 px, the first baseline 18 px below the top
                                 // border, the last 9 px above the bottom one, hover highlight 1 px inside each row, labels 32 px in from the border, the
                                 // shortcut's right edge 13 px in from the right border, width = widest row + 65 px.
pub const MENU_ROW_H: f64 = 20.0; // MEASURED
/// A dropdown row's height at scale `s`: Blender's `UI_UNIT_Y` ([`blender_unit`]).
/// MEASURED today at scale 1.3 (2560x1348 menus): rows 25 px apart, not 26.
pub fn menu_row_h(s: f64) -> f64 {
    blender_unit(s)
}
pub const MENU_SEP_H: f64 = 7.0; // MEASURED
pub const MENU_PAD_TOP: f64 = 4.0; // MEASURED (with MENU_TEXT_BASE)
pub const MENU_PAD_BOTTOM: f64 = 4.0; // MEASURED (with MENU_TEXT_BASE)
pub const MENU_TEXT_BASE: f64 = 6.0; // MEASURED baseline above a row's bottom
pub const MENU_TEXT_X: f64 = 32.0; // MEASURED label x from the panel's left edge
pub const MENU_RIGHT_ROOM: f64 = 33.0; // MEASURED width - widest row - MENU_TEXT_X
pub const MENU_ACCEL_RIGHT: f64 = 13.0; // MEASURED shortcut right edge from panel right
pub const MENU_ACCEL_GAP: f64 = 20.0; // OURS min gap between a label and its shortcut
pub const MENU_TITLE_INSET_X: f64 = 2.0; // MEASURED title highlight inset (left)
pub const MENU_TITLE_INSET_TOP: f64 = 4.0; // MEASURED title highlight y 4..21 in a 25 px bar
pub const MENU_TITLE_INSET_BOTTOM: f64 = 4.0; // MEASURED (above the bar's 1 px bottom border)
pub const MENU_OVERLAP: f64 = 3.0; // MEASURED the panel overlaps the bar's last 3 px
pub const TEXT_BASE: f64 = 7.0; // OURS baseline above a row's bottom for 12 px text
pub const PROPS_ROW_H: f64 = 26.0; // OURS (layers ROW_H)
pub const PROPS_LABEL_W: f64 = 84.0; // OURS
pub const SIDEBAR_PAD: f64 = 2.0; // MEASURED toolbars.SIDEBAR_PAD

// narwhal3d/design.py console + ui.py `_cmdbar_theme` (ui_core cmdbar_paint)
pub const RADIUS: f64 = 6.0; // MEASURED design.RADIUS (console box corner)
pub const PROMPT_FONT: f64 = 13.0; // MEASURED design.PROMPT_FONT (= `font_size` _fpx(13))
pub const CONSOLE_INPUT_FONT: f64 = 14.0; // MEASURED design.CONSOLE_INPUT_FONT
pub const CONSOLE_LINE_H: f64 = 16.0; // MEASURED cmdbar.LINE_H (scaled by uiscale)
pub const CATEGORY_SEP_X0: f64 = 0.5; // MEASURED `sep_x0 = _fpx(0.5)`
pub const CATEGORY_SEP_X1: f64 = 1.5; // MEASURED `sep_x1 = _fpx(1.5)`
pub const CATEGORY_SEP_INSET: f64 = 8.0; // MEASURED `inset8 = _fpx(8)`
pub const CATEGORY_SEP_ALPHA: f64 = 0.6; // MEASURED `bar_border_soft = rgb(BAR_BORDER, 0.6)`

// Status bar: today's Blender header row (narwhal3d/ui.py `_draw_narwhal_statusbar`).
pub const COORDINATE_SLOT_W: f64 = 242.0; // MEASURED design.COORDINATE_SLOT_W
/// DERIVED Blender `U.widget_unit = round(18 x scale) + 2 x pixelsize` (pixelsize =
/// max(1, floor(scale))): one `ui_units_x` in physical px. MEASURED 25 px at scale 1.3.
pub fn blender_unit(scale: f64) -> f64 {
    (18.0 * scale).round() + 2.0 * scale.floor().max(1.0)
}
pub const STATUS_CELL_GAP: f64 = 8.0; // DERIVED Blender buttonspacex; MEASURED 10 px at 1.3
pub const STATUS_PAD_X: f64 = 3.0; // MEASURED first cell at x=4 (chip outline at 5) at scale 1.3
pub const STATUS_CHIP_TOP: f64 = 8.0; // MEASURED 10 px from the band top at 1.3
pub const STATUS_CHIP_SCALE_Y: f64 = 0.9; // MEASURED ui.py `row.scale_y = 0.9` (22 px at 1.3)
pub const STATUS_CHIP_RADIUS: f64 = 2.5; // MEASURED ~3 px corner at 1.3
pub const STATUS_FONT: f64 = 11.0; // DERIVED Blender widget text 11 pt
pub const STATUS_TEXT_PAD: f64 = 4.0; // OURS label/menu text inset
pub const STATUS_ARROW_HALF: f64 = 3.0; // OURS menu arrow half width
pub const STATUS_INACTIVE_ALPHA: f64 = 0.5; // MEASURED inactive outline = 50% blend
pub const STATUS_EMBOSS_ALPHA: f64 = 0.15; // MEASURED 1 px #2d3846 under a chip on #354252

// Left panel (narwhal3d/ui.py `_draw_left_sidebar`, `_tool_scroll_event`)
pub const TOOL_WHEEL_STEP: f64 = 114.0; // MEASURED `_fpx(38) * 3` per wheel notch
pub const HEADER_CHEVRON_X: f64 = 12.0; // MEASURED chevron centre `region.width - _fpx(12)`
pub const HEADER_CHEVRON_HALF: f64 = 4.0; // MEASURED `half = _fpx(4.0)`
pub const SCROLL_W: f64 = 6.0; // MEASURED `tbar.scroll_indicator(..., _fpx(6), _fpx(2), _fpx(24))`
pub const SCROLL_INSET: f64 = 2.0; // MEASURED
pub const SCROLL_MIN: f64 = 24.0; // MEASURED
pub const SCROLL_RADIUS: f64 = 3.0; // MEASURED `_draw_round_rect(..., _fpx(3), ...)`

// Viewport title chips (narwhal3d/design.py + views.py)
pub const TITLE_CHIP_INSET: f64 = 6.0; // MEASURED design.TITLE_CHIP_INSET
pub const TITLE_CHIP_PAD_X: f64 = 10.0; // MEASURED design.TITLE_CHIP_PAD_X
pub const TITLE_CHIP_PAD_Y: f64 = 6.0; // MEASURED design.TITLE_CHIP_PAD_Y
pub const TITLE_FONT: f64 = 13.0; // MEASURED ui.py pane title `_fpx(13)` (see VIEW_TITLE_FONT)
pub const VIEWPORT_BORDER_W: f64 = 2.0; // MEASURED design.VIEWPORT_BORDER_W
pub const CAP_HEIGHT: f64 = 0.727; // DERIVED Inter cap height / em (blf.dimensions height of a title)
pub const DESCENDER: f64 = 0.2; // DERIVED today's title chips: "Top" 24 px vs "Front" 21 px at scale 1, 31 vs 28 at 1.3

// Today's Osnap panel under the left tool grid (MEASURED fresh captures at scale 1:
// header 24 px with a 1 px top line, rows 20 px from 34 px below the panel top,
// 13 px boxes at x 9, labels at x 27).
pub const OSNAP_HEADER_H: f64 = 24.0;
pub const OSNAP_ROW_H: f64 = 20.0;
pub const OSNAP_FIRST_Y: f64 = 5.0; // row band starts 5 px under the header
pub const OSNAP_PAD_BOTTOM: f64 = 11.0;
pub const OSNAP_CHECK: f64 = 13.0;
pub const OSNAP_CHECK_X: f64 = 8.0;
pub const OSNAP_LABEL_X: f64 = 27.0;
pub const OSNAP_TEXT_X: f64 = 10.0;
pub const OSNAP_FONT: f64 = 12.0;
pub const OSNAP_MAX_FRAC: f64 = 0.6; // OURS: the tool grid keeps 40 %
                                     // Linked flyout toolbars and toolbar hover cards (MEASURED narwhal3d/toolbars.py).
pub const SIDEBAR_FLYOUT_HOT: f64 = 12.0; // toolbars.SIDEBAR_FLYOUT_HOT
pub const FLYOUT_COLUMNS: i64 = 5; // toolbars.FLYOUT_COLUMNS
pub const FLYOUT_CELL: f64 = 32.0; // toolbars.FLYOUT_CELL
pub const FLYOUT_ICON: f64 = 22.0; // toolbars.FLYOUT_ICON
pub const FLYOUT_GAP: f64 = 2.0; // toolbars.FLYOUT_GAP
pub const FLYOUT_MARGIN: f64 = 4.0; // toolbars.FLYOUT_MARGIN
pub const FLYOUT_TITLE_H: f64 = 14.0; // toolbars.FLYOUT_TITLE_H
pub const FLYOUT_TIP_W: f64 = 230.0; // ui._draw_flyout_tooltip width
pub const FLYOUT_TIP_GAP: f64 = 8.0; // ui._draw_flyout_tooltip offset from the panel
pub const TIP_PAD: f64 = 5.0; // toolbars.SIDEBAR_TOOLTIP_PAD
pub const TIP_LINE: f64 = 14.0; // toolbars.SIDEBAR_TOOLTIP_LINE
pub const TIP_FONT_SMALL: f64 = 11.0; // toolbars.SIDEBAR_TOOLTIP_FONT
pub const TIP_FONT: f64 = 12.0; // ui.sidebar_tooltip_layout `_fpx(12)`
pub const TIP_TEXT_X: f64 = 9.0; // ui.draw_sidebar_tooltip_overlay `_fpx(9)`
pub const TIP_TEXT_TOP: f64 = 5.0; // `_fpx(5)` below the box top
pub const TIP_LINE_H: f64 = 15.6; // `_fpx(15.6)` per line
