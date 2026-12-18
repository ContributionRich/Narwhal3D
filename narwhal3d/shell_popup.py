"""Title-anchored shell menus; no command execution and no eager Blender imports.

Integration (all coordinates are WINDOW pixels, y up)::

    register()  # after the other shell draw handlers, so menus paint last
    open(rows, (title_left, title_bottom), title, callback)
    if handle_event(event):  # UNCONDITIONALLY before pickers/navigation/shortcuts
        return {'RUNNING_MODAL'}
    unregister()

``callback(action, explanation)`` receives ``(row['action'], None)`` for an
available leaf, or ``(None, '<label>: not implemented yet')`` for an unavailable
one. An optional row ``explanation`` overrides that message. Separators never
activate. Children remain browsable even when their parent is unavailable.
The caller converts ``ui._caption_tree()`` using ``views.caption_action`` and
captures the target viewport in its callback; this module never consults the
current viewport to execute an action.

Painting: with the native painter (Linux) Rust encodes the whole open popup as one
Draw-list ABI 4 list (``narwhal_popup_draw_list``) that is published to window layer
3 on every change, so no draw handler exists. Hosts without the painter paint Rust's
items in ``draw(context)``, which ``register`` installs as a POST_PIXEL handler.
``open`` accepts optional ``context``, ``window_size`` and ``scale`` keywords.
For bpy-free tests use ``native_popup.NativePopup`` directly.
Keep routing events after dismissal: matching mouse/key releases are consumed.

MEASURED: v4 HTML .popup CSS and title.onclick define the anchor, palette,
minimum width, padding, radius and height limit. OURS: adjacent stacked submenus,
keyboard navigation, scroll buttons and click-through protection. Python is
Blender event glue: it retains Python action payloads/callbacks, BLF shortcut
measurement and (non-native hosts only) GPU/BLF item dispatch. The runtime factory uses persistent Rust popup state
exclusively; missing/invalid ui_core fails explicitly, with no Python fallback.
"""
from __future__ import annotations

from .native_popup import ReleaseEscrow


# Other metrics live only in popup.rs.
FONT_SIZE = 12.0
ANCHOR_GAP = 3.0
#: Native painter window layer (stage 1, after host overlays): menus paint last.
PAINTER_LAYER, PAINTER_STAGE = 3, 1

from . import native_popup_paint as _native_popup_paint


def _intersection(a, b):
    return _native_popup_paint.rect_intersect(a, b)


def _make_model(window_size, scale=1.0, measure=None):
    from .native_popup import model
    return model(window_size, scale, measure)


_model = None
_window = None
_handlers = []
# Emergency-only escrow after an owner fails. Its policy is Rust (ReleaseGuard).
_failure_releases = ReleaseEscrow()


def _report_failure(exc):
    message = f'Popup failed ({type(exc).__name__}: {exc}); not replayed'
    try:
        from . import ui
        ui.app_state.log(message)
    except Exception:
        import sys
        print(message, file=sys.stderr)


def _detach_failed(model, releases, exc, event=None, was_open=False):
    global _model
    # An activation callback may have published a replacement before raising.
    if _model is model:
        _model = None
        try:
            _failure_releases.adopt(releases, event, was_open)
        except Exception as escrow_exc:
            _report_failure(escrow_exc)
    try:
        model.dispose()
    except Exception:
        pass  # Reporting/cleanup must not kill the command-input modal either.
    _report_failure(exc)
    _redraw()


def _redraw():
    if _window is not None:
        _publish()
        for area in _window.screen.areas:
            area.tag_redraw()


def _native():
    from . import native_painter
    return native_painter.enabled()


def _theme():
    from . import design
    color = lambda name: design.rgb01(getattr(design, name))
    return _native_popup_paint.theme({
        'chip_radius': design.CHIP_RADIUS,
        'menu_bg': color('MENU_BG'),
        'border_strong': color('BORDER_STRONG'),
        'border': color('BORDER'),
        'accent': color('ACCENT'),
        'text': color('TEXT'),
        'text_muted': color('TEXT_MUTED'),
        'text_disabled': color('TEXT_DISABLED'),
        'bar_text_strong': color('BAR_TEXT_STRONG'),
        'danger_normal': (208 / 255, 77 / 255, 93 / 255, 1.0),
        'danger_selected': (1.0, 0.85, 0.87, 1.0),
    })


def _publish():
    """Native painter: hand the runtime the popup's whole-window list from Rust (or
    clear it). Python only forwards bytes; a failure detaches the popup by name."""
    if _window is None or not _native():
        return
    from . import native_painter, ui
    model, data = _model, None
    releases = set()
    try:
        if model is not None and model.is_open:
            releases = set(model._releases)
            size = (_window.width, _window.height)
            model.resize(size)
            data = model.draw_list(_theme(), size, PAINTER_STAGE, ui._DEFAULT_FONT_ID)
        native_painter.publish(_window, PAINTER_LAYER, data)
    except Exception as exc:
        native_painter.publish(_window, PAINTER_LAYER, None)
        if model is not None:
            _detach_failed(model, releases, exc)


def open(rows, anchor, title, callback, *, context=None, window_size=None, scale=None):
    """Open in context.window (defaults to bpy.context); return the model.

    With explicit window_size, context may be omitted for pure callers. Runtime
    callers should pass context or omit window_size, to bind to the owner window.
    """
    global _model, _window
    if context is None and window_size is None:
        import bpy
        context = bpy.context
    window = getattr(context, 'window', None)
    if window is not None:
        # An overlap pick can be the first popup in a fresh session. Do not open
        # an input-consuming model before its paint handlers exist.
        register()
    if window_size is None:
        window_size = (window.width, window.height)
    measure = None
    if context is not None:
        from . import ui, uiscale
        measure = ui._text_width
        if scale is None:
            scale = uiscale.current()
    model = _make_model(window_size, 1.0 if scale is None else scale, measure)
    try:
        model.open(rows, anchor, title, callback)
        if _model is not None and _window == window and not getattr(_model, 'failed', False):
            model.inherit_releases(_model)
    except BaseException:
        model.dispose()
        raise
    _redraw()
    if _model is not None:
        _model.dispose()
    if _window != window:
        _failure_releases.clear()
    _model, _window = model, window
    _redraw()
    return model


def is_open():
    return _model is not None and _model.is_open


def close():
    model = _model
    if model is not None:
        releases = set()
        try:
            releases = set(model._releases)
            model.close()
        except Exception as exc:
            _detach_failed(model, releases, exc)
        else:
            _redraw()


def handle_event(event, context=None):
    """Call before ANY picker, even when is_open() is false (release shielding)."""
    if _model is None and not _failure_releases:
        return False
    if _window is not None:
        if context is None:
            import bpy
            context = bpy.context
        if context.window != _window:
            return False
    guarded = _failure_releases.filter(event.type, event.value)
    model = _model
    if model is None:
        return guarded
    releases = set()
    was_open = model.is_open
    try:
        # Snapshot BEFORE resize/event: a native failure destroys the owner, and
        # its partially mutated state must never be read back or replayed.
        releases = set(model._releases)
        if _window is not None:
            model.resize((_window.width, _window.height))
        return model.handle_event(event) or guarded
    except Exception as exc:
        # The failing press itself also belongs to the popup, even when resize
        # failed before Rust saw it. Rust decides what is escrowed (ReleaseGuard).
        _detach_failed(model, releases, exc, event, was_open)
        return True
    finally:
        if event.type not in {'TIMER', 'TIMER0', 'TIMER1', 'TIMER2'}:
            _redraw()


def _safe_draw(context, window_level=False):
    """Contain registered draw-handler failures just like modal-event failures."""
    model = _model
    if model is None or (_window is not None and context.window != _window):
        return
    releases = set()
    try:
        if not model.is_open:
            return
        releases = set(model._releases)
        draw(context, window_level)
    except Exception as exc:
        _detach_failed(model, releases, exc)


def draw(context, window_level=False):
    """Host painter (platforms without the native painter): paint Rust's items."""
    if not is_open() or (_window is not None and context.window != _window):
        return
    model = _model
    import blf
    import gpu
    from . import ui
    region = ui._overlay_paint_region(True) if window_level else context.region
    if region is None or region.type != 'WINDOW' or region.width <= 0 or region.height <= 0:
        return
    model.resize((region.width, region.height) if window_level else
                 (context.window.width, context.window.height))
    shader = ui._uniform_color_shader()
    if shader is None:
        return
    items = model.paint_items(_theme(), (region.x, region.y, region.x + region.width,
                                         region.y + region.height))
    font = ui._DEFAULT_FONT_ID
    previous = gpu.state.blend_get()
    gpu.state.blend_set('ALPHA')
    try:
        for kind, rect_box, (ox, oy), font_size, radius, ink, border_ink, label in items:
            if kind == _native_popup_paint.ITEM_KIND_PANEL_BG:
                shader.bind()
                ui._draw_round_rect(shader, *rect_box, radius, ink,
                                    border=border_ink, border_width=font_size)
            elif kind in (_native_popup_paint.ITEM_KIND_SEPARATOR,
                          _native_popup_paint.ITEM_KIND_SELECTED_ROW):
                shader.bind()
                ui._draw_rect(shader, *rect_box, ink)
            else:
                blf.enable(font, blf.CLIPPING)
                try:
                    blf.clipping(font, *rect_box)
                    ui._draw_text(ox, oy, label, font_size, ink)
                finally:
                    blf.disable(font, blf.CLIPPING)
    finally:
        gpu.state.blend_set(previous)


def _draw_current():
    import bpy
    _safe_draw(bpy.context)


def _draw_window():
    import bpy
    _safe_draw(bpy.context, window_level=True)


def register():
    """Install POST_PIXEL handlers once, after other shell overlays. With the native
    painter there are none: the list is published on every change (`_publish`)."""
    if _handlers or _native():
        return
    import bpy
    try:
        window_type = getattr(bpy.types, 'Window', None)
        if window_type is not None and hasattr(window_type, 'draw_handler_add'):
            _handlers.append((window_type, window_type.draw_handler_add(_draw_window, (), 'POST_PIXEL')))
        else:
            for space in (bpy.types.SpaceView3D, bpy.types.SpaceInfo):
                token = space.draw_handler_add(_draw_current, (), 'WINDOW', 'POST_PIXEL')
                _handlers.append((space, token))
    except Exception:
        unregister()
        raise


def unregister():
    """Remove handlers and forget all owner/model state; safe to call twice."""
    global _model, _window
    close()
    import bpy
    for space, token in _handlers:
        if space is getattr(bpy.types, 'Window', None):
            space.draw_handler_remove(token)
        else:
            space.draw_handler_remove(token, 'WINDOW')
    _handlers.clear()
    if _model is not None:
        _model.dispose()
    _model = None
    _publish()
    _window = None
    _failure_releases.clear()
