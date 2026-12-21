# Native command line (#1245)

`command_line::CommandLine` owns the persistent editor, chronological recall and
history selection. The native host re-exports the model rather than maintaining a
twin. Mouse positions use code-point columns derived from the **painted** glyph
prefix widths; resize recomputes geometry without reconstructing editor state.
Clipboard outcomes are serviced by the existing arboard system clipboard in the
window host; the model does not access a desktop.

MEASURED source baseline: `narwhal3d/ui.py:10552–10583` recalls only the last
command and clears on Down; `native/narwhal_host/src/cmdline.rs` at the base
already supports Shift movement and copy/cut/paste. OURS, required by #1245:
bounded chronological Up/Down recall, mouse input/history selection and at least
two history rows in the non-chrome host. Autocomplete retains arrow navigation
except while a recalled history entry is being traversed.

Qualification: five `command_line::acceptance` tests cover the issue criteria.
Each was observed assertion-RED under a separate production-source mutation
(selection extension dropped; pasted input replaced; recall index not decremented;
newline separator dropped; dragged caret reset). Host tests exercise the actual
painted-row mapping across resize, completion/history arbitration, and
App press/motion/release. Their source mutations disable pointer dispatch or
history arbitration and are restored before final GREEN.

No window/desktop clipboard interoperability or full GUI gate was run. The
existing system clipboard transport is unchanged; these tests qualify routing,
text payloads, persistent state, paint/hit geometry and headless host events.
