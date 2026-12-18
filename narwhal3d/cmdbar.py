"""Pure command-bar logic: layout geometry and command matching. **No `bpy`.**

Why this module exists
----------------------
Draw handlers never fire under ``blender -b``, so anything computed inside
the command bar's draw is invisible to the headless suites. That is how the
prompt-off-screen bug survived: the layout arithmetic lived in the draw handler,
where no test could reach it.

So the arithmetic lives here, in plain Python, and ``ui.py`` only positions text
with the numbers this module returns. Decidable logic stays outside the draw path
so it can be exercised without a Blender process.

Keep this module free of ``bpy`` **and** of package-relative imports, so the
tests can load it by file path (``narwhal3d/__init__.py`` imports ``ui``, which
imports ``bpy``, so ``import narwhal3d.cmdbar`` cannot work in plain Python).
"""
from __future__ import annotations

import importlib.util
from pathlib import Path
import sys

# Defaults mirrored by ui_core's command-bar painter. Kept here so the tests assert on the
# same numbers the renderer uses.
LINE_H = 16
PAD_X = 8
PAD_Y = 4

_native = None
_shared_layout = None


def _native_cmdbar():
    global _native
    if _native is None:
        if __package__:
            from . import native_cmdbar as mod
            _native = mod
        else:
            name = "_narwhal_native_cmdbar"
            if name not in sys.modules:
                spec = importlib.util.spec_from_file_location(
                    name, Path(__file__).with_name("native_cmdbar.py")
                )
                mod = importlib.util.module_from_spec(spec)
                sys.modules[name] = mod
                spec.loader.exec_module(mod)
            _native = sys.modules[name]
    return _native


def _layout():
    global _shared_layout
    if _shared_layout is None:
        _shared_layout = _native_cmdbar().CmdbarLayout()
    return _shared_layout


def command_bar_layout(height: int, n_history: int,
                       line_h: int = LINE_H, pad_y: int = PAD_Y):
    """Where to draw the prompt and visible history lines (delegated to Rust ui_core)."""
    nc = _native_cmdbar()
    snap = _layout().publish(
        width=1e6,
        height=max(0.0, float(height)),
        line_h=max(1.0, float(line_h)),
        pad_x=0.0,
        pad_y=max(0.0, float(pad_y)),
        history_count=max(0, int(n_history)),
    )
    as_int = isinstance(pad_y, int) and isinstance(line_h, int)
    history_ys = [
        int(it["rect"][1]) if as_int else it["rect"][1]
        for it in snap.read_items()
        if it["kind"] == nc.ITEM_HISTORY_ROW
    ]
    prompt_y = int(snap.prompt_y) if isinstance(pad_y, int) else snap.prompt_y
    return prompt_y, history_ys, snap.max_history


def visible_history(history, max_history: int):
    """The trailing ``max_history`` entries, guarding the ``[-0:]`` trap."""
    if max_history <= 0:
        return []
    return list(history[-max_history:])


def match_commands(prefix: str, names):
    """Command names matching ``prefix``, CAD-style (case-insensitive prefix).

    Ordered so the best candidate is first: exact match, then case-sensitive
    prefix matches, then the rest -- each group alphabetically. Returns [] for an
    empty prefix (the reference CAD application only autocompletes once you have typed something).

    This is the reference CAD application's behaviour with **fuzzy autocomplete turned OFF**
    (options/appearance.htm: "When disabled, autocomplete uses the first letters
    of the command name in alphabetical order."). It is left exactly as it was on
    purpose -- fuzzy_matches() builds the fuzzy-ON behaviour on top of it, using
    this as its first (exact-prefix) list.
    """
    from . import native_command_search

    return native_command_search.prefix_matches(prefix, names)


# ---------------------------------------------------------------------------
# fuzzy autocomplete
#
# the reference CAD application's fuzzy autocomplete, MEASURED from options/appearance.htm ("Use fuzzy
# autocomplete") and user_interface/cad_window.htm:
#
#   "in-line autocomplete suggests the most used candidate. For example, LI most
#    likely autocompletes to Line rather than something like LimitReferenceModel,
#    and the autocomplete menu contains best partial and inexact matches. The
#    autocomplete list consists of two command lists divided by a blank line. The
#    first list contains the exact matches that start with the string you typed.
#    The second list contains the non-exact matches sorted by how closely they
#    match the typed string."
#
# So the list is TWO groups: (1) exact prefix matches -- exactly what
# match_commands already returns -- and (2) everything else that fuzzy-matches,
# ranked by closeness, with a blank-line divider between them.
#
# The help does NOT define "how closely they match", nor "most used" without
# usage data. Both are therefore OURS, each kept in one place so it can be
# swapped out when real usage data exists:
#   * the closeness metric: earliest first match, then shortest span (OURS).
#   * the tie-break: most-used first when usage is given, else shorter name
#     (code points) then alphabetical (OURS).
# Both live only in native/pure_core/src/command_search.rs; the Python twin is
# retired (ledger: command-search-matching).
# ---------------------------------------------------------------------------

def fuzzy_matches(typed: str, names, usage=None):
    """the reference CAD application's two fuzzy lists as a pair ``(exact_prefix, inexact)``.

    ``exact_prefix`` is exactly what match_commands returns -- the names that
    start with ``typed`` (case-insensitive). ``inexact`` is every OTHER name that
    fuzzy-matches (``typed``'s letters appear in order in the name), sorted by
    closeness then the usage/length/alphabetical tie-break (both OURS, in Rust). A name in the first list never
    appears in the second. Empty ``typed`` -> ``([], [])``.
    """
    from . import native_command_search

    return native_command_search.fuzzy_matches(typed, names, usage)


def completion_lists(typed: str, names, usage=None):
    """The flat row list to draw: exact-prefix, the divider, then the inexact.

    ``None`` stands for the **blank-line divider** the help describes ("two
    command lists divided by a blank line") and is present **only** when both
    groups are non-empty -- a lone group needs no divider. Empty ``typed`` ->
    ``[]``. The drawing side in `ui.py` renders a ``None`` row as the blank line.
    """
    exact_prefix, inexact = fuzzy_matches(typed, names, usage)
    if exact_prefix and inexact:
        return list(exact_prefix) + [None] + list(inexact)
    return list(exact_prefix) + list(inexact)


def autocomplete(prefix: str, names, usage=None):
    """The single name the reference CAD application would complete ``prefix`` to inline, or ``None``.

    **Prefix-only, deliberately** -- this returns the best exact-prefix match (the
    head of :func:`match_commands`) and does NOT fall back to a fuzzy match.

    It drives inline Tab completion. Falling back to a fuzzy match here would
    complete ``pon`` to ``Point`` instead of the ``POn`` alias; Enter resolves
    through the native catalog (native/command_core, #204), never through this.
    """
    hits = match_commands(prefix, names)
    return hits[0] if hits else None


# ---------------------------------------------------------------------------
# hit-testing: the command bar's options and completions are CLICKABLE
#
# the reference CAD application's command-line options are buttons -- you click `2Point` rather than
# typing it -- and its autocomplete list is clickable. These hit boxes make the
# displayed options and candidates interactive rather than inert text.
#
# Turning pixels back into a name needs text WIDTHS, which only Blender's `blf`
# can measure. So the measurer is injected as a callable: the geometry stays
# pure and unit-testable (a fake `measure` of 7px/char is enough to assert the
# arithmetic), while `ui.py` passes the real `blf.dimensions`.
# ---------------------------------------------------------------------------

def option_boxes(segments, measure, x0=None):
    """Clickable x-ranges for a prompt's option segments (delegated to Rust ui_core)."""
    if not segments:
        return []
    x0 = PAD_X if x0 is None else x0
    nc = _native_cmdbar()
    snap = _layout().publish(
        width=1e9,
        height=100.0,
        line_h=16.0,
        pad_x=0.0,
        pad_y=0.0,
        prompt_x_offset=float(x0),
        segments=segments,
        measure=measure,
    )
    return [
        (snap.option_names[it["index"]], it["rect"][0], it["rect"][2])
        for it in snap.read_items()
        if it["kind"] == nc.ITEM_OPTION_SEGMENT
    ]


def hit_option(x, boxes):
    """Which option's box contains `x`, or ``None``. Half-open on the right."""
    for name, x0, x1 in boxes or ():
        if x0 <= x < x1:
            return name
    return None
