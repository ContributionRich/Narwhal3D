# Native scene and datablock publication (blocker A5)

Status: design note. The first service (S1) is planned in section 5.
Measured at public commit `ae1327c4`. Tags: **MEASURED** (counted in source or run),
**DERIVED** (follows from measured facts), **OURS** (a decision made here).

## 1. The rule this service must keep

Everything below publishes **display** data: the render mesh the viewport draws, its
object, its collection, its colour and its selection highlight. None of it is document
geometry. The exact geometry stays the analytic master and its recipe
(`docs/KERNEL.md`); a display mesh is derived from it and is thrown away and rebuilt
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
| S1 display mesh | `nh_scene_publish_display_mesh_v1(const NhSceneDisplayMeshV1 *, NhScenePublishResultV1 *)`; later `nh_scene_replace_display_mesh_v1` (same buffers into an existing object's mesh, for `rebuild_object_mesh` / zoom re-tessellation) | `_tessellation_bmesh` + `bmesh_to_object`; `rebuild_object_mesh`; `retessellate_curve_for_view` |
| S2 lifecycle | `nh_scene_remove_objects_v1(names[], count)` (one batched delete plus orphan meshes); `nh_scene_set_visibility_v1(name, hidden)`; `nh_scene_set_matrix_v1(name, double[16])`; `nh_scene_app_drawn_collection_v1(scene)` | `remove_display_objects`, `rebuild_display`, rollback, `apply_document_visibility`, matrix writes, `curve_collection` |
| S3 materials | `nh_scene_layer_material_v1(layer_index, rgba)` (find-or-create, idempotent) and `nh_scene_assign_material_v1(name, layer_index)` | `_apply_layer_material`, `_retint`, `set_layer_color` |
| S4 selection | `nh_scene_select_v1(names[], count, mode, active)` with `mode` = replace / add / remove; selection is owned by the Rust selection core and mirrored, never decided, here | `select_by_names` and the pick paths |
| S5 depsgraph | `nh_scene_sync_v1(scene)` (one explicit relations/evaluation sync) | `view_layer.update()` |
| S6 text | `nh_scene_glyph_outlines_v1(font_path, utf8, size, out buffers)` returning filled glyph polygons; no datablock outlives the call | `_text_font`, `_font_mesh` |

Names are resolved inside C++ through the main database; a name the runtime renamed on
collision is returned to the caller, who must use the returned name.

## 4. Order of work (DERIVED)

S1 first: it is the hot path (every Open, every command result, every Undo), its input
is already a pure buffer triple, and it is the largest single block of `bpy` datablock
traffic. S2 lifecycle next (it pairs with S1 and is needed to remove the Python rollback
ledger). S3 and S4 follow once the selection core owns selection fully; S5 disappears
when S1/S2 tag the dependency graph themselves; S6 needs a font service shared with the
text-metrics work (A4).

## 5. First service: S1 display-mesh publication (planned)

Rust owns the request/result structs and validation; C++ builds the display mesh with
Blender's own BMesh operators in the order the Python path uses, writes the mesh and
object datablocks and links them, all or nothing. Opt-in behind
`NARWHAL3D_NATIVE_SCENE_PUBLISH=1`; a real-runtime test must show the native result is
identical to the Python one before the main display-proxy path uses it.
