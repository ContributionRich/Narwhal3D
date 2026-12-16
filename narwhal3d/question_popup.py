"""Host glue for the in-app question dialog (``native/ui_core/src/question_dialog.rs``).

Rust owns the layout, keys, buttons and paint list. Python stays only to read Blender's
event and window, measure text with BLF and replay the paint list through the GPU module.
"""
from . import design, rebuild_popup

_OP_QUESTION = 8


class Question:
    """One open question; ``feed`` returns its answer once the user gives one."""

    def __init__(self, ui, size, heading, body, buttons):
        self.ui, self.size = ui, size
        self.spec = {"heading": heading, "body": body, "yes": buttons[0], "no": buttons[1]}
        self.state, self.answer, self.handler = None, None, None

    def _call(self, event=None):
        w, h = self.size() if callable(self.size) else self.size
        return rebuild_popup._call(0, _OP_QUESTION, {
            **self.spec, "w": float(w), "h": float(h), "scale": float(self.ui._ui_scale()),
            "dark": design.THEME == "dark", "state": self.state, "event": event,
        }, measure_fn=self.ui._text_width)

    def feed(self, event):
        """Returns ``(consumed, changed)``; ``self.answer`` is yes, no or cancel when given."""
        out = self._call({
            "type": event.type, "value": event.value,
            "text": getattr(event, "unicode", "") or getattr(event, "ascii", "") or "",
            "x": float(event.mouse_x), "y": float(event.mouse_y), "shift": bool(event.shift),
            "modifier": bool(event.ctrl or event.alt or event.oskey),
            "repeat": bool(event.is_repeat)})
        self.state, self.answer = out["state"], out["answer"]
        return out["consumed"], out["changed"]

    def paint(self, painter):
        palette = rebuild_popup._palette()

        def ink(c):
            return None if c is None else palette[c] if isinstance(c, str) else (
                *palette[c[0]][:3], c[1])
        draw = {"rect": lambda *a, c: painter.rect(*a, ink(c)),
                "text": lambda *a, c: painter.text(*a, ink(c))}
        painter.begin()
        try:
            for kind, *args in self._call()["draw"]:
                if kind == "round":
                    *box, fill, border, width = args
                    painter.round(*box, ink(fill), ink(border), width)
                else:
                    draw[kind](*args[:-1], c=args[-1])
        finally:
            painter.end()

    def show(self, window_type):
        def draw():
            region = self.ui._overlay_paint_region(True)
            self.size = (region.width, region.height)
            self.paint(rebuild_popup._GpuPainter(self.ui))
        self.handler = window_type.draw_handler_add(draw, (), "POST_PIXEL")

    def hide(self, window_type):
        if self.handler is not None:
            window_type.draw_handler_remove(self.handler)
            self.handler = None
