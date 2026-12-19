"""Concise real-window acceptance report for the public Narwhal 3D interface."""
from __future__ import annotations

import os
import sys


ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ARTIFACTS = os.path.join(ROOT, "artifacts")
IMAGE_PATH = os.path.join(ARTIFACTS, "ui.png")
SIDEBAR_HOVER_IMAGE = os.path.join(ARTIFACTS, "ui_sidebar_hover.png")
SIDEBAR_FLYOUT_IMAGE = os.path.join(ARTIFACTS, "ui_sidebar_flyout.png")
VIEWPORT_ARROW_IMAGE = os.path.join(ARTIFACTS, "ui_viewport_arrow.png")
PRINT_SELECTION_IMAGE = os.path.join(ARTIFACTS, "ui_print_selection.png")
FILLET_SELECTION_IMAGE = os.path.join(ARTIFACTS, "ui_fillet_selection.png")
FILLET_CONTOUR_IMAGE = os.path.join(ARTIFACTS, "ui_fillet_contour.png")
REPORT_PATH = os.path.join(ARTIFACTS, "ui_report.txt")
POLL_SECONDS = 0.25
MAX_POLLS = 120

EXPECTED_MENUS = (
    "File", "Edit", "View", "Curve", "Surface", "SubD", "Solid", "Mesh", "Drafting",
    "Transform", "Analyze", "Render", "Tools", "Window", "Help",
)
EXPECTED_TOOLBARS = (
    "Standard", "CPlanes", "Set View", "Display", "Select", "Viewport Layout",
    "Visibility", "Transform", "Curve Tools", "Surface Tools", "Solid Tools",
    "SubD Tools", "Mesh Tools", "Render", "Drafting",
)
EXPECTED_RIGHT_TABS = ("Layers", "Properties", "Display", "Bug Report", "Library", "AI Assistant")
EXPECTED_VIEWS = ("Top", "Front", "Perspective", "Right")


def box_inside(inner, outer, tolerance=0.0):
    """Return whether one ``(x0, y0, x1, y1)`` box stays inside another."""
    ix0, iy0, ix1, iy1 = inner
    ox0, oy0, ox1, oy1 = outer
    return (ix0 >= ox0 - tolerance and iy0 >= oy0 - tolerance
            and ix1 <= ox1 + tolerance and iy1 <= oy1 + tolerance)


def _window_region(area):
    return next((region for region in area.regions if region.type == "WINDOW"), None)


def _layout_ready():
    import bpy
    from narwhal3d import rightpanel, ui

    screen = getattr(bpy.context, "screen", None)
    if screen is None:
        return False
    views = [area for area in screen.areas if area.type == "VIEW_3D"]
    return (
        len(views) == 4
        and not getattr(ui, "_viewports_in_progress", False)
        and ui.left_band_area() is not None
        and ui.right_band_area() is not None
        and len(getattr(ui, "_sidebar_cells", ())) == 37
        and bool(ui.get_osnap_panel_boxes())
        and len(getattr(ui, "_right_tab_boxes", ())) == len(rightpanel.TABS)
    )


def _registered_operator_state(ui, bpy):
    operators = [
        cls for cls in ui.CLASSES
        if isinstance(cls, type) and issubclass(cls, bpy.types.Operator)
    ]
    good = [
        cls for cls in operators
        if cls.bl_idname.startswith("narwhal.")
        and bool(getattr(cls, "is_registered", False))
    ]
    return len(good), len(operators)


def _capture_path(bpy, path):
    from spike.gate_capture import screenshot as gate_screenshot
    os.makedirs(ARTIFACTS, exist_ok=True)
    try:
        bpy.ops.wm.redraw_timer(type="DRAW_WIN_SWAP", iterations=2)
        result = gate_screenshot(bpy, filepath=path)
        return ("FINISHED" in result and os.path.isfile(path)
                and os.path.getsize(path) > 0)
    except Exception as exc:  # noqa: BLE001
        print(f"[public-ui] screenshot failed: {exc!r}")
        return False


def _capture(bpy):
    return _capture_path(bpy, IMAGE_PATH)


def _crop_pixels(bpy, path, box):
    """Return RGB pixels from a bottom-up window-coordinate crop."""
    if not os.path.isfile(path):
        return []
    image = None
    try:
        image = bpy.data.images.load(path, check_existing=False)
        width, height = (int(value) for value in image.size)
        x0 = max(0, min(width, int(box[0])))
        y0 = max(0, min(height, int(box[1])))
        x1 = max(x0, min(width, int(box[2] + 0.999)))
        y1 = max(y0, min(height, int(box[3] + 0.999)))
        rgba = image.pixels[:]
        return [tuple(rgba[(y * width + x) * 4:(y * width + x) * 4 + 3])
                for y in range(y0, y1) for x in range(x0, x1)]
    except Exception as exc:  # noqa: BLE001
        print(f"[public-ui] screenshot crop failed: {exc!r}")
        return []
    finally:
        if image is not None:
            bpy.data.images.remove(image)


def _luma_counts(pixels, dark=0.35, light=0.65):
    luminances = [0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
                  for rgb in pixels]
    return (sum(value <= dark for value in luminances),
            sum(value >= light for value in luminances))


def _distinct_colors(pixels):
    return len({tuple(round(channel * 255) for channel in rgb) for rgb in pixels})


def _inspect(layout_was_ready):
    import bpy
    import narwhal3d
    from narwhal3d import commands
    from narwhal3d import menubar
    from narwhal3d import osnap
    from narwhal3d import rightpanel
    from narwhal3d import toolbars
    from narwhal3d import ui
    from narwhal3d.state import app_state

    checks = []

    def check(label, condition, detail=""):
        checks.append((bool(condition), label, str(detail)))

    screen = getattr(bpy.context, "screen", None)
    areas = list(screen.areas) if screen is not None else []
    views = [area for area in areas if area.type == "VIEW_3D"]
    labels = tuple(sorted((ui.pane_label(area) for area in views), key=str.casefold))
    expected_labels = tuple(sorted(EXPECTED_VIEWS, key=str.casefold))
    check("four named model viewports", layout_was_ready and len(views) == 4
          and labels == expected_labels, f"{len(views)}: {', '.join(labels)}")

    menu_names = menubar.resource_menu_names()
    check("Narwhal menu installed with exact authored groups",
          ui.menubar_installed() and menu_names == EXPECTED_MENUS,
          f"{len(menu_names)}: {', '.join(menu_names)}")
    menu_enabled, menu_total = menubar.coverage(set(ui.COMMANDS))
    with open(os.path.join(ROOT, "native/command_core/tests/data/command_registry_final.tsv"),
              encoding="utf-8") as catalog_file:
        catalog_keys = [line.split("\t", 1)[0] for line in catalog_file.read().splitlines()
                        if line and not line.startswith("#")]
    reviewed_commands = frozenset(catalog_keys)
    check("menu actions are runnable or explicitly marked TODO",
          len(catalog_keys) == len(reviewed_commands)
          and frozenset(ui.COMMANDS) == reviewed_commands
          and (menu_enabled, menu_total) == (len(reviewed_commands), 583),
          and (menu_enabled, menu_total) == (len(reviewed_commands), 561),
          f"{menu_enabled}/{menu_total}")
    file_labels = [row[1] for row in menubar.resource_rows("File") if row[0] != "sep"]
    help_groups = {row[1] for row in menubar.resource_rows("Help")
                   if row[0] == "popup"}
    check("File is the reference's flat list and Help keeps its groups",
          file_labels[:2] == ["New...", "Open..."] and file_labels[-2:] == ["Recent Files", "Exit"]
          and not any(row[0] == "popup" for row in menubar.resource_rows("File"))
          and {"Learning and Reference", "Support"} <= help_groups,
          f"File={len(file_labels)}, Help={len(help_groups)}")

    toolbar_names = toolbars.tab_names()
    check("toolbar installed with exact authored categories",
          ui.toolbar_installed() and toolbar_names == EXPECTED_TOOLBARS,
          f"{len(toolbar_names)}: {', '.join(toolbar_names)}")
    initial_tab = ui.toolbar_tab()
    switched = (ui.set_toolbar_tab("Curve Tools") == "Curve Tools"
                and ui.set_toolbar_tab("Standard") == "Standard")
    check("toolbar defaults to Standard and can switch",
          initial_tab == "Standard" and switched,
          f"initial={initial_tab!r}, final={ui.toolbar_tab()!r}")
    # Drive the CLICK ROUTE, not the setter: every category button must answer over its
    # whole height. Only the top 18 px answered while the strip was 78 px tall, and the
    # setter check above could not see that.
    dead = []
    bar = ui._cmdbar_area()
    bar_region = (next((r for r in bar.regions if r.type == "WINDOW"), None)
                  if bar is not None else None)
    boxes = list(ui.toolbar_tab_boxes())
    if bar_region is not None:
        top, height = ui.toolbar_tab_row()
        for name, x0, x1 in boxes:
            for frac in (0.85, 0.5, 0.15):
                ui.set_toolbar_tab("Standard" if name != "Standard" else "Display")
                wx = bar_region.x + (x0 + x1) / 2.0
                wy = bar_region.y + top - height * (1.0 - frac)
                ui._click_command_bar(wx, wy)
                if ui.toolbar_tab() != name:
                    dead.append(f"{name}@{frac}")
    hover_ok = None
    left = ui.left_band_area()
    if bar_region is not None and boxes and left is not None:
        name, x0, x1 = boxes[3]
        ui.category_hover_update(bar_region.x + (x0 + x1) / 2.0,
                                 bar_region.y + ui.toolbar_tab_row()[0]
                                 - ui.toolbar_tab_row()[1] / 2.0)
        on_button = ui._category_hover
        # A point in the left dock at the strip's region-relative height: the docks are
        # INFO areas too, and must not be read against the strip's boxes.
        ui.category_hover_update(left.x + (x0 + x1) / 2.0 if (x0 + x1) / 2.0 < left.width
                                 else left.x + 10,
                                 left.y + ui.toolbar_tab_row()[0]
                                 - ui.toolbar_tab_row()[1] / 2.0)
        in_dock = ui._category_hover
        hover_ok = (on_button == name and in_dock is None, on_button, in_dock)
    check("the hovered category lights up, and only over the strip",
          hover_ok is not None and hover_ok[0],
          f"button={hover_ok and hover_ok[1]!r} dock={hover_ok and hover_ok[2]!r}")
    ui.set_toolbar_tab("Standard")
    check("every category button answers a click over its whole height",
          len(boxes) == len(toolbar_names) and not dead,
          f"{len(boxes)} buttons, dead: {', '.join(dead[:6]) or 'none'}")
    toolbar_enabled, toolbar_total = toolbars.coverage(set(ui.COMMANDS))
    check("toolbar actions are runnable or explicitly unavailable",
          (toolbar_enabled, toolbar_total) == (128, 525),
          f"{toolbar_enabled}/{toolbar_total}")

    class RepeatState:
        active_command = None
        input_buffer = ""
        last_command = "Line"
        started = []

        @classmethod
        def start_command(cls, name):
            cls.started.append(name)

    repeat_idle = ui._repeat_last_from_space(RepeatState, "SPACE", "PRESS")
    RepeatState.input_buffer = "Li"
    repeat_typing = ui._repeat_last_from_space(RepeatState, "SPACE", "PRESS")
    RepeatState.input_buffer = ""
    RepeatState.active_command = object()
    repeat_mid_command = ui._repeat_last_from_space(RepeatState, "SPACE", "PRESS")
    check("Space repeats only on an idle empty command line",
          repeat_idle and RepeatState.started == ["Line"]
          and not repeat_typing and not repeat_mid_command,
          f"idle={repeat_idle}, typing={repeat_typing}, mid={repeat_mid_command}, "
          f"started={RepeatState.started}")

    orient = commands.OrientCmd()
    orient.pending_option = next(option for option in orient.options
                                 if option.name == "Scale")
    choice_segments = ui._prompt_segments_for(orient)
    choice_boxes = ui.cmdbar.option_boxes(choice_segments, lambda text: len(text) * 7,
                                           x0=0)
    choice_names = [name for name, _x0, _x1 in choice_boxes]
    choices_hit = all(
        ui.cmdbar.hit_option((x0 + x1) * 0.5, choice_boxes) == name
        and ui._option_click_line(orient, name) == name
        for name, x0, x1 in choice_boxes
    )
    check("Orient Scale values are clickable command-bar choices",
          choice_names == ["No", "1D", "3D"] and choices_hit,
          ", ".join(choice_names) if choice_names else "no choice hit boxes")

    snap_area = ui.active_pane_area() or (views[0] if views else None)
    snap_space = (next((space for space in snap_area.spaces if space.type == "VIEW_3D"), None)
                  if snap_area is not None else None)
    snap_region = _window_region(snap_area) if snap_area is not None else None
    prior_grid_snap = ui.grid_snap_on()
    prior_gumball_snappy = ui.gumball_snappy()
    snap_settings = ui.snap_settings()
    prior_disabled = snap_settings.disabled
    grid_result = object_result = axis_result = None
    axis_negative = None
    gumball_grid_distance = None
    gumball_grid_marker = None
    gumball_grid_3d = None
    try:
        ui.set_grid_snap(True)
        snap_settings.disabled = True
        plane = ui.get_cplane(snap_area)
        cursor = plane.to_world(1.2, -2.6, 5.0)
        expected_grid = plane.to_world(1.0, -3.0, 0.0)
        grid_result = ui.snap_at(snap_area, snap_space, snap_region, cursor)
        axis_origin = plane.origin
        axis_direction = (2.0, 0.0, 2.0)
        axis_unit = tuple(value / (8.0 ** 0.5) for value in axis_direction)
        axis_cursor = tuple(axis_origin[i] + 2.6 * axis_unit[i] for i in range(3))
        axis_expected = tuple(axis_origin[i] + 3.0 * axis_unit[i] for i in range(3))
        axis_result = ui.snap_at(
            snap_area, snap_space, snap_region, axis_cursor,
            grid_axis=(axis_origin, axis_direction))
        negative_cursor = tuple(axis_origin[i] - 2.6 * axis_unit[i] for i in range(3))
        axis_negative = ui._grid_snap_axis_point(
            negative_cursor, (axis_origin, axis_direction), 1.0)
        axis_negative_expected = tuple(
            axis_origin[i] - 3.0 * axis_unit[i] for i in range(3))
        real_best = osnap.best_on_screen
        snap_settings.disabled = False
        object_point = plane.to_world(9.0, 8.0, 0.0)
        osnap.best_on_screen = lambda *_args, **_kwargs: osnap.Snap(
            object_point, osnap.END, 0.0)
        try:
            object_result = ui.snap_at(snap_area, snap_space, snap_region, cursor)
        finally:
            osnap.best_on_screen = real_best
        clicked_off = ui.statusbar_click("grid_snap")
        clicked_on = ui.statusbar_click("grid_snap")
        state_on = ui.statusbar_state().get("grid_snap")
        ui.set_gumball_snappy(False)
        gumball_grid_distance = ui._gumball_grid_snap_distance(
            {"origin": plane.origin, "axis_dir": (2.0, 0.0, 0.0)},
            snap_area, 2.6)
        gumball_grid_marker = ui._active_snap
        gumball_grid_3d = ui._gumball_grid_snap_point(
            snap_area, plane.to_world(1.2, -2.6, 2.6))
        gumball_grid_3d_expected = plane.to_world(1.0, -3.0, 3.0)
    finally:
        snap_settings.disabled = prior_disabled
        ui.set_gumball_snappy(prior_gumball_snappy)
        ui.set_grid_snap(prior_grid_snap)
    grid_ok = (grid_result is not None and grid_result.mode == "Grid"
               and all(abs(a - b) <= 1e-12
                       for a, b in zip(grid_result.point, expected_grid))
               and axis_result is not None and axis_result.mode == "Grid"
               and all(abs(a - b) <= 1e-12
                       for a, b in zip(axis_result.point, axis_expected))
               and all(abs(a - b) <= 1e-12
                       for a, b in zip(axis_negative, axis_negative_expected))
               and object_result is not None and object_result.mode == osnap.END
               and object_result.point == object_point
               and clicked_off == "Grid Snap off" and clicked_on == "Grid Snap on"
               and state_on is True
               and gumball_grid_distance == 3.0
               and gumball_grid_marker is not None
               and gumball_grid_marker.mode == "Grid"
               and gumball_grid_marker.point == tuple(
                   plane.origin[i] + (3.0 if i == 0 else 0.0) for i in range(3))
               and gumball_grid_3d is not None
               and all(abs(a - b) <= 1e-12 for a, b in zip(
                   gumball_grid_3d.point, gumball_grid_3d_expected)))
    check("Grid Snap uses Rust for command points and Gumball translation independently of object snaps",
          grid_ok, f"grid={grid_result!r}, axis={axis_result!r}/{axis_negative!r}, "
          f"object={object_result!r}, "
          f"gumball={gumball_grid_distance!r}/{gumball_grid_marker!r}, "
          f"free3d={gumball_grid_3d!r}")

    sidebar_cells = list(getattr(ui, "_sidebar_cells", ()))
    check("left tool palette has 37 live cells", len(sidebar_cells) == 37,
          f"{len(sidebar_cells)} cells")
    sidebar_buttons = list(getattr(ui, "_sidebar_buttons", ()))
    first_sidebar = sidebar_cells[0] if sidebar_cells else None
    hover_redraws = []
    if first_sidebar is not None:
        first_center = ((first_sidebar[1] + first_sidebar[3]) * 0.5,
                        (first_sidebar[2] + first_sidebar[4]) * 0.5)
        ui.sidebar_hover_update(-100.0, -100.0)
        real_band_redraw = ui._tag_redraw_bands
        real_view_redraw = ui._tag_redraw_viewports
        # Record the redraw requests but still perform them: on Linux they are where
        # the native painter publishes the window chrome (the tooltip), so a bare stub
        # left the hover card unpublished and the capture blank.
        ui._tag_redraw_bands = lambda: (hover_redraws.append("band"), real_band_redraw())[1]
        ui._tag_redraw_viewports = lambda: (hover_redraws.append("viewport"),
                                            real_view_redraw())[1]
        try:
            ui.sidebar_hover_redraw_update(*first_center)
        finally:
            ui._tag_redraw_bands = real_band_redraw
            ui._tag_redraw_viewports = real_view_redraw
    hovered = (ui.sidebar_action_at(*first_center) if first_sidebar is not None else None)
    hover_lines = (toolbars.sidebar_tooltip_lines(
        hovered[1], hovered[2], ui._sidebar_command_name(hovered[1]))
                   if hovered is not None else ())
    hover_card = ui.sidebar_tooltip_layout()
    hover_ok = (hovered is not None
                and hover_lines and hover_lines[0].startswith(hovered[1].tooltip or hovered[1].text)
                and any(line.startswith('right-click:') for line in hover_lines)
                and hover_card is not None and hover_card['lines'] == hover_lines
                and abs(hover_card['box'][0] - (first_center[0] + ui._fpx(14))) < 1
                and hover_redraws == ['band', 'viewport'])
    check('hovering a tool shows authored and alternate-action descriptions near the pointer', hover_ok,
          '\n'.join(hover_lines) if hover_lines else 'no tooltip')
    hover_dark = hover_light = 0
    hover_paper = hover_ink = hover_total = 0
    if hover_card is not None and _capture_path(bpy, SIDEBAR_HOVER_IMAGE):
        pixels = _crop_pixels(bpy, SIDEBAR_HOVER_IMAGE, hover_card['box'])
        hover_total = len(pixels)
        hover_dark, hover_light = _luma_counts(pixels)
        # v7 uses the menu palette for tooltips, not the former dark-slate card.
        # Require both actual text ink and a majority of the exact background.
        hover_paper = sum(all(abs(p[c]-ui.SIDEBAR_TOOLTIP_BG[c]) < .025 for c in range(3)) for p in pixels)
        # Small antialiased glyphs need not contain a fully opaque texel at every
        # DPI. Measure ink coverage along the expected paper-to-ink contrast instead.
        delta = [ui.SIDEBAR_TOOLTIP_BG[c] - ui.SIDEBAR_TOOLTIP_TEXT[c] for c in range(3)]
        contrast2 = sum(c*c for c in delta)
        hover_ink = sum(sum((ui.SIDEBAR_TOOLTIP_BG[c]-p[c])*delta[c] for c in range(3))
                        > .65 * contrast2 for p in pixels) if contrast2 else 0
    check("sidebar command-name tooltip is visibly rendered",
          hover_paper > max(200, hover_total / 2) and hover_ink > 10,
          f"paper={hover_paper}, ink={hover_ink}, dark={hover_dark}, light={hover_light}")
    linked_button = next((button for button in sidebar_buttons
                          if button.link), None)
    linked_index = sidebar_buttons.index(linked_button) if linked_button is not None else None
    rebuilt_sidebar = toolbars.sidebar_buttons(set(ui.COMMANDS))
    retained_button = (rebuilt_sidebar[linked_index] if linked_index is not None else None)
    opened = (ui.show_sidebar_flyout(retained_button, linked_index)
              if retained_button is not None else None)
    flyout = ui.sidebar_flyout_layout()
    flyout_hit = None
    flyout_border_dark = first_icon_colors = 0
    if flyout and flyout["cells"]:
        first = flyout["cells"][0]
        flyout_center = ((first[1] + first[3]) * 0.5,
                         (first[2] + first[4]) * 0.5)
        ui.sidebar_flyout_hover_update(*flyout_center)
        flyout_hit = ui.sidebar_flyout_action_at(*flyout_center)
        if _capture_path(bpy, SIDEBAR_FLYOUT_IMAGE):
            panel = flyout["panel"]
            # v4 has a light border. Assert the specified border colour, not the old
            # theme's arbitrary dark-luminance threshold; removing the outline must fail.
            border_pixels = _crop_pixels(bpy, SIDEBAR_FLYOUT_IMAGE,
                (panel[0], panel[1] + 2, panel[0] + 1, panel[3] - 2))
            expected_border = ui.SIDEBAR_TOOLTIP_BORDER[:3]

            flyout_border_dark = sum(all(abs(p[c] - expected_border[c]) < .025 for c in range(3))
                                     for p in border_pixels)
            first_icon_colors = _distinct_colors(
                _crop_pixels(bpy, SIDEBAR_FLYOUT_IMAGE, first[1:]))
    flyout_reflowed = False
    if flyout is not None:
        original_cells = list(ui._sidebar_cells)
        original_region = ui._sidebar_region_box
        ui._sidebar_cells = [(i, x0 + 80.0, y0, x1 + 80.0, y1)
                             for i, x0, y0, x1, y1 in original_cells]
        ui._sidebar_region_box = (original_region[0], original_region[1],
                                  original_region[2] + 80.0, original_region[3])
        try:
            moved = ui.sidebar_flyout_reflow()
            resized = ui.sidebar_flyout_layout()
            window = bpy.context.window
            flyout_reflowed = (moved and resized is not None
                               and resized["panel"][0] >= ui._sidebar_region_box[2]
                               and resized["panel"][0] > flyout["panel"][0]
                               and resized["panel"][2] <= window.width
                               and resized["panel"][3] <= window.height)
        finally:
            ui._sidebar_cells = original_cells
            ui._sidebar_region_box = original_region
            ui.sidebar_flyout_reflow()
    flyout_ok = (opened == getattr(linked_button, "link", None)
                 and flyout is not None and len(flyout["buttons"]) > 1
                 and len({cell[1] for cell in flyout["cells"][:5]}) == 5
                 and flyout_hit is flyout["buttons"][0]
                 and flyout["panel"][0] >= ui._sidebar_overlay_left()
                 and flyout_border_dark > 10 and first_icon_colors > 10
                 and abs((flyout["cells"][0][3] - flyout["cells"][0][1])
                         - toolbars.FLYOUT_CELL) < 0.01
                 and flyout_reflowed)
    flyout_detail = "closed"
    if flyout:
        width = flyout["panel"][2] - flyout["panel"][0]
        cell_width = flyout["cells"][0][3] - flyout["cells"][0][1] if flyout["cells"] else 0
        flyout_detail = (f"{opened}: {len(flyout['buttons'])} icons, "
                          f"panel={width:.1f}, cell={cell_width:.1f}, "
                          f"border={flyout_border_dark}, colors={first_icon_colors}, "
                          f"constant={toolbars.FLYOUT_CELL:.1f}")
    check("sidebar arrow opens a five-column floating icon toolbar", flyout_ok,
          flyout_detail)
    ui.sidebar_flyout_close()
    check("UI report closes its temporary sidebar flyout",
          ui.sidebar_flyout_layout() is None)

    icon_names = set(toolbars.toolbar_data.ICON_NAMES)
    icon_paths = [toolbars.icon_path(name) for name in icon_names]
    icon_root = os.path.realpath(os.path.join(ROOT, "narwhal3d", "icons"))
    confined = bool(icon_paths) and all(
        path is not None
        and os.path.commonpath((icon_root, os.path.realpath(path))) == icon_root
        for path in icon_paths
    )
    check("project icon manifest is complete and confined",
          toolbars.icons_available() and confined,
          f"{sum(path is not None for path in icon_paths)}/{len(icon_names)} in narwhal3d/icons")

    left = ui.left_band_area()
    right = ui.right_band_area()
    view_left = min((area.x for area in views), default=0)
    view_right = max((area.x + area.width for area in views), default=0)
    docks_correct = (left is not None and right is not None
                     and left.x < view_left and right.x >= view_right)
    check("left and right dock areas are on their authored sides", docks_correct,
          f"left={getattr(left, 'x', None)}, views={view_left}..{view_right}, right={getattr(right, 'x', None)}")

    osnap_boxes = ui.get_osnap_panel_boxes()
    left_box = ((left.x, left.y, left.x + left.width, left.y + left.height)
                if left is not None else (0, 0, 0, 0))
    osnap_inside = bool(osnap_boxes) and all(
        box_inside((box[1], box[2], box[3], box[4]), left_box, tolerance=2.0)
        for box in osnap_boxes
    )
    check("Osnap boxes stay inside the left dock", osnap_inside,
          f"{len(osnap_boxes)} boxes")
    # The checkbox state must be VISIBLE: a checked box is accent-filled, an unchecked
    # one white. Sampled just inside the box corner, clear of the tick.
    osnap_rows = ui._osnap_panel_row_state()
    on_row = next((i for i, r in enumerate(osnap_rows) if r[1]), None)
    off_row = next((i for i, r in enumerate(osnap_rows) if not r[1]), None)
    on_px = off_px = []
    osnap_image = os.path.join(ARTIFACTS, "ui_osnap_check.png")
    if on_row is not None and off_row is not None and _capture_path(bpy, osnap_image):
        def corner(i):
            _l, bx0, by0, _bx1, _by1 = osnap_boxes[i]
            cx = bx0 + ui.views.OSNAP_PAD
            cy = by0 + (ui.views.OSNAP_ROW_H - ui.views.OSNAP_BOX) // 2
            return (cx + 2, cy + 2, cx + 4, cy + 4)
        on_px = _crop_pixels(bpy, osnap_image, corner(on_row))
        off_px = _crop_pixels(bpy, osnap_image, corner(off_row))
    on_blue = bool(on_px) and all(p[2] > p[0] + 0.25 for p in on_px)
    off_white = bool(off_px) and all(min(p) > 0.85 for p in off_px)
    check("Osnap checkboxes show their state: checked accent, unchecked white",
          on_blue and off_white,
          f"on={on_px[:1]}, off={off_px[:1]}")

    # The left panel stacks header / tool grid / Osnap list with no overlap, shows
    # every Standard tool at this window size, and its header is the category menu.
    head = ui._left_header_box
    cells = list(ui._sidebar_cells)
    standard_n = len(toolbars.context_buttons("Standard", set(ui.COMMANDS)))
    lowest_cell = min((c[2] for c in cells), default=None)
    highest_cell = max((c[4] for c in cells), default=None)
    highest_osnap = max((b[4] for b in osnap_boxes), default=None)
    stack_ok = (head is not None and cells and osnap_boxes
                and box_inside(head, left_box, tolerance=2.0)
                and highest_cell <= head[1] + 1
                and lowest_cell >= highest_osnap
                and len(cells) == standard_n)
    check("left panel: header, every Standard tool, then Osnap, without overlap",
          stack_ok, f"header={head}, cells={len(cells)}/{standard_n}, "
          f"cell bottom={lowest_cell}, osnap top={highest_osnap}")
    on_head = (head is not None
               and ui.left_header_at((head[0] + head[2]) / 2.0, (head[1] + head[3]) / 2.0))
    off_head = bool(cells) and not ui.left_header_at(
        (cells[0][1] + cells[0][3]) / 2.0, (cells[0][2] + cells[0][4]) / 2.0)
    check("the left header is the category drop-down, and a tool is not", on_head and off_head,
          f"on={on_head}, off={off_head}")
    # Category -> left panel -> command, through the click routes: the strip's click
    # switches the panel, and the panel's first runnable tool starts its command.
    started = None
    want = None
    tf_box = next((b for b in ui.toolbar_tab_boxes() if b[0] == "Transform"), None)
    if bar_region is not None and tf_box is not None:
        ui._click_command_bar(bar_region.x + (tf_box[1] + tf_box[2]) / 2.0,
                              bar_region.y + ui.toolbar_tab_row()[0]
                              - ui.toolbar_tab_row()[1] / 2.0)
        bpy.ops.wm.redraw_timer(type="DRAW_WIN_SWAP", iterations=1)
        for cell in ui._sidebar_cells:
            hit = ui.sidebar_action_at((cell[1] + cell[3]) / 2.0, (cell[2] + cell[4]) / 2.0)
            if hit is not None and hit[1].enabled and hit[2] != "flyout":
                want = ui._sidebar_command_name(hit[1])
                ui.sidebar_click(hit[1])
                started = getattr(app_state.active_command, "name", None)
                break
        app_state.active_command = None
    ui.set_toolbar_tab("Standard")
    bpy.ops.wm.redraw_timer(type="DRAW_WIN_SWAP", iterations=1)
    tf_first = next((ui._sidebar_command_name(b) for b in
                     toolbars.context_buttons("Transform", set(ui.COMMANDS))
                     if b.enabled), None)
    check("clicking Transform, then its first tool, starts that tool's command",
          want is not None and started == want == tf_first,
          f"wanted {want!r} (Transform's first: {tf_first!r}), started {started!r}")

    right_region = _window_region(right) if right is not None else None
    right_layout = (rightpanel.layout(right_region.width, right_region.height, title_h=0)
                    if right_region is not None else None)
    body = right_layout["body"] if right_layout is not None else (0, 0, 0, 0)
    live_body_width = max(0, getattr(right_region, "width", 0) - rightpanel.TAB_STRIP_W)
    drawn_tabs = len(getattr(ui, "_right_tab_boxes", ()))
    right_ok = (rightpanel.tab_names() == EXPECTED_RIGHT_TABS
                and drawn_tabs == len(EXPECTED_RIGHT_TABS)
                and body[2] - body[0] == live_body_width
                and live_body_width > 0)
    check("right dock has exact tabs and a live-width body", right_ok,
          f"{', '.join(rightpanel.tab_names())}; body={body[2] - body[0]}/{live_body_width}")

    # The Layers panel (UI design): title + and ..., a search field that really filters
    # the drawn rows, and a per-row ... that arms the layer menu.
    prev_tab = ui.right_tab_index()
    ui.set_right_tab(0)
    bpy.ops.wm.redraw_timer(type="DRAW_WIN_SWAP", iterations=1)
    rbox = ((right.x, right.y, right.x + right.width, right.y + right.height)
            if right is not None else (0, 0, 0, 0))
    furniture = [ui._layer_search_box, ui._layer_new_btn, ui._layer_menu_btn]
    drawn = all(b is not None and box_inside(b, rbox, tolerance=1.0) for b in furniture)
    n_all = len(ui._layer_row_objs)
    ui.layer_search_focus(True)
    for ch in "zzq":
        ui.layer_search_key("char", ch)
    bpy.ops.wm.redraw_timer(type="DRAW_WIN_SWAP", iterations=1)
    n_none = len(ui._layer_row_objs)
    ui.layer_search_key("esc")
    bpy.ops.wm.redraw_timer(type="DRAW_WIN_SWAP", iterations=1)
    n_back = len(ui._layer_row_objs)
    menu_col = rightpanel.COLUMNS.index("Menu")
    armed = False
    if ui._layer_row_objs:
        ui.layer_panel_click(0, menu_col)
        armed = ui.pending_menu_armed()
        ui._pending_menu = None
    check("Layers panel: search, + and ... drawn; the filter really filters; row ... arms the menu",
          drawn and n_all >= 1 and n_none == 0 and n_back == n_all
          and not ui.layer_search_focused() and armed,
          f"drawn={drawn}, rows {n_all} -> 'zzq' {n_none} -> Esc {n_back}, menu armed={armed}")
    ui.set_right_tab(prev_tab)

    tol_text = ui.statusbar_state().get("tolerance", "")
    want_tol = f"Absolute Tolerance: {float(app_state.model.absolute_tolerance()):.6g}"
    check("status bar shows the document's absolute tolerance",
          tol_text == want_tol and ui.sbar.is_clickable("tolerance"),
          f"{tol_text!r} (want {want_tol!r})")

    caption_rows = tuple(ui._caption_tree())
    implemented_modes = tuple(
        name for name, _key, implemented, _shading in ui.views.DISPLAY_MODES if implemented)

    def has_mode_slot(rows):
        for row in rows:
            if row[0] == "item" and row[1] == ui.views.DISPLAY_MODE_PLACEHOLDER:
                return True
            if row[0] == "popup" and has_mode_slot(row[3]):
                return True
        return False

    mode_slot = has_mode_slot(caption_rows)
    check("viewport title menu exposes all implemented display modes",
          mode_slot and implemented_modes == ("Wireframe", "Shaded", "Rendered", "Ghosted"),
          ", ".join(implemented_modes))

    active_view = ui.active_pane_area()
    active_region = _window_region(active_view) if active_view is not None else None
    arrow_box = None
    arrow_hit = None
    arrow_dark = arrow_colors = 0
    if active_view is not None and active_region is not None:
        title_box = ui._title_hit_rect(active_view, active_region)
        local_arrow = ui.views.title_arrow_rect(title_box)
        if local_arrow is not None:
            arrow_box = (active_region.x + local_arrow[0],
                         active_region.y + local_arrow[1],
                         active_region.x + local_arrow[2],
                         active_region.y + local_arrow[3])
            center = ((arrow_box[0] + arrow_box[2]) * 0.5,
                      (arrow_box[1] + arrow_box[3]) * 0.5)
            arrow_hit = ui.pane_title_arrow_at(*center)
            if _capture_path(bpy, VIEWPORT_ARROW_IMAGE):
                arrow_pixels = _crop_pixels(bpy, VIEWPORT_ARROW_IMAGE, arrow_box)
                arrow_dark, _unused = _luma_counts(arrow_pixels, dark=0.45)
                arrow_colors = _distinct_colors(arrow_pixels)
    check("viewport title arrow is visible and owns its complete button target",
          arrow_box is not None and arrow_hit is not None
          and ui._pane_key(arrow_hit[0]) == ui._pane_key(active_view)
          and arrow_dark > 3 and arrow_colors >= 3,
          f"box={arrow_box}, dark={arrow_dark}, colors={arrow_colors}")

    # A selected curve automatically shows its control points. Those markers are a
    # later POST_PIXEL pass than the Print dialog and used to repaint over its white
    # sheet, making the preview look as if it contained extra objects. Put a circle
    # directly behind the sheet centre so this gate cannot pass by accidental layout.
    print_ok = False
    print_detail = "Top viewport unavailable"
    top_view = next((area for area in views if ui.pane_label(area) == "Top"), None)
    top_region = _window_region(top_view) if top_view is not None else None
    created_names = []
    if top_view is not None and top_region is not None:
        try:
            import bpy_extras.view3d_utils as view3d_utils
            from mathutils import Vector

            ui.set_active_pane(top_view)
            dialog_state = ui.printdialog.DialogState()
            dialog_layout = ui.printdialog.layout(
                top_region.width, top_region.height, ui._ui_scale(), dialog_state)
            page_w, page_h = ui.print2d.page_size(dialog_state.setup())
            sheet = ui.printdialog.page_rect(dialog_layout.preview, page_w, page_h)
            sheet_center = (sheet.x + sheet.w * 0.5, sheet.y + sheet.h * 0.5)
            top_space = next(space for space in top_view.spaces if space.type == "VIEW_3D")
            center = view3d_utils.region_2d_to_location_3d(
                top_region, top_space.region_3d, sheet_center, Vector((0.0, 0.0, 0.0)))
            before_names = {obj.name for obj in bpy.data.objects}
            if app_state.active_command is not None:
                app_state.cancel()
            for line in ("Circle", f"w{center.x},{center.y},0", "5"):
                app_state.feed_line(line)
            created_names = sorted({obj.name for obj in bpy.data.objects} - before_names)
            for obj in bpy.context.selected_objects:
                obj.select_set(False)
            for name in created_names:
                bpy.data.objects[name].select_set(True)
            opened_print = ui.open_print_dialog()
            selected_page = ui._print_dialog.get("page") if ui._print_dialog else None
            selected_strokes = len(selected_page.strokes) if selected_page is not None else -1
            captured = opened_print and _capture_path(bpy, PRINT_SELECTION_IMAGE)
            leaked_markers = -1
            if captured and selected_page is not None:
                live_layout = ui._print_dialog_layout(top_region)
                live_sheet = ui.printdialog.page_rect(
                    live_layout.preview, selected_page.width_mm, selected_page.height_mm)
                pixels = _crop_pixels(
                    bpy, PRINT_SELECTION_IMAGE,
                    (top_region.x + live_sheet.x, top_region.y + live_sheet.y,
                     top_region.x + live_sheet.x + live_sheet.w,
                     top_region.y + live_sheet.y + live_sheet.h))
                target = ui.CONTROL_POINT_COLOR[:3]
                leaked_markers = sum(
                    max(abs(rgb[i] - target[i]) for i in range(3)) <= 0.12
                    for rgb in pixels)
            for obj in bpy.context.selected_objects:
                obj.select_set(False)
            ui._print_dialog_refresh()
            clear_page = ui._print_dialog.get("page") if ui._print_dialog else None
            clear_strokes = len(clear_page.strokes) if clear_page is not None else -2
            print_ok = (opened_print and captured and selected_strokes == clear_strokes
                        and leaked_markers == 0)
            print_detail = (f"strokes selected/clear={selected_strokes}/{clear_strokes}, "
                            f"control-point pixels on sheet={leaked_markers}")
        except Exception as exc:  # noqa: BLE001
            print_detail = repr(exc)
        finally:
            ui.close_print_dialog()
            for obj in bpy.context.selected_objects:
                obj.select_set(False)
            if created_names:
                app_state.ctx.undo_last()
    check("selected curves do not add content or overlays to unchecked Print preview",
          print_ok, print_detail)

    # FilletEdge used to make the first click select the whole solid, then convert the
    # second edge click to a CPlane point. A real 3-D edge above that plane was therefore
    # rejected as "not on an edge". Drive the actual click-release route at a known exact
    # box edge: one ordinary click must identify both owner and stable edge id.
    fillet_ok = False
    fillet_detail = "Top viewport unavailable"
    fillet_names = []
    fillet_view = None
    fillet_executed = False
    if top_view is not None and top_region is not None:
        try:
            import bpy_extras.view3d_utils as fillet_view3d
            from mathutils import Euler as FilletEuler, Vector as FilletVector

            if app_state.active_command is not None:
                app_state.cancel()
            app_state.feed_line("SelNone")
            ui.clear_subobject_selection()
            ui.set_active_pane(top_view)
            top_space = next(space for space in top_view.spaces if space.type == "VIEW_3D")
            fillet_view = (top_space.region_3d.view_location.copy(),
                           top_space.region_3d.view_distance,
                           top_space.region_3d.view_rotation.copy())
            before_names = {obj.name for obj in bpy.data.objects}
            for line in ("Box", "w300,300,0", "w320,320,0", "10"):
                app_state.feed_line(line)
            fillet_names = sorted({obj.name for obj in bpy.data.objects} - before_names)
            box_name = fillet_names[0] if fillet_names else None
            top_space.region_3d.view_location = FilletVector((310.0, 310.0, 0.0))
            top_space.region_3d.view_distance = 60.0
            # In wireframe, Top projects upper and lower box edges onto each other.
            # A slight tilt makes this a genuine unambiguous one-click edge pick.
            top_space.region_3d.view_rotation = FilletEuler((0.35, 0.25, 0.0)).to_quaternion()
            top_space.region_3d.update()
            parts = ui._brep_parts_all().get(box_name, {}) if box_name else {}
            top_edges = [
                (edge_id, polyline) for edge_id, polyline in parts.get("edges", ())
                if polyline and all(abs(point[2] - 10.0) < 1e-6 for point in polyline)
            ]
            edge_id, polyline = top_edges[0] if top_edges else (None, ())
            edge_point = (tuple((polyline[0][i] + polyline[1][i]) * 0.5
                                for i in range(3)) if len(polyline) == 2
                          else polyline[len(polyline) // 2] if polyline else None)
            screen_point = (fillet_view3d.location_3d_to_region_2d(
                top_region, top_space.region_3d, FilletVector(edge_point))
                            if edge_point is not None else None)
            screen_hit = (ui.pick_brep_part(top_view, top_space, top_region,
                                            float(screen_point.x), float(screen_point.y))
                          if screen_point is not None else None)
            app_state.feed_line("FilletEdge")
            click_candidates = []
            if screen_point is not None:
                click = (float(screen_point.x), float(screen_point.y))
                # Inspect without accepting a diagnostic pick: only release below may
                # bind the owner. Overlapping edges correctly require a choice menu.
                click_candidates = [candidate.key for candidate in ui.pick_candidates.at(
                    ui, top_view, top_space, top_region, *click, mode="edge")]
                ui._sel_drag = {"pane": ui._pane_key(top_view), "start": click,
                                "now": click, "shift": False, "ctrl": False,
                                "active": False}
                ui._sel_drag_end()
            fillet_cmd = app_state.active_command
            selected_whole = sorted(ui.selected_display_names())
            selected_edge_yellow = 0
            handle_label_white = 0
            if screen_point is not None and _capture_path(bpy, FILLET_SELECTION_IMAGE):
                sx, sy = float(screen_point.x), float(screen_point.y)
                pixels = _crop_pixels(
                    bpy, FILLET_SELECTION_IMAGE,
                    (top_region.x + sx - 30, top_region.y + sy - 30,
                     top_region.x + sx + 30, top_region.y + sy + 30))
                yellow = ui.SUBOBJECT_COLOR[:3]
                selected_edge_yellow = sum(
                    max(abs(rgb[i] - yellow[i]) for i in range(3)) <= 0.15
                    for rgb in pixels)
                handle_boxes = [record for record in ui.edge_handles.boxes()
                                if record['id'][1] == edge_id
                                and top_region.x <= record['grip'][0] < top_region.x + top_region.width
                                and top_region.y <= record['grip'][1] < top_region.y + top_region.height]
                label_pixels = (_crop_pixels(bpy, FILLET_SELECTION_IMAGE, handle_boxes[0]['label'])
                                if handle_boxes else [])
                # Radius labels use theme-aware viewport text, not fixed white.
                handle_label_white = sum(max(rgb) < .45 for rgb in label_pixels)
            picked_edges = list(getattr(fillet_cmd, "_edges", ()))
            picked_args = list(getattr(fillet_cmd, "args", ()))
            owner_name = getattr(fillet_cmd, "_owner_name", None)
            selected_ok = (box_name is not None and edge_id is not None
                           and click_candidates == [(box_name, "Edge", edge_id)]
                           and getattr(fillet_cmd, "name", None) == "FilletEdge"
                           and picked_args == [] and owner_name == box_name
                           and picked_edges == [edge_id] and not selected_whole
                           and selected_edge_yellow > 5 and handle_label_white > 5
                           and fillet_cmd.prompt.startswith("Select edges to fillet."))
            result_name = None
            result_types = {}
            airtight = False
            edit_phase = False
            handles = ()
            preview_exact = False
            contour_exposed = False
            contour_detail = "no propagated contour tested"
            if selected_ok:
                from narwhal3d import kernel as fillet_kernel

                app_state.feed_line("")
                edit_cmd = app_state.active_command
                edit_phase = (edit_cmd is fillet_cmd
                              and fillet_cmd.phase == fillet_cmd.EDIT_HANDLES)
                handles = fillet_cmd.handle_records()
                original_still_present = app_state.ctx.geom_by_name(box_name) is not None
                app_state.feed_line("Preview=Yes")
                preview_geom = fillet_cmd.preview_geometry()
                preview_master = fillet_kernel.master_of(preview_geom)
                occt = ui.bridge._occt()
                preview_exact = (preview_master is not None and occt is not None
                                 and occt.is_airtight(preview_master)
                                 and original_still_present)
                app_state.feed_line("")
                fillet_executed = True
                result_names = sorted({obj.name for obj in bpy.data.objects} - before_names)
                result_name = result_names[0] if len(result_names) == 1 else None
                result_geom = (app_state.ctx.geom_by_name(result_name)
                               if result_name is not None else None)
                result_master = fillet_kernel.master_of(result_geom)
                if result_master is not None and occt is not None:
                    result_types = occt.face_types(result_master)
                    airtight = occt.is_airtight(result_master)

                result_parts = (ui._brep_parts_all().get(result_name, {})
                                if result_name is not None else {})
                propagated = None
                for candidate_id, candidate_line in result_parts.get("edges", ()):
                    if not candidate_line:
                        continue
                    try:
                        affected = set(ui.bridge.bevel_affected_edges_occt(
                            result_geom, 1.0, [candidate_id]))
                    except Exception:  # noqa: BLE001
                        continue
                    if len(affected) <= 1:
                        continue
                    candidate_point = (tuple((candidate_line[0][i] + candidate_line[1][i]) * 0.5
                                             for i in range(3))
                                       if len(candidate_line) == 2
                                       else candidate_line[len(candidate_line) // 2])
                    candidate_screen = fillet_view3d.location_3d_to_region_2d(
                        top_region, top_space.region_3d, FilletVector(candidate_point))
                    if candidate_screen is None:
                        continue
                    candidate_hit = ui.pick_brep_part(
                        top_view, top_space, top_region,
                        float(candidate_screen.x), float(candidate_screen.y))
                    if candidate_hit == (result_name, "Edge", candidate_id):
                        propagated = (candidate_id, candidate_screen, affected)
                        break
                if propagated is not None:
                    candidate_id, candidate_screen, affected = propagated
                    app_state.feed_line("FilletEdge")
                    contour_click = ui._answer_edge_prompt_with_click(
                        top_view, top_space, top_region,
                        float(candidate_screen.x), float(candidate_screen.y))
                    contour_cmd = app_state.active_command
                    shown = {edge_id for _name, edge_id in contour_cmd.edge_selection_keys()}
                    yellow_counts = []
                    if contour_click and _capture_path(bpy, FILLET_CONTOUR_IMAGE):
                        edge_lines = dict(result_parts.get("edges", ()))
                        for affected_id in sorted(affected):
                            line = edge_lines[affected_id]
                            point = (tuple((line[0][i] + line[1][i]) * 0.5 for i in range(3))
                                     if len(line) == 2 else line[len(line) // 2])
                            screen = fillet_view3d.location_3d_to_region_2d(
                                top_region, top_space.region_3d, FilletVector(point))
                            if screen is None:
                                yellow_counts.append(0)
                                continue
                            pixels = _crop_pixels(
                                bpy, FILLET_CONTOUR_IMAGE,
                                (top_region.x + float(screen.x) - 10,
                                 top_region.y + float(screen.y) - 10,
                                 top_region.x + float(screen.x) + 10,
                                 top_region.y + float(screen.y) + 10))
                            yellow_counts.append(sum(
                                max(abs(rgb[i] - ui.SUBOBJECT_COLOR[i]) for i in range(3)) <= 0.15
                                for rgb in pixels))
                    contour_exposed = (contour_click and getattr(contour_cmd, "_edges", [])
                                       == [candidate_id] and shown == affected
                                       and yellow_counts and min(yellow_counts) > 2)
                    contour_detail = (f"clicked={candidate_id}, affected={sorted(affected)}, "
                                      f"shown={sorted(shown)}, yellow={yellow_counts}")
                    app_state.cancel()
            fillet_ok = (selected_ok and edit_phase and len(handles) == 2
                         and preview_exact and app_state.active_command is None
                         and airtight and result_types.get("CYLINDER", 0) >= 1
                         and contour_exposed)
            fillet_detail = (f"box={box_name}, expected edge={edge_id}, "
                             f"screen hit={screen_hit}, candidates={click_candidates}, "
                             f"owner={owner_name}, args={picked_args}, edges={picked_edges}, "
                             f"whole selection={selected_whole}, yellow={selected_edge_yellow}, "
                             f"radius label ink={handle_label_white}, edit={edit_phase}, "
                             f"handles={len(handles)}, preview exact={preview_exact}, "
                             f"result={result_name}, types={result_types}, airtight={airtight}, "
                             f"contour=({contour_detail})")
        except Exception as exc:  # noqa: BLE001
            fillet_detail = repr(exc)
        finally:
            if app_state.active_command is not None:
                app_state.cancel()
            app_state.feed_line("SelNone")
            if fillet_names:
                app_state.ctx.undo_last()
                if fillet_executed:
                    app_state.ctx.undo_last()
            if fillet_view is not None:
                top_space.region_3d.view_location = fillet_view[0]
                top_space.region_3d.view_distance = fillet_view[1]
                top_space.region_3d.view_rotation = fillet_view[2]
                top_space.region_3d.update()
    check("FilletEdge selects a viable 3-D edge in one click without preselecting its solid",
          fillet_ok, fillet_detail)

    registered, operator_total = _registered_operator_state(ui, bpy)
    check("Narwhal operator namespace is registered",
          operator_total > 0 and registered == operator_total,
          f"{registered}/{operator_total} narwhal.* operators")
    native_properties = (
        "narwhal_app_drawn" in bpy.types.Collection.bl_rna.properties
        and "narwhal_boundary_wires" in bpy.types.Mesh.bl_rna.properties
    )
    check("native Narwhal performance and boundary properties are available",
          native_properties)

    metadata = narwhal3d.bl_info
    metadata_ok = (
        metadata.get("name") == "Narwhal 3D"
        and "Narwhal 3D" in metadata.get("author", "")
        and "Narwhal 3D" in metadata.get("description", "")
        and toolbars.container_name() == "Narwhal 3D"
        and toolbars.sidebar_name() == "Narwhal Tools"
    )
    check("visible product and add-on metadata says Narwhal 3D", metadata_ok,
          metadata.get("name", "missing"))

    assistant_index = rightpanel.tab_names().index("AI Assistant")
    ui.set_right_tab(assistant_index)
    bpy.ops.wm.redraw_timer(type="DRAW_WIN_SWAP", iterations=2)
    assistant_layout = ui._ai.get("lay")
    assistant_state = ui.ai_assistant_state()
    assistant_ok = (assistant_layout is not None
                    and "connection" in assistant_layout
                    and "providers" not in assistant_layout
                    and len(assistant_layout.get("buttons", ())) == 3
                    and assistant_layout["transcript"][3] > assistant_layout["transcript"][1]
                    and assistant_layout["input"][3] > assistant_layout["input"][1]
                    and assistant_state.include_selection
                    and assistant_state.status == "disconnected")
    check("AI Assistant tab draws its honest local chat shell", assistant_ok,
          "connection status, selection context, clipped transcript, input, controls")

    check("window screenshot captured", _capture(bpy), "artifacts/ui.png")

    passed = sum(ok for ok, _label, _detail in checks)
    total = len(checks)
    lines = ["Narwhal 3D public UI report"]
    for ok, label, detail in checks:
        suffix = f" — {detail}" if detail else ""
        lines.append(f"{'PASS' if ok else 'FAIL'} {label}{suffix}")
    lines.append(f"{passed}/{total} checks passed")
    report = "\n".join(lines) + "\n"
    os.makedirs(ARTIFACTS, exist_ok=True)
    with open(REPORT_PATH, "w", encoding="utf-8") as stream:
        stream.write(report)
    print(report, end="")
    print("PUBLIC UI REPORT DONE")
    sys.stdout.flush()


def _finish(layout_was_ready):
    import bpy

    try:
        _inspect(layout_was_ready)
    except Exception as exc:  # noqa: BLE001
        os.makedirs(ARTIFACTS, exist_ok=True)
        report = ("Narwhal 3D public UI report\n"
                  f"FAIL reporter completed cleanly — {exc!r}\n"
                  "0/1 checks passed\n")
        with open(REPORT_PATH, "w", encoding="utf-8") as stream:
            stream.write(report)
        print(report, end="")
        print("PUBLIC UI REPORT DONE")
        sys.stdout.flush()
    finally:
        bpy.ops.wm.quit_blender()


def start():
    """Poll for the authored layout, report at readiness or at the bounded deadline."""
    import bpy

    state = {"polls": 0}

    def poll():
        state["polls"] += 1
        ready = _layout_ready()
        if ready or state["polls"] >= MAX_POLLS:
            _finish(ready)
            return None
        return POLL_SECONDS

    bpy.app.timers.register(poll, first_interval=POLL_SECONDS)


if __name__ == "__main__":
    start()
