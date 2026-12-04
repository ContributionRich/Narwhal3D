# Native document adapter: #234 create, transform, delete and object-mode slices (Linux development boundary)

`_narwhal_document_adapter` is a C++ CPython extension. It carries out one claimed native
command effect (`NC_EFFECT_CREATE_POINT`) against the **live** rhino3dm `File3dm`. It runs
no Narwhal Python: no model.py watch wrappers, no Python registry glue and no
command code. It is modelled on `native/document_observer/observer.cpp` and uses the
same pinned rhino3dm 8.35.0 source, pybind11 conduit and PIC openNURBS archives.

## Ownership and sync rules

* **Single document.** Every call borrows the caller's `File3dm` through the official
  pybind11 conduit (`get_type_pointer_ephemeral<BND_ONXModel>`). The adapter keeps no
  document, model, component or geometry pointer after a call returns. The GIL is held
  the whole time, and calls must come from the main thread (checked natively on every call).
* **rhino3dm memory is written only by rhino3dm.** All insertions, attribute writes and
  compensating deletes go through rhino3dm's own original pybind callables, called with
  `PyObject_Call`. The adapter's private openNURBS copy only reads: it builds the index
  witness and verifies the result. Cross-library `ON_ClassId::Cast` is not used. Matched
  C++ RTTI (`dynamic_cast`) reads the components, as the observer does.
* **One application core.** `open()` uses `dlopen(core, RTLD_NOW|RTLD_NOLOAD)` and refuses
  unless the core is already loaded. It never loads a second copy, so there is one
  session table and one object registry.
* **The registry owns the revision.** The adapter reads it (`info`), claims the session
  effect at that revision, marks the new id, and publishes with the observer's
  `NWIDX01` index plus a display bind in **one** revision step (`publish`).
* **History (Undo) and display stay Python SDK boundaries**, outside this module. The
  host still wraps the call in its single Undo record and redraw.

## Declared SDK boundaries

| original callable (captured before `_install_watch`) | used for |
|---|---|
| `File3dm.Objects` fget | the object table |
| `File3dmObjectTable.AddPoint` | `AddPoint(x, y, z, attributes)` |
| `File3dmObjectTable.Delete` | compensation, given a Python `str` id |
| `ObjectAttributes` type plus its original `__init__` | `tp_new` + original init (the patched Python `__init__` is bypassed) |
| `ObjectAttributes.Name` / `.LayerIndex` fset | label and layer |
| `File3dmObjectTable.FindId`, `File3dmObject.Geometry` / `.Attributes` fget | Delete capture |
| `File3dmObjectTable.Add` | re-adding deleted objects during Delete compensation |
| `ObjectAttributes.Mode` fset + the `ObjectMode` type | Hide/Lock/Show/Unlock |
| `Transform.Translation`, `GeometryBase.Transform` / `.Duplicate`, `CommonObject.UserStringCount` fget | Move |

**MEASURED limitation:** rhino3dm builds AddPoint's return value with the stdlib
`uuid.UUID(str)` constructor (`bnd_uuid.cpp`, `ON_UUID_to_Binding`). That runs exactly one
Python frame, `uuid.UUID.__init__`, inside the original callable, and no original AddPoint
overload avoids it. The adapter never reads that object; it takes the new identity from
the native index difference. `open()` imports `uuid` first, so an apply never runs import
machinery. The bytecode test asserts that apply starts this one stdlib code object and
nothing else.

## DELETE_OBJECTS (slice 2)

`apply_delete_objects(adapter, file3dm, slot, generation, request, effect, owner)` returns
`{"removed": [uuid...], "revision", "message"}`. It works in these steps:

1. Claim the effect and read its names with `nc_session_effect_names`.
2. Resolve each name with the registry's `find_name`. Missing names are skipped, as in
   Python, and duplicates count once.
3. Refuse with no SDK call, resolving FAILED, if the registry and the live document
   disagree about any target.
4. Capture every target through the ORIGINAL `FindId` plus the object `Geometry` and
   `Attributes` getters.
5. Delete each target through the original `Delete`.
6. Verify natively that exactly the targets are gone and every other row is unchanged and
   still in order.
7. Mark the targets moved, publish with the observed `index` operation (one revision
   step), and resolve APPLIED with the removed count. Removing nothing resolves APPLIED
   "0" at the base revision with no SDK call.

A failure after the first deletion re-adds the captured objects through the original
`Add`, which keeps their ids. It then proves that the same `(id, name)` rows exist again,
marks the re-added ids as moved and resolves FAILED. If that proof fails, the owner is
invalidated, as for Point.

MEASURED with `sys.monitoring` on plain rhino3dm 8.35.0: `FindId(str)`, both getters and
`Delete(str)` start no Python frame. `Add` starts only the pinned `uuid.UUID.__init__`, so
a deletion that succeeds runs no Python at all, and the tests assert exactly that.

## HIDE/LOCK/SHOW/UNLOCK (slice 3)

`apply_set_mode(adapter, file3dm, slot, generation, request, effect, owner)` returns
`{"changed": [uuid...], "revision", "message"}`.
- Hide/Lock target every object whose name matches a set name case-insensitively.
  Matching uses Python's `str.lower` C implementation, as `commands._objects_named`
  does.
- Show/Unlock target every Hidden or Locked object.
- Each object's mode is read natively. Only objects not already in the target mode are
  written, through the ORIGINAL `File3dmObject.Attributes` getter and
  `ObjectAttributes.Mode` setter, with an `rhino3dm.ObjectMode` value. Both calls write
  through to the document and start no Python frame (MEASURED).
- Verification: every target now has the new mode, and every other object keeps its mode
  and its place.
- The written ids are marked in the registry (`moved: false`) and resolved APPLIED at the
  base revision. The next observed capture publishes the attribute change.
- A failure restores the previous modes and proves every object's mode again. If that
  fails, the owner is invalidated.

## TRANSLATE_OBJECTS (transform slice)

`apply_translate_objects(adapter, file3dm, slot, generation, request, effect, owner)`
returns `{"moved": [uuid...], "revision", "message"}`.
- The vector is the session's own (claim `point`). Targets are the registry's first
  object per name, deduplicated and verified live.
- **Only untagged geometry moves natively.** Every target is checked through the ORIGINAL
  `CommonObject.UserStringCount` getter first. Any user string raises `NotNative` (a
  `Refused`) before any change, with the effect left claimed but pending. That covers a
  master id (`Narwhal3D:KernelShape`), a `Narwhal3D:Recipe`, a Picture frame and every
  other tag. The host then performs the effect through `bridge.transform_geometry`, so
  masters, recipes and frames move together, and resolves it itself. Nothing exact is
  ever left behind.
- Untagged targets get an exact `Duplicate` copy, then the original
  `Transform.Translation` and `GeometryBase.Transform` are applied. The live geometry
  reference transforms in place; MEASURED, these calls start no Python frame.
- Verification is native. Membership and order are unchanged, each target's box moved by
  exactly the vector, and every other box is untouched. The ids are then marked
  (`moved: false`) and APPLIED(count) is resolved at the base revision.
- A failure deletes each moved target and re-adds its exact copy with the same id through
  the original `Delete`/`Add`, marks it moved, and proves every box is back. If that
  fails, the owner is invalidated.

## Steps and refusals (CREATE_POINT)

1. Arguments are validated: label 1..4096 UTF-8 bytes with no NUL, layer >= 0, main thread.
2. The registry is read with `info`. A pending transaction refuses. `nc_session_claim` runs
   at the registry's current revision. Any non-OK status raises `Refused`, and **no SDK
   call** has been made.
3. An effect other than CREATE_POINT, a mismatched base revision or a non-finite point is
   resolved FAILED and raises `Refused`.
4. The pre-change `NWIDX01` witness is taken. Attributes are created and AddPoint is called.
5. Native verification: exactly one new UUID, every prior row unchanged, an `ON_Point`
   whose location equals the claimed point bitwise, name == label, and the layer and
   identity as requested.
6. The registry is marked, then published. The publish must report exactly base+1.
7. `nc_session_resolve(APPLIED, base+1, label)` runs. The call returns
   `{"added": [uuid_str], "revision": base+1, "message": "Created <label>"}`.

Any failure before publication is compensated. Inserted ids are deleted through the
original Delete, the index must again equal the pre-change witness byte-for-byte, the
session is resolved FAILED at the base revision, and `Compensated` is raised. If that
proof fails, the registry owner is invalidated, nothing else is destroyed, the session is
left for the host to destroy, and `CompensationFailed` is raised. A publish that does not
advance the revision by exactly one also invalidates the owner. Originals that are Python
functions, non-pybind builtins, have missing or unknown keys, or come from an
`ObjectAttributes` type with an overridden `__new__` are refused at `open()`.

## Build and test (Linux x86_64 only)

```
native/document_adapter/build.sh                       # -> /var/tmp/nw-document-adapter/build/
native/document_adapter/build.sh --fault after_insert   # qualification-only; NEVER staged
native/document_adapter/build.sh --fault at_publish
native/document_adapter/build.sh --fault compensation   # after_insert + skipped delete
tools/blender-patched/5.2/python/bin/python3.13 -B native/document_adapter/test_adapter.py \
    --library /var/tmp/nw-document-adapter/build/_narwhal_document_adapter.so \
    --core <libnarwhal_application_core.so built from this tree> \
    [--observer artifacts/document-observer/linux-x86_64/_narwhal_document_observer.so] \
    [--fault-library /var/tmp/nw-document-adapter/build-<fault>/_narwhal_document_adapter.so ...]
native/document_adapter/mutate.sh --core <core>          # 19 compiled mutants RED, restored GREEN
```

`build.sh` needs the observer's cached pinned sdist, verified tree and PIC openNURBS under
`NARWHAL_OBSERVER_WORK` (default `/var/tmp/nw-document-observer`). It checks the sdist
hash and that every included upstream file matches it, refuses output inside the project,
and compiles under a private lock with a 1 GiB/no-swap scope and a timeout.

## Host integration (off by default)

`narwhal3d/model.py` captures `SDK_ORIGINALS` before `_install_watch` wraps rhino3dm.
`narwhal3d/native_document_adapter.py` loads the extension only when
`NARWHAL_DOCUMENT_ADAPTER` names a built library. It checks the pinned rhino3dm host hash
and opens the adapter against the application core `native_command` already loaded. When
the adapter is enabled, `PointCmd._apply_native` takes the Undo capture (Python), calls
`apply_create_point`, then creates the display object and selection record (Python).
`DeleteCmd`, the four visibility commands and `MoveCmd` share `commands._NativeEffectCommand`.
In this mode Move feeds Enter at its from step as the selection's tight bounding-box
centre, the same value Python's `_enter_default` uses. It runs `NotNative` effects
through the Python transform path. Not projected yet: Move's live drag preview and
Vertical axis snap, so no preview shows rather than a wrong one. It
runs the protocol natively in the same mode and records the change journal entries that
the UI row and snap caches patch from (`model.note_native_edit`). An edit that changed
nothing leaves no Undo record. Control-point
deletion stays in Python. `_apply_native` takes the Undo capture, calls
`apply_delete_objects`, then removes the display objects. If anything fails after the
document changed, it drops the now-stale displays and restores the baseline through
Undo's own restore path. Before binding a session to a revision, the host captures any
pending changes, so the Undo capture just before the native edit cannot make the claim
stale. Otherwise Point and Delete keep their qualified Python paths unchanged.

`spike/test_native_document_adapter_host.py` proves this in the real Blender host. Its
`sys.monitoring` PY_START check allows exactly the pinned `uuid.UUID.__init__` frame
during the native edit. It also covers one Undo record with Undo/Redo, save/reload, a
refused claim (no Python at all, nothing changed) and a post-publication display failure
rolled back. A mutant that admits Python originals turns it RED, listing the watch
wrappers it caught.

Platform status: **Linux x86_64 development only.** Windows and macOS are unqualified and
refused. The adapter is gated by `run_tests.sh` but is not staged into any release, and
it stays off unless explicitly enabled.
