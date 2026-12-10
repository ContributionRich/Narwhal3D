"""2-D vector output: document curves -> cubic Beziers on a page. rhino3dm, **no bpy**.

Curve-to-cubic conversion (exact degree elevation for non-rational curves of
degree <= 3; named Hermite approximation within ``PAGE_TOL_MM`` for rational
curves), visibility/width/colour resolution, parallel view projection, and page
layout run in Rust (``native_print2d`` -> ``narwhal_pure_core``). Python owns
reading ``rhino3dm`` curves/attributes, OCCT hidden-line outlines, and handing
packed control points to Rust. ``vector_export`` writes the result.
"""
from __future__ import annotations

import array
from dataclasses import dataclass, field

import rhino3dm as r3

from . import native_print2d as _native
from . import vector_export as vx

#: Standard paper sheets offered by the file-output dialog.
PAGE_SIZES_MM = {
    "Letter": (215.9, 279.4), "Legal": (215.9, 355.6), "Tabloid": (279.4, 431.8),
    "A4": (210.0, 297.0), "A3": (297.0, 420.0), "A2": (420.0, 594.0),
    "A1": (594.0, 841.0), "A0": (841.0, 1189.0),
}
DEFAULT_PAGE = "Letter"
DRAWING = "Drawing"
CUSTOM = "Custom"
DEFAULT_ORIENTATION = "Landscape"

PRINT_WIDTHS_MM = (0.13, 0.18, 0.25, 0.30, 0.35, 0.50, 0.60, 0.70, 0.80, 0.90,
                   1.00, 1.20, 1.40, 2.00)
DEFAULT_WIDTH_MM = PRINT_WIDTHS_MM[0]
#: CorelDRAW's native Hairline is exactly 0.003 inch.
HAIRLINE_MM = 0.0762
PAGE_TOL_MM = 0.001

UNIT_MM = {
    "Millimeters": 1.0, "Centimeters": 10.0, "Meters": 1000.0, "Inches": 25.4,
    "Feet": 304.8, "Microns": 0.001, "Kilometers": 1.0e6, "Yards": 914.4,
}
PAPER_UNITS = {"Millimeters": ("mm", 1.0), "Centimeters": ("cm", 10.0),
               "Inches": ("in", 25.4)}
_IMPERIAL = frozenset({"Microinches", "Mils", "Inches", "Feet", "Yards", "Miles",
                       "PrinterPoints", "PrinterPicas"})
PAPER_DIGITS = {"Millimeters": 4, "Centimeters": 5, "Inches": 6}
SHOW_DIGITS = {"Millimeters": 1, "Centimeters": 2, "Inches": 2}

_NOTE_TEXT = {
    "silhouettes": ("some surfaces or solids have no exact shape and print their EDGES "
                    "only -- their silhouettes (outlines) are not drawn"),
    "points": "point objects are not printed yet",
    "meshes": "meshes are not printed yet",
}


def paper_unit(unit):
    """``(unit system name, abbreviation, mm per unit)`` of the PAPER unit for a
    document unit-system name (or a model)."""
    if not isinstance(unit, str):
        unit = model_unit_mm(unit)[1]
    if unit not in PAPER_UNITS:
        unit = "Inches" if unit in _IMPERIAL else "Millimeters"
    abbr, mm = PAPER_UNITS[unit]
    return unit, abbr, mm


def show_length(mm, unit):
    """A paper length given in mm, as text in the paper unit of `unit` (no suffix)."""
    name, _abbr, k = paper_unit(unit)
    return f"{round(mm / k, SHOW_DIGITS[name]):g}"


@dataclass
class View:
    """A PARALLEL view in WORLD coordinates (`perspective` True is refused)."""
    xaxis: tuple
    yaxis: tuple
    center: tuple
    width: float
    height: float
    perspective: bool = False
    name: str = ""


@dataclass
class PageSetup:
    size: str = DEFAULT_PAGE
    orientation: str = DEFAULT_ORIENTATION
    area: str = "Viewport"          # Viewport | Extents
    scale: object = "Fit"           # "Fit" or a float: page units per model unit
    color: str = "PrintColor"       # PrintColor | DisplayColor | BlackWhite
    margin_mm: float = 0.0          # vector files use the full page
    default_width_mm: float = DEFAULT_WIDTH_MM
    custom_mm: tuple = (210.0, 297.0)
    cdr_version: int = 15


@dataclass
class Page:
    width_mm: float
    height_mm: float
    strokes: list = field(default_factory=list)
    notes: list = field(default_factory=list)
    scale: float = 1.0
    cdr_version: int = 15
    unit: str = "Millimeters"

    def size_in_unit(self):
        """``(width, height, abbreviation)`` of the page in its paper unit."""
        _name, abbr, mm = paper_unit(self.unit)
        return self.width_mm / mm, self.height_mm / mm, abbr


# ---------------------------------------------------------------------------
# rhino3dm SDK extraction -> Rust conversion & layout
# ---------------------------------------------------------------------------

def _pack_curve_xyzw(curve):
    """Extract piecewise-Bezier `(degree, array('d', [x, y, z, w, ...]))` via rhino3dm."""
    nc = curve.ToNurbsCurve()
    if nc is None:
        return 0, array.array("d")
    nc = nc.Duplicate()
    if not nc.MakePiecewiseBezier(True):
        return 0, array.array("d")
    pts = array.array("d")
    for i in range(len(nc.Points)):
        q = nc.Points[i]
        pts.extend((float(q.X), float(q.Y), float(q.Z), float(q.W)))
    return int(nc.Degree), pts


def curve_cubics(curve, tol):
    """A curve as a list of 3-D cubic Beziers, each within `tol` (EXACT when it can be)."""
    deg, pts = _pack_curve_xyzw(curve)
    if not pts:
        return []
    return _native.curve_cubics(deg, pts, tol)


def _wire_curves(geom):
    """The curves that draw `geom`, plus a note when something is left out."""
    if isinstance(geom, r3.Curve):
        return [geom], None
    g = geom.ToBrep(True) if isinstance(geom, r3.Extrusion) else geom
    if isinstance(g, r3.Brep):
        from . import bridge

        curves, _src = bridge.extract_wireframe(g)
        return curves, "silhouettes"
    if isinstance(geom, r3.Point):
        return [], "points"
    if isinstance(geom, r3.Mesh):
        return [], "meshes"
    return [], type(geom).__name__


def _outlines(objs, view, cache=None):
    """Per object: its visible outline curves via OCCT HLR, or None to fall back to edges."""
    out = [None] * len(objs)
    idx = [i for i, o in enumerate(objs) if isinstance(o.Geometry, (r3.Brep, r3.Extrusion))]
    if not idx:
        return out
    ux, uy = view.xaxis, view.yaxis
    normal = (ux[1] * uy[2] - ux[2] * uy[1], ux[2] * uy[0] - ux[0] * uy[2],
              ux[0] * uy[1] - ux[1] * uy[0])
    key = (tuple(str(objs[i].Attributes.Id) for i in idx), tuple(ux), tuple(uy))
    got = cache.get(key) if cache is not None else None
    try:
        if got is None:
            from . import bridge

            got = bridge.visible_outline_curves([objs[i].Geometry for i in idx], normal, ux)
            if cache is not None:
                cache[key] = got
    except Exception:  # noqa: BLE001
        return out
    for i, curves in zip(idx, got):
        out[i] = curves
    return out


def _read_obj_attrs(model, obj):
    """Read rhino3dm object/layer visibility, plot weight, and colour attributes."""
    a = obj.Attributes
    layer = None
    try:
        layer = model.file.Layers[int(a.LayerIndex)]
    except Exception:  # noqa: BLE001
        pass
    try:
        obj_vis = 1 if a.Visible else 0
        lay_vis = 1 if (layer is None or layer.Visible) else 0
    except Exception:  # noqa: BLE001
        obj_vis, lay_vis = 1, 1
    try:
        color_src = int(a.ColorSource)
        plot_color_src = int(a.PlotColorSource)
        plot_weight_src = int(a.PlotWeightSource)
    except Exception:  # noqa: BLE001
        color_src, plot_color_src, plot_weight_src = 0, 0, 0
    try:
        obj_w = float(a.PlotWeight)
        lay_w = float(layer.PlotWeight) if layer is not None else 0.0
    except Exception:  # noqa: BLE001
        obj_w, lay_w = 0.0, 0.0
    try:
        oc = a.ObjectColor
    except Exception:  # noqa: BLE001
        oc = (0, 0, 0, 255)
    try:
        opc = a.PlotColor
    except Exception:  # noqa: BLE001
        opc = (0, 0, 0, 255)
    try:
        lc = layer.Color if layer is not None else (0, 0, 0, 255)
    except Exception:  # noqa: BLE001
        lc = (0, 0, 0, 255)
    try:
        lpc = layer.PlotColor if layer is not None else (0, 0, 0, 255)
    except Exception:  # noqa: BLE001
        lpc = (0, 0, 0, 255)
    colors = (oc[0], oc[1], oc[2], opc[0], opc[1], opc[2],
              lc[0], lc[1], lc[2], lpc[0], lpc[1], lpc[2])
    return (obj_vis, lay_vis), (color_src, plot_color_src, plot_weight_src), (obj_w, lay_w), colors


def _rgb(model, obj, mode):
    flags, sources, weights, colors = _read_obj_attrs(model, obj)
    _p, _w, rgbs = _native.resolve_objects(mode, DEFAULT_WIDTH_MM, flags, sources, weights, colors)
    return rgbs[0]


def _layer_name(model, obj):
    try:
        return model.file.Layers[int(obj.Attributes.LayerIndex)].Name or ""
    except Exception:  # noqa: BLE001
        return ""


def model_unit_mm(model):
    """Millimetres per model unit (the 1:1 scale needs it)."""
    try:
        getter = getattr(model, "unit_system", None)
        name = getter() if callable(getter) else str(
            model.file.Settings.ModelUnitSystem).split(".")[-1]
    except Exception:  # noqa: BLE001
        name = "Millimeters"
    return UNIT_MM.get(name, 1.0), name


def page_size(setup):
    return _native.page_size(
        setup.size, setup.orientation == "Landscape", setup.custom_mm[0], setup.custom_mm[1]
    )


def build_page(model, view, setup, objects=None, outline_cache=None):
    """Lay the (visible, printable) objects out on a page via Rust. Returns :class:`Page`."""
    if view.perspective:
        raise ValueError("printing a PERSPECTIVE view is not implemented yet -- "
                         "print Top, Front, Right or another parallel view")
    if setup.size != DRAWING:
        page_size(setup)
    objs = list(model.file.Objects) if objects is None else list(objects)

    flags, sources, weights, colors = [], [], [], []
    for obj in objs:
        f, s, w, c = _read_obj_attrs(model, obj)
        flags.extend(f)
        sources.extend(s)
        weights.extend(w)
        colors.extend(c)
    printable_mask, resolved_widths, resolved_rgbs = _native.resolve_objects(
        setup.color, setup.default_width_mm, flags, sources, weights, colors
    )
    printable = [
        (obj, resolved_widths[i], resolved_rgbs[i])
        for i, obj in enumerate(objs) if printable_mask[i]
    ]
    outlines = _outlines([p[0] for p in printable], view, outline_cache)

    curve_meta = []
    curve_degrees, curve_pt_counts = [], []
    points_xyzw = array.array("d")
    notes = set()
    for i, (obj, width, rgb) in enumerate(printable):
        if outlines[i] is not None:
            curves, note = outlines[i], None
        else:
            curves, note = _wire_curves(obj.Geometry)
        if note:
            notes.add(note)
        lname = _layer_name(model, obj)
        for crv in curves:
            deg, pts = _pack_curve_xyzw(crv)
            curve_degrees.append(deg)
            curve_pt_counts.append(len(pts) // 4)
            points_xyzw.extend(pts)
            curve_meta.append((bool(crv.IsClosed), rgb, width, lname))

    _unit_mm, unit_name = model_unit_mm(model)
    pw, ph, scale, p_unit, seg_counts, beziers = _native.layout_page(
        view, setup, unit_name, curve_degrees, curve_pt_counts, points_xyzw
    )
    page = Page(pw, ph, scale=scale, cdr_version=setup.cdr_version, unit=p_unit)
    off = 0
    for (closed, rgb, width, lname), nseg in zip(curve_meta, seg_counts):
        if nseg:
            page.strokes.append(vx.Stroke(
                beziers=tuple(beziers[off:off + nseg]), closed=closed,
                rgb=rgb, width_mm=width, layer=lname,
            ))
            off += nseg
    page.notes = [_NOTE_TEXT.get(n, f"{n} objects are not printed yet") for n in sorted(notes)]
    return page


def write(path, page, title="", hairline=False, cdr_version=None):
    """Write `page` by extension (.pdf/.ai/.svg/.dxf/native CDR)."""
    low = path.lower()
    if low.endswith(".pdf"):
        return vx.write_pdf(path, page.strokes, page.width_mm, page.height_mm, title)
    if low.endswith(".ai"):
        return vx.write_ai(path, page.strokes, page.width_mm, page.height_mm, title)
    unit, abbr, unit_mm = paper_unit(page.unit)
    if low.endswith(".svg"):
        return vx.write_svg(path, page.strokes, page.width_mm, page.height_mm,
                            unit=(abbr, unit_mm, PAPER_DIGITS[unit]))
    if low.endswith(".dxf"):
        from . import dxf_writer

        k = 1.0 / unit_mm
        entities, layers = [], {}
        for stroke in page.strokes:
            if not stroke.beziers:
                continue
            layer = stroke.layer or "0"
            rgb = tuple(max(0, min(255, round(v * 255))) for v in stroke.rgb)
            true_color = (rgb[0] << 16) | (rgb[1] << 8) | rgb[2]
            layers.setdefault(layer, 0x1000000 + true_color)
            p0 = stroke.beziers[0][0]
            controls = [(p0[0] * k, p0[1] * k, 0.0)]
            for _p0, p1, p2, p3 in stroke.beziers:
                controls.extend((p[0] * k, p[1] * k, 0.0) for p in (p1, p2, p3))
            entities.append({"type": "SPLINE", "control_points": controls,
                             "closed": stroke.closed, "layer": layer,
                             "true_color": true_color})
        if not entities:
            raise ValueError("nothing to write to DXF")
        return dxf_writer.write_dxf(path, entities, layers=layers, units=unit)
    if low.endswith(".cdr"):
        version = int(cdr_version if cdr_version is not None else page.cdr_version)
        if version == 15:
            from . import cdr_writer

            return cdr_writer.write_cdr(
                path, page.strokes, page.width_mm, page.height_mm, title, hairline=hairline)
        if version == 17:
            from . import embedded_cdr

            return embedded_cdr.write_v17(
                path, page.strokes, page.width_mm, page.height_mm, title, hairline=hairline)
        raise ValueError(f"CDR output version must be 15 or 17, not {version}")
    raise ValueError(f"{path!r}: print/export writes .pdf, .ai, .svg, .dxf or .cdr")
