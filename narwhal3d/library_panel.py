"""Library dock host UI: native ui_core state/routing + library_core catalogue.

No demo data, no Python fallback. Interaction state, event routing, hover
animation, drag ghost geometry, menus, form flow, and draw layout live in
`native/ui_core` (Library Panel ABI 1, #388). Python keeps only ctypes FFI,
file dialogs, Blender image/GPU/BLF painting, and exact-placement insertion.
"""
from __future__ import annotations
import ctypes as C, json, sys, time
from pathlib import Path
from . import design, filedialog, native_library, native_text_layout, native_textfield, shell_popup, textfield

_OP_RESET, _OP_SET_HOVER, _OP_HOVER_TICK, _OP_OPEN_FORM = 0, 1, 2, 3
_OP_CLOSE_FORM, _OP_FORM_SUBMIT_PLAN, _OP_BUILD_MENU, _OP_SET_CATEGORY = 4, 5, 6, 7
_OP_STOP_DRAG, _OP_GHOST_RECT, _OP_HANDLE_EVENT, _OP_PLAN_DRAW = 8, 9, 10, 11
_OP_SET_TOOLTIP_BOX, _OP_REGISTER_HITS = 12, 14

_lib_bound = None
_panel_handle = 0
_store = None
_catalog = {'categories': [], 'assets': []}
_query = None
_category = None
_scroll = 0.0
_hits = {}
_tiles = []
_region = None
_panel_box = None
_form = None
_focus = False
_drag = None
_ghost_handles = []
_textures = {}
_pending_images = []
_notice = 'Click or drag a tile to insert · Right-click for options'
_loaded = False
_busy = False
_hover = None
_hover_control = None
_hover_states = {}
_tooltip_ready = False
_tooltip_box = None
_load_error = None
_native_job = None
_asset_loading = False


def _native():
    global _lib_bound, _panel_handle
    lib = native_textfield.library()
    if lib is not _lib_bound:
        try:
            lib.narwhal_ui_library_panel_abi.argtypes, lib.narwhal_ui_library_panel_abi.restype = [], C.c_uint32
            if lib.narwhal_ui_library_panel_abi() != 1:
                raise RuntimeError('library panel ABI mismatch')
            lib.narwhal_ui_library_panel_create.argtypes, lib.narwhal_ui_library_panel_create.restype = [C.POINTER(C.c_uint64)], C.c_uint32
            lib.narwhal_ui_library_panel_destroy.argtypes, lib.narwhal_ui_library_panel_destroy.restype = [C.c_uint64], C.c_uint32
            lib.narwhal_ui_library_panel_call.argtypes = [C.c_uint64, C.c_uint32, C.c_void_p, C.c_size_t, C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t)]
            lib.narwhal_ui_library_panel_call.restype = C.c_uint32
        except (AttributeError, OSError, RuntimeError) as exc:
            raise RuntimeError(f'native library panel ABI 1 unavailable: {exc}') from exc
        _lib_bound, _panel_handle = lib, 0
    if not _panel_handle:
        h = C.c_uint64(0)
        st = int(lib.narwhal_ui_library_panel_create(C.byref(h)))
        if st != 0 or not h.value:
            raise RuntimeError(f'narwhal_ui_library_panel_create failed (status={st})')
        _panel_handle = int(h.value)
    return lib, _panel_handle


def _call(op: int, payload: dict | None = None) -> dict:
    lib, handle = _native()
    raw = json.dumps(payload or {}, allow_nan=False).encode('utf-8')
    src, cap = C.create_string_buffer(raw, len(raw)), 1024
    for _ in range(4):
        out, needed = C.create_string_buffer(cap), C.c_size_t(0)
        st = int(lib.narwhal_ui_library_panel_call(handle, op, src, len(raw), out, cap, C.byref(needed)))
        if st == 0:
            return json.loads(out.raw[:needed.value].decode('utf-8'))
        if st == 3 and needed.value > cap:
            cap = int(needed.value)
            continue
        raise RuntimeError(f'narwhal_ui_library_panel_call(op={op}) failed (status={st})')
    raise RuntimeError(f'narwhal_ui_library_panel_call(op={op}) exceeded sizing retries')


def store():
    global _store
    if _store is None:
        _store = native_library.LibraryStore()
    return _store


def field():
    global _query
    if _query is None:
        _query = textfield.TextField('', max_chars=256)
    return _query


def _ui():
    from . import ui
    return ui


def _asset_by_id(asset_id):
    return next((a for a in _catalog['assets'] if a['id'] == asset_id), None) if asset_id else None


def _ensure_hover_timer():
    import bpy
    if not bpy.app.timers.is_registered(_hover_tick):
        bpy.app.timers.register(_hover_tick, first_interval=1 / 60)


def _sync_hover(res):
    global _hover, _hover_states, _tooltip_ready, _tooltip_box
    if 'hover_states' in res:
        _hover_states = {k: int(v) for k, v in res['hover_states'].items()}
    if 'tooltip_ready' in res:
        _tooltip_ready = bool(res['tooltip_ready'])
    if 'tooltip_box' in res:
        _tooltip_box = tuple(res['tooltip_box']) if res['tooltip_box'] is not None else None
    if 'hover_asset_id' in res:
        asset = _asset_by_id(res['hover_asset_id'])
        bounds = res.get('hover_bounds')
        _hover = (asset, tuple(bounds)) if asset is not None and bounds is not None else None


def _hover_tick():
    ui = _ui()
    active = ui.rightpanel.TABS[ui.right_tab_index()].name == 'Library'
    res = _call(_OP_HOVER_TICK, {'active': active, 'popup_open': bool(shell_popup.is_open()), 'now': time.monotonic()})
    _sync_hover(res)
    if res['changed']:
        ui._tag_redraw_bands()
    return res['next_interval']


def _set_hover(hovered, point=None, *, clear_states=False):
    res = _call(_OP_SET_HOVER, {
        'asset_id': hovered[0]['id'] if hovered else None,
        'bounds': list(hovered[1]) if hovered else None,
        'point': list(point) if point is not None else None,
        'now': time.monotonic(), 'clear_states': clear_states,
    })
    _sync_hover(res)
    if res['redraw']:
        _ui()._tag_redraw_bands()
    if res['start_timer']:
        _ensure_hover_timer()


def refresh():
    global _catalog, _loaded, _category
    _catalog = store().catalog(field().text, _category)
    if _category is not None and not any(c['id'] == _category for c in _catalog['categories']):
        _category = None
        _call(_OP_SET_CATEGORY, {'category': None, 'for_form': False, 'reset_scroll': False})
        _catalog = store().catalog(field().text)
    _set_hover(None, clear_states=True)
    _loaded = True


def _message(text):
    global _notice
    _notice = str(text)
    ui = _ui()
    ui.app_state.log('Library: ' + _notice)
    ui.redraw_cmdbar()
    ui._tag_redraw_bands()
    ui._tag_redraw_viewports()


def _schedule(fn):
    """Leave the current event before host dialogs/capture or document publication."""
    import bpy
    global _busy
    if _busy:
        return
    _busy = True
    expected = _ui().app_state.model
    def run():
        global _busy
        try:
            if _ui().app_state.model is not expected:
                raise native_library.LibraryError('Document changed; repeat the Library action')
            fn()
            if _native_job is None:
                refresh()
        except Exception as exc:
            _message(exc)
        finally:
            _busy = _native_job is not None or _asset_loading
            _ui()._tag_redraw_bands()
        return None
    bpy.app.timers.register(run, first_interval=.02)


def _background(fn, message, on_success=None):
    # File-only validation and package I/O run without Blender APIs; completion is main-thread.
    import bpy, threading
    global _native_job, _busy
    if _native_job is not None:
        raise native_library.LibraryError("Another Library transfer is still running")
    job = dict(done=False, error=None, result=None)
    _native_job, _busy = job, True
    def work():
        try: job['result'] = fn()
        except Exception as exc: job['error'] = str(exc)
        finally: job['done'] = True
    def poll():
        global _native_job, _busy
        if not job['done']:
            return .1
        _native_job, _busy = None, False
        try:
            if job['error'] is None and on_success is not None:
                on_success(job['result'])
            refresh()
            _message(job['error'] or message)
        except Exception as exc:
            _message(exc)
        return None
    try:
        threading.Thread(target=work, name='Narwhal Library transfer', daemon=True).start()
    except BaseException:
        _native_job, _busy = None, False
        raise
    bpy.app.timers.register(poll, first_interval=.1)


def open_form(mode, asset=None, source=None):
    global _form, _focus, _hover, _tooltip_ready, _tooltip_box
    res = _call(_OP_OPEN_FORM, {
        'mode': mode, 'asset_id': asset['id'] if asset else None,
        'asset_name': asset['name'] if asset else None,
        'asset_category_id': asset.get('category_id') if asset else None,
        'source': str(source) if source else None,
        'categories': _catalog['categories'], 'now': time.monotonic(),
    })
    _hover, _tooltip_ready, _tooltip_box = None, False, None
    _form = dict(mode=res['mode'], asset=asset, source=source,
                 return_to=_form if res['has_return_to'] else None,
                 field=textfield.TextField(res['initial_name'], max_chars=256), category=res['category'])
    _focus = bool(res['focus'])
    if res['start_timer']:
        _ensure_hover_timer()
    _ui()._tag_redraw_bands()


def _close_form():
    global _form, _focus
    res = _call(_OP_CLOSE_FORM)
    _form = (_form or {}).get('return_to') if res['open'] else None
    if _form is not None and res.get('category'):
        _form['category'] = res['category']
    _focus = bool(res['focus'])
    _ui()._tag_redraw_bands()


def submit_form():
    if not _form:
        return
    draft, name = _form.copy(), _form['field'].text
    def commit():
        global _category
        ui = _ui()
        plan = _call(_OP_FORM_SUBMIT_PLAN, {'name': name, 'has_active_command': ui.app_state.active_command is not None})
        action = plan['action']
        if action == 'none':
            return
        if action == 'error':
            raise native_library.LibraryError(plan['message'])
        if action in ('capture', 'import'):
            from . import library_geometry
            if action == 'capture':
                form = _form
                pending = library_geometry.prepare_capture(ui.app_state.ctx, store(), name, plan['category'])
                def complete(result):
                    pending.admit(result)
                    if _form is form:
                        _close_form()
                try:
                    _background(pending.finish, plan['success_message'], on_success=complete)
                except BaseException:
                    pending.cleanup()
                    raise
                _message(plan['pending_message'])
                return
            library_geometry.import_asset(ui.app_state.ctx, store(), draft['source'], name, plan['category'])
        elif action == 'create_category':
            _category = store().create_category(name)['id']
            _call(_OP_SET_CATEGORY, {'category': _category, 'for_form': False, 'reset_scroll': False, 'update_return_to': True})
            if draft.get('return_to'):
                draft['return_to']['category'] = _category
        elif action == 'rename_category': store().rename_category(plan['category'], name)
        elif action == 'delete_category':
            store().delete_category(plan['category'])
            _category = None
            _call(_OP_SET_CATEGORY, {'category': None, 'for_form': False, 'reset_scroll': False})
        elif action == 'rename_asset': store().rename_asset(plan['asset_id'], name)
        elif action == 'move_asset': store().move_asset(plan['asset_id'], plan['category'])
        elif action == 'remove_asset': store().remove_asset(plan['asset_id'])
        _close_form()
        _message(plan['success_message'])
    _schedule(commit)


def _open_native_menu(kind, anchor, asset=None):
    global _hover, _tooltip_ready, _tooltip_box
    res = _call(_OP_BUILD_MENU, {
        'kind': kind, 'anchor': list(anchor), 'categories': _catalog['categories'],
        'asset_id': asset['id'] if asset else None, 'asset_name': asset['name'] if asset else None,
        'now': time.monotonic(),
    })
    _hover, _tooltip_ready, _tooltip_box = None, False, None
    if res['start_timer']:
        _ensure_hover_timer()
    actions = {r['action']: (r['op'], r['arg']) for r in res['rows']}
    rows = [{'label': r['label'], 'action': r['action'], 'available': r['available'], 'danger': r['danger']} for r in res['rows']]
    def choose(action_id, explanation):
        global _category, _scroll
        if explanation:
            _message(explanation)
            return
        if action_id not in actions:
            return
        op, arg = actions[action_id]
        try:
            if op == 'select_category':
                if _form:
                    _form['category'] = arg
                    _call(_OP_SET_CATEGORY, {'category': arg, 'for_form': True})
                else:
                    _category, _scroll = arg, 0.0
                    _call(_OP_SET_CATEGORY, {'category': arg, 'for_form': False, 'reset_scroll': True})
                    refresh()
                _ui()._tag_redraw_bands()
            elif op == 'open_form': open_form(arg)
            elif op == 'open_form_asset': open_form(arg, asset)
            elif op == 'choose_asset_file': _choose_asset_file()
            elif op == 'package_import_merge': _package()
            elif op == 'package_import_replace': _package(replace=True)
            elif op == 'package_export_all': _package(export=True)
            elif op == 'package_export_current': _package(export=True, current=True)
            elif op == 'insert_asset': insert(asset)
            elif op == 'refresh_preview': refresh_preview(asset)
        except Exception as exc:
            _message(exc)
    shell_popup.open(rows, tuple(res['anchor']), res['title'], choose)


def category_menu(anchor): _open_native_menu('category', anchor)
def header_menu(which, anchor): _open_native_menu('header_add' if which == 'add' else 'header_manage', anchor)
def asset_menu(asset, anchor): _open_native_menu('asset', anchor, asset)


def _choose_asset_file():
    from . import library_geometry
    def choose():
        status, path = filedialog.ask_open_path('Import Library Asset', filedialog.start_dir(), library_geometry.SUPPORTED_FILTERS)
        if status == filedialog.OK and path:
            open_form('import', source=path)
        elif status == filedialog.UNAVAILABLE:
            raise native_library.LibraryError(filedialog.unavailable_hint())
    _schedule(choose)


def _package(export=False, replace=False, current=False):
    def transfer():
        picker = filedialog.ask_save_path if export else filedialog.ask_open_path
        status, path = picker('Export Library' if export else 'Import Library', filedialog.start_dir(), (('Narwhal library', '*.narwhallib'),))
        if status == filedialog.UNAVAILABLE:
            raise native_library.LibraryError(filedialog.unavailable_hint())
        if status != filedialog.OK or not path:
            return
        if export:
            if not path.lower().endswith('.narwhallib'):
                path += '.narwhallib'
            _background(lambda: store().export_library(path, _category if current else None), 'Library exported')
        else:
            import_package(path, replace)
    _schedule(transfer)


def import_package(path, replace):
    """Merge `path` into the Library, or replace it once the user says Yes (the
    question may be an in-app popup: answering it runs this again)."""
    if replace:
        status, answer = filedialog.ask_yes_no_cancel(
            'Replace Library?', 'Replace your Library catalogue? Existing model copies are unaffected. Export a backup first.',
            replay=lambda: _schedule(lambda: import_package(path, replace)),
            buttons=('Replace', "Don't Replace"))
        if status != filedialog.OK or answer != 'yes':
            return
    _background(lambda: store().import_library(path, 'replace' if replace else 'merge'), 'Library imported')


def insert(asset, point=None, plane=None):
    def publish():
        global _asset_loading, _busy
        from . import library_geometry, file_commands
        ui = _ui()
        if ui.app_state.active_command is not None:
            raise native_library.LibraryError('Finish the current command before inserting an asset')
        target_plane = ui.active_cplane() if plane is None else plane
        if (Path(asset['source_file']).suffix.lower() == '.narwhal'
                and not library_geometry.asset_is_cached(asset) and file_commands.background_loading_enabled()):
            def apply(candidate, source):
                names = library_geometry.insert_loaded_asset(ui.app_state.ctx, asset, candidate, point, target_plane)
                _message(f'Inserted {asset["name"]} ({len(names)} objects)')
            def done():
                global _asset_loading, _busy
                _asset_loading, _busy = False, _native_job is not None
                ui._tag_redraw_bands()
            _asset_loading, _busy = True, True
            try:
                _ok, _msg = file_commands.background_load(asset['source_file'], apply, strict=False, done=done)
                _message(f'Loading {asset["name"]}…')
            except BaseException:
                done()
                raise
            return
        names = library_geometry.insert_asset(ui.app_state.ctx, asset, point, target_plane)
        _message(f'Inserted {asset["name"]} ({len(names)} objects)')
    _schedule(publish)


def refresh_preview(asset):
    def render():
        from . import library_geometry
        library_geometry.refresh_preview(_ui().app_state.ctx, store(), asset)
        _message('Preview refreshed')
    _schedule(render)


def _release_images():
    import bpy
    while _pending_images:
        image = _pending_images.pop()
        try:
            if image.users == 0:
                bpy.data.images.remove(image)
        except ReferenceError:
            pass
    return None


def _retire_image(image):
    import bpy
    _pending_images.append(image)
    if not bpy.app.timers.is_registered(_release_images):
        bpy.app.timers.register(_release_images, first_interval=.05)


def _image(path, rect):
    import bpy, gpu
    from gpu_extras.batch import batch_for_shader
    if path not in _textures:
        if len(_textures) >= 64:
            old_image, _ = _textures.pop(next(iter(_textures)))
            _retire_image(old_image)
        image = bpy.data.images.load(path, check_existing=False)
        _textures[path] = (image, gpu.texture.from_image(image))
    from . import ui
    if ui._RECORDER is not None:
        from .native_painter import IMAGE_SCENE_LINEAR
        rec = ui._RECORDER
        blend = rec.gpu.state.blend_get()
        rec.blend_set('ALPHA')
        rec.image(_textures[path][0], *rect, flags=IMAGE_SCENE_LINEAR)
        rec.blend_set(blend)
        return
    shader = gpu.shader.from_builtin('IMAGE_SCENE_LINEAR_TO_REC709_SRGB')
    shader.bind()
    shader.uniform_sampler('image', _textures[path][1])
    x0, y0, x1, y1 = rect
    blend = gpu.state.blend_get()
    gpu.state.blend_set('ALPHA')
    try:
        batch_for_shader(shader, 'TRI_FAN', {'pos': ((x0, y0), (x1, y0), (x1, y1), (x0, y1)), 'texCoord': ((0, 0), (1, 0), (1, 1), (0, 1))}).draw(shader)
    finally:
        gpu.state.blend_set(blend)


def draw(ui, shader, region, box):
    gpu = ui._paint_gpu()
    previous = gpu.state.blend_get()
    gpu.state.blend_set('ALPHA')
    try: _draw_panel(ui, shader, region, box)
    finally: gpu.state.blend_set(previous)


def _draw_panel(ui, shader, region, box):
    global _hits, _tiles, _region, _scroll, _panel_box, _load_error, _tooltip_box
    blf, gpu, _region, _hits, _tiles = ui._paint_blf(), ui._paint_gpu(), region, {}, []
    bx0, by0, bx1, by1 = box['body']
    s = ui._ui_scale()
    ink, muted, border, accent = design.rgb01(design.TEXT_STRONG), design.rgb01(design.TEXT_MUTED), design.rgb01(design.BORDER), design.rgb01(design.ACCENT)

    def text(rect, value, color=ink, size=11, center=False):
        blend, font = gpu.state.blend_get(), ui._DEFAULT_FONT_ID
        blf.enable(font, blf.CLIPPING)
        blf.clipping(font, *rect)
        if center:
            ui._draw_centered_panel_text(rect, str(value), size * s, color)
        else:
            blf.size(font, size * s)
            ui._draw_text(rect[0] + 7 * s, (rect[1] + rect[3] - blf.dimensions(font, 'Hg')[1]) / 2, str(value), size * s, color)
        blf.disable(font, blf.CLIPPING)
        gpu.state.blend_set(blend)

    def button(key, rect, value, active=False, danger=False, primary=False):
        shader.bind()
        hovered = _hover_control == key
        bg = design.rgb01(design.ACCENT_SOFT) if active else design.rgb01(design.TOOL_HOVER) if hovered else design.rgb01(design.FIELD_BG if key in ('search', 'category') else design.CHIP_BG)
        if danger: bg = (0.75, 0.29, 0.35, 1) if hovered else (174 / 255, 63 / 255, 77 / 255, 1)
        elif primary: bg = accent
        ui._draw_round_rect(shader, *rect, 5 * s, bg, bg if danger or primary else accent if active or hovered else border)
        sym = value in ('+', '⋯', '‹')
        text(rect, value, (1, 1, 1, 1) if danger else design.rgb01(design.BAR_TEXT_STRONG) if primary else accent if sym and key != 'manage' else ink,
             18 if sym else 11, center=sym or key in ('submit', 'cancel', 'category_add'))
        _hits[key] = (rect[0] + region.x, rect[1] + region.y, rect[2] + region.x, rect[3] + region.y)

    if not _loaded and _load_error is None:
        try: refresh()
        except Exception as exc: _load_error = str(exc)

    store_layout = store().layout(bx1 - bx0, by1 - by0, s, _scroll, len(_catalog['assets'])) if _loaded else None
    plan = _call(_OP_PLAN_DRAW, {
        'body': [bx0, by0, bx1, by1], 'panel_title': list(box['panel_title']), 'region_xy': [region.x, region.y],
        'scale': s, 'loaded': _loaded, 'busy': _busy, 'notice': _notice,
        'query_text': field().text if _loaded else '', 'form_text': _form['field'].text if _form else '',
        'popup_open': bool(shell_popup.is_open()), 'categories': _catalog['categories'],
        'assets': _catalog['assets'], 'store_layout': store_layout,
    })
    _panel_box = tuple(plan['panel_box'])
    button('add', tuple(plan['add_rect']), '+', True)
    button('manage', tuple(plan['manage_rect']), '⋯')

    if plan['mode'] == 'error':
        err = _load_error or 'Library unavailable'
        lines = native_text_layout.wrap_lines(err, max(10, bx1 - bx0 - 20 * s), lambda t: ui._text_width(t, 10 * s))
        for i, ln in enumerate(lines):
            y = by1 - 32 * s - i * 15 * s
            text((bx0 + 8 * s, y - 12 * s, bx1 - 8 * s, y + 4 * s), ln, muted, 10)
        y = by1 - 45 * s - len(lines) * 15 * s
        button('retry', (bx0 + 9 * s, y - 30 * s, bx1 - 9 * s, y), 'Retry Library')
        _call(_OP_REGISTER_HITS, {'hits': [['retry', list(_hits['retry'])]]})
        return

    _scroll, _tooltip_box = float(plan['scroll']), None
    if plan['mode'] == 'form':
        button('back', tuple(plan['back_rect']), '‹')
        text(tuple(plan['title_rect']), plan['form_title'], size=12)
        shader.bind()
        ui._draw_rect(shader, *plan['head_divider'], border)
        y, dyn = float(plan['body_start_y']), []
        def paragraph(val, color=muted, size=11):
            nonlocal y
            for ln in native_text_layout.wrap_lines(val, max(10, bx1 - bx0 - 24 * s), lambda t: ui._text_width(t, size * s)):
                text((bx0 + 5 * s, y - 18 * s, bx1 - 5 * s, y), ln, color, size)
                y -= 17 * s
            y -= 10 * s
        def input_field(label, key, val, active=False):
            nonlocal y
            text((bx0 + 5 * s, y - 16 * s, bx1 - 5 * s, y), label, muted, 10)
            y -= 21 * s
            bounds = (bx0 + 11 * s, y - 33 * s, bx1 - 11 * s, y)
            button(key, bounds, val, active)
            dyn.append([key, list(_hits[key])])
            if key == 'search' and _focus:
                caret = min(bounds[2] - 5 * s, bounds[0] + 7 * s + ui._text_width(_form['field'].text[:_form['field'].caret], 11 * s))
                shader.bind()
                ui._draw_rect(shader, caret, bounds[1] + 7 * s, caret + s, bounds[3] - 7 * s, accent)
            y -= 47 * s
        for p in plan['paragraphs_top']:
            paragraph(p['text'], ink if p['ink'] else muted, p['size'])
        if plan['show_name_field']:
            input_field(plan['name_label'], 'search', plan['name_display'], _focus)
        if plan['show_category_field']:
            input_field(plan['category_label'], 'category', plan['category_display'])
            if plan['show_category_add']:
                button('category_add', (bx0 + 11 * s, y - 28 * s, bx1 - 11 * s, y), 'New category…')
                dyn.append(['category_add', list(_hits['category_add'])])
                y -= 42 * s
                if plan['footer_note']:
                    paragraph(plan['footer_note'], size=10)
        if dyn:
            _call(_OP_REGISTER_HITS, {'hits': dyn})
        shader.bind()
        ui._draw_rect(shader, *plan['footer_divider'], border)
        button('cancel', tuple(plan['cancel_rect']), 'Cancel')
        button('submit', tuple(plan['submit_rect']), plan['submit_label'], danger=plan['submit_danger'], primary=plan['submit_primary'])
        return

    search = tuple(plan['search_rect'])
    button('search', search, plan['search_text'], _focus)
    if _focus:
        edit = field()
        caret = search[0] + 7 * s + ui._text_width(edit.text[:edit.caret], 11 * s)
        shader.bind()
        ui._draw_rect(shader, caret, search[1] + 6 * s, caret + s, search[3] - 6 * s, accent)
    button('category', tuple(plan['category_rect']), plan['category_text'])
    button('category_add', tuple(plan['category_add_rect']), '+')
    text(tuple(plan['overview_rect']), plan['overview_text'])
    if plan['empty_rect'] is not None:
        text(tuple(plan['empty_rect']), 'No assets found', muted)

    clip, dark = tuple(plan['clip_rect']), design.THEME == 'dark'
    card_fill = design.rgb01((55, 55, 55) if dark else (251, 253, 255))
    card_border = design.rgb01((81, 81, 81) if dark else (213, 222, 234))
    art_fill = design.rgb01((66, 66, 66) if dark else (237, 242, 248))
    grid_color = (220 / 255, 230 / 255, 240 / 255, .04) if dark else (90 / 255, 116 / 255, 151 / 255, .055)
    hover_rgb = design.rgb01(design.TOOL_HOVER)[:3]
    prev_scissor = gpu.state.scissor_get()
    gpu.state.scissor_test_set(True)
    gpu.state.scissor_set(int(clip[0]), int(clip[1]), max(0, int(clip[2] - clip[0])), max(0, int(clip[3] - clip[1])))
    try:
        for tile in plan['tiles']:
            a, weight = _catalog['assets'][tile['index']], float(tile['weight'])
            card, art, name_rect, more_rect = tuple(tile['card']), tuple(tile['art']), tuple(tile['name_rect']), tuple(tile['more_rect'])
            gpu.state.blend_set('ALPHA')
            shader.bind()
            for sh in tile['shadow_rects']:
                ui._draw_round_rect(shader, *sh['rect'], sh['radius'], (*accent[:3], sh['alpha']))
            ui._draw_round_rect(shader, *card, 7 * s, card_fill, tuple(card_border[i] * (1 - weight) + accent[i] * weight for i in range(4)))
            ui._draw_round_rect(shader, *art, 6 * s, art_fill)
            ui._draw_rect(shader, art[0], art[1], art[2], art[1] + 6 * s, art_fill)
            for gx in tile['grid_v']: ui._draw_rect(shader, gx, art[1], gx + s, art[3] - s, grid_color)
            for gy, corner in tile['grid_h']: ui._draw_rect(shader, art[0] + corner, gy, art[2] - corner, gy + s, grid_color)
            try: _image(a['thumbnail'], tuple(tile['thumb_rect']))
            except Exception: text(art, 'Preview unavailable', muted)
            shader.bind()
            if weight:
                ui._draw_round_rect(shader, *more_rect, 4 * s, (*hover_rgb, weight))
                ov = tuple(tile['overlay_rect'])
                gpu.state.scissor_set(int(art[0]), int(max(art[1], clip[1])), max(0, int(art[2] - art[0])), max(0, int(min(art[3], clip[3]) - max(art[1], clip[1]))))
                for y0, y1, alpha in tile['overlay_strips']:
                    ui._draw_rect(shader, ov[0], y0, ov[2], y1, (22 / 255, 38 / 255, 58 / 255, alpha))
                hint = 'Click or drag to insert'
                hl = native_text_layout.wrap_lines(hint, max(10, art[2] - art[0] - 8 * s), lambda t: ui._text_width(t, 9 * s))[:2]
                for idx, ln in enumerate(hl):
                    y0 = ov[1] + (len(hl) - idx - 1) * 10 * s + 2 * s
                    text((ov[0], y0, ov[2], y0 + 11 * s), ln, (1, 1, 1, weight), 9, center=True)
                gpu.state.scissor_set(int(clip[0]), int(clip[1]), max(0, int(clip[2] - clip[0])), max(0, int(clip[3] - clip[1])))
            text(name_rect, native_text_layout.fit(
                a['name'], max(0, name_rect[2] - name_rect[0] - 14 * s), lambda t: ui._text_width(t, 11 * s)))
            text(more_rect, '⋯', accent if weight else muted, 17, center=True)
            _tiles.append((a, tuple(tile['window_hit']), tuple(tile['window_more'])))
    finally:
        gpu.state.scissor_set(*prev_scissor)

    if plan['show_tooltip'] and _hover:
        asset, _ = _hover
        cat = next((c['name'] for c in _catalog['categories'] if c['id'] == asset['category_id']), 'Uncategorized')
        lines = [ln for v in (asset['name'], cat, 'Click or drag to insert')
                 for ln in native_text_layout.wrap_lines(v, max(10, bx1 - bx0 - 26 * s), lambda t: ui._text_width(t, 10 * s))]
        hm = plan['hover_mouse']
        tip = store().tooltip_layout(bx1 - bx0, by1 - by0, hm[0] - region.x - bx0, hm[1] - region.y - by0,
                                     max((ui._text_width(l, 10 * s) for l in lines), default=0), len(lines), s)
        tt = tuple(v + (bx0 if i % 2 == 0 else by0) for i, v in enumerate(tip['box']))
        _tooltip_box = tuple(v + (region.x if i % 2 == 0 else region.y) for i, v in enumerate(tt))
        _call(_OP_SET_TOOLTIP_BOX, {'box': list(_tooltip_box)})
        gpu.state.blend_set('ALPHA')
        shader.bind()
        ui._draw_round_rect(shader, tt[0] + 2 * s, tt[1] - 3 * s, tt[2] + 2 * s, tt[3] - 3 * s, 6 * s, (0, 0, 0, .12))
        ui._draw_round_rect(shader, *tt, 5 * s, design.rgb01(design.MENU_BG), design.rgb01(design.BORDER_STRONG))
        for i, line in enumerate(lines):
            y = tt[3] - (i + 1) * 15 * s - 4 * s
            text((tt[0] + 2 * s, y - 2 * s, tt[2] - 2 * s, y + 13 * s), line, ink if i == 0 else muted, 10)
    text(tuple(plan['footer_rect']), plan['footer_text'], muted, 9)


def _stop_drag():
    global _drag
    import bpy
    _call(_OP_STOP_DRAG)
    for owner, handle in _ghost_handles:
        owner.draw_handler_remove(handle, 'WINDOW')
    _ghost_handles.clear()
    _drag = None
    if bpy.context.window:
        bpy.context.window.cursor_modal_restore()


def _ghost():
    if not _drag:
        return
    import bpy
    r = bpy.context.region
    if not r:
        return
    res = _call(_OP_GHOST_RECT, {'region_x': r.x, 'region_y': r.y})
    if res['visible']:
        try: _image(_drag['asset']['thumbnail'], tuple(res['rect']))
        except Exception: pass


def handle_event(event):
    global _focus, _scroll, _drag, _load_error, _hover_control, _form
    import bpy
    ui = _ui()
    active = ui.rightpanel.TABS[ui.right_tab_index()].name == 'Library'
    vps, vp_refs = [], []
    if _drag and event.type == 'LEFTMOUSE' and event.value == 'RELEASE':
        for area in ui._view3d_areas():
            for region in area.regions:
                if region.type == 'WINDOW':
                    vps.append([region.x, region.y, region.x + region.width, region.y + region.height])
                    vp_refs.append((area, region))

    ch = getattr(event, 'unicode', '') or getattr(event, 'ascii', '')
    res = _call(_OP_HANDLE_EVENT, {
        'type': event.type, 'value': event.value, 'mouse_x': event.mouse_x, 'mouse_y': event.mouse_y,
        'ctrl': bool(getattr(event, 'ctrl', False)), 'shift': bool(getattr(event, 'shift', False)),
        'alt': bool(getattr(event, 'alt', False)), 'char': ch if isinstance(ch, str) else '',
        'active': active, 'busy': _busy, 'has_active_command': ui.app_state.active_command is not None,
        'model_matches': (_drag['model'] is ui.app_state.model) if _drag else True,
        'ui_scale': ui._ui_scale(), 'now': time.monotonic(), 'viewports': vps,
    })
    if 'focus' in res: _focus = bool(res['focus'])
    if 'scroll' in res: _scroll = float(res['scroll'])
    if 'hover_control' in res: _hover_control = res['hover_control']
    _sync_hover(res)

    cursor = res.get('cursor')
    if cursor in ('DEFAULT', 'TEXT') and bpy.context.window: bpy.context.window.cursor_set(cursor)
    elif cursor == 'MODAL_DEFAULT' and bpy.context.window: bpy.context.window.cursor_modal_set('DEFAULT')
    if res.get('start_hover_timer'): _ensure_hover_timer()
    if res.get('stop_drag_ghost'): _stop_drag()

    act = res.get('action', 'none')
    if act == 'drag_move' and _drag is not None:
        _drag['xy'], _drag['moved'] = tuple(res['drag_xy']), bool(res['drag_moved'])
    elif act == 'start_drag':
        asset = _asset_by_id(res['asset_id'])
        if asset is not None:
            sx, sy = res['start']
            _drag = dict(asset=asset, model=ui.app_state.model, start=(sx, sy), xy=(sx, sy), moved=False)
            for owner in (bpy.types.SpaceView3D, bpy.types.SpaceInfo):
                _ghost_handles.append((owner, owner.draw_handler_add(_ghost, (), 'WINDOW', 'POST_PIXEL')))
    elif act == 'insert_click':
        if (asset := _asset_by_id(res['asset_id'])) is not None: insert(asset)
    elif act == 'insert_drop':
        asset, (area, region), (lx, ly) = _asset_by_id(res['asset_id']), vp_refs[res['viewport_index']], res['local_xy']
        pt = ui.pick_point(area, area.spaces.active, region, lx, ly)
        if pt is not None and asset is not None:
            snap = ui.snap_at(area, area.spaces.active, region, pt, mouse_region=(lx, ly))
            insert(asset, snap.point if snap is not None else pt, ui.get_cplane(area))
        else:
            _message('Cannot place on this construction plane')
    elif act == 'message': _message(res['message'])
    elif act == 'form_closed': _form = (_form or {}).get('return_to')
    elif act == 'submit_form': submit_form()
    elif act == 'edit_field':
        f, op = (_form['field'] if _form else field()), res.get('edit_op')
        if res.get('form_closed'): _form = (_form or {}).get('return_to')
        elif op in ('select_all', 'backspace', 'delete'): getattr(f, op)()
        elif op == 'copy': bpy.context.window_manager.clipboard = f.selected_text()
        elif op == 'cut': bpy.context.window_manager.clipboard = f.cut()
        elif op == 'paste': f.insert(bpy.context.window_manager.clipboard.replace('\n', ' '))
        elif op == 'move': f.move(int(res['edit_delta']), select=bool(res['edit_select']))
        elif op in ('home', 'end'): getattr(f, op)(select=bool(res['edit_select']))
        elif op == 'insert': f.insert(res['edit_text'])
        if res.get('refresh_catalog'):
            try: refresh()
            except Exception as exc: _message(exc)
    elif act == 'category_menu': category_menu(tuple(res['anchor']))
    elif act == 'open_form': open_form(res['arg'])
    elif act == 'header_menu': header_menu(res['arg'], tuple(res['anchor']))
    elif act == 'retry_refresh':
        _load_error = None
        try: refresh()
        except Exception as exc: _message(exc)
    elif act == 'asset_menu':
        if (asset := _asset_by_id(res['asset_id'])) is not None: asset_menu(asset, tuple(res['anchor']))

    if res.get('redraw_bands'): ui._tag_redraw_bands()
    if res.get('redraw_viewports'): ui._tag_redraw_viewports()
    return bool(res['consumed'])


def close():
    """Release only this panel's drag and preview references on host shutdown."""
    global _focus, _form, _tooltip_ready, _tooltip_box, _hover, _hover_control
    import bpy
    if bpy.app.timers.is_registered(_hover_tick):
        bpy.app.timers.unregister(_hover_tick)
    if _drag is not None:
        _stop_drag()
    if _panel_handle:
        _call(_OP_RESET)
    _hover_states.clear()
    _hover, _hover_control, _tooltip_ready, _tooltip_box, _focus, _form = None, None, False, None, False, None
    geometry = sys.modules.get(__package__ + '.library_geometry')
    if geometry is not None:
        geometry.clear_asset_cache()
    for image, _ in _textures.values():
        _retire_image(image)
    _textures.clear()
