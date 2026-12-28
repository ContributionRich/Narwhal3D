# A4 survey: overlay and layout decisions still computed in Python

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

Base: 6dae8c8e. Scope: what Python still DECIDES (geometry of boxes, hit tests,
what to draw where) for the viewport/window overlays and the shell layout. Painting
itself is already native on Linux (A4 painter rounds 1-4: draw-list ABI 4,
`_paint_inline`, `_publish_window_chrome`); the Python painters now only record.

## 1. What ui_core already owns (exports at 6dae8c8e)

| module | owns |
|---|---|
| `draw_handlers.rs` / `registration.rs` | the ordered draw-handler manifest (A6) and registration |
| `draw_list.rs` | the native painter draw list (ABI 4) |
| `cmdbar.rs`, `completion.rs` | command bar model, completion list |
| `routing.rs`, `keymap_policy.rs`, `modal_ffi.rs` | event routing, keymap policy, modal state |
| `popup.rs`, `editor.rs` | popup/text-editor models |
| `text_metrics.rs`, `glyphs.rs`, `theme.rs` | text layout, glyphs, theme/scale |
| `grid_render.rs` | CPlane grid parameters/coverage (#477) |
| `curve_pass.rs` | curve-pass batching (#387/#441) |
| `transcript.rs`, `content.rs` | AI transcript, authored UI content/menus |
| `layout_algorithm.rs`, `layout_contract.rs` | shell layout contract (internal) |

`pure_core` additionally owns gumball frames/extrude drag mode and point-marker
packing (`pointdisplay.py` is a thin native adapter).

## 2. Draw handlers and who decides their content

From `DRAW_HANDLERS` (ui_core) plus the extra registrations in `ui.py`,
`shell_popup.py`, `ai_settings_popup.py`, `rebuild_popup.py`, `library_panel.py`.

| callback (`narwhal3d/ui.py` line) | stage | Python decision logic left | claimed by |
|---|---|---|---|
| `draw_command_bar` (2158), `draw_left_band` (9021) | PIXEL | band layout, prompt/option boxes | #571 console layout (cmdbar.rs exists) |
| `draw_right_band` (3282) | PIXEL | right-dock tab strip, Display/Properties panel boxes, `right_tab_at`, `display_panel_hit`, `properties_details_button_at` | Layers only (#584); Library (#582); AI (#583); Bug Report (#587) |
| `draw_viewport_label` (2562), `draw_viewport_tabs` (2794) | PIXEL | title/arrow/corner rects, tab hit | #490 |
| `draw_completion_overlay` (1826) | PIXEL | `completion_overlay_at` placement | partly completion.rs; #571 |
| `draw_sidebar_tooltip_overlay` (8634), `draw_sidebar_flyout_overlay` (8957), `_draw_window_chrome` (8498) | PIXEL | sidebar grid cells, flyout popup layout, tooltip boxes, sidebar/flyout hit tests | **unclaimed** |
| `draw_cplane_grid` (4315) | VIEW | only visibility (`grid_shown_in`) | done (#477) |
| `draw_rendered_pictures` (19166), `draw_picture_ghost` (19011) | VIEW | picture quad placement | unclaimed |
| `draw_command_preview` (19428) | VIEW | preview batch selection | unclaimed |
| `draw_curves` (4913) | VIEW | defer/selection filtering around curve_pass | mostly native |
| `draw_ground_shadow` (4178) | VIEW | visibility test, batch key | partly native (`ground_shadow`) |
| `draw_snap_marker` (16404) | PIXEL | projected box corners + label offset | unclaimed |
| `draw_point_markers` (17861) | PIXEL | which objects/points shown | packing native (`pointdisplay`) |
| `draw_gumball` (24889) | VIEW | `gumball.build` handle geometry, `gumball_solid_triangles` back-face/shade, `gumball.pick`/`_gumball_hit` | unclaimed (#572 only adds the orbit pivot) |
| `_print_dialog_layout` (19707) | PIXEL | print dialog boxes | unclaimed |
| `shell_popup`, `ai_settings_popup`, `workspace_overlay` | PIXEL | popup layouts | AI panel #583; settings popup ported gate 36 |

Layout/hit-test functions outside `ui.py`:

* `toolbars.py`: `tab_row_boxes`, `hit_tab_row`, `category_boxes`, `scroll_cells`,
  `category_scroll_layout`, `context_scroll_layout`, `context_grid`,
  `scroll_indicator`, `context_scroll_action_at` -> **#459**. Still unclaimed:
  `tooltip_box_at`, `sidebar_tooltip_layout`, `flyout_popup_layout`, `hit_flyout`,
  `sidebar_columns`, `sidebar_grid_x`, `sidebar_rows`, `sidebar_height`,
  `sidebar_cells`, `sidebar_flyout_box`, `sidebar_action_at`, `hit_sidebar`.
* `views.py`: title/arrow/corner/tab/Osnap rects -> **#490**; view math -> **#445**.
* `statusbar.py` -> **#442**. `navigate.py` -> **#445**.
* `gumball.py`: widget geometry `build`/`build_cached`, `_cone`/`_cube`/`_sphere`/
  `_arrow`/`_rotate_arc`/`_plane_handle`/`_menu_ball`, `plane_visible`,
  `axis_faces_viewer`, `pick`/`pick_scored`, drag maths (`move_distance`,
  `rotate_angle`, `scale_factor`, ...) -> unclaimed.
* Selection drag rect / trim drag -> **#581**. Orbit pivot -> **#572**.

## 3. Deliberately outside this survey

Viewport splitting, the layout state machine, `_build_viewports_gui` and
`setup_layout` (ui.py 1322) are outside this survey. Not surveyed
for porting and not touched.

## 4. Remaining unclaimed pieces, ordered by how much they block Rust-only UI

1. **Left tool palette: sidebar grid, flyout popup, tooltip boxes and their hit
   tests** (`toolbars.py` sidebar_* / flyout / tooltip; `ui.py` `sidebar_action_at`,
   `sidebar_button_at`, `sidebar_flyout_action_at`). Every new command surfaces here;
   a Rust-only feature cannot place or hit-test its own button while this is
   Python. Small and pure. **Ported in step 2 of this branch.**
2. **Gumball widget geometry, shading and picking** (`gumball.build*`,
   `gumball_solid_triangles`, `gumball.pick*`, `_gumball_hit`). The largest
   remaining POST_VIEW decision; every Rust transform-tool feature needs it.
   Coordinate with #572 (touches `gumball.py`).
3. **Right-dock residue**: tab strip and Display/Properties panels
   (`right_tab_at`, `display_panel_hit`, `properties_details_button_at`, the parts
   of `draw_right_band` not covered by #582/#583/#584/#587).
4. **Snap marker and point-marker selection** (`draw_snap_marker` box/label
   geometry; which points `draw_point_markers` shows). Packing is already native.
5. **POST_VIEW world passes**: command preview batching, pictures and picture
   ghost placement, ground-shadow visibility.
6. **Print dialog layout** (`_print_dialog_layout`) and the AI settings popup
   layout (`ai_settings_popup.py`), `shell_popup.py`. **Print dialog geometry
   (layout, open list, hit test, notes box, page sheet, preview polylines, text
   width) ported in gate 33 (`ui_print_dialog.rs`, print-dialog ABI 1). AI settings
   popup layout, open list, hit test, list keys, Tab order and scroll ported in gate 36
   (`ui_ai_settings_popup.rs`, AI-settings-popup ABI 1). `shell_popup.py` was
   measured in gate 36: its layout, hit test, keys and scroll are already native
   (`popup.rs`). Gate 37: its paint is native too: Rust encodes the open popup as one
   Draw-list ABI 4 list (`narwhal_popup_draw_list`) published to painter window layer 3;
   Python keeps event routing, BLF shortcut measurement and the non-painter host path.
   Item done.**
7. **Left band / command bar drawing residue** after #571 lands.
