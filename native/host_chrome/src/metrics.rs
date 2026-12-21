//! Chrome metrics in logical pixels (multiplied by the UI scale at layout time).
//!
//! MEASURED = copied from the current app's single source (file named per constant);
//! OURS = no measured value exists for the native host yet (the Blender host drew these
//! with Blender's own widgets), chosen here and flagged.

// narwhal3d/design.py
pub const MENUBAR_H: f64 = 26.0; // MEASURED design.MENUBAR_H
pub const CATEGORY_H: f64 = 78.0; // MEASURED design.CATEGORY_H
pub const CATEGORY_BUTTON_W: f64 = 80.0; // MEASURED design.CATEGORY_BUTTON_W
pub const CATEGORY_GAP: f64 = 3.0; // MEASURED design.CATEGORY_GAP
pub const CATEGORY_PAD_X: f64 = 7.0; // MEASURED design.CATEGORY_PAD_X
pub const CATEGORY_WHEEL_STEP: f64 = 83.0; // MEASURED ui.py `_fpx(83)` per wheel notch
pub const COMMAND_BOX_H: f64 = 65.0; // MEASURED design.COMMAND_BOX_H
pub const COMMAND_MARGIN: f64 = 5.0; // MEASURED design.COMMAND_MARGIN
pub const CHIP_RADIUS: f64 = 4.0; // MEASURED design.CHIP_RADIUS
pub const LEFT_PANEL_W: f64 = 126.0; // MEASURED design.LEFT_PANEL_W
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
pub const MENU_TITLE_PAD_X: f64 = 9.0; // OURS
pub const MENU_FONT: f64 = 12.0; // OURS (toolbars.TAB_FONT_SIZE)
pub const MENU_ROW_H: f64 = 22.0; // OURS
pub const MENU_SEP_H: f64 = 7.0; // OURS
pub const MENU_PAD_X: f64 = 12.0; // OURS
pub const MENU_ARROW_W: f64 = 18.0; // OURS
pub const MENU_MIN_W: f64 = 160.0; // OURS
pub const MENU_PAD_Y: f64 = 4.0; // OURS
pub const TEXT_BASE: f64 = 7.0; // OURS baseline above a row's bottom for 12 px text
pub const PROPS_ROW_H: f64 = 26.0; // OURS (layers ROW_H)
pub const PROPS_LABEL_W: f64 = 84.0; // OURS
pub const SIDEBAR_PAD: f64 = 2.0; // MEASURED toolbars.SIDEBAR_PAD
