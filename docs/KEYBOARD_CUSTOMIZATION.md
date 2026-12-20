# Keyboard shortcut customization

Status: native data model implemented (`native/ui_core/src/user_keymap.rs`); the
Settings > Keyboard UI, the C ABI export and host keymap application are follow-ups.

## Goals

- Every command in the same registry the command line uses can get a user shortcut.
- Keymaps are plain data: versioned JSON, importable and exportable, stored in the
  user config directory.
- Built-in presets: Narwhal Default, Classic CAD and Blender-friendly.
- Context-aware: the same chord can mean different things in the viewport, during
  an active command, or globally.
- Cross-platform by construction: abstract modifiers, physical key positions and
  platform-correct glyphs.

## Non-goals (this slice)

- Mouse bindings, radial menus, or macro recording.
- Overriding Blender's own keymap items outside the application's registration.
- Per-workspace keymaps (that is the Workspaces workstream; the workspace document
  will embed a keymap id).

## Existing issue homes (no duplicates opened)

| Issue | Scope |
|---|---|
| #366 (closed) | Rust keymap claim/competition policy, already in `keymap_policy.rs` |
| #1135 | Native host blocker: mouse and keyboard, including shortcuts |
| #373 | Right dock tab strip and panels (where a Settings panel would live) |
| #212 | Rust shell layout and shared draw/hit-test snapshots |

Searches for `keymap`, `shortcut`, `hotkey`, `key binding`, `customize key` and
`keyboard` across open and closed issues and pull requests found no customization
issue; this document is the design for that gap.

## Data model

`native/ui_core/src/user_keymap.rs`:

- `Modifiers { primary, ctrl, alt, shift, meta }` - `primary` is Ctrl on
  Windows/Linux and Cmd on macOS. `ctrl` is the literal Control key (on macOS
  that differs from `primary`). `meta` is Cmd on macOS, Windows/Super elsewhere.
- `KeyCode` - a *physical* key position: `Letter`, `Digit`, `Function`,
  `Numpad`, `Punctuation`, `Named` (Enter, Delete, arrows, ...). The position that
  prints `A` on QWERTY is `KeyA`; on AZERTY it prints `Q` but binds the same
  physical key. Display labels default to the US layout until the host supplies a
  layout mapping.
- `KeyChord { modifiers, key }` - parsed from text (`Shift+D`,
  `Primary+Alt+Z`, `Numpad7`), round-tripped through `text()`, resolved per
  platform with `resolve(platform)`, and displayed with `display(platform)`.
- `Context { Global, Viewport, ActiveCommand }` - resolution order is
  ActiveCommand > Viewport > Global.
- `Binding { context, chord, command, arguments }`.
- `KeymapDocument { version, name, base, bindings }` - strict JSON:
  `from_json`, `to_json`, `validate(catalog)`, `conflicts(platform)`,
  `conflicts_for`, `unassigned(catalog)`, `conflicting_commands(platform)`.
- `Preset { NarwhalDefault, Classic, BlenderLike }` with `document()`.

Document shape:

```json
{
  "version": 1,
  "name": "My keys",
  "base": "blender-like",
  "bindings": [
    {
      "context": "viewport",
      "chord": "Shift+KeyD",
      "command": "Copy",
      "arguments": null
    }
  ]
}
```

Unknown fields, wrong types, unsupported versions and malformed chords are
named errors (`KeymapError`), never silently ignored. `validate` takes the live
command registry as a catalog so a binding to a command that no longer exists is
reported with its name.

## Command-line rule

Unmodified printable keys always belong to the command line. The recorder
therefore refuses a printable key without a modifier (`BarePrintableKey`) and
explains: add Ctrl, Alt, Shift or Cmd, or pick a function/special key. Function
keys, numpad keys and named special keys (Delete, arrows, ...) may be bound bare.

Shift+letter is accepted because Shift is an explicit modifier, but in the
command-line context printable input still wins: custom shortcuts are active in
the Viewport and Active-command scopes, not while the user is typing.

## Platform mapping

| Abstract | macOS | Windows | Linux |
|---|---|---|---|
| `Primary` | Cmd (⌘) | Ctrl | Ctrl |
| `Ctrl` | Control (⌃) | Ctrl | Ctrl |
| `Alt` | Option (⌥) | Alt | Alt |
| `Shift` | Shift (⇧) | Shift | Shift |
| `Meta` | Cmd (⌘) | Windows key | Super |

Display order follows the macOS HIG (`⌃⌥⇧⌘`) on macOS and
`Ctrl+Alt+Shift+Meta` elsewhere. Conflicts are computed per platform, because
`Primary+X` and `Ctrl+X` collide on Windows but not on macOS.

`os_reserved(chord, platform)` flags a small documented set of system chords
(Cmd+Tab, Cmd+Space, Cmd+H/M, Alt+F4, Ctrl+Alt+Delete, ...). It is advisory: the
recorder shows the reason and lets the user decide, except where the platform
cannot deliver the key at all. Cmd+Q for Exit is the platform Quit convention
and stays in the default preset.

## Presets

| Preset | Character |
|---|---|
| Narwhal Default | The current application shortcuts, expressed abstractly |
| Classic CAD | Function-key drafting cluster plus Ctrl chords |
| Blender-friendly | Blender's chords wherever the command line allows |

### Blender-friendly mapping (verified against docs.blender.org)

Verified on 2026-12-19 from the [Default Keymap](https://docs.blender.org/manual/en/latest/interface/keymap/blender_default.html)
and the operator pages linked below.

| Blender chord | Blender action | Narwhal command | Narwhal chord | Why it differs |
|---|---|---|---|---|
| G | Move ([Move](https://docs.blender.org/manual/en/latest/scene_layout/object/editing/transform/move.html)) | Move | Alt+G | Bare printable keys belong to the command line |
| R | Rotate ([Rotate](https://docs.blender.org/manual/en/latest/scene_layout/object/editing/transform/rotate.html)) | Rotate | Alt+R | Same |
| S | Scale ([Scale](https://docs.blender.org/manual/en/latest/scene_layout/object/editing/transform/scale.html)) | Scale | Alt+S | Same |
| Shift+D | Duplicate ([Duplicate](https://docs.blender.org/manual/en/latest/scene_layout/object/editing/duplicate.html)) | Copy | Shift+D | None |
| X / Delete | Delete ([Delete](https://docs.blender.org/manual/en/latest/scene_layout/object/editing/delete.html)) | Delete | Delete | None (Delete is a special key) |
| Ctrl+Z | Undo (general keymap) | Undo | Primary+Z | `Primary` is Cmd on macOS |
| Shift+Ctrl+Z | Redo (general keymap) | Redo | Primary+Shift+Z | Same |
| Ctrl+J | Join ([Join](https://docs.blender.org/manual/en/latest/scene_layout/object/editing/join.html)) | Join | Primary+J | Same |
| Ctrl+M | Mirror ([Mirror](https://docs.blender.org/manual/en/latest/scene_layout/object/editing/mirror.html)) | Mirror | Primary+Alt+M | Cmd+M is Minimize on macOS |
| H | Hide selected ([Show/Hide](https://docs.blender.org/manual/en/latest/scene_layout/object/editing/show_hide.html)) | Hide | Shift+H | H belongs to the command line; Shift+H is Blender's hide-unselected |
| Alt+H | Reveal hidden (same page) | Show | Alt+H | None |
| E | Extrude ([Extrude Faces](https://docs.blender.org/manual/en/latest/modeling/meshes/editing/face/extrude_faces.html)) | ExtrudeCrv | Alt+E | Bare printable key |
| Numpad7 | Top view ([Viewpoint](https://docs.blender.org/manual/en/latest/editors/3dview/navigate/viewpoint.html)) | Plan | Numpad7 | None |
| A | Select all (common editor keys) | SelAll | Primary+A | Platform select-all convention |
| Ctrl+S / O / N / Q | Save / Open / New / Quit (general keymap) | Same commands | Primary+S / O / N / Q | Quit follows the platform convention |

## Conflict handling

A conflict is two bindings in the same context whose chords resolve to the same
physical modifiers and key on the current platform. The Settings list shows each
conflict with both commands and offers **Reassign** (record a new chord for one
row) or **Cancel** (keep both, with the active-command/viewport/global precedence
deciding at runtime). Filters: All, Unassigned, Conflicts.

## Tests

`cargo +1.95.0 test --manifest-path native/ui_core/Cargo.toml --locked --lib user_keymap`
runs 26 tests: chord round-trip and refusals, printable-key rule, Primary
resolution on all three platforms, macOS glyph display, physical keys, JSON
round-trip and strict parse errors, catalog validation, per-context and
per-platform conflicts, preset validity/uniqueness/no reserved chords, the
verified Blender bindings, OS-reserved chords and their host-shortcut flags,
unassigned/conflict filters, host modifier-bit mapping, edit-helper parity with
the parser, limits and a stable exported JSON golden.

Not runnable here: the Settings > Keyboard host UI, persistence across restarts,
runtime preset switching in the application, and the packaged ui-core gate
(Linux). They remain required before the feature is user-visible.

## Follow-ups

1. C ABI export (`narwhal_ui_keymap_*`) and the Python ctypes adapter.
2. Settings > Keyboard panel: searchable registry list, recorder, conflict
   dialog, filters, import/export, preset picker.
3. Persistence through `preferences.py` in the user config directory.
4. Apply the active keymap to Blender keymaps at registration and on change.
5. Per-context activation in the input router.
6. Workspace documents embed the active keymap id (Workspaces workstream).
