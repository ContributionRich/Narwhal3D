"""`Import` -- native projects, foreign CAD, vector, and mesh files.

MEASURED (commands/import.htm): Import "imports objects from a file into the current
model"; (fileio/*): "When you open a non-3dm file and save the model, its filename will be
the default 3dm filename." `open_foreign(path)` provides that Open route for
`file_commands`.

Formats, and how exact each is:

* **.narwhal** -- canonical Rust-validated native project loading, then an object merge
  into the active document, with exact master-aware unit conversion and independent
  group/material/object identities. Unsupported table/instance resources refuse before
  publication instead of silently omitting objects.
* **.3dm** -- loaded through ``NarwhalModel.load`` so analytic recipes/masters are
  rehydrated exactly, then merged into the current model on their source layers. Geometry
  is uniformly scaled when source and destination model units differ.
* **.step / .stp** -- OCCT's STEP reader -> analytic MASTERS -> the exact polysurface in
  the document. UNIT-AWARE: the reader converts the file's length unit
  into the MODEL's (MEASURED: an inch box reads 1 x 2 x 3 into an inch model, 25.4 x 50.8 x
  76.2 into a mm one). Free edges come in as curves.
* **.dxf** -- `dxf_reader`. LINE / CIRCLE / ARC and SPLINE become EXACT rhino3dm
  curves (a circle is rational degree 2; a spline retains degree, knots, controls and
  weights), while POLYLINE / LWPOLYLINE remain polylines.
  `$INSUNITS` scales into the model units (unitless = model units). What the reader
  skipped (bulges, blocks, text) is REPORTED by count. Layers come across by name.
* **.svg** -- `svgpath` for path data, plus `circle` / `ellipse` / `rect` /
  `line` / `polyline` / `polygon` elements and `transform`s. Each subpath is ONE
  degree-3 NURBS curve whose Bezier spans ARE the cubics (exact); a subpath of straight
  segments is an exact polyline; a `circle`/`ellipse` element is the exact rational
  curve. Elliptical-arc path commands (`A`) are cubic approximations within a
  bound of 3e-4 r, and the message SAYS so. UNITS, MEASURED with an Inkscape 1.4 file:
  the root is ``width="210mm" viewBox="0 0 210 297"`` -- one user unit is one mm -- so
  user units are ``width / viewBox width`` when both are present, else CSS px (1/96 in).
  OURS: SVG's y runs DOWN; it is flipped about the page so the drawing reads the right
  way up in Top, with the page's lower-left corner at the origin.
* **.cdr** -- version 15 curves/layers/outlines are decoded directly by Narwhal's checked
  Rust reader. Other generations and explicitly unsupported v15 object structures use the
  pinned local TraceDraw structured-data fallback; malformed v15 files are refused rather
  than silently passed to another parser. Paths become real degree-3 NURBS curves.
* **.pdf / .ai** -- converted to SVG painting paths, then through the same exact
  cubic-to-NURBS route above. Modern PDF-compatible AI uses the PDF route; legacy
  PostScript AI is normalized by Ghostscript with `-dSAFER`. Text is omitted unless
  it was converted to outlines, and fills import as boundary paths; every omission is
  reported. PDF points preserve physical scale (1 pt = 1/72 in). Multiple pages are placed
  vertically; the page-selection dialog is not built yet.
* **.obj / .stl** -- `obj_reader` / `stl_writer.read_stl` -> mesh objects, named
  as meshes because these formats contain mesh geometry. STL triangles are welded on exactly
  equal corners. Neither format carries units; the numbers are taken as model units.
"""
from __future__ import annotations

import json
import math
import os
import re
import tempfile
import xml.etree.ElementTree as ET

import rhino3dm as r3

from . import commands
from . import filedialog

TEXT = commands.TEXT

IMPORT_FILTERS = (("All supported", "*.narwhal *.NARWHAL *.3dm *.step *.stp *.dxf *.svg *.cdr *.pdf *.ai *.obj *.stl"),
                  ("Native projects", "*.narwhal *.NARWHAL"),
                  ("3D model", "*.3dm"), ("CorelDRAW", "*.cdr"),
                  ("STEP", "*.step *.stp"), ("AutoCAD DXF", "*.dxf"), ("SVG", "*.svg"),
                  ("PDF / Adobe Illustrator", "*.pdf *.ai"),
                  ("Wavefront OBJ", "*.obj"), ("STL", "*.stl"))
FORMATS = (".narwhal", ".3dm", ".step", ".stp", ".dxf", ".svg", ".cdr", ".pdf", ".ai", ".obj", ".stl")

#: DXF `$INSUNITS` codes -> document unit names (the AutoCAD table; 0 = unitless).
DXF_UNITS = {1: "Inches", 2: "Feet", 3: "Miles", 4: "Millimeters", 5: "Centimeters",
             6: "Meters", 7: "Kilometers", 8: "Microinches", 9: "Mils", 10: "Yards",
             11: "Angstroms", 12: "Nanometers", 13: "Microns", 14: "Decimeters",
             15: "Dekameters", 16: "Hectometers", 17: "Gigameters"}

#: OURS: AutoCAD Color Index 1..7 -> RGB for the layers a DXF brings in; others grey.
ACI_RGB = {1: (255, 0, 0), 2: (255, 255, 0), 3: (0, 255, 0), 4: (0, 255, 255),
           5: (0, 0, 255), 6: (255, 0, 255), 7: (0, 0, 0)}

#: CSS absolute units in mm (SVG `width`/`height`)
SVG_UNIT_MM = {"mm": 1.0, "cm": 10.0, "in": 25.4, "pt": 25.4 / 72.0, "pc": 25.4 / 6.0,
               "px": 25.4 / 96.0, "": 25.4 / 96.0, "q": 0.25}


class Imported:
    """What a file brought in: ``items`` = ``[(geometry, base_name, layer_name|None)]``,
    ``notes`` = lines for the command line (approximations, skips, units)."""

    def __init__(self):
        self.items: list[tuple] = []
        self.notes: list[str] = []
        self.layers: dict[str, tuple[int, int, int]] = {}  # name -> (r, g, b)
        # Per-geometry plot width in millimetres; CDR uses 0.0762 for Hairline.
        self.plot_widths: dict[int, float] = {}
        # (width, height) in model units, used only for PDF page stacking.
        self.page_size: tuple[float, float] | None = None
        self.native_fragment = None
        # 3DM only: each fragment object's name in the source file (blank or shared).
        self.original_names = None
        self.carried_pictures = 0


def _units():
    from . import units
    return units


def _model_unit(model):
    try:
        return model.unit_system()
    except Exception:  # noqa: BLE001
        return "Millimeters"


def _scale(from_unit, model):
    """Model units per one `from_unit`."""
    to = _model_unit(model)
    mm = _units().UNIT_SCALE_MM
    if from_unit not in mm or to not in mm:
        return 1.0
    return mm[from_unit] / mm[to]


# --------------------------------------------------------------------------- STEP

def _read_step(path, model):
    from . import bridge
    from .kernel import occt_backend as ob

    if not ob.available():
        raise ValueError("STEP import needs the OCCT kernel (vendor/occt), which is not "
                         "available")
    unit = _model_unit(model)
    step_unit = ob.STEP_UNITS.get(unit)
    if step_unit is None:
        raise ValueError(f"STEP import into a {unit} model is not implemented yet")
    got = ob.import_step(path, step_unit)
    out = Imported()
    for key, base in (("solids", "Polysurface"), ("shells", "Polysurface"),
                      ("faces", "Surface")):
        for shape in got[key]:
            out.items.append((bridge.document_object_from_shape(shape), base, None))
    for d in got["edges"]:
        out.items.append((bridge.curve_from_recipe(d), "Curve", None))
    files = sorted(set(got["file_units"]))
    if files:
        out.notes.append(f"file units {', '.join(files)} -> {unit}")
    form = bridge.last_document_form()
    if got["solids"] or got["shells"] or got["faces"]:
        if form[0] != "exact":
            out.notes.append("WARNING: no openNURBS brep writer -- the solids will be SAVED "
                             "faceted (they measure and export exactly)")
    return out


# --------------------------------------------------------------------------- DXF

def _arc_from(center, radius, a0, a1):
    sweep = (a1 - a0) % 360.0
    if sweep <= 0.0:
        sweep = 360.0
    pts = []
    for f in (0.0, 0.5, 1.0):
        t = math.radians(a0 + sweep * f)
        pts.append((center[0] + radius * math.cos(t), center[1] + radius * math.sin(t),
                    center[2]))
    return pts


def _dxf_rgb24(value):
    value = int(value)
    return ((value >> 16) & 255, (value >> 8) & 255, value & 255)


def _dxf_layer_colors(layer_acis, layer_true_colors, entity_layers, entity_true_colors):
    """Resolve source layer colors, preferring one consistent explicit entity RGB."""
    by_layer = {}
    for layer, true_color in zip(entity_layers, entity_true_colors):
        if layer and true_color is not None:
            by_layer.setdefault(layer, set()).add(int(true_color))
    names = list(layer_acis)
    names.extend(layer for layer in entity_layers if layer and layer not in names)
    colors = {}
    for name in names:
        explicit = layer_true_colors.get(name)
        if explicit is None and len(by_layer.get(name, ())) == 1:
            explicit = next(iter(by_layer[name]))
        colors[name] = (_dxf_rgb24(explicit) if explicit is not None else
                        ACI_RGB.get(abs(int(layer_acis.get(name, 7))), (128, 128, 128)))
    return colors


def _dxf_entity_layer(layer, true_color, colors):
    if not layer or true_color is None:
        return layer
    rgb = _dxf_rgb24(true_color)
    if colors.get(layer) == rgb:
        return layer
    resolved = f"{layer} [#{rgb[0]:02X}{rgb[1]:02X}{rgb[2]:02X}]"
    colors[resolved] = rgb
    return resolved


def _dxf_spline(degree, knots, points, weights, scale):
    """Construct the exact DXF NURBS; DXF stores the two outer clamped knots."""
    rational = bool(weights)
    curve = r3.NurbsCurve(3, rational, int(degree) + 1, len(points))
    if len(curve.Knots) != len(knots) - 2:
        raise ValueError("DXF SPLINE knot count is incompatible with openNURBS")
    for index, point in enumerate(points):
        weight = float(weights[index]) if rational else 1.0
        curve.Points[index] = r3.Point4d(
            point[0] * scale * weight,
            point[1] * scale * weight,
            point[2] * scale * weight,
            weight,
        )
    for index, knot in enumerate(knots[1:-1]):
        curve.Knots[index] = float(knot)
    if not curve.IsValid:
        raise ValueError("DXF SPLINE did not form a valid exact NURBS curve")
    return curve


def _read_dxf(path, model):
    from . import dxf_reader

    data = dxf_reader.read_dxf(path)
    return _dxf_from_dict(data, model)


def _dxf_from_dict(data, model):
    """Reference conversion from the generic DXF reader dictionary."""
    from . import bridge

    file_unit = DXF_UNITS.get(data.get("insunits") or 0)
    k = _scale(file_unit, model) if file_unit else 1.0
    out = Imported()
    entities = data["entities"]
    entity_layers = [entity.get("layer") for entity in entities]
    entity_true_colors = [entity.get("true_color") for entity in entities]
    out.layers.update(_dxf_layer_colors(
        data.get("layers") or {}, data.get("layer_true_colors") or {},
        entity_layers, entity_true_colors))

    def P(p):
        return (p[0] * k, p[1] * k, (p[2] if len(p) > 2 else 0.0) * k)

    for e in entities:
        t = e["type"]
        layer = _dxf_entity_layer(e.get("layer"), e.get("true_color"), out.layers)
        if t == "LINE":
            out.items.append((bridge.make_line(P(e["p0"]), P(e["p1"])), "Line", layer))
        elif t == "CIRCLE":
            out.items.append((bridge.make_circle(P(e["center"]), e["radius"] * k),
                              "Circle", layer))
        elif t == "ARC":
            s, m, en = _arc_from(P(e["center"]), e["radius"] * k, e["start_deg"],
                                 e["end_deg"])
            out.items.append((bridge.make_arc(s, m, en), "Arc", layer))
        elif t == "SPLINE":
            out.items.append((_dxf_spline(e["degree"], e["knots"], e["points"],
                                          e.get("weights") or (), k), "Curve", layer))
        elif t in ("POLYLINE", "LWPOLYLINE"):
            pts = [P(p) for p in e["points"]]
            if len(pts) < 2:
                continue
            if e.get("closed") and pts[0] != pts[-1]:
                pts.append(pts[0])
            out.items.append((r3.PolylineCurve([r3.Point3d(*q) for q in pts]),
                              "Polyline", layer))
    if file_unit and k != 1.0:
        out.notes.append(f"file units {file_unit} -> {_model_unit(model)} (x{k:g})")
    elif not file_unit:
        out.notes.append("the file declares no units; taken as model units")
    skipped = data.get("skipped") or {}
    if skipped:
        parts = ", ".join(f"{n} {kind}" for kind, n in sorted(skipped.items()))
        out.notes.append(f"NOT imported: {parts}" + (
            " (polyline bulges were dropped: those segments came in STRAIGHT)"
            if skipped.get("bulge") else ""))
    return out


# --------------------------------------------------------------------------- SVG

def _num_unit(text):
    m = re.match(r"\s*([-+]?[\d.]+(?:[eE][-+]?\d+)?)\s*([a-zA-Z%]*)", text or "")
    if not m:
        return None, None
    return float(m.group(1)), m.group(2).lower()


def _mat_mul(a, b):
    """2x3 affine matrices (a, b, c, d, e, f) as in SVG: x' = a x + c y + e."""
    return (a[0] * b[0] + a[2] * b[1], a[1] * b[0] + a[3] * b[1],
            a[0] * b[2] + a[2] * b[3], a[1] * b[2] + a[3] * b[3],
            a[0] * b[4] + a[2] * b[5] + a[4], a[1] * b[4] + a[3] * b[5] + a[5])


IDENTITY = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)


def _parse_transform(text):
    m = IDENTITY
    for name, args in re.findall(r"([a-zA-Z]+)\s*\(([^)]*)\)", text or ""):
        v = [float(x) for x in re.findall(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?", args)]
        name = name.lower()
        if name == "matrix" and len(v) == 6:
            t = tuple(v)
        elif name == "translate":
            t = (1, 0, 0, 1, v[0], v[1] if len(v) > 1 else 0.0)
        elif name == "scale":
            t = (v[0], 0, 0, v[1] if len(v) > 1 else v[0], 0, 0)
        elif name == "rotate":
            a = math.radians(v[0])
            t = (math.cos(a), math.sin(a), -math.sin(a), math.cos(a), 0, 0)
            if len(v) == 3:
                t = _mat_mul(_mat_mul((1, 0, 0, 1, v[1], v[2]), t),
                             (1, 0, 0, 1, -v[1], -v[2]))
        elif name == "skewx":
            t = (1, 0, math.tan(math.radians(v[0])), 1, 0, 0)
        elif name == "skewy":
            t = (1, math.tan(math.radians(v[0])), 0, 1, 0, 0)
        else:
            continue
        m = _mat_mul(m, t)
    return m


def _apply(m, p):
    return (m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5])


def _bezier_curve(beziers, m, closed):
    """One subpath's cubics as ONE curve, exactly: a polyline when every span is straight
    (svgpath emits a line as the cubic with handles at 1/3 and 2/3), else a degree-3 NURBS
    whose spans ARE the cubics (knots of multiplicity 3)."""
    def straight(b):
        p0, c1, c2, p1 = b
        e1 = (p0[0] + (p1[0] - p0[0]) / 3, p0[1] + (p1[1] - p0[1]) / 3)
        e2 = (p0[0] + 2 * (p1[0] - p0[0]) / 3, p0[1] + 2 * (p1[1] - p0[1]) / 3)
        L = max(1e-300, math.dist(p0, p1))
        return math.dist(c1, e1) <= 1e-12 * L and math.dist(c2, e2) <= 1e-12 * L
    if all(straight(b) for b in beziers):
        pts = [_apply(m, beziers[0][0])] + [_apply(m, b[3]) for b in beziers]
        return r3.PolylineCurve([r3.Point3d(x, y, 0.0) for x, y in pts])
    ctrl = [beziers[0][0]]
    for b in beziers:
        ctrl += [b[1], b[2], b[3]]
    n = len(beziers)
    c = r3.NurbsCurve(3, False, 4, len(ctrl))
    for i, q in enumerate(ctrl):
        x, y = _apply(m, q)
        c.Points[i] = r3.Point4d(x, y, 0.0, 1.0)
    knots = [float(i) for i in range(n + 1) for _ in range(3)]
    for i, kv in enumerate(knots):
        c.Knots[i] = kv
    return c


def _packed_bezier_curve(points, start, end, m, closed):
    """Construct one exact curve directly from packed native cubic rows."""
    def point(cubic, pair):
        offset = cubic * 8 + pair * 2
        return points[offset], points[offset + 1]

    def straight(cubic):
        p0, c1, c2, p1 = (point(cubic, i) for i in range(4))
        e1 = (p0[0] + (p1[0] - p0[0]) / 3,
              p0[1] + (p1[1] - p0[1]) / 3)
        e2 = (p0[0] + 2 * (p1[0] - p0[0]) / 3,
              p0[1] + 2 * (p1[1] - p0[1]) / 3)
        length = max(1e-300, math.dist(p0, p1))
        return (math.dist(c1, e1) <= 1e-12 * length
                and math.dist(c2, e2) <= 1e-12 * length)

    if all(straight(cubic) for cubic in range(start, end)):
        source = [point(start, 0)] + [point(cubic, 3)
                                     for cubic in range(start, end)]
        return r3.PolylineCurve(
            [r3.Point3d(*_apply(m, value), 0.0) for value in source])
    count = end - start
    curve = r3.NurbsCurve(3, False, 4, 1 + 3 * count)
    controls = [point(start, 0)]
    for cubic in range(start, end):
        controls.extend((point(cubic, 1), point(cubic, 2), point(cubic, 3)))
    for i, value in enumerate(controls):
        x, y = _apply(m, value)
        curve.Points[i] = r3.Point4d(x, y, 0.0, 1.0)
    for i, knot in enumerate(float(k) for k in range(count + 1) for _ in range(3)):
        curve.Knots[i] = knot
    return curve


def _conic(cx, cy, rx, ry, m):
    """The EXACT rational ellipse (circle when rx == ry), mapped through the affine `m` --
    an affine map of a rational curve is the curve of the mapped control points (weights
    unchanged), so this stays exact under any SVG transform."""
    nc = r3.Circle(r3.Point3d(0, 0, 0), 1.0).ToNurbsCurve()
    for i in range(len(nc.Points)):
        q = nc.Points[i]
        w = q.W
        x, y = _apply(m, (cx + rx * q.X / w, cy + ry * q.Y / w))
        nc.Points[i] = r3.Point4d(x * w, y * w, 0.0, w)
    return nc


def _svg_style(el, inherited):
    """Computed subset of SVG style needed for import (paint + visibility)."""
    style = dict(inherited)
    for part in (el.get("style") or "").split(";"):
        if ":" in part:
            key, value = part.split(":", 1)
            style[key.strip().lower()] = value.strip()
    for key in ("stroke", "fill", "display", "visibility"):
        if el.get(key) is not None:
            style[key] = el.get(key).strip()
    return style


def _svg_rgb(value):
    """Common SVG colour spellings -> 8-bit RGB, or None for no paint/unknown."""
    text = (value or "").strip().lower()
    if not text or text in ("none", "transparent", "currentcolor") or text.startswith("url("):
        return None
    named = {"black": (0, 0, 0), "white": (255, 255, 255), "red": (255, 0, 0),
             "green": (0, 128, 0), "blue": (0, 0, 255), "yellow": (255, 255, 0),
             "cyan": (0, 255, 255), "aqua": (0, 255, 255),
             "magenta": (255, 0, 255), "fuchsia": (255, 0, 255),
             "gray": (128, 128, 128), "grey": (128, 128, 128)}
    if text in named:
        return named[text]
    if re.fullmatch(r"#[0-9a-f]{3}", text):
        return tuple(int(ch * 2, 16) for ch in text[1:])
    if re.fullmatch(r"#[0-9a-f]{6}", text):
        return tuple(int(text[i:i + 2], 16) for i in (1, 3, 5))
    match = re.fullmatch(r"rgb\s*\(([^)]*)\)", text)
    if match:
        bits = [x.strip() for x in match.group(1).split(",")]
        if len(bits) == 3:
            try:
                if all(x.endswith("%") for x in bits):
                    return tuple(max(0, min(255, round(float(x[:-1]) * 2.55))) for x in bits)
                return tuple(max(0, min(255, round(float(x)))) for x in bits)
            except ValueError:
                return None
    return None


def _read_svg(path, model, offset=(0.0, 0.0)):
    from . import native_pure, svgpath

    root = ET.parse(path).getroot()
    vb = [float(v) for v in re.split(r"[\s,]+", (root.get("viewBox") or "").strip()) if v]
    w, wu = _num_unit(root.get("width"))
    h, hu = _num_unit(root.get("height"))
    if len(vb) == 4 and w and wu in SVG_UNIT_MM and wu != "%":
        s = w * SVG_UNIT_MM[wu] / vb[2]          # mm per user unit
        unit_note = f"user unit = {s:g} mm (width {w:g}{wu} / viewBox {vb[2]:g})"
    else:
        s = SVG_UNIT_MM["px"]
        unit_note = "user unit = 1 px = 1/96 in"
    if len(vb) == 4:
        top = vb[1] + vb[3]
        left = vb[0]
    else:
        left = 0.0
        top = (h * SVG_UNIT_MM.get(hu, SVG_UNIT_MM["px"]) / s) if h else 0.0
    k = s / _units().UNIT_SCALE_MM[_model_unit(model)]   # model units per user unit
    # user -> model: x' = k (x - left), y' = k (top - y), plus an optional
    # model-space page offset used by PDF/AI multi-page import.
    base = (k, 0.0, 0.0, -k, -k * left + offset[0], k * top + offset[1])
    out = Imported()
    if len(vb) == 4:
        out.page_size = (abs(vb[2] * k), abs(vb[3] * k))
    elif w and h:
        out.page_size = (abs(w * SVG_UNIT_MM.get(wu, SVG_UNIT_MM["px"]) /
                             _units().UNIT_SCALE_MM[_model_unit(model)]),
                         abs(h * SVG_UNIT_MM.get(hu, SVG_UNIT_MM["px"]) /
                             _units().UNIT_SCALE_MM[_model_unit(model)]))
    arcs = skipped = clipped = 0
    ids = {el.get("id"): el for el in root.iter() if el.get("id")}
    layer_colors = {}

    def item_layer(label, style):
        # A stroked path uses its stroke colour; a fill-only path uses its fill.
        # Unknown/default paint stays black, matching SVG's default fill.
        rgb = _svg_rgb(style.get("stroke")) or _svg_rgb(style.get("fill")) or (0, 0, 0)
        if label:
            name = label
            prior = layer_colors.get(name)
            if prior is not None and prior != rgb:
                name = f"{label} [#{rgb[0]:02X}{rgb[1]:02X}{rgb[2]:02X}]"
            layer_colors[name] = rgb
            out.layers[name] = rgb
            return name
        if rgb != (0, 0, 0):
            name = f"Vector #{rgb[0]:02X}{rgb[1]:02X}{rgb[2]:02X}"
            layer_colors[name] = rgb
            out.layers[name] = rgb
            return name
        return None

    def add(geom, base_name, label, style):
        out.items.append((geom, base_name, item_layer(label, style)))

    def add_path_data(d, transform, label, style, force_closed=None):
        packed = None
        if native_pure._svg_import_native_active(d):
            packed = native_pure._native_svgpath_packed(d)
        if packed is not None:
            points, offsets, flags, cubic_count, subpath_count = packed
            for subpath in range(subpath_count):
                start = offsets[subpath]
                end = offsets[subpath + 1] if subpath + 1 < subpath_count else cubic_count
                if end > start:
                    add(_packed_bezier_curve(
                        points, start, end, transform,
                        bool(flags[subpath]) if force_closed is None else force_closed),
                        "Curve", label, style)
            return
        for subpath in svgpath.parse_path(d):
            if subpath["beziers"]:
                add(_bezier_curve(
                    subpath["beziers"], transform,
                    subpath["closed"] if force_closed is None else force_closed),
                    "Curve", label, style)

    def walk(el, m, layer=None, inherited_style=None, resolving=()):
        nonlocal arcs, skipped, clipped
        style = _svg_style(el, inherited_style or {})
        if style.get("display", "").lower() == "none" or \
                style.get("visibility", "").lower() in ("hidden", "collapse"):
            return
        m = _mat_mul(m, _parse_transform(el.get("transform")))
        tag = el.tag.rsplit("}", 1)[-1]
        if tag == "g":
            groupmode = next((v for k, v in el.attrib.items() if k.endswith("}groupmode")), None)
            label = next((v for k, v in el.attrib.items() if k.endswith("}label")), None)
            if groupmode == "layer" and label:
                layer = label
        if el.get("clip-path"):
            clipped += 1
        f = lambda n, d=0.0: float(el.get(n, d) or d)  # noqa: E731
        geometry_tags = {"path", "circle", "ellipse", "rect", "line", "polyline", "polygon"}
        # LibreOffice writes non-drawing helpers such as object BoundingBox
        # rectangles with both paints explicitly disabled. They must never become
        # imported document curves.
        if tag in geometry_tags and style.get("fill", "").lower() == "none" \
                and style.get("stroke", "").lower() == "none":
            return

        if tag == "path":
            d = el.get("d") or ""
            if re.search(r"[Aa]", d):
                arcs += 1
            add_path_data(d, m, layer, style)
        elif tag in ("circle", "ellipse"):
            rx = f("r") if tag == "circle" else f("rx")
            ry = f("r") if tag == "circle" else f("ry")
            if rx > 0 and ry > 0:
                add(_conic(f("cx"), f("cy"), rx, ry, m),
                    "Circle" if tag == "circle" else "Ellipse", layer, style)
        elif tag == "rect":
            x, y, ww, hh = f("x"), f("y"), f("width"), f("height")
            if f("rx") or f("ry"):
                rx = f("rx") or f("ry")
                ry = f("ry") or rx
                d = (f"M{x + rx},{y} H{x + ww - rx} A{rx},{ry} 0 0 1 {x + ww},{y + ry} "
                     f"V{y + hh - ry} A{rx},{ry} 0 0 1 {x + ww - rx},{y + hh} H{x + rx} "
                     f"A{rx},{ry} 0 0 1 {x},{y + hh - ry} V{y + ry} "
                     f"A{rx},{ry} 0 0 1 {x + rx},{y} Z")
                arcs += 1
                add_path_data(d, m, layer, style, force_closed=True)
            elif ww > 0 and hh > 0:
                pts = [(x, y), (x + ww, y), (x + ww, y + hh), (x, y + hh), (x, y)]
                add(r3.PolylineCurve(
                    [r3.Point3d(*_apply(m, p), 0.0) for p in pts]),
                    "Rectangle", layer, style)
        elif tag == "line":
            pts = [(f("x1"), f("y1")), (f("x2"), f("y2"))]
            add(r3.LineCurve(r3.Point3d(*_apply(m, pts[0]), 0.0),
                             r3.Point3d(*_apply(m, pts[1]), 0.0)),
                "Line", layer, style)
        elif tag in ("polyline", "polygon"):
            v = [float(t) for t in re.findall(
                r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?", el.get("points") or "")]
            pts = list(zip(v[0::2], v[1::2]))
            if tag == "polygon" and pts:
                pts.append(pts[0])
            if len(pts) >= 2:
                add(r3.PolylineCurve(
                    [r3.Point3d(*_apply(m, p), 0.0) for p in pts]),
                    "Polyline", layer, style)
        elif tag == "use":
            href = el.get("href") or el.get("{http://www.w3.org/1999/xlink}href") or ""
            target_id = href[1:] if href.startswith("#") else ""
            target = ids.get(target_id)
            if target is None or target_id in resolving:
                skipped += 1
                return
            use_m = _mat_mul(m, (1, 0, 0, 1, f("x"), f("y")))
            walk(target, use_m, layer, style, resolving + (target_id,))
            return
        elif tag in ("text", "image", "tspan"):
            skipped += 1
            return
        if tag in ("svg", "g", "a", "switch", "symbol") or \
                tag == root.tag.rsplit("}", 1)[-1]:
            for child in el:
                walk(child, m, layer, style, resolving)

    for child in root:
        walk(child, base)
    out.notes.append(unit_note)
    if arcs:
        out.notes.append(f"APPROXIMATE: {arcs} path(s) with elliptical arcs came in as "
                         f"cubic Beziers within 3e-4 of the radius (SVG arcs are not "
                         f"NURBS-exact through svgpath)")
    if skipped:
        out.notes.append(f"NOT imported: {skipped} text/image/unresolved-use element(s)")
    if clipped:
        out.notes.append(f"WARNING: {clipped} clipped group/path(s); clip boundaries are not "
                         "applied, so geometry outside a complex clip may remain")
    return out


def _read_pdf_ai(path, model):
    """Import PDF/AI painting paths as real curves, never as a raster image."""
    from . import vector_import

    out = Imported()
    y_offset = 0.0
    with vector_import.converted_svg_pages(path) as (pages, conversion_notes):
        for page_number, svg_path in enumerate(pages, start=1):
            got = _read_svg(svg_path, model, offset=(0.0, y_offset))
            out.items.extend(got.items)
            out.layers.update(got.layers)
            # The SVG unit note is useful once; repeated Poppler pages have the same
            # point-based unit. Keep page-specific approximation/skip reports.
            for note in got.notes:
                if note not in out.notes:
                    out.notes.append(note)
            if got.page_size:
                # OURS: pages are adjacent, bottom-to-top; this keeps placement
                # deterministic without inventing an inter-page gap.
                y_offset += got.page_size[1]
            elif page_number < len(pages):
                out.notes.append(
                    f"page {page_number} has no measurable page height; later pages overlap")
        out.notes.extend(conversion_notes)
    return out


# --------------------------------------------------------------------------- CorelDRAW


def _tdraw_color(value):
    """A TraceDraw colour record to an 8-bit display RGB layer colour."""
    if not isinstance(value, dict):
        return None
    model = str(value.get("model", "")).lower()
    try:
        if model == "rgb":
            rgb = (float(value["r"]), float(value["g"]), float(value["b"]))
        elif model == "cmyk":
            c, m, y, k = (float(value[key]) for key in ("c", "m", "y", "k"))
            rgb = (1.0 - min(1.0, c + k), 1.0 - min(1.0, m + k),
                   1.0 - min(1.0, y + k))
        elif model == "gray":
            rgb = (float(value["v"]),) * 3
        elif model == "registration":
            rgb = (0.0, 0.0, 0.0)
        else:
            return None
    except (KeyError, TypeError, ValueError):
        return None
    if not all(math.isfinite(component) for component in rgb):
        return None
    return tuple(round(max(0.0, min(1.0, component)) * 255.0) for component in rgb)


def _tdraw_outline(shape, styles):
    stroke = shape.get("stroke")
    style = styles.get(shape.get("style"))
    if isinstance(style, dict):
        parts = style.get("parts") if isinstance(style.get("parts"), dict) else {}
        if parts.get("outline", True):
            stroke = style.get("stroke")
    return stroke if isinstance(stroke, dict) else None


def _tdraw_width(shape, styles):
    stroke = _tdraw_outline(shape, styles)
    if stroke is None:
        return None
    if stroke.get("hairline") is True:
        return 0.0762
    try:
        width = float(stroke.get("width"))
    except (TypeError, ValueError):
        return None
    return width if math.isfinite(width) and width > 0.0 else None


def _tdraw_paint(shape, styles):
    """Representative object colour: outline first, then a solid fill."""
    stroke = _tdraw_outline(shape, styles)
    fill = shape.get("fill")
    style_id = shape.get("style")
    style = styles.get(style_id)
    if isinstance(style, dict):
        parts = style.get("parts") if isinstance(style.get("parts"), dict) else {}
        if parts.get("fill", True):
            fill = style.get("fill")
    if isinstance(stroke, dict):
        color = _tdraw_color(stroke.get("color"))
        if color is not None:
            return color
    if isinstance(fill, dict) and fill.get("fill") == "solid":
        color = _tdraw_color(fill)
        if color is not None:
            return color
    return (0, 0, 0)


def _tdraw_point(value):
    if not isinstance(value, dict):
        return None
    try:
        point = (float(value["x"]), float(value["y"]))
    except (KeyError, TypeError, ValueError):
        return None
    return point if all(math.isfinite(v) for v in point) else None


def _line_bezier(start, end):
    return (start,
            (start[0] + (end[0] - start[0]) / 3.0,
             start[1] + (end[1] - start[1]) / 3.0),
            (start[0] + 2.0 * (end[0] - start[0]) / 3.0,
             start[1] + 2.0 * (end[1] - start[1]) / 3.0),
            end)


def _tdraw_subpaths(commands):
    """TraceDraw ``BezPath`` JSON to separate ``(beziers, closed)`` subpaths."""
    out = []
    beziers = []
    start = current = None

    def finish(closed=False):
        nonlocal beziers, start, current
        if beziers:
            if closed and start is not None and current is not None \
                    and math.dist(current, start) > 1e-12:
                beziers.append(_line_bezier(current, start))
            out.append((beziers, bool(closed)))
        beziers = []
        start = current = None

    if not isinstance(commands, list):
        return out, 1
    invalid = 0
    for command in commands:
        if command == "ClosePath" or isinstance(command, dict) and "ClosePath" in command:
            finish(True)
            continue
        if not isinstance(command, dict) or len(command) != 1:
            invalid += 1
            continue
        name, value = next(iter(command.items()))
        if name == "MoveTo":
            finish(False)
            start = current = _tdraw_point(value)
            invalid += start is None
        elif name == "LineTo":
            end = _tdraw_point(value)
            if current is None or end is None:
                invalid += 1
                continue
            beziers.append(_line_bezier(current, end))
            current = end
        elif name == "CurveTo":
            points = [_tdraw_point(point) for point in value] if isinstance(value, list) else []
            if current is None or len(points) != 3 or any(point is None for point in points):
                invalid += 1
                continue
            beziers.append((current, points[0], points[1], points[2]))
            current = points[2]
        else:
            invalid += 1
    finish(False)
    return out, invalid


def _tdraw_rect(kind, transform):
    rect = kind.get("rect") if isinstance(kind.get("rect"), dict) else {}
    try:
        x0, y0, x1, y1 = (float(rect[key]) for key in ("x0", "y0", "x1", "y1"))
        radius = max(0.0, float(kind.get("radius", 0.0)))
    except (KeyError, TypeError, ValueError):
        return None, False
    if not all(math.isfinite(v) for v in (x0, y0, x1, y1, radius)) or x0 == x1 or y0 == y1:
        return None, False
    x0, x1 = sorted((x0, x1))
    y0, y1 = sorted((y0, y1))
    radius = min(radius, (x1 - x0) / 2.0, (y1 - y0) / 2.0)
    if radius <= 1e-15:
        points = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]
        return r3.PolylineCurve([r3.Point3d(*_apply(transform, point), 0.0)
                                 for point in points]), False
    k = 0.5522847498307936 * radius
    points = [(x0 + radius, y0), (x1 - radius, y0), (x1, y0 + radius),
              (x1, y1 - radius), (x1 - radius, y1), (x0 + radius, y1),
              (x0, y1 - radius), (x0, y0 + radius), (x0 + radius, y0)]
    beziers = [
        _line_bezier(points[0], points[1]),
        (points[1], (x1 - radius + k, y0), (x1, y0 + radius - k), points[2]),
        _line_bezier(points[2], points[3]),
        (points[3], (x1, y1 - radius + k), (x1 - radius + k, y1), points[4]),
        _line_bezier(points[4], points[5]),
        (points[5], (x0 + radius - k, y1), (x0, y1 - radius + k), points[6]),
        _line_bezier(points[6], points[7]),
        (points[7], (x0, y0 + radius - k), (x0 + radius - k, y0), points[8]),
    ]
    return _bezier_curve(beziers, transform, True), True


def _tdraw_polygon(kind, transform):
    rect = kind.get("rect") if isinstance(kind.get("rect"), dict) else {}
    try:
        x0, y0, x1, y1 = (float(rect[key]) for key in ("x0", "y0", "x1", "y1"))
        count = max(3, min(500, int(kind.get("points", 3))))
        sharpness = max(0.0, min(1.0, float(kind.get("sharpness", 0.0))))
        twist = float(kind.get("twist", 0.0))
    except (KeyError, TypeError, ValueError):
        return []
    if not all(math.isfinite(v) for v in (x0, y0, x1, y1, sharpness, twist)):
        return []
    cx, cy = ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
    rx, ry = (abs(x1 - x0) / 2.0, abs(y1 - y0) / 2.0)
    complex_step = kind.get("complex")
    paths = []
    if complex_step is not None:
        try:
            step = max(2, min(count - 1, int(complex_step) + 1))
        except (TypeError, ValueError):
            return []
        vertices = [(cx + rx * math.cos(math.pi / 2.0 - i * math.tau / count),
                     cy + ry * math.sin(math.pi / 2.0 - i * math.tau / count))
                    for i in range(count)]
        cycles = math.gcd(count, step)
        for start in range(cycles):
            points = [vertices[(start + i * step) % count] for i in range(count // cycles)]
            points.append(points[0])
            paths.append(points)
    else:
        star = sharpness > 0.0 or twist != 0.0
        n = count * 2 if star else count
        inner = 1.0 - sharpness if sharpness > 0.0 else math.cos(math.pi / count)
        points = []
        for i in range(n):
            angle = math.pi / 2.0 - i * math.tau / n
            scale = 1.0
            if star and i % 2:
                angle += twist
                scale = inner
            points.append((cx + rx * scale * math.cos(angle),
                           cy + ry * scale * math.sin(angle)))
        points.append(points[0])
        paths.append(points)
    return [r3.PolylineCurve([r3.Point3d(*_apply(transform, point), 0.0)
                              for point in points]) for points in paths]


def _read_tdraw(path, model):
    """Read TraceDraw JSON as real curves while retaining pages and source layers."""
    try:
        with open(path, encoding="utf-8") as stream:
            document = json.load(stream)
    except (OSError, UnicodeError, json.JSONDecodeError) as exc:
        raise ValueError(f"invalid TraceDraw drawing: {exc}") from exc
    return _read_tdraw_document(document, model)


def _read_tdraw_document(document, model):
    """Convert an already-decoded TraceDraw document without temporary files."""
    if not isinstance(document, dict) or not isinstance(document.get("pages"), list) \
            or not document["pages"]:
        raise ValueError("TraceDraw drawing has no readable pages")

    out = Imported()
    k = 1.0 / _units().UNIT_SCALE_MM[_model_unit(model)]
    styles = {style.get("id"): style for style in document.get("object_styles", [])
              if isinstance(style, dict) and style.get("id") is not None}
    symbols = document.get("symbols") if isinstance(document.get("symbols"), list) else []
    unsupported = {}
    invalid_commands = rounded = 0
    y_offset = 0.0

    def transform_of(value):
        if not isinstance(value, list) or len(value) != 6:
            return IDENTITY
        try:
            transform = tuple(float(component) for component in value)
        except (TypeError, ValueError):
            return IDENTITY
        return transform if all(math.isfinite(component) for component in transform) else IDENTITY

    def walk_shape(shape, parent, layer, symbol_stack=()):
        nonlocal invalid_commands, rounded
        if not isinstance(shape, dict) or shape.get("visible", True) is False \
                or float(shape.get("opacity", 1.0) or 0.0) <= 0.0:
            return
        kind = shape.get("kind") if isinstance(shape.get("kind"), dict) else {}
        shape_type = str(kind.get("type", "unknown")).lower()
        transform = _mat_mul(parent, transform_of(shape.get("transform")))
        base_name = str(shape.get("name") or {
            "path": "Curve", "ellipse": "Ellipse", "rect": "Rectangle",
            "polygon": "Polygon"}.get(shape_type, "Object"))
        item_layer = layer
        width = None
        if shape_type in ("path", "ellipse", "rect", "polygon"):
            color = _tdraw_paint(shape, styles)
            prior = out.layers.get(item_layer)
            if prior is not None and prior != color:
                item_layer = f"{layer} [#{color[0]:02X}{color[1]:02X}{color[2]:02X}]"
            out.layers[item_layer] = color
            width = _tdraw_width(shape, styles)

        def add_curve(curve):
            out.items.append((curve, base_name, item_layer))
            if width is not None:
                out.plot_widths[id(curve)] = width

        if shape_type == "path":
            subpaths, bad = _tdraw_subpaths(kind.get("path"))
            invalid_commands += bad
            for beziers, closed in subpaths:
                add_curve(_bezier_curve(beziers, transform, closed))
        elif shape_type == "ellipse":
            rect = kind.get("rect") if isinstance(kind.get("rect"), dict) else {}
            if kind.get("arc") is not None:
                unsupported["ellipse arc"] = unsupported.get("ellipse arc", 0) + 1
                return
            try:
                x0, y0, x1, y1 = (float(rect[key]) for key in ("x0", "y0", "x1", "y1"))
            except (KeyError, TypeError, ValueError):
                invalid_commands += 1
                return
            if x0 != x1 and y0 != y1 and all(math.isfinite(v) for v in (x0, y0, x1, y1)):
                add_curve(_conic((x0 + x1) / 2.0, (y0 + y1) / 2.0,
                                 abs(x1 - x0) / 2.0, abs(y1 - y0) / 2.0,
                                 transform))
        elif shape_type == "rect":
            curve, approximate = _tdraw_rect(kind, transform)
            if curve is not None:
                add_curve(curve)
                rounded += int(approximate)
        elif shape_type == "polygon":
            for curve in _tdraw_polygon(kind, transform):
                add_curve(curve)
        elif shape_type == "group":
            for child in kind.get("children", []):
                walk_shape(child, transform, layer, symbol_stack)
        elif shape_type == "symbolinstance":
            try:
                index = int(kind.get("index"))
                symbol = symbols[index]
            except (TypeError, ValueError, IndexError):
                unsupported["invalid symbol instance"] = \
                    unsupported.get("invalid symbol instance", 0) + 1
                return
            if index in symbol_stack or not isinstance(symbol, dict):
                unsupported["recursive symbol instance"] = \
                    unsupported.get("recursive symbol instance", 0) + 1
                return
            walk_shape(symbol.get("shape"), transform, layer, symbol_stack + (index,))
        else:
            unsupported[shape_type] = unsupported.get(shape_type, 0) + 1

    pages = document["pages"]
    masters = document.get("master") if isinstance(document.get("master"), list) else []
    for page_index, page in enumerate(pages):
        if not isinstance(page, dict):
            continue
        size = page.get("size") if isinstance(page.get("size"), dict) else {}
        try:
            width, height = float(size["width"]), float(size["height"])
        except (KeyError, TypeError, ValueError):
            raise ValueError(f"TraceDraw page {page_index + 1} has no measurable size")
        if not (math.isfinite(width) and math.isfinite(height) and width > 0.0 and height > 0.0):
            raise ValueError(f"TraceDraw page {page_index + 1} has no measurable size")
        base = (k, 0.0, 0.0, k, 0.0, y_offset)
        page_layers = []
        for master in masters:
            scope = str(master.get("scope", "all")).lower() if isinstance(master, dict) else ""
            if scope == "all" or scope == "odd" and page_index % 2 == 0 \
                    or scope == "even" and page_index % 2 == 1:
                page_layers.append(master)
        if isinstance(page.get("layers"), list):
            page_layers.extend(page["layers"])
        for layer_number, layer_record in enumerate(page_layers, start=1):
            if not isinstance(layer_record, dict) or layer_record.get("visible", True) is False:
                continue
            layer = str(layer_record.get("name") or f"CorelDRAW Layer {layer_number}")
            shapes = layer_record.get("shapes")
            if not isinstance(shapes, list):
                continue
            for shape in shapes:
                walk_shape(shape, base, layer)
        y_offset += height * k
        if page_index == 0:
            out.page_size = (width * k, height * k)
    out.notes.append("TraceDraw coordinates interpreted as millimetres")
    if invalid_commands:
        out.notes.append(f"NOT imported: {invalid_commands} invalid path command(s)")
    if rounded:
        out.notes.append(
            f"APPROXIMATE: {rounded} rounded rectangle(s) use cubic quarter-circle paths")
    if unsupported:
        detail = ", ".join(f"{count} {kind}" for kind, count in sorted(unsupported.items()))
        out.notes.append(f"NOT imported: unsupported TraceDraw object(s): {detail}")
    return out


def _read_cdr_tracedraw(path, model, reason):
    from . import tracedraw

    with tempfile.TemporaryDirectory(prefix="narwhal3d_cdr_import_") as directory:
        try:
            structured_path, notes = tracedraw.cdr_to_tdraw(path, directory)
        except tracedraw.TraceDrawError as exc:
            raise ValueError(str(exc)) from exc
        out = _read_tdraw(structured_path, model)
        fallback = f"Native v15 CDR subset unavailable ({reason}); used local TraceDraw"
        out.notes.insert(0, fallback)
        out.notes.extend(note for note in notes if note not in out.notes)
        return out


def _cdr_unsupported_reason(message):
    lowered = message.lower()
    markers = (
        "supports version 15",
        "valid v15 packages without metadata/metadata.xml",

        "unsupported non-curve object",
        "needs one drawing page",
        "contains no supported curve objects",
    )
    return message if any(marker in lowered for marker in markers) else None


def _read_cdr(path, model):
    from . import cdr_reader, embedded_cdr

    try:
        drawing = cdr_reader.read_cdr(path)
    except cdr_reader.CDRReadError as exc:
        original_error = exc
    else:
        return _import_native_v15_drawing(drawing, model)

    try:
        embedded = embedded_cdr.decode(path)
    except embedded_cdr.EmbeddedCDRUnsupported as embedded_error:
        return _read_cdr_tracedraw(path, model, str(embedded_error))
    except embedded_cdr.EmbeddedCDRUnavailable as embedded_error:
        hint = embedded_cdr.version_hint(path)
        if hint is not None:
            raise ValueError(str(embedded_error)) from embedded_error
        unsupported = _cdr_unsupported_reason(str(original_error))
        if unsupported is not None:
            return _read_cdr_tracedraw(path, model, unsupported)
        raise ValueError(
            f"malformed CorelDRAW file refused without converter fallback: {original_error}") \
            from original_error
    except embedded_cdr.EmbeddedCDRError as embedded_error:
        raise ValueError(
            f"malformed CorelDRAW file refused without converter fallback: {embedded_error}") \
            from embedded_error
    else:
        out = _read_tdraw_document(embedded["document"], model)
        report = embedded["report"]
        out.notes.insert(0, f"CorelDRAW v{embedded['version']} decoded by Narwhal's "
                            "embedded TraceDraw Rust reader")
        out.notes.extend(f"TraceDraw warning: {warning}" for warning in report["warnings"])
        if report["skipped_objects"]:
            out.notes.append(f"NOT imported: {report['skipped_objects']} object(s) skipped by "
                             "the embedded CDR reader")
        return out


def _import_native_v15_drawing(drawing, model):
    out = Imported()
    scale = 1.0 / _units().UNIT_SCALE_MM[_model_unit(model)]
    transform = (scale, 0.0, 0.0, scale, 0.0, 0.0)
    layer_colors = {}
    for obj in drawing.objects:
        layer = obj.layer or "CorelDRAW Layer 1"
        color = tuple(obj.rgb)
        prior = layer_colors.get(layer)
        if prior is not None and prior != color:
            layer = f"{layer} [#{color[0]:02X}{color[1]:02X}{color[2]:02X}]"
        layer_colors[layer] = color
        out.layers[layer] = color
        for path_data in obj.paths:
            curve = _bezier_curve(path_data.beziers, transform, path_data.closed)
            out.items.append((curve, "Curve", layer))
            if obj.width_mm > 0.0:
                out.plot_widths[id(curve)] = obj.width_mm
    out.page_size = (drawing.width_mm * scale, drawing.height_mm * scale)
    out.notes.append(
        "CorelDRAW v15 decoded directly without an external converter "
        "(checked Rust reader with bounded Python compatibility fallback)")
    return out


# --------------------------------------------------------------------------- native project


def _read_narwhal(path, model):
    """Canonical native admission, followed by existing SDK/fragment host adaptation.

    No archive decoder lives here. The candidate stays separate from the active
    model, and its prepared exact bindings never replace the active registry.
    """
    from . import bridge, document_clipboard as fragments, kernel, library_geometry
    from . import narwhal_document
    from .kernel import occt_backend

    source = narwhal_document.load_model(path)
    # The existing single-history snapshot cannot restore definition/linetype
    # tables. Refuse the whole import, never the old 3dm route's skipped instances.
    if len(source.file.InstanceDefinitions):
        raise ValueError("native Import: block definition/instance mapping is not supported "
                         "by the current Undo snapshot; nothing was imported")
    for obj in source.file.Objects:
        if isinstance(obj.Geometry, r3.InstanceReference):
            raise ValueError(f"{obj.Attributes.Name}: native block instance import is not supported")
    library_geometry._admit_table_resources(source)
    factor = float(r3.UnitSystem.UnitScale(source.file.Settings.ModelUnitSystem,
                                           model.file.Settings.ModelUnitSystem))
    if not math.isfinite(factor) or factor <= 0:
        raise ValueError("native Import: cannot convert the source document units")
    # Existing resource handling embeds verified image bytes and uses persistent
    # content-addressed resources, not a native-load temporary or the source file.
    library_geometry._pictures(source)
    prepared = {kernel.master_key_of(g): shape
                for g, shape in source._native_master_bindings}
    scale = r3.Transform.Scale(r3.Point3d(0, 0, 0), factor)
    out = Imported()
    materials = {str(i): r3.CommonObject.Decode(m.Encode())
                 for i, m in enumerate(source.file.Materials)}
    groups = {str(i): r3.CommonObject.Decode(g.Encode())
              for i, g in enumerate(source.file.Groups)}
    layers = {}
    for i, layer in enumerate(source.file.Layers):
        material = str(layer.RenderMaterialIndex)
        layers[str(i)] = fragments.DecodedLayer(
            r3.CommonObject.Decode(layer.Encode()), None,
            material if material in materials else None)
        out.layers[layer.Name] = tuple(layer.Color)[:3]
    holder = r3.File3dm()
    objects = []
    for obj in source.file.Objects:
        geometry = obj.Geometry.Duplicate()
        if geometry is None:
            raise ValueError(f"{obj.Attributes.Name}: geometry could not be duplicated")
        master = prepared.get(kernel.master_key_of(obj.Geometry))
        if master is not None:
            # The canonical loader's validated payload is authoritative, including
            # projects whose exact geometry has no replayable construction history.
            if not kernel.record_recipe(geometry, occt_backend.native_master_recipe(master)):
                raise ValueError(f"{obj.Attributes.Name}: exact import recipe could not be stored")
            kernel.register_master(geometry, master)
        geometry = bridge.transform_geometry(geometry, scale)
        library_geometry._check_geometry(geometry, obj.Attributes.Name)
        attrs = source._object_registry.observer.copy_attributes(
            source.file, str(obj.Attributes.Id), holder)
        layer = str(attrs.LayerIndex)
        if layer not in layers:
            raise ValueError(f"{attrs.Name}: source layer is missing")
        memberships = tuple(str(index) for index in (attrs.GetGroupList2() or ()))
        if any(group not in groups for group in memberships):
            raise ValueError(f"{attrs.Name}: source group is missing")
        material = str(attrs.MaterialIndex)
        objects.append(fragments.DecodedObject(
            geometry, attrs, layer, material if material in materials else None, memberships))
        out.items.append((geometry, attrs.Name or type(geometry).__name__, layers[layer].layer.Name))
    out.native_fragment = fragments.DecodedFragment(tuple(objects), layers, materials, groups)
    if abs(factor - 1.0) > 1e-15:
        out.notes.append(f"scaled from {source.unit_system()} to {model.unit_system()} by {factor:g}")
    return out


def _merge_narwhal(ctx, path, got):
    """Use the existing fragment transaction and ordinary Import Undo record."""
    from . import library_geometry

    try:
        library_geometry._admit_table_resources(ctx.model)
    except (ValueError, RuntimeError) as exc:
        return False, f"Import: {exc}"
    ctx.begin_undo("Import")
    record = ctx.undo._open
    previous_before = record.before if record is not None else None
    try:
        names = commands._apply_document_fragment(ctx, got.native_fragment)
    except Exception as exc:
        # The fragment transaction already restored the model; restore its display
        # and remove only this failed operation's lazy capture, not an outer record.
        ctx.rebuild_display()
        if record is not None and ctx.undo._open is record:
            record.before = previous_before
        return False, f"Import: native project publication failed: {exc}"
    finally:
        ctx.end_undo()
    try:
        from .state import app_state
        if app_state.ctx is ctx and app_state.model is ctx.model:
            app_state._rebuild_layers()
    except Exception:  # noqa: BLE001 -- independent command contexts have no app state
        pass
    return True, _summary(path, got, len(names))


# --------------------------------------------------------------------------- 3DM


_ZERO_ID = "00000000-0000-0000-0000-000000000000"


def _named(label, names, limit=12):
    """``label: N ('a', 'b', ... and K more)`` -- a dropped resource is reported BY NAME."""
    names = [str(name) if name else "(unnamed)" for name in names]
    shown = ", ".join(repr(name) for name in names[:limit])
    more = f" and {len(names) - limit} more" if len(names) > limit else ""
    return f"{label}: {len(names)} ({shown}{more})"


def _3dm_layer(source_layer):
    """The source layer fields the single Undo snapshot replays (`_LAYER_FIELDS`)."""
    from .model import NarwhalModel

    layer = r3.Layer()
    for field in NarwhalModel._LAYER_FIELDS:
        setattr(layer, field, getattr(source_layer, field))
    return layer


def _read_3dm(path, model):
    """Read a native model for merging into ``model`` without replacing that document.

    ``NarwhalModel.load`` is also the Open path, so recipe-backed analytic geometry is
    rehydrated (and foreign polysurfaces adopted) before it leaves the source document.
    Uniform unit conversion goes through ``bridge.transform_geometry`` rather than bare
    ``Geometry.Transform`` so each exact master and recipe follows its document proxy.

    The objects travel as one document fragment -- the same transaction Paste and native
    Import use -- so groups (by new index), per-object materials (remapped index), object
    colours, plot settings and attribute user text arrive inside the ONE Import Undo record.
    Picture images are embedded on the geometry as content-addressed resources. Every
    source resource that is NOT carried is reported by name in the command message.

    MEASURED (upstream .NET API reference: FileIO.FileReadOptions.ImportMode): an import merges into an existing
    document, scaling for units, where "There can be existing layers, fonts, materials,
    dimension styles, hatch patterns ... with the same name as items being read". Units and
    views are OpenMode concerns. MEASURED (commands/insert.htm): objects go to their
    original layers, created if they do not already exist (matched by name here).
    OURS: imported groups get fresh unique names exactly as Paste's; materials are added
    as new table entries; names an Open generated are recorded so Save writes the file's
    own names back (`NarwhalModel.app_names`).
    """
    from . import bridge, document_clipboard as fragments, library_geometry
    from .model import NarwhalModel

    source = NarwhalModel.load(path)
    file = source.file
    factor = _scale(source.unit_system(), model)
    xform = None
    if abs(factor - 1.0) > 1e-15:
        xform = r3.Transform.Scale(r3.Point3d(0.0, 0.0, 0.0), factor)

    out = Imported()
    notes = []
    n_layers, n_materials, n_groups = len(file.Layers), len(file.Materials), len(file.Groups)
    used_layers, used_materials, used_groups = {}, set(), set()
    holder = r3.File3dm()
    observer = source._object_registry.observer
    objects, originals = [], []
    skipped_blocks = definition_members = 0
    pictures, picture_files, picture_failures = 0, set(), []
    linetype_objects = []

    def bitmap_names(item):
        names = set()
        attrs = item.Attributes
        indices = [attrs.MaterialIndex]
        if 0 <= attrs.LayerIndex < n_layers:
            indices.append(file.Layers[attrs.LayerIndex].RenderMaterialIndex)
        for index in indices:
            if 0 <= index < n_materials:
                texture = file.Materials[index].GetBitmapTexture()
                if texture is not None and texture.FileName:
                    names.add(re.split(r"[\\/]", texture.FileName)[-1])
        return names

    for fobj in file.Objects:
        geom = fobj.Geometry
        if isinstance(geom, r3.InstanceReference):
            skipped_blocks += 1
            continue
        if fobj.Attributes.IsInstanceDefinitionObject:
            definition_members += 1       # block geometry, never a loose model object
            continue
        if isinstance(geom, r3.Brep) and len(geom.Faces):
            # a Picture: our frame, or (reference files) an all-planar textured brep
            written = bitmap_names(fobj)
            framed = bridge.picture_frame(geom) is not None
            if framed or (written and all(geom.Faces[i].IsPlanar()
                                          for i in range(len(geom.Faces)))):
                try:
                    if library_geometry._embed_picture(fobj, source) is not None:
                        pictures += 1
                        picture_files |= written
                except (library_geometry.LibraryGeometryError, OSError, ValueError) as exc:
                    picture_failures.append(f"{fobj.Attributes.Name}: {exc}")
                geom = fobj.Geometry
        if xform is not None:
            geom = bridge.transform_geometry(geom.Duplicate(), xform)
        object_id = str(fobj.Attributes.Id)
        attrs = observer.copy_attributes(file, object_id, holder)
        layer_index = int(attrs.LayerIndex)
        if not 0 <= layer_index < n_layers:
            raise ValueError(f"{attrs.Name}: source layer {layer_index} is missing")
        used_layers[str(layer_index)] = layer_index
        material_key = None
        if (attrs.MaterialSource == r3.ObjectMaterialSource.MaterialFromObject
                and 0 <= attrs.MaterialIndex < n_materials):
            material_key = str(attrs.MaterialIndex)
            used_materials.add(attrs.MaterialIndex)
        if (attrs.LinetypeSource == r3.ObjectLinetypeSource.LinetypeFromObject
                or attrs.LinetypeIndex >= 0):
            linetype_objects.append(attrs.Name)
            attrs.LinetypeSource = r3.ObjectLinetypeSource.LinetypeFromLayer
            attrs.LinetypeIndex = -1          # a source index would name a DESTINATION linetype
        memberships = tuple(str(index) for index in (attrs.GetGroupList2() or ())
                            if 0 <= index < n_groups)
        used_groups.update(int(key) for key in memberships)
        objects.append(fragments.DecodedObject(geom, attrs, str(layer_index), material_key,
                                               memberships))
        originals.append(source.app_names.get(object_id, (attrs.Name,))[0])
        out.items.append((geom, attrs.Name or type(geom).__name__ or "Object",
                          file.Layers[layer_index].Name))

    # MEASURED (insert.htm): a layer that already exists is used as it is, so only a
    # layer this Import creates brings its render material.
    existing = {(model.file.Layers[i].Name or "").casefold() for i in range(len(model.file.Layers))}
    layers, flattened, layer_linetypes, layer_text = {}, [], [], []
    for key, index in used_layers.items():
        source_layer = file.Layers[index]
        material = int(source_layer.RenderMaterialIndex)
        material_key = (str(material) if 0 <= material < n_materials
                        and (source_layer.Name or "").casefold() not in existing else None)
        if material_key is not None:
            used_materials.add(material)
        layers[key] = fragments.DecodedLayer(_3dm_layer(source_layer), None, material_key)
        out.layers[source_layer.Name] = tuple(source_layer.Color)[:3]
        if str(source_layer.ParentLayerId) != _ZERO_ID:
            flattened.append(source_layer.FullPath or source_layer.Name)
        if source_layer.LinetypeIndex >= 0:
            layer_linetypes.append(source_layer.Name)
        if source_layer.UserStringCount:
            layer_text.append(source_layer.Name)
    materials = {str(index): r3.CommonObject.Decode(file.Materials[index].Encode())
                 for index in sorted(used_materials)}
    groups, group_text = {}, []
    for index in sorted(used_groups):
        source_group = file.Groups.FindIndex(index)
        group = r3.Group()                    # the fields the Undo snapshot replays
        group.Name = source_group.Name or ""
        groups[str(index)] = group
        if source_group.UserStringCount:
            group_text.append(source_group.Name)
    out.native_fragment = fragments.DecodedFragment(tuple(objects), layers, materials, groups)
    out.original_names = tuple(originals)

    # Everything below is reported, never silently dropped.
    if xform is not None:
        notes.append(f"scaled from {source.unit_system()} to {model.unit_system()} by {factor:g}")
    definitions = [file.InstanceDefinitions[i].Name for i in range(len(file.InstanceDefinitions))]
    blocks = (f"{_named('definitions', definitions)}, {definition_members} member object(s)"
              if definitions or definition_members else "")
    if skipped_blocks:
        notes.append(f"skipped {skipped_blocks} block instance(s): importing block definitions "
                     f"is not implemented yet" + (f" ({blocks})" if blocks else ""))
    elif blocks:
        notes.append(f"NOT imported: block definitions are not implemented yet ({blocks})")
    out.carried_pictures = pictures
    dropped = []
    unused = [file.Layers[i].Name for i in range(n_layers) if str(i) not in used_layers]
    if unused:
        dropped.append(_named("layers holding no imported object", unused))
    if flattened:
        dropped.append(_named("sublayer hierarchy (placed at top level; the Undo snapshot "
                              "cannot restore nested layers yet)", flattened))
    if layer_text:
        dropped.append(_named("layer user text", layer_text))
    unused = [file.Groups.FindIndex(i).Name for i in range(n_groups) if i not in used_groups]
    if unused:
        dropped.append(_named("groups with no imported member", unused))
    if group_text:
        dropped.append(_named("group user text", group_text))
    unused = [file.Materials[i].Name for i in range(n_materials) if i not in used_materials]
    if unused:
        dropped.append(_named("materials no imported object or new layer uses", unused))
    # MEASURED (rhino3dm 8.35): releasing ANY `File3dm.Linetypes` entry wrapper segfaults
    # the process, so the table is reported by count; objects using one are named below.
    if len(file.Linetypes):
        dropped.append(f"linetypes: {len(file.Linetypes)} (the Undo snapshot cannot restore "
                       "the linetype table yet; names unreadable through rhino3dm)")
    if linetype_objects:
        dropped.append(_named("object linetypes (now By Layer)", linetype_objects))
    if layer_linetypes:
        dropped.append(_named("layer linetypes (now Continuous)", layer_linetypes))
    if picture_failures:
        dropped.append(_named("Picture images", picture_failures))
    try:
        embedded = list(file.EmbeddedFilePaths())
    except Exception:  # noqa: BLE001 -- an unreadable table is reported, not hidden
        embedded = None
    if embedded is None:
        dropped.append("embedded files: the table could not be read")
    else:
        unused = [name for name in embedded
                  if re.split(r"[\\/]", name)[-1] not in picture_files]
        if unused:
            dropped.append(_named("embedded files", [re.split(r"[\\/]", name)[-1]
                                                     for name in unused]))
    content = [f"{file.RenderContent[i].Kind} {file.RenderContent[i].Name}"
               for i in range(len(file.RenderContent))]
    if content:
        dropped.append(_named("render content", content))
    views = [file.NamedViews[i].Name for i in range(len(file.NamedViews))]
    if views:
        dropped.append(_named("named views", views))
    strings = [key for key, _value in file.Strings]
    if strings:
        dropped.append(_named("document user text entries", strings))
    if dropped:
        notes.append("NOT imported -- " + "; ".join(dropped))
    out.notes.extend(notes)
    return out


def _merge_3dm(ctx, path, got):
    """Publish a 3DM fragment inside the ordinary Import Undo record.

    Unlike native projects, the active document is not refused for table state the Undo
    snapshot cannot replay -- the previous 3DM route never refused it either.
    """
    file = ctx.model.file
    tables = (len(file.Groups), len(file.Materials))
    begin = getattr(ctx, "begin_undo", None)
    undo = getattr(ctx, "undo", None)
    record = previous_before = None
    if callable(begin):
        begin("Import")
        record = getattr(undo, "_open", None)
        previous_before = record.before if record is not None else None
    try:
        names = commands._apply_document_fragment(ctx, got.native_fragment, rehydrate=False)
    except Exception as exc:  # noqa: BLE001 -- the fragment transaction restored the model
        rebuild = getattr(ctx, "rebuild_display", None)
        if callable(rebuild):
            rebuild()
        # As `_merge_narwhal`: drop only this failed operation's lazy capture.
        if record is not None and getattr(undo, "_open", None) is record:
            record.before = previous_before
        return False, f"Import: 3DM publication failed, nothing was imported: {exc}"
    finally:
        end = getattr(ctx, "end_undo", None)
        if callable(begin) and callable(end):
            end()
    carried = [f"{count} {label}" for count, label in (
        (len(file.Groups) - tables[0], "group(s)"), (len(file.Materials) - tables[1], "material(s)"),
        (got.carried_pictures, "Picture image(s)")) if count]
    if carried:
        got.notes.insert(1 if got.notes and got.notes[0].startswith("scaled") else 0,
                         "carried " + ", ".join(carried))
    # An Open renames unnamed / duplicate-named objects for the app's unique naming;
    # record the file's own names so Save (.3dm and .narwhal) writes them back.
    final = {name: original for name, original in zip(names, got.original_names)
             if name != original}
    if final:
        app_names = ctx.model.app_names
        for fobj in ctx.model.file.Objects:
            name = fobj.Attributes.Name
            if name in final:
                app_names[str(fobj.Attributes.Id)] = (final.pop(name), name)
    try:
        from .state import app_state
        if app_state.ctx is ctx and app_state.model is ctx.model:
            app_state._rebuild_layers()
    except Exception:  # noqa: BLE001 -- independent command contexts have no app state
        pass
    return True, _summary(path, got, len(names))


# --------------------------------------------------------------------------- meshes

def _obj_meshes_from_packed(packed):
    """Build OBJ meshes directly from a validated native flat-buffer result."""
    names, vcounts, fcounts, arities, vertices, indices, ignored = packed
    built = []
    vertex_offset = face_offset = arity_offset = 0
    for mesh_index, name in enumerate(names):
        coordinate_count = vcounts[mesh_index]
        face_count = fcounts[mesh_index]
        mesh = r3.Mesh() if face_count else None
        if mesh is not None:
            for offset in range(vertex_offset, vertex_offset + coordinate_count, 3):
                mesh.Vertices.Add(float(vertices[offset]), float(vertices[offset + 1]),
                                  float(vertices[offset + 2]))
        vertex_offset += coordinate_count
        for _ in range(face_count):
            arity = arities[arity_offset]
            arity_offset += 1
            end = face_offset + arity
            if mesh is not None:
                if arity == 3:
                    mesh.Faces.AddFace(int(indices[face_offset]),
                                       int(indices[face_offset + 1]),
                                       int(indices[face_offset + 2]))
                elif arity == 4:
                    mesh.Faces.AddFace(int(indices[face_offset]),
                                       int(indices[face_offset + 1]),
                                       int(indices[face_offset + 2]),
                                       int(indices[face_offset + 3]))
                else:
                    for corner in range(face_offset + 1, end - 1):
                        mesh.Faces.AddFace(int(indices[face_offset]), int(indices[corner]),
                                           int(indices[corner + 1]))
            face_offset = end
        if mesh is not None:
            built.append((name, mesh))
    return built, ignored


def _read_obj(path, model):
    from . import bridge, native_pure, obj_reader

    out = Imported()
    packed_meshes = None
    try:
        if os.path.getsize(path) >= native_pure._OBJ_IMPORT_NATIVE_MIN_BYTES:
            with open(path, "rb") as stream:
                data = stream.read()
            if native_pure._obj_import_native_active(data):
                packed = native_pure.decode_obj_packed(
                    data, os.path.splitext(os.path.basename(path))[0])
                if packed is not None:
                    packed_meshes, ignored = _obj_meshes_from_packed(packed)
                    obj_reader._last_ignored.clear()
                    obj_reader._last_ignored.update(ignored)
    except (OSError, ValueError, OverflowError):
        packed_meshes = None

    if packed_meshes is not None:
        for _name, mesh in packed_meshes:
            out.items.append((mesh, "Mesh", None))
    else:
        for name, verts, faces in obj_reader.read_obj(path):
            if faces:
                out.items.append((bridge.mesh_from_triangles(verts, faces), "Mesh", None))
    out.notes.append("imported as MESH objects (OBJ carries no units: taken as model units)")
    return out


def _read_stl(path, model):
    from . import bridge, native_stl, stl_writer

    # File codecs may preserve nan/inf, but geometry may not. The required
    # import ABI validates destination float32 range in Rust before welding.
    # There is no threshold-dependent Python replay on a declined native call.
    vertices, indices, nv, nf = native_stl.decode_stl_mesh(stl_writer._read_data(path))
    out = Imported()
    if nf:
        values = iter(memoryview(vertices)[:3 * nv])
        corners = iter(memoryview(indices)[:3 * nf])
        verts = zip(values, values, values)
        faces = zip(corners, corners, corners)
        out.items.append((bridge.mesh_from_triangles(verts, faces), "Mesh", None))
    out.notes.append("imported as a MESH object (STL carries no units: taken as model units)")
    return out


READERS = {".narwhal": _read_narwhal, ".3dm": _read_3dm, ".step": _read_step, ".stp": _read_step,
           ".dxf": _read_dxf, ".svg": _read_svg, ".cdr": _read_cdr,
           ".pdf": _read_pdf_ai, ".ai": _read_pdf_ai, ".obj": _read_obj,
           ".stl": _read_stl}


def read_foreign(path, model):
    """Read `path` (by extension) into an :class:`Imported`, scaled to `model`'s units.
    Raises ValueError, worded for the command line."""
    path = os.path.abspath(os.path.expanduser((path or "").strip().strip('"')))
    ext = os.path.splitext(path)[1].lower()
    if ext not in READERS:
        raise ValueError(f"importing {ext or 'a file with no extension'} is not implemented "
                         f"yet -- use " + ", ".join(FORMATS))
    if not os.path.isfile(path):
        raise ValueError(f"no such file: {path}")
    try:
        return READERS[ext](path, model)
    except ValueError:
        raise
    except Exception as e:  # noqa: BLE001
        raise ValueError(f"could not import {os.path.basename(path)}: {e}") from e


class _LayerIndexCache:
    """Resolve imported layer names without rescanning the document table per item.

    The cache is deliberately per operation: document layer edits made elsewhere cannot
    leave a long-lived importer cache stale.  Existing duplicate names retain the first
    table entry, matching the old linear lookup; newly created layers are inserted in
    exactly the order their names are first encountered.
    """

    def __init__(self, model):
        self.model = model
        self.by_name = {}
        layers = model.file.Layers
        for index in range(len(layers)):
            name = layers[index].Name
            self.by_name.setdefault(name, index)

    def index(self, name, rgb):
        index = self.by_name.get(name)
        if index is not None:
            return index
        index = self.model.add_layer(name, rgb)
        self.by_name[name] = index
        return index


def _layer_index(model, name, rgb):
    """Compatibility helper for callers that resolve one layer outside an import batch."""
    return _LayerIndexCache(model).index(name, rgb)


def _summary(path, got, n):
    kinds = {}
    for _g, base, _l in got.items:
        kinds[base] = kinds.get(base, 0) + 1
    what = ", ".join(f"{c} {b.lower()}{'s' if c != 1 else ''}" for b, c in sorted(kinds.items()))
    msg = f"Imported {n} object(s) from {os.path.basename(path)}" + (f": {what}" if what else "")
    if got.notes:
        msg += ". " + "; ".join(got.notes)
    return msg


def _apply_plot_width(model, object_id, width_mm):
    """Attach an imported object plot width while preserving its generated identity."""
    if width_mm is None or not math.isfinite(width_mm) or width_mm <= 0.0:
        return
    key = str(object_id)
    for file_object in model.file.Objects:
        if str(file_object.Attributes.Id) != key:
            continue
        geometry = file_object.Geometry
        attributes = file_object.Attributes
        attributes.PlotWeightSource = r3.ObjectPlotWeightSource.PlotWeightFromObject
        attributes.PlotWeight = float(width_mm)
        model.file.Objects.Delete(key)
        model.file.Objects.Add(geometry, attributes)
        return


def import_into(ctx, path):
    """Add a file's objects to `ctx`'s model through `ctx.add_geometry`. ``(ok, msg)``."""
    try:
        got = read_foreign(path, ctx.model)
    except ValueError as e:
        return False, f"Import: {e}"
    if not got.items:
        return False, f"Import: nothing in {os.path.basename(path)} could be imported" + (
            ". " + "; ".join(got.notes) if got.notes else "")
    if got.native_fragment is not None:
        if getattr(got, "original_names", None) is not None:
            return _merge_3dm(ctx, path, got)
        return _merge_narwhal(ctx, path, got)
    undo = getattr(ctx, "undo", None)
    undo_was_enabled = bool(getattr(undo, "enabled", False))
    already_captured = bool(getattr(undo, "captured", False))
    captured_now = bool(ctx.note_change("Import"))
    layer_cache = _LayerIndexCache(ctx.model)
    resolved_layers = [
        (layer_cache.index(layer, got.layers.get(layer, (0, 0, 0)))
         if layer else None)
        for _geom, _base, layer in got.items
    ]
    # All imported layers now exist and remain unchanged while objects are inserted.
    # `_make_display_object` asks for the complete layer records per object; reuse one
    # immutable read for this batch instead of rebuilding it thousands of times.
    layer_records_method = getattr(ctx.model, "layer_records", None)
    layer_records_overridden = False
    if callable(layer_records_method):
        try:
            layer_records = layer_records_method()
            ctx.model.layer_records = lambda: layer_records
            layer_records_overridden = True
        except (AttributeError, TypeError):
            pass
    suspend_redundant_undo = bool(
        undo is not None and undo_was_enabled and (already_captured or captured_now))
    if suspend_redundant_undo:
        undo.enabled = False
    added_names = []
    try:
        for (geom, base, _layer), li in zip(got.items, resolved_layers):
            added = ctx.add_geometry(geom, base, li)
            if isinstance(added, (tuple, list)) and added:
                _apply_plot_width(ctx.model, added[0], got.plot_widths.get(id(geom)))
            if isinstance(added, (tuple, list)) and len(added) >= 2 and added[1]:
                added_names.append(str(added[1]))
    finally:
        if suspend_redundant_undo:
            undo.enabled = undo_was_enabled
        if layer_records_overridden:
            ctx.model.layer_records = layer_records_method
    # The Layers panel reads AppState.layers, a live mirror of model.file.Layers.
    # Open replaces the model and rebuilds that mirror in set_model(); Import
    # mutates the current model in place, so it must synchronize once after all
    # new layers exist. Restrict this to the real app context so headless/fake
    # contexts keep no global side effect.
    try:
        from .state import app_state
        if app_state.ctx is ctx and app_state.model is ctx.model:
            app_state._rebuild_layers()
    except Exception:  # noqa: BLE001 -- import is also used without Blender/state
        pass
    select = getattr(ctx, "select_by_names", None)
    if callable(select) and added_names:
        select(added_names)
    return True, _summary(path, got, len(got.items))


def open_foreign(path):
    """Open a whole .narwhal/.3dm document, or another format into a new model.

    Whole-document native/3dm adoption retains metadata, units and tables. Object Import
    remains a separate merge route and never replaces destination document strings.
    Other formats retain their existing default-unit conversion behavior.
    """
    from .model import NarwhalModel

    extension = os.path.splitext(str(path))[1].lower()
    if extension in ('.3dm', '.narwhal'):
        try:
            if extension == '.narwhal':
                from . import narwhal_document
                model = narwhal_document.load_model(path)
                narwhal_document.commit_masters(model)
            else:
                model = NarwhalModel.load(path)
        except (OSError, ValueError, RuntimeError) as exc:
            return None, f"Open: {exc}"
        return model, f"Opened {path} ({model.object_count()} objects)"
    model = NarwhalModel()
    try:
        got = read_foreign(path, model)
    except ValueError as e:
        return None, f"Open: {e}"
    layer_cache = _LayerIndexCache(model)
    for i, (geom, base, layer) in enumerate(got.items, start=1):
        li = layer_cache.index(layer, got.layers.get(layer, (0, 0, 0))) if layer else 0
        added = model.add_object(geom, f"{base}{i:02d}", li)
        if isinstance(added, (tuple, list)) and added:
            _apply_plot_width(model, added[0], got.plot_widths.get(id(geom)))
    return model, _summary(path, got, len(got.items))


class ImportCmd(commands.Command):
    name = "Import"
    description = ("Import objects from a .narwhal, .3dm, .step, .dxf, .svg, .cdr, .pdf, .ai, .obj or .stl "
                   "file into the current model.")
    steps = [("File name to import:", TEXT)]

    def begin(self, ctx):
        """Open the file browser at once, as Open does. The typed-name prompt is the
        fallback when no dialog tool exists; a typed name never opens a second dialog."""
        # Base begin starts the SelLast batch; a text-only command takes nothing from the selection.
        super().begin(ctx)
        try:
            from .state import app_state
            start = filedialog.start_dir(app_state.doc_path)
        except Exception:  # noqa: BLE001
            start = os.path.expanduser("~")
        status, target = filedialog.ask_open_path("Import", start, IMPORT_FILTERS)
        if status == filedialog.OK:
            return self._recorded(ctx, lambda: self._import(ctx, target))
        if status == filedialog.CANCEL:
            return "Import cancelled", True
        return f"{filedialog.unavailable_hint()} Formats: {' '.join(FORMATS)}.", False

    def execute(self, ctx):
        return self._import(ctx, self.args[0])

    def _import(self, ctx, target):
        ok, msg = import_into(ctx, target)
        return msg, True


PROVIDED = (ImportCmd,)
for _cls in PROVIDED:
    _inst = _cls()
    commands.COMMANDS[_inst.name.lower()] = _inst
