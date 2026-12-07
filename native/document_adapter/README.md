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
* **One application core.** `open()` uses `dlopen(core, RTLD_NOW|RTLD_NOLOAD)` on Linux and
  `GetModuleHandleExW(0, core)` on Windows (it never loads a module; it takes one reference
  that `FreeLibrary` drops on close). Either way it refuses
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
| `File3dmObjectTable.AddLine`, `Point3d` type plus its original `__init__` | Line (`AddLine(from, to, attributes)`) |
| `Duplicate`, `Transform.Translation`, `GeometryBase.Transform`, `Add`, attributes as for Point | Copy |
| `Circle`, `Plane`, `Vector3d` types plus their original `__init__`, `Circle.ToNurbsCurve`, `Transform.PlaneToPlane`, `GeometryBase.Transform`, `Add`, `Point3d` as for Line | Circle |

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

## CREATE_LINE (#219)

`apply_create_line(adapter, file3dm, slot, generation, request, effect, owner, label, layer)`
follows the CREATE_POINT steps below with two differences. The ends are the session's own,
read with `nc_session_effect_points` after the claim: exactly two, finite, distinct, and
the first equal to the claim's `point`. The insertion is rhino3dm's original
`AddLine(from, to, attributes)`, with each `Point3d` built by `tp_new` plus the original
`__init__`. MEASURED: AddLine stores an `ON_LineCurve` (rhino3dm `LineCurve`, degree 1,
which is exact for a line), and Point3d construction starts no Python frame; AddLine's
return value runs the same pinned `uuid.UUID.__init__` as AddPoint. Verification is native:
an `ON_LineCurve` whose ends equal the session's points bitwise, 3-D and `IsValid`.

OURS: the native line is a `LineCurve`, the type rhino3dm's AddLine stores. The Python `LineCmd`
stores `LineCurve(...).ToNurbsCurve()`, a degree-1 NURBS with two control points. Both are
exact lines; they are different object types.

## CREATE_CIRCLE (#220)

`apply_create_circle(adapter, file3dm, slot, generation, request, effect, owner, label, layer)`
follows the CREATE_POINT steps below (claim, witness, attributes, one publication,
compensation, fault hooks). The circle is the session's own, read with
`nc_session_effect_points` after the claim: exactly `{centre, frame x, frame y, {radius, 0, 0}}`,
finite, the centre equal to the claim's `point`, the radius positive. The insertion is
`bridge.make_circle`'s exact sequence through rhino3dm's originals: `Circle(radius)` (tp_new +
original `__init__`), `ToNurbsCurve()`, `Transform.PlaneToPlane(Plane(0, X, Y), Plane(centre, x,
y))` (each `Plane`/`Vector3d`/`Point3d` built by tp_new + original `__init__`; MEASURED: the
`(Point3d, Vector3d, Vector3d)` arguments select the direction constructor), the original
`GeometryBase.Transform`, then the original `Add(curve, attributes)`. Only `Add` starts a Python
frame: the pinned `uuid.UUID.__init__`.

MEASURED stored geometry (the Python `CircleCmd`, Blender host): an `ON_NurbsCurve`, degree 2,
rational, 9 control points with weights `1, sqrt(2)/2, ...`, knots `0, 0, pi/2, pi/2, pi, pi,
3pi/2, 3pi/2, 2pi, 2pi`, domain `[0, 2pi]`, closed, not periodic, no user strings, named
`Circle<n>` on the current layer. Verification is native and byte-exact: the stored curve must be
a valid 3-D rational quadratic with 9 CVs and encode (`ON_Write3dmBufferArchive`, archive 60)
exactly like this module's openNURBS rebuild of the same sequence (`ON_Circle` with only the
radius set, `GetNurbForm`, `ON_Xform::Rotation` between the two planes as `BND_Plane` builds
them). The contract suite and the Blender host proof compare the result with
`bridge.make_circle`'s own Encode for world and tilted CPlanes.

## COPY_OBJECTS (#224)

`apply_copy_objects(adapter, file3dm, slot, generation, request, effect, owner, base, first, layer)`
returns `{"added": [uuid...], "names": [label...], "revision", "message"}`.
- Vectors come from `nc_session_effect_points` and names from `nc_session_effect_names`,
  both after the claim. Targets are the registry's first object per name, deduplicated and
  verified live. No targets: APPLIED "" at the base revision with no SDK call.
- **Only untagged, ungrouped points and curves copy natively.** Anything else raises
  `NotNative` before any change, leaving the effect claimed and pending. That covers user
  strings (masters, recipes, tags; read through the original `UserStringCount`), group
  members (Python gives copies new groups) and every other type (solids are
  representation-tagged by `add_geometry`). The host then copies through the Python path.
- Per vector, per target (Python's order): the original `Duplicate`, `Transform.Translation`
  and `GeometryBase.Transform`, then the original `Add` with fresh attributes: name
  `<base><first + k>`, the given (current) layer. MEASURED: the Python Copy keeps neither the
  source layer nor its other attributes. Each `Add` runs the pinned `uuid.UUID.__init__`
  frame and nothing else does.
- Verification is native: prior rows unchanged and in order, one appended row per copy with
  the requested name and layer, the source's exact C++ class, and its box equal to the
  source box moved by the vector. Originals are untouched.
- One publication: the new ids are marked, then published with one display bind each,
  exactly one revision step. APPLIED carries the names joined by ", ".
- A failure deletes every inserted copy and proves the index equals the pre-change witness.
  If that fails, the owner is invalidated.

## TRANSFORM_OBJECTS and COPY_TRANSFORMED (#225 Rotate, #226 Scale, #227 Mirror)

`apply_transform_objects(adapter, file3dm, slot, generation, request, effect, owner, xform)` works
in place. `apply_copy_objects(..., base, first, layer, xform)` makes Mirror's copies.
- The host builds the rhino3dm `Transform` from the session's matrix columns. The adapter
  requires it to hold exactly that matrix (bitwise, bottom row 0 0 0 1) through the pybind
  conduit (`BND_Transform`), or it refuses before any change.
- **Only untagged, ungrouped points and curves transform natively.** As for Copy, anything
  else is `NotNative` before any change, and the host uses `bridge.transform_geometry` in the
  same Undo record.
- **Verification is by Encode.** Each result must encode byte-for-byte like a private duplicate
  of the original transformed by the verified matrix. The encoding is `ON_Write3dmBufferArchive`
  at archive 60, which is rhino3dm's `Encode()`. Every other object must encode unchanged.
  Mirror's copies keep the source's class and degree, and the curve direction (start maps to
  start).
- A failure re-adds the pre-change copies under their own ids (in place), or deletes the
  copies (Mirror). Both must then prove the document again; if that fails, the owner is
  invalidated.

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

## Build and test

### Linux x86_64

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
native/document_adapter/mutate.sh --core <core>          # 45 compiled mutants RED, restored GREEN
```

`build.sh` needs the observer's cached pinned sdist, verified tree and PIC openNURBS under
`NARWHAL_OBSERVER_WORK` (default `/var/tmp/nw-document-observer`). It checks the sdist
hash and that every included upstream file matches it, refuses output inside the project,
and compiles under a private lock with a 1 GiB/no-swap scope and a timeout.

### Windows x86_64 (MSVC)

`build.ps1` is the Windows counterpart of `build.sh`. It uses the Windows document observer's
inputs and flags (`cl /LD /MD /O2 /EHsc /std:c++17 /bigobj /DNOMINMAX /DUNICODE`, the
pinned sdist's MSVC `/MD` openNURBS + zlib and `python313.lib`). It checks the sdist hash and
every upstream header against it, and refuses output inside the project. Each input is a
parameter, or else the matching environment variable: `NARWHAL_RHINO3DM_TREE`,
`NARWHAL_RHINO3DM_SDIST`, `NARWHAL_VCVARS64`, `NARWHAL_OPENNURBS_MD_LIBS`,
`NARWHAL_PYTHON_INCLUDE` and `NARWHAL_PYTHON_LIB`.

```
powershell -NoProfile -ExecutionPolicy Bypass -File native\document_adapter\build.ps1 [-Fault after_insert|at_publish|compensation] [-Out DIR]
<runtime>\python.exe -B native\document_adapter\test_adapter.py --library <...>\_narwhal_document_adapter.pyd --core <...>\narwhal_application_core.dll [--observer <...>\_narwhal_document_observer.pyd] [--fault-library ...]
"C:\Program Files\Git\bin\bash.exe" native/document_adapter/mutate.sh --core <core.dll> --python /c/<runtime>/python.exe --work /c/<dir>
```

`mutate.sh` detects Git Bash and builds through `build.ps1`. Load-second-copy has a Windows
anchor: its mutant replaces `GetModuleHandleExW` with `LoadLibraryW`.

MEASURED on Windows 11 (WinBoat VM), MSVC 14.44 (`_MSC_VER` 1944), the pinned cp313-win_amd64
host `1b59225812361ffd89e48eb1caf64a9f505aa1613da2058479b0b766fa976ce7`:
* The pybind11 conduit ABI id is `msvc_md_mscver19` (Linux: `system_libstdcpp_gxx_abi_1xxx_use_cxx11_abi_1`).
  The conduit lends `BND_ONXModel` (16 bytes, one `shared_ptr<ONX_Model>`, not polymorphic) on
  both platforms.
* MSVC RTTI names are `class ON_ModelGeometryComponent` (raw `.?AVON_ModelGeometryComponent@@`)
  and `class ON_Point` (`.?AVON_Point@@`). `dynamic_cast` from the adapter's private openNURBS
  into rhino3dm's objects succeeds, as it does with the Itanium names on Linux.
* `unsigned long` is 4 bytes, so `PyThread_get_thread_ident` is a 32-bit thread id. The
  main-thread check compares like with like.
* `<windows.h>` (also included by openNURBS) defines `near`/`far` as empty macros. They are
  `#undef`'d, because they erased `TranslateApply::near`.
* Under Git Bash a bare `tar.exe` resolves to GNU tar, which reads `C:` as a remote host, so
  `build.ps1` calls `%SystemRoot%\System32\tar.exe`.

## Host integration (off by default)

`narwhal3d/model.py` captures `SDK_ORIGINALS` before `_install_watch` wraps rhino3dm.
`narwhal3d/native_document_adapter.py` loads the extension only when
`NARWHAL_DOCUMENT_ADAPTER` names a built library. It checks the pinned rhino3dm host hash
(the stock baseline; the Linux snapshot SDK only when the installer's
`.narwhal-sdk-source.json` beside the imported SDK selects it, validated as the observer
does -- a drifted marker is refused by name, never treated as stock) and opens the adapter against the application core `native_command` already loaded. When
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

Platform status: **Linux x86_64 and Windows x86_64 development qualification.** On Windows
the contract suite, fault builds and compiled mutants have run against the pinned host, and
the loader pins that host per platform (`_HOSTS`). The Blender host proof
(`spike/test_native_document_adapter_host.py`) has NOT run on Windows. macOS is unqualified
and refused. The adapter is gated by `run_tests.sh` but is not staged into any release, and
it stays off unless explicitly enabled.
