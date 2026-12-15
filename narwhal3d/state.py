"""Global application state: current model, active command, history.

Kept as a plain module-level singleton so draw handlers (which run outside
operator context) can read it cheaply every frame.
"""
from __future__ import annotations

import copy
import sys

import rhino3dm as r3  # noqa: F401  (re-exported for convenience)

from .commands import COMMANDS, NarwhalContext
from . import model as _model_module
from .model import NarwhalModel
from .command_transcript import Transcript
# The document's live layer tree. `layers` is pure (no bpy, no rhino3dm),
# so importing it here is safe everywhere; AppState keeps it in step with the
# model's rhino3dm layers (which objects reference by index).
from .layers import LayerTree
# Command names, default aliases and their resolution order live in the native
# command catalog (native/command_core/src/catalog.rs, #204); there is no Python
# fallback. `native_command` only marshals its records.
from . import native_command
from . import native_document_adapter


class AppState:
    def __setattr__(self, name, value):
        super().__setattr__(name, value)
        if name == "model":
            # Only the published document may claim the master bindings (native).
            _model_module.designate_document(value)

    def __init__(self):
        self.model = NarwhalModel()
        self.ctx = NarwhalContext(self.model)
        self.active_command = None      # Command instance or None
        self.input_buffer = ""          # text typed on the command line
        self.history = Transcript()    # rendered lines (newest last); session lifetime
        self.last_command: str | None = None  # for Enter/Space repeat (the reference CAD application)
        # Command key -> callable that opens its window and returns whether it did. Registered by the UI; empty headless, so the command line runs.
        self.dialog_openers = {}
        # The live layer tree mirrors the model's layers. Built last,
        # once the model exists.
        self.layers = LayerTree()
        self._rebuild_layers()
        # The document's file path. None until it is saved or opened -- the reference CAD application's
        # "Untitled". `_saved_serial` is the undo stack's top record when the file
        # was last written; see `doc_modified`.
        self.doc_path: str | None = None
        self._saved_serial = self.ctx.undo.top_serial
        self._saved_history_state = self.ctx.undo.state_id
        self._saved_uncertain_generation = None

    def set_model(self, model: NarwhalModel):
        context = NarwhalContext(model)
        fields = ('model', 'ctx', 'active_command', 'input_buffer', 'layers',
                  '_saved_serial', '_saved_history_state', '_saved_uncertain_generation')
        previous = {name: getattr(self, name) for name in fields}
        try:
            self.model, self.ctx = model, context
            self.active_command = None
            self.input_buffer = ""
            self._rebuild_layers()
            self._saved_serial = context.undo.top_serial
            self._saved_history_state = context.undo.state_id
            self._saved_uncertain_generation = None
            # Keep the old document/history alive until publication succeeds.
            host = sys.modules.get(__package__ + ".automation_host")
            if host is not None:
                host.close()
            # File > Open / New: the published document claims the exact-master object
            # bindings now, not at its first edit, so `kernel.object_master(oid)` answers
            # for an untouched reopened/imported document.
            _model_module.claim_bindings(model)
            grip_vis = sys.modules.get(__package__ + ".native_grip_visibility")
            if grip_vis is not None:
                grip_vis.reset_default_model()
        except Exception:
            for name, value in previous.items():
                setattr(self, name, value)
            # The bindings return to the restored document (a no-op if never claimed).
            _model_module.claim_bindings(previous['model'])
            raise

    # ------------------------------------------------------------- file

    def mark_saved(self, path=None):
        """Record that the document now matches the file at `path` (or doc_path)."""
        if path:
            self.doc_path = path
        self._saved_serial = self.ctx.undo.top_serial
        self._saved_history_state = self.ctx.undo.state_id
        # A successful save (or explicitly settled Exit) acknowledges the current
        # contents, but never repairs or unlocks an uncertain history timeline.
        self._saved_uncertain_generation = self.ctx.undo.generation if self.ctx.undo.uncertain else None

    def doc_modified(self):
        """True when the model differs from its file (or is Untitled and non-empty).

        History state identity survives pruning/clear and can return to the saved
        position through Undo/Redo. An unconfirmed restore is dirty until an
        explicit save/settled Exit acknowledges its new uncertainty generation;
        its previous record number must never certify the document as saved.
        """
        if self.ctx.undo.uncertain:
            try:
                return self.ctx.undo.generation != self._saved_uncertain_generation
            except RuntimeError:
                return True  # Broken transport cannot certify a saved state.
        return (self.ctx.undo.captured
                or self.ctx.undo.state_id != self._saved_history_state)

    def doc_title(self):
        import os as _os

        return _os.path.basename(self.doc_path) if self.doc_path else "Untitled"

    # ------------------------------------------------------------- layers

    def _rebuild_layers(self):
        """Rebuild the live LayerTree from the model's layers, flat and in order.

        The model (`file.Layers`) is the authoritative, persisted list -- objects
        reference it by index -- so the tree is a mirror of it, not a second
        source of truth. `current` is set to the model's current layer, so it is
        never None once the document exists. The model list is flat, so this mirror
        is flat too.
        """
        tree = LayerTree()
        nodes = []
        for info in self.model.layers():        # ordered by index
            nodes.append(tree.add(info["name"], color=tuple(info["color"][:3]),
                                  visible=info["visible"], locked=info["locked"]))
        idx = self.model.current_layer_index
        if 0 <= idx < len(nodes):
            tree.set_current(nodes[idx])
        elif nodes:
            tree.set_current(nodes[0])
        self.layers = tree

    def _model_index_of(self, layer):
        """The model layer index for a tree node, matched by name, or None.

        Names are unique among the (flat) model layers, so a name match is exact.
        """
        for info in self.model.layers():
            if info["name"] == layer.name:
                return info["index"]
        return None

    def add_layer(self, name, color=(255, 255, 255)):
        """Add a top-level layer to BOTH the model and the live tree, in step.

        Returns the new tree node. Adding to the model is what gives the layer an
        index for objects to sit on (point 4); adding to the tree keeps the live
        view current. (Rejection of duplicate names is the tree's job and raises.)
        """
        node = self.layers.add(name, color=tuple(color[:3]))
        self.model.add_layer(name, color)
        return node

    def set_current_layer(self, layer):
        """Make `layer` current in BOTH the tree and the model (point 4).

        The model's current index is what `model.add_object` uses, so after this
        a new object lands on `layer`.
        """
        self.layers.set_current(layer)          # raises if not in this tree
        idx = self._model_index_of(layer)
        if idx is not None:
            self.model.set_current_layer(idx)

    # ------------------------------------------------------------------

    @property
    def prompt(self) -> str:
        if self.active_command is not None:
            return self.active_command.prompt + " "
        return ""

    def resolve_command(self, name: str):
        """A typed command name -> ``(key, command)``, or ``(None, None)``.

        The native catalog resolves it in the reference CAD application's order
        (exact name, implemented alias, best prefix, then a single unambiguous fuzzy
        match), so ``m`` runs the Move alias rather than its prefix neighbour Mirror.
        A catalogued command that is unavailable has no instance here either.
        """
        entry = native_command.catalog_resolve(name)
        if entry is None or entry.executor == native_command.EXECUTOR_UNAVAILABLE:
            return None, None
        command = COMMANDS.get(entry.key)
        return (entry.key, command) if command is not None else (None, None)

    def start_command(self, name: str, rest: str | None = None):
        """Start a command by name; `rest` is what was typed after it on the line."""
        self._drive(native_command.START, name, rest)

    def feed_line(self, text: str):
        """Feed one submitted line to the active command (or start a new one)."""
        # Typed lengths convert to this document's units.
        try:
            from . import coords as _coords

            _coords.set_model_unit(self.model.unit_system())
        except Exception:  # noqa: BLE001
            pass
        self._drive(native_command.LINE, text)

    def cancel(self):
        self._drive(native_command.STOP, getattr(self.active_command, "name", None))

    def _drive(self, kind, text, rest=None):
        """Perform the native controller's actions (#206): scripted names, aliases,
        nesting and repeat policy are Rust's; Python only runs the command objects.
        A raise from `begin` (or any action) is reported, drained, then re-raised."""
        nc, outer, error, outcome = native_command, None, None, None
        run = nc.controller(kind, text, rest, self.active_command is not None)
        while (act := run.send(outcome)).kind != nc.FINISHED:
            outcome = (nc.ACK,)
            try:
                if act.kind == nc.LOG:
                    self.log(act.text)
                elif act.kind == nc.REPEAT:
                    self.last_command = act.text
                elif act.kind == nc.CLEAR:
                    if kind == nc.STOP and hasattr(self.active_command, "on_cancel"):
                        self.active_command.on_cancel()
                    self.active_command, self.input_buffer = None, ""
                elif act.kind == nc.RESTORE:
                    self.active_command = outer
                elif act.kind == nc.CREATE:
                    outer = self.active_command if act.nested else None
                    command = self.active_command = copy.deepcopy(COMMANDS[act.key])
                    self.input_buffer = ""
                    self.log(f"{command.name}: {command.description}")
                elif act.kind == nc.DIALOG:
                    opener = self.dialog_openers.get(act.key)
                    try:
                        outcome = (nc.OPENED if opener is not None and opener() else nc.NOT_OPENED,)
                    except Exception as e:  # noqa: BLE001
                        outcome = (nc.DIALOG_FAILED, 0, 0, repr(e))
                elif act.kind == nc.BEGIN:
                    message, done = self.active_command.begin(self.ctx)
                    outcome = (nc.STEP, done, 0, message)
                elif act.kind == nc.FEED:
                    try:
                        message, done = self.active_command.feed(act.text, self.ctx)
                        outcome = (nc.STEP, done, 0, message)
                    except ValueError as e:
                        outcome = (nc.BAD_INPUT, 0, 0, str(e))
                    except Exception as e:  # noqa: BLE001
                        outcome = (nc.ERROR, 0, 0, repr(e))
                elif act.kind == nc.ASK_GATE:
                    outcome = (nc.GATE, 0, self._gate(act.text, act.key))
            except BaseException as exc:  # noqa: BLE001 -- re-raised once drained
                error, outcome = exc, (nc.RAISED,)
        if error is not None:
            raise error

    def _gate(self, raw, key):
        """Host facts for nesting `raw` (candidate `key`) inside the active command."""
        from .commands import NAME, TEXT, SELECTION_KINDS
        from . import options

        outer = self.active_command
        steps, index = getattr(outer, "steps", None) or [], getattr(outer, "step_index", 0)
        kind = steps[index][1] if index < len(steps) else None
        facts = (getattr(outer, "pending_option", None) is not None) | (kind in (TEXT, NAME)) << 1
        try:
            facts |= (kind in SELECTION_KINDS and self.ctx.object_by_name(raw) is not None) << 2
        except Exception:  # noqa: BLE001
            pass
        try:
            facts |= bool(outer.options and options.match(raw, outer.options, outer.opt).status
                          != options.NONE) << 3
        except Exception:  # noqa: BLE001
            pass
        return facts | bool(getattr(COMMANDS.get(key), "steps", None)) << 4

    def log(self, line: str):
        self.history.append(line)
        if len(self.history) > 200:
            del self.history[:len(self.history) - 200]


# the singleton
app_state = AppState()

# Save / SaveAs / New / Open live in their own module and replace the old
# registry entries when it is imported. Imported HERE so every route to the
# commands -- the app, and the headless suites that load `state` -- sees them.
from . import file_commands  # noqa: E402,F401
# Print (vector PDF / .ai / .svg) uses the same arrangement.
from . import print_commands  # noqa: E402,F401
# Export (Export Selected) supports .3dm / .step / .ai / .pdf / .svg.
from . import export_commands  # noqa: E402,F401
# SetDisplayMode (Wireframe / Shaded / Rendered).
from . import display_commands  # noqa: E402,F401
# Layer (create / rename / make current) replaces commands.LayersCmd.
from . import layer_commands  # noqa: E402,F401


def _configure_catalog():
    """Tell the native catalog what loaded, then insist it matches the registry.

    `commands.COMMANDS` still holds the instances; the catalog decides names, order
    and resolution. A drift between them would resolve a name to a command that
    does not exist (or hide one that does), so it fails loudly at startup.
    """
    # A late module registered when it was first imported, appending at least one
    # new name; the position of its last instance orders it (MEASURED: a suite that
    # imports export_commands before state registers Export first).
    last = {type(command).__module__.rpartition(".")[2]: index
            for index, command in enumerate(COMMANDS.values())}
    loaded = sorted((name for name in native_command.PROVIDERS if name in last), key=last.get)
    native_command.configure_catalog(native_document_adapter.configured(), loaded)
    listing = [entry.key for entry in native_command.catalog_listing()
               if entry.executor != native_command.EXECUTOR_UNAVAILABLE]
    if listing != list(COMMANDS):
        missing = [key for key in COMMANDS if key not in listing]
        extra = [key for key in listing if key not in COMMANDS]
        raise RuntimeError(f"native command catalog disagrees with the registry "
                           f"(missing {missing}, extra {extra}); update "
                           f"native/command_core/src/catalog.rs")


_configure_catalog()


def set_model(model: NarwhalModel):
    app_state.set_model(model)
