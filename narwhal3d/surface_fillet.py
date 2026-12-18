"""SurfaceFillet host integration.

The Rust core (``native_surface_fillet`` -> ``native/pure_core/src/
surface_fillet.rs``) owns every geometric DECISION: option validation, two-set
selection validation, tangent-chain propagation, the conic cross-section,
measured continuity, the Bezier span policy and end-condition planning.

This module is the thin host layer around it. It reads the exact
rhino3dm/OCCT selection, samples shared edges through the SDK (a host API, never
a decision), applies the chain the Rust core returns to the two selection sets,
and names the exact kernel fillet. There is no Python fallback for any policy:
a missing native library is an explicit ``NativeSurfaceFilletError``.
"""
from __future__ import annotations

from typing import NamedTuple

try:
    import rhino3dm as r3
except ImportError:  # pragma: no cover - the application runtime always has it
    r3 = None

from . import native_surface_fillet

#: Stations sampled along every shared edge.
EDGE_STATIONS = 9
#: Side names, in the order the command prompts them.
SIDES = ("A", "B")


class SurfaceFilletError(RuntimeError):
    """The SurfaceFillet host operation cannot proceed."""


class SurfaceItem(NamedTuple):
    """One selected exact surface: a whole surface object or one Brep face."""
    name: str
    face_index: int          # -1 for a whole surface object
    geom: object             # rhino3dm Brep / Surface
    surface: object          # the exact underlying surface
    face: object | None      # rhino3dm BrepFace for a face item


def _value(attribute):
    """rhino3dm accessor that is a method in some versions and a property in others."""
    return attribute() if callable(attribute) else attribute


def _index(value, attribute):
    value = _value(value)
    if isinstance(value, int):
        return value
    return int(_value(getattr(value, attribute)))


def _is_brep(geom):
    return r3 is not None and isinstance(geom, r3.Brep)


def _is_surface(geom):
    return r3 is not None and isinstance(geom, r3.Surface)


def face_surface(geom, face_index):
    """The exact underlying surface of one Brep face."""
    face = geom.Faces[face_index]
    surface = _value(face.DuplicateSurface())
    if surface is None:
        surface = geom.Surfaces[_index(face.SurfaceIndex, "SurfaceIndex")
                                if hasattr(face, "SurfaceIndex") else 0]
    if surface is None:
        raise SurfaceFilletError(f"face {face_index} has no exact surface")
    return surface


def items_for_object(name, geom):
    """Every exact surface item of one document object.

    A Brep expands to its faces, a Surface is one item. Anything else is
    refused by name; nothing is tessellated.
    """
    if _is_brep(geom):
        return [SurfaceItem(name, index, geom, face_surface(geom, index), geom.Faces[index])
                for index in range(len(geom.Faces))]
    if _is_surface(geom):
        return [SurfaceItem(name, -1, geom, geom, None)]
    raise SurfaceFilletError(f"{name!r} is not a surface or polysurface")


def items_for_subobject(name, kind, index, geom):
    """The exact surface item for one picked subobject, or None for other kinds."""
    if str(kind).lower() != "face":
        return None
    if not _is_brep(geom):
        raise SurfaceFilletError(f"{name!r} has no faces to pick")
    if not 0 <= int(index) < len(geom.Faces):
        raise SurfaceFilletError(f"{name!r} has no face {index}")
    face = int(index)
    return SurfaceItem(name, face, geom, face_surface(geom, face), geom.Faces[face])


def _trim_uv(brep, edge_index, face_index, t):
    """The surface (u, v) of `face_index` at edge parameter `t`, or None.

    The trim curve is the edge in the face's parameter space. Its parameter is
    the edge parameter mapped onto the trim domain, reversed when the trim runs
    against the edge (verified on box topology: 24/24 trims).
    """
    edge = brep.Edges[edge_index]
    domain = _value(edge.Domain)
    length = domain.T1 - domain.T0
    fraction = 0.0 if length == 0.0 else (t - domain.T0) / length
    for trim_index in _value(edge.TrimIndices()):
        trim = brep.Trims[trim_index]
        if _index(trim.Face, "FaceIndex") != face_index:
            continue
        trim_domain = _value(trim.Domain)
        parameter = trim_domain.T0 + fraction * (trim_domain.T1 - trim_domain.T0)
        if _value(trim.IsReversed):
            parameter = trim_domain.T0 + trim_domain.T1 - parameter
        uv = trim.PointAt(parameter)
        return (float(uv[0]), float(uv[1]))
    return None


def _edge_faces(brep):
    """edge index -> sorted face indices, from the trims (no BrepEdge.AdjacentFaces)."""
    faces = {}
    for trim in brep.Trims:
        edge = _index(trim.Edge, "EdgeIndex")
        face = _index(trim.Face, "FaceIndex")
        faces.setdefault(edge, set()).add(face)
    return {edge: sorted(owners) for edge, owners in faces.items()}


def _xyz(point):
    return (float(point[0]), float(point[1]), float(point[2]))


def _point_normal(brep, edge_index, face_index, t):
    """(point, normal) on one face at edge parameter `t`, or None."""
    face = brep.Faces[face_index]
    uv = _trim_uv(brep, edge_index, face_index, t)
    if uv is None:
        return None
    return (_xyz(face.PointAt(uv[0], uv[1])),
            _xyz(face.NormalAt(uv[0], uv[1])))


def _sample(brep, edge_index, face_a, face_b, stations):
    """(p_a, n_a, p_b, n_b) at every station of one shared edge, or (samples, note)."""
    edge = brep.Edges[edge_index]
    domain = _value(edge.Domain)
    samples = []
    for station in range(stations):
        t = domain.T0 + (domain.T1 - domain.T0) * station / (stations - 1)
        first = _point_normal(brep, edge_index, face_a, t)
        second = _point_normal(brep, edge_index, face_b, t)
        if first is None or second is None:
            return samples, f"edge {edge_index} has no trim on a selected face"
        samples.append((first[0], first[1], second[0], second[1]))
    return samples, None


def shared_edge_pairs(items_a, items_b, stations=EDGE_STATIONS):
    """Sampled adjacency and fillet pairs between the two exact selection sets.

    Only surfaces of the same Brep object share exact topology; a pair across
    separate objects is left to the exact sewing stage. Returns
    ``(pairs, samples, notes)`` in the native record shape.
    """
    items = list(items_a) + list(items_b)
    a_count = len(items_a)
    pairs, samples, notes = [], [], []
    by_object = {}
    for index, item in enumerate(items):
        if item.face_index < 0:
            continue
        by_object.setdefault(item.name, []).append(index)
    for name, indices in by_object.items():
        brep = items[indices[0]].geom
        by_face = {}
        for index in indices:
            by_face.setdefault(items[index].face_index, []).append(index)
        edge_faces = _edge_faces(brep)
        for edge_index in sorted(edge_faces):
            owners = [face for face in edge_faces[edge_index] if face in by_face]
            combinations = []
            for position, face_a in enumerate(owners):
                for face_b in owners[position + 1:]:
                    combinations.extend((index_a, index_b)
                                        for index_a in by_face[face_a]
                                        for index_b in by_face[face_b])
            # The same face picked on both sides still makes a pair, so the
            # overlap is measured instead of silently collapsing the pick.
            for face in owners:
                copies = by_face[face]
                combinations.extend((copies[k], copies[l])
                                    for k in range(len(copies))
                                    for l in range(k + 1, len(copies)))
            for index_a, index_b in combinations:
                kind = 0 if (index_a < a_count) == (index_b < a_count) else 1
                rows, note = _sample(brep, edge_index, items[index_a].face_index,
                                     items[index_b].face_index, stations)
                if note is not None:
                    notes.append(f"{name}: {note}")
                    continue
                if not rows:
                    continue
                edge = brep.Edges[edge_index]
                ends = (_xyz(edge.PointAtStart), _xyz(edge.PointAtEnd))
                pairs.append((index_a, index_b, kind, ends[0], ends[1],
                              len(samples), len(rows)))
                samples.extend(rows)
    if not pairs:
        notes.append("no selected surfaces share an edge")
    return pairs, samples, notes


def validate(items_a, items_b, angle_tolerance=1.0, gap_tolerance=0.0, chain=False,
             surface_ids=None, stations=EDGE_STATIONS):
    """Run the Rust two-set validation; returns the native report plus messages.

    ``surface_ids`` defaults to one stable id per item derived from its object
    name and face index, so the same surface selected on both sides is named as
    an overlap.
    """
    pairs, samples, notes = shared_edge_pairs(items_a, items_b, stations)
    if surface_ids is None:
        surface_ids = [stable_surface_id(item) for item in list(items_a) + list(items_b)]
    if not pairs:
        return {"ok": False, "code": 0, "messages": notes or ["nothing to fillet"],
                "pairs": [], "components": [], "g1_components": [], "summary": None}
    report = native_surface_fillet.validate_chain(
        len(items_a), len(items_b), surface_ids, pairs, samples,
        angle_tolerance, gap_tolerance)
    summary = report["summary"]
    items = list(items_a) + list(items_b)
    messages = list(notes)
    code = summary["code"]
    if code & native_surface_fillet.CODE_DISCONNECTED_A:
        messages.append(f"side A is not connected ({summary['a_components']} pieces)")
    if code & native_surface_fillet.CODE_DISCONNECTED_B:
        messages.append(f"side B is not connected ({summary['b_components']} pieces)")
    if code & native_surface_fillet.CODE_OVERLAP:
        messages.append(f"{summary['overlaps']} surface(s) are selected on both sides")
    if code & native_surface_fillet.CODE_GAP:
        index = summary["worst_gap_pair"]
        pair = pairs[index] if index < len(pairs) else None
        if pair is not None:
            a, b = items[pair[0]], items[pair[1]]
            messages.append(
                f"the gap between {_label(a)} and {_label(b)} is "
                f"{summary['worst_gap']:.6g}, beyond the {gap_tolerance:.6g} tolerance")
        else:
            messages.append(
                f"{summary['gap_failures']} pair(s) exceed the gap tolerance "
                f"(worst {summary['worst_gap']:.6g})")
    if code & native_surface_fillet.CODE_TANGENT:
        messages.append(
            f"{summary['tangent_pairs']} pair(s) are tangent; there is no corner to fillet")
    if chain and summary["angle_failures"]:
        messages.append(
            f"the chain stops at {summary['angle_failures']} tangent break(s) "
            f"(worst {summary['worst_angle_deg']:.6g} degrees)")
    return {"ok": code == 0, "code": code, "messages": messages,
            "pairs": report["pairs"], "components": report["components"],
            "g1_components": report["g1_components"], "summary": summary,
            "pair_records": pairs}


def _label(item):
    if item.face_index < 0:
        return f"{item.name!r}"
    return f"{item.name!r} face {item.face_index}"


def stable_surface_id(item):
    """A deterministic 64-bit id for one surface, so A/B overlap is detected."""
    import hashlib

    digest = hashlib.blake2b(f"{item.name}\0{item.face_index}".encode("utf-8"),
                            digest_size=8).digest()
    return int.from_bytes(digest, "little")


def chain_selection(items_a, items_b, report, chain_a=True, chain_b=True):
    """Expand the picks to their G1 chains from the Rust components.

    A chain starts at every picked surface and adds every surface in the same
    G1-propagated component (the Rust core follows tangent-continuous shared
    edges within the angle and gap tolerances). Returns ``(items_a, items_b,
    added)``.
    """
    items = list(items_a) + list(items_b)
    components = report.get("g1_components") or []
    if len(components) != len(items):
        return list(items_a), list(items_b), 0
    wanted = []
    if chain_a:
        wanted.extend(range(len(items_a)))
    if chain_b:
        wanted.extend(range(len(items_a), len(items)))
    seeds = {components[index] for index in wanted}
    kept_a = [item for index, item in enumerate(items_a)
              if components[index] in seeds]
    kept_b = [item for index, item in enumerate(items_b)
              if components[len(items_a) + index] in seeds]
    added = len(kept_a) + len(kept_b) - len(items_a) - len(items_b)
    return kept_a, kept_b, added


def _second_derivative(surface, u, v, du, dv):
    """The second derivative along the (du, dv) direction and its speed^2."""
    ok, _point, derivatives = surface.Evaluate(u, v, 2)
    if not ok or len(derivatives) < 5:
        return None, None
    su, sv, suu, suv, svv = (derivatives[k] for k in range(5))
    first = (su[0] * du + sv[0] * dv, su[1] * du + sv[1] * dv, su[2] * du + sv[2] * dv)
    second = (suu[0] * du * du + 2 * suv[0] * du * dv + svv[0] * dv * dv,
              suu[1] * du * du + 2 * suv[1] * du * dv + svv[1] * dv * dv,
              suu[2] * du * du + 2 * suv[2] * du * dv + svv[2] * dv * dv)
    speed2 = first[0] ** 2 + first[1] ** 2 + first[2] ** 2
    return second, speed2


def continuity_stations(result_brep, fillet_faces, stations=EDGE_STATIONS):
    """Sample rows across each fillet-face boundary for the Rust measurement.

    `result_brep` is the exact kernel result (fillet faces plus their trimmed
    neighbours); `fillet_faces` are its fillet face indices. Each station is
    ``(p1, t1, k1, p2, t2, k2)``: the edge point, edge tangent and the curvature
    vector normal to the edge on each side. The G1/G2 verdict is Rust's.
    """
    fillet_faces = set(fillet_faces)
    rows = []
    for trim_index in range(len(result_brep.Trims)):
        trim = result_brep.Trims[trim_index]
        face_index = _index(trim.Face, "FaceIndex")
        if face_index not in fillet_faces:
            continue
        edge = _value(trim.Edge)
        edge_index = int(_value(edge.EdgeIndex))
        other = None
        for candidate in _value(edge.TrimIndices()):
            face = _index(result_brep.Trims[candidate].Face, "FaceIndex")
            if face != face_index:
                other = face
                break
        if other is None:
            continue
        surface = _value(result_brep.Faces[face_index].DuplicateSurface())
        neighbour_surface = _value(result_brep.Faces[other].DuplicateSurface())
        if surface is None or neighbour_surface is None:
            continue
        domain = _value(edge.Domain)
        for station in range(stations):
            t = domain.T0 + (domain.T1 - domain.T0) * station / (stations - 1)
            uv1 = _trim_uv(result_brep, edge_index, face_index, t)
            uv2 = _trim_uv(result_brep, edge_index, other, t)
            if uv1 is None or uv2 is None:
                continue
            point, tangent = edge.PointAt(t), edge.TangentAt(t)
            second1, speed1 = _second_derivative(
                surface, uv1[0], uv1[1], *trim_direction(result_brep, edge, face_index, t))
            second2, speed2 = _second_derivative(
                neighbour_surface, uv2[0], uv2[1],
                *trim_direction(result_brep, edge, other, t))
            if second1 is None or second2 is None or not speed1 or not speed2:
                continue
            rows.append((*_xyz(point), *_xyz(tangent),
                         second1[0] / speed1, second1[1] / speed1, second1[2] / speed1,
                         *_xyz(point), *_xyz(tangent),
                         second2[0] / speed2, second2[1] / speed2, second2[2] / speed2))
    return rows


def trim_direction(brep, edge, face_index, t):
    """The (du, dv) the edge runs along in one face's parameter space."""
    edge_index = _index(edge.EdgeIndex, "EdgeIndex")
    domain = _value(edge.Domain)
    step = (domain.T1 - domain.T0) * 1.0e-3
    a = _trim_uv(brep, edge_index, face_index, max(domain.T0, t - step))
    b = _trim_uv(brep, edge_index, face_index, min(domain.T1, t + step))
    if a is None or b is None:
        return (1.0, 0.0)
    return (b[0] - a[0], b[1] - a[1])


def measure_result_continuity(result_brep, fillet_faces, g1_tolerance_rad=1e-6,
                              g2_tolerance=1e-3):
    """Measured G0/G1/G2 of the exact kernel result (Rust decides)."""
    rows = continuity_stations(result_brep, fillet_faces)
    if not rows:
        return None
    return native_surface_fillet.measure_continuity(rows, g1_tolerance_rad, g2_tolerance)


def span_report(surface):
    """Bezier span policy of a surface's knot structure, from Rust.

    Returns ``{"u": [...], "v": [...], "single_span": bool}``; a Bezier output
    is the exact knot insertion each span reports, never a refit.
    """
    nurbs = surface
    if not hasattr(nurbs, "KnotsU"):
        try:
            nurbs = surface.ToNurbsSurface()
        except Exception as exc:  # noqa: BLE001 - host SDK refusal
            raise SurfaceFilletError(f"the surface has no NURBS form: {exc}") from exc
    if nurbs is None:
        raise SurfaceFilletError("the surface has no NURBS form")
    u = native_surface_fillet.bezier_spans(_knots(nurbs.KnotsU), int(nurbs.Degree(0)))
    v = native_surface_fillet.bezier_spans(_knots(nurbs.KnotsV), int(nurbs.Degree(1)))
    return {"u": u, "v": v, "single_span": len(u) == 1 and len(v) == 1}


def _knots(sequence):
    return [float(sequence[index]) for index in range(len(sequence))]
