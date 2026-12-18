"""TESTS: toolbar buttons that run existing UI behaviour, and the AutoSave Options.

Headless only (`-b`); the window checks are listed for the GUI lab:
    tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
        --python spike/test_toolbar_ui_actions.py

Options, Cancel and Object properties have no registered command, so their buttons were
refused as "not implemented yet" although the behaviour exists. Pan and Document
properties are not built and must keep saying so by name.
"""
import os
import sys
import tempfile

import bpy  # noqa: F401  (headless Blender host)

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

_settings = tempfile.TemporaryDirectory(prefix="narwhal_toolbar_actions_")
os.environ["NARWHAL3D_SETTINGS_FILE"] = os.path.join(_settings.name, "preferences.json")
os.environ.pop("NARWHAL3D_AUTOSAVE_MINUTES", None)

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}", flush=True)
    if not cond:
        failures.append(label)


def main():
    from narwhal3d import file_commands, preferences, rightpanel, ui
    from narwhal3d import toolbars as tbar
    from narwhal3d.state import app_state

    preferences.reset_cache()
    keys = ui.toolbar_keys()
    for key in ("options", "cancel", "properties"):
        check(key in keys and key not in ui.COMMANDS, f"{key} is a toolbar UI action")
    for key in ("pan", "documentproperties"):
        check(key not in keys, f"{key} stays unbuilt")

    standard = {b.left: b for b in tbar.tab_rows("Standard", keys) if not b.is_separator}
    check(standard["options"].enabled, "the Options button is enabled")
    check(standard["properties"].enabled, "the Object properties button is enabled")
    check(standard["documentproperties"].right_enabled,
          "Document properties right-click (Options) is enabled")
    check(not standard["documentproperties"].enabled, "Document properties stays disabled")
    check(ui.sidebar_click(standard["documentproperties"])
          == "Document properties is not implemented yet",
          "Document properties reports itself by name")
    pan = next(b for tab in ("Standard", "View") for b in tbar.tab_rows(tab, keys)
               if b.left == "pan")
    check(ui.sidebar_click(pan).endswith("is not implemented yet"), "Pan reports itself by name")

    # Cancel: what Esc does to a running command
    cancel = tbar.Button("Cancel", "Cancel", "cancel", None, "", None, True, False, None, (),
                         (None, None))
    app_state.active_command = None
    app_state.input_buffer = ""
    check(ui.sidebar_click(cancel) == "Cancel: no command is running",
          "Cancel with nothing running says so")
    app_state.start_command("Line")
    check(app_state.active_command is not None, "setup: Line is running")
    check(ui.sidebar_click(cancel) is None and app_state.active_command is None,
          "Cancel cancels the running command")

    # Object properties: the right dock's Properties panel
    ui.set_right_tab(0)
    check(ui.sidebar_click(standard["properties"]) is None
          and rightpanel.TABS[ui.right_tab_index()].name == "Properties",
          "Object properties shows the Properties panel")

    # Options: no window under -b, reported rather than silently nothing
    check(ui.sidebar_click(standard["options"]) == "Options: no window to open it in",
          "Options without a window says so")
    line = ui.apply_options_dialog(5, 3)
    check(line == "Options: AutoSave every 5 min, keeping 3 recovery copies", line)
    check((preferences.get("autosave_minutes"), preferences.get("autosave_keep")) == (5, 3),
          "OK saves both AutoSave preferences")
    check(preferences.autosave_minutes() == 5, "the AutoSave timer reads the preference")
    check(file_commands._autosave_keep() == 3, "recovery pruning keeps the preferred count")
    check(ui.apply_options_dialog(0, 3) == "Options: AutoSave off, keeping 3 recovery copies",
          "0 minutes turns AutoSave off")
    check(ui.apply_options_dialog(-1, 3).startswith("Options: could not save"),
          "an out-of-range interval is refused by name")
    check(preferences.get("autosave_minutes") == 0, "a refused value changes nothing")


main()
print(f"{checks - len(failures)}/{checks} checks passed", flush=True)
if failures:
    print("FAILED:", *failures, sep="\n  ", flush=True)
sys.stdout.flush()
os._exit(1 if failures else 0)
