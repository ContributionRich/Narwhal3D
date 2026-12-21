"""Display-only overlap candidates; exact document geometry is never changed.

Python adapts Blender/document APIs and labels. Existing Rust batch projection /
polyline distance does the numerical hit testing. Face-interior ray hits
(including holes in the display triangulation) come from the Rust triangle BVH
(`native_selection.TriangleBvh`); view rays use numpy.
No kernel construction occurs on popup hover/draw. The existing scalar picker helpers are
used only as a complete compatibility fallback without the optional Rust core.
"""
from dataclasses import dataclass


@dataclass
class Candidate:
    key: tuple
    label: str
    lines: tuple = ()
    triangles: tuple = ()
    points: tuple = ()
    tree: object = None
    bounds: object = None
    # (segments, triangle corners, segment array), derived once by `_packed` and kept with the
    # candidate, so a candidate reused by a later collect is not converted again.
    packed: object = None


def _polyline(points):
    # Application curve segments use rhino3dm Point3d, unlike tuple/BVH samples.
    return tuple((float(point.X), float(point.Y), float(point.Z))
                 if hasattr(point, 'X') else tuple(float(v) for v in point)
                 for point in points)


def _candidate(key, label, lines=(), triangles=(), points=()):
    from .native_selection import TriangleBvh
    triangles = tuple(_polyline(t) for t in triangles)
    tree = None
    lines, points = tuple(_polyline(p) for p in lines), _polyline(points)
    vertices = [p for t in triangles for p in t]
    if triangles:
        tree = TriangleBvh(vertices)
    import numpy as np
    packed = np.asarray(vertices + [p for line in lines for p in line] + list(points))
    bounds = (packed.min(axis=0), packed.max(axis=0)) if packed.size else None
    return Candidate(key, label, lines, triangles, points, tree, bounds)


_cache = {}
#: Exact subobject entries reuse the per-object parts value. Object/occluder
#: entries reuse display identity, world matrix and the existing display-change stamp.
#: `clear` leaves these per-object entries available across unrelated edits.
#: Curve/point entries are ``(geometry, candidates, display stamp)``: a document row keeps
#: its LIVE rhino3dm wrapper across an in-place transform (Gumball, grip drag), so identity
#: alone cannot tell a moved curve from an unchanged one.
_objects = {}


def clear():
    _cache.clear()
    _bounds.clear()


def forget(names):
    """Drop the reusable candidates of objects whose geometry changed in place."""
    low = {str(name).lower() for name in names}
    if not low:
        return
    _cache.clear()
    for key in [key for key in _objects if str(key[0]).lower() in low]:
        del _objects[key]


def _packed(candidate):
    if candidate.packed is None:
        import numpy as np
        spans = list(candidate.lines)
        spans.extend((p, p) for p in candidate.points)
        # Face boundaries within the aperture remain selectable beside an edge.
        spans.extend(t + (t[0],) for t in candidate.triangles)
        # Keep separate hit witnesses for separate drawn segments. A hidden
        # nearest branch must not erase another visible branch in the aperture.
        segments = tuple((a, b) for points in spans for a, b in zip(points, points[1:]))
        corners = tuple(p for t in candidate.triangles for p in t)
        array = np.asarray(segments, dtype=np.float64).reshape(-1, 2, 3)
        candidate.packed = (segments, corners, array)
    return candidate.packed


def _mesh_display(ob):
    """Read Blender's existing display buffers; no geometry is constructed."""
    if getattr(ob, 'type', None) != 'MESH':
        return (), ()
    mesh = ob.data
    mesh.calc_loop_triangles()
    vertices = [tuple(ob.matrix_world @ v.co) for v in mesh.vertices]
    if getattr(mesh, 'narwhal_boundary_wires', False):
        # Match patched Blender's CAD wire display: face-internal triangulation
        # is hidden. Boundary (one face) and wire (no face) edges, the BMesh
        # `is_boundary or is_wire` rule, counted from the loops' edge indices.
        import numpy as np
        uses = np.zeros(len(mesh.loops), dtype=np.int64)
        mesh.loops.foreach_get('edge_index', uses)
        counts = np.bincount(uses, minlength=len(mesh.edges))
        edges = [tuple(vertices[i] for i in e.vertices)
                 for e in mesh.edges if counts[e.index] <= 1]
    else:
        edges = [tuple(vertices[i] for i in e.vertices) for e in mesh.edges]
    return (edges, [tuple(vertices[i] for i in t.vertices) for t in mesh.loop_triangles])


#: World padding of a solid's display bounds, as a fraction of its diagonal, before the
#: reach test. Exact parts (edge samples, face triangles) and the display mesh are both
#: inscribed in the same exact surfaces at display deflection, so they differ by far less.
REACH_PAD = 0.02
_bounds = {}


def _reached_solids(ui, names, display_keys, reach):
    """Names of the solids in `names` whose padded display bounds can reach the cursor
    within the pick tolerance, or None (= every solid) when that cannot be decided.

    Lets a pick extract exact parts only where it can possibly hit: a solid whose screen
    rectangle misses the aperture can neither be picked nor occlude the view ray through
    it. Projection and the rectangle query are the Rust selection core's.
    """
    import bpy
    import numpy as np
    from . import native_selection
    if reach is None or not names:
        return None
    matrix, width, height, xy, tolerance = reach
    lower, upper = [], []
    for name in names:
        key = display_keys.get(name)
        known = _bounds.get(name)
        if known is None or known[0] != key:
            ob = bpy.data.objects.get(name)
            box = getattr(ob, 'bound_box', None) if ob is not None else None
            if key is None or key[0] is None or key[0][1] is None or box is None:
                return None
            world = np.asarray(ob.matrix_world, dtype=np.float64)
            corners = np.asarray(box, dtype=np.float64) @ world[:3, :3].T + world[:3, 3]
            lo = [min(c[i] for c in corners) for i in range(3)]
            hi = [max(c[i] for c in corners) for i in range(3)]
            pad = REACH_PAD * max(1e-9, sum((hi[i] - lo[i]) ** 2 for i in range(3)) ** 0.5) + 1e-6
            known = (key, [v - pad for v in lo], [v + pad for v in hi])
            _bounds[name] = known
        lower.append(known[1])
        upper.append(known[2])
    rects = native_selection.screen_rects_from_aabbs(
        np.asarray(lower, dtype=np.float64), np.asarray(upper, dtype=np.float64),
        matrix, width, height)
    if rects is None:
        return None
    hit = native_selection.reached_screen_rect_indices(
        rects, np.ones(len(lower), dtype=np.uint8), xy, tolerance, margin=0.0)
    if hit is None:
        return None
    return frozenset(names[i] for i in hit)


def reached_visible_solids(ui, reach):
    """Names of the visible non-curve document objects whose padded display bounds can
    reach `reach`'s cursor (`_reached_solids`), or None (= every solid) when undecidable.

    For `ui.pick_brep_part`: visibility is `visible_get`, the test `ui._brep_parts_all`
    applies, so no solid it would extract is left out unexamined."""
    import bpy
    import rhino3dm as r3
    dg = getattr(ui, '_curve_dg', None)
    changed = dg.get('changed', {}) if dg is not None else {}
    names, stamps = [], {}
    for name, _state, _layer, geom, _attrs in ui._doc_rows():
        if not name or isinstance(geom, (r3.Curve, r3.Point)):
            continue
        ob = bpy.data.objects.get(name)
        try:
            if ob is None or not ob.visible_get():
                continue
        except Exception:  # noqa: BLE001 -- unreadable: leave the decision to extraction
            return None
        mesh = getattr(ob, 'data', None)
        names.append(name)
        stamps[name] = ((ob.as_pointer(), mesh.as_pointer() if mesh else None,
                         tuple(tuple(row) for row in ob.matrix_world),
                         getattr(mesh, 'narwhal_boundary_wires', False)),
                        changed.get(name, 0))
    return _reached_solids(ui, names, stamps, reach)


def collect(ui, mode, reach=None):
    """Prepare immutable display data once per document/visibility/mode signature.

    `reach` -- ``(perspective matrix, width, height, (x, y), tolerance)`` -- limits exact
    part extraction to solids that can reach that cursor (`_reached_solids`); the rest
    are left out, which cannot change the pick there."""
    import bpy
    import rhino3dm as r3
    blocked = ui._unpickable_names_cached()
    rows = ui._doc_rows()
    # The UI already observes display/depsgraph changes (including hide_set and
    # app-drawn curves). Reuse its revision rather than rescanning every Blender
    # object on every click. Minimal compatibility hosts without it still verify
    # visibility explicitly below.
    dg = getattr(ui, '_curve_dg', None)
    visible = tuple(row for row in rows
                    if (ob := bpy.data.objects.get(row[0])) is not None
                    and ui.bridge.display_visible(ob))
    # Read on every call: Hide reports only the Scene, so no serial stands for the visible set.
    # Mesh replacement and object transforms are cheap display identities. Geometry
    # buffer edits are observed by the existing per-object display/depsgraph stamp.
    # No document encoding, recipe replay or OCCT master serialization is needed.
    display_keys = {}
    for name, _state, _layer, geom, _attrs in visible:
        if not isinstance(geom, (r3.Curve, r3.Point)):
            ob = bpy.data.objects.get(name)
            mesh = getattr(ob, 'data', None)
            display_keys[name] = (ob.as_pointer(), mesh.as_pointer() if mesh else None,
                                  tuple(tuple(row) for row in ob.matrix_world),
                                  getattr(mesh, 'narwhal_boundary_wires', False))
    changed = dg.get('changed', {}) if dg is not None else {}
    reached = None
    if mode != 'object':
        solids = [name for name, _s, _l, geom, _a in visible
                  if not isinstance(geom, (r3.Curve, r3.Point)) and name not in blocked]
        stamps = {name: (display_keys.get(name), changed.get(name, 0)) for name in solids}
        reached = _reached_solids(ui, solids, stamps, reach)
    signature = (ui._doc_key(), tuple((row[0], str(row[4].Id)) for row in visible),
                 frozenset(blocked), mode, tuple(display_keys.items()), reached)
    # Geometry and visibility serials, NOT `dg['serial']`: every depsgraph update moves that, and
    # a click's own selection change is one, so it forced a full rebuild on the next click.
    revision = ((id(rows), dg.get('vis', 0), max(dg.get('changed', {}).values(), default=0),
                 bpy.context.view_layer.as_pointer()) if dg is not None else None)
    changed = dg.get('changed', {}) if dg is not None else {}
    if (_cache.get('rows') is rows and _cache.get('signature') == signature
            and _cache.get('revision') == revision):
        return _cache['candidates']
    parts_by_name = None
    out = []
    previous, current = _objects, {}
    for name, _state, _layer, geom, _attrs in visible:
        if isinstance(geom, (r3.Curve, r3.Point)):
            # Curves and points depend only on their document geometry. `rows` keep the
            # geometry objects of unchanged rows, but ALSO of rows transformed in place, so
            # reuse additionally requires the object's display-change stamp to be unchanged.
            key = (name, mode, 'geometry', name in blocked)
            stamp = changed.get(name, 0)
            known = previous.get(key)
            if known is not None and known[0] is geom and known[2] == stamp:
                out.extend(known[1])
                current[key] = known
                continue
            start = len(out)
            if isinstance(geom, r3.Curve):
                if name not in blocked:
                    if mode == 'object':
                        out.append(_candidate((name, 'Object', 0), name + ' — Curve',
                                              lines=(ui._curve_points(geom),)))
                    elif mode == 'part':
                        for index, points, _grips in ui.bridge.curve_segments(geom):
                            out.append(_candidate((name, 'Segment', index),
                                f'{name} — Segment {index + 1}', lines=(points,)))
            elif name not in blocked and mode == 'object':
                out.append(_candidate((name, 'Object', 0), name + ' — Point',
                                      points=((geom.Location.X, geom.Location.Y, geom.Location.Z),)))
            current[key] = (geom, out[start:], stamp)
            continue
        if mode == 'object' or name in blocked:
            # Object picking/occlusion consumes ONLY the already-drawn display.
            # Exact topology belongs to explicit subobject queries, not a cold click.
            key = (name, mode, 'display', name in blocked)
            stamp = (display_keys[name], changed.get(name, 0))
            known = previous.get(key)
            if known is not None and known[0] == stamp:
                out.extend(known[1])
                current[key] = known
                continue
            lines, triangles = _mesh_display(bpy.data.objects.get(name))
            start = len(out)
            if lines or triangles:
                kind = 'Occluder' if name in blocked else 'Object'
                out.append(_candidate((name, kind, 0), name + ' — ' + type(geom).__name__,
                                      lines, triangles))
            current[key] = (stamp, out[start:])
            continue
        if reached is not None and name not in reached:
            # Cannot reach the cursor: not extracted. Keep its earlier candidates.
            key = (name, mode, name in blocked)
            if key in previous:
                current[key] = previous[key]
            continue
        if parts_by_name is None:
            parts_by_name = (ui._brep_parts_all() if reached is None
                             else ui._brep_parts_all(set(reached)))
        parts = parts_by_name.get(name) or {}
        key = (name, mode, name in blocked)
        known = previous.get(key)
        if parts and known is not None and known[0] is parts:
            out.extend(known[1])
            current[key] = known
            continue
        start, mesh_used = len(out), False
        if not parts.get('faces'):
            # Pictures/meshes still obscure curve segments and BRep parts,
            # even when they expose no selectable exact subobjects.
            mesh_used = True
            _lines, triangles = _mesh_display(bpy.data.objects.get(name))
            if triangles:
                out.append(_candidate((name, 'Occluder', 0), '', triangles=triangles))
        if mode == 'edge':
            # Edge commands still obey shaded occlusion, but must not offer
            # faces as selectable rows. Keep their display BVH only.
            triangles = [t for _index, ts in parts.get('faces', ()) for t in ts]
            if triangles:
                out.append(_candidate((name, 'Occluder', 0), '', triangles=triangles))
        for index, points in parts.get('edges', ()):
            out.append(_candidate((name, 'Edge', index), f'{name} — Edge {index + 1}', lines=(points,)))
        if mode == 'part':
            for index, ts in parts.get('faces', ()):
                out.append(_candidate((name, 'Face', index), f'{name} — Face {index + 1}', triangles=ts))
            for index, point in parts.get('vertices', ()):
                out.append(_candidate((name, 'Vertex', index), f'{name} — Vertex {index + 1}', points=(point,)))
        if parts and not mesh_used:
            current[key] = (parts, out[start:])
    _objects.clear()
    _objects.update(current)
    # Stable identities let the native adapter reuse its packed input buffers.
    polylines, indices, vertices, arrays = [], [], [], []
    for index, candidate in enumerate(out):
        segments, corners, array = _packed(candidate)
        vertices.extend(corners)
        if candidate.key[1] == 'Occluder':
            continue
        polylines.extend(segments)
        indices.extend([index] * len(segments))
        arrays.append(array)
    # The Rust triangle BVH owns depth traversal, including locked opaque objects.
    # Cache construction is display orchestration, never document geometry.
    from .native_selection import TriangleBvh
    import numpy as np
    depth_tree = TriangleBvh(vertices) if vertices else None
    # The occluders' bounds let the Rust core start each occlusion ray where it enters
    # them, so the binary32 BVH works at scene magnitude, not at the clip distance.
    depth_bounds = ((tuple(np.min(vertices, axis=0)), tuple(np.max(vertices, axis=0)))
                    if vertices else None)
    lower = np.asarray([c.bounds[0] for c in out], dtype=np.float64).reshape(-1, 3)
    upper = np.asarray([c.bounds[1] for c in out], dtype=np.float64).reshape(-1, 3)
    packed_segments = (np.concatenate(arrays) if arrays else np.zeros((0, 2, 3)))
    result = (tuple(out), tuple(polylines), tuple(indices))
    _cache.update(rows=rows, revision=revision, signature=signature, candidates=result, depth_tree=depth_tree,
                  depth_bounds=depth_bounds,
                  lower=lower, upper=upper, surface_view=None, local_key=None,
                  segment_lower=packed_segments.min(axis=1), segment_upper=packed_segments.max(axis=1),
                  segment_extent=np.ones(len(polylines), dtype=np.uint8),
                  candidate_extent=np.ones(len(out), dtype=np.uint8))
    return result


def _view_ray(inverse, region, xy):
    """``(origin, direction, length)`` of the view ray through region pixel ``xy``.

    ``inverse`` is the inverted perspective matrix as a 4x4 numpy array."""
    import numpy as np
    # Start at the near clip plane, not behind clipped foreground geometry; the far
    # plane bounds traversal too.
    nx, ny = xy[0] * 2 / region.width - 1, xy[1] * 2 / region.height - 1
    a = inverse @ np.array((nx, ny, -1.0, 1.0))
    b = inverse @ np.array((nx, ny, 1.0, 1.0))
    origin, end = a[:3] / a[3], b[:3] / b[3]
    delta = end - origin
    length = float(np.linalg.norm(delta))
    return origin, delta / length, length


def at(ui, area, space, region, x, y, mode='object'):
    """OURS (owner policy): aperture intersection AND visibility at that hit.

    Visibility elsewhere on an object is not evidence at the click. Wireframe
    has no opaque face depth; shaded picks, including curves/points, cannot see
    through opaque display faces. Document geometry remains untouched.
    """
    import numpy as np
    from . import native_selection
    rv = getattr(space, 'region_3d', None)
    if (rv is None or region is None
            or not (0 <= x < region.width and 0 <= y < region.height)):
        return []
    tolerance = ui.SUBOBJECT_PICK_PX if mode != 'object' else ui.CURVE_PICK_PX
    candidates, lines, indices = collect(
        ui, mode, reach=(rv.perspective_matrix, region.width, region.height, (x, y), tolerance))
    # Existing Rust box queries reject remote candidates before Python unpacks
    # hit rows or invokes BVHs. Bounds are rejection-only, never acceptance.
    view_key = (tuple(tuple(row) for row in rv.perspective_matrix), region.width, region.height)
    if _cache['surface_view'] != view_key:
        _cache['surface_rects'] = native_selection.screen_rects_from_aabbs(
            _cache['lower'], _cache['upper'], rv.perspective_matrix, region.width, region.height)
        _cache['segment_rects'] = native_selection.screen_rects_from_aabbs(
            _cache['segment_lower'], _cache['segment_upper'], rv.perspective_matrix,
            region.width, region.height)
        _cache['surface_view'] = view_key
    rects = _cache['surface_rects']
    reached = (native_selection.reached_screen_rect_indices(
        rects, _cache['candidate_extent'], (x, y), tolerance, margin=0.0)
        if rects is not None else None)
    if reached is None:  # Compatibility only; production iteration is over local survivors.
        reached = tuple(range(len(candidates)))
    segment_rects = _cache['segment_rects']
    local = (native_selection.reached_screen_rect_indices(
        segment_rects, _cache['segment_extent'], (x, y), tolerance, margin=0.0)
        if segment_rects is not None else None)
    if local is None:
        local = tuple(range(len(lines)))
    if _cache['local_key'] != local:
        _cache.update(local_key=local, local_lines=tuple(lines[i] for i in local),
                      local_indices=tuple(indices[i] for i in local))
    lines, indices = _cache['local_lines'], _cache['local_indices']
    measured = native_selection.nearest_projected_polylines(
        lines, rv.perspective_matrix, region.width, region.height, (x, y),
        with_distances=True, clipped=True)
    if measured is None:  # the required core declined this view's data: no edge hits
        measured = (None,) * len(lines)
    depth_tree = _cache['depth_tree'] if space.shading.type != 'WIREFRAME' else None
    distances = {}
    inverse = np.linalg.inv(np.asarray(rv.perspective_matrix, dtype=np.float64))

    def ray_at(xy):
        return _view_ray(inverse, region, xy)

    bounds = _cache.get('depth_bounds')

    def occlusion_hit(origin, direction, limit):
        # MEASURED: from an orthographic near plane clip_end/2 away, Blender's binary32
        # BVH misplaced an edge's own face by up to 19x the depth tolerance and culled
        # it (FilletEdge one-click). Rust clips the ray to the occluders first.
        start, length, slack = native_selection.occlusion_ray(
            origin, direction, limit, *bounds)
        if start is None:
            return None, slack
        return depth_tree.ray_cast(start, direction, length), slack

    def record(index, point, distance, front=None):
        # ``front``: ``(depth-BVH hit, slack)`` already cast along the very ray that found
        # ``point``. A face-interior hit must be judged on that ray: re-projecting it and
        # unprojecting a second binary32 ray lands elsewhere on an oblique face, and the
        # face then hid itself (MEASURED: 1 of 4 face-centre clicks on a lone cube missed).
        projected = ui._project_with_depth(region, rv, point)
        if (projected is None or not (0 <= projected[0] < region.width
                                     and 0 <= projected[1] < region.height)):
            return
        # Raycast at the actual tolerance hit, not the cursor centre. A tiny
        # foreground face may cover one but not the other.
        depth = ui._view_depth(rv, point)
        if depth_tree is not None and front is not None:
            front, ray_slack = front
            if front is not None:
                ray_depth = ui._view_depth(rv, front)
                if depth > ray_depth + max(1e-5 * max(1.0, abs(ray_depth)), ray_slack):
                    return
        elif depth_tree is not None:
            xy = projected[:2]
            origin, direction, limit = ray_at(xy)
            if not rv.is_perspective:
                # Orthographic rays are parallel. Anchor the Blender BVH ray to
                # its known world hit, avoiding the binary32 screen/unprojection
                # round-trip that can put an edge behind its own face. Preserve
                # the near plane, direction, far limit and occlusion tolerance.
                target = np.asarray(point, dtype=np.float64)
                origin = origin + target - (origin + direction * np.dot(target - origin, direction))
            front, slack = occlusion_hit(origin, direction, limit)
            if front is not None:
                front_depth = ui._view_depth(rv, front)
                # Equal depths must compare equal: an edge ON its own face is visible.
                if depth > front_depth + max(1e-5 * max(1.0, abs(front_depth)), slack):
                    return
        old = distances.get(index)
        if old is None or (distance, depth) < old:
            distances[index] = (distance, depth)

    for index, hit in zip(indices, measured):
        if hit is not None and hit[1] <= tolerance:
            record(index, hit[0], hit[1])

    # Only a real triangle intersection can establish a face-interior hit.
    origin, direction, limit = ray_at((x, y))
    if bounds is not None:
        # The face-interior hit is compared with the depth BVH: cast it from the same
        # clipped start, or its own binary32 error could hide the face behind itself.
        start, length, slack = native_selection.occlusion_ray(
            origin, direction, limit, *bounds)
        origin, limit = (np.asarray(start), length) if start is not None else (origin, None)
    front = None
    if depth_tree is not None and limit is not None:
        # The nearest drawn face on the cursor ray, cast exactly like the candidates below.
        front = (depth_tree.ray_cast(origin, direction, limit), slack)
    for index in (reached if limit is not None else ()):
        if candidates[index].tree is None or candidates[index].key[1] == 'Occluder':
            continue
        point = candidates[index].tree.ray_cast(origin, direction, limit)
        if point is not None:
            record(index, point, 0.0, front)
    priority = {'Vertex': 0, 'Segment': 1, 'Edge': 2, 'Face': 3, 'Object': 4}
    hits = [(index, distance, depth) for index, (distance, depth) in distances.items()]
    hits.sort(key=lambda row: (priority[candidates[row[0]].key[1]], row[1], row[2], row[0]))
    return [candidates[index] for index, _distance, _depth in hits]


def rect_crossings(ui, region, rv, names, rect):
    """OURS: the ``names`` whose DRAWN surface/mesh display touches screen ``rect``.

    A crossing rectangle selects what it touches, the same display edges and faces a
    click can hit -- never an object's bounding box, which for a ring, a tilted plate or
    any curved solid covers screen area the object does not (#134). Edges and every
    display triangle's boundary go through the existing Rust batch rectangle query; a
    rectangle lying wholly inside one face touches no boundary, and is caught by
    the Rust BVH ray at the rectangle's centre. Depth is deliberately ignored: a
    crossing reaches occluded objects too, exactly like curve crossing.

    Order is preserved. A name with no surface/mesh display candidate (curves, points,
    annotations) is kept, as is everything when the native query is unavailable or
    a candidate cannot be projected -- unavailable evidence never hides an object.
    """
    from . import native_selection
    names = list(names)
    if not names or not region.width or not region.height:
        return names
    candidates = collect(ui, 'object')[0]
    wanted = set(names)
    shapes = {}
    for candidate in candidates:
        name = candidate.key[0]
        if (name in wanted and candidate.key[1] == 'Object' and candidate.triangles
                and name not in shapes):
            shapes[name] = candidate
    if not shapes:
        return names
    order = list(shapes)
    statuses = native_selection.projected_curves_rect_query(
        [_packed(shapes[name])[2] for name in order], rv.perspective_matrix,
        region.width, region.height, rect)
    if statuses is None or len(statuses) != len(order):
        return names
    x0, y0, x1, y1 = rect
    import numpy as np
    origin, direction, limit = _view_ray(
        np.linalg.inv(np.asarray(rv.perspective_matrix, dtype=np.float64)), region, ((x0 + x1) / 2, (y0 + y1) / 2))
    missed = set()
    for name, status in zip(order, statuses):
        if status != native_selection.RECT_MISS:
            continue
        tree = shapes[name].tree
        if tree is None or tree.ray_cast(origin, direction, limit) is None:
            missed.add(name)
    return [name for name in names if name not in missed]
