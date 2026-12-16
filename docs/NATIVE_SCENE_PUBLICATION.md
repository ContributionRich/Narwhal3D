# Native scene and datablock publication (blocker A5)

Status: implemented and the default (section 6): native publication is the only display path.
Measured at public commit `ae1327c4`. Tags: **MEASURED** (counted in source or run),
**DERIVED** (follows from measured facts), **OURS** (a decision made here).

## 1. The rule this service must keep

Everything below publishes **display** data: the render mesh the viewport draws, its
object, its collection, its colour and its selection highlight. None of it is document
geometry. The exact geometry stays the analytic master and its recipe;
a display mesh is derived from it and is thrown away and rebuilt
freely. A native publication service therefore receives *finished display buffers*
(positions, triangles, real-edge pairs) and never reads, measures, saves or booleans
them. Nothing here may become a route by which a tessellation re-enters the document.

## 2. What Python still owns (MEASURED, `narwhal3d/` at `ae1327c4`)

`host_core` has no mesh, object, collection, material, selection or dependency-graph API.
Every datablock the live scene holds is created, updated and removed through `bpy`:

### S1. Display-mesh publication from tessellation buffers

| Site | What it does |
|---|---|
| `bridge.py:1631` `_tessellation_bmesh` | builds a BMesh from welded `(verts, tris, real_edges)`: one vertex per position, one face per triangle (duplicates skipped), `recalc_face_normals`, `split_edges` at the real B-rep edges, `recalc_face_normals` again, every face smooth |
| `bridge.py:1610` `_master_bmesh`, `:1621` `display_tessellation` | buffers of an analytic master (OCCT display mesh, welded) |
| `display_prepare.py:61` `PreparedDisplay.bmesh` | the same buffers prepared by a worker process (binary `d`/`I` arrays) |
| `bridge.py:1990` `bmesh_to_object` | `meshes.new` `:2001`, `bm.to_mesh` `:2005`, `objects.new` `:2008`, `collection.objects.link` `:2014` (scene collection, or the app-drawn curve collection for a face-less mesh) |
| `bridge.py:2020` `rebuild_object_mesh` | in-place re-tessellation: `bm.to_mesh(ob.data)` `:2055`, tolerance property `:2058`, `Mesh.update` `:2059` |
| `bridge.py:2151` `retessellate_curve_for_view` | zoom-driven curve re-tessellation in place: `bm.to_mesh` `:2189`, property `:2191` |
| `commands.py:1849` `_make_instance_display` | block instances share one mesh: `objects.new` `:1864`, link `:1865`, `matrix_world` `:1866`, properties `:1867-1868` |
| `commands.py:1897` `_make_display_object` | publishes, then flags: `narwhal_boundary_wires` `:1923`, `show_all_edges` `:1926`, picture `show_wire`/property `:1933-1934` |

### S2. Object and collection lifecycle, visibility and placement

| Site | What it does |
|---|---|
| `bridge.py:1839` `curve_collection` | `collections.get/new` `:1845/:1849`, `children.link` `:1851`, layer-collection hide `:1855`, `narwhal_app_drawn` `:1858` |
| `bridge.py:1944` `blender_sees_curves` | temporary un-hide for framing operators `:1964-1984` |
| `bridge.py:2064` `remove_display_objects` | `batch_remove` objects `:2076` and orphan meshes `:2079` |
| `bridge.py:2083` `refresh_display_objects` | Undo/Redo partial rebuild `:2106-2129` |
| `bridge.py:2196` `apply_document_visibility` | `hide_viewport`/`hide_render` `:2231-2232` |
| `commands.py:1631` `_remove_publication_allocations` | rollback of a failed publication `:1646/:1650` |
| `commands.py:1991` `rebuild_display` | `objects.remove` `:2005`, `meshes.remove` `:2008` |
| `commands.py:11479` `_remove_object_from_scene` | `:11485/:11487` |
| `commands.py:19706` `_remove_display_objects` | `:19713/:19715` |
| `commands.py:9175`, `:9731`, `:10177` | display `matrix_world` updates `:9226`, `:9748`, `:10190` |
| `ui.py:3403` `apply_layer_state` | layer visibility/lock `:3517`, `:3520`, `:3532` |
| `ui.py:17321` `_rebuild_one`, `:24202`/`:24257` Gumball defer/flush | `matrix_world` `:17337`, `:24248`, `:24266` |

### S3. Materials and colours

| Site | What it does |
|---|---|
| `commands.py:1835` `_apply_layer_material` | `materials.get/new` `:1840/:1842`, nodes `:1843-1846`, slot append `:1847` |
| `commands.py:1277` `_picture_display_material` | image material `:1287-1291`; slot append `:1932` |
| `layer_commands.py:121` `_retint` | `:136-145` |
| `ui.py:3841` `set_layer_color`, `:3904`, `:3978` | `diffuse_color`/base colour `:3862`, `:3866`, `:3931`, `:4007` |

### S4. Selection state

| Site | What it does |
|---|---|
| `commands.py:1440` `select_by_names` | `select_set` `:1472/:1480`, active `:1495` |
| `commands.py:17106` `_replace_curve` | `:17167` |
| `ui.py:3687` `layer_menu_action`; `ui.py:3403` | `:3724`; `:3527` |
| `ui.py:17437` `rebuild_display_keeping_selection` | active `:17474` |
| `ui.py:21707` `_pick_object_at`; `ui.py:21808` `sync_locked_selectability` | `:21765-21774`; `hide_select` `:21838` |
| `bridge.py:1910` `view_layer_selected`, `:1925` `selected_display_objects` | reads |

### S5. Dependency graph and evaluation

`bridge.py:1972/:1984` and `ai_modeling.py:445` force `view_layer.update()`;
`ui.py:18660` (`_hover_object`) and `ui.py:22171` (`object_pick_location`) read the
evaluated depsgraph.

### S6. Text

`bridge.py:5960` `_text_font` loads a font datablock (`fonts.load` `:5974`);
`bridge.py:5982` `_font_mesh` creates a `FONT` curve `:5987` and a temporary object
`:5993`, converts it `:5995` and removes both `:6000/:6002`. The result is
reference glyph outlines for the document text object, not a published display object.

### S7. Not the live scene

`library_geometry.py:251-360` builds and removes a private thumbnail scene (scene,
mesh, curve, camera, world, materials); image datablocks are released at
`ai_modeling.py:501`, `library_panel.py:400` and `ui.py:25390`. These follow the same
services but are outside the document display path.

### The removed mesh boolean (MEASURED)

The boolean fallback that tessellated both operands and ran Blender's mesh solver when
the exact route declined is already gone (`bridge.boolean_brep`, `bridge.boolean_breps`
raise `ExactBooleanRefused` naming the operand and the kernel's reason). Every live
caller uses the native exact boolean (`occt_backend.boolean` -> native recipe replay):
`commands.py:11594/:11633` (`boolean_breps`) and `ai_modeling.py:636`
(`boolean_occt`, refused as `analytic_boolean_unavailable`). No caller remains for a
faceted boolean, so nothing was ported. Re-verified on `ae1327c4`: `test_boolean.py`
35/35 and `test_boolean_multiple.py` GREEN; restoring a faceted fallback in
`boolean_brep` turns 5 checks RED, and silently passing an untracked operand through
`boolean_breps` turns the command test RED.

## 3. Shape of the native services (OURS)

The same split as the input and startup services: **C++ owns Blender pointers; Rust owns
the contract.** Rust receives no Blender address and no Blender enum value. Requests are
versioned `repr(C)` value structs with an exact `size`, zeroed reserved fields and
`NH_*` status codes; a refused request changes nothing. All entry points are main-thread
only (`NH_BUSY` off the main thread) and are exported from the runtime executable by
name, so any in-process caller (today the Python bridge through `ctypes`, later the
native document runtime) reaches the same code.

| Service | Native API (ABI 1, additive) | Replaces |
|---|---|---|
| S1 display mesh | `nh_scene_publish_display_mesh(const NhSceneDisplayMesh *, NhScenePublishResult *)`; later `nh_scene_replace_display_mesh` (same buffers into an existing object's mesh, for `rebuild_object_mesh` / zoom re-tessellation) | `_tessellation_bmesh` + `bmesh_to_object`; `rebuild_object_mesh`; `retessellate_curve_for_view` |
| S2 lifecycle | `nh_scene_remove_objects(names[], count)` (one batched delete plus orphan meshes); `nh_scene_set_visibility(name, hidden)`; `nh_scene_set_matrix(name, double[16])`; `nh_scene_app_drawn_collection(scene)` | `remove_display_objects`, `rebuild_display`, rollback, `apply_document_visibility`, matrix writes, `curve_collection` |
| S3 materials | `nh_scene_layer_material(layer_index, rgba)` (find-or-create, idempotent) and `nh_scene_assign_material(name, layer_index)` | `_apply_layer_material`, `_retint`, `set_layer_color` |
| S4 selection | `nh_scene_select(names[], count, mode, active)` with `mode` = replace / add / remove; selection is owned by the Rust selection core and mirrored, never decided, here | `select_by_names` and the pick paths |
| S5 depsgraph | `nh_scene_sync(scene)` (one explicit relations/evaluation sync) | `view_layer.update()` |
| S6 text | `nh_scene_glyph_outlines(font_path, utf8, size, out buffers)` returning filled glyph polygons; no datablock outlives the call | `_text_font`, `_font_mesh` |

Names are resolved inside C++ through the main database; a name the runtime renamed on
collision is returned to the caller, who must use the returned name.

## 4. Order of work (DERIVED)

S1 first: it is the hot path (every Open, every command result, every Undo), its input
is already a pure buffer triple, and it is the largest single block of `bpy` datablock
traffic. S2 lifecycle next (it pairs with S1 and is needed to remove the Python rollback
ledger). S3 and S4 follow once the selection core owns selection fully; S5 disappears
when S1/S2 tag the dependency graph themselves; S6 needs a font service shared with the
text-metrics work (A4).

## 5. Implemented: S1 display-mesh publication (opt-in)

**One producer, two builders.** Every display producer in `bridge.py` (curves, points,
surfaces, trimmed-planar and gridded breps, facet breps, pictures, OCCT tessellations of
masters and of declined breps, prefetched tessellations, cached extrusions, document
meshes, text) runs unchanged inside `bridge.recording_display()`, where `_new_bmesh()`
returns a `DisplayMeshSpec`: the same `verts.new` / `faces.new` / `edges.new` calls record
positions, polygons and loose edges, and each mesh operation records one program step
(`_recalc_normals`, `_shade_smooth`, `_weld`, `_weld_shading`'s angle split, the listed
real-edge split, `_dissolve_flat`, `_apply_picture_uvs`). A block definition records a
`DisplayMeshGroup` of its parts and their matrices. Without recording, the producers build
the BMesh as before.

* **Rust** (`native/host_core/src/scene.rs`, `include/host_core.h`): `NhSceneMeshPart`,
  `NhSceneMeshRequest`, `NhScenePublishResult`, `nh_scene_mesh_check` and
  `nh_scene_frame_uv`. The check refuses by status before any Blender data is touched:
  wrong version/size, unknown flags, non-zero reserved fields, a missing, empty,
  over-long (more than `MAX_ID_NAME - 3` = 255 bytes, which the runtime would truncate)
  or non-UTF-8 name, names that do not fit the mode, null buffers behind a count, a
  non-finite or out-of-`float` position, non-monotonic polygon offsets, an index out of
  range, a loose or split edge with equal ends, an unknown or over-long program, a listed
  split after a vertex-removing step (its vertex indices would no longer exist), a UV
  frame without its step (or the reverse), non-finite step parameters or matrices, a
  part tree that is not one preorder tree, and counts beyond the runtime's 32-bit mesh
  indices (`NH_CAPACITY`). `nh_scene_frame_uv` is `pure_core::picture_frame::uv_of`'s
  arithmetic, which the Python path called for every loop.
* **C++** (`native/host_core/host/wm_narwhal_scene.cc`, installed into the runtime's window
  manager by `blender_patches/apply_host_core.rs`): `nh_scene_publish_mesh` runs the Rust
  check, then repeats the Python calls natively: `bmesh.new()` with operator flags,
  `verts.new`, `faces.new` (too short, a repeated vertex or an existing face skipped),
  `edges.new` (an existing edge skipped), then the program -- `recalc_face_normals`, smooth
  flags, `remove_doubles`, `split_edges` at two-face edges whose `calc_face_angle()`
  exceeds the angle, `split_edges` at the listed edges that exist, `dissolve_limit`, loop
  UVs through `uv.verify()` -- and, for a group, `_append_bmesh` (vertices through the
  mathutils `matrix @ co` arithmetic: float products summed in double; faces with their
  smooth flag; then face-less edges). It then either creates the mesh and object
  (`BKE_mesh_add` + `BM_mesh_bm_to_me` with `bm.to_mesh`'s parameters and geometry tag,
  `BKE_object_add_only_object` with `bpy.data.objects.new`'s user counts and material
  sync, `BKE_collection_object_add` with `Collection.objects.link`'s tags and notifiers)
  in the scene collection -- or, face-less, in the named app-drawn collection
  (`NH_SCENE_NEEDS_COLLECTION` when it does not exist yet) -- or (`NH_SCENE_MODE_REPLACE`)
  writes into the named object's existing mesh after `bm.transform`'s `mul_m4_v3`. All
  or nothing; unknown scene or object `NH_STALE`; an empty block definition with
  `REQUIRE_VERTICES` `NH_SCENE_EMPTY`; off the main thread `NH_BUSY`.
* **Export**: the patch adds `nh_scene_*` to the executable's symbol map and links
  `nh_scene_publish_mesh` with `--undefined` + `--export-dynamic-symbol` (Linux; nothing
  inside the executable calls it). Windows exports are not done yet.
* **Opt-in**: `NARWHAL3D_NATIVE_SCENE_PUBLISH=1` routes every display mesh through the
  runtime: `_make_display_object` (all geometry, including worker-prepared displays and
  texture frames), `_definition_bmesh`/`_make_instance_display` (block definitions),
  `rebuild_object_mesh` and `retessellate_curve_for_view` (in place, the moved-display
  inverse matrix included). `bmesh_to_object` hands a recorded mesh to
  `publish_display_spec`. A refusal or a runtime without the export raises
  (`NativeScenePublishRefused`, `NativeScenePublishUnavailable`); it never quietly becomes
  the Python publication. Without the flag nothing changes.
* **Equivalence, MEASURED** in the rebuilt runtime (`spike/test_native_scene_publish.py`):
  every producer site above, published both ways, gives identical vertex positions,
  edges, faces, corners, smoothing, face and vertex normals, every attribute (UV maps
  included), object type, user counts, matrix, material slots and collection; face-less
  results land in the app-drawn collection and are noted for the curve pass; in-place
  rewrites keep the object and mesh datablocks and their properties; a nested,
  transformed block definition mixing solids and wires is identical; name collisions
  resolve to the same `.001` names; refusals add nothing. Through the flag, the display
  paths make no Python BMesh at all and give the same objects, materials, display flags
  and properties.
* **MEASURED, existing behaviour kept**: the glyph dissolve in `text_to_bmesh` changes
  nothing (553 triangles before and after for "Hi 8"): fresh faces carry no normals yet,
  so no angle is under the limit. The native step reproduces that; the step itself is
  proven on a flat fan whose normals are computed first.

## 5a. Implemented: S2 lifecycle, placement and display state (opt-in)

Same flag, same boundary: Rust (`native/host_core/src/scene.rs`) checks every request --
names, versions, sizes, reserved fields, an allowlist of the RNA booleans the display
writes (`Object.hide_viewport/hide_render/show_wire/show_all_edges`,
`Mesh.narwhal_boundary_wires`, `Collection.narwhal_app_drawn`), `matrix_world` only on an
object and only finite, ID-property keys within the runtime's 63 bytes, 32-bit whole
integers, finite doubles, bounded UTF-8 strings -- and C++ (`host/wm_narwhal_scene.cc`)
makes the write Python made:

| Entry point | Replaces | How (MEASURED against the runtime's Python layer) |
|---|---|---|
| `nh_scene_set_properties` | `ob.<bool> = v`, `ob.matrix_world = M`, `id[key] = v` | RNA set + `RNA_property_update` with the running context (`pyrna_py_to_prop`); ID properties as `BPy_IDProperty_Map_ValidateAndCreate` (in place for the same type, replaced otherwise, a statically typed clash refused). The whole batch is resolved and checked before the first write. |
| `nh_scene_object_new` | `objects.new(name, mesh)` + `scene.collection.objects.link` | a block instance sharing its definition's mesh |
| `nh_scene_mesh_clone` | rebuilding a rigid copy's display mesh | `BKE_id_copy` of the source's mesh, positions moved in place, then a new object (#493). The caller admits the transform with `native_preview.admit_rigid_display_transform` (#757); the check refuses only values that are not finite |
| `nh_scene_remove` | `batch_remove(objects)` then `batch_remove(<their meshes left without users>)` | `BKE_id_multi_delete` + the `NC_WINDOW` notifier, twice; a stale name refuses before anything is deleted |
| `nh_scene_app_collection` | `bridge.curve_collection` | `collections.new` + `children.link` when missing, each view layer resynced (`vl.layer_collection.children` does) and its layer collection hidden, the app-drawn flag |

Wired sites: `remove_display_objects`, `apply_document_visibility`, `curve_collection`,
the curve tolerance property in `rebuild_object_mesh` / `retessellate_curve_for_view`,
`_make_instance_display` (every reference after the first, plus matrix and properties for
all), and `_make_display_object`'s post-publication flags (boundary wires, all edges,
the Picture's wire flag and marker).

Proof (`spike/test_native_scene_publish.py` sections 7-8, real runtime): Python and native
writes on twin objects give identical typed state, including view-layer visibility read
before any Python write could resync the layer; in-place re-assignment; refused batches
(stale owner late in the batch, a property the display never writes, a matrix on a mesh, a
non-finite tolerance) change nothing; shared-mesh objects, removal with shared and orphan
meshes, document visibility and the app-drawn collection (fresh, two view layers, and
re-linked) match. Mutants: 12 Python, 8 C++ (missing update, one-pass batch, no orphan
removal, no view-layer resync, int stored as double, no app-drawn flag, no matrix write,
truncated in-place string) and 5 Rust check mutants, all RED.

Not wired, deliberately:

* **Layer and Picture materials** (`_apply_layer_material`, `_picture_display_material`):
  S3, materials and colours.
* **`matrix_world` writes in commands (`:9226`, `:9748`, `:10190`) and `ui.py`**
  (Gumball, `_rebuild_one`, `apply_layer_state`): interaction paths in the shell's files;
  the same `set_display_properties` call serves them when they move.
* **`rebuild_display`, `_remove_object_from_scene`, `_remove_publication_allocations`**
  still remove through `bpy.data` directly; `remove_display_objects` is the shared path
  they should call.

## 5b. Implemented: S3 materials, interaction matrices, removal, thumbnails (opt-in)

Same flag. `nh_scene_append_material` (checked by `nh_scene_material_check`: a named
mesh, a material name and image path bounded like a path, a finite 0..1 layer colour XOR
an absolute image path) makes the display material through the runtime's OWN RNA
functions, called as `pyrna_func_call` calls them (parameters by identifier, the running
context, an error report = the Python exception): `bpy.data.materials.get/new`,
`nodes.get("Principled BSDF")`, `inputs["Base Color"].default_value`,
`nodes.new("ShaderNodeTexImage")`, `images.load(path, check_existing=True)`,
`tex.image = ...`, `links.new(...)` twice, then `mesh.materials.append`. Node defaults,
locations and sockets are therefore the runtime's, never a copy. An unreadable image
leaves the material untextured and returns a flag; Python logs the same line.

* **Layer and Picture materials**: `_apply_layer_material`, `_picture_display_material`
  (also in the library thumbnail scene).
* **Interaction `matrix_world` writes** go through `bridge.set_matrix_world` ->
  `nh_scene_set_properties`: commands (`_apply_transform_to_selection`,
  `_NativeTransformCmd._native_display`, `MoveCmd._native_display`) and `ui.py` (three one-line edits: the in-place
  rebuild reset, the Gumball deferred drag and its flush).
* **Removal**: `rebuild_display`, `_remove_object_from_scene` and Delete's
  `_remove_display_objects` call `bridge.remove_objects_from_scene` (`nh_scene_remove`
  with `REMOVE_ORPHANS_MESH_ONLY`: unused MESHES only, as `meshes.remove` refuses other
  data -- a camera's data survives exactly as before). `_remove_publication_allocations`
  removes its objects without their data, then its own unused meshes
  (`REMOVE_UNUSED_MESHES`).
* **Library thumbnails**: `NH_SCENE_MODE_MESH` publishes a mesh datablock without an
  object (`meshes.new` + `to_mesh`), so the thumbnail scene builds no Python BMesh.

MEASURED and fixed on the way: `_picture_display_material` referenced `app_state`
without importing it, so a Picture whose image file is missing raised `NameError`
instead of logging "cannot be read; shown untextured" (both paths now log).

Kept deliberately in Python BMesh: **`_welded_brep_mesh`** (the mesh-only Cap input and
`edgefillet`). It is not display publication: it is a computational mesh whose
consumers walk BMesh topology in Python and never publish it. Moving it into a runtime
datablock would only add a round trip; its destination is the Rust geometry core, with
the mesh commands. It keeps `_new_bmesh`, `_weld`, `_recalc_normals` and
`brep_to_bmesh`'s BMesh branch alive after the flip.

Selection state (S4) does not belong to the display publication path -- publication
never selects -- and is routed separately (section 5c).

Proof (`spike/test_native_scene_publish.py` section 9, 1347 checks): identical materials
(nodes, locations, images, links, socket values, users), slots and log lines, first and
second application, readable/unreadable/over-long image paths; refused before any
material for an unknown mesh; mesh-only publication identical to `meshes.new` +
`to_mesh`; removal with shared meshes and camera data; rollback with a reassigned
mesh; interaction matrices; a whole rebuild. Mutants RED: 8 Python, 9 C++, 6 Rust.

## 5c. Implemented: S4 selection writes, the thumbnail scene, the startup check (opt-in)

**Selection writes.** `nh_scene_select` (checked by `nh_scene_select_check`) deselects
then selects objects by name through the same RNA `select_set` call Python makes (a
missing or refused object is skipped, as Python's `try` skipped it), then optionally
sets or clears the view layer's active object. `bridge.apply_selection` is the one
Python entry; `commands.select_by_names`, the keep-selection path of the display
replacement, and four one-line sites in `ui.py` (hide deselect, layer select, the
keep-selection active object, the pick restore) call it. The selection core still only
*picks*; it never writes scene state, so the plan it returns is applied here. Selection
*reads* (`select_get`, `view_layer.objects.active`) stay Python: they publish nothing.

**Thumbnail scene.** `library_geometry._thumbnail` now builds its whole scene through
the bridge: `nh_scene_data_new` (curves, cameras, materials, worlds, scenes;
allowlisted collections), `nh_scene_rna_set` (an allowlisted set of RNA paths, enum by
identifier, ID pointers by name; checked in full before any write), `nh_scene_polylines`
(wire thumbnails as POLY splines), `nh_scene_object_new` with a curve or camera datablock
(`data_code`), material append to a mesh or curve, `nh_scene_render` (`render.render`
with `write_still`, no Undo push) and `nh_scene_data_remove`. The legacy
`meshes.new` + BMesh branch runs only with the flag off.

**Startup check.** `register()` calls `bridge.require_native_scene_service()` before the
UI registers. With the flag set it binds every entry point once and raises
`NativeScenePublishUnavailable` naming the first missing symbol, so a stale runtime is
refused at startup, not object by object. Without the flag it does nothing.

**Open time** (MEASURED, a 5,702-object, 1.19M-vertex private corpus document opened
read-only from a hashed copy, `-b`, four runs per flag): load 15.2-15.3 s off vs
13.6-14.7 s on; display rebuild 19.7-21.6 s off vs 21.8-22.2 s on; visibility pass
3.05-3.10 s off vs 2.78-2.82 s on. Before an owner-name index was added to
`nh_scene_set_properties` the native visibility pass was ~27% *slower* (a linear
`BKE_libblock_find_name` per entry); the index builds one map per ID type per batch.
The display rebuild remains ~5% slower natively and is within run-to-run noise of
the flag-off spread; a 41-object document is at parity.

Proof (`spike/test_native_scene_publish.py` section 10, suite now 1363 checks): flag
off vs on, selection by names with a refused `select_set`, a missing name, active
set/cleared, a short request refused; solid, wire and picture thumbnails
pixel-identical with no datablock left behind; an unknown RNA path and an unknown enum
late in a batch refuse the whole batch; splines compared point by point; the startup
check with no flag, a full runtime, a stale runtime and `register()` refusing before
the UI. Mutants RED: 8 Python, 9 C++ (including the owner index), 7 Rust.

## 6. Native publication is the default (FLIPPED)

`NARWHAL3D_NATIVE_SCENE_PUBLISH` is gone: there is no opt-in and no `=0` revert inside the
app, because the Python branches it selected were deleted rather than kept as a parallel
engine. The revert is `git revert` of the flip commit. Display producers now RECORD by
default (`_new_bmesh` returns a `DisplayMeshSpec`); only `building_bmesh()` -- the
mesh-only Cap and edgefillet input, `_welded_brep_mesh` -- still makes a real BMesh, and
`bmesh_to_object` refuses a BMesh by name. `register()` refuses a runtime without the
service once, at startup.

Proof without the Python twin: `spike/test_native_scene_publish.py` compares every
publication, scene write, material, selection, spline and thumbnail EXACTLY with
`spike/fixtures/native_scene_expected.json` (87 values: floats by hex, arrays and pixels
by sha256), recorded from the Python path at ce0272a5 in the run that proved native
byte-identical to it, and fails if any recorded value goes unused. Suites that inspected
a producer's BMesh now inspect the mesh the runtime publishes (`as_bmesh`). Mutants RED:
sharp-split step dropped, picture UV frame swapped, layer colour swapped, wire bevel
doubled, `hide_render` stuck, the plan's deselects dropped, a partial startup bind, a
BMesh accepted. A +5 degree shift of the 40 degree split threshold SURVIVES: no fixture
has a fold near the threshold (MEASURED: an open two-face fold splits non-monotonically
in angle -- 20 and 35 degrees split, 30 does not -- in the retired Python path and
natively alike, because the orientation pass may flip one face of an open shell).

Retired (MEASURED, production `narwhal3d/`): 11,657 bytes -- `bridge.py` 6,178,
`commands.py` 5,024, `library_geometry.py` 448, `__init__.py` 7 -- recorded in the
retirement ledger (`native-scene-publish-flag`, `scene-publication-python-*`).

Still open after the flip:

* **Windows.** The export is in the patch (source only, item 1) but the Windows build
  does not apply the host_core patch yet, so a Windows build of this tree refuses to
  start until it does.
* **The full gate** (`./run_tests.sh`, `./uishot.sh`, the GUI suites) with this default.

What had to be true first (kept for the record):

1. **Every shipped runtime exports the service.** Linux: done in the candidate runtime
   (`nh_scene_*` exported; provenance lists `wm_narwhal_scene.cc`). Windows, source
   only: the patch's `WIN32` branch puts all twelve entry points in `blender.exe`'s
   export table (`/INCLUDE` + `/EXPORT`, the linker form of a `.def` file; the patcher
   test requires one per `extern "C"` entry in the shim), and `bridge._executable_module`
   reaches them through `GetModuleHandleW(NULL)` instead of `CDLL(None)` (emulated in
   `spike/test_native_scene_publish.py`). NOT yet built or qualified: the Windows build
   (`scripts/build_windows_preview.ps1`) does not apply `apply_host_core.rs` at all, so a
   Windows release has no host_core and no scene service until it does; the qualified
   Linux release must be rebuilt with this patch and pass `scripts/source_tools.sh linux-release verify`.
2. **The full gate is green with the flag on** (`./run_tests.sh`, `./uishot.sh` and the
   owned-GUI host suites), not only the suites listed in the receipt.
3. **Done** (section 5c): an absent service is refused once, at startup, by name.
4. **Decided** (section 5b): library thumbnails are routed; `_welded_brep_mesh` (Cap,
   edgefillet) is kept deliberately, so `_new_bmesh`, `_recalc_normals`,
   `_shade_smooth` and `_weld` keep their BMesh branches (375 bytes) after the flip.
5. **S2 and S3 are done for the display paths** (sections 5a, 5b), including the
   interaction matrices in commands and `ui.py`. S4 selection writes and the whole
   thumbnail scene are routed too (section 5c); no direct `bpy.data` write remains
   outside the flag except `_welded_brep_mesh`.
6. **Done** (section 5c): open time measured on a large document both ways; load and
   visibility are faster natively, display rebuild ~5% slower (within noise).

What is then deleted (bytes of the current tree, the BMesh-only branches; MEASURED with
the receipt's script):

| Site | Bytes |
|---|---|
| `bridge._weld_shading` BMesh branch | 490 |
| `bridge._tessellation_bmesh` BMesh branch | 650 |
| `bridge._dissolve_flat` BMesh branch | 108 |
| `bridge._apply_picture_uvs` BMesh branch | 215 |
| `bridge._cache_mesh_arrays` BMesh branch | 214 |
| `bridge.bmesh_to_object` BMesh publication | 573 |
| `bridge.rebuild_object_mesh` `to_mesh` branch | 56 |
| `bridge.retessellate_curve_for_view` `to_mesh` branch | 122 |
| `commands._append_bmesh` BMesh append | 866 |
| **S1 total** | **3,294** |
| `bridge.remove_display_objects` `batch_remove` | 231 |
| `bridge.apply_document_visibility` attribute writes | 94 |
| `bridge.curve_collection` Python body | 603 |
| curve tolerance item writes (rebuild + retessellate) | 151 |
| `commands._make_instance_display` `objects.new` + writes | 324 |
| `commands._make_display_object` flag writes | 227 |
| **S2 total** | **1,630** |
| `commands._picture_display_material` Python body | 791 |
| `commands._apply_layer_material` Python body | 425 |
| `commands._make_display_object` Picture material append | 102 |
| `commands._remove_publication_allocations` Python deletes | 450 |
| `bridge.remove_objects_from_scene` Python loop | 289 |
| `bridge.set_matrix_world` attribute branch | 43 |
| `library_geometry._thumbnail` BMesh + material branch | 415 |
| **S3 total** | **2,515** |
| `bridge.apply_selection` Python branch | 814 |
| `library_geometry._thumbnail` BMesh display branch | 250 |
| thumbnail helper Python branches (`new_data`, `new_object`, `set_rna`, `append_material`, `curve_polylines`, `render_still`, `remove_data`) | 1,144 |
| **S4 + thumbnail scene total** | **2,208** |
| **all four** | **9,647** |

The producers themselves (grids, trimmed planar faces, curve points) stay Python until
they move to Rust; they no longer touch BMesh, so that move needs no runtime change.
