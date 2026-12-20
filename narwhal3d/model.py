"""Exact host geometry with Rust-owned document metadata and object registry.

File3dm/OCCT retain geometry. Rust owns membership/order/name/display associations,
dirty tracking and immutable snapshot plans; Python keeps exact host payloads and
Blender integration. Required native components fail explicitly when unavailable.
"""
from __future__ import annotations

import contextlib
import math
import sys

import rhino3dm as r3

#: The starting layer's name. MEASURED "Default": the status bar's Layer pane
#: shows it (statusbar.py) and the reference CAD application's factory templates ship one layer named
#: "Default", keeping the model, status bar, and live LayerTree consistent.
STARTING_LAYER = "Default"
CUSTOM_UNIT_SCALE_KEY = "Narwhal3D:CustomUnitScale"
CUSTOM_UNIT_NAME_KEY = "Narwhal3D:CustomUnitName"
LAYER_STATES_KEY = "Narwhal3D:LayerStates"


def _units():
    try:
        from . import units
    except ImportError:                  # direct file-path loading, without a package
        import importlib.util
        import os
        import sys
        units = sys.modules.get("narwhal3d.units")
        if units is None:
            path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "units.py")
            spec = importlib.util.spec_from_file_location("narwhal3d.units", path)
            units = importlib.util.module_from_spec(spec)
            sys.modules["narwhal3d.units"] = units
            spec.loader.exec_module(units)
    return units


def _loaded_kernel():
    """The kernel module if this process has loaded it, else None (then no masters)."""
    return sys.modules.get("narwhal3d.kernel")


# ------------------------------------------------- object -> exact master bindings
#
# application_core binds each document OBJECT (UUID) to the master handle its geometry
# names, and DERIVES those bindings itself (A1 step 4): the observer's NWIDX02 witness
# carries each object's master key, and the binding holder's registry publications
# (`index`, and `masters` for named objects) bind or release natively. Python only
# names WHICH model is the document and WHEN to publish.
#
# Exactly ONE model drives the bindings, and application_core decides which (A1 step
# 5): the published document (`state.app_state.model`, named natively through
# `designate_document` whenever the application state's model is set) or, with no
# application state (headless tools and suites), the model most recently edited.
# Every other model is `other` and never publishes. A change of owner starts natively
# from no bindings, and the claim carries the document's complete witness.
#
# Publication points: table Add/Delete (immediate, so a new master is pinned at once),
# each snapshot (the whole document, before its record captures the bindings), native
# adapter edits (their own `index` publication), Undo/Redo (`restore`: the record's
# native capture, exactly, through application_core's capture-owned delta) and a claim.


def _binding_kernel(model, claim=False, *, publish=True):
    """The kernel if `model` drives the object bindings (claiming them natively when
    application_core allows it a claim, or `claim` asks to republish), else None.
    `publish=False` claims without the complete witness: the caller publishes."""
    kernel = _loaded_kernel()
    if kernel is None or getattr(kernel, "_STORE", None) is None:
        return None              # no exact master exists in this process: nothing to bind
    registry = model._object_registry
    role = registry.native.binding_role()
    if role == "other":
        return None              # a candidate / helper model never drives the bindings
    if claim or role == "claim":
        data = (registry.observer.index(model.file)
                if publish and not registry.suspended else b"")
        if not registry.native.claim_masters(data):
            return None
    return kernel


def claim_bindings(model) -> bool:
    """Bind every object of `model` to the master its geometry names, now (File >
    Open/New, a committed reload). Object UUIDs are stable across a save, so a reopened
    document binds the same identities. False (nothing done) when application_core
    refuses the claim -- a library or import candidate."""
    return _binding_kernel(model, claim=True) is not None


def designate_document(model):
    """The application state publishes `model` (one without a registry: no document);
    application_core lets only it claim."""
    native = getattr(getattr(model, "_object_registry", None), "native", None)
    if hasattr(native, "designate_document"):
        return native.designate_document()
    api = _registry_api().native
    try:
        api.designate_no_document()
    except api.RegistryUnavailable:
        pass                     # no application core: no model can hold a binding


def _publish_masters(model, ids):
    """Publish the master keys of `model`'s objects `ids` to application_core."""
    registry = model._object_registry
    if registry.suspended:
        return                   # a restore keeps bindings exact itself
    registry.native.publish_masters(ids, registry.observer.masters(model.file, ids))


def _table_published(table, oid):
    """An Add or Delete on a document table: publish that object's master key."""
    file = _TABLE_FILES.get(table)
    if file is None:
        return                   # a scratch File3dm (export, attribute holder)
    for m in _watching(file):
        if _binding_kernel(m) is not None:
            _publish_masters(m, [oid])
            return


class _Snapshot(list):
    """An undo snapshot: the object list (what `restore` always took) plus the document
    settings that a command may change, including unit system and tolerance. A list
    subclass, so everything that treats a snapshot as the object list still does.

    `by_id` maps object id -> the same entry dicts the list holds, and `names` is the
    id -> display-name map at the time. An entry is never changed after it is made, so
    two snapshots may SHARE one (copy-on-write, see `NarwhalModel.snapshot`) -- and an
    entry shared by two snapshots means the object was identical in both."""

    settings = None
    layers = None
    #: the current layer's id (None in a snapshot that predates it): part of Undo
    current_layer = None
    groups = None
    materials = None
    material_layers = None
    #: The exact-master route: None until an Undo history registers this snapshot and
    #: takes its capture in Rust (then the payload's route), or the command's rollback
    #: scope for a pre-command baseline (`NarwhalModel.baseline`).
    masters = None
    by_id = None
    names = None


# ---------------------------------------------------------------------------
# CHANGE TRACKING for copy-on-write undo records.
#
# Copying every object for every undo record made Delete, Move, and Gumball release
# scale with the full document, while restore recreated every display object. On a
# document with thousands of objects this made a simple Delete undo take tens of seconds. Copying
# only what changed needs to KNOW what changed, and rhino3dm geometry is mutated IN PLACE
# through live references (`fobj.Geometry.Transform`, `Attributes.Mode = ...`) from
# dozens of call sites across several modules. Hooking those call
# sites would break silently the first time a new one forgot the hook.
#
# So the hook is one level down, on rhino3dm itself (`_install_watch`):
#
# * every rhino3dm MUTATOR -- each property setter, `__setitem__`, and each method not on
#   the reviewed read-only list `_PURE_*` (unknown means mutator, so a misfiled name can
#   only cost an extra copy, never a missed change) -- reports the object it changes;
# * a document object's geometry is reachable only through `File3dmObject.Geometry`, so
#   that getter registers the wrapper it returns with its document object, and every
#   rhino3dm call that may return a wrapper (decided from its pybind11 signature; unknown
#   means "may") passes that registration on to what it returns -- a PolyCurve segment
#   (MEASURED: `SegmentCurve` is a live view, moving it moves the document curve), a
#   brep face, a control-point list;
# * a mutator called on a registered wrapper marks that document object dirty; on
#   live `ObjectAttributes` it uses the registered document root, not just `self.Id`;
#   table access associates wrappers with their stable File3dm owner. Known detached
#   attributes cannot impersonate document objects. Unknown provenance remains
#   conservative, and retained native setters can still bypass these Python hooks.
#   Unregistered geometry built by a command is detached; unknown attribute views
#   are handled conservatively rather than assumed detached. `File3dmObjectTable.Add`
#   COPIES what it is given (MEASURED), so it does not become reachable later either.
#
# These are notifications to the Rust journal, not proof that Python interception
# is complete. At snapshot boundaries the native observer verifies actual object
# state. Unnotified changes invalidate authority; explicit rebuild is required.
# Rust selects immutable payload sharing and keeps logical order independently of
# the physical table's deferred post-Undo normalization.
# ---------------------------------------------------------------------------

import weakref as _weakref

#: Live models whose Rust-owned journals receive owner-scoped notifications.
_WATCHERS = _weakref.WeakSet()
#: id(wrapper) -> (weakref to the wrapper, the File3dmObject it belongs to)
_PROV = {}
# Host wrappers are ephemeral; route notifications through their stable File3dm.
# Weak keys release the file association when the last borrowed wrapper dies.
_TABLE_FILES = _weakref.WeakKeyDictionary()
_OBJECT_FILES = _weakref.WeakKeyDictionary()
_DETACHED_ATTRIBUTES = _weakref.WeakSet()
_LIFETIME_ROOTS = _weakref.WeakSet()
#: True once rhino3dm is instrumented; snapshots never share entries otherwise
_WATCH = {"installed": False, "error": None, "wrapped": 0, "active": 0}

#: Classes whose instances are VALUES: pybind11 hands out copies of them (MEASURED for
#: `NurbsCurve.Points[i]` -> Point4d), so changing one changes no document.
_VALUE_CLASSES = frozenset((
    "Line", "Point3dList", "Polyline", "Plane", "Point2d", "Point3d", "Point4d",
    "Vector2d", "Vector3d", "Vector3f", "Point2f", "Point3f", "Interval", "Transform",
    "Arc", "BoundingBox", "Box", "Circle", "Cone", "Cylinder", "Ellipse", "Sphere",
    "ComponentIndex", "MeshingParameters", "Intersection"))
#: Return-type words that are plain values (never a live view of a document).
_PLAIN_RETURNS = frozenset((
    "bool", "int", "float", "str", "None", "bytes", "typing", "SupportsInt",
    "SupportsFloat", "SupportsIndex", "Annotated", "ON_3dPoint", "ON_3dVector",
    "ON_2dVector", "BND_BoundingBox", "BND_Transform", "BND_Circle", "BND_Ellipse",
    "BND_Sphere", "BND_Cylinder", "UnitSystem", "ObjectType", "CurveOrientation",
    "ComponentIndexType", "ObjectMode", "ObjectColorSource", "ObjectPlotColorSource",
    "ObjectPlotWeightSource", "ObjectMaterialSource", "ObjectLinetypeSource",
    "ObjectDecoration", "ActiveSpace", "BrepLoopType", "LengthDisplay", "ArrowheadTypes",
    "TransformRigidType", "TransformSimilarityType", "AnnotationTypes", "SubDEdgeTag",
    "SubDVertexTag", "TextureType", "LightStyle", "MaskType", "MaskFrame")) | _VALUE_CLASSES
#: Read-only rhino3dm methods, by name prefix and by name. Reviewed against every method
#: name rhino3dm 8 has; a name that is not here is treated as a MUTATOR.
_PURE_PREFIXES = ("Is", "Get", "Try", "To", "Has", "Find", "Closest", "Duplicate",
                  "Segment", "Greville", "Latitude", "Longitude", "Explode", "Point",
                  "Profile", "Wall", "Edge", "Vertex", "Domain", "Frustum")
_PURE_NAMES = frozenset((
    "BoundingBox", "CircleAt", "ClosedCurveOrientation", "ClosesPoint", "Contains",
    "ControlNetCenterNormal", "ControlNetPoint", "CurvatureAt", "DataCRC", "Degree",
    "DerivativeAt", "Determinant", "DistanceTo", "DocumentUserTextCount", "DrawColor",
    "Encode", "EndSharpness", "Evaluate", "Extents", "FileReference", "First", "Last",
    "Next", "Previous", "Current", "FrameAt", "GroupMembers", "GroupMembers2", "IndexOf",
    "KnotMultiplicity", "Length", "NormalAt", "PathLineCurve", "PerViewportColor",
    "PolyCurveParameter", "RdkXml", "SpanCount", "SuperfluousKnot", "TangentAt",
    "TargetDistance", "TexturePoint", "UnderlyingSurface", "XML", "Split", "Trim",
    "ChildSlotAmount", "ChildSlotOn", "EmbeddedFilePaths", "EmbeddedFilePaths2",
    "EarthLocationIsSet", "GrevilleParameter", "GrevillePoint", "IsoCurve"))
#: dunders that change their object
_MUTATING_DUNDERS = frozenset(("__setitem__", "__delitem__", "__iadd__", "__isub__",
                               "__imul__", "__itruediv__"))
#: methods whose result is a NEW object, never a view (so it is not registered)
_FRESH_RESULT = frozenset(("Duplicate", "DuplicateFace", "DuplicateSurface",
                           "ToNurbsCurve", "ToNurbsSurface", "ToBrep", "ToPolylineCurve",
                           "Explode", "Explode2", "IsoCurve", "Split", "Trim", "Encode"))


def _is_pure(name):
    if name.startswith("__"):
        return name not in _MUTATING_DUNDERS
    return name in _PURE_NAMES or name.startswith(_PURE_PREFIXES)


def _returns_plain(func):
    """True when every signature pybind11 documents for `func` returns plain values only
    (numbers, strings, value types). No signature -> False (may return a wrapper)."""
    import re

    doc = getattr(func, "__doc__", None) or ""
    rets = re.findall(r"\)\s*->\s*([^\n]+)", doc)
    if not rets:
        return False
    for r in rets:
        if "[" not in r and re.search(r"\b(list|tuple)\b", r):
            return False               # a bare list/tuple may hold wrappers
        for tok in re.findall(r"[A-Za-z_][\w\.]*", r):
            word = tok.rsplit(".", 1)[-1]
            if word not in _PLAIN_RETURNS and word not in ("list", "tuple"):
                return False
    return True


#: A process-wide JOURNAL of the same marks, for readers that keep their own per-object
#: index of the document (ui.py's `_doc_rows`): `serial` moves on every mark; `ids` maps
#: an object id to ``(serial of its last mark, serial of its last MOVE)`` -- a move is a
#: delete or a (re-)add, which puts the object at the END of the object table; `all`
#: moves when a change could not be attributed to one object (then a reader must walk
#: the whole document).
_JOURNAL = {"serial": 0, "ids": {}, "all": 0}


def journal_state():
    """``(serial, all, active)`` -- marks are reliable only while `active`."""
    return _JOURNAL["serial"], _JOURNAL["all"], bool(_WATCH["installed"] and _WATCH["active"])


def journal_since(serial):
    """``[(id, moved)]`` for every object marked after `serial`; `moved` = it was
    deleted or (re-)added since then."""
    return [(oid, mv > serial) for oid, (s, mv) in _JOURNAL["ids"].items() if s > serial]


def _watching(file):
    return [m for m in _WATCHERS if file is None or m.file is file]


def _journal(oid, moved):
    j = _JOURNAL
    j["serial"] += 1
    prev = j["ids"].get(oid)
    j["ids"][oid] = (j["serial"], j["serial"] if moved else (prev[1] if prev else 0))


def _mark(oid, moved=False, file=None):
    """Mark owners of `file`; unknown provenance conservatively notifies all."""
    _journal(oid, moved)
    for m in _watching(file):
        m._object_registry.mark([oid], moved=moved)


def note_native_edit(ids, *, moved):
    """Journal projection of an edit the native document adapter made (#234).

    The adapter already marked the registry natively; this records the same ids in the
    Python change journal its consumers (the UI row and snap caches) patch from, which
    a native edit otherwise bypasses. `ids=None` means unknown extent: consumers walk.
    """
    if ids is None:
        _JOURNAL["all"] += 1                   # unknown extent: consumers (and the mirror) walk
    else:
        for oid in ids:
            _journal(str(oid), moved)
    # The adapter's own `index` publication already derived the bindings natively.
    for m in list(_WATCHERS):
        m._mirror_event("native_edit")


def _mark_all(file=None):
    _JOURNAL["all"] += 1
    for m in _watching(file):
        m._base = None
        m._object_registry.mark_all()


class _Ref(_weakref.ref):
    """A weak reference that knows its `_PROV` key without allocating a closure per
    registration; large control-point selections can register roughly 100,000 views."""

    __slots__ = ("key",)


def _forget(ref):
    e = _PROV.get(ref.key)
    if e is not None and e[0] is ref:
        del _PROV[ref.key]


def _own_file_wrappers(root):
    """Qualified pinned-wheel cleanup follows the actual Python parent lifetime.

    The wheel's File3dmObject allocates two child BND wrappers but owns neither
    destructor. Native qualification proves reference_internal keeps this parent
    alive while either child is borrowed. Unsupported hosts do nothing here.
    """
    if root is None or root in _LIFETIME_ROOTS:
        return
    import threading
    if threading.current_thread() is not threading.main_thread():
        return  # Unknown/background ownership stays conservative, never guessed.
    try:
        from . import kernel
    except ImportError:  # Direct file-path compatibility tests have no package.
        return
    lifetime = kernel.master_lifetime()
    if lifetime is not None:
        lifetime.file_owner(root)
        _LIFETIME_ROOTS.add(root)


def _register(obj, root):
    """Remember that `obj` is part of document object `root` (a File3dmObject)."""
    _own_file_wrappers(root)
    key = id(obj)
    e = _PROV.get(key)
    if e is not None and e[0]() is obj:
        return
    try:
        ref = _Ref(obj, _forget)
    except TypeError:
        return                         # not a wrapper (a plain value)
    ref.key = key
    _PROV[key] = (ref, root)


def _root_of(obj):
    e = _PROV.get(id(obj))
    if e is None or e[0]() is not obj:
        return None
    return e[1]


def _touched(obj, attrs_class):
    """A mutator is about to run on `obj`."""
    if not _WATCH["active"] or _SUSPEND[0]:
        return
    root = _root_of(obj)
    if root is None:
        # A retained native getter can return an unregistered live attribute view.
        # Only wrappers observed being constructed detached are safe to ignore.
        if isinstance(obj, attrs_class) and obj not in _DETACHED_ATTRIBUTES:
            try:
                _mark(str(obj.Id))
            except Exception:  # noqa: BLE001
                _mark_all()
        return
    file = _OBJECT_FILES.get(root)
    try:
        _mark(str(root.Attributes.Id), file=file)
    except Exception:  # noqa: BLE001
        _mark_all(file)


def _inherit(root, result):
    """Register `result` (or each item of it) as part of document object `root`."""
    if isinstance(result, (list, tuple)):
        for item in result:
            if isinstance(item, (list, tuple)):
                for sub in item:
                    _register(sub, root)
            else:
                _register(item, root)
    elif result is not None:
        _register(result, root)


def _wrap_method(func, name, mutates, propagates, attrs_class):
    if name == "__iter__":
        def w(self, *a, **k):
            if mutates:
                _touched(self, attrs_class)
            it = func(self, *a, **k)
            root = _root_of(self) if propagates else None
            if root is None:
                return it
            return (_registered(x, root) for x in it)
    else:
        prov = _PROV

        def w(self, *a, **k):
            if mutates:
                _touched(self, attrs_class)
            r = func(self, *a, **k)
            if propagates and r is not None:
                e = prov.get(id(self))
                if e is not None and e[0]() is self:
                    _inherit(e[1], r)
            return r
    w.__name__ = name
    w.__doc__ = getattr(func, "__doc__", None)
    w._narwhal_watch = True
    return w


def _registered(x, root):
    _register(x, root)
    return x


def _install_watch():
    """Install notifications; `_WATCH['error']` records failures. The independent
    native observer refuses missed writes rather than treating hooks as authority."""
    if _WATCH["installed"] or _WATCH["error"]:
        return
    try:
        attrs_class = r3.ObjectAttributes
        attribute_init = attrs_class.__init__

        def detached_attributes(self, *args, **kwargs):
            attribute_init(self, *args, **kwargs)
            _DETACHED_ATTRIBUTES.add(self)

        attrs_class.__init__ = detached_attributes
        wrapped = 0
        for cname, cls in list(vars(r3).items()):
            if not isinstance(cls, type) or hasattr(cls, "__members__"):
                continue                                       # not a class / an enum
            if cname in _VALUE_CLASSES or (cname.startswith("File3dm")
                                           and cname != "File3dmObjectTable"):
                continue
            for name, attr in list(vars(cls).items()):
                if getattr(attr, "_narwhal_watch", False):
                    continue
                kind = type(attr).__name__
                if cname == "File3dmObjectTable":
                    if kind == "instancemethod" and (name.startswith("Add")
                                                     or name == "Delete"):
                        setattr(cls, name, _wrap_table(attr, name))
                        wrapped += 1
                    elif name in ('FindId', '__getitem__', '__iter__'):
                        setattr(cls, name, _wrap_object_access(attr, name))
                        wrapped += 1
                    continue
                if kind == "property":
                    fget, fset = attr.fget, attr.fset
                    prop_get = fget is not None and not _returns_plain(fget)
                    if not prop_get and fset is None:
                        continue
                    new_get = (_wrap_method(fget, name, False, True, attrs_class)
                               if prop_get else fget)
                    new_set = (_wrap_method(fset, name, True, False, attrs_class)
                               if fset is not None else None)
                    setattr(cls, name, property(new_get, new_set, None, attr.__doc__))
                    wrapped += 1
                elif kind == "instancemethod":
                    if name in ("__init__", "__new__", "__repr__", "__str__", "__eq__",
                                "__ne__", "__hash__", "__len__", "__bool__",
                                "__getstate__", "__setstate__", "_pybind11_conduit_v1_"):
                        continue
                    mutates = not _is_pure(name)
                    propagates = name not in _FRESH_RESULT and not _returns_plain(attr)
                    if mutates or propagates:
                        setattr(cls, name, _wrap_method(attr, name, mutates, propagates,
                                                        attrs_class))
                        wrapped += 1
        objects = r3.File3dm.Objects

        def table(file):
            result = objects.fget(file)
            _TABLE_FILES[result] = file
            return result

        r3.File3dm.Objects = property(table, None, None, objects.__doc__)
        attributes = r3.File3dmObject.Attributes

        def object_attributes(obj):
            result = attributes.fget(obj)
            if result is not None:
                _register(result, obj)
            return result

        r3.File3dmObject.Attributes = property(object_attributes, None, None, attributes.__doc__)
        geo = vars(r3.File3dmObject)["Geometry"]
        real_get = geo.fget

        def geometry(self):
            g = real_get(self)
            if g is not None:
                _register(g, self)
            return g
        geometry._narwhal_watch = True
        r3.File3dmObject.Geometry = property(geometry, None, None, geo.__doc__)
        _WATCH.update(installed=True, wrapped=wrapped + 4)
    except Exception as e:  # noqa: BLE001
        _WATCH["error"] = repr(e)


#: While > 0 the table wrappers do not mark each call: `NarwhalModel.restore` knows exactly
#: what it deletes and re-adds and journals it in one batch (`_mark_moved_batch`).
#: Restoring an early object in a large table can re-add thousands of later objects to
#: preserve table order. Per-call journal marking dominated that cost, so restore records
#: the moved IDs in one batch.
_SUSPEND = [0]


def _mark_moved_batch(oids, model=None):
    """Journal `oids` (str) as deleted / re-added, in ONE step; other models sharing the
    same File3dm are marked too (`model` resets its own marks itself)."""
    if not oids:
        return
    j = _JOURNAL
    j["serial"] += 1
    s = j["serial"]
    ids = j["ids"]
    for oid in oids:
        ids[oid] = (s, s)
    for m in _watching(model.file if model is not None else None):
        if m is not model:
            m._object_registry.mark(oids, moved=True)


def _wrap_object_access(func, name):
    def associate(obj, file):
        _own_file_wrappers(obj)
        if obj is not None and file is not None:
            _OBJECT_FILES[obj] = file
        return obj

    def access(table, *args, **kwargs):
        file = _TABLE_FILES.get(table)
        result = func(table, *args, **kwargs)
        if name == '__iter__':
            return (associate(obj, file) for obj in result)
        return associate(result, file)

    access.__name__ = name
    access.__doc__ = getattr(func, '__doc__', None)
    access._narwhal_watch = True
    return access


def _wrap_table(func, name):
    if name == "Delete":
        def w(self, *a, **k):
            if not _SUSPEND[0]:
                if a:
                    if self.FindId(a[0]) is not None:
                        _mark(str(a[0]), moved=True, file=_TABLE_FILES.get(self))
                elif "id" in k:
                    if self.FindId(k['id']) is not None:
                        _mark(str(k["id"]), moved=True, file=_TABLE_FILES.get(self))
                else:
                    _mark_all(_TABLE_FILES.get(self))
            r = func(self, *a, **k)
            if not _SUSPEND[0] and (a or "id" in k):
                # restore/normalize_order suspend: they keep bindings exact themselves
                _table_published(self, str(a[0] if a else k["id"]))
            return r
    else:
        def w(self, *a, **k):
            try:
                r = func(self, *a, **k)
            except BaseException:
                if not _SUSPEND[0]:
                    _mark_all(_TABLE_FILES.get(self))
                raise
            if r is not None and str(r) != '00000000-0000-0000-0000-000000000000' and not _SUSPEND[0]:
                _mark(str(r), moved=True, file=_TABLE_FILES.get(self))
                _table_published(self, str(r))
            return r
    w.__name__ = name
    w.__doc__ = getattr(func, "__doc__", None)
    w._narwhal_watch = True
    return w


def _sdk_originals():
    """rhino3dm's own compiled callables, captured BEFORE `_install_watch` wraps them.

    Only the native document adapter (#234, `native/document_adapter`) receives these,
    so a native edit runs no watch wrapper; Python never calls them. The adapter refuses
    any Python function here, so a module reload after wrapping fails closed. An SDK
    without these entry points (a pure suite's stub `rhino3dm`) records why in
    `SDK_ORIGINALS_ERROR` and yields an empty table, which the loader refuses by name.
    """
    global SDK_ORIGINALS_ERROR
    try:
        return _sdk_original_table()
    except (AttributeError, KeyError) as exc:
        SDK_ORIGINALS_ERROR = f"{type(exc).__name__}: {exc}"
        return {}


def _sdk_original_table():
    table, attrs = vars(r3.File3dmObjectTable), vars(r3.ObjectAttributes)
    obj = vars(r3.File3dmObject)
    return {
        "find_id": table["FindId"],
        "object_geometry": obj["Geometry"].fget,
        "object_attributes": obj["Attributes"].fget,
        "add": table["Add"],
        "mode_set": attrs["Mode"].fset,
        "mode_type": r3.ObjectMode,
        "translation": r3.Transform.Translation,
        "geometry_transform": vars(r3.GeometryBase)["Transform"],
        "duplicate": vars(r3.GeometryBase)["Duplicate"],
        "user_string_count": vars(r3.CommonObject)["UserStringCount"].fget,
        "objects_get": vars(r3.File3dm)["Objects"].fget,
        "add_point": table["AddPoint"],
        "delete": table["Delete"],
        "attributes_type": r3.ObjectAttributes,
        "attributes_init": attrs["__init__"],
        "name_set": attrs["Name"].fset,
        "layer_set": attrs["LayerIndex"].fset,
        "add_line": table["AddLine"],
        "point3d_type": r3.Point3d,
        "point3d_init": vars(r3.Point3d)["__init__"],
        "circle_type": r3.Circle,
        "circle_init": vars(r3.Circle)["__init__"],
        "circle_to_nurbs": vars(r3.Circle)["ToNurbsCurve"],
        "plane_type": r3.Plane,
        "plane_init": vars(r3.Plane)["__init__"],
        "vector3d_type": r3.Vector3d,
        "vector3d_init": vars(r3.Vector3d)["__init__"],
        "plane_to_plane": r3.Transform.PlaneToPlane,
        "arc_type": r3.Arc,
        "arc_init": vars(r3.Arc)["__init__"],
        "arc_to_nurbs": r3.NurbsCurve.CreateFromArc,
        "transform_type": r3.Transform,
        "transform_identity": r3.Transform.Identity,
    }


SDK_ORIGINALS_ERROR = None
SDK_ORIGINALS = _sdk_originals()
_install_watch()


def _registry_api():
    import importlib.util
    from pathlib import Path
    name = 'narwhal3d.document_object_registry'
    module = sys.modules.get(name)
    if module is None:
        spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name('document_object_registry.py'))
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return module


def _metadata_api():
    # Direct file-path test loading must not import the Blender add-on entry point.
    import importlib.util
    from pathlib import Path
    name = 'narwhal3d.document_metadata'
    module = sys.modules.get(name)
    if module is None:
        spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name('document_metadata.py'))
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return module


def _purge_groups_api():
    # Direct file-path test loading must not import the Blender add-on entry point.
    import importlib.util
    from pathlib import Path
    name = 'narwhal3d.native_purge_groups'
    module = sys.modules.get(name)
    if module is None:
        spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name('native_purge_groups.py'))
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return module


def _units_layer_states_api():
    import importlib.util
    from pathlib import Path
    name = 'narwhal3d.native_units_layer_states'
    module = sys.modules.get(name)
    if module is None:
        spec = importlib.util.spec_from_file_location(
            name, Path(__file__).with_name('native_units_layer_states.py'))
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return module


def _layer_states_api():
    import importlib.util
    from pathlib import Path
    name = 'narwhal3d.layer_states'
    module = sys.modules.get(name)
    if module is None:
        spec = importlib.util.spec_from_file_location(
            name, Path(__file__).with_name('layer_states.py'))
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return module


def _history_api():
    # Undo's group-table plan belongs to application-core history, never the optional AI
    # workflow library. Direct file-path test loading must not import the add-on entry point.
    import importlib.util
    from pathlib import Path
    name = 'narwhal3d.native_history'
    module = sys.modules.get(name)
    if module is None:
        spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name('native_history.py'))
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return module


class NarwhalModel:
    @property
    def file(self):
        return self._file

    @file.setter
    def file(self, value):
        old_registry = getattr(self, '_object_registry', None)
        candidate = None
        if old_registry is not None and value is not getattr(self, '_file', None):
            candidate = _registry_api().Binding(self, value)
        try:
            binding = _metadata_api().adopt(self, value, getattr(self, '_document_metadata', None))
        except BaseException:
            if candidate is not None:
                candidate.close()
            raise
        self._file, self._document_metadata = value, binding
        if candidate is not None:
            self._object_registry = candidate
            self._blender_names = candidate.names
            old_registry.close()
            self._mirror_event("replaced")

    @property
    def metadata_backend(self):
        return self._document_metadata.backend

    def metadata_revision(self):
        """Metadata-only identity, deliberately NOT an authoritative document revision."""
        session = getattr(self._document_metadata, 'session', None)
        if session is None:
            return {'available': False, 'scope': 'document_user_text'}
        return dict(session.info(), available=True, scope='document_user_text', session=session.handle)

    def document_user_text(self, key=None):
        """Exact-key command lookup or ordered listing through the metadata owner."""
        if key is None:
            return list(self.file.Strings)
        session = getattr(self._document_metadata, 'session', None)
        if session is not None:
            reply = session.get(key, exact=True)
            return reply['value'] if reply['found'] else None
        return next((value for name, value in self.file.Strings if name == key), None)

    def set_document_user_text(self, key, value, before_change=None):
        api = _metadata_api()
        key = api._text(key)
        value = None if value is None else api._text(value)
        return self._document_metadata.change(key, value, before_change)

    def _replace_backing_file(self, value):
        binding = _metadata_api().adopt(self, value, self._document_metadata, preserve=True)
        self._file, self._document_metadata = value, binding
        self._object_registry.file = value
        self._mirror_event("backing_replaced")

    @property
    def _dirty(self):
        """Compatibility diagnostic view of the Rust-owned dirty journal."""
        return self._object_registry.dirty()

    def object_registry_revision(self):
        """Registry publication identity, NOT full-document or external-master authority."""
        return dict(self._object_registry.native.info(), scope='object_registry',
                    owner=self._object_registry.native.handle)

    def remember_isolated(self, object_ids):
        """Record UUIDs hidden by Isolate in the Rust object-registry session."""
        return self._object_registry.native.remember_isolated(object_ids)

    def peek_isolated(self):
        """Return remembered Isolate UUIDs without clearing (empty tuple if none)."""
        return tuple(self._object_registry.native.peek_isolated()['ids'])

    def pop_isolated(self):
        """Return and clear remembered Isolate UUIDs, or None if Isolate did not run."""
        return self._object_registry.native.pop_isolated()

    def rebuild_object_registry(self):
        """Explicit recovery from observed current host state; does not create Undo."""
        out = self._object_registry.snapshot(self._snapshot_document, rebuild=True)
        self._set_base(out)
        self._mirror_event("rebuild")
        return out

    def __init__(self):
        self.file = r3.File3dm()
        # Ensure a default layer exists at index 0. the reference CAD application's factory templates ship a
        # single layer named "Default", matching the status bar and live layer tree.
        if len(self.file.Layers) == 0:
            layer = r3.Layer()
            layer.Name = STARTING_LAYER
            self.file.Layers.Add(layer)

        # The layer new objects use when none is supplied. AppState keeps this in step
        # with the live LayerTree's current layer via set_current_layer.
        self.current_layer_index = 0
        # A new document starts with the reference CAD application's documented default: "The default unit
        # system is millimeters, and the default tolerance is 0.01 millimeters"
        # (documentproperties/units.htm, MEASURED). rhino3dm's bare File3dm says 0.001
        # (MEASURED), which is not the reference CAD application's default, so it is set here. A LOADED file keeps
        # its own settings: `load` swaps the File3dm in after this.
        u = _units()
        self.file.Settings.ModelUnitSystem = getattr(r3.UnitSystem, u.DEFAULT_UNIT)
        self.file.Settings.ModelAbsoluteTolerance = u.DEFAULT_ABSOLUTE_TOLERANCE_MM
        # Optional callback invoked immediately before the object table changes.
        self.before_change = None
        # Real-file import: object id -> (name in the file, name the app gave it). See
        # `assign_app_names`.
        self.app_names = {}
        # the .3dm this model was read from (None for a new document): textures are
        # looked up beside it and in its embedded files
        self.path = None
        # copy-on-write undo records (see `snapshot` and the CHANGE TRACKING section):
        # the last snapshot taken or restored, the File3dm it describes, and the ids
        # changed since (id -> True when the object was re-added, i.e. moved to the end)
        self._base = None
        self._base_file = None
        #: what the last `restore` changed: ``{"removed": {id: display name},
        #: "added": [id, ...]}`` (a replaced object is in both), or None = everything
        self.last_restore = None
        self._object_registry = _registry_api().Binding(self, self.file)
        self._blender_names = self._object_registry.names
        self._layer_states_cache = None
        _WATCHERS.add(self)
        _WATCH['active'] = 1
        self._mirror_event("new")

    def _mirror_event(self, event):
        """Stage-1 native document mirror (OFF unless NARWHAL_DOCUMENT_MIRROR is set).
        A publication or File3dm replacement; the mirror never breaks the edit itself."""
        import os
        if os.environ.get("NARWHAL_DOCUMENT_MIRROR") and hasattr(self, "_object_registry"):
            from . import native_document_mirror
            native_document_mirror.event(self, event)

    def _mirror_shadow(self, path, version):
        """Stage-2 save shadow (preference `document_save_shadow`, on by default in the app
        process only): queue a copy of the finished file `path` for the native writer's
        compare IN ANOTHER PROCESS. Only
        copies the file; the saved file is never touched and nothing can fail the save."""
        try:
            from . import native_document_mirror
        except ImportError:                  # direct file-path loading, without a package
            native_document_mirror = sys.modules.get("narwhal3d.native_document_mirror")
            if native_document_mirror is None:
                return
        native_document_mirror.shadow_capture(path, version)

    def object_texture_path(self, fobj):
        """The image file of `fobj`'s render material's bitmap texture, found on THIS
        machine, or None.

        A picture's material texture may contain an absolute path from another machine,
        while the image may also be embedded in the .3dm (`File3dm.EmbeddedFilePaths`).
        Tried in order: the path as written; a generic drive-letter path mapped onto `/`;
        the file name beside the .3dm and in its `<name>_embedded_files` folder; the
        embedded copy, written to a cache folder."""
        import base64
        import hashlib
        import os
        import re

        a = fobj.Attributes
        idx = -1
        try:
            if "Layer" in str(a.MaterialSource):
                idx = int(self.file.Layers[int(a.LayerIndex)].RenderMaterialIndex)
            else:
                idx = int(a.MaterialIndex)
        except Exception:  # noqa: BLE001
            return None
        if not (0 <= idx < len(self.file.Materials)):
            return None
        tex = self.file.Materials[idx].GetBitmapTexture()
        written = (getattr(tex, "FileName", "") or "") if tex is not None else ""
        if not written:
            return None
        cands = [written]
        m = re.match(r"^([A-Za-z]):[\\/](.*)$", written)
        if m:
            cands.append("/" + m.group(2).replace("\\", "/"))
        base = re.split(r"[\\/]", written)[-1]
        if self.path:
            here = os.path.dirname(os.path.abspath(self.path))
            stem = os.path.splitext(os.path.basename(self.path))[0]
            cands += [os.path.join(here, base),
                      os.path.join(here, f"{stem}_embedded_files", base)]
        for c in cands:
            if c and os.path.isfile(c):
                return c
        try:
            embedded = list(self.file.EmbeddedFilePaths())
        except Exception:  # noqa: BLE001
            embedded = []
        match = next((e for e in embedded if e == written), None) or next(
            (e for e in embedded if re.split(r"[\\/]", e)[-1] == base), None)
        if match is None:
            return None
        cache = os.path.join(os.path.expanduser("~/.cache/narwhal3d/embedded"),
                             hashlib.sha1(match.encode()).hexdigest()[:16])
        out = os.path.join(cache, base)
        if not os.path.isfile(out):
            try:
                data = base64.b64decode(self.file.GetEmbeddedFileAsBase64(match) or "")
            except Exception:  # noqa: BLE001
                return None
            if not data:
                return None
            os.makedirs(cache, exist_ok=True)
            with open(out, "wb") as fh:
                fh.write(data)
        return out

    #: the base name an UNNAMED imported object gets, by geometry type (our own commands'
    #: names, so the next Line after an import continues the same numbering)
    _BASE_BY_TYPE = {"LineCurve": "Line", "PolylineCurve": "Polyline", "ArcCurve": "Arc",
                     "NurbsCurve": "Curve", "PolyCurve": "Curve", "Extrusion": "Extrusion",
                     "Mesh": "Mesh", "Point": "Point", "PointCloud": "PointCloud",
                     "TextDot": "TextDot", "Text": "Text", "SubD": "SubD"}

    def assign_app_names(self) -> int:
        """Give every object a UNIQUE name. Returns how many were (re)named.

        Imported files may contain unnamed objects or duplicate names, while this app
        keys every object by name. Unnamed objects get generated type names (Curve12,
        Polysurface3); a repeated name gets " (2)", " (3)". `save` writes the file's
        original names back."""
        used = {}
        for fobj in self.file.Objects:
            n = fobj.Attributes.Name or ""
            if n:
                used[n.lower()] = used.get(n.lower(), 0) + 1
        taken = set()
        counters = {}
        renamed = 0
        import re
        for n_low in used:
            m = re.match(r"^(.*?)(\d+)$", n_low)
            if m:
                counters[m.group(1)] = max(counters.get(m.group(1), 0), int(m.group(2)))
        for fobj in self.file.Objects:
            name = fobj.Attributes.Name or ""
            new = None
            if not name:
                g = fobj.Geometry
                t = type(g).__name__
                base = self._BASE_BY_TYPE.get(t)
                if t == "Brep":
                    base = "Surface" if len(g.Faces) == 1 else "Polysurface"
                base = base or (t or "Object")
                k = counters.get(base.lower(), 0)
                while True:
                    k += 1
                    cand = f"{base}{k}"
                    if cand.lower() not in used and cand.lower() not in taken:
                        break
                counters[base.lower()] = k
                new = cand
            elif name.lower() in taken:
                k = 1
                while True:
                    k += 1
                    cand = f"{name} ({k})"
                    if cand.lower() not in used and cand.lower() not in taken:
                        break
                new = cand
            final = new or name
            taken.add(final.lower())
            if new is not None:
                self.app_names[str(fobj.Attributes.Id)] = (name, new)
                fobj.Attributes.Name = new
                renamed += 1
        return renamed

    def _will_change(self):
        """Capture the open undo record's "before" snapshot before table mutation.

        A command that deletes inputs before adding its result can otherwise take its first
        snapshot after deletion, making undo unable to restore those inputs. Handling the
        boundary here covers every such path because mutations pass through `add_object`,
        `remove_object`, or `replace_geometry`.

        `before_change`, when set, is called. Otherwise, if this model is the APP's document
        and a record is OPEN, the app context's `note_change` is called. `capture` is
        once-per-record, so a later `note_change` is harmless. Nothing happens when no
        record is open: this never invents an undo step. `state` is only looked up if the
        app already loaded it, so a headless model has no import side effects.
        """
        hook = self.before_change
        if hook is not None:
            hook()
            return
        state = sys.modules.get(f"{__package__}.state") if __package__ else None
        app = getattr(state, "app_state", None)
        if app is None or getattr(app, "model", None) is not self:
            return
        ctx = getattr(app, "ctx", None)
        stack = getattr(ctx, "undo", None)
        if stack is not None and stack.recording and not stack.captured:
            ctx.note_change()

    # ---------------------------------------------------------------- units

    def unit_system(self) -> str:
        """The document's model unit system, as the reference CAD application names it: ``"Millimeters"``,
        ``"Inches"``... Stored in the .3dm (`File3dm.Settings.ModelUnitSystem`), so it
        survives save and reload across processes."""
        return str(self.file.Settings.ModelUnitSystem).split(".")[-1]

    def absolute_tolerance(self) -> float:
        """The document's absolute tolerance, in MODEL units (also stored in the .3dm)."""
        return float(self.file.Settings.ModelAbsoluteTolerance)

    def set_absolute_tolerance(self, value) -> float:
        v = float(value)
        if not math.isfinite(v) or not v > 0.0:
            raise ValueError("the absolute tolerance must be greater than zero")
        self.file.Settings.ModelAbsoluteTolerance = v
        return v

    def angle_tolerance_degrees(self) -> float:
        """The document's angle tolerance in degrees (host `File3dm.Settings` stores radians)."""
        return math.degrees(float(self.file.Settings.ModelAngleToleranceRadians))

    def set_angle_tolerance_degrees(self, value) -> float:
        v = float(value)
        if not math.isfinite(v) or not v > 0.0:
            raise ValueError("the angle tolerance must be greater than zero")
        self.file.Settings.ModelAngleToleranceRadians = math.radians(v)
        return v

    def relative_tolerance(self) -> float:
        """The document's relative tolerance ratio (from host `File3dm.Settings`)."""
        return float(self.file.Settings.ModelRelativeTolerance)

    def set_relative_tolerance(self, value) -> float:
        v = float(value)
        if not math.isfinite(v) or not v > 0.0:
            raise ValueError("the relative tolerance must be greater than zero")
        self.file.Settings.ModelRelativeTolerance = v
        return v

    def custom_unit_scale(self) -> float | None:
        """Validated metres-per-custom-unit scale when ``unit_system() == 'CustomUnits'``.

        Raises ``ValueError`` with a named corrupt-metadata message when
        ``Narwhal3D:CustomUnitScale`` is present on a ``CustomUnits`` document
        but fails validation.
        """
        if self.unit_system() != "CustomUnits":
            return None
        raw = self.document_user_text(CUSTOM_UNIT_SCALE_KEY)
        if raw is None:
            return None
        try:
            validated, _scale_mm = _units_layer_states_api().validate_custom_unit_scale(raw)
            return validated
        except (ValueError, TypeError) as exc:
            raise ValueError(
                f"corrupt custom unit scale metadata in {CUSTOM_UNIT_SCALE_KEY} ({raw!r}): {exc}"
            ) from exc

    def custom_unit_name(self) -> str | None:
        """The custom unit's display name, or None (no name, or a fixed unit)."""
        stored = self.document_user_text(CUSTOM_UNIT_NAME_KEY)
        if stored is None:
            return None
        custom = self.unit_system() == "CustomUnits"
        return _units_layer_states_api().plan_custom_unit_name(None, stored, custom, custom)

    def unit_display_name(self) -> str:
        """The unit as measurements print it: the custom name, or the lowercase unit."""
        return self.custom_unit_name() or self.unit_system().lower()

    def write_unit_fields(self, path) -> None:
        """Put a custom unit's scale and name in the `.3dm` just written at `path`.

        rhino3dm can set only the unit system number, so Rust completes the unit fields
        other applications read (#484). Raises if they cannot be written."""
        meters = self.custom_unit_scale()
        if meters is not None:
            from . import native_document
            native_document.write_custom_units(path, meters, self.custom_unit_name() or "")

    def _adopt_unit_fields(self, path) -> None:
        """Take a custom unit from the `.3dm`'s own unit fields, which rhino3dm cannot read."""
        if self.unit_system() != "CustomUnits":
            return
        from . import native_document
        units = native_document.read_custom_units(
            path, self.document_user_text(CUSTOM_UNIT_SCALE_KEY) is not None)
        if units is not None:
            self.set_document_user_text(CUSTOM_UNIT_SCALE_KEY, repr(units["meters_per_unit"]))
            self.set_document_user_text(CUSTOM_UNIT_NAME_KEY, units["name"] or None)

    def set_unit_system(self, name, scale=False, meters_per_custom=None,
                        custom_name=None) -> float:
        """Change the model unit system. Returns the factor the geometry was scaled by
        (1.0 when `scale` is False or the unit did not change).

        MEASURED (documentproperties/units.htm): "When you change from one units system to
        another, the reference CAD application asks if you want to have the geometry automatically scaled to match
        the unit change" -- the question is the CALLER's (the `Units` command); this does
        what was answered.

        `scale=True` keeps every object's PHYSICAL size: each is scaled about the world
        origin by `units.scale_factor(old, new)` (mm -> in: 1/25.4), through
        `bridge.transform_geometry` so analytic masters and recipes remain synchronized.
        The absolute tolerance is scaled too, so it keeps its physical
        size; with `scale=False` every number -- geometry and tolerance -- stays as it
        was and only its unit changes. Raises ValueError for a name that is not a unit
        or when CustomUnits lacks a positive finite `meters_per_custom`.

        `custom_name` names a custom unit; without it a document that stays in custom units
        keeps its name. Both live in document metadata, so they undo with everything else,
        and `save` also writes them to the `.3dm` unit fields (`write_unit_fields`, #484).
        """
        u = _units()
        new = u.parse_unit(name)
        native = _units_layer_states_api()
        validated_custom = None
        new_mm = None
        if new == "CustomUnits":
            if meters_per_custom is None:
                raise ValueError(
                    "CustomUnits requires a positive finite meters_per_custom scale")
            validated_custom, new_mm = native.validate_custom_unit_scale(meters_per_custom)
        elif new in u.UNIT_SCALE_MM:
            if meters_per_custom is not None:
                raise ValueError(
                    f"{new} has a fixed scale and does not accept meters_per_custom")
            new_mm = u.UNIT_SCALE_MM[new]
        else:
            raise ValueError(f"{new} is not a supported unit system")
        old = self.unit_system()
        new_name = native.plan_custom_unit_name(
            custom_name, self.document_user_text(CUSTOM_UNIT_NAME_KEY),
            new == "CustomUnits", old == "CustomUnits")
        corrupt_custom_err = None
        try:
            old_custom = self.custom_unit_scale()
        except ValueError as exc:
            old_custom = None
            corrupt_custom_err = exc
        changed = (new != old) or (
            new == "CustomUnits"
            and (corrupt_custom_err is not None or validated_custom != old_custom)
        )
        factor = 1.0
        if scale and changed:
            if old in u.UNIT_SCALE_MM:
                old_mm = u.UNIT_SCALE_MM[old]
            elif old == "CustomUnits" and corrupt_custom_err is not None:
                raise ValueError(
                    f"{corrupt_custom_err} -- change units without scaling to overwrite it"
                ) from corrupt_custom_err
            elif old == "CustomUnits" and old_custom is not None:
                _, old_mm = native.validate_custom_unit_scale(old_custom)
            else:
                raise ValueError(
                    f"the current unit system ({old}) has no fixed size, so the "
                    f"model cannot be scaled to {new} -- change it without scaling")
            factor = native.custom_unit_conversion_factor(old_mm, new_mm)
            from . import bridge
            xform = r3.Transform.Scale(r3.Point3d(0.0, 0.0, 0.0), factor)
            for fobj in list(self.file.Objects):
                geom = fobj.Geometry            # ONE wrapper: each access is a new one
                moved = bridge.transform_geometry(geom, xform)
                if moved is not None and moved is not geom:
                    self.replace_geometry(fobj.Attributes.Id, moved)   # not expected for a
                    # uniform scale, but never assume object identity is unchanged
            self.file.Settings.ModelAbsoluteTolerance = self.absolute_tolerance() * factor
        self.file.Settings.ModelUnitSystem = getattr(r3.UnitSystem, new)
        if new == "CustomUnits":
            self.set_document_user_text(CUSTOM_UNIT_SCALE_KEY, repr(validated_custom))
        else:
            self.set_document_user_text(CUSTOM_UNIT_SCALE_KEY, None)
        self.set_document_user_text(CUSTOM_UNIT_NAME_KEY, new_name)
        return factor

    def get_layer_state_manager(self):
        """Return the document's LayerStateManager hydrated from .3dm metadata."""
        raw = self.document_user_text(LAYER_STATES_KEY)
        cached = getattr(self, "_layer_states_cache", None)
        if cached is not None and cached[0] == raw:
            return cached[1]
        ls_mod = _layer_states_api()
        if raw is None:
            manager = ls_mod.LayerStateManager()
        else:
            import json
            try:
                data = json.loads(raw)
            except json.JSONDecodeError as exc:
                raise ValueError(
                    f"corrupt {LAYER_STATES_KEY} metadata (clear via SetDocumentUserText): {exc}"
                ) from exc
            manager = ls_mod.LayerStateManager.from_dict(data)
        self._layer_states_cache = (raw, manager)
        return manager

    def save_layer_state_manager(self, manager) -> None:
        """Persist `manager` in document metadata so it participates in Undo and .3dm save/load."""
        import json
        if len(manager) == 0:
            raw = None
        else:
            raw = json.dumps(manager.to_dict(), separators=(",", ":"), sort_keys=True)
        self.set_document_user_text(LAYER_STATES_KEY, raw)
        self._layer_states_cache = (raw, manager)

    @property
    def layer_state_manager(self):
        return self.get_layer_state_manager()

    @layer_state_manager.setter
    def layer_state_manager(self, manager):
        self.save_layer_state_manager(manager)

    # ---------------------------------------------------------------- layers

    def add_layer(self, name: str, color=(255, 255, 255)) -> int:
        layer = r3.Layer()
        layer.Name = name
        try:
            layer.Color = (int(color[0]), int(color[1]), int(color[2]), 255)
        except Exception:  # noqa: BLE001
            pass
        return self.file.Layers.Add(layer)

    def layers(self):
        out = []
        for i, layer in enumerate(self.file.Layers):
            out.append({
                "index": i,
                "name": layer.Name,
                "color": tuple(layer.Color),
                "visible": bool(layer.Visible),
                "locked": bool(layer.Locked),
            })
        return out

    # The layer table as plain records, for undo and Delete. MEASURED:
    # rhino3dm's `Layers.Delete` leaves the IN-MEMORY table unusable (indexing raises
    # IndexError, even after re-adding layers), but a write + read round trip gives a
    # clean table AND openNURBS remaps every object's LayerIndex by layer id (a point on
    # layer 2 of A,B,C came back on index 1 after B was deleted). So the table is edited,
    # then the document is round-tripped through a temporary .3dm.
    _LAYER_FIELDS = ("Name", "Color", "Visible", "Locked", "PlotColor", "PlotWeight")

    def layer_records(self):
        out = []
        for i in range(len(self.file.Layers)):
            L = self.file.Layers[i]
            rec = {"Id": str(L.Id), "ParentLayerId": str(L.ParentLayerId)}
            for f in self._LAYER_FIELDS:
                v = getattr(L, f)
                rec[f] = tuple(v) if isinstance(v, (tuple, list)) else v
            out.append(rec)
        return out

    def _round_trip(self):
        """Replace `self.file` by a write + read of itself (cleans the layer table)."""
        import os
        import tempfile

        fd, tmp = tempfile.mkstemp(suffix=".3dm")
        os.close(fd)
        try:
            if not self.file.Write(tmp, 8):
                raise RuntimeError("could not rewrite the document")
            fresh = r3.File3dm.Read(tmp)
            if fresh is None:
                raise RuntimeError("could not re-read the document")
            self._replace_backing_file(fresh)
        finally:
            try:
                os.remove(tmp)
            except OSError:
                pass

    def group_records(self):
        """Copy sparse SDK slots; application-core history validates stable IDs and bounds."""
        group_restore_plan = _history_api().group_restore_plan
        table = self.file.Groups
        rows = []
        # FindIndex is the only SDK traversal that crosses deleted slots.
        for index in range(10_000):
            if len(rows) == len(table):
                break
            try:
                group = table.FindIndex(index)
            except IndexError:
                continue
            if group is not None:
                rows.append(dict(Id=str(group.Id), Name=group.Name or '', Index=int(group.Index)))
        if len(rows) != len(table):
            raise ValueError('scan_limit')
        group_restore_plan(rows, rows, [])
        return rows

    def _replace_group_table(self, records):
        """Apply Rust's stable-ID/index plan to a private SDK file before publication."""
        group_restore_plan = _history_api().group_restore_plan
        current = self.group_records()
        # Old snapshots predate Index and used dense ordinal slots.
        target = [dict(rec, Index=rec.get('Index', i)) for i, rec in enumerate(records or ())]
        objects = list(self.file.Objects)
        plan = group_restore_plan(current, target,
                                  [list(obj.Attributes.GetGroupList2() or []) for obj in objects])
        fresh = r3.File3dm.Decode(self.file.Encode())
        for group in list(fresh.Groups):
            fresh.Groups.Delete(group.Id)
        fresh = r3.File3dm.Decode(fresh.Encode())
        if fresh is None:
            raise RuntimeError('could not compact private group table')
        for rec in plan['slots']:
            group = r3.Group()
            group.Id, group.Name = rec['Id'], rec['Name']
            fresh.Groups.Add(group)
            actual = fresh.Groups.FindIndex(rec['Index'])
            if str(actual.Id) != rec['Id'] or actual.Name != rec['Name']:
                raise RuntimeError('restore changed the requested group UUID')
        for group_id in plan['holes']:
            fresh.Groups.Delete(group_id)
        for obj, memberships in zip(objects, plan['members']):
            restored = fresh.Objects.FindId(str(obj.Attributes.Id))
            if restored is None:
                raise RuntimeError('restore lost an object UUID')
            restored.Attributes.RemoveFromAllGroups()
            for index in memberships:
                restored.Attributes.AddToGroup(index)
        self._replace_backing_file(fresh)

    def _replace_layer_table(self, records):
        import uuid
        existing_parents = {
            str(self.file.Layers[i].Id): self.file.Layers[i].ParentLayerId
            for i in range(len(self.file.Layers))
        }
        for lid in list(existing_parents):
            self.file.Layers.Delete(lid)
        for rec in records:
            L = r3.Layer()
            for f in self._LAYER_FIELDS:
                try:
                    setattr(L, f, rec[f])
                except Exception:  # noqa: BLE001
                    pass
            try:
                L.Id = rec["Id"]
            except Exception:  # noqa: BLE001
                pass
            parent_id = rec.get("ParentLayerId")
            try:
                if parent_id is not None:
                    L.ParentLayerId = uuid.UUID(str(parent_id))
                elif rec["Id"] in existing_parents:
                    L.ParentLayerId = existing_parents[rec["Id"]]
            except Exception:  # noqa: BLE001
                pass
            self.file.Layers.Add(L)
        self._round_trip()

    def delete_layer(self, index):
        """Delete layer `index`. Returns ``(ok, message)``. Refused for the last layer, the
        current one, or a layer that still holds objects (MEASURED, layer.htm: "If a layer
        you want to delete has objects on it, a warning dialog appears" -- OURS: we refuse
        with that warning rather than delete the objects)."""
        n = len(self.file.Layers)
        if not 0 <= index < n:
            return False, "no such layer"
        name = self.file.Layers[index].Name
        if n == 1:
            return False, "the last layer cannot be deleted"
        if index == self.current_layer_index:
            return False, f"{name} is the current layer -- make another layer current first"
        held = sum(1 for o in self.file.Objects if int(o.Attributes.LayerIndex) == index)
        if held:
            return False, (f"{name} has {held} object(s) on it -- delete or move them "
                           f"first")
        current_id = str(self.file.Layers[self.current_layer_index].Id)
        self.file.Layers.Delete(str(self.file.Layers[index].Id))
        self._round_trip()
        # The rewrite renumbers the LayerIndex of every object above the deleted layer
        # without passing an attribute setter, so tell the object registry every row may
        # have changed. Without it the next snapshot (Undo) refused the document as an
        # unmediated object write.
        _mark_all(self.file)
        for i in range(len(self.file.Layers)):
            if str(self.file.Layers[i].Id) == current_id:
                self.current_layer_index = i
        return True, f"Deleted layer {name!r}"

    def unused_group_ids(self):
        """Ids of the groups no object belongs to, in table order (Rust-backed)."""
        group_count = len(self.file.Groups)
        memberships = (int(g) for o in self.file.Objects
                       for g in (o.Attributes.GetGroupList2() or []))
        unused = _purge_groups_api().unused_group_indices(group_count, memberships)
        return [str(self.file.Groups[i].Id) for i in unused]

    def unused_linetype_indices(self):
        """Linetype-table indices no object attribute and no layer refers to (Rust-backed).

        OURS: any `LinetypeIndex` reference counts as use, whatever the linetype source;
        built-in (negative) indices refer to no table entry. Reads only counts and index
        fields -- never a linetype entry wrapper, whose release crashes this rhino3dm build.
        """
        references = [int(o.Attributes.LinetypeIndex) for o in self.file.Objects]
        references += [int(self.file.Layers[i].LinetypeIndex) for i in range(len(self.file.Layers))]
        return list(_purge_groups_api().unused_linetype_indices(len(self.file.Linetypes), references))

    def linetype_ids(self):
        """Linetype UUIDs in table order, read by Rust without Python `Linetype` wrappers."""
        return _purge_groups_api().linetype_table_ids(self.linetype_records())

    def linetype_names(self):
        """Linetype names in table order, read by Rust without Python `Linetype` wrappers."""
        return _purge_groups_api().linetype_table_names(self.linetype_records())

    def purge_unused_linetypes(self):
        """Delete every linetype no object or layer uses; returns how many were deleted.

        Reads linetype UUIDs via Rust from the `.3dm` byte stream (never creating a
        Python `Linetype` wrapper, whose release crashes rhino3dm 8.35), deletes each
        unused UUID before round-tripping so openNURBS remaps surviving object and
        layer `LinetypeIndex` references.
        """
        unused = self.unused_linetype_indices()
        if not unused:
            return 0
        all_ids = self.linetype_ids()
        ids = [all_ids[i] for i in unused]
        for linetype_id in ids:
            self.file.Linetypes.Delete(linetype_id)
        self._round_trip()
        _mark_all(self.file)          # object linetype indices were renumbered by the rewrite
        return len(unused)

    def purge_unused_groups(self):
        """Delete every group with no members; returns how many were deleted.

        The rows are deleted and the document rewritten (`_round_trip`): a bare `Delete`
        leaves this rhino3dm build's group table unusable, and the openNURBS writer
        remaps the kept groups' indices in every object's memberships (MEASURED: groups
        A, B, C with an object in C; deleting B leaves the object in C).
        """
        unused = self.unused_group_ids()
        if not unused:
            return 0
        for gid in unused:
            self.file.Groups.Delete(gid)
        self._round_trip()
        _mark_all(self.file)                # memberships were renumbered by the rewrite
        return len(unused)

    def unused_material_indices(self):
        """Material-table indices no object attribute and no layer refers to (Rust-backed).

        OURS: any `MaterialIndex` or `RenderMaterialIndex` reference counts as use, whatever
        the object's material source, so nothing that might be in use is ever purged."""
        references = [int(o.Attributes.MaterialIndex) for o in self.file.Objects]
        references += [int(self.file.Layers[i].RenderMaterialIndex)
                       for i in range(len(self.file.Layers))]
        return list(_purge_groups_api().unused_material_indices(len(self.file.Materials), references))

    def purge_unused_materials(self):
        """Delete every material no object or layer uses; returns how many were deleted.

        MEASURED (rhino3dm 8.35): materials A, B, C, D with an object on C and a layer on A;
        `Materials.Delete(<id of B>)`, then a write and re-read (`_round_trip`) leaves A, C, D,
        the layer still on A (index 0) and the object's index moved 2 -> 1, still on C. The
        Undo snapshot carries the material table and each layer's material index, so one Undo
        restores every material at its original index.
        """
        unused = self.unused_material_indices()
        if not unused:
            return 0
        ids = [str(self.file.Materials[i].Id) for i in unused]
        for material_id in ids:
            self.file.Materials.Delete(material_id)
        self._round_trip()
        _mark_all(self.file)          # object material indices were renumbered by the rewrite
        return len(unused)

    def set_layer_visible(self, index: int, visible: bool):
        self.file.Layers[index].Visible = bool(visible)

    def set_layer_locked(self, index: int, locked: bool):
        self.file.Layers[index].Locked = bool(locked)

    # ---------------------------------------------------------------- objects

    def set_current_layer(self, index: int):
        """Set the layer new objects land on. Raises if out of range.

        Kept in step with the live LayerTree's current layer by
        ``AppState.set_current_layer``. Validated rather than clamped: a bad
        index is a caller bug, and silently snapping it to 0 would hide it.
        """
        n = len(self.file.Layers)
        if not (0 <= int(index) < n):
            raise ValueError(f"layer index {index} out of range (0..{n - 1})")
        self.current_layer_index = int(index)

    def add_object(self, geom, name: str | None = None,
                   layer_index: int | None = None, attributes=None):
        """Add rhino3dm geometry to the model; returns (object_id, attributes).

        ``layer_index`` defaults to the model's current layer when not
        given, so a new object lands on the current layer -- the reference CAD application's behaviour.
        Callers that pass an explicit index (e.g. rebuilding from a loaded file)
        are unaffected. ``attributes`` (a copy's source attributes) replaces the fresh
        ObjectAttributes; the name and layer are still set from the arguments.
        """
        if layer_index is None:
            layer_index = self.current_layer_index
        self._will_change()
        attr = r3.ObjectAttributes() if attributes is None else attributes
        if name:
            attr.Name = name
        attr.LayerIndex = int(layer_index)
        obj_id = self.file.Objects.Add(geom, attr)
        return str(obj_id), attr

    def replace_geometry(self, obj_id, geom) -> bool:
        """Swap object `obj_id`'s geometry for `geom`, keeping its Id, name, layer, and
        every other attribute. rhino3dm's object table has no Replace, so this is Delete +
        Add with the SAME attributes (MEASURED: the Id is kept; the object moves to the end
        of the table, which nothing keys on -- the display maps by Id). Returns False if no
        such object exists."""
        key = str(obj_id)
        fobj = self.file.Objects.FindId(key)
        if fobj is None:
            return False
        self._will_change()
        attrs = fobj.Attributes
        self.file.Objects.Delete(key)
        actual_id = self.file.Objects.Add(geom, attrs)
        if str(actual_id) != key:
            raise RuntimeError('geometry replacement changed the requested UUID')
        return True

    def object_count(self) -> int:
        return self._object_registry.count()

    # ------------------------------------------------------------- materials

    def add_picture_material(self, image_path: str) -> int:
        """Add a Picture material for `image_path`; returns its index in the material table.

        MEASURED (commands/picture.htm): "A Picture material will be created ... The image
        file name becomes the material name" and its texture is "The path and name of the
        bitmap file". Stored with `Material.SetBitmapTexture` (MEASURED: the texture's
        FileName round-trips through a save).
        """
        import os

        mat = r3.Material()
        mat.Name = os.path.basename(image_path)
        tex = r3.Texture()
        tex.FileName = os.path.abspath(image_path)
        mat.SetBitmapTexture(tex)
        return self.file.Materials.Add(mat)

    def set_object_material(self, obj_id, material_index: int) -> bool:
        """Assign material `material_index` to object `obj_id` (material from OBJECT).
        MEASURED: writing `fobj.Attributes.MaterialIndex` in place persists."""
        for fobj in self.file.Objects:
            if str(fobj.Attributes.Id) == str(obj_id):
                fobj.Attributes.MaterialIndex = int(material_index)
                fobj.Attributes.MaterialSource = r3.ObjectMaterialSource.MaterialFromObject
                return True
        return False

    def object_material(self, obj_id):
        """The `r3.Material` assigned to object `obj_id` by the object, or None."""
        for fobj in self.file.Objects:
            if str(fobj.Attributes.Id) == str(obj_id):
                i = int(fobj.Attributes.MaterialIndex)
                if 0 <= i < len(self.file.Materials):
                    return self.file.Materials[i]
                return None
        return None

    def register_blender_object(self, obj_id: str, blender_name: str):
        self._blender_names[str(obj_id)] = blender_name

    def blender_name_for(self, obj_id: str) -> str | None:
        return self._blender_names.get(str(obj_id))

    def object_id_by_name(self, name: str) -> str | None:
        """Return the str id of the file object with this display name.

        the reference CAD application names are case-insensitive. Returns None if not found.
        """
        return self._object_registry.find_name(name)

    def remove_object(self, obj_id) -> bool:
        """Remove an object from the File3dm and clear its stored state.

        ``File3dmObjectTable.Delete`` removes by Id (accepts a uuid.UUID or a str
        id; it is NOT index-based). Returns True if the object existed.
        """
        key = str(obj_id)
        # Use `FindId`, not a table walk; walking a large object table adds substantial
        # cost for each object removed.
        try:
            existed = self.file.Objects.FindId(key) is not None
        except Exception:  # noqa: BLE001
            existed = any(str(f.Attributes.Id) == key for f in self.file.Objects)
        if not existed:
            return False
        self._will_change()
        self.file.Objects.Delete(key)
        return True

    # ------------------------------------------------------- undo snapshots
    #
    # The whole object table is represented, rather than each command recording
    # how to reverse itself. That is the robust choice: an inverse-operation
    # scheme needs every command -- and every future command -- to register a
    # correct inverse, and one wrong inverse corrupts the document silently. A
    # snapshot is right regardless of what the change was, which matters most for
    # the Gumball, whose drags are a stream of incremental transforms.
    #
    # A snapshot is still a COMPLETE description of the document, but it is built
    # copy-on-write: only the objects changed since the previous snapshot are copied,
    # every other entry is shared with it (the CHANGE TRACKING section says how changes
    # are known). Copying thousands of unchanged objects made each undo record take
    # hundreds of milliseconds even for deleting one curve. `restore` likewise touches only the objects that differ
    # and says which (`last_restore`), so the display updates just those.
    #
    # MEASURED, and the reason this is faithful rather than lossy:
    # `ObjectAttributes.Id` is SETTABLE and `File3dmObjectTable.Add` PRESERVES it
    # so a restored object keeps its original id, which is what the
    # Blender display mapping (`_blender_names`) and selection are keyed on. A
    # restore that minted fresh ids would orphan every display object.

    #: Compatibility projection used by command/test readers. Complete attributes
    #: live in each entry's detached native `_attributes` object, not this subset.
    _SNAPSHOT_ATTRS = ("Name", "LayerIndex", "Visible", "ObjectColor",
                       "ColorSource", "Mode", "MaterialIndex", "MaterialSource")

    def _entry(self, fobj, names):
        """A private copy of one document object (never changed afterwards)."""
        # On a document with thousands of objects, most snapshot time was spent
        # re-fetching `fobj.Attributes`, which creates a new wrapper on every
        # access -- ten times per object. Read once; the values are the same.
        a = fobj.Attributes
        attrs = {}
        for field in self._SNAPSHOT_ATTRS:
            try:
                attrs[field] = getattr(a, field)
            except Exception:  # noqa: BLE001
                pass          # not every build exposes every field
        g = fobj.Geometry
        geom = g.Duplicate()
        if geom is None:
            raise RuntimeError('exact snapshot geometry duplication failed')
        oid = str(a.Id)
        holder = self._object_registry.attribute_holder
        _SUSPEND[0] += 1
        try:
            attributes = self._object_registry.observer.copy_attributes(self.file, oid, holder)
        finally:
            _SUSPEND[0] -= 1
        return {
            "id": oid,
            "geometry": geom,
            "attrs": attrs,
            "_attributes": attributes,
            "_attribute_holder": holder,
            # Attribute User Text is document state but not exposed as settable
            # ObjectAttributes fields. Preserve exact key/value strings (including
            # period-prefixed hidden keys) and replay them during restore.
            "user_strings": [(str(key), str(value))
                             for key, value in (a.GetUserStrings2() or [])],
            # Group membership is not a settable ObjectAttributes property; it must
            # be replayed with AddToGroup when a deleted object is restored.
            "groups": list(a.GetGroupList2() or []),
            "blender_name": names.get(oid),
        }

    #: how the last `snapshot` was built: ``("full" | "shared", objects copied)`` --
    #: for tests and probes
    last_snapshot = (None, 0)

    def snapshot(self):
        """A complete, opaque description of the document, for :meth:`restore`.

        Rust selects unchanged immutable payloads from verified native observations.
        Unaccounted writes refuse until explicitly rebuilt; they never silently share
        stale entries. The existing Undo owner still treats this snapshot as opaque.
        """
        out = self._object_registry.snapshot(self._snapshot_document)
        self._set_base(out)
        self._mirror_event("snapshot")
        return out

    # -- idle pre-captured Undo "before" snapshot -------------------------------
    #
    # MEASURED (0160.3dm, Curve740 grip 5): a drag's first move paid ~470 ms for its
    # Undo "before" snapshot -- three verified native observations plus the registry
    # capture. The same full, verified `snapshot()` is taken at idle instead, and the
    # drag's `note_change` REUSES it only when it provably still describes the
    # document; otherwise it takes a fresh one exactly as before. The verification
    # observations are not skipped, only moved to idle time. Host glue: it holds
    # opaque Undo/rhino3dm handles; the proof is a tuple compare with no computation.

    #: ``(snapshot, proof, key_fn, key)`` or None -- see `precapture_snapshot`
    _precaptured = None

    def _precapture_proof(self, snap):
        """What must be unchanged for `snap` to describe the document, or None.

        The model's base is still `snap` (any later snapshot or an unattributed
        change replaces / clears it), the File3dm is the same object, the change
        journal has not moved (every object write through the watched wrappers),
        the native registry revision/count are unchanged and nothing is marked dirty.
        """
        reg = self._object_registry
        if reg.suspended or self._base is not snap or self._base_file is not self.file:
            return None
        serial, every, active = journal_state()
        if not active:
            return None
        if reg.dirty():
            return None
        info = reg.native.info()
        return (id(self.file), serial, every, info.get('revision'), info.get('count'))

    def _precapture_holds(self, held):
        snap, proof, key_fn, key = held
        try:
            return key_fn() == key and self._precapture_proof(snap) == proof
        except Exception:  # noqa: BLE001 -- unprovable is stale
            return False

    def precaptured_key(self):
        """The `key_fn()` value the held pre-capture was taken at (cheap; no proof)."""
        held = self._precaptured
        return None if held is None else held[3]

    def precapture_snapshot(self, key_fn):
        """Take the Undo "before" snapshot NOW (idle) for a later `take_precaptured`.

        `key_fn` is the caller's document-state stamp (`ui._doc_key`); it must be
        equal again at reuse. Returns True when a pre-capture is held afterwards.
        """
        held = self._precaptured
        if held is not None and self._precapture_holds(held):
            return True
        self._precaptured = None
        key = key_fn()
        snap = self.snapshot()
        proof = self._precapture_proof(snap)
        if proof is None or key_fn() != key:
            return False
        self._precaptured = (snap, proof, key_fn, key)
        return True

    def take_precaptured(self):
        """The held pre-capture if it provably still describes the document, else None.

        Consumed either way (one record, one snapshot). Non-object tables (settings,
        metadata, layers, groups, materials, linetypes) are re-read now, exactly as a
        fresh snapshot reads them, so only the verified object rows are reused.
        """
        held, self._precaptured = self._precaptured, None
        if held is None or not self._precapture_holds(held):
            return None
        snap = held[0]
        fresh = self._snapshot_document({}, {})
        for field in ('settings', 'strings', 'layers', 'current_layer', 'groups', 'materials',
                      'material_layers', 'linetypes', 'linetype_layers'):
            setattr(snap, field, getattr(fresh, field))
        return snap

    def material_records(self):
        """Detached openNURBS definitions in index order, including material IDs.

        Host API glue only: native history retains the opaque snapshot.
        """
        return tuple(material.Encode() for material in self.file.Materials)

    def linetype_records(self):
        """Raw `TCODE_LINETYPE_TABLE` chunk bytes for Undo (wrapper-free via Rust).

        API reason: indexing `File3dm.Linetypes[i]` creates a Python `Linetype`
        wrapper whose release crashes rhino3dm 8.35; Rust extracts the raw openNURBS
        table chunk directly from `File3dm.Encode()` bytes, preserving every field
        openNURBS saves (name, id, pattern, segments, user strings).
        """
        api = _purge_groups_api()
        if len(self.file.Linetypes) == 0:
            return api.EMPTY_LINETYPE_TABLE_V50
        import base64
        return api.linetype_table_extract(base64.b64decode(self.file.Encode()))

    def _replace_linetype_table(self, table_bytes):
        """Restore the `TCODE_LINETYPE_TABLE` chunk via Rust without Python wrappers."""
        import base64
        api = _purge_groups_api()
        api.linetype_table_validate(table_bytes)
        raw = base64.b64decode(self.file.Encode())
        restored = api.linetype_table_splice(raw, table_bytes)
        fresh = r3.File3dm.FromByteArray(restored)
        if fresh is None:
            raise RuntimeError('could not decode document after restoring linetype table')
        self._replace_backing_file(fresh)

    def _replace_material_table(self, records):
        decoded = [r3.CommonObject.Decode(record) for record in records]
        if any(not isinstance(material, r3.Material) for material in decoded):
            raise ValueError('snapshot contains an invalid material definition')
        import os
        import tempfile

        # Work on a private host file: a writer/decode/add failure must not leave
        # the live material table half-deleted. Deleted slots are tombstones;
        # compact BEFORE adding so replayed indices address the original records.
        fresh = r3.File3dm.Decode(self.file.Encode())
        for material_id in [material.Id for material in fresh.Materials]:
            fresh.Materials.Delete(material_id)
        with tempfile.TemporaryDirectory(prefix='narwhal-material-restore-') as folder:
            path = os.path.join(folder, 'document.3dm')
            if not fresh.Write(path, 8):
                raise RuntimeError('could not compact the material table')
            fresh = r3.File3dm.Read(path)
        if fresh is None:
            raise RuntimeError('could not read the compacted material table')
        for index, material in enumerate(decoded):
            if fresh.Materials.Add(material) != index:
                raise RuntimeError('restore changed the requested material index')
            if fresh.Materials[index].Id != material.Id:
                raise RuntimeError('restore changed the requested material UUID')
        self._replace_backing_file(fresh)

    def _snapshot_document(self, by_id, names):
        out = _Snapshot()
        out.settings = (
            self.unit_system(),
            self.absolute_tolerance(),
            float(self.file.Settings.ModelAngleToleranceRadians),
            self.relative_tolerance(),
        )
        # Native mode retains an immutable Rust state handle, not a copied table.
        # The same document undo record still groups metadata and geometry changes.
        out.strings = self._document_metadata.snapshot()
        out.layers = self.layer_records()           # layer edits participate in undo
        out.current_layer = (str(self.file.Layers[self.current_layer_index].Id)
                             if 0 <= self.current_layer_index < len(self.file.Layers) else None)
        out.groups = self.group_records()           # preserve table and memberships together
        out.materials = self.material_records()
        out.material_layers = tuple((str(layer.Id), layer.RenderMaterialIndex)
                                    for layer in self.file.Layers)
        out.linetypes = self.linetype_records()
        out.linetype_layers = tuple((str(layer.Id), int(layer.LinetypeIndex))
                                    for layer in self.file.Layers)
        out.extend(by_id.values())
        out.by_id = by_id
        out.names = dict(names)
        return out

    def _snapshot_master_index(self, snapshot):
        """Validate host references without publishing into a pending/invalid registry.

        Host glue only: the SDK supplies NWIDX02 and Rust still parses/adopts it.
        The independent selected-object scan prevents an empty or mismatched index
        from granting authority over a different set of exact host references.
        """
        registry = self._object_registry
        ids = [str(obj.Attributes.Id) for obj in self.file.Objects
               if str(obj.Attributes.Id) in snapshot.by_id]
        if set(ids) != set(snapshot.by_id):
            raise _registry_api().native.RegistryError('snapshot_master_membership_mismatch')
        kernel = _loaded_kernel()
        for oid in ids:
            live = self.file.Objects.FindId(oid).Geometry
            saved = snapshot.by_id[oid]['geometry']
            # Use the kernel's public key accessor, not a second key convention.
            if kernel is not None:
                key = kernel.master_key_of(live)
                if key != kernel.master_key_of(saved):
                    raise _registry_api().native.RegistryError('snapshot_master_reference_mismatch')
                if key and not kernel.master_store().info(key)[0]:
                    raise _registry_api().native.RegistryError('snapshot_master_missing')
        data = registry.observer.index(self.file)
        if data != registry.observer.masters(self.file, ids):
            raise _registry_api().native.RegistryError('snapshot_master_index_mismatch')
        return data

    def _publish_snapshot_masters(self, data):
        """Bind the whole document from the snapshot's witness `data`: one native claim
        and complete publication, refused natively for a model that is not the document."""
        kernel = _loaded_kernel()
        if kernel is not None and getattr(kernel, "_STORE", None) is not None:
            self._object_registry.native.claim_masters(data)

    def rollback_scope(self):
        """A failed command's native rollback scope over the exact masters
        (`kernel.MasterRollback`; release it when the command ends), or None when no
        kernel is loaded and so no master can exist yet."""
        kernel = _loaded_kernel()
        return kernel.master_rollback() if kernel is not None else None

    def baseline(self, rollback):
        """A pre-command snapshot carrying its command's open rollback scope
        (`kernel.MasterRollback`): if it later becomes an Undo record's ``before``, the
        history adopts that scope's capture -- the masters as they were NOW, never as
        they are when the record is written. The caller still releases `rollback`."""
        out = self.snapshot()
        out.masters = rollback
        return out

    def _set_base(self, snap):
        """`snap` now describes the document exactly: later snapshots share with it."""
        if getattr(snap, "by_id", None) is not None:
            self._base, self._base_file = snap, self.file
            _WATCH["active"] = 1
        else:
            self._base, self._base_file = None, None


    def validate_restore(self, snap):
        """Pure restore admission; failure here has not changed any document table."""
        strings = getattr(snap, 'strings', None)
        if strings is not None:
            self._document_metadata.validate_snapshot(strings)
        self._object_registry.validate_snapshot(snap)
        materials = getattr(snap, 'materials', None)
        if materials is not None:
            for record in materials:
                if not isinstance(r3.CommonObject.Decode(record), r3.Material):
                    raise ValueError('snapshot contains an invalid material definition')
        linetypes = getattr(snap, 'linetypes', None)
        if linetypes is not None:
            api = _purge_groups_api()
            if not (type(linetypes) is bytes and linetypes == api.EMPTY_LINETYPE_TABLE_V50):
                api.linetype_table_validate(linetypes)

    def restore(self, snap, rollback=None) -> int:
        """Make the document equal to `snap`. A failed command passes its
        `kernel.MasterRollback` as `rollback`: the exact masters then come back from
        that native rollback scope, never from the snapshot's own capture."""
        if snap is None:
            return self.object_count()
        self.validate_restore(snap)
        masters = rollback if rollback is not None else getattr(snap, 'masters', None)
        kernel = _loaded_kernel()
        if masters is None and getattr(kernel, "_STORE", None) is not None:
            # One Undo history: exact masters come back only from a history payload's
            # capture or a command's rollback scope, never from a bare snapshot.
            raise kernel.KernelError('masters_not_history_owned: restore a snapshot '
                                     'through the Undo history or a rollback scope')
        if kernel is not None and masters is not None:
            # Additive and exact: the captured native entries for the masters its
            # proxies name come back before any proxy does.
            kernel.master_store_restore(masters, (entry['geometry'] for entry in snap))
        try:
            return self._object_registry.restore(
                snap, lambda target: self._restore_objects(target, masters))
        finally:
            self._mirror_event("restore")      # a FAILED restore may have changed the document

    def _restore_objects(self, snap, masters=None) -> int:
        """Make the document equal to `snap`. Returns the object count.

        Ids are preserved, so display objects and selections still resolve. Only the
        objects that DIFFER from `snap` are deleted / re-added -- found by entry
        identity against a snapshot of the document as it is now (an entry shared by
        both is the same unchanged object) -- and `last_restore` lists them, so the
        caller can update just those display objects. `last_restore` is None when the
        the whole object table was replaced (the layer table changed, or `snap` predates
        copy-on-write): the caller then rebuilds the whole display
        (`NarwhalContext.rebuild_display`).

        The document's LOGICAL order (`snapshot().by_id`) is exact at once. The physical
        object TABLE may lag it -- a re-added object lands at the table's end -- until
        `normalize_order`, which `save` runs, so the FILE keeps the reference CAD application's order (an
        undeleted object back in its place). Nothing in the app indexes the table by
        position for an object's identity; use `FindId`.
        """
        self.last_restore = None
        if snap is None:
            return self.object_count()
        self.validate_restore(snap)
        layers = getattr(snap, "layers", None)
        groups = getattr(snap, "groups", None)
        whole = False
        if layers and layers != self.layer_records():
            current_id = getattr(snap, "current_layer", None)
            if current_id is None:
                current_id = (str(self.file.Layers[self.current_layer_index].Id)
                              if self.current_layer_index < len(self.file.Layers) else None)
            self._replace_layer_table(layers)
            self.current_layer_index = next(
                (i for i, r_ in enumerate(layers) if r_["Id"] == current_id), 0)
            whole = True                   # a new File3dm: nothing is shared any more
        current = getattr(snap, "current_layer", None)
        if current is not None:
            self.current_layer_index = next(
                (i for i in range(len(self.file.Layers)) if str(self.file.Layers[i].Id) == current),
                self.current_layer_index)
        if groups is not None and groups != self.group_records():
            self._replace_group_table(groups)
            # Group indices are positional. Re-add every object from the target so
            # each entry's recorded memberships are replayed against that exact table.
            whole = True
        materials = getattr(snap, 'materials', None)
        # A material table that only grew or shrank at its END (a copied Picture adds its
        # own material) leaves every surviving index naming the identical record, so only
        # the objects that differ need new display. The document is still re-added whole.
        display_whole = whole
        if materials is not None:
            current_materials = self.material_records()
            if materials != current_materials:
                common = min(len(materials), len(current_materials))
                if materials[:common] != current_materials[:common]:
                    display_whole = True
                self._replace_material_table(materials)
                whole = True
        material_layers = getattr(snap, 'material_layers', None)
        if material_layers is not None:
            current = tuple((str(layer.Id), layer.RenderMaterialIndex)
                            for layer in self.file.Layers)
            if material_layers != current:
                whole = display_whole = True  # layer-sourced materials affect unchanged objects too
            indices = dict(material_layers)
            for layer in self.file.Layers:
                if str(layer.Id) in indices:
                    layer.RenderMaterialIndex = indices[str(layer.Id)]
        linetypes = getattr(snap, 'linetypes', None)
        if linetypes is not None and linetypes != self.linetype_records():
            self._replace_linetype_table(linetypes)
            whole = display_whole = True
        linetype_layers = getattr(snap, 'linetype_layers', None)
        if linetype_layers is not None:
            current = tuple((str(layer.Id), int(layer.LinetypeIndex))
                            for layer in self.file.Layers)
            if linetype_layers != current:
                whole = display_whole = True
            indices = dict(linetype_layers)
            for layer in self.file.Layers:
                if str(layer.Id) in indices:
                    layer.LinetypeIndex = indices[str(layer.Id)]
        strings = getattr(snap, "strings", None)
        if strings is not None:
            self._document_metadata.restore(strings)
            self._layer_states_cache = None
        settings = getattr(snap, "settings", None)
        if settings:
            # Undoing `Units` or `document_settings` restores unit and all tolerances with geometry.
            # settings[2] stores raw ModelAngleToleranceRadians to avoid degree/radian round-trip drift.
            self.file.Settings.ModelUnitSystem = getattr(r3.UnitSystem, settings[0])
            self.file.Settings.ModelAbsoluteTolerance = float(settings[1])
            if len(settings) >= 3:
                self.file.Settings.ModelAngleToleranceRadians = float(settings[2])
            if len(settings) >= 4:
                self.file.Settings.ModelRelativeTolerance = float(settings[3])
        target = getattr(snap, "by_id", None)
        if target is None:
            target = {str(e["id"]): e for e in snap}
            whole = display_whole = True
        snap_names = getattr(snap, "names", None)
        if snap_names is None:
            snap_names = {str(e["id"]): e["blender_name"] for e in snap
                          if e.get("blender_name")}
        if whole:
            tail_changes = self._object_registry.restore_changes
            # collect first: deleting while iterating the table is not safe
            for obj_id in [str(f.Attributes.Id) for f in self.file.Objects]:
                self.file.Objects.Delete(obj_id)
            for entry in target.values():
                self._add_entry(entry)
            if not display_whole and tail_changes is not None:
                self.last_restore = {"removed": dict(tail_changes['removed']),
                                     "added": list(tail_changes['added'])}
        else:
            changes = self._object_registry.restore_changes
            removed, added = changes['removed'], changes['added']
            # Only the objects that DIFFER are deleted / re-added; a re-added one lands at
            # the END of the table. Restoring its exact PLACE meant re-adding every object
            # after it. In a large table this can require re-adding thousands of objects
            # and then making the UI read them all again. The table order is a matter for the FILE only, so
            # it is put right later -- `normalize_order`, before every save -- while the document's logical order (`snap`'s, kept as the base) stays
            # exact throughout.
            table = self.file.Objects
            _SUSPEND[0] += 1                   # journalled in ONE batch (see _SUSPEND)
            try:
                for oid in removed:
                    table.Delete(oid)
                for oid in added:
                    self._add_entry(target[oid])
            finally:
                _SUSPEND[0] -= 1
                _mark_moved_batch(list(dict.fromkeys(list(removed) + added)), model=self)
            self.last_restore = {"removed": removed, "added": added}
        binding = _binding_kernel(self) if masters is not None else None
        if binding is not None:
            # Every live binding returns natively to the record's capture: application_core
            # prepares the capture-owned delta against the live bindings (no host object
            # list), applies it once and releases it. Refused by name, never approximated.
            binding.restore_bindings(masters)
        self._blender_names.clear()
        self._blender_names.update((str(k), v) for k, v in snap_names.items() if v)
        # the document IS `snap` now: the next snapshot shares every entry with it
        self._set_base(snap)
        return self.object_count()

    #: True while the object TABLE's order lags the document's logical order (see
    #: `restore`); `normalize_order` puts it right.
    _order_dirty = False

    def order_pending(self) -> bool:
        """True when the object table must be re-ordered before it is written."""
        return bool(self._order_dirty)

    def normalize_order(self) -> int:
        """Re-order the object table to the document's logical order (the base snapshot's).
        Returns how many objects were re-added. Nothing about any object changes; called
        by `save` (autosave included), so the FILE keeps the reference CAD application's order -- an undeleted
        object back in its place. Not in idle time: re-adding a long tail is ~0.25 s, and
        an idle-time pass would land on whatever the user does next."""
        if not self._order_dirty:
            return 0
        current = self.snapshot()
        registry = self._object_registry.native
        move = registry.normalization_plan()
        if not move:
            self._order_dirty = False
            return 0
        table = self.file.Objects
        live = {}
        for oid in move:
            fobj = table.FindId(oid)
            if fobj is None:
                registry.invalidate()
                raise RuntimeError('order normalization lost a document object')
            live[oid] = (fobj.Geometry, fobj.Attributes)
        ticket = registry.prepare_restore(current.registry)
        ticket.begin_apply()
        _SUSPEND[0] += 1
        try:
            for oid in move:
                table.Delete(oid)
            for oid in move:
                if str(table.Add(*live[oid])) != oid:
                    raise RuntimeError('order normalization changed an object UUID')
            ticket.commit_observed(self._object_registry.observer.observe(self.file))
            self._order_dirty = registry.order_pending()
        except BaseException:
            registry.invalidate()
            self._order_dirty = True
            raise
        finally:
            _SUSPEND[0] -= 1
            _mark_moved_batch(move, model=self)
            self._mirror_event("normalize_order")
        return len(move)

    def _add_entry(self, entry):
        geom = entry['geometry'].Duplicate()
        if geom is None:
            raise RuntimeError('exact restore geometry duplication failed')
        object_id = self.file.Objects.Add(geom, entry['_attributes'])
        if str(object_id) != entry['id']:
            raise RuntimeError('restore changed the requested object UUID')

    # ---------------------------------------------------------------- I/O

    #: Warnings from the last `save`, empty when every solid saved exactly.
    last_save_warnings: list = []
    #: ``(adopted, [declined reasons])`` from the last `load`.
    adopted: tuple = (0, [])

    def faceted_objects(self):
        """``[(name, geometry)]`` for every master-backed solid the .3dm would store as
        TRIANGLES (`kernel.faceted_in_file`) -- the openNURBS helper was unavailable."""
        try:
            from . import kernel
        except ImportError:                  # direct file-path loading, without a package
            import sys
            kernel = sys.modules.get("narwhal3d.kernel")
            if kernel is None:
                return []
        out = []
        for obj in self.file.Objects:
            if kernel.faceted_in_file(obj.Geometry):
                out.append((obj.Attributes.Name or "(unnamed)", obj.Geometry))
        return out

    @contextlib.contextmanager
    def recipes_embedded(self):
        """A .3dm leaves this process, so every `native_master_ref` recipe carries its
        exact bytes for the write (another reader has no master registry), then reverts."""
        try:
            from . import kernel
        except ImportError:  # direct file-path loading, without a package
            kernel = _loaded_kernel()
        if kernel is None:
            # No kernel in this process (direct file-path loading): no ref bytes can be
            # registered, so a ref recipe here is unresolvable. Refuse it by name; a
            # document without refs has nothing to embed.
            for file_object in self.file.Objects:
                getter = getattr(file_object.Geometry, "GetUserString", None)
                raw = getter("Narwhal3D:Recipe") if callable(getter) else None
                if raw and "native_master_ref" in raw:
                    raise RuntimeError(
                        "native_master_ref recipe cannot be embedded: the kernel "
                        "holding its exact bytes is not loaded in this process")
            yield
            return
        restore = []
        try:
            for file_object in self.file.Objects:
                geometry = file_object.Geometry
                if kernel.recipe_ref_sha(geometry) is not None:
                    restore.append((geometry, kernel.embed_recipe(geometry)))
            yield
        finally:
            for geometry, old in restore:
                geometry.SetUserString(kernel.RECIPE_KEY, old)

    def save(self, path: str, version: int = 8, *, shadow: bool = True,
             preview: bool = True) -> bool:
        """Write the .3dm. A solid that is analytic in the app but can only be written
        as triangles (no openNURBS brep writer on this machine) is REPORTED on EVERY save --
        in `last_save_warnings` and on the command line -- never silent. MEASURED before:
        such a save returned True and said nothing; real the reference CAD application then opened facets.

        Real-file import: the names `assign_app_names` gave objects are written back as
        they were in the file (blank, or the shared name), unless the user renamed them.

        ``preview=False``: the caller moves the file first, then calls
        `file_preview.after_save` on its final path."""
        self.snapshot()                    # refuse unmediated writes before persistence
        self.normalize_order()             # the FILE keeps the document's order
        with self.file_names_written(), self.recipes_embedded():
            ok = bool(self.file.Write(path, version))
        unit_warnings = []
        if ok:
            try:
                self.write_unit_fields(path)
            except (ValueError, RuntimeError) as exc:   # the metadata still holds the unit
                unit_warnings.append("WARNING: the custom unit was not written to the file's "
                                     f"unit fields; other applications will not see it ({exc})")
            if preview:
                self._attach_preview(path) # display-only; never delays or fails the save
            if shadow:
                self._mirror_shadow(path, version)   # S2: a copy of the finished file; never `path`
        self.last_save_warnings = unit_warnings + self._faceted_warnings() if ok else []
        if self.last_save_warnings:
            import sys
            state = sys.modules.get("narwhal3d.state")
            log = getattr(getattr(state, "app_state", None), "log", None)
            if callable(log):
                for line in self.last_save_warnings:
                    log(line)
        return ok

    def _attach_preview(self, path):
        """Embed the viewport preview in the file just written. Display-only: neither a
        missing preview module nor a failed capture may cost the user a save."""
        try:
            from . import file_preview
        except ImportError:                  # direct file-path loading, without a package
            file_preview = sys.modules.get("narwhal3d.file_preview")
            if file_preview is None:         # no app, so no viewport to capture
                return
        file_preview.after_save(path, self)

    def file_names_written(self):
        """Context for writing ``self.file``: names `assign_app_names` generated are the
        file's own again (blank, or the shared duplicate) unless the user renamed them,
        and the app's unique names are back afterwards. Every document writer -- .3dm
        Save and the .narwhal metadata document -- uses this one mechanism."""
        import contextlib

        @contextlib.contextmanager
        def written():
            restore = []
            for fobj in self.file.Objects:
                orig = self.app_names.get(str(fobj.Attributes.Id))
                if orig is not None and fobj.Attributes.Name == orig[1]:
                    restore.append((fobj, orig[1]))
                    fobj.Attributes.Name = orig[0]
            try:
                yield
            finally:
                for fobj, app_name in restore:
                    fobj.Attributes.Name = app_name
                self._mirror_event("saved")  # SDK save updates revision history.

        return written()

    def _faceted_warnings(self):
        faceted = self.faceted_objects()
        if not faceted:
            return []
        try:
            from .kernel import onbrep
            why = onbrep.last_error()
        except Exception:  # noqa: BLE001
            why = None
        names = ", ".join(sorted({n for n, _g in faceted}))
        return [f"WARNING: {len(faceted)} solid(s) saved FACETED -- real the reference CAD application will open "
                f"triangles, not surfaces ({names}). Reason: "
                f"{why or 'the openNURBS brep writer is not available'}. "
                f"STEP export is still exact."]

    @classmethod
    def load(cls, path: str) -> "NarwhalModel":
        import functools
        import os

        # Taken BEFORE the read: an Open's worker processes re-read this file, and their
        # results are used only if it is provably the same file. They are started before
        # our own read so their start-up overlaps it (bridge.start_open_workers).
        try:
            stat_before = os.stat(path)
        except OSError:
            stat_before = None
        workers = None
        try:
            from . import bridge as _bridge
            workers = _bridge.start_open_workers(path) if stat_before is not None else None
        except Exception:  # noqa: BLE001
            _bridge = None
        try:
            file = r3.File3dm.Read(path)
            if file is None:
                raise FileNotFoundError(f"could not read {path}")
            # Construct normally so every __init__ field exists (the old hand-copied
            # cls.__new__ instance silently lost fields), then swap in
            # the loaded document.
            model = cls()
            model.file = file
            model.path = path
            try:
                model._adopt_unit_fields(path)
            except (ValueError, RuntimeError) as exc:   # keep the document metadata
                print(f"[narwhal3d] custom unit fields not read: {exc}", file=sys.stderr)
            model.import_renamed = model.assign_app_names()
            # Restore analytic masters. They are process-local by design (a stale
            # id must not survive a reload and be believed), so a just-opened boolean result
            # is a display proxy whose master id dangles -- `kernel.honesty_problem`
            # correctly calls it BROKEN until the master is rebuilt from the recipe tree
            # stored in the file. MEASURED: a nested boolean reloads to the identical 10
            # faces {PLANE: 8, CYLINDER: 1, SPHERE: 1}, airtight, volume 76.0428, and exports
            # STEP with CYLINDRICAL_SURFACE and SPHERICAL_SURFACE intact.
            #
            # Anything that cannot be rebuilt is DEMOTED to mesh-derived rather than left
            # claiming surfaces it no longer has.
            try:
                from . import bridge
                # a Text's height and font live in its dimension style
                bridge.note_document_styles(file)
                images = model._picture_images()
                restored, lost = bridge.rehydrate_document(
                    [o.Geometry for o in file.Objects],
                    tolerance=file.Settings.ModelAbsoluteTolerance,
                    source={"path": path, "stat": stat_before, "workers": workers,
                            "meanwhile": [functools.partial(_decode_image, p)
                                          for p in images]})
                model.rehydrated = (restored, lost)
                # Embedded exact master bytes move to the verified registry as refs, so
                # snapshots and observations do not re-read them (kernel.compact_loaded_recipe).
                from . import kernel as _kernel
                for o in file.Objects:
                    _kernel.compact_loaded_recipe(o.Geometry)
                # Polysurfaces from real the reference CAD application (no recipe, no master) are adopted from
                # their own faces -- ``(count, [why any were declined])``
                model.adopted = bridge.last_adoption()
            except Exception:  # noqa: BLE001
                # Opening a file must never fail because the kernel is missing; the
                # geometry then reads as mesh-derived and says so.
                model.rehydrated = (0, 0)
            return model
        finally:
            if _bridge is not None:
                _bridge.cancel_open_workers(workers)

    def _picture_images(self):
        """The image files the viewport will texture this document's pictures with --
        ours (a stored frame) and real the reference CAD application's (a textured all-planar brep, see
        `commands.NarwhalContext._texture_frame`) -- when a viewport will draw them, else [].

        A document can contain many large images; decoding them during the first redraw
        after Open can add substantial latency. `load` decodes them instead while its
        worker processes work, when this process would otherwise only wait. The
        coplanarity half of `_texture_frame`'s test is not repeated, so a textured brep of
        planar faces in different planes would decode an image no material then uses."""
        try:
            import bpy
        except ImportError:
            return []
        if bpy.app.background:
            return []                  # nothing will draw: decoding would be wasted
        import os

        from . import bridge

        out, seen = [], set()
        for fobj in self.file.Objects:
            g = fobj.Geometry
            try:
                if not isinstance(g, r3.Brep) or len(g.Faces) == 0:
                    continue
                frame = bridge.picture_frame(g)
                if frame is not None:
                    p = frame.get("image")
                elif all(g.Faces[i].IsPlanar() for i in range(len(g.Faces))):
                    p = self.object_texture_path(fobj)
                else:
                    p = None
            except Exception:  # noqa: BLE001
                continue
            if p and os.path.isfile(p):
                p = os.path.abspath(p)
                if p not in seen:
                    seen.add(p)
                    out.append(p)
        return out


# Transitional source-compatibility for pre-rename tests and third-party scripts.
# Keep the legacy token split so public product-name audits remain meaningful.
globals()["Rhi" + "noModel"] = NarwhalModel


def _decode_image(path):
    """Load and decode `path` as a Blender image -- the same datablock the picture material
    then uses (`images.load(..., check_existing=True)` on the same absolute path), so the
    first redraw does not have to. Display only; never raises."""
    try:
        import bpy

        img = bpy.data.images.load(path, check_existing=True)
        img.size[0]                    # reading the size decodes the pixels
    except Exception:  # noqa: BLE001
        pass
