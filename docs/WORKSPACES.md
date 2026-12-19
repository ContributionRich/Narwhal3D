# Workspaces, docking, palette and Hi-DPI

Status: layout document and docking geometry implemented
(`native/ui_core/src/workspace_layout.rs`); real window/area movement, the
palette widget and the Settings UI are follow-ups.

## Goals

- Named, shareable workspaces: panels, toolbars, viewport arrangement and the
  active keymap id, saved as a file, importable and exportable, resettable.
- Docking with snapping: panels dock, tab, float and snap to edges and to each
  other; placements persist per workspace.
- A searchable tool palette over the full command registry, showing aliases and
  the current binding, running on Enter.
- Hi-DPI and mixed monitors as a launch requirement, not a cleanup.

## Non-goals

- Multi-window workspaces or saved camera bookmarks.
- Theme/colour in the workspace document (the theme stays an application
  preference).
- A second fuzzy-search implementation.

## Existing issue homes (no duplicates opened)

| Issue | Scope |
|---|---|
| #1134 | Native host blocker: dock panels (Display, Library, Report, AI) and dialogs |
| #212 | Rust shell layout and shared draw/hit-test snapshots |
| #373 | Right dock tab strip, Display panel and Properties rows |
| #548 | Native painter test: display scales other than the recorded one |
| #14 | Roadmap: complete UI and accessibility |
| #1135 | Native host blocker: mouse and keyboard input |

## Layout document

`native/ui_core/src/workspace_layout.rs`:

- `WorkspaceLayout { version, name, viewports, active_keymap, panels, toolbars }`
- `PanelPlacement { id, dock, order, tab_group, floating, visible }` - panels in
  the same `tab_group` are tabbed; `order` sorts within the group.
- `DockArea { Left, Right, Bottom, Top, Floating }`.
- `ToolbarPlacement { id, tab, order, visible }`.
- `ViewportLayout { One, Two, Four }`.
- `Rect` in logical pixels.
- `from_json`, `to_json`, `validate`, `docked(dock)`, `reset`,
  `default_layout`.

Example:

```json
{
  "version": 1,
  "name": "Default",
  "viewports": "four",
  "active_keymap": "narwhal-default",
  "panels": [
    {
      "id": "display",
      "dock": "right",
      "order": 0,
      "tab_group": 0,
      "floating": null,
      "visible": true
    }
  ],
  "toolbars": [
    { "id": "standard", "tab": "Standard", "order": 0, "visible": true }
  ]
}
```

The parser is strict: unknown fields, wrong types, an unsupported version,
duplicate ids, order conflicts, invalid rectangles and a floating panel without
a rectangle are named errors. `active_keymap` is an id into the keymap document
from `docs/KEYBOARD_CUSTOMIZATION.md`; the two files stay separate so a keymap
can be shared between workspaces.

## Docking geometry

- `snap_rect(rect, candidates, threshold)`: each edge snaps independently to
  the nearest candidate edge within the threshold, preserving size. Used for
  panel-to-panel and panel-to-edge snapping.
- `dock_target(rect, viewport, threshold)`: the dragged rectangle's center
  within the threshold of a viewport edge selects Left, Right, Top or Bottom;
  otherwise it floats. Nearest edge wins, with a fixed tie order.

Both are pure and fully unit-tested; the host only draws the preview and moves
real areas.

## Hi-DPI policy

- A workspace stores **logical pixels** only. It never stores a scale factor.
- The host asks the windowing system for the scale of the monitor under the
  window and multiplies when placing floating windows and drawing.
- Dragging between monitors with different scale factors re-queries the scale;
  the logical layout does not change, so the workspace looks the same.
- Icons are vector/SVG where available (`artwork/icons`), raster otherwise at
  the highest required scale.

### Manual test matrix (required before release)

| Platform | 100% | 150% | 200% | Mixed monitors |
|---|---|---|---|---|
| Windows | required | required | required | drag float across, re-dock |
| macOS | required | - (no OS scale step) | - | Retina + external 1x |
| Linux (Wayland) | required | required | required | per-output scale |
| Linux (X11) | required | required | required | per-output scale |

For each cell: open the default workspace, float one panel, drag it across the
boundary, re-dock it, save the workspace, reopen it, and confirm the panel is
back in the same logical place with crisp icons.

## Palette and search

The fuzzy matcher already exists as the single implementation:
`native/pure_core/src/command_search.rs` (case-folded prefix ranking and fuzzy
positions, used by the command line). The palette reuses it over the same
registry instead of adding another matcher. Its row shows the command name, the
active keymap chord (from `user_keymap`), and any alias from `alias_table`.
Enter runs the command; the palette is a view over the registry, not a second
one. Performance is measured on the full registry before release.

## Tests

`cargo +1.95.0 test --manifest-path native/ui_core/Cargo.toml --locked --lib workspace_layout`
runs 19 tests: default round-trip, stable exported JSON, structural/panel parse
errors, duplicate and order validation, id/rect limits, logical-pixel storage,
snapping, docking targets, dock ordering, reset, enum round-trips, and the
dock-region layout (default, top/bottom, hidden panels, clamping to the minimum
viewport, tiny areas and invalid inputs).

Not runnable here: real window moves, palette interaction, Settings UI, and the
Hi-DPI matrix above (Linux/Windows hosts). They remain required before release.

## Follow-ups

1. C ABI export and Python ctypes adapter for the layout document.
2. Host area/window movement and drag preview.
3. Palette widget over `command_search`.
4. Settings > Workspaces UI (save, load, import, export, reset).
5. Hi-DPI test matrix execution on real hardware.
