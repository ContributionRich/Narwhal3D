"""Geometry-kernel interface with verifiable representation provenance.

A faceted result must never be mistaken for an analytic solid: downstream measurement,
boolean operations, and manufacturing exports require an explicit distinction between
exact surfaces and tessellated approximations. Geometry therefore carries provenance,
and the declared value is checked against the shape itself.

TWO LAYERS, because one is not enough
-------------------------------------
1. **Declared** -- every producer tags its result :data:`ANALYTIC` or
   :data:`MESH_DERIVED`. `rhino3dm` geometry supports `SetUserString`, and the tag
   survives a `.3dm` write/read cycle, so provenance is retained when a model is saved.
   The tag records how a solid was made, which shape alone cannot establish.

2. **Cross-checked** -- :func:`looks_tessellated` measures the shape independently, so a
   wrong or missing tag is caught rather than trusted. Representative measurements are::

       analytic box        6 faces   {planar: 6}
       analytic cylinder   3 faces   {Surface: 1, planar: 2}
       mesh-derived cube  12 faces   {planar: 12}

   A tessellation of curved geometry has many facet-like faces. A genuine analytic solid
   either has few faces or includes a higher-degree curved surface. Thus a dense set of
   facet-like faces catches a faceted cylinder claiming to be analytic while allowing a
   real box.

The declaration alone would trust the producer, while shape inspection alone cannot
separate a legitimate many-sided prism from a tessellation. Together,
:func:`honesty_problem` catches missing and false declarations.

DESIGN CONSTRAINTS
------------------
* This module imports neither `bpy` nor `OCP`; it remains usable without Blender or a
  loaded geometry backend.
* Command code calls `kernel.*`; only `kernel.occt_backend` imports OCP. This keeps the
  backend swappable and isolates failures in the native kernel.
* Operations raise :class:`KernelError` with a user-facing message rather than exposing
  a raw backend exception.
"""
from __future__ import annotations
import os

#: Geometry whose faces are real surfaces -- planes, cylinders, spheres, NURBS. This is
#: what the reference CAD application produces and what a STEP export can carry as surfaces. Exportable for
#: manufacture.
ANALYTIC = "analytic"

#: Geometry derived from a tessellation. Watertight as a MESH, but every curved face is
#: faceted, so a STEP export carries facets rather than surfaces. Usable for display and
#: for 3D printing; NOT equivalent to the reference CAD application's output, and must never be presented as if
#: it were.
MESH_DERIVED = "mesh-derived"

#: No tag. Treated as a PROBLEM for solids, not as a default -- see
#: :func:`honesty_problem`. Untagged solids cannot safely establish how they were made.
UNKNOWN = "unknown"

REPRESENTATIONS = (ANALYTIC, MESH_DERIVED, UNKNOWN)
# ANALYTIC_MASTER is defined further down (it needs REPRESENTATION_KEY); it is a fourth
# legitimate value and `all_representations()` is the one place that lists every one.

#: The user-string key. Namespaced because it travels inside the user's `.3dm` and must
#: not collide with the reference CAD application's own keys or a plug-in's.
REPRESENTATION_KEY = "Narwhal3D:Representation"

#: Faces at or above this count, with a facet-like FRACTION at or above
#: :data:`TESSELLATION_PLANAR_FRACTION`, read as a tessellation.
#:
#: Chosen from measurements of representative producers:
#:
#:     analytic box                     6 faces,   6 planar  (100 %)
#:     analytic cylinder                3 faces,   2 planar  ( 67 %)
#:     extrusion of a circle            3 faces,   2 planar  ( 67 %)
#:     box with 12 edges filleted      26 faces,   6 planar  ( 23 %)
#:     boolean UNION      (mesh route) 514 faces, 512 planar ( 99.6 %)
#:     boolean DIFFERENCE (mesh route) 304 faces, 302 planar ( 99.3 %)
#:     boolean INTERSECT  (mesh route) 354 faces, 354 planar (100 %)
#:
#: 24 sits above every honest producer and far below every faceted one. It is what keeps
#: a 6-face box -- which IS 100 % bilinear, being six planes -- from reading as a soup.
TESSELLATION_FACE_THRESHOLD = 24

#: How FACET-LIKE a dense solid must be before it reads as a tessellation.
#:
#: THIS CONSTANT'S MEASUREMENT HAS BEEN WRONG TWICE, and both corrections are recorded
#: here because the mistake is instructive: a gate can encode the very bug it is meant
#: to catch.
#:
#: 1. Requiring *every* face to be planar misses mesh-derived booleans measured at
#:    512/514 and 302/304 planar faces -- each carrying a couple of
#:    stray spline patches from `Brep.CreateFromMesh` -- and **both would have slipped
#:    through the guarantee**. A facet soup with two curved scraps in it is still a
#:    facet soup. So it became a FRACTION.
#: 2. The SECOND version measured that fraction with `IsPlanar()`. The audit then
#:    measured `edgefillet.fillet_edges` -- a MESH fillet, declared as such in its own
#:    docstring -- at **492 faces of which only 64 are planar (13 %)**, and the gate
#:    called it ANALYTIC. The bevel's quads are WARPED, so they are not planar, and
#:    planarity simply cannot see them.
#:
#: The fix is to stop asking "is this face flat?" and ask what the surface IS.
#: `Brep.CreateFromMesh` emits every facet as a **BILINEAR** patch -- degree 1 in u AND
#: degree 1 in v -- while any genuinely curved
#: analytic surface is degree >= 2 in the direction that curves:
#:
#:     HONEST                                faces  facet-like
#:     make_box                                  6   6 (100 %)  but 6 < 24, not dense
#:     make_cylinder     {(2,1):1, (1,1):2}      3   2 ( 67 %)  curved wall is deg 2x1
#:     make_sphere       {(2,2):1}               1   0 (  0 %)
#:     make_cone         {(2,1):1, (1,1):1}      2   1 ( 50 %)
#:     OCCT filleted box 6 PLANE+12 CYLINDER+8 SPHERE
#:                                              26   6 ( 23 %)  dense BUT honest
#:
#:     MESH ROUTE                            faces  facet-like
#:     boolean UNION     {(1,1):514}          514  514 (100 %)
#:     boolean DIFFERENCE{(1,1):304}          304  304 (100 %)
#:     boolean INTERSECT {(1,1):354}          354  354 (100 %)
#:     fillet_edges(box) {(1,1):492}          492  492 (100 %)  <-- the 13 % MISS
#:     chamfer_edges(box){(1,1): 32}           32   32 (100 %)
#:     cap_planar_holes  {(1,1):212}          212  212 (100 %)
#:
#: Every mesh-route producer is 100 % facet-like and every honest one is <= 67 %, so 0.8
#: separates them with room on both sides. This is strictly STRONGER than the planar
#: version -- it flags everything planarity flagged, plus the fillet it missed.
TESSELLATION_PLANAR_FRACTION = 0.8


class KernelError(Exception):
    """A geometry operation failed, with a message fit to show the user.

    Exists so a kernel failure is reportable rather than a raw C++ abort or a bare
    `RuntimeError` from somewhere deep in a backend.
    """


def tag(geom, representation):
    """Record how `geom` was made. Returns True if the tag was stored.

    Call this in EVERY producer, at the point of creation, where the answer is actually
    known. Inferring it later is the thing this module exists to avoid.
    """
    if representation not in (ANALYTIC, MESH_DERIVED):
        raise KernelError(
            f"representation must be {ANALYTIC!r} or {MESH_DERIVED!r}, "
            f"not {representation!r}")
    setter = getattr(geom, "SetUserString", None)
    if not callable(setter):
        return False
    try:
        return bool(setter(REPRESENTATION_KEY, representation))
    except Exception:  # noqa: BLE001
        return False


def representation_of(geom):
    """The DECLARED representation of `geom`, or :data:`UNKNOWN`.

    Only reads the tag -- it does not guess from the shape. Guessing is
    :func:`looks_tessellated`'s job, and keeping the two separate is what lets
    :func:`honesty_problem` compare them.
    """
    getter = getattr(geom, "GetUserString", None)
    if not callable(getter):
        return UNKNOWN
    try:
        value = getter(REPRESENTATION_KEY)
    except Exception:  # noqa: BLE001
        return UNKNOWN
    # ANALYTIC_MASTER belongs here too. Leaving it out made every OCCT boolean result read
    # as UNKNOWN even though it was correctly tagged -- the tag was written and then
    # filtered away on the way back out.
    return value if value in (ANALYTIC, MESH_DERIVED, ANALYTIC_MASTER) else UNKNOWN


def face_summary(brep):
    """``(face_count, planar_count)`` for a brep, or ``(0, 0)``.

    The measurement :func:`looks_tessellated` is built on. `Surface.IsPlanar()` is the
    discriminator -- MEASURED to separate a cylinder (one non-planar face) from a
    tessellation of one (all planar).
    """
    faces = getattr(brep, "Faces", None)
    if faces is None:
        return (0, 0)
    try:
        total = len(faces)
    except Exception:  # noqa: BLE001
        return (0, 0)
    planar = 0
    for i in range(total):
        try:
            surface = faces[i].UnderlyingSurface()
            if surface.IsPlanar():
                planar += 1
        except Exception:  # noqa: BLE001
            continue
    return (total, planar)


def surface_is_bilinear(surface):
    """True when `surface` is degree 1 in BOTH u and v -- i.e. a flat-or-warped quad.

    This is the signature of a mesh facet. `Brep.CreateFromMesh` emits every facet as a
    bilinear patch, whereas a genuinely
    curved analytic surface is degree >= 2 in whichever direction curves -- a cylinder
    wall is 2x1, a sphere 2x2. See :data:`TESSELLATION_PLANAR_FRACTION` for the full
    table and for why planarity alone was not enough.

    `rhino3dm` exposes this as ``Degree(direction)`` on a NURBS surface (MEASURED: the
    members are ``Degree``, ``OrderU``, ``OrderV``; there is no ``DegreeU``). A
    non-NURBS surface is converted first, and anything that cannot answer returns False
    -- an unmeasurable face must not be *assumed* to be a facet.
    """
    if surface is None:
        return False
    fn = getattr(surface, "Degree", None)
    if callable(fn):
        try:
            return int(fn(0)) <= 1 and int(fn(1)) <= 1
        except Exception:  # noqa: BLE001
            pass
    try:
        ns = surface.ToNurbsSurface()
        return int(ns.Degree(0)) <= 1 and int(ns.Degree(1)) <= 1
    except Exception:  # noqa: BLE001
        return False


def facet_like_summary(brep):
    """``(face_count, facet_like_count)`` -- the measurement the gate actually uses.

    A face is FACET-LIKE when it is planar **or** bilinear. The union of the two is
    deliberate: it is a superset of the old planar-only measurement, so this cannot flag
    fewer things than before (it caught `fillet_edges`, which planarity missed at 13 %),
    and a trimmed plane that happens to carry a higher-degree surface still counts via
    `IsPlanar`.
    """
    faces = getattr(brep, "Faces", None)
    if faces is None:
        return (0, 0)
    try:
        total = len(faces)
    except Exception:  # noqa: BLE001
        return (0, 0)
    facet_like = 0
    for i in range(total):
        try:
            surface = faces[i].UnderlyingSurface()
        except Exception:  # noqa: BLE001
            continue
        planar = False
        try:
            planar = bool(surface.IsPlanar())
        except Exception:  # noqa: BLE001
            planar = False
        if planar or surface_is_bilinear(surface):
            facet_like += 1
    return (total, facet_like)


def looks_tessellated(brep, threshold=TESSELLATION_FACE_THRESHOLD,
                      planar_fraction=TESSELLATION_PLANAR_FRACTION):
    """True when `brep`'s SHAPE says it is a tessellation, whatever its tag claims.

    Independent of :func:`representation_of` on purpose: this is the check that catches
    a producer which forgot to tag, or tagged wrongly. See
    :data:`TESSELLATION_PLANAR_FRACTION` for the measured basis -- and for the two ways
    this check was previously too weak (requiring *every* face planar, which let two real
    booleans through; then measuring by planarity, which called a 492-face MESH fillet
    analytic because its quads are warped).

    The measurement is :func:`facet_like_summary`: planar **or bilinear**. Face COUNT
    still has to clear `threshold`, because a legitimate 6-face box is six planes and so
    100 % facet-like.

    A curved solid must retain its analytic curved faces rather than replacing them with
    many planar facets. A dense collection of facet-like faces violates that requirement,
    and this check detects it.
    """
    total, facet_like = facet_like_summary(brep)
    if total < threshold or total <= 0:
        return False
    return (facet_like / float(total)) >= planar_fraction


#: A display PROXY whose real geometry is a registered analytic master.
#:
#: WHY A THIRD VALUE EXISTS. rhino3dm cannot construct a multi-face brep, so an analytic
#: 9-face OCCT boolean result cannot be expressed as an
#: `r3.Brep`. The document therefore holds two things for such a solid:
#:
#:   * the **master** -- the OCCT shape, which is the geometry: what gets measured,
#:     booleaned again, and exported to STEP for a machine shop;
#:   * a **proxy** -- a triangulated `r3.Brep` used ONLY to draw, snap and hit-test, which
#:     is exactly what the reference CAD application's render mesh is.
#:
#: Tagging that proxy `ANALYTIC` would be a lie (it measures as facets) and tagging it
#: `MESH_DERIVED` would be a different lie (the geometry is not mesh-derived at all). So it
#: declares what it actually is, and :func:`honesty_problem` VERIFIES the claim by
#: requiring the master to be registered -- the tag cannot be used to launder a facet soup
#: that has no master behind it.
ANALYTIC_MASTER = "analytic-master"

#: The user-string key holding a proxy's master id.
MASTER_KEY = "Narwhal3D:KernelShape"

#: The user-string key holding a primitive's construction RECIPE (JSON).
RECIPE_KEY = "Narwhal3D:Recipe"

#: id -> master shape. Process-local and deliberately NOT persisted: a reloaded document
#: rebuilds masters from recipes, or says it cannot. Keeping a stale id alive across a
#: reload would be the quiet failure this whole module exists to prevent.
#:
#: IDs are UUIDs, not a counter. Sequential per-process IDs such as ``m1`` and ``m2``
#: restart in every new process. A document holding a
#: fillet (stored key ``m1``) and a boolean was reopened; rehydrating the boolean registered
#: a FRESH ``m1``, so the fillet's STALE key resolved to the boolean's shape. The fillet then
#: reported ``{PLANE:7, CYLINDER:1}`` -- the union's faces -- and `describe()` called it
#: healthy. STEP export would have shipped the wrong part. A stale key must be able to resolve
#: to NOTHING, never to something else, and only a globally unique id guarantees that.
#:
#: AUTHORITY. There is no Python master registry. The exact master of every key is owned
#: natively by application_core (``master_store.rs``): OCCT BinTools bytes, their SHA256,
#: the shape's wrapper type, the recipe tree, and which document OBJECT is bound to which
#: master handle ``(key, generation)``. Python holds only handles (the key on a proxy, the
#: generation the store reports) plus ``_DECODED``: decoded shapes keyed by the exact
#: handle ``(key, generation)``. It is read ONLY after the native store confirms that
#: handle is live (`_resolve_master`), so it cannot answer for a key the store does not
#: hold. MEASURED (drilled box / box+cylinder union): decoding costs 0.09-0.12 ms against
#: 0.027 ms for a confirmed hit (3-5x per lookup, ~1 s per pass over 10,000 objects), and a
#: decoded shape is a new object, which would defeat the compare-and-remove rollback of
#: `discard_master_binding`.
_DECODED = {}
_MASTER_MANAGED = set()
_MASTER_PINNED = set()
#: Keys whose last owner was released while a document object was still BOUND to them
#: (a delete or in-place change not yet reconciled). The store refuses to drop a bound
#: key; it is collected once nothing binds it. A released lease cannot be resurrected,
#: so no proxy can come to name such a key again.
_MASTER_DEFERRED = set()
_LIFETIME_UNSET = object()
_MASTER_LIFETIME = _LIFETIME_UNSET
_MASTER_LIFETIME_REASON = 'not queried'


# ---------------------------------------------------------------- native master store
#
# Thin ctypes glue only. Rust owns the table, generations, hashes, copy-on-write Undo
# snapshots and restore; Python cannot hand a CPython OCP shape to the native kernel
# (the two link different OCCT copies), so exact BinTools bytes are the transport.

class _NativeMasterStore:
    """ctypes binding of application_core master store ABI2 (see the C header)."""

    _STATUS = {1: 'absent', 2: 'generation mismatch', 3: 'invalid', 4: 'exists',
               5: 'limit', 6: 'corrupt', 7: 'panic', 8: 'poisoned', 9: 'bound',
               13: 'rollback scope'}

    def __init__(self, library):
        import ctypes
        c = ctypes
        u8p, u64p = c.POINTER(c.c_ubyte), c.POINTER(c.c_uint64)
        spec = {
            'abi': ([], c.c_uint32),
            'put_v1': ([c.c_char_p, c.c_size_t, c.c_char_p, c.c_size_t, c.c_char_p,
                        c.c_size_t, u64p, u8p], c.c_int32),
            'set_recipe_v1': ([c.c_char_p, c.c_size_t, c.c_uint64, c.c_char_p, c.c_size_t],
                              c.c_int32),
            'info_v1': ([c.c_char_p, c.c_size_t, u64p, u64p, u8p, u8p], c.c_int32),
            'read_v1': ([c.c_char_p, c.c_size_t, c.c_uint32, c.c_uint64, c.c_void_p,
                         c.c_size_t], c.c_int64),
            'drop_v1': ([c.c_char_p, c.c_size_t, c.c_uint64], c.c_int32),
            'clear_v1': ([], c.c_int32),
            'stats_v1': ([u64p, u64p, u64p], c.c_int32),
            'object_v1': ([c.c_char_p, u64p, c.c_void_p, c.c_size_t], c.c_int64),
            'object_stats_v1': ([u64p], c.c_int32),
            'snapshot_equal_v1': ([c.c_uint64, c.c_uint64, u8p], c.c_int32),
            'rollback_take_v1': ([u64p], c.c_int32),
            'rollback_restore_v1': ([c.c_uint64, c.c_uint32, c.c_char_p, c.c_size_t,
                                     c.c_char_p, c.c_size_t, u64p, u64p], c.c_int32),
            'rollback_release_v1': ([c.c_uint64, u64p], c.c_int32),
            'rollback_stats_v1': ([u64p], c.c_int32),
        }
        self._c = c
        try:
            for name, (args, result) in spec.items():
                prefix = 'narwhal_master_' if name.startswith('rollback') else \
                    'narwhal_master_store_'
                function = getattr(library, prefix + name)
                function.argtypes, function.restype = args, result
                setattr(self, '_' + name, function)
        except AttributeError as exc:
            raise KernelError('the application core has no exact master store; '
                              'rebuild application-core') from exc
        if self._abi() != 2:
            raise KernelError('the application core master store ABI must be 2')

    def _check(self, status, what):
        if status != 0:
            raise KernelError(f'native master store {what}: '
                              f'{self._STATUS.get(status, status)}')

    def put(self, key, data, wrapper):
        c = self._c
        generation, digest = c.c_uint64(), (c.c_ubyte * 32)()
        k, w = key.encode('ascii'), wrapper.encode('ascii')
        self._check(self._put_v1(k, len(k), data, len(data), w, len(w),
                                 c.byref(generation), digest), 'refused a master')
        return generation.value, bytes(digest)

    def info(self, key):
        """``(generation, byte length, sha256, has_recipe)``; generation 0 when absent."""
        c = self._c
        g, n, digest, has = c.c_uint64(), c.c_uint64(), (c.c_ubyte * 32)(), c.c_ubyte()
        k = key.encode('ascii', 'replace')
        status = self._info_v1(k, len(k), c.byref(g), c.byref(n), digest, c.byref(has))
        if status in (1, 3):
            return 0, 0, b'', False
        self._check(status, 'info')
        return g.value, n.value, bytes(digest), bool(has.value)

    def read(self, key, part, generation):
        k = key.encode('ascii')
        need = self._read_v1(k, len(k), part, generation, None, 0)
        if need < 0:
            self._check(-need, 'read')
        out = self._c.create_string_buffer(max(need, 1))
        got = self._read_v1(k, len(k), part, generation, out, need)
        if got != need:
            raise KernelError('native master store changed during a read')
        return out.raw[:need]

    def set_recipe(self, key, generation, text):
        k, r = key.encode('ascii'), text.encode('utf-8')
        self._check(self._set_recipe_v1(k, len(k), generation, r, len(r)), 'recipe')

    def drop(self, key, generation=0):
        k = key.encode('ascii', 'replace')
        return self._drop_v1(k, len(k), generation) == 0

    def clear(self):
        self._check(self._clear_v1(), 'clear')

    def stats(self):
        c = self._c
        e, n, b, o = c.c_uint64(), c.c_uint64(), c.c_uint64(), c.c_uint64()
        self._check(self._stats_v1(c.byref(e), c.byref(n), c.byref(b)), 'stats')
        self._check(self._object_stats_v1(c.byref(o)), 'object stats')
        return {'entries': e.value, 'snapshots': n.value, 'bytes': b.value,
                'objects': o.value}

    def snapshots_equal(self, a, b):
        equal = self._c.c_ubyte()
        self._check(self._snapshot_equal_v1(a, b, self._c.byref(equal)), 'compare')
        return bool(equal.value)

    def rollback_take(self):
        token = self._c.c_uint64()
        self._check(self._rollback_take_v1(self._c.byref(token)), 'rollback take')
        return token.value

    def rollback_restore(self, token, keys=b'', whole=False):
        """`whole`: False (named keys), True (every entry and binding) or 2 (every
        live object binding only, natively -- no host object list)."""
        c = self._c
        restored, changed = c.c_uint64(), c.c_uint64()
        self._check(self._rollback_restore_v1(token, int(whole), keys or None, len(keys),
                                              None, 0,
                                              c.byref(restored), c.byref(changed)),
                    'rollback restore')
        return restored.value, changed.value

    def rollback_release(self, token):
        freed = self._c.c_uint64()
        self._check(self._rollback_release_v1(token, self._c.byref(freed)), 'rollback release')
        return freed.value

    def open_rollbacks(self):
        n = self._c.c_uint64()
        self._check(self._rollback_stats_v1(self._c.byref(n)), 'rollback stats')
        return n.value

    def object(self, object_id):
        """The live handle ``(key, generation)`` bound to `object_id`, or None."""
        c = self._c
        generation, out = c.c_uint64(), c.create_string_buffer(MAX_HANDLE_KEY)
        n = self._object_v1(_object_bytes(object_id), c.byref(generation), out, len(out))
        if n < 0:
            if -n in (1, 2):
                return None
            self._check(-n, 'object')
        if n > len(out):
            raise KernelError('native master store returned an oversized key')
        return out.raw[:n].decode('ascii'), generation.value

#: Longest master key the native store admits (``MAX_KEY`` in master_store.rs).
MAX_HANDLE_KEY = 256


def _object_bytes(object_id):
    """A document object's identity as the 16 bytes the native store keys on."""
    import uuid
    value = object_id if isinstance(object_id, uuid.UUID) else uuid.UUID(str(object_id))
    if value.int == 0:
        raise KernelError('the nil UUID is not a document object identity')
    return value.bytes


_STORE = None


def _load_application_core():
    import os
    explicit = os.environ.get('NARWHAL_APPLICATION_CORE')
    if explicit:
        import ctypes
        return ctypes.CDLL(os.path.realpath(os.path.expanduser(explicit)))
    try:
        from .. import native_document_session as session
    except ImportError:  # Kernel loaded by file path without its parent package.
        import importlib.util
        import pathlib
        path = pathlib.Path(__file__).resolve().parents[1] / 'native_document_session.py'
        spec = importlib.util.spec_from_file_location('_narwhal_master_store_session', path)
        session = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(session)
    return session.load_library()


def master_store():
    """The native master store (required; never replaced by a Python fallback)."""
    global _STORE
    if _STORE is None:
        try:
            library = _load_application_core()
        except KernelError:
            raise
        except Exception as exc:  # noqa: BLE001
            raise KernelError(f'the exact master store is unavailable: {exc}') from exc
        if library is None:
            raise KernelError('the exact master store is unavailable: no application core')
        _STORE = _NativeMasterStore(library)
    return _STORE


def _occt():
    try:
        from . import occt_backend
        return occt_backend
    except ImportError:
        import sys
        for name, module in list(sys.modules.items()):
            if name.endswith('occt_backend') and hasattr(module, 'shape_to_bytes'):
                return module
        raise


def _is_occt_shape(value):
    if isinstance(value, _occt()._NativeShape):
        return True
    return any(cls.__module__.startswith('OCP.') and cls.__name__ == 'TopoDS_Shape'
               for cls in type(value).__mro__)


#: Wrapper type of a native entry holding a NON-EXACT opaque value (a test double such as
#: ``object()``). Its bytes are a marker, never decoded and never exported: the value
#: exists only in `_DECODED` under its handle, and only while the store holds that handle.
OPAQUE_WRAPPER = 'Narwhal3D.Opaque'


class _AdmittedMasterBytes(tuple):
    """A private value prepared by native typed admission, not a live shape."""
    __slots__ = ()


def admit_master_bytes(data, wrapper_type=None):
    """Prepare trusted replay or supervised archive bytes for exact publication."""
    return _AdmittedMasterBytes((data, _occt().admitted_brep_wrapper(data, wrapper_type)))


def _publish_master(key, shape):
    """Store `shape`'s exact bytes natively; cache the live object under its handle."""
    if isinstance(shape, _AdmittedMasterBytes):
        return master_store().put(key, *shape)[0]
    if _is_occt_shape(shape):
        data, wrapper = bytes(_occt().shape_to_bytes(shape)), type(shape).__name__
    else:
        data, wrapper = b'narwhal3d-opaque-non-exact-value', OPAQUE_WRAPPER
    generation, _digest = master_store().put(key, data, wrapper)
    _DECODED[(key, generation)] = shape
    return generation


def _evict(key):
    """Forget `key` everywhere (collected / discarded): native entry AND its decode.
    False when the store kept it: a document object is still BOUND to it."""
    if _STORE is None:
        return True
    generation = _STORE.info(key)[0]
    if _STORE.drop(key):
        _DECODED.pop((key, generation), None)
        return True
    return not generation


def _resolve_handle(key, generation):
    """The shape of a handle the native store has JUST confirmed live."""
    shape = _DECODED.get((key, generation))
    if shape is not None:
        return shape
    store = master_store()
    wrapper = store.read(key, 1, generation).decode('ascii')
    if wrapper == OPAQUE_WRAPPER:
        return None  # a non-exact value has no bytes to decode: it is not a master
    backend = _occt()
    decode = (backend.native_shape_from_bytes if os.environ.get("NARWHAL_NATIVE_SHAPE_VALUES") == "1"
              else backend.shape_from_bytes)
    shape = decode(store.read(key, 0, generation), as_type=wrapper)
    _DECODED[(key, generation)] = shape
    return shape


def _resolve_master(key):
    """The exact master for `key` per the NATIVE store, decoding on a cache miss."""
    generation = master_store().info(key)[0]
    if not generation:
        return None  # the authority holds no master: nothing may resurrect one
    return _resolve_handle(key, generation)


def _live_decoded(key):
    """The cached object registered under `key`'s LIVE handle, without decoding."""
    if not key or _STORE is None:
        return None
    generation = _STORE.info(key)[0]
    return _DECODED.get((key, generation)) if generation else None


def _mirror_recipe(key, geom):
    """Bind `geom`'s recorded recipe JSON to the native entry of `key`, if any."""
    if not key:
        return
    getter = getattr(geom, 'GetUserString', None)
    raw = None
    if callable(getter):
        try:
            raw = getter(RECIPE_KEY) or None
        except Exception:  # noqa: BLE001
            raw = None
    store = master_store()
    generation = store.info(key)[0]
    if generation:
        store.set_recipe(key, generation, raw or '')


def master_store_entry(geom):
    """Native evidence for `geom`'s master: key, generation, size, SHA256, recipe."""
    key = master_key_of(geom)
    if not key:
        return None
    store = master_store()
    generation, size, digest, has_recipe = store.info(key)
    if not generation:
        return None
    recipe = None
    if has_recipe:
        import json
        recipe = expand_recipe(json.loads(store.read(key, 2, generation)))
    exact = store.read(key, 1, generation).decode('ascii') != OPAQUE_WRAPPER
    return {'key': key, 'generation': generation, 'bytes': size,
            'sha256': digest.hex(), 'recipe': recipe, 'exact': exact}


class MasterRollback:
    """A scoped command-rollback token: application_core takes, restores and frees the
    exact master capture. Never released by Python garbage collection: `release` (or
    leaving the ``with`` scope) closes it natively, and closing a scope also frees
    every scope opened inside it. A pre-command baseline carries its command's scope
    (`NarwhalModel.baseline`); if that baseline becomes an Undo record's ``before``,
    the history takes a copy of the scope's capture, and the scope stays the command's."""

    __slots__ = ('token',)

    def __init__(self):
        self.token = master_store().rollback_take()

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.release()

    def restore(self, keys=None):
        """Reinstate the captured entries of `keys` (every entry and binding when None)."""
        if keys is None:
            return master_store().rollback_restore(self.token, whole=True)[0]
        data = '\n'.join(keys).encode('ascii')
        return master_store().rollback_restore(self.token, keys=data)[0] if data else 0

    def restore_bindings(self):
        """Return every live object binding to this scope's capture natively."""
        return master_store().rollback_restore(self.token, whole=2)[1]

    def release(self):
        """Close this scope (idempotent once closed by an enclosing scope)."""
        token, self.token = self.token, 0
        if token:
            try:
                master_store().rollback_release(token)
            except KernelError as exc:
                if 'absent' not in str(exc):   # already freed with its enclosing scope
                    raise


def master_rollback():
    """Open a command-rollback scope over the exact masters and bindings (O(1), COW)."""
    return MasterRollback()


def master_store_restore(snapshot, geometries):
    """Before a document restore: reinstate the exact masters its proxies name.

    `snapshot` is the master route of a history record's payload (Undo/Redo), or a
    command's :class:`MasterRollback` for a failed-command rollback. Returns how many
    entries were reinstated.
    """
    keys = []
    for geom in geometries:
        key = master_key_of(geom)
        if key:
            keys.append(key)
    return snapshot.restore(keys)


def restore_bindings(snapshot):
    """Undo/Redo: return every live object binding to the record's capture natively
    (application_core's capture-owned delta; the active domain is the live bindings,
    never a host list). Refuses by name when `snapshot` has no native delta route."""
    route = getattr(snapshot, 'restore_bindings', None)
    if route is None:
        raise KernelError('binding_restore_delta_route_unavailable')
    return route()


# ------------------------------------------------------------- object identity (ABI2)
#
# Handle-only glue: the document object -> master handle map lives in application_core.

def object_master_handle(object_id):
    """The live ``(key, generation)`` bound to `object_id`, or None."""
    return master_store().object(object_id)


def object_master(object_id):
    """The exact master bound to document object `object_id`, or None."""
    handle = master_store().object(object_id)
    return None if handle is None else _resolve_handle(*handle)


def master_lifetime():
    """Qualified native ownership, or conservative strong retention (never weak GC).

    Python bridges the host/OCCT lifetimes; only the pinned native host can observe
    C++ copies and destruction. Windows and missing/old receipts keep strong masters.
    """
    import threading
    global _MASTER_LIFETIME, _MASTER_LIFETIME_REASON
    if _MASTER_LIFETIME is _LIFETIME_UNSET:
        if threading.current_thread() is not threading.main_thread():
            return None
        try:
            from .. import native_document_observer
            observer = native_document_observer.load_observer()
            _MASTER_LIFETIME = observer.master_lifetime()
            _MASTER_LIFETIME_REASON = observer.master_lifetime_status()['reason']
        except Exception as exc:  # Unsupported hosts must retain, never guess ownership.
            _MASTER_LIFETIME = None
            _MASTER_LIFETIME_REASON = 'NOT_QUALIFIED: ' + type(exc).__name__
    return _MASTER_LIFETIME


def master_lifetime_status():
    lifetime = master_lifetime()
    store = master_store().stats()
    return {'available': lifetime is not None, 'reason': _MASTER_LIFETIME_REASON,
            'masters': store['entries'], 'managed': len(_MASTER_MANAGED),
            'conservative': len(_MASTER_PINNED),
            'native': lifetime.stats() if lifetime is not None else None,
            'store': store}


def master_held(key):
    """True while the native store holds a live master for `key`."""
    return bool(key) and master_store().info(key)[0] != 0


def master_count():
    """Live native master entries (the authority's count; there is no Python registry)."""
    return master_store().stats()['entries']


def collect_masters():
    """Drain native last-owner notifications on the main thread only.

    No document scan, count eviction, Python-wrapper weakrefs, or unknown-key pruning.
    OCCT shapes are destroyed here, never from a native userdata destructor.
    """
    import threading
    if threading.current_thread() is not threading.main_thread():
        return 0
    lifetime = master_lifetime()
    if lifetime is None:
        return 0
    removed = 0
    for key in tuple(_MASTER_DEFERRED):
        held = master_held(key)
        if _evict(key):
            _MASTER_DEFERRED.discard(key)
            removed += held
    for key in lifetime.drain():
        if key in _MASTER_MANAGED and key not in _MASTER_PINNED:
            held = master_held(key)
            if _evict(key):
                removed += held
            else:
                _MASTER_DEFERRED.add(key)   # still bound: collected once unbound
        _MASTER_MANAGED.discard(key)
    return removed


def _bind_master_owner(proxy, key):
    import threading
    lifetime = master_lifetime()
    if lifetime is None or threading.current_thread() is not threading.main_thread():
        _MASTER_PINNED.add(key)
        return
    # A non-Brep/custom compatibility object has no qualified native route.
    # Never turn that lack of evidence into permission to reclaim its master.
    import rhino3dm
    if type(proxy) is not rhino3dm.Brep:
        _MASTER_PINNED.add(key)
        return
    lifetime.bind(proxy, key)
    _MASTER_MANAGED.add(key)


class _MasterRegistrySnapshot:
    """A native capture of every master handle and object binding. Rollback values
    also explicitly own managed master leases, not just tags."""

    __slots__ = ('_native', '_owners', '_decoded', '_entries')
    __hash__ = None

    def __init__(self):
        self._native = master_rollback()
        self._entries = master_count()
        # Decoded objects of the captured handles, so a rollback after a process-style
        # reset hands back the SAME shapes. Re-admitted only for handles the native
        # restore confirms live (`restore_master_registry`).
        self._decoded = dict(_DECODED)
        self._owners = []
        lifetime = master_lifetime()
        if lifetime is not None:
            for key in tuple(_MASTER_MANAGED):
                if master_held(key):
                    owner = lifetime.hold_key(key)
                    if owner is None:
                        _MASTER_PINNED.add(key)
                    else:
                        self._owners.append(owner)


    def __len__(self):
        """How many exact masters the capture holds."""
        return self._entries

    def __eq__(self, other):
        """Same native masters (key, generation, recipe) and object bindings."""
        if not isinstance(other, _MasterRegistrySnapshot):
            return NotImplemented
        return master_store().snapshots_equal(self._native.token, other._native.token)


def record_recipe(geom, recipe):
    """Store how `geom` was CONSTRUCTED, so it can be rebuilt in another kernel.

    The recipe is recorded at the point of creation, where the answer is actually known --
    a cylinder's radius cannot be
    recovered from a trimmed brep afterwards, which is the whole problem.

    A top-level `native_master` is stored as a `native_master_ref` (see `compact_recipe`):
    the exact bytes stay in this process's verified registry, not in the user string.
    """
    import json

    setter = getattr(geom, "SetUserString", None)
    if not callable(setter):
        return False
    try:
        stored = bool(setter(RECIPE_KEY, json.dumps(compact_recipe(recipe), sort_keys=True)))
    except KernelError:
        raise
    except Exception:  # noqa: BLE001
        return False
    if stored:
        _mirror_recipe(master_key_of(geom), geom)
    return stored


#: A top-level `native_master` recipe whose exact bytes live outside the recipe JSON:
#: in this process's sha256-verified registry, or a `.narwhal` file's own master member.
REF_KIND = "native_master_ref"
#: sha256 hex -> exact BinTools bytes. Entries are only added after hashing the bytes, so
#: a lookup that succeeds is a verified one. Never pruned: Undo/clipboard copies of a
#: recipe may resolve its bytes at any later point in this process.
_REF_BYTES = {}
_REF_LOCK = __import__("threading").Lock()


class MasterRefUnresolved(KernelError):
    """A `native_master_ref` whose exact bytes are not available: refused, never approximated."""


def register_ref_bytes(data, sha256=None):
    """Make exact BinTools `data` resolvable by its sha256; returns the hex digest.

    With `sha256` given, the bytes must hash to it or MasterRefUnresolved is raised.
    """
    import hashlib

    data = bytes(data)
    digest = hashlib.sha256(data).hexdigest()
    if sha256 is not None and digest != sha256:
        raise MasterRefUnresolved(
            f"native_master_ref {str(sha256)[:16]}: bytes hash to {digest[:16]} (mismatch)")
    if not data:
        raise MasterRefUnresolved("native_master_ref: empty master bytes")
    with _REF_LOCK:
        _REF_BYTES.setdefault(digest, data)
    return digest


def ref_bytes(sha256):
    """The verified exact bytes of `sha256`; MasterRefUnresolved when unavailable."""
    with _REF_LOCK:
        data = _REF_BYTES.get(sha256)
    if data is None:
        raise MasterRefUnresolved(
            f"native_master_ref {str(sha256)[:16]} cannot be resolved: its exact master "
            "bytes are not in this document or process")
    return data


def compact_recipe(recipe):
    """`recipe` with a top-level embedded `native_master` replaced by its verified ref."""
    import base64
    import binascii

    if not isinstance(recipe, dict) or recipe.get("kind") != "native_master" or "data" not in recipe:
        return recipe
    if recipe.get("encoding", "OCCT BinTools") != "OCCT BinTools":
        return recipe
    try:
        data = base64.b64decode(str(recipe["data"]).encode("ascii"), validate=True)
    except (ValueError, binascii.Error):
        return recipe                       # malformed: keep it; replay refuses it by name
    if not data:
        return recipe
    ref = {key: value for key, value in recipe.items() if key != "data"}
    ref["kind"] = REF_KIND
    ref["encoding"] = "OCCT BinTools"
    ref["sha256"] = register_ref_bytes(data)
    return ref


def expand_recipe(recipe):
    """`recipe` with a top-level `native_master_ref` replaced by its embedded exact bytes.

    Raises MasterRefUnresolved (by name) when the bytes are not available.
    """
    import base64

    if not isinstance(recipe, dict) or recipe.get("kind") != REF_KIND:
        return recipe
    if recipe.get("encoding", "OCCT BinTools") != "OCCT BinTools":
        raise MasterRefUnresolved(
            f"native_master_ref has unsupported encoding {recipe.get('encoding')!r}")
    data = ref_bytes(recipe.get("sha256"))
    full = {key: value for key, value in recipe.items() if key != "sha256"}
    full["kind"] = "native_master"
    full["data"] = base64.b64encode(data).decode("ascii")
    return full


def recipe_ref_sha(geom):
    """The sha256 of `geom`'s top-level `native_master_ref` recipe, or None. No expansion."""
    import json

    raw = _raw_recipe(geom)
    if not raw or REF_KIND not in raw:
        return None
    try:
        value = json.loads(raw)
    except Exception:  # noqa: BLE001
        return None
    if isinstance(value, dict) and value.get("kind") == REF_KIND:
        return value.get("sha256")
    return None


def embed_recipe(geom):
    """Rewrite `geom`'s recipe user string with its exact bytes embedded, for a copy that
    leaves this process (.3dm export, OS clipboard). Returns the previous raw string."""
    import json

    raw = _raw_recipe(geom)
    if raw and REF_KIND in raw:
        value = json.loads(raw)
        if isinstance(value, dict) and value.get("kind") == REF_KIND:
            if not geom.SetUserString(RECIPE_KEY, json.dumps(expand_recipe(value), sort_keys=True)):
                raise KernelError("the embedded recipe could not be recorded")
    return raw


def compact_loaded_recipe(geom):
    """Store a just-read embedded top-level `native_master` recipe as its verified ref.

    A .3dm carries exact bytes inline (see `embed_recipe`); kept inline, every snapshot,
    observation and copy of the object re-reads them. Returns True when compacted. The
    bytes move into the verified registry unchanged, so `recipe_of` returns the same
    recipe."""
    import json

    raw = _raw_recipe(geom)
    if not raw or '"native_master"' not in raw:
        return False
    try:
        value = json.loads(raw)
    except Exception:  # noqa: BLE001
        return False
    if not isinstance(value, dict) or value.get("kind") != "native_master":
        return False
    compact = compact_recipe(value)
    if compact is value:
        return False                        # malformed or foreign encoding: left as read
    if not geom.SetUserString(RECIPE_KEY, json.dumps(compact, sort_keys=True)):
        return False
    _mirror_recipe(master_key_of(geom), geom)
    return True


def expanded_recipe_json(raw):
    """Raw recipe JSON with a top-level ref expanded (for native replay payloads)."""
    import json

    if not raw or REF_KIND not in raw:
        return raw
    return json.dumps(expand_recipe(json.loads(raw)), sort_keys=True)


def _raw_recipe(geom):
    getter = getattr(geom, "GetUserString", None)
    if not callable(getter):
        return None
    try:
        return getter(RECIPE_KEY) or None
    except Exception:  # noqa: BLE001
        return None


def recipe_of(geom):
    """The construction recipe of `geom`, or None."""
    import json

    getter = getattr(geom, "GetUserString", None)
    if not callable(getter):
        return None
    try:
        raw = getter(RECIPE_KEY)
    except Exception:  # noqa: BLE001
        return None
    if not raw:
        return None
    try:
        value = json.loads(raw)
    except Exception:  # noqa: BLE001
        return None
    if not isinstance(value, dict):
        return None
    # A ref resolves to its verified exact bytes or is refused BY NAME (never None,
    # which would read as "no recipe" and let a caller fall back to facets).
    return expand_recipe(value)


def register_master(proxy, shape):
    """Bind an analytic `shape` to its display `proxy`, and tag the proxy.

    Returns the master id. The proxy is tagged :data:`ANALYTIC_MASTER` here rather than by
    the caller, so a registered master and its declaration cannot drift apart.
    """
    return _register_master(proxy, lambda key: _publish_master(key, shape))


def register_master_bytes(proxy, data, wrapper_type=None):
    """Opt-in registration of trusted replay or already validated archive bytes.

    The caller must supply a proxy built from this exact shape, as with `register_master`.
    The store owns the original immutable bytes. Legacy access through `master_of`
    still lazily materializes the same typed, mutable OCP handle as before.
    """
    return register_master(proxy, admit_master_bytes(data, wrapper_type))


def cold_master_identity(geom):
    """Native identity without reading master bytes or materializing a handle."""
    key = master_key_of(geom)
    if not key:
        return None
    store = master_store()
    generation, _, digest, _ = store.info(key)
    if not generation or (key, generation) in _DECODED:
        return None
    wrapper = store.read(key, 1, generation).decode('ascii')
    if wrapper == OPAQUE_WRAPPER or (key, generation) in _DECODED:
        return None
    return key, generation, digest, wrapper


def cold_master_brep(geom):
    """Optional `(bytes, wrapper)`; never serve stale bytes for a live OCP handle."""
    identity = cold_master_identity(geom)
    if identity is None:
        return None
    key, generation, _, wrapper = identity
    store = master_store()
    data = store.read(key, 0, generation)
    if (key, generation) in _DECODED or store.info(key)[0] != generation:
        return None
    return data, wrapper


def _register_master(proxy, publish):
    import uuid

    collect_masters()
    key = f"m-{uuid.uuid4().hex}"
    publish(key)
    try:
        _mirror_recipe(key, proxy)
    except Exception:
        _evict(key)
        raise
    setter = getattr(proxy, "SetUserString", None)
    if callable(setter):
        try:
            setter(MASTER_KEY, key)
            setter(REPRESENTATION_KEY, ANALYTIC_MASTER)
        except Exception:  # noqa: BLE001
            _MASTER_PINNED.add(key)
            return key
    _bind_master_owner(proxy, key)
    return key


def master_registry_snapshot():
    """Opaque copy used to roll back a failed document publication."""
    return _MasterRegistrySnapshot()


def discard_master_binding(key, shape):
    """Roll back only an unpublished binding still owned by this operation.

    A document switch may have replaced the registry meanwhile; never restore a
    global snapshot or remove a replacement binding belonging to another owner.
    """
    if key and shape is not None and _live_decoded(key) is shape:
        _evict(key)
        _MASTER_MANAGED.discard(key)
        _MASTER_PINNED.discard(key)
        return True
    return False


def restore_master_registry(snapshot):
    """Restore a snapshot produced by :func:`master_registry_snapshot`."""
    # Rollback must not invalidate an independently retained model or copy.
    native = getattr(snapshot, '_native', None)
    if native is not None:
        native.restore()  # every captured exact entry and binding, all-or-nothing
        store = master_store()
        for (key, generation), shape in snapshot._decoded.items():
            if store.info(key)[0] == generation:
                _DECODED.setdefault((key, generation), shape)
    collect_masters()


def release_master_registry(snapshot):
    """Close the rollback scope of a :func:`master_registry_snapshot` value."""
    native = getattr(snapshot, '_native', None)
    if native is not None:
        native.release()


def replace_document_masters(bindings):
    """Atomically publish a validated document without invalidating other owners.

    ``bindings`` contains ``(proxy, exact_shape)`` pairs from one complete document.
    Candidate tags and native ownership are prepared before publishing the new keys.
    Prior models, copies and history keep their bindings until native last-owner release.
    Unsupported hosts retain those prior bindings conservatively.
    """
    import uuid

    prepared = []
    fresh = {}
    for proxy, shape in bindings:
        key = f"m-{uuid.uuid4().hex}"
        setter = getattr(proxy, "SetUserString", None)
        if not callable(setter):
            raise RuntimeError("an exact proxy cannot store its master binding")
        try:
            if setter(MASTER_KEY, key) is False:
                raise RuntimeError("proxy refused its exact master id")
            if setter(REPRESENTATION_KEY, ANALYTIC_MASTER) is False:
                raise RuntimeError("proxy refused its analytic representation")
        except Exception as exc:  # noqa: BLE001
            raise RuntimeError(f"could not prepare exact master binding: {exc}") from exc
        prepared.append((proxy, key))
        fresh[key] = shape
    # Publish every exact entry natively first; a refusal rolls back all of them.
    published = []
    try:
        for proxy, key in prepared:
            _publish_master(key, fresh[key])
            published.append(key)
            _mirror_recipe(key, proxy)
    except Exception:
        for key in published:
            _evict(key)
        raise
    # Native geometry copies, other models, and Undo may still own prior keys.
    # Prepare all ownership before publication, retaining unknown hosts strongly.
    for proxy, key in prepared:
        _bind_master_owner(proxy, key)
    collect_masters()
    return len(prepared)


def master_key_of(geom):
    """The master id stored on `geom`, or None. (The id, not the shape.)"""
    getter = getattr(geom, "GetUserString", None)
    if not callable(getter):
        return None
    try:
        return getter(MASTER_KEY) or None
    except Exception:  # noqa: BLE001
        return None


def master_of(geom):
    """The analytic master behind a display proxy, or None."""
    getter = getattr(geom, "GetUserString", None)
    if not callable(getter):
        return None
    try:
        key = getter(MASTER_KEY)
    except Exception:  # noqa: BLE001
        return None
    if not key:
        return None
    shape = _resolve_master(key)
    if shape is not None and key in _MASTER_MANAGED:
        import threading
        lifetime = master_lifetime()
        if (lifetime is None or threading.current_thread() is not threading.main_thread()
                or lifetime.key(geom) != key):
            # Encode/Decode and file reads intentionally lose nonpersisted userdata.
            # Such an unowned alias is not evidence that the master may be reclaimed.
            _MASTER_PINNED.add(key)
    return shape


def drop_master(geom):
    """Detach `geom` from its master and DEMOTE it to :data:`MESH_DERIVED`.

    For when a master cannot follow its proxy -- the kernel went missing, or a transform
    failed. The proxy then really is nothing but triangles, so it must say so: leaving the
    `ANALYTIC_MASTER` tag on would be a solid claiming surfaces it no longer has, and
    :func:`honesty_problem` would (correctly) start failing the suite.

    The document object may instead be the exact polysurface written by openNURBS. That
    object is analytic on its own, so it is tagged `ANALYTIC`, not demoted -- the tag
    follows what the geometry measures as (`looks_tessellated`), as everywhere else.
    """
    setter = getattr(geom, "SetUserString", None)
    if not callable(setter):
        return False
    key = master_key_of(geom)
    lifetime = master_lifetime()
    if lifetime is not None and key in _MASTER_MANAGED:
        lifetime.unbind(geom)
    # Detaching this proxy must not invalidate another copy with the same key.
    try:
        setter(MASTER_KEY, "")
        setter(REPRESENTATION_KEY, MESH_DERIVED if looks_tessellated(geom) else ANALYTIC)
        return True
    except Exception:  # noqa: BLE001
        return False


def forget_masters():
    """Explicit destructive process-reset for round-trip tests, NOT document-close GC."""
    _DECODED.clear()
    _MASTER_MANAGED.clear()
    _MASTER_PINNED.clear()
    _MASTER_DEFERRED.clear()
    master_store().clear()


#: The user-string key on a master-backed document object saying which FORM the .3dm
#: will hold -- "exact" (openNURBS wrote the real polysurface) or "triangulated" (the helper
#: was unavailable and the display proxy stands in). Set by `bridge._proxy_from_occt`.
DOCUMENT_FORM_KEY = "Narwhal3D:DocumentForm"


def faceted_in_file(geom):
    """True when `geom` is a master-backed solid whose DOCUMENT object -- what the .3dm
    stores and what real the reference CAD application opens -- is triangles, although its geometry is analytic.

    This is the state produced when the openNURBS helper is unavailable. The master still
    measures, booleans and exports STEP exactly, but saving writes facets. It must never be
    silent, so `describe()` and `NarwhalModel.save` both read this.

    The marker decides; a document object with no marker falls back to what it measures as
    (`looks_tessellated`).
    """
    if representation_of(geom) != ANALYTIC_MASTER:
        return False
    getter = getattr(geom, "GetUserString", None)
    marker = None
    if callable(getter):
        try:
            marker = getter(DOCUMENT_FORM_KEY) or None
        except Exception:  # noqa: BLE001
            marker = None
    if marker == "triangulated":
        return True
    if marker == "exact":
        return False
    return looks_tessellated(geom)


def honesty_problem(geom):
    """What is wrong with `geom`'s provenance, or None if nothing is.

    THE never-again check. Two failure modes, both of which actually happened:

    * **untagged** -- a solid with no declared provenance. A faceted solid without a
      mesh-derived tag would otherwise be treated as analytic by every layer above it.
    * **claims analytic, measures tessellated** -- a producer that tags `ANALYTIC`
      while handing back a facet soup. A tag alone could not catch this, which is why
      there are two layers.

    Non-solids are not required to carry a tag: a curve or a single surface has no
    "was this tessellated?" question to answer, and demanding a tag everywhere would
    train people to add it without thinking.
    """
    if not getattr(geom, "IsSolid", False):
        return None
    declared = representation_of(geom)
    tessellated = looks_tessellated(geom)
    if declared == UNKNOWN:
        total, planar = face_summary(geom)
        return (f"solid has no {REPRESENTATION_KEY} tag "
                f"({total} faces, {planar} planar) -- every producer of a solid must "
                f"declare {ANALYTIC!r} or {MESH_DERIVED!r}")
    if declared == ANALYTIC and tessellated:
        total, planar = face_summary(geom)
        return (f"solid is tagged {ANALYTIC!r} but measures as a tessellation "
                f"({total} faces, all {planar} planar) -- this is the error that must "
                f"never ship: a faceted solid presented as analytic")
    if declared == ANALYTIC_MASTER and master_of(geom) is None:
        total, planar = face_summary(geom)
        # The new tag must not become a loophole. A proxy may only claim an analytic
        # master if one is actually REGISTERED; otherwise the claim is unverifiable and
        # the thing in front of us is just a facet soup with a reassuring label.
        return (f"solid is tagged {ANALYTIC_MASTER!r} but NO master is registered for it "
                f"({total} faces, {planar} planar) -- a proxy may only claim an analytic "
                f"master when one actually exists, or the tag becomes a way to launder "
                f"facets")
    return None


def describe(geom):
    """A short phrase for a command's message or the UI. Never silently reassuring.

    Used so the user is told, in the place they are looking, which kind of geometry they
    just made -- rather than finding out at the machine shop.
    """
    base = _describe_representation(geom)
    try:
        caged = geom.GetUserString("Narwhal3D:CageDeformation")
    except Exception:  # noqa: BLE001 -- not a GeometryBase
        caged = None
    if caged == "affine":
        return f"{base}; cage-deformed by an affine cage move (exact)"
    if caged:
        return (f"{base}; cage-deformed by control points (approx: exact only for an "
                "affine cage move)")
    return base


def _describe_representation(geom):
    declared = representation_of(geom)
    if declared == ANALYTIC:
        return "analytic (exportable as surfaces)"
    if declared == MESH_DERIVED:
        return "mesh-derived (faceted; curved faces are approximated)"
    if declared == ANALYTIC_MASTER:
        if master_of(geom) is None:
            return "BROKEN: claims an analytic master, but none is registered"
        if faceted_in_file(geom):
            return ("analytic, but FACETED in the file (no openNURBS brep writer: a saved "
                    ".3dm holds triangles; STEP export is still exact)")
        return "analytic (exportable as surfaces; drawn via a display mesh)"
    return "representation unknown"


def require_analytic(geom, what="this operation"):
    """Raise :class:`KernelError` unless `geom` is declared and measures analytic.

    For paths where an approximation is not acceptable -- above all **STEP export**,
    which is the file a shop machines from. Refusing loudly is the entire point: a STEP
    full of facets that *looks* like a solid is the worst possible outcome, because
    nothing downstream will question it.
    """
    problem = honesty_problem(geom)
    if problem is not None:
        raise KernelError(f"{what} needs analytic geometry: {problem}")
    # A verified proxy IS analytic geometry -- its master is the thing that gets exported,
    # so refusing it here would block the very STEP export this function exists to protect.
    if representation_of(geom) == ANALYTIC_MASTER and master_of(geom) is not None:
        return
    if representation_of(geom) != ANALYTIC:
        raise KernelError(
            f"{what} needs analytic geometry, but this is {describe(geom)}. "
            "Use an exact solid producer or export a supported analytic format.")
    return True


def audit(geoms):
    """``[(index, problem)]`` for every geometry with a provenance problem.

    For a document-wide gate: "no solid in this document misrepresents itself".
    """
    out = []
    for i, geom in enumerate(geoms):
        problem = honesty_problem(geom)
        if problem is not None:
            out.append((i, problem))
    return out


def rules():
    """The facts this module asserts, so a test cannot drift from the docstring."""
    return {
        "key": REPRESENTATION_KEY,
        "representations": REPRESENTATIONS,
        "threshold": TESSELLATION_FACE_THRESHOLD,
        "planar_fraction": TESSELLATION_PLANAR_FRACTION,
        "tag_survives_3dm": True,   # verified by a .3dm write/read cycle
    }
